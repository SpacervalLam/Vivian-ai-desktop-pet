use crate::{
    desktop_contract::DesktopConfig,
    desktop_native::{
        self,
        grounding::{Anchor, Captured},
        pixels::FrameRgba,
        Action, Request, WindowTarget,
    },
    speech::{
        moss_screen::{Frame, Pending},
        realtime_voice::RealtimeVoiceManager,
    },
    state::AppState,
    tools::registry::AgentSide,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};
use tauri::{State, WebviewWindow};

fn manager(
    state: &AppState,
    window: &WebviewWindow,
    character: &str,
    call: &str,
) -> Result<Arc<RealtimeVoiceManager>, String> {
    if window.label() != "chat" || character.is_empty() || call.is_empty() {
        return Err("请在当前通话窗口操作".into());
    }
    let manager = state.get_character(Some(character))?.realtime_voice.clone();
    let status = manager.audio_status();
    if status["moss"] != true || status["state"] != "active" || status["call_id"] != call {
        return Err("MOSS 通话已结束".into());
    }
    Ok(manager)
}

fn config(state: &AppState, drive: bool) -> Result<DesktopConfig, String> {
    let cfg = state
        .config
        .read()
        .get_typed("tools.desktop", DesktopConfig::default())
        .bounded();
    let disabled = |name| {
        state
            .tool_system
            .is_tool_disabled(name, AgentSide::Companion)
    };
    if disabled("take_screenshot") || disabled("computer_state") {
        return Err("请先开启截图和电脑观察权限".into());
    }
    if drive && (!cfg.co_drive || disabled("computer_action")) {
        return Err("请先开启双光标共驾和电脑操作权限".into());
    }
    Ok(cfg)
}

async fn perform(owner: String, cfg: DesktopConfig, p: &Pending) -> Result<Value, String> {
    let window = p.window;
    let f = &p.frame.image;
    let pixel = |n: u16, size: u32| ((n as u64 * (size - 1) as u64 + 500) / 1000) as i32;
    let anchor = Anchor::new(
        f,
        pixel(p.args.x, f.frame.width),
        pixel(p.args.y, f.frame.height),
    )?;
    let (x, y) = anchor.point;
    let snapshot = desktop_native::request(
        owner.clone(),
        Request::Observe {
            window,
            include_text: false,
            include_screenshot: Some(false),
            query: None,
            until_text: None,
            until_control: None,
            timeout_ms: None,
            visible_only: false,
        },
        cfg.clone(),
    )
    .await?
    .data;
    if snapshot["blocked_by_dialog"] == true {
        return Err("目标被对话框遮挡".into());
    }
    let id = snapshot["screenshot_id"]
        .as_str()
        .ok_or("无法绑定当前窗口")?
        .to_owned();
    desktop_native::request(
        owner.clone(),
        Request::BindVisual {
            window,
            id: id.clone(),
            anchor,
        },
        cfg.clone(),
    )
    .await?;
    let a = Action {
        action: p.args.action.clone(),
        window: Some(window),
        screenshot_id: Some(id),
        x: Some(x),
        y: Some(y),
        background: true,
        keys: p.args.key.clone(),
        ..Default::default()
    };
    a.validate()?;
    if p.cancelled.load(Ordering::Acquire) {
        return Err("操作已取消".into());
    }
    Ok(desktop_native::request(owner, Request::Perform(a), cfg)
        .await?
        .data)
}

#[tauri::command]
pub async fn moss_screen_control(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    character_id: String,
    call_id: String,
    input: Value,
) -> Result<Value, String> {
    let m = manager(&state, &window, &character_id, &call_id)?;
    let owner = format!("moss:{call_id}");
    let action = input["action"].as_str().ok_or("缺少操作")?;
    let token = input["share"].as_str().unwrap_or_default();
    let id = input["id"].as_str().unwrap_or_default();
    let enabled = input["enabled"] == true;
    if action == "windows" {
        let mut list = desktop_native::request(owner, Request::Windows, config(&state, false)?)
            .await?
            .data;
        let windows = list["windows"].as_array_mut().ok_or("无法读取窗口列表")?;
        windows.retain(|v| {
            v["pid"] != std::process::id()
                && v["on_screen"] == true
                && v["title"].as_str().is_some_and(|s| !s.trim().is_empty())
        });
        return Ok(Value::Array(std::mem::take(windows)));
    }
    let cfg = if matches!(action, "stop" | "reject") || (action == "drive" && !enabled) {
        DesktopConfig::default()
    } else {
        config(&state, action == "approve" || action == "drive")?
    };
    let p = {
        let mut s = m.screen.lock();
        if s.call != call_id {
            return Err("通话已更换".into());
        }
        if action == "desktop" {
            return s.start(None);
        }
        if action == "window" {
            let w: WindowTarget =
                serde_json::from_value(input["target"].clone()).map_err(|_| "请选择窗口")?;
            if w.pid == 0 || w.id == 0 || w.pid == std::process::id() {
                return Err("请重新选择窗口".into());
            }
            return s.start(Some(w));
        }
        s.check(token)?;
        match action {
            "status" => return Ok(s.status()),
            "stop" => {
                s.stop();
                return Ok(Value::Null);
            }
            "drive" => {
                s.drive(enabled)?;
                return Ok(Value::Null);
            }
            "publish" => {
                let serial = input["serial"]
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or("缺少帧序号")?;
                let bytes = input["encoded"]
                    .as_str()
                    .filter(|b| b.len() < 1_400_000)
                    .ok_or("无效画面")?;
                s.publish(serial, STANDARD.decode(bytes).map_err(|_| "无效编码")?)?;
                return Ok(Value::Null);
            }
            "approve" | "reject" if s.drive => {
                let p = s
                    .pending
                    .as_mut()
                    .filter(|p| {
                        p.id == id && !p.executing && p.frame.at.elapsed() < Duration::from_secs(20)
                    })
                    .ok_or("请求已过期或已处理")?;
                if action == "reject" {
                    s.finish("user declined; no input; do not retry");
                    return Ok(Value::Null);
                }
                p.executing = true;
                p.clone()
            }
            _ => return Err("无效的共享操作".into()),
        }
    };
    let result = tokio::select! {
        biased;
        _=async{while !p.cancelled.load(Ordering::Acquire){tokio::time::sleep(Duration::from_millis(10)).await;}}=>return Err("已取消操作".into()),
        r=perform(owner,cfg,&p)=>r
    };
    let mut s = m.screen.lock();
    s.check(token)?;
    if !s.pending.as_ref().is_some_and(|p| p.id == id) {
        return Err("请求已失效".into());
    }
    let (receipt, outcome) = match &result {
        Ok(v) if v["delivery"] == "virtual_pointer" => {
            ("virtual pointer positioned, no input", "pointer")
        }
        Ok(v) if v["input_sent"] == true && v["region_changed"] == true => (
            "background input sent, region changed; verify on screen",
            "changed",
        ),
        _ => ("blocked or unverified; stop and do not retry", "unverified"),
    };
    s.finish(receipt);
    if outcome == "unverified" {
        s.drive(false)?;
    }
    result.map(|_| json!({"outcome":outcome}))
}

#[tauri::command]
pub async fn moss_screen_frame(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    character_id: String,
    call_id: String,
    share: String,
    proposal_id: Option<String>,
) -> Result<tauri::ipc::Response, String> {
    let m = manager(&state, &window, &character_id, &call_id)?;
    let cfg = config(&state, false)?;
    let (side, target, samples, serial, frozen) = {
        let mut s = m.screen.lock();
        s.check(&share)?;
        if s.call != call_id || s.side < 2 {
            return Err("视频未就绪".into());
        }
        let frozen = if let Some(id) = &proposal_id {
            Some(
                s.pending
                    .as_ref()
                    .filter(|p| p.id == *id)
                    .ok_or("请求已取消")?
                    .frame
                    .clone(),
            )
        } else {
            s.serial = s.serial.wrapping_add(1);
            None
        };
        (
            s.side,
            s.window,
            s.mic_clock.load(Ordering::Relaxed),
            s.serial,
            frozen,
        )
    };
    let frame = if let Some(frame) = frozen {
        frame
    } else {
        let at = Instant::now();
        let image = if let Some(window) = target {
            let (tx, rx) = tokio::sync::oneshot::channel();
            desktop_native::request(
                format!("moss:{call_id}"),
                Request::ShareFrame { window, tx },
                cfg,
            )
            .await?;
            rx.await.map_err(|_| "窗口捕获中断")?
        } else {
            let f = crate::screen_capture::capture_desktop().await?;
            Captured {
                frame: FrameRgba {
                    width: f.width,
                    height: f.height,
                    rgba: f.rgba,
                },
                origin: (0, 0),
            }
        };
        Frame {
            image: Arc::new(image),
            at,
            samples,
            serial,
        }
    };
    let preview = frame.clone();
    let bytes = tokio::task::spawn_blocking(move || preview.render(side))
        .await
        .map_err(|e| e.to_string())??;
    let mut s = m.screen.lock();
    s.check(&share)?;
    if proposal_id.is_none() && s.serial == serial {
        s.staging = Some(frame);
    }
    Ok(tauri::ipc::Response::new(bytes))
}
