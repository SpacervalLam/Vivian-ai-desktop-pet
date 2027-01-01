//! Apply an accepted presence transition to memory, desktop windows and listeners.
use crate::state::AppState;
use std::sync::Arc;
use tauri::{Emitter, Manager};

/// 把一次状态迁移写进角色记忆（fire-and-forget）：时间轴上显示为 `presence_log` 节点。
///
/// 记忆文本始终取自 [`crate::presence::PresenceManager::memory_text`]，各入口不各自拼。
pub(crate) fn record_presence_memory(
    brain: &crate::brain::Brain,
    char_id: &str,
    event: &crate::presence::PresenceEvent,
) {
    let memory = brain.memory.clone();
    let text = brain.presence.memory_text(event);
    let speaker = char_id.to_string();
    tokio::spawn(async move {
        use crate::memory::types::MemoryType;
        let meta = serde_json::json!({
            "channel": "presence",
            "speaker": speaker,
            "listener": speaker,
            "perspective": "speaker",
        });
        let _ = memory
            .add_memory_with_metadata(
                &text,
                MemoryType::ShortTerm,
                0.4,
                vec!["presence_log".to_string(), "assistant".to_string()],
                meta,
            )
            .await;
    });
}

pub(crate) fn publish_presence(
    app: &tauri::AppHandle,
    instance: &crate::state::CharacterInstance,
    ev: &crate::presence::PresenceEvent,
) {
    // 内心独白信号：从 Rest/Offline → Online 时触发"醒来"思绪
    let to_state = crate::presence::PresenceState::from_str(&ev.to);
    let from_state = crate::presence::PresenceState::from_str(&ev.from);
    if matches!(to_state, crate::presence::PresenceState::Online)
        && matches!(
            from_state,
            crate::presence::PresenceState::Rest | crate::presence::PresenceState::Offline
        )
    {
        instance.brain.proactive.signal_waking_up();
    }
    // → Rest/Offline 时触发"要去休息"思绪
    if matches!(
        to_state,
        crate::presence::PresenceState::Rest | crate::presence::PresenceState::Offline
    ) {
        instance
            .brain
            .proactive
            .signal_going_to_rest(match to_state {
                crate::presence::PresenceState::Rest => "累了想休息一下",
                _ => "有点想离线独处一会儿",
            });
    }

    record_presence_memory(&instance.brain, instance.brain.presence.char_id(), ev);

    let char_id_for_win = instance.brain.presence.char_id().to_string();
    if matches!(from_state, crate::presence::PresenceState::Offline) {
        if let Some(win) = app.get_webview_window(&char_id_for_win) {
            crate::webview_lifecycle::thaw_webview(&win);
        }
    }

    let _ = app.emit(
        "presence:changed",
        serde_json::json!({
            "character_id": instance.brain.presence.char_id(),
            "from": ev.from,
            "to": ev.to,
            "reason": ev.reason,
        }),
    );

    // 后端直接联动 桌宠 窗口可见性（与 proactive.rs 自动触发路径保持一致）：
    // - 切到 Offline：hide 窗口
    // - 从 Offline 切回 Online：show 窗口
    if let Some(win) = app.get_webview_window(&char_id_for_win) {
        if matches!(to_state, crate::presence::PresenceState::Offline) {
            let _ = win.hide();
            let active_id = app
                .try_state::<Arc<AppState>>()
                .map(|s| s.active_character_id.read().clone());
            if active_id.as_deref() == Some(char_id_for_win.as_str()) {
                crate::webview_lifecycle::set_webview_low_memory(&win, true);
            } else {
                crate::webview_lifecycle::freeze_webview(&win);
            }
            tracing::info!(
                "[Presence:{}] set_presence_state 后端联动 hide 窗口（Offline）",
                char_id_for_win
            );
        } else if matches!(from_state, crate::presence::PresenceState::Offline) {
            let _ = win.show();
            if ev.reason != "personal_needs" {
                let _ = win.set_focus();
            }
            tracing::info!(
                "[Presence:{}] set_presence_state 后端联动 show 窗口（从 Offline 恢复）",
                char_id_for_win
            );
        }
    }
}
