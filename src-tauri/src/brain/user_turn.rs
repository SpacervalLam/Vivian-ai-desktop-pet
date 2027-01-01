//! Shared admission and settlement for desktop and mobile user messages.
//! Callers hold the character generation lock until the session guard drops.
use std::sync::Arc;
use crate::conversation::{Conversation, CONVERSATION_MANAGER};
use crate::error::VivianResult;
use crate::state::AppState;
use crate::types::AiResponse;

pub(crate) fn begin(
    state: &AppState, brain: &super::Brain, char_id: &str, channel: &str, message: &str,
) -> (Conversation, crate::utils::TurnGuard) {
    let conv = CONVERSATION_MANAGER.start_or_continue("user", char_id, message)
        .unwrap_or_else(|| CONVERSATION_MANAGER.force_new_session("user", char_id, message));
    CONVERSATION_MANAGER.touch_user_message(char_id);
    CONVERSATION_MANAGER.set_user_channel(char_id, channel);
    brain.presence.record_user_interaction();
    let guard = state.session_coordinator.enter_user_turn(char_id, &conv.id, &brain.memory, &brain.dialogue);
    (conv, guard)
}

/// 会话关闭时触发 Episode 封包，让经历边界对齐会话边界
///
/// 从 Conversation 提取 topic/timestamps/memory_ids，调 EpisodeStore::seal_episode。
/// 若 EpisodeStore 未初始化或会话无记忆，静默跳过。
fn seal_episode_on_close(
    brain: &crate::brain::Brain,
    conv: &crate::conversation::Conversation,
) {
    let Some(ep_store) = brain.memory.episode_store() else {
        return;
    };
    let memory_ids = crate::conversation::CONVERSATION_MANAGER.get_session_memory_ids(&conv.id);
    if memory_ids.is_empty() && conv.rounds == 0 {
        return;
    }
    // timestamps 至少包含会话起止时间，importances 用默认值
    let timestamps = vec![conv.created_at, conv.last_active_at];
    let importances = vec![0.5];
    let topic = if conv.topic.is_empty()
        || conv.topic == "(无话题)"
        || conv.topic == crate::conversation::manager::TOPIC_PENDING
    {
        None
    } else {
        Some(conv.topic.clone())
    };
    let episode = ep_store.seal_episode(
        memory_ids,
        &timestamps,
        &importances,
        topic,
        None,
        &[],
    );
    tracing::debug!(
        "[Episode] 会话 {} 封包为 Episode {}",
        conv.id,
        episode.episode_id
    );

}

// At most one optional close judgment per character; new input cancels the old one.
static CLOSE_JOBS: once_cell::sync::Lazy<parking_lot::Mutex<std::collections::HashMap<String, tokio::task::JoinHandle<()>>>> =
    once_cell::sync::Lazy::new(Default::default);
pub(crate) fn cancel_close(character: &str) {
    if let Some(job) = CLOSE_JOBS.lock().remove(character) { job.abort(); }
}
fn schedule_close(state: &AppState, brain: crate::brain::Brain, lock: Arc<tokio::sync::Mutex<()>>,
    character: &str, message: &str, reply: &str) {
    let Some(conv) = crate::conversation::CONVERSATION_MANAGER.get("user", character).filter(|c| c.is_alive()) else { return; };
    let router = state.model_router.read().as_ref().map(|router| Arc::new(router.clone()));
    let history: Vec<String> = brain.dialogue.get_history().iter().rev().take(6)
        .map(|m| m.content.clone()).collect::<Vec<_>>().into_iter().rev().collect();
    let message = message.to_owned(); let reply = reply.to_owned();
    let priority = state.session_coordinator.background_priority();
    let input_revision = priority.revision();
    let mut jobs = CLOSE_JOBS.lock();
    if let Some(old) = jobs.remove(character) { old.abort(); }
    let job = tokio::spawn(async move {
        let judge = crate::dialogue::intent_judge::IntentJudge::new(router);
        let reason = if let Some(reason) = judge.judge_close_reason(&message, &history).await { Some(reason) }
            else { judge.judge_close_reason(&reply, &history).await };
        let Some(reason) = reason else { return; };
        // The generation lock protects presence and working-memory side effects too.
        let closed = {
            let Ok(_guard) = lock.try_lock() else { return; };
            if priority.revision() != input_revision { return; }
            let Some(closed) = crate::conversation::CONVERSATION_MANAGER.close_if_current(&conv.id, conv.user_turn_revision, reason) else { return; };
            seal_episode_on_close(&brain, &closed);
            // Temporary thoughts must expire even when episode storage is unavailable.
            brain.mind.clear_working_memory();
            if matches!(reason, crate::conversation::CloseReason::Interrupted | crate::conversation::CloseReason::GoodBye) {
                let _ = brain.presence.transition(crate::presence::PresenceState::Busy, crate::presence::PresenceChangeReason::UserLeft);
            }
            closed
        };
        maybe_mark_open_loop(&closed, &brain).await;
    });
    jobs.insert(character.into(), job);
}

/// 用户内容入向量知识库（fire-and-forget，失败只记日志）。
/// 文件消息与网页链接互斥：文件消息按 `[文件：name]\n<body>` 剥离前缀后入库。
pub(crate) fn ingest_user_content(
    brain: &crate::brain::Brain,
    message: &str,
    file_metadata: Option<&serde_json::Value>,
) {
    let memory = brain.memory.clone();
    let msg_for_kb = message.to_string();
    let file_meta_for_kb = file_metadata.cloned();
    tokio::spawn(async move {
        if let Some(meta) = file_meta_for_kb {
            if let Some(file_name) = meta.get("file_name").and_then(|v| v.as_str()) {
                let prefix = format!("[文件：{}]\n", file_name);
                let content = if msg_for_kb.starts_with(&prefix) {
                    msg_for_kb[prefix.len()..].to_string()
                } else {
                    msg_for_kb.clone()
                };
                if !content.trim().is_empty() {
                    let title = format!("文件：{}", file_name);
                    match memory
                        .add_knowledge_document(
                            &title,
                            &content,
                            vec!["user_file".to_string()],
                            "user_file",
                            Some(-1),
                        )
                        .await
                    {
                        Ok(item) => tracing::info!(
                            "[Knowledge] 用户文件「{}」已入库，memory_id={}",
                            file_name,
                            item.id
                        ),
                        Err(e) => tracing::warn!("[Knowledge] 文件入库失败: {e}"),
                    }
                }
            }
        } else if let Some(url) = crate::network::url_fetcher::extract_first_url(&msg_for_kb) {
            tracing::info!("[Knowledge] 检测到用户分享链接，开始抓取: {}", url);
            match crate::network::url_fetcher::fetch_page(&url).await {
                Ok(page) => {
                    match memory
                        .add_knowledge_document(
                            &page.title,
                            &page.text,
                            vec!["user_link".to_string()],
                            "user_link",
                            Some(-1),
                        )
                        .await
                    {
                        Ok(item) => tracing::info!(
                            "[Knowledge] 用户链接「{}」已入库，memory_id={}",
                            page.title,
                            item.id
                        ),
                        Err(e) => tracing::warn!("[Knowledge] 链接入库失败: {e}"),
                    }
                }
                Err(e) => tracing::warn!("[Knowledge] 抓取链接 {} 失败: {}", url, e),
            }
        }
    });
}

/// 按本轮 response_mode 更新会话能量/连续性，并调度关闭意图判断。
/// 必须在 think_lock 仍被持有时调用。
pub(crate) fn finish_conversation_round(
    state: &AppState,
    brain: &crate::brain::Brain,
    think_lock: Arc<tokio::sync::Mutex<()>>,
    char_id: &str,
    conv_id: &str,
    message: &str,
    result: &VivianResult<AiResponse>,
) {
    let response_mode = result.as_ref().ok().map(|r| r.response_mode.clone()).unwrap_or_else(|| "speak".to_string());
    let reply_text = result.as_ref().ok().map(|r| r.text.clone()).unwrap_or_default();
    let mode = crate::conversation::ResponseMode::from_str(&response_mode);
    let _ = crate::conversation::CONVERSATION_MANAGER.update_after_round(
        conv_id,
        mode,
        if mode.needs_speech() { Some(&reply_text) } else { None },
        message,
    );
    schedule_close(state, brain.clone(), think_lock, char_id, message, &reply_text);
}

/// Open Loop 检测的调用包装：从 brain 取出 router 后转发到 conversation 模块
async fn maybe_mark_open_loop(
    conv: &crate::conversation::Conversation,
    brain: &crate::brain::Brain,
) {
    crate::conversation::maybe_mark_open_loop(conv, &brain.memory, &brain.router).await;
}
