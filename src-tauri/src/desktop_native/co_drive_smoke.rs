//! Requires cargo build --manifest-path src-tauri/runtime-contracts/Cargo.toml --bin co_drive_fixture.
use super::*;
use ::windows::Win32::Foundation::POINT;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};

struct Canvas(Child);
impl Drop for Canvas {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn background_fixture(covered: bool) -> (Canvas, WindowTarget) {
    let exe = std::env::current_exe().unwrap();
    let path = exe
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("co_drive_fixture.exe");
    let mut command = Command::new(path);
    if covered {
        command.arg("--covered");
    }
    let mut process = Canvas(
        command
            .stdout(Stdio::piped())
            .spawn()
            .expect("Build the co_drive_fixture test binary first"),
    );
    let out = process.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(BufReader::new(out).lines().next());
    });
    let id = rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap()
        .unwrap()
        .parse()
        .unwrap();
    let w = WindowTarget {
        id,
        pid: process.0.id(),
    };
    (process, w)
}

fn read_canvas(w: WindowTarget, code: u32) -> usize {
    unsafe {
        let child = GetWindow(HWND(w.id as *mut _), GW_CHILD).unwrap();
        let mut pid = 0;
        GetWindowThreadProcessId(child, Some(&mut pid));
        assert_eq!(pid, w.pid);
        SendMessageW(child, WM_APP + code, None, None).0 as usize
    }
}
fn user_state() -> (HWND, HWND, i32, i32) {
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let mut p = POINT::default();
    unsafe {
        GetGUIThreadInfo(0, &mut info).unwrap();
        GetCursorPos(&mut p).unwrap();
        (GetForegroundWindow(), info.hwndFocus, p.x, p.y)
    }
}

#[tokio::test]
#[ignore = "requires a stationary test desktop; sends messages only to its own canvas"]
async fn co_drive_inactive_child() {
    check_canvas(false).await;
    check_canvas(true).await;
}
async fn check_canvas(covered: bool) {
    let (_fixture, w) = background_fixture(covered);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let owner = "co-drive-test";
    let initial = user_state();
    assert_ne!(initial.0 .0 as i64, w.id);
    for (kind, color, expected) in [
        ("move", "#DE285C", 0),
        ("click", "#DE285C", 1),
        ("click", "#42CA48", 2),
        ("key", "#42CA48", 2),
    ] {
        let q = grounding::Query::parse(&serde_json::json!({"color":color})).unwrap();
        let found = grounding::locate(owner.into(), w, q, DesktopConfig::default())
            .await
            .unwrap()
            .data;
        assert_eq!(found["found"], true, "{found}");
        let a = Action {
            action: kind.into(),
            background: true,
            keys: (kind == "key").then(|| "right".into()),
            window: Some(w),
            screenshot_id: Some(found["screenshot_id"].as_str().unwrap().into()),
            x: Some(found["x"].as_i64().unwrap() as i32),
            y: Some(found["y"].as_i64().unwrap() as i32),
            ..Default::default()
        };
        let run = |a: Action| {
            let request = if covered {
                Request::PerformAndObserve {
                    action: a,
                    verify: None,
                    observe_after: true,
                    include_text: false,
                    include_screenshot: Some(true),
                }
            } else {
                Request::Perform(a)
            };
            super::super::request(owner.into(), request, DesktopConfig::default())
        };
        assert!(run(Action {
            x: a.x.map(|x| x + 1),
            ..a.clone()
        })
        .await
        .is_err());
        let reply = run(a.clone()).await.unwrap();
        let receipt = if covered && kind != "move" {
            assert!(
                reply.data["observation"]["success"] == true,
                "{}",
                reply.data
            );
            assert!(!reply.images.is_empty());
            assert_eq!(
                reply.data["operation_completed"],
                reply.data["action_result"]["operation_completed"]
            );
            &reply.data["action_result"]
        } else {
            &reply.data
        };
        eprintln!("{kind} {receipt}");
        assert_eq!(receipt["input_sent"], kind != "move");
        if kind == "move" {
            assert_eq!(receipt["visible"], !covered);
        }
        assert_eq!(
            receipt["operation_completed"],
            expected < 2 || kind == "key"
        );
        assert_eq!(read_canvas(w, 36), usize::from(kind == "key"));
        assert_eq!(read_canvas(w, 37), usize::from(kind == "key"));
        assert_eq!(receipt["goal_verified"], false);
        if kind != "move" {
            assert_eq!(receipt["retry"], false);
            assert_eq!(receipt["delivery"], "window_message");
        }
        assert!(run(a).await.is_err());
        assert_eq!(read_canvas(w, 33), expected);
        assert_eq!(read_canvas(w, 34), expected);
        if expected > 0 {
            let p = read_canvas(w, 35) as i32;
            eprintln!("child logical point ({}, {})", p & 65535, p >> 16);
            assert!(((p & 65535) - 70).abs() <= 2 && ((p >> 16) - 45).abs() <= 2);
        }
        assert_eq!(
            initial,
            user_state(),
            "foreground, focus or mouse position changed"
        );
    }
}
