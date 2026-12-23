//! 灵动岛（chat window 顶部黑色胶囊）用的媒体查询、播控与来源跳转命令。

use std::sync::Arc;
use serde_json::{json, Value};
use tauri::State;
use crate::state::AppState;
use crate::world::music::{MusicSource, PlaybackAction};

/// 当前系统正在播放的媒体（供 chat window 灵动岛展示）。
///
/// 只读内存缓存，不触发 SMTC 读取，可按秒级轮询。无播放时为 `null`。
#[tauri::command]
pub fn companion_now_playing(state: State<'_, Arc<AppState>>) -> Value {
    let music = state.world_provider.now_playing().map(|snapshot| {
        let mut value = json!(&snapshot);
        value["artwork_data_url"] = json!(snapshot.artwork_data_url);
        value
    });
    json!({ "music": music })
}

/// 当前媒体语义判别结果（音乐/视频/语音/直播/游戏/未知），供桌宠律动门控读取。
#[tauri::command]
pub fn companion_media_semantics(state: State<'_, Arc<AppState>>) -> Value {
    serde_json::to_value(state.world_provider.media_verdict()).unwrap_or(Value::Null)
}

/// 灵动岛媒体播控（播放/暂停、上一首、下一首）。
#[tauri::command]
pub async fn companion_media_control(
    action: String,
    source_app: Option<String>,
) -> Result<Value, String> {
    let parsed = PlaybackAction::parse(action.trim())
        .ok_or_else(|| format!("不支持的媒体控制动作: {}", action))?;
    let target = source_app
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().count() <= 512);
    let snapshot = MusicSource::new()
        .control(parsed, target)
        .await
        .map_err(|e| e.to_string())?;
    let music = snapshot.map(|snap| {
        let mut value = json!(&snap);
        value["artwork_data_url"] = json!(snap.artwork_data_url);
        value
    });
    Ok(json!({ "music": music }))
}

/// 把正在播放的来源应用切到前台（灵动岛点击）。
///
/// `source_app` 是 SMTC 给出的 AUMID；窗口枚举是阻塞调用，放 `spawn_blocking`。
#[tauri::command]
pub async fn companion_focus_media_source(source_app: String) -> Result<String, String> {
    let app = source_app.trim().to_string();
    if app.is_empty() || app.chars().count() > 512 {
        return Err("媒体来源信息无效。".to_string());
    }
    tokio::task::spawn_blocking(move || crate::media_focus::focus(&app))
        .await
        .map_err(|e| e.to_string())?
}
