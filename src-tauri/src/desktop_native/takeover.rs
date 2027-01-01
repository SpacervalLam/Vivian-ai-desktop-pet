//! Short-lived input monitor for the serialized native desktop worker.
//! Hooks only set a stop bit. No key codes, text or event history are collected.
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc, Mutex,
};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, POINT, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub(super) const TAG: usize = 0x56495649;
use super::TAKEOVER;
static STOP: AtomicBool = AtomicBool::new(false);
static ESC_ONLY: AtomicBool = AtomicBool::new(false);
static LAST_ESC_MS: AtomicU64 = AtomicU64::new(0);
static MONO_EPOCH: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
static EXPECTED: AtomicU64 = AtomicU64::new(0);
static LAST_STOP: Mutex<Option<Instant>> = Mutex::new(None);

const ESC_DOUBLE_WINDOW_MS: u64 = 900;

fn packed(x: i32, y: i32) -> u64 {
    (x as u32 as u64) << 32 | y as u32 as u64
}

fn displaced(expected: u64, p: POINT) -> bool {
    let dx = p.x.abs_diff((expected >> 32) as i32);
    let dy = p.y.abs_diff(expected as i32);
    dx > 3 || dy > 3
}

/// Lock-free double-Esc detector safe to call inside `WH_KEYBOARD_LL`.
/// Returns true when two Esc keydowns arrive within `ESC_DOUBLE_WINDOW_MS`.
fn record_esc_press(slot: &AtomicU64, now_ms: u64) -> bool {
    let stamp = now_ms.max(1);
    let prev = slot.swap(stamp, Ordering::AcqRel);
    if prev != 0 && stamp.saturating_sub(prev) <= ESC_DOUBLE_WINDOW_MS {
        slot.store(0, Ordering::Release);
        true
    } else {
        false
    }
}

fn interrupts(message: u32, tag: usize, point: POINT, expected: u64) -> bool {
    if tag == TAG {
        return false;
    }
    match message {
        WM_MOUSEMOVE => displaced(expected, point),
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
        | WM_XBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => true,
        _ => false,
    }
}

unsafe extern "system" fn hook(code: i32, msg: WPARAM, param: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && param.0 != 0 {
        let message = msg.0 as u32;
        if ESC_ONLY.load(Ordering::Acquire) {
            if matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                let event = &*(param.0 as *const KBDLLHOOKSTRUCT);
                if event.dwExtraInfo != TAG && event.vkCode == VK_ESCAPE.0 as u32 {
                    let now_ms = MONO_EPOCH.elapsed().as_millis() as u64;
                    if record_esc_press(&LAST_ESC_MS, now_ms) {
                        STOP.store(true, Ordering::Release);
                    }
                }
            }
            return CallNextHookEx(None, code, msg, param);
        }
        let (tag, point) = match message {
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                let event = &*(param.0 as *const KBDLLHOOKSTRUCT);
                (event.dwExtraInfo, POINT::default())
            }
            _ => {
                let event = &*(param.0 as *const MSLLHOOKSTRUCT);
                (event.dwExtraInfo, event.pt)
            }
        };
        if interrupts(message, tag, point, EXPECTED.load(Ordering::Acquire)) {
            STOP.store(true, Ordering::Release);
        }
    }
    CallNextHookEx(None, code, msg, param)
}

struct Installed(HHOOK);
impl Drop for Installed {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWindowsHookEx(self.0);
        }
    }
}

fn monitor(ready: mpsc::Sender<u32>, esc_only: bool) {
    unsafe {
        let Ok(key) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0) else {
            return;
        };
        let _key = Installed(key);
        let _mouse = if esc_only {
            None
        } else {
            let Ok(mouse) = SetWindowsHookExW(WH_MOUSE_LL, Some(hook), None, 0) else {
                return;
            };
            Some(Installed(mouse))
        };
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        if ready.send(GetCurrentThreadId()).is_err() {
            return;
        }
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = DispatchMessageW(&msg);
        }
        if msg.message != WM_QUIT {
            STOP.store(true, Ordering::Release);
        }
    }
}

pub(super) struct Guard {
    id: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Guard {
    pub fn start() -> Result<Self, String> {
        Self::start_mode(false)
    }

    /// Background-plan emergency stop monitor: only double-pressing Esc within
    /// 900ms stops execution; normal mouse/keyboard activity is left untouched.
    pub fn start_esc_only() -> Result<Self, String> {
        Self::start_mode(true)
    }

    fn start_mode(esc_only: bool) -> Result<Self, String> {
        if LAST_STOP
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
        {
            return Err(TAKEOVER.into());
        }
        if !esc_only {
            let mut p = POINT::default();
            unsafe { GetCursorPos(&mut p) }.map_err(|e| e.to_string())?;
            EXPECTED.store(packed(p.x, p.y), Ordering::Release);
        }
        ESC_ONLY.store(esc_only, Ordering::Release);
        LAST_ESC_MS.store(0, Ordering::Release);
        STOP.store(false, Ordering::Release);
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name(if esc_only { "desktop-esc-stop" } else { "desktop-takeover" }.into())
            .spawn(move || monitor(tx, esc_only))
            .map_err(|e| e.to_string())?;
        let id = rx
            .recv()
            .map_err(|_| "Cannot monitor user takeover; no input sent")?;
        Ok(Self {
            id,
            thread: Some(thread),
        })
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        ESC_ONLY.store(false, Ordering::Release);
        LAST_ESC_MS.store(0, Ordering::Release);
        if STOP.load(Ordering::Acquire) {
            *LAST_STOP.lock().unwrap() = Some(Instant::now());
        }
    }
}

pub(super) fn check() -> Result<(), String> {
    if STOP.load(Ordering::Acquire) {
        Err(TAKEOVER.into())
    } else {
        Ok(())
    }
}

pub(super) fn held() -> bool {
    [
        VK_CONTROL,
        VK_SHIFT,
        VK_MENU,
        VK_LWIN,
        VK_RWIN,
        VK_LBUTTON,
        VK_RBUTTON,
        VK_MBUTTON,
        VK_XBUTTON1,
        VK_XBUTTON2,
    ]
    .iter()
    .any(|key| unsafe { GetAsyncKeyState(key.0 as i32) } < 0)
}

pub(super) fn move_to(x: i32, y: i32) -> Result<(), String> {
    // SetCursorPos has no dwExtraInfo. Only exempt this exact destination and
    // small sensor jitter, never rebase the threshold on intervening user moves.
    EXPECTED.store(packed(x, y), Ordering::Release);
    check()?;
    unsafe { SetCursorPos(x, y) }.map_err(|e| e.to_string())?;
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.map_err(|e| e.to_string())?;
    if (p.x, p.y) != (x, y) {
        STOP.store(true, Ordering::Release);
    }
    check()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_input_does_not_interrupt_and_foreign_presses_do() {
        for message in [
            WM_KEYDOWN,
            WM_SYSKEYDOWN,
            WM_LBUTTONDOWN,
            WM_RBUTTONDOWN,
            WM_MBUTTONDOWN,
            WM_XBUTTONDOWN,
            WM_MOUSEWHEEL,
            WM_MOUSEHWHEEL,
        ] {
            assert!(interrupts(message, 0, POINT::default(), 0));
            assert!(interrupts(message, 42, POINT::default(), 0));
            assert!(!interrupts(message, TAG, POINT::default(), 0));
        }
        for message in [WM_KEYUP, WM_SYSKEYUP, WM_LBUTTONUP, WM_RBUTTONUP] {
            assert!(!interrupts(message, 0, POINT::default(), 0));
        }
    }

    #[test]
    fn pointer_jitter_is_measured_from_the_last_agent_destination() {
        let expected = packed(-200, -100);
        for offset in 0..=4 {
            assert_eq!(
                interrupts(
                    WM_MOUSEMOVE,
                    0,
                    POINT {
                        x: -200 + offset,
                        y: -100
                    },
                    expected
                ),
                offset > 3
            );
        }
        assert!(interrupts(
            WM_MOUSEMOVE,
            0,
            POINT { x: -200, y: -104 },
            expected
        ));
        assert!(!interrupts(WM_MOUSEMOVE, TAG, POINT::default(), expected));
    }

    #[test]
    fn double_esc_within_window_triggers_and_resets_cleanly() {
        let slot = AtomicU64::new(0);
        assert!(!record_esc_press(&slot, 1000));
        assert!(record_esc_press(&slot, 1500));
        // Third press immediately after a spent pair must not re-fire.
        assert!(!record_esc_press(&slot, 1700));
        // Press after window expiry starts a fresh pair instead of firing.
        assert!(!record_esc_press(&slot, 2700));
        assert!(record_esc_press(&slot, 3600));
    }
}
