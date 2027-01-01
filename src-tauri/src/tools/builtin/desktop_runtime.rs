//! Serial desktop input with bounded process lifetime and user-input yielding.
use crate::desktop_contract::{DesktopConfig, ScreenBounds};
use tauri::Manager;
use crate::tools::types::{ToolResult, ToolUseContext};

pub(super) fn takeover_result(ctx: &ToolUseContext) -> ToolResult {
    if ctx.agent_kind == "work" {
        ctx.desktop_interrupted.store(true, std::sync::atomic::Ordering::Release);
    }
    if let Some(handle) = super::system_ops::APP_HANDLE.read().clone() {
        use tauri::Emitter;
        let _ = handle.emit(
            "toast:show",
            serde_json::json!({
                "message": "已交回桌面控制权，操作已安全暂停",
                "type": "info",
                "duration": 3200,
                "key": chrono::Utc::now().timestamp_millis(),
                "character_id": (!ctx.char_id.is_empty()).then_some(ctx.char_id.as_str()),
            }),
        );
    }
    ToolResult::standard_error(
        crate::desktop_native::TAKEOVER,
        Some("ExecutionInterrupted"),
        Some(serde_json::json!({"user_takeover":true,"retry":false})),
    )
}


pub fn config() -> DesktopConfig {
    let handle = super::system_ops::APP_HANDLE.read().clone();
    handle.and_then(|handle| handle.try_state::<std::sync::Arc<crate::state::AppState>>()
        .map(|state| state.config.read().get_typed("tools.desktop", DesktopConfig::default())))
        .unwrap_or_default().bounded()
}

pub fn screen_bounds() -> Result<ScreenBounds, String> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN};
        let bounds = unsafe { ScreenBounds {left:GetSystemMetrics(SM_XVIRTUALSCREEN),top:GetSystemMetrics(SM_YVIRTUALSCREEN),width:GetSystemMetrics(SM_CXVIRTUALSCREEN),height:GetSystemMetrics(SM_CYVIRTUALSCREEN)} };
        if bounds.width <= 0 || bounds.height <= 0 { return Err("Cannot read desktop bounds".into()); }
        Ok(bounds)
    }
    #[cfg(not(windows))]
    { Err("Native desktop input is currently supported on Windows only; use the browser bridge on this platform".into()) }
}

pub fn validate_point(x:i64,y:i64) -> Result<(),String> {
    if screen_bounds()?.contains(x,y) { Ok(()) } else { Err("Coordinates are outside the physical virtual desktop".into()) }
}
