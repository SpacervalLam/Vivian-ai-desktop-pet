//! 在场状态命令

use std::sync::Arc;

use serde_json::json;
use tauri::{Emitter, State};
use crate::presence_delivery::publish_presence;

use crate::state::AppState;

/// 获取指定角色的在场状态
#[tauri::command]
pub fn get_presence_state(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<serde_json::Value, String> {
    let instance = state.get_character(character_id.as_deref())?;
    let presence = &instance.brain.presence;
    let current = presence.current();
    Ok(json!({
        "character_id": presence.char_id(),
        "state": current.as_str(),
        "display_zh": current.display_zh(),
        "can_direct": current.can_direct(),
        "is_in_presence": current.is_in_presence(),
        "since": presence.since(),
        "elapsed_seconds": presence.elapsed_seconds(),
    }))
}

/// 获取所有角色的在场状态
#[tauri::command]
pub fn get_all_presence_states(
    state: State<'_, Arc<AppState>>,
) -> Result<serde_json::Value, String> {
    let characters = state.characters.read().clone();
    let states: Vec<serde_json::Value> = characters
        .iter()
        .map(|(id, inst)| {
            let presence = &inst.brain.presence;
            let current = presence.current();
            json!({
                "character_id": id,
                "state": current.as_str(),
                "display_zh": current.display_zh(),
                "can_direct": current.can_direct(),
                "is_in_presence": current.is_in_presence(),
                "since": presence.since(),
                "elapsed_seconds": presence.elapsed_seconds(),
            })
        })
        .collect();
    Ok(json!(states))
}

/// 手动设置在场状态（设置面板用）
#[tauri::command]
pub async fn set_presence_state(
    character_id: Option<String>,
    target: String,
    state: State<'_, Arc<AppState>>,
    app: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    let instance = state.get_character(character_id.as_deref())?;
    let target_state = crate::presence::PresenceState::from_str(&target);
    let current_state = instance.brain.presence.current();
    let task_in_progress = instance.brain.presence.is_task_in_progress();
    let event = instance.brain.presence.transition(
        target_state,
        crate::presence::PresenceChangeReason::UserInteraction,
    );

    // 任务进行中切回 Online 时，transition 会自动延迟（返回 None + 置 pending_exit）。
    // 这种情况下前端应感知：状态没切，给一个 deferred 反馈。
    if event.is_none() && target_state == crate::presence::PresenceState::Online && task_in_progress {
        let _ = app.emit(
            "presence:wake_deferred",
            serde_json::json!({
                "character_id": instance.brain.presence.char_id(),
                "from_state": current_state.as_str(),
                "task": if current_state == crate::presence::PresenceState::Busy {
                    "knowledge_acquisition"
                } else {
                    "memory_consolidation"
                },
                "hint": "我手上的事还没做完，等我做完就好",
            }),
        );
        return Ok(serde_json::json!({
            "changed": false,
            "deferred": true,
            "current": instance.brain.presence.current().as_str(),
        }));
    }

    if let Some(ref ev) = event {
        if target_state == crate::presence::PresenceState::Online
            && matches!(
                current_state,
                crate::presence::PresenceState::Rest | crate::presence::PresenceState::Offline
            )
        {
            instance.brain.mind.executive.wake_from_rest(chrono::Utc::now().timestamp());
            instance.brain.psychology.set_resting(false);
        }
        publish_presence(&app, &instance, ev);
    }

    state.notify_residency();
    Ok(serde_json::json!({
        "changed": event.is_some(),
        "current": instance.brain.presence.current().as_str(),
    }))
}
