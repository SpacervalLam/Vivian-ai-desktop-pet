#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(not(windows))]
fn main() {}
#[cfg(windows)]
fn main() {
    fixture::run()
}
#[cfg(windows)]
mod fixture {
    // Standalone test process for validating cross-process canvas messages.
    use ::windows::Win32::{
        Foundation::{COLORREF, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
    };
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering::SeqCst};
    use windows::{
        core::w,
        Win32::{Foundation::HWND, UI::WindowsAndMessaging::*},
    };

    static DOWN: AtomicUsize = AtomicUsize::new(0);
    static UP: AtomicUsize = AtomicUsize::new(0);
    static KEY_DOWN: AtomicUsize = AtomicUsize::new(0);
    static KEY_UP: AtomicUsize = AtomicUsize::new(0);
    static POS: AtomicI32 = AtomicI32::new(0);

    unsafe extern "system" fn canvas(h: HWND, msg: u32, buttons: WPARAM, point: LPARAM) -> LRESULT {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let brush = CreateSolidBrush(COLORREF(if KEY_UP.load(SeqCst) > 0 {
                    0x00bb7755
                } else if UP.load(SeqCst) > 0 {
                    0x0048ca42
                } else {
                    0x005c28de
                }));
                FillRect(
                    dc,
                    &RECT {
                        left: 30,
                        top: 20,
                        right: 110,
                        bottom: 70,
                    },
                    brush,
                );
                let _ = DeleteObject(brush.into());
                let _ = EndPaint(h, &ps);
            }
            WM_LBUTTONDOWN => {
                DOWN.fetch_add(1, SeqCst);
                POS.store(point.0 as i32, SeqCst);
            }
            WM_LBUTTONUP => {
                if buttons.0 == 0 && POS.load(SeqCst) == point.0 as i32 {
                    if UP.fetch_add(1, SeqCst) == 0 {
                        let _ = InvalidateRect(Some(h), None, false);
                    }
                }
            }
            WM_KEYDOWN if buttons.0 == 39 && (point.0 & 0x01000000) != 0 => {
                KEY_DOWN.fetch_add(1, SeqCst);
            }
            WM_KEYUP if buttons.0 == 39 && (point.0 as u32 & 0xc1000000) == 0xc1000000 => {
                KEY_UP.fetch_add(1, SeqCst);
                let _ = InvalidateRect(Some(h), None, false);
            }
            v if v == WM_APP + 36 => return LRESULT(KEY_DOWN.load(SeqCst) as isize),
            v if v == WM_APP + 37 => return LRESULT(KEY_UP.load(SeqCst) as isize),
            v if v == WM_APP + 33 => return LRESULT(DOWN.load(SeqCst) as isize),
            v if v == WM_APP + 34 => return LRESULT(UP.load(SeqCst) as isize),
            v if v == WM_APP + 35 => return LRESULT(POS.load(SeqCst) as isize),
            _ => return DefWindowProcW(h, msg, buttons, point),
        }
        LRESULT(0)
    }

    pub fn run() {
        unsafe {
            let covered = std::env::args().any(|a| a == "--covered");
            if covered {
                use windows::Win32::UI::HiDpi::*;
                assert!(
                    !SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                        .0
                        .is_null()
                );
            }
            let name = w!("VivianCoDriveFixture");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(canvas),
                lpszClassName: name,
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&wc), 0);
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                w!("STATIC"),
                w!("Vivian co-drive test"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                130,
                130,
                420,
                230,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _child = CreateWindowExW(
                Default::default(),
                name,
                w!(""),
                WS_CHILD | WS_VISIBLE,
                105,
                41,
                175,
                110,
                Some(h),
                None,
                None,
                None,
            )
            .unwrap();
            if covered {
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                    w!("STATIC"),
                    w!("Cover"),
                    WS_POPUP | WS_VISIBLE,
                    130,
                    130,
                    420,
                    230,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
            }
            println!("{}", h.0 as i64);
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = DestroyWindow(h);
            let _ = UnregisterClassW(name, None);
        }
    }
}
