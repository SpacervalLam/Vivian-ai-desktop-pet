use super::TextAvoidanceSample;
use crate::desktop_contract::{DesktopConfig, ScreenBounds};
use crate::desktop_native::{self, Request};
use parking_lot::Mutex;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED},
    Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONULL,
    },
    System::SystemInformation::GetTickCount,
    UI::{
        HiDpi::*,
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Focus {
    foreground: isize,
    control: isize,
}

struct Fallback {
    in_flight: bool,
    last_probe: Option<Instant>,
    result: Option<(Focus, Instant, ScreenBounds)>,
}

// Shared by all pet windows. One cached rectangle and at most one request on the existing COM worker.
static FALLBACK: Mutex<Fallback> = Mutex::new(Fallback {
    in_flight: false,
    last_probe: None,
    result: None,
});
const UIA_INTERVAL: Duration = Duration::from_millis(750);
const UIA_MAX_AGE: Duration = Duration::from_millis(1_200);
static CANDIDATE: Mutex<Option<(isize, Instant, Option<ScreenBounds>)>> = Mutex::new(None);

struct DpiContext(DPI_AWARENESS_CONTEXT);

impl Drop for DpiContext {
    fn drop(&mut self) {
        unsafe {
            SetThreadDpiAwarenessContext(self.0);
        }
    }
}

fn bounds(rect: RECT) -> Option<ScreenBounds> {
    let width = rect.right.checked_sub(rect.left)?;
    let height = rect.bottom.checked_sub(rect.top)?;
    (width >= 0 && height > 0).then_some(ScreenBounds {
        left: rect.left,
        top: rect.top,
        width: width.max(1),
        height,
    })
}

fn recent_input() -> bool {
    let mut input = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        GetLastInputInfo(&mut input).as_bool() && GetTickCount().wrapping_sub(input.dwTime) <= 2_000
    }
}

unsafe fn candidate_area(
    foreground: HWND,
    editor: RECT,
    active_input: bool,
) -> Option<ScreenBounds> {
    let key = foreground.0 as isize;
    let mut cache = CANDIDATE.lock();
    if let Some((owner, sampled, area)) = *cache {
        let interval = if active_input || area.is_some() {
            250
        } else {
            1_600
        };
        if owner == key && sampled.elapsed() < Duration::from_millis(interval) {
            return area;
        }
    }
    let mut area = None;
    for class in [
        w!("Microsoft.IME.UIManager.CandidateWindow.Host"),
        w!("Microsoft.IME.CandidateWindow.View"),
        w!("MSCandUIWindow_Candidate"),
    ] {
        let mut after = None;
        for _ in 0..8 {
            let Ok(window) = FindWindowExW(None, after, class, PCWSTR::null()) else {
                break;
            };
            after = Some(window);
            if !IsWindowVisible(window).as_bool() {
                continue;
            }
            let mut rect = RECT::default();
            if GetWindowRect(window, &mut rect).is_err() {
                continue;
            }
            let Some(candidate) = bounds(rect) else {
                continue;
            };
            // Candidate windows can extend beyond the bottom of the foreground editor.
            if candidate.width < 48
                || !(14..=400).contains(&candidate.height)
                || rect.right <= editor.left
                || rect.left >= editor.right
                || rect.bottom <= editor.top.saturating_sub(48)
                || rect.top >= editor.bottom.saturating_add(48)
            {
                continue;
            }
            let mut cloaked = 0u32;
            let _ =
                DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
            if cloaked == 0 {
                area = Some(candidate);
                break;
            }
        }
        if area.is_some() {
            break;
        }
    }
    *cache = Some((key, Instant::now(), area));
    area
}

fn uia_fallback(focus: Focus, active_input: bool) -> Option<ScreenBounds> {
    let mut cache = FALLBACK.lock();
    if cache
        .result
        .is_some_and(|(owner, at, _)| owner != focus || at.elapsed() > UIA_MAX_AGE)
    {
        cache.result = None;
    }
    let sample = cache.result.map(|(_, _, bounds)| bounds);
    if cache.in_flight
        || cache
            .last_probe
            .is_some_and(|at| at.elapsed() < UIA_INTERVAL)
    {
        return sample;
    }
    // A custom caret is worth querying while the user is interacting with the desktop.
    if !active_input {
        return sample;
    }
    cache.in_flight = true;
    cache.last_probe = Some(Instant::now());
    drop(cache);

    tauri::async_runtime::spawn(async move {
        let reply = desktop_native::request(
            String::new(),
            Request::AvoidanceCaret {
                foreground: focus.foreground,
                control: focus.control,
            },
            DesktopConfig {
                operation_timeout_ms: 1_000,
                ..Default::default()
            },
        )
        .await;
        let mut cache = FALLBACK.lock();
        cache.in_flight = false;
        if let Ok(reply) = reply {
            cache.result = serde_json::from_value::<ScreenBounds>(reply.data)
                .ok()
                .map(|bounds| (focus, Instant::now(), bounds));
        }
    });
    sample
}

pub(super) fn sample(pet: HWND) -> Option<TextAvoidanceSample> {
    unsafe {
        if !IsWindowVisible(pet).as_bool() || IsIconic(pet).as_bool() {
            return None;
        }
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() || foreground == pet {
            return None;
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let has_thread_info = GetGUIThreadInfo(0, &mut info).is_ok();
        let focus = Focus {
            foreground: foreground.0 as isize,
            control: info.hwndFocus.0 as isize,
        };

        let dpi = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if dpi.0.is_null() {
            return None;
        }
        let _dpi = DpiContext(dpi);
        let mut editor = RECT::default();
        GetWindowRect(foreground, &mut editor).ok()?;
        let active_input = recent_input();
        let candidate = candidate_area(foreground, editor, active_input);
        let caret = has_thread_info
            .then(|| system_caret(&info, foreground, editor))
            .flatten();
        let area = candidate
            .or(caret)
            .or_else(|| uia_fallback(focus, active_input))?;
        if GetForegroundWindow() != foreground {
            return None;
        }

        let rect = RECT {
            left: area.left,
            top: area.top,
            right: area.left.checked_add(area.width)?,
            bottom: area.top.checked_add(area.height)?,
        };
        let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
        let mut monitor_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if monitor.0.is_null() || !GetMonitorInfoW(monitor, &mut monitor_info).as_bool() {
            return None;
        }
        let mut pet_rect = RECT::default();
        GetWindowRect(pet, &mut pet_rect).ok()?;
        Some(TextAvoidanceSample {
            area,
            work_area: bounds(monitor_info.rcWork)?,
            pet: bounds(pet_rect)?,
            composition: candidate.is_some(),
        })
    }
}

unsafe fn system_caret(
    info: &GUITHREADINFO,
    foreground: HWND,
    editor: RECT,
) -> Option<ScreenBounds> {
    if info.hwndCaret.0.is_null() || GetAncestor(info.hwndCaret, GA_ROOT) != foreground {
        return None;
    }
    // rcCaret uses the owning window's logical coordinates, even on a mixed-DPI desktop.
    let hwnd = info.hwndCaret;
    let target_dpi = GetWindowDpiAwarenessContext(hwnd);
    let previous = SetThreadDpiAwarenessContext(target_dpi);
    if previous.0.is_null() {
        return None;
    }
    let _dpi = DpiContext(previous);
    let rect = info.rcCaret;
    let mut start = POINT {
        x: rect.left,
        y: rect.top,
    };
    let mut end = POINT {
        x: rect.right,
        y: rect.bottom,
    };
    if !ClientToScreen(hwnd, &mut start).as_bool() || !ClientToScreen(hwnd, &mut end).as_bool() {
        return None;
    }
    if GetAwarenessFromDpiAwarenessContext(target_dpi) != DPI_AWARENESS_PER_MONITOR_AWARE
        && (!LogicalToPhysicalPointForPerMonitorDPI(Some(hwnd), &mut start).as_bool()
            || !LogicalToPhysicalPointForPerMonitorDPI(Some(hwnd), &mut end).as_bool())
    {
        return None;
    }
    let area = bounds(RECT {
        left: start.x.min(end.x),
        top: start.y,
        right: start.x.max(end.x),
        bottom: end.y,
    })?;
    // Some custom editors advertise a dummy caret at the window origin.
    (area.height >= 4
        && area.height <= 300
        && area.left >= editor.left
        && area.left < editor.right
        && area.top >= editor.top
        && area.top < editor.bottom)
        .then_some(area)
}
