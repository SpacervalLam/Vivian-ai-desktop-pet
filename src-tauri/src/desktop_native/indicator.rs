//! Lightweight native Win32 visual overlay for agent computer actions.
//! Click-through, non-activating, excluded from screen capture so feedback
//! fingerprints never confuse our own indicator with a real UI change.
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{mpsc, LazyLock};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_END_ELLIPSIS,
    DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FONT_CHARSET, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FONT_QUALITY, FW_NORMAL, FW_SEMIBOLD, HBITMAP, HFONT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, SystemParametersInfoW, UpdateLayeredWindow, HTTRANSPARENT,
    HWND_TOPMOST, SPI_GETCLIENTAREAANIMATION, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNA, ULW_ALPHA,
    WDA_EXCLUDEFROMCAPTURE, WM_NCHITTEST, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

#[derive(Clone, Copy, Debug)]
pub(super) enum VisualKind {
    Click,
    DoubleClick,
    RightClick,
    MiddleClick,
    Move,
    Drag,
    Scroll { horizontal: bool, positive: bool },
    Focus,
    Key,
    Type,
    Secondary,
    Background,
    Wait,
    Done,
    Stopped,
}

impl VisualKind {
    fn accent(self) -> (u8, u8, u8) {
        match self {
            Self::Wait => (185, 126, 44),
            Self::Done => (44, 149, 118),
            Self::Stopped => (205, 79, 94),
            _ => (102, 114, 212),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Click => "点击",
            Self::DoubleClick => "双击",
            Self::RightClick => "右键",
            Self::MiddleClick => "中键",
            Self::Move => "移动",
            Self::Drag => "拖拽",
            Self::Scroll { .. } => "滚动",
            Self::Focus => "聚焦",
            Self::Key => "按键",
            Self::Type => "输入",
            Self::Secondary => "操作控件",
            Self::Background => "后台操控",
            Self::Wait => "等待响应",
            Self::Done => "已完成",
            Self::Stopped => "已暂停",
        }
    }

    pub(super) fn from_action(action: &str, button: Option<&str>, horizontal: bool, steps: i32) -> Self {
        match action {
            "click" => match button {
                Some("double") => Self::DoubleClick,
                Some("right") => Self::RightClick,
                Some("middle") => Self::MiddleClick,
                _ => Self::Click,
            },
            "move" => Self::Move,
            "drag" => Self::Drag,
            "scroll" => Self::Scroll { horizontal, positive: steps >= 0 },
            "focus" => Self::Focus,
            "key" => Self::Key,
            "type" | "set_value" => Self::Type,
            "wait" => Self::Wait,
            _ => Self::Secondary,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct BadgeSpec {
    pub primary: String,
    pub subtitle: Option<String>,
    pub progress: Option<(usize, usize)>,
    pub quiet: bool,
}

impl BadgeSpec {
    fn actor(owner: &str) -> String {
        let char_id = owner.split(':').next().unwrap_or("");
        if char_id.is_empty() {
            "Vivian".to_string()
        } else {
            crate::cross_character::display_name(char_id)
        }
    }

    pub(super) fn action(owner: &str, kind: VisualKind) -> Self {
        Self {
            primary: format!("{} · {}", Self::actor(owner), kind.label()),
            subtitle: Some("动鼠标或按键随时接管".into()),
            progress: None,
            quiet: false,
        }
    }

    pub(super) fn plan_step(
        owner: &str,
        kind: VisualKind,
        step: usize,
        total: usize,
        title: &str,
        background: bool,
    ) -> Self {
        let clean: String = title
            .chars()
            .filter(|c| !c.is_control())
            .take(18)
            .collect();
        let summary = if clean.trim().is_empty() {
            kind.label().to_string()
        } else {
            clean.trim().to_string()
        };
        Self {
            primary: format!("{} · {step}/{total} {summary}", Self::actor(owner)),
            subtitle: Some(if background {
                "后台操作  ·  连按两次 Esc 停止".into()
            } else {
                "移动鼠标或连按两次 Esc 接管".into()
            }),
            progress: Some((step, total)),
            quiet: background,
        }
    }

    pub(super) fn status(owner: &str, text: &str, quiet: bool) -> Self {
        Self {
            primary: format!("{} · {text}", Self::actor(owner)),
            subtitle: None,
            progress: None,
            quiet,
        }
    }
}

enum Command {
    Glide {
        from: (i32, i32),
        to: (i32, i32),
        window: RECT,
        kind: VisualKind,
        badge: BadgeSpec,
        duration_ms: u64,
    },
    Pulse {
        point: Option<(i32, i32)>,
        window: RECT,
        element: Option<RECT>,
        kind: VisualKind,
        badge: BadgeSpec,
    },
    QuietStatus {
        window: RECT,
        element: Option<RECT>,
        kind: VisualKind,
        badge: BadgeSpec,
        duration_ms: u64,
    },
    DragStep {
        from: (i32, i32),
        to: (i32, i32),
        window: RECT,
        badge: BadgeSpec,
    },
    Clear,
}

const EDGE_THICKNESS: i32 = 5;
const CURSOR_CANVAS: i32 = 96;
const BADGE_SHADOW_PAD: i32 = 8;
const MAX_TRAIL_DIM: i32 = 2048;

static TX: LazyLock<Option<mpsc::SyncSender<Command>>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::sync_channel::<Command>(16);
    std::thread::Builder::new()
        .name("desktop-indicator".into())
        .spawn(move || run_loop(rx))
        .ok()
        .map(|_| tx)
});

pub(super) fn animations_enabled() -> bool {
    let mut enabled: i32 = 1;
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut i32).cast()),
            Default::default(),
        );
    }
    enabled != 0
}

/// Briefly glide the agent cursor overlay from `from` to `to` while lighting
/// up the target window border so the user clearly sees the upcoming action.
pub(super) fn glide(
    from: (i32, i32),
    to: (i32, i32),
    window: RECT,
    kind: VisualKind,
    badge: BadgeSpec,
    check: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    glide_with_speed(from, to, window, kind, badge, false, check)
}

pub(super) fn glide_with_speed(
    from: (i32, i32),
    to: (i32, i32),
    window: RECT,
    kind: VisualKind,
    badge: BadgeSpec,
    fast: bool,
    check: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    let Some(tx) = TX.as_ref() else { return Ok(()) };
    if !animations_enabled() {
        let _ = tx.try_send(Command::Pulse {
            point: Some(to),
            window,
            element: None,
            kind,
            badge,
        });
        return check();
    }
    let dx = (to.0 - from.0) as f64;
    let dy = (to.1 - from.1) as f64;
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < 6.0 {
        return check();
    }
    let duration_ms = if fast {
        ((dist / 10.0).clamp(35.0, 75.0)).round() as u64
    } else {
        ((dist / 5.0).clamp(90.0, 170.0)).round() as u64
    };
    if tx
        .try_send(Command::Glide {
            from,
            to,
            window,
            kind,
            badge,
            duration_ms,
        })
        .is_ok()
    {
        let start = Instant::now();
        let total = Duration::from_millis(duration_ms);
        while start.elapsed() < total {
            if let Err(err) = check() {
                let _ = tx.try_send(Command::Clear);
                return Err(err);
            }
            std::thread::sleep(Duration::from_millis(20).min(total.saturating_sub(start.elapsed())));
        }
    }
    check()
}

pub(super) fn drag_step(from: (i32, i32), to: (i32, i32), window: RECT, badge: BadgeSpec) {
    if let Some(tx) = TX.as_ref() {
        let _ = tx.try_send(Command::DragStep {
            from,
            to,
            window,
            badge,
        });
    }
}

/// Fire-and-forget post-action pulse (ripple + glowing border + glass HUD pill).
pub(super) fn pulse(
    point: Option<(i32, i32)>,
    window: RECT,
    element: Option<RECT>,
    kind: VisualKind,
    badge: BadgeSpec,
) {
    if let Some(tx) = TX.as_ref() {
        let _ = tx.try_send(Command::Pulse {
            point,
            window,
            element,
            kind,
            badge,
        });
    }
}

/// Non-intrusive floating pill HUD for background UIA steps, waits, and plan
/// completion/stop receipts — never moves the cursor or flashes heavy borders.
pub(super) fn quiet_status(
    window: RECT,
    element: Option<RECT>,
    kind: VisualKind,
    badge: BadgeSpec,
    duration_ms: u64,
) {
    if let Some(tx) = TX.as_ref() {
        let _ = tx.try_send(Command::QuietStatus {
            window,
            element,
            kind,
            badge,
            duration_ms: duration_ms.clamp(350, 2400),
        });
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

struct ActiveAnim {
    started: Instant,
    duration: Duration,
    mode: AnimMode,
}

enum AnimMode {
    Glide {
        from: (i32, i32),
        to: (i32, i32),
        window: RECT,
        kind: VisualKind,
        badge: BadgeSpec,
    },
    Pulse {
        point: Option<(i32, i32)>,
        window: RECT,
        element: Option<RECT>,
        kind: VisualKind,
        badge: BadgeSpec,
        static_only: bool,
    },
    QuietStatus {
        window: RECT,
        element: Option<RECT>,
        kind: VisualKind,
        badge: BadgeSpec,
    },
    Drag {
        from: (i32, i32),
        to: (i32, i32),
        window: RECT,
        badge: BadgeSpec,
    },
}

struct Overlay {
    // Top, bottom, left, right thin glow strips for the target window.
    edges: [HWND; 4],
    elem_edges: [HWND; 4],
    cursor: HWND,
    badge: HWND,
    trail: HWND,
    font: HFONT,
    sub_font: HFONT,
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            for h in self.edges.into_iter().chain(self.elem_edges) {
                let _ = DestroyWindow(h);
            }
            let _ = DestroyWindow(self.cursor);
            let _ = DestroyWindow(self.badge);
            let _ = DestroyWindow(self.trail);
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
            if !self.sub_font.is_invalid() {
                let _ = DeleteObject(self.sub_font.into());
            }
        }
    }
}

fn create_overlay_hwnd() -> windows::core::Result<HWND> {
    unsafe {
        let h = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("VivianDesktopIndicator"),
            w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            GetModuleHandleW(None).ok().map(Into::into),
            None,
        )?;
        // Exclude from screenshots so feedback.rs never sees the overlay.
        let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
        Ok(h)
    }
}

impl Overlay {
    fn new() -> Option<Self> {
        unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
                lpszClassName: w!("VivianDesktopIndicator"),
                ..Default::default()
            };
            let _ = RegisterClassExW(&class);
            let edges = [
                create_overlay_hwnd().ok()?,
                create_overlay_hwnd().ok()?,
                create_overlay_hwnd().ok()?,
                create_overlay_hwnd().ok()?,
            ];
            let elem_edges = [
                create_overlay_hwnd().ok()?,
                create_overlay_hwnd().ok()?,
                create_overlay_hwnd().ok()?,
                create_overlay_hwnd().ok()?,
            ];
            let cursor = create_overlay_hwnd().ok()?;
            let badge = create_overlay_hwnd().ok()?;
            let trail = create_overlay_hwnd().ok()?;
            let font = CreateFontW(
                -14,
                0,
                0,
                0,
                FW_SEMIBOLD.0 as i32,
                0,
                0,
                0,
                FONT_CHARSET(1),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(4),
                0,
                w!("Microsoft YaHei UI"),
            );
            let sub_font = CreateFontW(
                -12,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                FONT_CHARSET(1),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(4),
                0,
                w!("Microsoft YaHei UI"),
            );
            Some(Self {
                edges,
                elem_edges,
                cursor,
                badge,
                trail,
                font,
                sub_font,
            })
        }
    }

    fn hide_all(&self) {
        for h in self
            .edges
            .into_iter()
            .chain(self.elem_edges)
            .chain([self.cursor, self.badge, self.trail])
        {
            hide_hwnd(h);
        }
    }

    fn render_frame(&self, anim: &ActiveAnim, elapsed: Duration) {
        let t = (elapsed.as_secs_f32() / anim.duration.as_secs_f32().max(0.001)).clamp(0.0, 1.0);
        match &anim.mode {
            AnimMode::Glide {
                from,
                to,
                window,
                kind,
                badge,
            } => {
                let p = ease_out_cubic(t);
                let x = from.0 + ((to.0 - from.0) as f32 * p).round() as i32;
                let y = from.1 + ((to.1 - from.1) as f32 * p).round() as i32;
                let accent = kind.accent();
                draw_border_strips(&self.edges, *window, EDGE_THICKNESS, 1, accent, if badge.quiet { 0.0 } else { 0.42 });
                for h in self.elem_edges {
                    hide_hwnd(h);
                }
                hide_hwnd(self.trail);
                draw_cursor(self.cursor, (x, y), accent, *kind, 0.0, 1.0, false);
                draw_badge(self.badge, self.font, self.sub_font, *window, badge, accent, 0.96);
            }
            AnimMode::Drag {
                from,
                to,
                window,
                badge,
            } => {
                let accent = VisualKind::Drag.accent();
                draw_border_strips(&self.edges, *window, EDGE_THICKNESS, 1, accent, if badge.quiet { 0.0 } else { 0.46 });
                for h in self.elem_edges {
                    hide_hwnd(h);
                }
                draw_trail(self.trail, *from, *to, accent, 0.9);
                draw_cursor(self.cursor, *to, accent, VisualKind::Drag, 0.25, 1.0, false);
                draw_badge(self.badge, self.font, self.sub_font, *window, badge, accent, 0.96);
            }
            AnimMode::QuietStatus {
                window,
                element,
                kind,
                badge,
            } => {
                let accent = kind.accent();
                for h in self.edges {
                    hide_hwnd(h);
                }
                hide_hwnd(self.cursor);
                hide_hwnd(self.trail);
                let alpha = if t < 0.14 {
                    ease_out_cubic(t / 0.14)
                } else if t < 0.72 {
                    1.0
                } else {
                    (1.0 - (t - 0.72) / 0.28).clamp(0.0, 1.0)
                };
                if let Some(er) = *element {
                    draw_border_strips(&self.elem_edges, er, 4, 1, accent, alpha * 0.64);
                } else {
                    for h in self.elem_edges {
                        hide_hwnd(h);
                    }
                }
                draw_badge(self.badge, self.font, self.sub_font, *window, badge, accent, alpha * 0.96);
            }
            AnimMode::Pulse {
                point,
                window,
                element,
                kind,
                badge,
                static_only,
            } => {
                let accent = kind.accent();
                let border_alpha = if *static_only {
                    0.82 * (1.0 - ((t - 0.65).max(0.0) / 0.35))
                } else if t < 0.18 {
                    0.90
                } else {
                    0.90 * (1.0 - ((t - 0.18) / 0.82)).powf(1.3)
                };
                draw_border_strips(&self.edges, *window, EDGE_THICKNESS, 1, accent, if badge.quiet { 0.0 } else { border_alpha * 0.58 });
                if let Some(er) = *element {
                    draw_border_strips(&self.elem_edges, er, 4, 1, accent, border_alpha * 0.8);
                } else {
                    for h in self.elem_edges {
                        hide_hwnd(h);
                    }
                }
                hide_hwnd(self.trail);
                if let Some(pt) = *point {
                    let ripple = if *static_only { 0.55 } else { (t / 0.78).clamp(0.0, 1.0) };
                    let cursor_alpha = if *static_only {
                        border_alpha
                    } else if t < 0.55 {
                        1.0
                    } else {
                        (1.0 - (t - 0.55) / 0.45).clamp(0.0, 1.0)
                    };
                    draw_cursor(self.cursor, pt, accent, *kind, ripple, cursor_alpha, *static_only);
                } else {
                    hide_hwnd(self.cursor);
                }
                let badge_alpha = if t < 0.62 {
                    0.96
                } else {
                    0.96 * (1.0 - (t - 0.62) / 0.38).clamp(0.0, 1.0)
                };
                draw_badge(self.badge, self.font, self.sub_font, *window, badge, accent, badge_alpha);
            }
        }
    }
}

fn run_loop(rx: mpsc::Receiver<Command>) {
    let Some(overlay) = Overlay::new() else {
        tracing::warn!("desktop indicator overlay could not be initialized");
        return;
    };
    let mut anim: Option<ActiveAnim> = None;
    loop {
        let next = if anim.is_some() {
            match rx.recv_timeout(Duration::from_millis(16)) {
                Ok(cmd) => Some(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => break,
            }
        };
        if let Some(cmd) = next {
            if matches!(cmd, Command::Clear) {
                overlay.hide_all();
                anim = None;
                continue;
            }
            anim = Some(match cmd {
                Command::Clear => unreachable!(),
                Command::Glide {
                    from,
                    to,
                    window,
                    kind,
                    badge,
                    duration_ms,
                } => ActiveAnim {
                    started: Instant::now(),
                    duration: Duration::from_millis(duration_ms),
                    mode: AnimMode::Glide {
                        from,
                        to,
                        window,
                        kind,
                        badge,
                    },
                },
                Command::DragStep {
                    from,
                    to,
                    window,
                    badge,
                } => ActiveAnim {
                    started: Instant::now(),
                    duration: Duration::from_millis(450),
                    mode: AnimMode::Drag {
                        from,
                        to,
                        window,
                        badge,
                    },
                },
                Command::QuietStatus {
                    window,
                    element,
                    kind,
                    badge,
                    duration_ms,
                } => ActiveAnim {
                    started: Instant::now(),
                    duration: Duration::from_millis(duration_ms),
                    mode: AnimMode::QuietStatus {
                        window,
                        element,
                        kind,
                        badge,
                    },
                },
                Command::Pulse {
                    point,
                    window,
                    element,
                    kind,
                    badge,
                } => {
                    let static_only = !animations_enabled();
                    ActiveAnim {
                        started: Instant::now(),
                        duration: Duration::from_millis(if static_only { 650 } else { 760 }),
                        mode: AnimMode::Pulse {
                            point,
                            window,
                            element,
                            kind,
                            badge,
                            static_only,
                        },
                    }
                }
            });
        }
        if let Some(current) = &anim {
            let elapsed = current.started.elapsed();
            overlay.render_frame(current, elapsed);
            if elapsed >= current.duration {
                if !matches!(current.mode, AnimMode::Glide { .. }) {
                    overlay.hide_all();
                }
                anim = None;
            }
        }
    }
    overlay.hide_all();
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn hide_hwnd(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

struct DibCanvas {
    w: i32,
    h: i32,
    hdc: windows::Win32::Graphics::Gdi::HDC,
    hbmp: HBITMAP,
    old: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *mut u32,
}

impl DibCanvas {
    fn new(w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let screen = GetDC(None);
            let hdc = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut ptr: *mut c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &mut ptr, None, 0).ok()?;
            let _ = ReleaseDC(None, screen);
            if ptr.is_null() {
                let _ = DeleteObject(hbmp.into());
                let _ = DeleteDC(hdc);
                return None;
            }
            let old = SelectObject(hdc, hbmp.into());
            std::ptr::write_bytes(ptr.cast::<u8>(), 0, (w as usize) * (h as usize) * 4);
            Some(Self {
                w,
                h,
                hdc,
                hbmp,
                old,
                bits: ptr.cast(),
            })
        }
    }

    fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w as usize) * (self.h as usize)) }
    }

    /// Composite a premultiplied-alpha pixel (standard `SRC_OVER`).
    fn blend(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, alpha: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || alpha <= 0.002 {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        let sr = (r as f32 * a).clamp(0.0, 255.0);
        let sg = (g as f32 * a).clamp(0.0, 255.0);
        let sb = (b as f32 * a).clamp(0.0, 255.0);
        let sa = a * 255.0;
        let idx = (y as usize) * (self.w as usize) + (x as usize);
        let dst = self.pixels_mut()[idx];
        let da = ((dst >> 24) & 0xFF) as f32;
        let dr = ((dst >> 16) & 0xFF) as f32;
        let dg = ((dst >> 8) & 0xFF) as f32;
        let db = (dst & 0xFF) as f32;
        let inv = 1.0 - a;
        let oa = (sa + da * inv).clamp(0.0, 255.0) as u32;
        let or = (sr + dr * inv).clamp(0.0, 255.0) as u32;
        let og = (sg + dg * inv).clamp(0.0, 255.0) as u32;
        let ob = (sb + db * inv).clamp(0.0, 255.0) as u32;
        self.pixels_mut()[idx] = (oa << 24) | (or << 16) | (og << 8) | ob;
    }

    fn commit(&self, hwnd: HWND, x: i32, y: i32) {
        unsafe {
            let dst = POINT { x, y };
            let src = POINT { x: 0, y: 0 };
            let size = SIZE { cx: self.w, cy: self.h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, self.w, self.h, SWP_NOACTIVATE);
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&dst),
                Some(&size),
                Some(self.hdc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNA);
        }
    }
}

impl Drop for DibCanvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old);
            let _ = DeleteObject(self.hbmp.into());
            let _ = DeleteDC(self.hdc);
        }
    }
}

fn draw_border_strips(
    edges: &[HWND; 4],
    rect: RECT,
    thickness: i32,
    core_px: i32,
    accent: (u8, u8, u8),
    alpha: f32,
) {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 4 || h <= 4 || alpha <= 0.01 {
        for &e in edges {
            hide_hwnd(e);
        }
        return;
    }
    let t = thickness.max(4);
    let specs = [
        (rect.left, rect.top, w, t, 0u8),
        (rect.left, rect.bottom - t, w, t, 1u8),
        (rect.left, rect.top + t, t, (h - t * 2).max(0), 2u8),
        (rect.right - t, rect.top + t, t, (h - t * 2).max(0), 3u8),
    ];
    for (hwnd, (x, y, sw, sh, side)) in edges.into_iter().zip(specs) {
        if sw <= 0 || sh <= 0 {
            hide_hwnd(*hwnd);
            continue;
        }
        let Some(mut canvas) = DibCanvas::new(sw, sh) else { continue };
        for py in 0..sh {
            for px in 0..sw {
                let dist = match side {
                    0 => py,
                    1 => sh - 1 - py,
                    2 => px,
                    _ => sw - 1 - px,
                };
                let edge_alpha = if dist < core_px {
                    0.95
                } else {
                    let frac = 1.0 - ((dist - core_px) as f32 / (t - core_px).max(1) as f32);
                    frac.max(0.0).powf(2.0) * 0.42
                };
                canvas.blend(px, py, accent.0, accent.1, accent.2, edge_alpha * alpha);
            }
        }
        canvas.commit(*hwnd, x, y);
    }
}

fn draw_ring(canvas: &mut DibCanvas, cx: f32, cy: f32, radius: f32, stroke: f32, rgb: (u8, u8, u8), alpha: f32) {
    if alpha <= 0.005 || radius <= 0.5 {
        return;
    }
    let min_x = (cx - radius - stroke - 2.0).floor().max(0.0) as i32;
    let max_x = (cx + radius + stroke + 2.0).ceil().min((canvas.w - 1) as f32) as i32;
    let min_y = (cy - radius - stroke - 2.0).floor().max(0.0) as i32;
    let max_y = (cy + radius + stroke + 2.0).ceil().min((canvas.h - 1) as f32) as i32;
    let half = stroke * 0.5;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let d = (((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt() - radius).abs();
            let cov = (half + 0.8 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                canvas.blend(x, y, rgb.0, rgb.1, rgb.2, cov * alpha);
            }
        }
    }
}

fn draw_filled_circle(canvas: &mut DibCanvas, cx: f32, cy: f32, radius: f32, rgb: (u8, u8, u8), alpha: f32) {
    if alpha <= 0.005 || radius <= 0.2 {
        return;
    }
    let min_x = (cx - radius - 1.5).floor().max(0.0) as i32;
    let max_x = (cx + radius + 1.5).ceil().min((canvas.w - 1) as f32) as i32;
    let min_y = (cy - radius - 1.5).floor().max(0.0) as i32;
    let max_y = (cy + radius + 1.5).ceil().min((canvas.h - 1) as f32) as i32;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            let cov = (radius + 0.6 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                canvas.blend(x, y, rgb.0, rgb.1, rgb.2, cov * alpha);
            }
        }
    }
}

fn draw_segment(
    canvas: &mut DibCanvas,
    a: (f32, f32),
    b: (f32, f32),
    thickness: f32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    let abx = b.0 - a.0;
    let aby = b.1 - a.1;
    let len_sq = abx * abx + aby * aby;
    let half = thickness * 0.5;
    let min_x = a.0.min(b.0).floor().max(0.0) as i32 - (half.ceil() as i32 + 2);
    let max_x = a.0.max(b.0).ceil().min((canvas.w - 1) as f32) as i32 + (half.ceil() as i32 + 2);
    let min_y = a.1.min(b.1).floor().max(0.0) as i32 - (half.ceil() as i32 + 2);
    let max_y = a.1.max(b.1).ceil().min((canvas.h - 1) as f32) as i32 + (half.ceil() as i32 + 2);
    for y in min_y.max(0)..=max_y.min(canvas.h - 1) {
        for x in min_x.max(0)..=max_x.min(canvas.w - 1) {
            let px = x as f32 - a.0;
            let py = y as f32 - a.1;
            let t = if len_sq > 0.0001 {
                ((px * abx + py * aby) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let dx = px - abx * t;
            let dy = py - aby * t;
            let d = (dx * dx + dy * dy).sqrt();
            let cov = (half + 0.8 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                canvas.blend(x, y, rgb.0, rgb.1, rgb.2, cov * alpha);
            }
        }
    }
}

fn point_in_poly(px: f32, py: f32, poly: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi + 1e-6) + xi) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn draw_agent_pointer(canvas: &mut DibCanvas, tip: (f32, f32), accent: (u8, u8, u8), alpha: f32) {
    // A compact, slightly tilted pointer, with the tip fixed to the action point.
    let poly = [(0.0, 0.0), (4.6, 19.2), (8.9, 12.6), (17.0, 11.0)]
        .map(|(dx, dy)| (tip.0 + dx, tip.1 + dy));
    // Subtle soft shadow
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        draw_segment(canvas, (a.0 + 1.0, a.1 + 2.0), (b.0 + 1.0, b.1 + 2.0), 4.0, (31, 41, 86), alpha * 0.16);
    }
    // White outer stroke for contrast on any theme
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        draw_segment(canvas, a, b, 3.1, (255, 255, 255), alpha * 0.98);
    }
    // Brand accent fill with simple 2x2 supersampling
    let min_x = (tip.0 - 2.0).floor().max(0.0) as i32;
    let max_x = (tip.0 + 19.0).ceil().min((canvas.w - 1) as f32) as i32;
    let min_y = (tip.1 - 2.0).floor().max(0.0) as i32;
    let max_y = (tip.1 + 27.0).ceil().min((canvas.h - 1) as f32) as i32;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let mut hits = 0;
            for sy in [0.25f32, 0.75] {
                for sx in [0.25f32, 0.75] {
                    if point_in_poly(x as f32 + sx, y as f32 + sy, &poly) {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                let coverage = (hits as f32 / 4.0) * alpha;
                let diagonal = (x as f32 - tip.0) * 0.5 + y as f32 - tip.1;
                let shine = (1.0 - (diagonal - 6.0).abs() / 6.0).max(0.0);
                let tint = |channel: u8| (channel as f32 + (255 - channel) as f32 * shine * 0.38) as u8;
                canvas.blend(x, y, tint(accent.0), tint(accent.1), tint(accent.2), coverage);
            }
        }
    }
}

fn draw_cursor(
    hwnd: HWND,
    point: (i32, i32),
    accent: (u8, u8, u8),
    kind: VisualKind,
    ripple: f32,
    alpha: f32,
    static_only: bool,
) {
    if alpha <= 0.01 {
        hide_hwnd(hwnd);
        return;
    }
    let Some(mut canvas) = DibCanvas::new(CURSOR_CANVAS, CURSOR_CANVAS) else { return };
    let c = (CURSOR_CANVAS / 2) as f32;
    if ripple > 0.0 {
        let e = ease_out_cubic(ripple);
        let fade = if static_only { 0.8 } else { (1.0 - ripple).powf(1.25) };
        let r = 6.0 + e * 22.0;
        draw_filled_circle(&mut canvas, c, c, 5.0 + e * 13.0, accent, fade * 0.14 * alpha);
        draw_ring(&mut canvas, c, c, r, 2.4, (255, 255, 255), fade * 0.48 * alpha);
        draw_ring(&mut canvas, c, c, r, 1.4, accent, fade * 0.88 * alpha);
        if matches!(kind, VisualKind::DoubleClick) && ripple > 0.12 {
            let e2 = ease_out_cubic(((ripple - 0.12) / 0.88).clamp(0.0, 1.0));
            let fade2 = (1.0 - ((ripple - 0.12) / 0.88).clamp(0.0, 1.0)).powf(1.2);
            draw_ring(&mut canvas, c, c, 5.0 + e2 * 30.0, 1.4, accent, fade2 * 0.85 * alpha);
        }
        if let VisualKind::Scroll { horizontal, positive } = kind {
            let dir = if positive { 1.0f32 } else { -1.0f32 };
            let off = (if static_only { 0.0 } else { e * 8.0 }) * dir;
            let (tip, w1, w2) = if horizontal {
                ((c + 24.0 * dir + off, c), (c + 16.0 * dir + off, c - 7.0), (c + 16.0 * dir + off, c + 7.0))
            } else {
                ((c, c + 24.0 * dir + off), (c - 7.0, c + 16.0 * dir + off), (c + 7.0, c + 16.0 * dir + off))
            };
            draw_segment(&mut canvas, w1, tip, 3.2, (255, 255, 255), alpha * 0.9);
            draw_segment(&mut canvas, w2, tip, 3.2, (255, 255, 255), alpha * 0.9);
            draw_segment(&mut canvas, w1, tip, 2.2, accent, alpha);
            draw_segment(&mut canvas, w2, tip, 2.2, accent, alpha);
        }
    } else {
        draw_filled_circle(&mut canvas, c, c, 5.0, accent, 0.13 * alpha);
    }
    draw_agent_pointer(&mut canvas, (c, c), accent, alpha);
    canvas.commit(hwnd, point.0 - CURSOR_CANVAS / 2, point.1 - CURSOR_CANVAS / 2);
}

fn draw_trail(hwnd: HWND, from: (i32, i32), to: (i32, i32), accent: (u8, u8, u8), alpha: f32) {
    let pad = 16;
    let left = from.0.min(to.0) - pad;
    let top = from.1.min(to.1) - pad;
    let w = (from.0.max(to.0) + pad - left).clamp(1, MAX_TRAIL_DIM);
    let h = (from.1.max(to.1) + pad - top).clamp(1, MAX_TRAIL_DIM);
    let Some(mut canvas) = DibCanvas::new(w, h) else { return };
    let a = ((from.0 - left) as f32, (from.1 - top) as f32);
    let b = ((to.0 - left) as f32, (to.1 - top) as f32);
    draw_segment(&mut canvas, a, b, 3.5, (255, 255, 255), alpha * 0.42);
    draw_segment(&mut canvas, a, b, 1.6, accent, alpha * 0.78);
    draw_filled_circle(&mut canvas, a.0, a.1, 5.0, accent, alpha * 0.85);
    canvas.commit(hwnd, left, top);
}

// Layered windows composite over the desktop. Build the silver rim from the
// rounded edge normal, without capturing the user's screen for reflections.
fn draw_glass(canvas: &mut DibCanvas, rect: (f32, f32, f32, f32), radius: f32, alpha: f32) {
    let (l, t, r, b) = rect;
    for y in (t as i32 - 1)..=(b as i32) {
        for x in (l as i32 - 1)..=(r as i32) {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let u = (px - l) / (r - l);
            let v = (py - t) / (b - t);
            let dx = px - px.clamp(l + radius, r - radius);
            let dy = py - py.clamp(t + radius, b - radius);
            let dist = (dx * dx + dy * dy).sqrt();
            let inset = radius - dist;
            let coverage = (inset + 0.5).clamp(0.0, 1.0) * alpha;
            if coverage <= 0.0 { continue; }
            let glint = (1.0 - (u + v * 0.18 - 0.28).abs() * 4.0).max(0.0);
            let tone = (249.0 - 21.0 * v + 7.0 * glint) as u8;
            canvas.blend(x, y, tone, tone.saturating_add(3), tone.saturating_add(10),
                coverage * (0.83 + 0.06 * glint));
            if inset < 4.0 {
                let normal = (0.61 * dx + 0.79 * dy) / dist.max(1.0);
                let light = (normal.abs() + 0.23 * (u * 13.0).cos()).clamp(0.0, 1.0);
                let silver = (126.0 + 129.0 * light) as u8;
                canvas.blend(x, y, silver, silver.saturating_add(5), silver.saturating_add(14),
                    coverage * (1.6 - inset).clamp(0.0, 1.0));
                let inner = (1.0 - (inset - 1.65).abs() / 2.2).max(0.0);
                canvas.blend(x, y, 255, 255, 255, coverage * inner * 0.86);
            }
        }
    }
}

fn draw_soft_shadow(canvas: &mut DibCanvas, rect: (f32, f32, f32, f32), radius: f32, alpha: f32) {
    let (x0, y0, x1, y1) = rect;
    let spread = 7.0f32;
    let min_x = ((x0 - spread).floor() as i32).max(0);
    let max_x = ((x1 + spread).ceil() as i32).min(canvas.w - 1);
    let min_y = ((y0 - spread).floor() as i32).max(0);
    let max_y = ((y1 + spread).ceil() as i32).min(canvas.h - 1);
    let r = radius.min((x1 - x0) * 0.5).min((y1 - y0) * 0.5).max(1.0);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let cx = x as f32 + 0.5;
            let cy = y as f32 + 0.5;
            let px = cx.clamp(x0 + r, x1 - r);
            let py = cy.clamp(y0 + r, y1 - r);
            let d = ((cx - px).powi(2) + (cy - py).powi(2)).sqrt() - r;
            if d < spread {
                let falloff = if d <= 0.0 {
                    1.0
                } else {
                    (1.0 - d / spread).powf(2.1)
                };
                canvas.blend(x, y, 32, 42, 77, falloff * alpha * 0.14);
            }
        }
    }
}

fn render_text_mask(
    canvas: &mut DibCanvas,
    font: HFONT,
    text: &str,
    dst_x: i32,
    dst_y: i32,
    width: i32,
    height: i32,
    rgb: (u8, u8, u8),
    alpha: f32,
) {
    if width <= 4 || height <= 4 || text.is_empty() || alpha <= 0.01 {
        return;
    }
    let Some(mask) = DibCanvas::new(width, height) else { return };
    unsafe {
        let old_font = SelectObject(mask.hdc, font.into());
        let _ = SetBkMode(mask.hdc, TRANSPARENT);
        let _ = SetTextColor(mask.hdc, COLORREF(0x00FF_FFFF));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: mask.w,
            bottom: mask.h,
        };
        let _ = DrawTextW(
            mask.hdc,
            &mut wide,
            &mut rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(mask.hdc, old_font);
        for y in 0..mask.h {
            for x in 0..mask.w {
                let px = *mask.bits.add((y as usize) * (mask.w as usize) + (x as usize));
                let cov = ((px & 0xFF) as f32 / 255.0).max((((px >> 8) & 0xFF) as f32) / 255.0);
                if cov > 0.01 {
                    canvas.blend(dst_x + x, dst_y + y, rgb.0, rgb.1, rgb.2, cov * alpha);
                }
            }
        }
    }
}

// Measure with the same GDI font and mnemonic policy used for the text mask.
fn text_width(font: HFONT, text: &str) -> i32 {
    let mut wide: Vec<_> = text.encode_utf16().collect();
    let mut bounds = RECT::default();
    unsafe {
        let dc = GetDC(None);
        if dc.is_invalid() { return 220; }
        let old = SelectObject(dc, font.into());
        let _ = DrawTextW(dc, &mut wide, &mut bounds, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, old);
        ReleaseDC(None, dc);
    }
    bounds.right
}

fn draw_badge(
    hwnd: HWND,
    font: HFONT,
    sub_font: HFONT,
    window: RECT,
    spec: &BadgeSpec,
    accent: (u8, u8, u8),
    alpha: f32,
) {
    if alpha <= 0.01 || spec.primary.is_empty() {
        hide_hwnd(hwnd);
        return;
    }
    let subtitle = spec.subtitle.as_deref().filter(|s| !s.is_empty());
    let has_sub = subtitle.is_some();
    let text_width = text_width(font, &spec.primary)
        .max(subtitle.map_or(0, |sub| text_width(sub_font, sub)));
    let max_w = (window.right - window.left - 24).clamp(120, 340);
    let pill_w = (text_width + 43).clamp(100, max_w);
    let pill_h = if has_sub { 50 } else { 32 };
    let canvas_w = pill_w + BADGE_SHADOW_PAD * 2;
    let canvas_h = pill_h + BADGE_SHADOW_PAD * 2;
    let Some(mut canvas) = DibCanvas::new(canvas_w, canvas_h) else { return };

    let x0 = BADGE_SHADOW_PAD as f32;
    let y0 = (BADGE_SHADOW_PAD - 2) as f32;
    let x1 = x0 + pill_w as f32;
    let y1 = y0 + pill_h as f32;
    let radius = if has_sub { 13.0 } else { 16.0 };
    draw_soft_shadow(&mut canvas, (x0, y0 + 2.0, x1, y1 + 2.0), radius, alpha);
    draw_glass(&mut canvas, (x0, y0, x1, y1), radius, alpha);

    let dot_x = x0 + 15.0;
    let dot_y = y0 + 16.0;
    draw_filled_circle(&mut canvas, dot_x, dot_y, 6.0, accent, alpha * 0.12);
    draw_filled_circle(&mut canvas, dot_x, dot_y, 3.2, accent, alpha);

    let text_x = x0 as i32 + 27;
    let text_w = pill_w - 39;
    render_text_mask(&mut canvas, font, &spec.primary, text_x, y0 as i32 + 5,
        text_w, 22, (41, 49, 72), alpha);
    if let Some(sub) = subtitle {
        render_text_mask(&mut canvas, sub_font, sub, text_x, y0 as i32 + 25,
            text_w, 18, (88, 99, 125), alpha);
    }
    if let Some((step, total)) = spec.progress.filter(|(_, total)| *total > 0) {
        let start = x0 + 15.0;
        let end = x1 - 15.0;
        let progress = (step as f32 / total as f32).clamp(0.06, 1.0);
        for (right, opacity) in [(end, 0.11), (start + (end - start) * progress, 0.7)] {
            draw_segment(&mut canvas, (start, y1 - 4.0), (right, y1 - 4.0),
                1.6, accent, alpha * opacity);
        }
    }

    let x = (window.left + window.right - canvas_w) / 2;
    let y = window.top + 10;
    canvas.commit(hwnd, x, y);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layered_overlay_stays_click_through_and_excluded_from_capture() {
        let Some(overlay) = Overlay::new() else {
            return;
        };
        unsafe {
            let target = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("indicator hit test"),
                WS_POPUP | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE,
                100,
                100,
                300,
                200,
                None,
                None,
                GetModuleHandleW(None).ok().map(Into::into),
                None,
            )
            .unwrap();
            let pt = POINT { x: 250, y: 200 };
            let before = windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(pt);
            let rect = RECT { left: 100, top: 100, right: 400, bottom: 300 };
            draw_cursor(overlay.cursor, (250, 200), (237, 113, 51), VisualKind::Click, 0.4, 1.0, false);
            draw_border_strips(&overlay.edges, rect, EDGE_THICKNESS, 3, (237, 113, 51), 1.0);
            let mut affinity = 0u32;
            windows::Win32::UI::WindowsAndMessaging::GetWindowDisplayAffinity(
                overlay.cursor,
                &mut affinity,
            )
            .unwrap();
            assert_eq!(affinity, WDA_EXCLUDEFROMCAPTURE.0);
            let hit = windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(pt);
            assert_ne!(hit, overlay.cursor, "cursor overlay must stay click-through");
            assert!(
                overlay.edges.iter().all(|&edge| hit != edge),
                "border glow strips must stay click-through"
            );
            assert_eq!(hit, before, "indicator must not change WindowFromPoint hit target");
            let _ = target;
            overlay.hide_all();
            let _ = DestroyWindow(target);
        }
    }
}
