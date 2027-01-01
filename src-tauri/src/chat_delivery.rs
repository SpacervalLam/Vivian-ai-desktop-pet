//! In-app private text delivery for proactive messages and explicit tool sends.
use crate::state::AppState;
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};

pub(crate) fn emit_channel_activity(app: &tauri::AppHandle, character_id: &str, channel: &str) {
    if matches!(channel, "wechat" | "direct" | "broadcast") {
        let _ = app.emit(
            "chat:channel_activity",
            json!({ "character_id": character_id, "channel": channel }),
        );
    }
}

/// Both proactive paths and explicit tool sends use the same history/event/banner contract.
pub(crate) fn deliver_chat_message(
    app: &AppHandle,
    char_id: &str,
    content: &str,
) -> Result<String, String> {
    let content = content.trim();
    if content.is_empty() {
        return Err("消息内容不能为空".into());
    }
    let state = app.try_state::<Arc<AppState>>().ok_or("应用状态尚未就绪")?;
    let character = state.get_character(Some(char_id))?;
    let mut message = crate::types::response::ChatMessage::assistant(content);
    message.meta = Some(crate::messages::MessageMeta::assistant().with_channel("wechat"));
    let manager = &crate::conversation::CONVERSATION_MANAGER;
    let session = manager
        .start_or_continue("user", char_id, content)
        .unwrap_or_else(|| manager.force_new_session("user", char_id, content));
    manager.set_user_channel(char_id, "wechat");
    let receipt = character
        .brain
        .dialogue
        .record_in_session(
            message,
            json!({ "session_id": session.id, "utterance_id": uuid::Uuid::new_v4().to_string() }),
            Some(session.id.clone()),
        )
        .ok_or("消息未写入私聊历史")?;
    emit_channel_activity(app, char_id, "wechat");
    // Hidden/suspended windows recover from history. Never report the saved message as unsent
    // on an event error, which would invite duplicate retries.
    if let Err(e) = app.emit(
        "chat:assistant_message",
        chat_payload(char_id, content, &receipt.id),
    ) {
        tracing::warn!("ChatWindow event failed; message retained in history: {e}");
    }
    let visible = app
        .get_webview_window("chat")
        .and_then(|win| win.is_visible().ok())
        .unwrap_or(false);
    if !visible {
        let preview: String = content.chars().take(60).collect();
        crate::webview_lifecycle::emit_message_banner(
            app,
            json!({
                "character_id": char_id, "preview": preview, "kind": "proactive",
                "timestamp": chrono::Local::now().timestamp() as f64,
            }),
        );
        crate::remote::push_toast(
            "proactive",
            "智能体消息",
            &preview,
            char_id,
            json!({"kind":"proactive"}),
        );
    }
    Ok(session.id)
}

fn chat_payload(char_id: &str, content: &str, entry_id: &str) -> Value {
    json!({"character_id":char_id,"content":content,"channel":"wechat","entry_id":entry_id,
        "timestamp":chrono::Local::now().to_rfc3339()})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_payload_has_explicit_character_channel_and_time() {
        let payload = chat_payload("nana", "留给你稍后看", "entry-a");
        assert_eq!(payload["entry_id"], "entry-a");
        assert_eq!(payload["channel"], "wechat");
        assert_eq!(payload["character_id"], "nana");
        assert_eq!(payload["content"], "留给你稍后看");
        assert!(payload["timestamp"].as_str().is_some());
    }
}
