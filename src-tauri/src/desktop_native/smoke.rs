//! Live integration only: creates and destroys its own native test window.
use super::*;
#[path="co_drive_smoke.rs"]
mod co_drive_smoke;
use ::windows::{
    core::w,
    Win32::{
        Foundation::{HMODULE, HWND},
        UI::WindowsAndMessaging::*,
    },
};

struct Fixture {
    window: WindowTarget,
    thread_id: u32,
    join: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(
                self.thread_id,
                WM_QUIT,
                Default::default(),
                Default::default(),
            );
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
fn fixture() -> Fixture {
    fixture_with_style(Default::default())
}
fn fixture_with_style(style: WINDOW_EX_STYLE) -> Fixture {
    let (tx, rx) = std::sync::mpsc::channel();
    let join = std::thread::spawn(move || unsafe {
        let h = CreateWindowExW(
            style,
            w!("STATIC"),
            w!("Vivian native integration fixture"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            100,
            100,
            480,
            260,
            None,
            None,
            Some(HMODULE::default().into()),
            None,
        )
        .unwrap();
        let _edit = CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!("initial"),
            WS_CHILD | WS_VISIBLE | WS_BORDER,
            20,
            40,
            320,
            32,
            Some(h),
            Some(HMENU(1001usize as *mut _)),
            None,
            None,
        )
        .unwrap();
        let _password = CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!("fixture-secret"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_PASSWORD as u32),
            20,
            90,
            320,
            32,
            Some(h),
            Some(HMENU(1002usize as *mut _)),
            None,
            None,
        )
        .unwrap();
        let _button = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Fixture button"),
            WS_CHILD | WS_VISIBLE,
            20,
            140,
            160,
            32,
            Some(h),
            Some(HMENU(1003usize as *mut _)),
            None,
            None,
        )
        .unwrap();
        let _checkbox = CreateWindowExW(
            Default::default(), w!("BUTTON"), w!("Fixture option"),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            200, 140, 180, 32, Some(h), Some(HMENU(1004usize as *mut _)), None, None,
        ).unwrap();
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        tx.send((
            WindowTarget {
                id: h.0 as usize as i64,
                pid,
            },
            ::windows::Win32::System::Threading::GetCurrentThreadId(),
        ))
        .unwrap();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_APP + 43 || msg.message == WM_APP + 44 {
                use ::windows::Win32::{Foundation::{COLORREF, RECT},Graphics::Gdi::*};
                // Draw directly into the fixture, without creating a control.
                let dc = GetDC(Some(h));
                let brush = CreateSolidBrush(COLORREF(if msg.message == WM_APP + 43 { 0x005c28de } else { 0x00ffffff }));
                let area = RECT { left: 355, top: 42, right: 425, bottom: 82 };
                FillRect(dc, &area, brush);
                let _ = DeleteObject(brush.into());
                let _ = ReleaseDC(Some(h), dc);
            }
            if msg.message == WM_APP + 42 {
                SendMessageW(_checkbox, BM_SETCHECK,
                    Some(::windows::Win32::Foundation::WPARAM(0)), None);
            }
            if msg.message == WM_APP + 41 {
                CreateWindowExW(
                    WS_EX_NOACTIVATE, w!("STATIC"), w!("Fixture dialog"), WS_POPUP | WS_VISIBLE,
                    130, 130, 130, 60, Some(h), None, None, None,
                ).unwrap();
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = DestroyWindow(h);
    });
    let (window, thread_id) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    Fixture {
        window,
        thread_id,
        join: Some(join),
    }
}
async fn send(owner: &str, request: Request) -> Result<Reply, String> {
    super::request(
        owner.into(),
        request,
        DesktopConfig {
            co_drive: false, // Legacy foreground fixture explicitly opts into physical input.
            user_idle_ms: 250,
            max_yield_wait_ms: 3000,
            operation_timeout_ms: 15000,
        },
    )
    .await
}
#[tokio::test]
#[ignore = "needs an interactive Windows desktop"]
async fn locate_painted_canvas_without_control() {
    check_canvas_target(serde_json::json!({"color":"#DE285C"}), 2, 2).await;
}

#[tokio::test]
#[ignore = "needs the optional local model and an interactive Windows desktop"]
async fn gui_actor_on_painted_window() {
    check_canvas_target(
        serde_json::json!({"target":"the pink rectangle on the right"}),
        32,
        18,
    )
    .await;
}

async fn check_canvas_target(search: Value, tolerance_x: i32, tolerance_y: i32) {
    use ::windows::Win32::{
        Foundation::{POINT, RECT},
        Graphics::Gdi::ClientToScreen,
        UI::HiDpi::LogicalToPhysicalPointForPerMonitorDPI,
    };
    let f = fixture_with_style(WS_EX_NOACTIVATE | WS_EX_TOPMOST);
    let window = f.window;
    let hwnd = HWND(window.id as usize as *mut _);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut r = RECT::default();
    let mut center = POINT { x: 390, y: 62 };
    unsafe {
        // The fixture draws in logical client units. WGC and the desktop
        // worker use physical pixels, including on a scaled monitor.
        GetWindowRect(hwnd, &mut r).unwrap();
        assert!(ClientToScreen(hwnd, &mut center).as_bool());
        let mut corner = POINT {
            x: r.left,
            y: r.top,
        };
        assert!(LogicalToPhysicalPointForPerMonitorDPI(Some(hwnd), &mut center).as_bool());
        assert!(LogicalToPhysicalPointForPerMonitorDPI(Some(hwnd), &mut corner).as_bool());
        r.left = corner.x;
        r.top = corner.y;
        PostThreadMessageW(
            f.thread_id,
            WM_APP + 43,
            Default::default(),
            Default::default(),
        )
        .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let owner = "visual-smoke";
    let mut data = Value::Null;
    for n in 0..5 {
        let query = grounding::Query::parse(&search).unwrap();
        let reply = grounding::locate(owner.into(), window, query, DesktopConfig::default())
            .await
            .unwrap();
        assert!(reply.images.is_empty());
        assert_eq!(reply.data["found"], true, "{}", reply.data);
        assert_ne!(reply.data["screenshot_id"], data["screenshot_id"]);
        data = reply.data;
        eprintln!("{} sample {n} {}", data["method"], data["timing_ms"]);
    }
    assert_eq!(data["found"], true, "{data}");
    let (x, y) = (
        data["x"].as_i64().unwrap() as i32,
        data["y"].as_i64().unwrap() as i32,
    );
    eprintln!(
        "Expected center ({}, {}), candidate ({x}, {y}), model_ms={}",
        center.x - r.left,
        center.y - r.top,
        data["model_ms"]
    );
    assert!(
        (x - (center.x - r.left)).abs() <= tolerance_x
            && (y - (center.y - r.top)).abs() <= tolerance_y,
        "{data}"
    );
    let action = Action {
        window: Some(window),
        action: "click".into(),
        x: Some(x),
        y: Some(y),
        screenshot_id: Some(data["screenshot_id"].as_str().unwrap().into()),
        ..Default::default()
    };
    assert_eq!(
        send(owner, Request::CheckSensitive(action.clone()))
            .await
            .unwrap()
            .data,
        true
    );
    assert!(
        send("different-session", Request::CheckSensitive(action.clone()))
            .await
            .is_err()
    );
    assert!(send(
        owner,
        Request::CheckSensitive(Action {
            x: Some(x + 1),
            ..action.clone()
        })
    )
    .await
    .is_err());
    // Exercise the same recapture gate as a click, without moving the pointer.
    let guide = Action {
        action: "guide".into(),
        ..action
    };
    GUIDE_TURN
        .scope((), send(owner, Request::Guide(guide.clone())))
        .await
        .unwrap();
    unsafe {
        PostThreadMessageW(
            f.thread_id,
            WM_APP + 44,
            Default::default(),
            Default::default(),
        )
        .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let error = GUIDE_TURN
        .scope((), send(owner, Request::Guide(guide)))
        .await
        .unwrap_err();
    assert!(error.contains("Visual target changed"), "{error}");
}

async fn observe(w: WindowTarget) -> Reply {
    send(
        "native-smoke",
        Request::Observe {
            window: w,
            include_text: true,
            include_screenshot: Some(true),
            query: None,
            until_text: None, until_control: None,
            timeout_ms: None,
            visible_only: false,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "live Windows UIA and pixel checks on a temporary inactive fixture, no input"]
async fn visual_review_on_native_controls() {
    let fixture = fixture_with_style(WS_EX_NOACTIVATE | WS_EX_TOPMOST);
    let window = fixture.window;
    let owner = "native-smoke";
    // cargo test hosts fixtures in a protected console process. Also run with
    // cargo rustc --lib --profile test -- -C link-arg=/SUBSYSTEM:WINDOWS -C link-arg=/ENTRY:mainCRTStartup
    // to exercise the same window as an ordinary GUI process.
    let console = safety::pe_is_console_subsystem(&std::env::current_exe().unwrap());
    for (id, sensitive, reusable) in [("1001", console, !console), ("1002", true, false), ("1003", true, !console)] {
        let snapshot = observe(window).await;
        let elements = snapshot.data["accessibility"]["elements"].as_array().unwrap();
        let control = elements.iter().find(|e| e["automation_id"] == id).unwrap();
        if id != "1003" {
            let edit = Action {
                action: "set_value".into(), window: Some(window), background: true,
                element_index: Some(control["index"].as_u64().unwrap() as usize),
                screenshot_id: Some(snapshot.data["screenshot_id"].as_str().unwrap().into()),
                text: Some("example".into()), ..Default::default()
            };
            assert_eq!(send(owner, Request::CheckSensitive(edit)).await.unwrap().data, sensitive, "{id}");
        }
        let bounds = &control["bounds"];
        let center = |start: &str, length: &str| {
            (bounds[start].as_i64().unwrap() + bounds[length].as_i64().unwrap() / 2) as i32
        };
        let (x, y) = (center("left", "width"), center("top", "height"));
        let (tx, rx) = tokio::sync::oneshot::channel();
        let frame = send(owner, Request::VisualFrame { window, tx }).await.unwrap();
        let capture = rx.await.unwrap();
        let anchor = grounding::Anchor::new(&capture, x - capture.origin.0, y - capture.origin.1).unwrap();
        let screenshot = frame.data["screenshot_id"].as_str().unwrap().to_owned();
        send(owner, Request::BindVisual { window, id: screenshot.clone(), anchor }).await.unwrap();
        let click = Action {
            action: "click".into(), window: Some(window), background: true,
            screenshot_id: Some(screenshot), x: Some(x), y: Some(y), ..Default::default()
        };
        assert_eq!(send(owner, Request::CheckSensitive(click.clone())).await.unwrap().data, sensitive, "{id}");
        assert_eq!(send(owner, Request::ReviewInput(click)).await.unwrap().data, reusable, "{id}");
    }
}

#[tokio::test]
#[ignore = "live Windows desktop: creates a temporary fixture and sends input only to it"]
async fn native_window_smoke() {
    let f = fixture();
    let w = f.window;
    let state = observe(w).await;
    assert!(
        state.data["accessibility_error"].is_null(),
        "{}",
        state.data
    );
    assert!(!state.images.is_empty(), "WGC failed: {}", state.data);
    assert_eq!(&state.images[0].bytes[..8], b"\x89PNG\r\n\x1a\n");
    let elements = state.data["accessibility"]["elements"].as_array().unwrap();
    let edit = elements
        .iter()
        .find(|e| e["automation_id"] == "1001")
        .expect("editable control missing");
    let password = elements
        .iter()
        .find(|e| e["automation_id"] == "1002")
        .expect("password control missing");
    assert_eq!(password["password"], true);
    assert!(password["value"].is_null());
    assert!(!state.data.to_string().contains("fixture-secret"));
    let a = Action {
        action: "set_value".into(),
        window: Some(w),
        screenshot_id: state.data["screenshot_id"].as_str().map(str::to_owned),
        element_index: Some(edit["index"].as_u64().unwrap() as usize),
        text: Some("原生输入 verified".into()),
        ..Default::default()
    };
    assert!(
        send("other-session", Request::Perform(a.clone()))
            .await
            .is_err(),
        "snapshots must be session-scoped"
    );
    let result = send(
        "native-smoke",
        Request::PerformAndObserve {
            action: a.clone(),
            verify: Some(serde_json::json!({
                "property":"value","automation_id":"1001","expected":"原生输入 verified"
            })),
            observe_after: true,
            include_text: true,
            include_screenshot: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(result.data["operation_completed"], true);
    assert!(result.data["observation"]["data"]["verification_samples"].is_number());
    assert!(result.data["window_image_changed"].is_boolean());
    let controls = result.data["observation"]["data"]["accessibility"]["elements"]
        .as_array()
        .unwrap();
    assert_eq!(
        controls
            .iter()
            .find(|e| e["automation_id"] == "1001")
            .unwrap()["value"],
        "原生输入 verified"
    );
    assert!(
        send("native-smoke", Request::Perform(a)).await.is_err(),
        "input must invalidate old snapshots"
    );
    let state = observe(w).await;
    let edit = state.data["accessibility"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["automation_id"] == "1001")
        .unwrap();
    let typed = Action {
        action: "type".into(),
        window: Some(w),
        screenshot_id: state.data["screenshot_id"].as_str().map(str::to_owned),
        element_index: Some(edit["index"].as_u64().unwrap() as usize),
        text: Some("中文🙂".into()),
        ..Default::default()
    };
    let typed = send(
        "native-smoke",
        Request::PerformAndObserve {
            action: typed,
            verify: None,
            observe_after: true,
            include_text: true,
            include_screenshot: Some(false),
        },
    )
    .await
    .unwrap();
    assert!(typed.data.get("window_image_changed").is_none());
    let controls = typed.data["observation"]["data"]["accessibility"]["elements"]
        .as_array()
        .unwrap();
    assert!(
        controls
            .iter()
            .find(|e| e["automation_id"] == "1001")
            .unwrap()["value"]
            .as_str()
            .unwrap()
            .contains("中文🙂"),
        "{}",
        typed.data
    );
    // A second fixture covers the first. WGC must still return the first window's pixels.
    {
        let overlay = fixture();
        let covered = observe(w).await;
        assert!(!covered.images.is_empty(), "{}", covered.data);
        drop(overlay);
    }
    let before = observe(w).await;
    unsafe {
        let _ = SetWindowPos(
            HWND(w.id as usize as *mut _),
            None,
            140,
            140,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER,
        );
    }
    let moved = Action {
        action: "click".into(),
        window: Some(w),
        screenshot_id: before.data["screenshot_id"].as_str().map(str::to_owned),
        x: Some(30),
        y: Some(60),
        ..Default::default()
    };
    let error = send("native-smoke", Request::Perform(moved))
        .await
        .unwrap_err();
    assert!(error.contains("moved"), "{error}");
    let bad = WindowTarget {
        pid: w.pid.wrapping_add(1),
        ..w
    };
    assert!(send(
        "native-smoke",
        Request::Observe {
            window: bad,
            include_text: true,
            include_screenshot: Some(false),
            query: None,
            until_text: None, until_control: None,
            timeout_ms: None,
            visible_only: false,
        }
    )
    .await
    .is_err());
    let closing = observe(w).await;
    let closed = send(
        "native-smoke",
        Request::PerformAndObserve {
            action: Action {
                action: "key".into(),
                window: Some(w),
                screenshot_id: closing.data["screenshot_id"].as_str().map(str::to_owned),
                keys: Some("alt+f4".into()),
                ..Default::default()
            },
            verify: None,
            observe_after: true,
            include_text: true,
            include_screenshot: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(closed.data["operation_completed"], true, "{}", closed.data);
    assert_eq!(closed.data["goal_verified"], false);
    assert_eq!(
        closed.data["observation"]["success"], false,
        "closing the fixture must preserve input receipt when observation cannot find it"
    );
    println!("Native fixture: WGC pixels, UIA values/password redaction, Unicode set_value, window/session binding and stale-snapshot rejection passed");
}

#[test]
#[ignore = "live Windows capture: only reads its own temporary fixture; no network or input"]
fn window_stream_smoke() {
    use ::windows::Win32::{Graphics::Dwm::*, System::Com::*};
    let pet_fixture = fixture();
    let fixture = fixture();
    unsafe { CoInitializeEx(None,COINIT_MULTITHREADED).ok().unwrap(); }
    struct Com;
    impl Drop for Com { fn drop(&mut self) { unsafe { CoUninitialize(); } } }
    let _com = Com;
    let hwnd = HWND(fixture.window.id as *mut _);
    let stream = super::capture::WindowStream::new(hwnd).unwrap();
    stream.set_watch_interval();
    let cancel = Arc::new(AtomicBool::new(false));
    let deadline = Deadline { until: Instant::now()+Duration::from_secs(5),cancelled:cancel.clone() };
    // Simulate avoidance excluding its own pet while an independent target
    // window's WGC session keeps delivering frames.
    let pet_exclusion = crate::capture_exclusion::CaptureExclusion::new([
        HWND(pet_fixture.window.id as *mut _)
    ]).unwrap();
    let (rgba,width,height) = stream.next_rgba(&deadline).unwrap();
    assert_eq!(rgba.len(),width as usize*height as usize*4);
    assert!(rgba.chunks_exact(4).any(|p| p[0] != 0 || p[1] != 0 || p[2] != 0));
    let mut rect = ::windows::Win32::Foundation::RECT::default();
    unsafe { DwmGetWindowAttribute(hwnd,DWMWA_EXTENDED_FRAME_BOUNDS,(&mut rect as *mut ::windows::Win32::Foundation::RECT).cast(),std::mem::size_of_val(&rect) as u32).unwrap(); }
    assert_eq!((width,height),((rect.right-rect.left) as u32,(rect.bottom-rect.top) as u32),"WGC origin must match the pinned visible bounds");
    drop(pet_exclusion);
    unsafe { SetWindowTextW(hwnd,w!("Vivian stream updated fixture")).unwrap(); }
    let (next,w,h) = stream.next_rgba(&deadline).unwrap();
    assert_eq!((w,h),(width,height));
    assert_eq!(next.len(),rgba.len());
    cancel.store(true,Ordering::Release);
    assert!(stream.next_rgba(&deadline).is_err(),"revoked capture must stop before reading another frame");
    drop(stream);
    // Keep the same COM apartment for both WGC checks, like the desktop
    // worker. Tearing down the last apartment invalidates cached WinRT factories.
    check_region_fence();
}

fn check_region_fence() {
    let f = fixture();
    let hwnd = HWND(f.window.id as *mut _);
    let paint = |code| unsafe {
        PostThreadMessageW(
            f.thread_id,
            WM_APP + code,
            Default::default(),
            Default::default(),
        )
        .unwrap();
    };
    let deadline = Deadline {
        until: Instant::now() + Duration::from_secs(8),
        cancelled: Arc::new(AtomicBool::new(false)),
    };
    std::thread::sleep(Duration::from_millis(300));
    paint(43);
    std::thread::sleep(Duration::from_millis(150));
    let frame = capture::window_rgba(hwnd, &deadline).unwrap();
    let pixels: Vec<_> = frame
        .rgba
        .chunks_exact(4)
        .enumerate()
        .filter(|(_, p)| p[..3] == [222, 40, 92])
        .map(|(i, _)| i as i32)
        .collect();
    let width = frame.width as i32;
    let (first, last) = (*pixels.first().unwrap(), *pixels.last().unwrap());
    let x = (first % width + last % width) / 2;
    let y = (first / width + last / width) / 2;
    let mut region = capture::RegionCheck::start(hwnd, x, y, &deadline).unwrap();
    assert!(region.sample(&deadline).is_err());
    // Paint a different color during the preview, before the input boundary.
    paint(44);
    std::thread::sleep(Duration::from_millis(180));
    region.mark_input(&deadline).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert!(!region
        .sample(&deadline)
        .unwrap()
        .is_some_and(|cmp| cmp.changed));
    assert!(!region.resample(hwnd, &deadline).unwrap().changed);
    let start = Instant::now();
    paint(43);
    loop {
        if let Some(cmp) = region.sample(&deadline).unwrap() {
            assert_eq!(cmp.total_pixels, 25 * 25);
            if cmp.changed {
                break;
            }
        }
        assert!(start.elapsed() < Duration::from_millis(1200));
        std::thread::sleep(Duration::from_millis(8));
    }
    eprintln!(
        "Fresh repaint observed in {} ms",
        start.elapsed().as_millis()
    );
}

#[test]
#[ignore = "live Windows desktop: changes capture affinity only on its own fixture"]
fn avoidance_exclusion_restores_affinity() {
    let fixture = fixture();
    let hwnd = HWND(fixture.window.id as *mut _);
    unsafe {
        SetWindowDisplayAffinity(hwnd, WDA_MONITOR).unwrap();
        {
            let _guard = crate::capture_exclusion::CaptureExclusion::new([hwnd]).unwrap();
            let mut current = 0;
            GetWindowDisplayAffinity(hwnd, &mut current).unwrap();
            assert_eq!(current,WDA_EXCLUDEFROMCAPTURE.0);
        }
        let mut current = 0;
        GetWindowDisplayAffinity(hwnd, &mut current).unwrap();
        assert_eq!(current,WDA_MONITOR.0,"must restore the existing policy, not WDA_NONE");
        assert!(crate::capture_exclusion::CaptureExclusion::new([hwnd,HWND::default()]).is_err());
        GetWindowDisplayAffinity(hwnd, &mut current).unwrap();
        assert_eq!(current,WDA_MONITOR.0,"partial failure must roll back already changed windows");
        SetWindowDisplayAffinity(hwnd,WDA_NONE).unwrap();
    }
}

#[tokio::test]
#[ignore = "Windows UIA integration on an isolated fixture, no global keyboard or mouse input"]
async fn checked_background_plan_smoke() {
    use serde_json::json;
    let fixture = fixture_with_style(WS_EX_NOACTIVATE);
    let send = |owner: &str, request| super::request(owner.to_owned(), request, DesktopConfig::default());
    let w = fixture.window;
    let observe = |state: &str, pixels| Request::Observe {
        window: w,
        include_text: true,
        include_screenshot: pixels,
        query: Some("Fixture option".into()),
        until_text: None,
        until_control: Some(json!({"automation_id":"1004","property":"toggle_state","expected":state})),
        timeout_ms: Some(350),
        visible_only: false,
    };
    let first = send("check", observe("off", None)).await.unwrap();
    assert_eq!(first.data["until_control_matched"], true, "{}", first.data);
    assert!(first.images.is_empty());
    assert!(first.data["accessibility"]["tree"].as_str().unwrap().contains("toggle_state=off"));
    let index = first.data["accessibility"]["elements"].as_array().unwrap().iter()
        .find(|el| el["automation_id"] == "1004").unwrap()["index"].clone();
    let step = json!({"kind":"secondary","secondary_action":"check","title":"Check option",
        "element_index":index,"label":"Fixture option",
        "expect":{"kind":"control","automation_id":"1004","property":"toggle_state","expected":"on"}});
    let plan = |id: &Value, steps: Value, done| Request::ExecutePlan {
        plan: serde_json::from_value(json!({"window":w,"screenshot_id":id,"background":true,
            "steps":steps,"done":done})).unwrap(),
        interrupted: Arc::new(AtomicBool::new(false)),
    };
    let checked = send("check", plan(&first.data["screenshot_id"], json!([step,step]), true)).await.unwrap();
    assert_eq!(checked.data["goal_verified"], true, "{}", checked.data);
    assert_eq!(checked.data["step_results"][1]["already_set"], true);
    assert!(checked.images.is_empty());
    let miss = send("check", observe("off", None)).await.unwrap();
    assert_eq!(miss.data["until_control_matched"], false);
    assert_eq!(miss.data["capture_policy"], "automatic_pixels");
    assert!(!miss.images.is_empty(), "{}", miss.data);
    let text_only = send("check", observe("off", Some(false))).await.unwrap();
    assert!(text_only.images.is_empty());
    let mut automatic = Vec::new();
    let mut forced = Vec::new();
    let mut bytes = 0;
    for _ in 0..5 {
        for pixels in [Some(true), None] {
            let started = Instant::now();
            let reply = send("check", observe("on", pixels)).await.unwrap();
            let elapsed = started.elapsed().as_millis();
            assert_eq!(reply.data["until_control_matched"], true);
            if pixels.is_some() {
                forced.push(elapsed);
                bytes += reply.images[0].bytes.len();
            } else {
                automatic.push(elapsed);
                assert!(reply.images.is_empty());
            }
        }
    }
    automatic.sort();
    forced.sort();
    println!("Fixture UIA wait, 5 pairs: auto median {}ms, forced screenshot median {}ms, image bytes 0 vs {bytes}", automatic[2], forced[2]);

    let tid = fixture.thread_id;
    let delayed = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(220));
        unsafe { PostThreadMessageW(tid, WM_APP + 42, Default::default(), Default::default()).unwrap() }
    });
    let mut wait = observe("off", None);
    if let Request::Observe { timeout_ms, .. } = &mut wait {
        *timeout_ms = Some(2500);
    }
    let ready = send("check", wait).await.unwrap();
    delayed.join().unwrap();
    assert_eq!(ready.data["until_control_matched"], true, "{}", ready.data);
    assert!(ready.data["until_control_waited_ms"].as_u64().unwrap() >= 150);
    assert!(ready.images.is_empty());
    let action = Action {
        window: Some(w), action: "secondary".into(), secondary_action: Some("check".into()),
        background: true, screenshot_id: ready.data["screenshot_id"].as_str().map(str::to_owned),
        element_index: Some(index.as_u64().unwrap() as usize), ..Default::default()
    };
    let rechecked = send("check", Request::PerformAndObserve {
        action, verify: Some(json!({"property":"toggle_state","automation_id":"1004","expected":"on"})),
        observe_after:true, include_text:true, include_screenshot:None,
    }).await.unwrap();
    assert_eq!(rechecked.data["observation"]["data"]["capture_policy"], "verified_text", "{}", rechecked.data);
    assert!(rechecked.images.is_empty());
    let tid = fixture.thread_id;
    let popup = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(250));
        unsafe { PostThreadMessageW(tid, WM_APP + 41, Default::default(), Default::default()).unwrap() }
    });
    let interrupted = send("check", plan(&rechecked.data["observation"]["data"]["screenshot_id"],
        json!([{"kind":"wait","title":"Pause","seconds":0.8},step]),true)).await.unwrap();
    popup.join().unwrap();
    assert_eq!(interrupted.data["plan_completed"], false, "{}", interrupted.data);
    assert_eq!(interrupted.data["steps_run"], 1);
    assert_eq!(interrupted.data["operation_completed"], false);
    assert_eq!(interrupted.data["observation"]["data"]["owned_windows"].as_array().unwrap().len(), 1);
    assert_eq!(interrupted.data["goal_verified"], false);
}
