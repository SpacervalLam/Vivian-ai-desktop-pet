//! Window-local canvas actions. No global input, window activation or cursor restoration.
use super::*;
use ::windows::Win32::{
    Foundation::{POINT, WPARAM},
    Graphics::Gdi::ScreenToClient,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Receiver {
    window: WindowTarget,
    thread: u32,
    position: isize,
}

fn pack_client(x: i32, y: i32) -> Result<isize, String> {
    if !(0..=i16::MAX as i32).contains(&x) || !(0..=i16::MAX as i32).contains(&y) {
        return Err("Client point cannot be represented by a mouse message".into());
    }
    Ok((x as isize) | ((y as isize) << 16))
}

fn client(h: HWND, mut point: POINT) -> Result<POINT, String> {
    let mut r = RECT::default();
    unsafe {
        GetClientRect(h, &mut r).map_err(err)?;
        if !ScreenToClient(h, &mut point).as_bool()
            || point.x < 0
            || point.y < 0
            || point.x >= r.right
            || point.y >= r.bottom
        {
            return Err("Background actions require a client-area point".into());
        }
    }
    Ok(point)
}

/// Resolve within the window hierarchy, never through a covering app.
/// The capture is physical, but messages use the recipient's DPI context.
pub(super) fn receiver(w: WindowTarget, r: RECT, xy: (i32, i32)) -> Result<Receiver, String> {
    let root = checked(w)?;
    let screen = POINT {
        x: r.left.checked_add(xy.0).ok_or("Invalid x")?,
        y: r.top.checked_add(xy.1).ok_or("Invalid y")?,
    };
    unsafe {
        if GetAncestor(root, GA_ROOT) != root
            || IsIconic(root).as_bool()
            || !IsWindowVisible(root).as_bool()
        {
            return Err("Target must be a non-minimized top-level window".into());
        }
        let mut h = root;
        for _ in 0..24 {
            let id = target(h)?;
            if id.pid != w.pid || GetAncestor(h, GA_ROOT) != root || !IsWindowEnabled(h).as_bool() {
                return Err("Foreign or disabled child at target".into());
            }
            let p = client(h, screen)?;
            let next = ChildWindowFromPointEx(h, p, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT);
            if next.0.is_null() {
                return Err("Cannot resolve client target".into());
            }
            if next != h {
                h = next;
                continue;
            }
            let mut class = [0u16; 128];
            let len = GetClassNameW(h, &mut class) as usize;
            let name = String::from_utf16_lossy(&class[..len]).to_ascii_lowercase();
            if name.is_empty() || name == "edit" || name.starts_with("richedit") || name == "button"
            {
                return Err("Use an accessible control for this target".into());
            }
            let mut logical = screen;
            if !PhysicalToLogicalPointForPerMonitorDPI(Some(h), &mut logical).as_bool() {
                return Err("Cannot map physical coordinates to the target DPI".into());
            }
            let old = SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(h));
            if old.0.is_null() {
                return Err("Cannot adopt receiver DPI".into());
            }
            let point = client(h, logical);
            SetThreadDpiAwarenessContext(old);
            let point = point?;
            return Ok(Receiver {
                window: id,
                thread: GetWindowThreadProcessId(h, None),
                position: pack_client(point.x, point.y)?,
            });
        }
    }
    Err("Window nesting limit exceeded".into())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct UserFocus(HWND, HWND);

impl UserFocus {
    pub(super) fn read() -> Result<Self, String> {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            GetGUIThreadInfo(0, &mut info).map_err(err)?;
            let fg = GetForegroundWindow();
            if fg.0.is_null() || fg != info.hwndActive {
                return Err("User focus is changing".into());
            }
            Ok(Self(fg, info.hwndFocus))
        }
    }
    pub(super) fn outside(self, h: HWND) -> Result<(), String> {
        unsafe {
            if GetAncestor(self.0, GA_ROOTOWNER) == GetAncestor(h, GA_ROOTOWNER)
                || (!self.1 .0.is_null() && GetAncestor(self.1, GA_ROOT) == h)
            {
                return Err(
                    "The user is active in the target window. Co-drive stopped without input."
                        .into(),
                );
            }
        }
        Ok(())
    }
    pub(super) fn unchanged(self) -> Result<(), String> {
        if Self::read().ok() != Some(self) {
            return Err(TAKEOVER.into());
        }
        takeover::check()
    }
}

impl Receiver {
    fn send(self, kind: u32, code: usize, detail: isize) -> bool {
        let Ok(h) = checked(self.window) else {
            return false;
        };
        unsafe {
            if self.thread == 0 || GetWindowThreadProcessId(h, None) != self.thread {
                return false;
            }
            // Our lParam is already expressed in recipient client units.
            // Send in that same context to avoid a second DPI conversion.
            let old = SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(h));
            if old.0.is_null() {
                return false;
            }
            let sent = SendMessageTimeoutW(
                h,
                kind,
                WPARAM(code),
                LPARAM(detail),
                SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
                180,
                None,
            )
            .0 != 0;
            SetThreadDpiAwarenessContext(old);
            sent
        }
    }
    fn dispatch(self, key: Option<u16>) -> Result<(), String> {
        // Even a timeout may have delivered DOWN. Pair it with one UP only to
        // the same live recipient, never retry or use the system input stream.
        let (down, up) = if let Some(vk) = key {
            if unsafe { GetAsyncKeyState(vk as i32) } < 0 {
                return Err("User is holding that key. No input sent.".into());
            }
            let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC_EX) };
            if scan == 0 {
                return Err("Cannot map this key. No input sent.".into());
            }
            let extended = if (37..=40).contains(&vk) { 1 << 24 } else { 0 };
            let bits = 1 | ((scan & 0xff) << 16) | extended;
            let down = self.send(WM_KEYDOWN, vk as usize, bits as isize);
            let up = self.send(WM_KEYUP, vk as usize, (bits | 0xc0000000) as isize);
            (down, up)
        } else {
            let down = self.send(WM_LBUTTONDOWN, 1, self.position);
            let up = self.send(WM_LBUTTONUP, 0, self.position);
            (down, up)
        };
        if !down || !up {
            return Err(
                "Window message completion unknown. Do not retry or use foreground input.".into(),
            );
        }
        Ok(())
    }
}

impl Engine {
    pub(super) fn perform_canvas(
        &mut self,
        owner: &str,
        a: &Action,
        w: WindowTarget,
        r: RECT,
        d: &Deadline,
    ) -> Result<Reply, String> {
        let h = checked(w)?;
        let snapshot = a
            .screenshot_id
            .as_ref()
            .and_then(|id| self.snapshots.get(id))
            .filter(|s| s.owner == owner && s.window == w)
            .ok_or("Missing target snapshot")?;
        let anchor = snapshot
            .visual
            .as_ref()
            .filter(|v| v.accepts(a))
            .ok_or("Locate the exact canvas point first")?
            .clone();
        let dialogs = snapshot.dialogs.clone();
        let bound = snapshot.receiver;
        let pointer_only = a.action == "move";
        let focus = UserFocus::read()?;
        if !pointer_only {
            focus.outside(h)?;
            if bound.is_none() || safety::windows_commands::command_window_reason(h).is_some() {
                return Err("This target cannot receive background canvas input".into());
            }
        }
        let (x, y) = anchor.point;
        let point = (r.left + x, r.top + y);
        let from = self
            .virtual_pointer
            .as_ref()
            .filter(|(who, win, _)| who == owner && *win == w)
            .map(|(_, _, p)| *p)
            .unwrap_or((r.left + 16, r.top + 16));
        let kind = indicator::VisualKind::Background;
        let badge = indicator::BadgeSpec::status(
            owner,
            match a.action.as_str() {
                "move" => "虚拟指针",
                "key" => "后台定向按键",
                _ => "后台定向单击",
            },
            true,
        );
        let visible = unsafe {
            GetAncestor(
                WindowFromPoint(POINT {
                    x: point.0,
                    y: point.1,
                }),
                GA_ROOT,
            ) == h
        };
        if visible {
            indicator::glide(from, point, r, kind, badge.clone(), || {
                d.check()?;
                focus.unchanged()
            })?;
        }
        verify_visual(w, h, r, &dialogs, &anchor, d)?;
        focus.unchanged()?;
        self.virtual_pointer = Some((owner.into(), w, point));
        if visible {
            indicator::pulse(Some(point), r, None, kind, badge);
        } else {
            indicator::quiet_status(r, None, kind, badge, 700);
        }
        if pointer_only {
            self.snapshots.retain(|_, s| s.window != w);
            return Ok(Reply {
                data: json!({"window":w,"background":true,"delivery":"virtual_pointer",
                "operation_completed":true,"input_sent":false,"goal_verified":false,"visible":visible}),
                images: vec![],
            });
        }
        let (ox, oy) = capture_origin_xy(h, r);
        let mut check = capture::RegionCheck::start(h, x - ox, y - oy, d)?;
        self.resolve_target(owner, a)?;
        let dest = receiver(w, r, anchor.point)?;
        #[cfg(test)]
        eprintln!(
            "Client point before delivery ({}, {})",
            dest.position & 65535,
            dest.position >> 16
        );
        if Some(dest) != bound {
            return Err("Canvas receiver changed. Locate again.".into());
        }
        // Recheck the live control after the pointer animation and pixel check.
        if a.action == "click" && (a.check_non_sensitive_target || a.check_input_target) {
            let review = self.visual_click_review(a, h, r)?;
            if review == ClickReview::Once || (a.check_non_sensitive_target && review != ClickReview::Direct) {
                return Err("Visual target changed during pointer travel; observe again".into());
            }
        }
        check.mark_input(d)?;
        focus.unchanged()?;
        d.check()?;
        self.snapshots.retain(|_, s| s.window != w);
        let sent = dest.dispatch(a.canvas_key());
        focus.unchanged()?;
        sent?;
        let start = Instant::now();
        let mut change = None;
        while start.elapsed() < Duration::from_millis(350) && d.check().is_ok() {
            focus.unchanged()?;
            if !same(r, rect(w)?) || dialog_changed(w, h, &dialogs) {
                break;
            }
            match check.sample(d) {
                Ok(Some(diff)) if diff.comparable => {
                    change = Some(diff.changed);
                    if diff.changed {
                        break;
                    }
                }
                Ok(None) => {}
                _ => break,
            }
            thread::sleep(Duration::from_millis(12));
        }
        focus.unchanged()?;
        Ok(Reply {
            data: json!({"window":w,"background":true,"delivery":"window_message",
            "input_sent":true,"operation_completed":change==Some(true),"goal_verified":false,
            "region_changed":change,"retry":false,"coordinate_space":"window_physical_pixels"}),
            images: vec![],
        })
    }
}

#[test]
fn client_message_coordinates_are_checked() {
    assert_eq!(pack_client(390, 62).unwrap(), (62 << 16) | 390);
    assert!(pack_client(-1, 0).is_err());
    assert!(pack_client(0, 32768).is_err());
}
