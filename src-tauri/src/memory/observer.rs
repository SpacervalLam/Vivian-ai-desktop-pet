//! 旁观者（室友）视角的第二手对话记忆。
//!
//! 只统一元数据骨架与写入告警：哪些对话该被旁观、在哪个渠道，由调用方决定。
//! 记入旁观者自己的 MemoryManager，`known_by` 指向旁观者，确保它之后能召回这条见闻。

use serde_json::json;

use crate::memory::manager::MemoryManager;
use crate::memory::types::MemoryType;

/// 旁观记忆的固定分类标签。
const TAGS: [&str; 4] = ["dialogue", "observer", "overheard", "bystander"];

/// 一条旁观记录：谁在什么渠道对谁说了什么。
pub struct ObservedTurn<'a> {
    pub channel: &'a str,
    pub speaker: &'a str,
    pub listener: &'a str,
    pub observer_id: &'a str,
    /// 原消息 (id, 时间戳)；被动旁听的主动消息没有原消息。
    pub source: Option<(&'a str, f64)>,
    pub importance: f64,
    /// 附加标签（如 `proactive`）。
    pub extra_tags: &'a [&'a str],
    /// 日志里的场景描述（如「用户发言」）。
    pub log_label: &'a str,
}

/// 写入一条旁观记忆。失败只告警：旁观是旁路，不能影响主对话的结果。
pub async fn record(memory: &MemoryManager, content: &str, turn: ObservedTurn<'_>) {
    let mut meta = json!({
        "channel": turn.channel,
        "speaker": turn.speaker,
        "listener": turn.listener,
        "perspective": "observer",
        "knowledge_source": "observed",
        "reliability": "second_hand",
        "observer_id": turn.observer_id,
        "known_by": [turn.observer_id],
        "utterance_format": "plain",
    });
    if let Some((message_id, timestamp)) = turn.source {
        meta["source_message_ids"] = json!([message_id]);
        meta["source_timestamp"] = json!(timestamp);
    }
    let tags = TAGS
        .iter()
        .chain(turn.extra_tags)
        .map(|tag| (*tag).to_string())
        .collect();
    if let Err(error) = memory
        .add_memory_with_metadata(content, MemoryType::CasualConversation, turn.importance, tags, meta)
        .await
    {
        tracing::warn!(
            "[Observer] 旁观者 {} 写入{}旁观记忆失败: {error}",
            turn.observer_id,
            turn.log_label
        );
    }
}
