//! 对话管理 - 维护聊天历史并提供持久化能力
//!
//! - 缓冲写入（2 秒定时器 + max_buffer_size=10 立即刷新）
//! - 重复检测（UUID + 内容+时间戳+角色，仅比对已落盘尾部 20 条）
//! - 分页查询（offset/limit + has_more）
//! - 持久化：JSONL 追加写（每行一条 HistoryEntry），刷新仅追加新消息，
//!   不再全量重写整个文件；只读取当前 JSONL 存储

pub mod history;
pub mod jsonl_index;
mod voice_patch;
pub mod intent_judge;

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use parking_lot::Mutex;
use tauri::{AppHandle, Emitter};

use crate::error::{VivianError, VivianResult};
use crate::types::response::ChatMessage;

use self::history::ChatMessageHistory;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub role: String,
    pub content: String,
    pub timestamp: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub metadata: serde_json::Value,
}

/// 对话缓冲区 flush 间隔（2 秒），平衡 IO 频率和实时性
const FLUSH_INTERVAL: Duration = Duration::from_secs(2);

fn reflection_context_from_messages(messages: &[ChatMessage]) -> (String, String) {
    let recent: Vec<_> = messages.iter().rev().filter(|m|
        matches!(m.role.as_str(), "user" | "assistant") && !m.content.trim().is_empty()
            && m.tool_calls.is_none()
    ).take(4).collect();
    let reply = recent.iter().find(|m| m.role == "assistant")
        .map(|m| crate::utils::truncate_chars(m.content.trim(), 600)).unwrap_or_default();
    let lines: Vec<_> = recent.iter().rev().map(|m| format!("{}: {}",
        if m.role == "user" { "User" } else { "AI" },
        crate::utils::truncate_chars(m.content.trim(), 100))).collect();
    (reply, lines.join("\n"))
}

#[cfg(test)]
mod reflection_context_tests {
    use super::*;

    #[test]
    fn context_is_bounded_chronological_and_skips_tool_payloads() {
        let mut reply = ChatMessage::assistant("答".repeat(2000));
        reply.reasoning = Some("内部推理".repeat(10000));
        let messages = vec![ChatMessage::user("旧消息"), ChatMessage::user("当前问题"),
            reply, ChatMessage::tool_result("不可发送的工具结果".repeat(10000), "call-1")];
        let (reply, context) = reflection_context_from_messages(&messages);
        assert_eq!(reply.chars().count(), 600);
        assert!(context.find("当前问题").unwrap() < context.find("AI: ").unwrap());
        assert!(!context.contains("工具结果") && !context.contains("内部推理"));
        assert!(context.chars().count() <= 4 * 106);
        assert_eq!(reflection_context_from_messages(&[]), (String::new(), String::new()));
    }

    #[test]
    #[ignore = "controlled local performance measurement"]
    fn reflection_snapshot_performance_baseline() {
        let messages: Vec<_> = (0..50).map(|i| if i % 2 == 0 {
            ChatMessage::user("问".repeat(8000))
        } else { ChatMessage::assistant("答".repeat(8000)) }).collect();
        for _ in 0..3 {
            let started = std::time::Instant::now();
            for _ in 0..100 {
                let history = messages.clone();
                let reply = history.iter().rev().find(|m| m.role == "assistant").unwrap().content.clone();
                let context = history[history.len()-4..].iter().map(|m| format!("{}: {}", m.role,
                    crate::utils::truncate_chars(&m.content, 100))).collect::<Vec<_>>().join("\n");
                std::hint::black_box((history, reply, context));
            }
            let old_us = started.elapsed().as_micros() / 100;
            let started = std::time::Instant::now();
            for _ in 0..100 { std::hint::black_box(reflection_context_from_messages(&messages)); }
            let new_us = started.elapsed().as_micros() / 100;
            let (reply, context) = reflection_context_from_messages(&messages);
            let old_bytes: usize = messages.iter().map(|m| m.content.len()).sum::<usize>() + messages.last().unwrap().content.len();
            println!("reflection_snapshot old_us={old_us} new_us={new_us} old_copied_content_bytes={old_bytes} new_content_bytes={}",
                reply.len() + context.len());
        }
    }
}

pub struct DialogueManager {
    /// 角色 ID（用于持久化路径分桶）
    char_id: String,
    /// 内存中的近期消息（用于上下文构建，限制为 max_history_len）
    messages: Mutex<Vec<ChatMessage>>,
    max_history_len: usize,
    /// 写入缓冲区（待持久化的消息），使用 Mutex 实现内部可变性
    buffer: Mutex<Vec<HistoryEntry>>,
    /// 缓冲区最大大小（超过则立即刷新）
    max_buffer_size: usize,
    /// 后台定时刷新间隔（2 秒）
    flush_interval: Duration,
    /// AppHandle 注入后，add_message 会 emit `dialogue:changed` 事件通知前端刷新
    app_handle: Mutex<Option<AppHandle>>,
    /// 当前消息渠道标记（"wechat" / "direct"），由 send_message_stream 在调用 brain.think 前设置
    current_channel: Mutex<String>,
    /// 当前会话 ID（来自 ConversationManager），由 send_message_stream 在 think 前设置
    ///
    /// 写入 HistoryEntry.session_id，实现对话历史按会话切分。
    /// None 表示本轮未启用会话管理。
    current_session_id: Mutex<Option<String>>,
    /// 已落盘消息的尾部缓存（最近 20 条），供 flush 时重复检测，
    /// 避免每次刷新全量读文件
    written_tail: Mutex<Vec<HistoryEntry>>,
    /// Cross-character utterances already recorded in this character's history.
    recorded_utterances: Mutex<std::collections::HashSet<String>>,
    /// JSONL 就绪标志：首次 flush 前恢复尾部缓存
    jsonl_ready: Mutex<bool>,
    /// 串行化追加、清空和元数据修补，避免整文件重写覆盖新消息。
    history_io: Mutex<()>,
    // Read before history_io or buffer. Only an uninstall can close this instance.
    history_open: parking_lot::RwLock<bool>,
    history_index: Mutex<Option<jsonl_index::HistoryIndex>>,
    pub conversation_boundaries: crate::memory::conversation_semantics::ConversationBoundaryStore,
}

impl DialogueManager {
    pub fn new(max_history_len: usize, char_id: &str) -> Self {
        Self {
            char_id: char_id.to_string(),
            messages: Mutex::new(Vec::new()),
            max_history_len,
            buffer: Mutex::new(Vec::new()),
            max_buffer_size: 10,
            flush_interval: FLUSH_INTERVAL,
            app_handle: Mutex::new(None),
            current_channel: Mutex::new("wechat".to_string()),
            current_session_id: Mutex::new(None),
            written_tail: Mutex::new(Vec::new()),
            recorded_utterances: Mutex::new(std::collections::HashSet::new()),
            jsonl_ready: Mutex::new(false),
            history_io: Mutex::new(()),
            history_open: parking_lot::RwLock::new(true),
            history_index: Mutex::new(None),
            conversation_boundaries: crate::memory::conversation_semantics::ConversationBoundaryStore::new(
                crate::utils::path::get_companion_data_dir(char_id).join("history").join("conversation_boundaries.json")),
        }
    }

    /// 创建 Arc 实例并启动后台定时刷新任务（生产环境使用）
    pub fn spawn(max_history_len: usize, char_id: &str) -> Arc<Self> {
        let mgr = Arc::new(Self::new(max_history_len, char_id));
        mgr.start_background_flush();
        mgr
    }

    /// 启动后台定时刷新任务（2 秒间隔，需在 tokio 运行时中调用）
    pub fn start_background_flush(self: &Arc<Self>) {
        let weak: Weak<Self> = Arc::downgrade(self);
        let interval = self.flush_interval;
        let loop_name = format!("dialogue_flush:{}", self.char_id);
        tokio::spawn(async move {
            crate::utils::watchdog::register(
                &loop_name,
                interval.as_secs_f64(),
                None,
            );
            // 跳过第一次立即触发
            let mut ticker = tokio::time::interval(interval);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                crate::utils::watchdog::beat(&loop_name);
                match weak.upgrade() {
                    Some(mgr) => {
                        if let Err(e) = mgr.flush_buffer() {
                            tracing::error!("后台刷新缓冲区失败: {}", e);
                        }
                    }
                    None => {
                        crate::utils::watchdog::unregister(&loop_name);
                        break;
                    }
                }
            }
        });
    }

    /// 注入 AppHandle，启用 add_message 时的 `dialogue:changed` 事件通知
    pub fn set_app_handle(&self, handle: AppHandle) {
        *self.app_handle.lock() = Some(handle);
    }

    /// 设置当前消息渠道（"wechat" / "direct"），影响后续 add_message 写入的 metadata.channel
    pub fn set_channel(&self, channel: &str) {
        *self.current_channel.lock() = channel.to_string();
    }

    /// 设置当前会话 ID（由 send_message_stream 在 think 前调用）
    ///
    /// 传 None 清除会话标记（如 think 结束后重置）。
    pub fn set_session_id(&self, session_id: Option<String>) {
        *self.current_session_id.lock() = session_id;
    }

    /// 获取当前会话 ID
    pub fn get_session_id(&self) -> Option<String> {
        self.current_session_id.lock().clone()
    }

    /// 添加一条消息：同时加入内存近期列表与写入缓冲区
    pub fn add_message(&self, msg: ChatMessage) {
        let Ok(_access) = self.history_access() else { return };
        // 1. 注入当前渠道标记到 ChatMessage.meta（用于工作记忆通道隔离过滤）
        let default_channel = self.current_channel.lock().clone();
        let session_id = self.current_session_id.lock().clone();
        let mut msg_with_channel = msg.clone();
        let meta = msg_with_channel.meta.get_or_insert_with(Default::default);
        if meta.channel.is_none() {
            meta.channel = Some(default_channel.clone());
        }
        // 最终生效的 channel：优先用 msg 自带的，否则用 current_channel
        let effective_channel = meta.channel.clone().unwrap_or_else(|| default_channel.clone());

        // 2. 加入内存近期消息（截断到 max_history_len）
        let mut msgs = self.messages.lock();
        msgs.push(msg_with_channel.clone());
        if msgs.len() > self.max_history_len {
            let drop_count = msgs.len() - self.max_history_len;
            msgs.drain(0..drop_count);
        }
        drop(msgs);

        // 3. 构造 HistoryEntry 并注入最终渠道标记 + 会话 ID
        // 注意：优先用 msg.meta.channel（允许调用方显式指定 proactive/direct 等渠道），
        // 避免主动消息等被默认 wechat 污染导致微信界面错误显示
        let mut entry = Self::message_to_entry(&msg_with_channel, &session_id);
        if let Some(meta) = entry.metadata.as_object_mut() {
            meta.insert("channel".to_string(), serde_json::json!(effective_channel));
        }
        let need_flush = {
            let mut buf = self.buffer.lock();
            buf.push(entry);
            buf.len() >= self.max_buffer_size
        };

        // 4. 缓冲区满则立即刷新
        if need_flush {
            if let Err(e) = self.flush_pending() {
                tracing::error!("缓冲区满触发刷新失败: {}", e);
            }
        }

        // 5. 通知前端对话历史已变更
        if let Some(handle) = self.app_handle.lock().as_ref() {
            let _ = handle.emit(
                "dialogue:changed",
                serde_json::json!({ "character_id": self.char_id }),
            );
        }

        // 6. 注册为统一事件账本的 UserMessage/AgentMessage 事件
        // 对话消息天然是 Event，不仅限于带 metadata 的版本。
        // 根据 role 映射为 sender/receiver，让双角色都能感知到对话发生。
        let now = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
        let occurred_at = msg_with_channel.timestamp.as_ref().map(|at|
            at.timestamp() as f64 + at.timestamp_subsec_nanos() as f64 / 1_000_000_000.0).unwrap_or(now);
        let (sender, receiver) = match msg_with_channel.role.as_str() {
            "user" => ("user".to_string(), self.char_id.clone()),
            "assistant" => (self.char_id.clone(), "user".to_string()),
            _ => ("system".to_string(), "all".to_string()),
        };
        let event_type = match msg_with_channel.role.as_str() {
            "user" => "user_message",
            "assistant" => "agent_message",
            _ => "system_message",
        };
        crate::memory::unified_event_ledger::register_event(
            crate::memory::unified_event_ledger::UnifiedEvent {
            timeline: crate::memory::event_time::EventTimeline {recorded_at:Some(now.max(occurred_at)),..Default::default()},
                id: format!("evt-{}-{}", now as u64, rand::random::<u32>()),
                timestamp: occurred_at,
                sender,
                receiver,
                event_type: event_type.to_string(),
                content_preview: msg_with_channel.content.chars().take(80).collect(),
                context_tags: vec![effective_channel.clone(), "dialogue".to_string()],
                visibility: crate::memory::unified_event_ledger::EventVisibility::Participants,
                associated_char_id: None,
            },
        );
    }

    /// 添加一条带自定义 metadata 的消息
    ///
    /// 用于图片消息等需要在 HistoryEntry.metadata 中附加 `kind`/`image_path` 的场景。
    /// 自定义字段会合并到默认 `{"source":"chat"}` 之上（同名键覆盖）。
    pub fn add_message_with_metadata(&self, msg: ChatMessage, metadata: serde_json::Value) {
        self.record_message(msg, metadata);
    }

    pub(crate) fn record_message(&self, msg: ChatMessage, metadata: serde_json::Value)
        -> Option<crate::types::response::EntryReceipt>
    {
        self.record_in_session(msg, metadata, self.get_session_id())
    }

    /// Background sends have their own session and must not change the interactive
    /// turn's current_session_id. The receipt and the persisted row share the same ID.
    pub(crate) fn record_in_session(
        &self,
        msg: ChatMessage,
        mut metadata: serde_json::Value,
        session_id: Option<String>,
    ) -> Option<crate::types::response::EntryReceipt> {
        let _access = self.history_access().ok()?;
        if metadata.is_object() { metadata["utterance_format"] = serde_json::json!("plain"); }
        // 话轮身份：显式给出 > 跨角色话轮 > 面对面话轮。wechat 私聊轮没有 spoken_turn
        // 上下文，因此取不到话轮 id —— 这正是想要的边界，话轮绑定只发生在"当场说话"的场合。
        let turn_id = metadata.get("utterance_id").and_then(|id| id.as_str()).filter(|id| !id.is_empty())
            .map(str::to_string).or_else(|| metadata.get("speaker").and_then(|speaker| speaker.as_str())
                .and_then(crate::cross_character::current_utterance_id))
            .or_else(|| crate::spoken_turn::utterance_id(&self.char_id));
        // 一个话轮可以承载多条消息：面对面聊到一半掏出手机发图，「发给对方的图」与
        // 「说出口的那句话」同属一轮，若沿用整轮唯一 ID 会互相挤掉。所以图片消息改用
        // 「话轮#类型#uuid」作为自己的身份，其余消息（文本 / 语音 / 文件）保持原口径不变。
        let split_identity = metadata.get("kind").and_then(|v| v.as_str()) == Some("image");
        let message_id = turn_id.as_ref().map(|turn| {
            if split_identity { format!("{}#image#{}", turn, uuid::Uuid::new_v4()) } else { turn.clone() }
        });
        if !split_identity {
            if let Some(id) = &message_id {
                // Deduplicate before updating working memory, persistence, UI or the event ledger.
                if !self.recorded_utterances.lock().insert(id.clone()) { return None; }
            }
        }
        if let Some(turn) = &turn_id { metadata["utterance_id"] = serde_json::json!(turn); }
        // 1. 注入当前渠道标记到 ChatMessage.meta（用于工作记忆通道隔离过滤）
        let default_channel = self.current_channel.lock().clone();
        let mut msg_with_channel = msg.clone();
        let meta = msg_with_channel.meta.get_or_insert_with(Default::default);
        if meta.channel.is_none() {
            meta.channel = Some(default_channel.clone());
        }
        // 从 metadata 提取 kind 注入 msg.meta（与磁盘 HistoryEntry.metadata.kind 对称），
        // 使内存中的 ChatMessage 也携带结构化类型标记，供 prompt 构建/前端渲染区分文件消息。
        if let Some(kind) = metadata.get("kind").and_then(|v| v.as_str()) {
            if meta.kind.is_none() {
                meta.kind = Some(kind.to_string());
            }
        }
        if let Some(sticker)=metadata.get("sticker").and_then(|s|serde_json::from_value(s.clone()).ok()){meta.sticker=Some(sticker);}
        meta.recall_preview = metadata.get("recall_preview").and_then(|value| serde_json::from_value(value.clone()).ok());
        // 场合默认取当前对话渠道：任何工具写消息都自动带上，不靠调用方自觉。
        // 投递面（channel）由调用方声明，场合（venue）由这里兜底，两者正交。
        let venue = metadata.get("venue").and_then(|v| v.as_str()).map(str::to_string)
            .unwrap_or_else(|| default_channel.clone());
        let mut communication = crate::messages::CommunicationContext::from_metadata(&metadata, &self.char_id);
        communication.venue = Some(venue.clone());
        meta.communication = Some(communication);
        // 最终生效的 channel：优先用 msg 自带的，否则用 current_channel
        let effective_channel = meta.channel.clone().unwrap_or_else(|| default_channel.clone());

        // 2. 加入内存近期消息
        let mut msgs = self.messages.lock();
        msgs.push(msg_with_channel.clone());
        if msgs.len() > self.max_history_len {
            let drop_count = msgs.len() - self.max_history_len;
            msgs.drain(0..drop_count);
        }
        drop(msgs);

        // 3. 构造 HistoryEntry 并合并自定义 metadata + 最终渠道标记 + 会话 ID
        let mut entry = Self::message_to_entry(&msg_with_channel, &session_id);
        if let Some(id) = message_id { entry.id = id; }
        let receipt = crate::types::response::EntryReceipt {
            id: entry.id.clone(), session_id, character_id: self.char_id.clone(),
        };
        if let (Some(target), Some(patch)) =
            (entry.metadata.as_object_mut(), metadata.as_object())
        {
            for (k, v) in patch {
                target.insert(k.clone(), v.clone());
            }
        }
        if let Some(meta) = entry.metadata.as_object_mut() {
            meta.insert("channel".to_string(), serde_json::json!(effective_channel));
            // 场合随投递面一起落盘：抽取层据此识别「面对面时发的图」，
            // 而不是「一场微信对话里的图」。
            meta.insert("venue".to_string(), serde_json::json!(venue));
        }
        let need_flush = {
            let mut buf = self.buffer.lock();
            buf.push(entry);
            buf.len() >= self.max_buffer_size
        };
        if need_flush {
            if let Err(e) = self.flush_pending() {
                tracing::error!("缓冲区满触发刷新失败: {}", e);
            }
        }

        // 4. 通知前端对话历史已变更
        if let Some(handle) = self.app_handle.lock().as_ref() {
            let _ = handle.emit(
                "dialogue:changed",
                serde_json::json!({ "character_id": self.char_id }),
            );
        }

        // 5. 直接注册到统一事件账本（独立于角色记忆）
        // 对话消息在写入对话管理器时即成为"事件"，不依赖 MemoryManager 写入。
        // 仅当 metadata 包含 speaker/listener/perspective 时注册。
        let now = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
        let occurred_at = msg_with_channel.timestamp.as_ref().map(|at|
            at.timestamp() as f64 + at.timestamp_subsec_nanos() as f64 / 1_000_000_000.0).unwrap_or(now);
        crate::memory::unified_event_ledger::register_event_from_dialogue(
            &self.char_id,
            &msg_with_channel.content,
            &metadata,
            occurred_at,
        );
        Some(receipt)
    }

    /// 将 ChatMessage 转换为可持久化的 HistoryEntry
    ///
    /// `session_id`：当前会话 ID（来自 ConversationManager），None 表示未启用会话管理。
    pub fn message_to_entry(msg: &ChatMessage, session_id: &Option<String>) -> HistoryEntry {
        let timestamp = msg
            .timestamp
            .map(|t| t.timestamp_millis() as f64 / 1000.0)
            .unwrap_or_else(|| {
                use std::time::{SystemTime, UNIX_EPOCH};
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0)
            });
        HistoryEntry {
            id: format!("{}", uuid::Uuid::new_v4()),
            role: msg.role.clone(),
            content: msg.content.clone(),
            timestamp,
            session_id: session_id.clone(),
            metadata: serde_json::json!({"source": "chat"}),
        }
    }

    pub fn get_history(&self) -> Vec<ChatMessage> {
        let mut history = self.messages.lock().clone();
        // 修复孤立的 tool_call（中断导致 tool_call 无对应 tool_result）
        let repairs = crate::conversation::integrity::ConversationIntegrity::repair(&mut history);
        if !repairs.is_empty() {
            tracing::info!(
                "[DialogueManager] 对话完整性修复：修复了 {} 个孤立的 tool_call",
                repairs.len()
            );
            // 将修复后的消息同步回内存（避免下次 get_history 重复修复）
            *self.messages.lock() = history.clone();
        }
        history
    }

    /// Read-only analyzer context: no tool payloads, images or full-history clones.
    /// This is not provider history; tool-call repair belongs to get_history().
    pub fn reflection_context(&self) -> (String, String) {
        reflection_context_from_messages(&self.messages.lock())
    }

    /// Local speaker selection needs no images, tool payloads or private history.
    pub(crate) fn last_public_speaker(&self) -> Option<(Option<i64>, String)> {
        self.messages.lock().iter().rev().find_map(|entry| {
            let meta = entry.meta.as_ref()?;
            if entry.role != "assistant" || entry.tool_calls.is_some() || meta.channel.as_deref() != Some("broadcast") {
                return None;
            }
            let speaker = meta.communication.as_ref()?.speaker.clone()?;
            Some((entry.timestamp.as_ref().map(|time| time.timestamp_millis()), speaker))
        })
    }

    /// 获取按 channel 过滤的近期消息（用于工作记忆通道隔离）
    ///
    /// 过滤规则：
    /// - 包含 channel 匹配的消息（通过 msg.meta.channel 判断）
    /// - 未指定 channel 的新消息属于 direct
    /// - 排除其他 channel 的消息（如跨角色对话不污染用户对话上下文）
    ///
    /// 当 `channel` 为 None 或 "all" 时返回全部（等价于 get_history）。
    pub fn get_history_filtered_by_channel(&self, channel: Option<&str>) -> Vec<ChatMessage> {
        let history = self.messages.lock().clone();
        match channel {
            None | Some("all") => history,
            Some(target_ch) => history
                .into_iter()
                .filter(|msg| {
                    // 未指定渠道的消息只属于默认 direct 渠道
                    match msg.meta.as_ref().and_then(|m| m.channel.as_deref()) {
                        None => target_ch == "direct",
                        Some(ch) => ch == target_ch,
                    }
                })
                .collect(),
        }
    }

    /// 统计某个时刻之后写入的图片消息条数。
    ///
    /// 面对面发图是「一个动作」：视觉那一半进聊天软件，语言那一半是嘴里这句话。
    /// 抽取层要把两者合成一条场景事实，先得知道这一轮到底发过图没有 —— 这里只提供
    /// 计数，图片路径在 `HistoryEntry.metadata` 里，不在内存消息上。
    /// `since_ms` 为 None 表示拿不到本轮起点（如 wechat 私聊轮），按 0 条处理。
    pub fn image_count_since(&self, since_ms: Option<i64>) -> usize {
        let Some(since) = since_ms else { return 0 };
        self.messages
            .lock()
            .iter()
            .filter(|msg| msg.meta.as_ref().and_then(|m| m.kind.as_deref()) == Some("image"))
            .filter(|msg| {
                msg.timestamp
                    .map(|ts| ts.timestamp_millis() >= since)
                    .unwrap_or(false)
            })
            .count()
    }

    /// 获取用户可见渠道的近期消息（direct/wechat/proactive 及默认 direct 消息）
    ///
    /// 仅排除 `cross_character` 渠道消息，使同一用户在不同入口
    /// （Chat window、侧边栏、微信）切换时共享完整上下文。
    pub fn get_user_visible_history(&self) -> Vec<ChatMessage> {
        self.messages
            .lock()
            .clone()
            .into_iter()
            .filter(|msg| {
                match msg.meta.as_ref().and_then(|m| m.channel.as_deref()) {
                    None => true,
                    Some("cross_character") => false,
                    Some(_) => true,
                }
            })
            .collect()
    }

    /// 获取当前消息渠道（"wechat" / "direct"）
    pub fn get_channel(&self) -> String {
        self.current_channel.lock().clone()
    }

    pub fn clear(&self) {
        self.messages.lock().clear();
    }

    fn history_access(&self) -> std::io::Result<parking_lot::RwLockReadGuard<'_, bool>> {
        let open = self.history_open.read();
        if !*open {
            return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "角色已卸载"));
        }
        Ok(open)
    }

    /// Keep the final flush and package move in one exclusive section. On failure
    /// the instance still accepts messages. Once removed, old timers and delayed
    /// TTS receipts must not touch a reinstalled character's files.
    pub(crate) fn retire_on_uninstall(
        &self,
        keep_data: bool,
        remove: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let mut open = self.history_open.try_write_for(Duration::from_secs(3))
            .ok_or_else(|| "角色正在读写聊天记录，请稍后再卸载".to_string())?;
        if !*open { return Err("角色已卸载".into()); }
        if keep_data {
            self.flush_pending().map_err(|error| format!("保留聊天记录失败: {error}"))?;
        }
        remove()?;
        *open = false;
        self.buffer.lock().clear();
        Ok(())
    }

    /// 刷新缓冲区到磁盘（JSONL 追加写，带尾部重复检测）
    pub fn flush_buffer(&self) -> VivianResult<()> {
        let Ok(_access) = self.history_access() else { return Ok(()) };
        self.flush_pending()
    }

    // Caller holds history_open. Never reacquire a read lock behind a waiting writer.
    fn flush_pending(&self) -> VivianResult<()> {
        let _io = self.history_io.lock();
        // 持锁直到写入成功，防止后台刷新与备份刷新并发或失败时丢失待写消息。
        let mut pending = self.buffer.lock();
        if pending.is_empty() {
            return Ok(());
        }
        let count = pending.len();

        // 2. 首次刷新：恢复尾部缓存
        self.ensure_jsonl_ready();

        // 3. 重复检测（仅比对已落盘尾部 20 条）后逐行序列化
        let mut lines: Vec<String> = Vec::with_capacity(count);
        let mut tail = self.written_tail.lock().clone();
        {
            for msg in pending.iter() {
                if Self::is_duplicate(msg, tail.as_slice()) {
                    tracing::debug!("检测到重复消息，跳过: {}", msg.id);
                    continue;
                }
                let line = match serde_json::to_string(msg) {
                    Ok(l) => l,
                    Err(e) => {
                        return Err(VivianError::Io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData, e,
                        )));
                    }
                };
                lines.push(line);
                tail.push(msg.clone());
                while tail.len() > 20 {
                    tail.remove(0);
                }
            }
        }
        if lines.is_empty() {
            pending.clear();
            return Ok(());
        }

        // 4. 追加写：单次 write_all 写入全部新行
        let path = self.history_jsonl_file();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut file = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)?;
        let mut buf = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
        for line in lines {
            buf.push_str(&line);
            buf.push('\n');
        }
        let original_len = file.metadata()?.len();
        let original_modified = jsonl_index::file_modified(&path);
        if original_len > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0u8; 1]; file.read_exact(&mut last)?;
            if last[0] != b'\n' { buf.insert(0, '\n'); }
        }
        if let Err(e) = file.write_all(buf.as_bytes()).and_then(|_| file.sync_all()) {
            tracing::error!("刷新缓冲区失败: {}", e);
            // 回滚部分写入；缓冲区及去重缓存只在成功后提交。
            file.set_len(original_len)?;
            return Err(VivianError::Io(e));
        }
        *self.written_tail.lock() = tail;
        pending.clear();
        let mut index = self.history_index.lock();
        if let Some(index) = index.as_mut() {
            if let Err(error) = index.appended(&path, original_len, original_modified) { tracing::warn!("[Dialogue] append index update failed: {error}"); }
        } else { *index = Some(jsonl_index::HistoryIndex::restore(&path)); }
        tracing::debug!("已追加 {} 条消息到磁盘", count);
        Ok(())
    }

    /// 强制刷新缓冲区（程序退出时调用）
    pub fn force_flush(&self) -> VivianResult<()> {
        let result = self.flush_buffer();
        tracing::info!("已强制刷新缓冲区");
        result
    }

    /// 检查消息是否重复（UUID + 内容+时间戳+角色三元组）
    /// 仅检查最后 20 条以优化性能
    fn is_duplicate(new_msg: &HistoryEntry, existing: &[HistoryEntry]) -> bool {
        let start = existing.len().saturating_sub(20);
        let recent = &existing[start..];

        // 1. 检查 UUID 重复
        for msg in recent {
            if msg.id == new_msg.id {
                return true;
            }
        }

        // 2. 检查内容+时间戳（精确到秒）+角色 三元组重复
        let new_ts_key = new_msg.timestamp as i64;
        let new_content_key = new_msg.content.trim();
        for msg in recent {
            let existing_ts = msg.timestamp as i64;
            let existing_content = msg.content.trim();
            if new_msg.metadata.get("utterance_id").is_none()
                && msg.metadata.get("utterance_id").is_none()
                && existing_ts == new_ts_key
                && existing_content == new_content_key
                && msg.role == new_msg.role
                && msg.metadata.get("sticker") == new_msg.metadata.get("sticker")
            {
                return true;
            }
        }

        false
    }

    fn history_dir(&self) -> PathBuf {
        let dir = crate::utils::path::get_companion_data_dir(&self.char_id).join("history");
        let _ = fs::create_dir_all(&dir);
        dir
    }

    /// 当前历史存储：JSONL（每行一条 HistoryEntry，追加写）
    fn history_jsonl_file(&self) -> PathBuf {
        self.history_dir().join("chat_history.jsonl")
    }

    /// 首次访问恢复 JSONL 尾部缓存
    fn ensure_jsonl_ready(&self) {
        let mut ready = self.jsonl_ready.lock();
        if *ready {
            return;
        }
        *self.written_tail.lock() = self.read_jsonl_tail(20);
        *ready = true;
    }

    /// 从 JSONL 尾部读取最近 n 条完整记录（倒序块读取，O(tail)）
    fn read_jsonl_tail(&self, n: usize) -> Vec<HistoryEntry> {
        let path = self.history_jsonl_file();
        if !path.exists() {
            return Vec::new();
        }
        let Ok(mut file) = fs::File::open(&path) else {
            return Vec::new();
        };
        let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if file_len == 0 {
            return Vec::new();
        }
        // 从文件末尾向前分块读取，凑齐 n 个换行或到达文件头为止
        const CHUNK: u64 = 16 * 1024;
        let mut pending: Vec<u8> = Vec::new();
        let mut pos = file_len;
        let mut newlines = 0usize;
        while pos > 0 && newlines <= n {
            let read_len = pos.min(CHUNK) as usize;
            pos -= read_len as u64;
            let mut chunk = vec![0u8; read_len];
            if file.seek(SeekFrom::Start(pos)).is_err()
                || file.read_exact(&mut chunk).is_err()
            {
                return Vec::new();
            }
            newlines += chunk.iter().filter(|&&b| b == b'\n').count();
            chunk.extend_from_slice(&pending);
            pending = chunk;
        }
        let text = String::from_utf8_lossy(&pending);
        let mut entries: Vec<HistoryEntry> = Vec::with_capacity(n);
        // 逐行从后往前解析，跳过不完整的首行（块边界截断）
        for line in text.lines().rev() {
            if entries.len() >= n {
                break;
            }
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(e) = serde_json::from_str::<HistoryEntry>(line) {
                entries.push(e);
            }
        }
        // 解析顺序为新→旧，反转为时间升序以配合尾部淘汰
        entries.reverse();
        entries
    }

    /// 读取所有消息：只解析 JSONL，跳过损坏行
    fn read_all_messages(&self) -> Vec<HistoryEntry> {
        self.ensure_jsonl_ready();
        let path = self.history_jsonl_file();
        let mut messages: Vec<HistoryEntry> = Vec::new();
        if path.exists() {
            match fs::read_to_string(&path) {
                Ok(content) => {
                    for (idx, line) in content.lines().enumerate() {
                        let line = line.trim();
                        if line.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<HistoryEntry>(line) {
                            Ok(e) => messages.push(e),
                            Err(e) => {
                                tracing::warn!("历史第 {} 行解析失败，跳过: {}", idx + 1, e);
                            }
                        }
                    }
                }
                Err(e) => tracing::error!("读取历史文件错误: {}", e),
            }
        }
        // 合并缓冲区中尚未落盘的消息，确保读取到最近 2 秒内的最新消息
        let buffered = self.buffer.lock().clone();
        if !buffered.is_empty() {
            let existing_ids: std::collections::HashSet<String> =
                messages.iter().map(|e| e.id.clone()).collect();
            for entry in buffered {
                if !existing_ids.contains(&entry.id) {
                    messages.push(entry);
                }
            }
        }
        messages
    }

    /// 清空历史文件（供命令层调用）：截断 JSONL 并重置尾部缓存
    pub fn clear_history_file(&self) -> VivianResult<()> {
        let _access = self.history_access()?;
        let _io = self.history_io.lock();
        self.ensure_jsonl_ready();
        let path = self.history_jsonl_file();
        fs::write(&path, "")?;
        self.buffer.lock().clear();
        self.messages.lock().clear();
        self.recorded_utterances.lock().clear();
        *self.history_index.lock() = None;
        let _ = std::fs::remove_file(self.history_jsonl_file().with_extension("offsets.json"));
        self.conversation_boundaries.clear()?;
        *self.written_tail.lock() = Vec::new();
        Ok(())
    }


    /// UI projection; internal memory processing continues to use the complete history.
    pub fn visible_memory_conversations(&self) -> VivianResult<Vec<crate::memory::conversations::ConversationRecord>> {
        let (_, decisions) = self.conversation_boundaries.snapshot();
        // Internal notices and authored backstory stay in storage, outside the UI projection.
        let history: Vec<_> = self.get_all_history()?.into_iter()
            .filter(|entry| crate::memory::provenance::visible_in_memory_page(&entry.metadata))
            .collect();
        Ok(crate::memory::conversations::project_conversations(&history, &self.char_id, &decisions).0)
    }

    pub fn notify_conversation_grouping_changed(&self) {
        if let Some(app) = self.app_handle.lock().as_ref() {
            let _ = app.emit("dialogue:changed", serde_json::json!({"character_id": self.char_id}));
        }
    }


    /// 从磁盘加载历史到内存（用于上下文构建，截断到 max_history_len）
    pub fn load_history(&mut self) -> VivianResult<()> {
        let entries = self.get_recent_messages(self.max_history_len);
        {
            let index = self.history_index.lock();
            if let Some(index) = index.as_ref() { self.recorded_utterances.lock().extend(index.utterances().map(str::to_owned)); }
        }
        let chat_messages: Vec<ChatMessage> = entries
            .into_iter()
            .map(|e| self.restore_message(e))
            .collect();

        let len = chat_messages.len();
        let mut msgs = self.messages.lock();
        if len > self.max_history_len {
            *msgs = chat_messages[len - self.max_history_len..].to_vec();
        } else {
            *msgs = chat_messages;
        }
        // 修复从磁盘加载的对话中可能存在的孤立 tool_call
        let repairs = crate::conversation::integrity::ConversationIntegrity::repair(&mut msgs);
        if !repairs.is_empty() {
            tracing::info!(
                "[DialogueManager] 加载历史时对话完整性修复：修复了 {} 个孤立的 tool_call",
                repairs.len()
            );
        }
        tracing::debug!("已加载 {} 条对话历史", msgs.len());
        Ok(())
    }

    fn restore_message(&self, e: HistoryEntry) -> ChatMessage {
                let ts = chrono::DateTime::from_timestamp(e.timestamp as i64, 0)
                    .map(|dt| dt.with_timezone(&chrono::Local));
                // 从 HistoryEntry.metadata 恢复消息标记（channel + kind）
                let channel = e
                    .metadata
                    .get("channel")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let kind = e
                    .metadata
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                use crate::messages::MessageSource;
                let source = match e.metadata.get("source").and_then(|v| v.as_str()) {
                    Some("mirror") | Some("bystander_observation") => MessageSource::Mirror,
                    Some("tool") => MessageSource::Tool,
                    Some("inner_monologue") => MessageSource::InnerMonologue,
                    _ if e.role == "assistant" => MessageSource::Assistant,
                    _ => MessageSource::User,
                };
                let mut meta = crate::messages::MessageMeta::new(source);
                if let Some(ch) = channel.as_ref() { meta.channel = Some(ch.clone()); }
                if let Some(k) = kind.as_ref() { meta.kind = Some(k.clone()); }
                if e.metadata.get("is_memory_disabled").and_then(|v| v.as_bool()).unwrap_or(false) {
                    meta.is_memory_disabled = true;
                }
                meta.communication = Some(crate::messages::CommunicationContext::from_metadata(&e.metadata, &self.char_id));
                meta.recall_preview = e.metadata.get("recall_preview").and_then(|value| serde_json::from_value(value.clone()).ok());
                let meta = Some(meta);
                let sticker = e.metadata.get("sticker").and_then(|s|serde_json::from_value(s.clone()).ok());
                let meta = if sticker.is_some() {let mut m=meta.unwrap_or_default();m.sticker=sticker;Some(m)}else{meta};
                ChatMessage {
                    prompt_cache_boundary: false,
                    role: e.role,
                    content: e.content,
                    timestamp: ts,
                    tool_calls: None,
                    tool_call_id: None,
                    images: None,
                    reasoning: None,
                    meta,
                }
    }

    /// A queued turn may have survived the last two seconds of buffered history.
    /// Restore only IDs absent from both the JSONL index and the unflushed buffer.
    pub fn recover_extraction_sources(&self, sources: &[crate::memory::extraction_queue::SourceTurn]) -> VivianResult<()> {
        let _access = self.history_access()?;
        let mut restored = Vec::new();
        {
            let _io = self.history_io.lock();
            let path = self.history_jsonl_file();
            let mut cached = self.history_index.lock();
            let index = cached.get_or_insert_with(|| jsonl_index::HistoryIndex::restore(&path)); index.refresh(&path)?;
            let mut pending = self.buffer.lock();
            for source in sources {
                if index.contains(&source.id) || pending.iter().any(|entry| entry.id == source.id) { continue; }
                let entry = HistoryEntry { id: source.id.clone(), role: source.role.clone(), content: source.content.clone(), timestamp: source.timestamp,
                    session_id: source.session_id.clone(), metadata: source.metadata.clone() };
                pending.push(entry.clone()); restored.push(entry);
            }
        }
        if !restored.is_empty() {
            self.flush_pending()?;
            let mut messages = self.messages.lock();
            for entry in restored {
                self.recorded_utterances.lock().insert(entry.id.clone());
                messages.push(self.restore_message(entry));
            }
            messages.sort_by_key(|message| message.timestamp);
            let excess = messages.len().saturating_sub(self.max_history_len); messages.drain(..excess);
            drop(messages);
            if let Some(app) = self.app_handle.lock().as_ref() { let _ = app.emit("dialogue:changed", serde_json::json!({"character_id": self.char_id})); }
        }
        Ok(())
    }

    /// Optimistic source version for background consolidation. An unchanged
    /// file and buffer need no full-history read after a provider call.
    pub fn history_source_stamp(&self) -> VivianResult<(u64, u128, u64)> {
        let _access = self.history_access()?;
        use std::hash::{Hash, Hasher};
        let _io = self.history_io.lock();
        let pending = self.buffer.lock();
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        serde_json::to_vec(&*pending)?.hash(&mut hash);
        let path = self.history_jsonl_file();
        let (len, modified) = match std::fs::metadata(&path) {
            Ok(metadata) => (metadata.len(), metadata.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (0, 0),
            Err(error) => return Err(error.into()),
        };
        Ok((len, modified, hash.finish()))
    }

    /// 获取所有历史消息（供命令层调用）
    ///
    /// 合并"磁盘已持久化" + "内存 buffer 未落盘"两份数据，去重后按时间升序返回。
    /// 仅读磁盘会导致主页会话预览显示陈旧消息：add_message 走 2s 定时缓冲落盘，
    /// 而前端 dialogue:changed + 500ms debounce 后调用 get_chat_history_all 时，
    /// AI 回复可能仍留在 buffer 中尚未 flush，预览被回退到更早的用户消息。
    pub fn get_all_history(&self) -> VivianResult<Vec<HistoryEntry>> {
        let _access = self.history_access()?;
        // 1. 快照 buffer（快速释放锁，避免阻塞后续磁盘 I/O）
        let buffer_snapshot: Vec<HistoryEntry> = {
            let buf = self.buffer.lock();
            if buf.is_empty() {
                // 必须先释放锁再调用 read_all_messages：它内部会再次获取 buffer 锁
                // 来合并未落盘条目，parking_lot::Mutex 不可重入，持锁状态下调用会死锁。
                drop(buf);
                return Ok(self.read_all_messages());
            }
            buf.clone()
        };

        // 2. 读磁盘持久化数据
        let mut merged = self.read_all_messages();

        // 3. 合并 buffer 中的未落盘条目（ID + 内容/时间戳(秒)/角色 三元组去重，避免旧 flush 残留重复）
        for entry in buffer_snapshot {
            if merged.iter().any(|m| m.id == entry.id) {
                continue;
            }
            let entry_ts = entry.timestamp as i64;
            let entry_content = entry.content.trim();
            let entry_role = entry.role.as_str();
            let dup = merged.iter().any(|m| {
                entry.metadata.get("utterance_id").is_none()
                    && m.metadata.get("utterance_id").is_none()
                    && m.content.trim() == entry_content
                    && (m.timestamp as i64) == entry_ts
                    && m.role == entry_role
            });
            if !dup {
                merged.push(entry);
            }
        }

        merged.sort_by(|a, b| {
            a.timestamp
                .partial_cmp(&b.timestamp)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        Ok(merged)
    }


    fn indexed_page(&self, offset: usize, limit: usize, recent: bool) -> (Vec<HistoryEntry>, bool) {
        let Ok(_access) = self.history_access() else { return (Vec::new(), false) };
        let _io = self.history_io.lock();
        self.ensure_jsonl_ready();
        let pending = self.buffer.lock().clone();
        let path = self.history_jsonl_file();
        let mut cached = self.history_index.lock();
        let index = cached.get_or_insert_with(|| jsonl_index::HistoryIndex::restore(&path));
        if let Err(error) = index.refresh(&path) { tracing::warn!("[Dialogue] history index refresh failed: {error}"); return (Vec::new(), false); }
        match index.page(&path, &pending, offset, limit, recent) {
            Ok((rows, more, bytes)) => { tracing::debug!(rows=rows.len(), body_bytes=bytes, "[Dialogue] indexed history page"); (rows, more) }
            Err(error) => { tracing::warn!("[Dialogue] history page failed: {error}"); (Vec::new(), false) }
        }
    }

    pub fn history_page_before(&self, before: Option<&str>, limit: usize, channel: Option<&str>) -> VivianResult<(Vec<HistoryEntry>, bool)> {
        let _access = self.history_access()?;
        let _io = self.history_io.lock(); let pending = self.buffer.lock().clone(); let path = self.history_jsonl_file();
        let mut cached = self.history_index.lock(); let index = cached.get_or_insert_with(|| jsonl_index::HistoryIndex::restore(&path)); index.refresh(&path)?;
        let (rows, more, _) = index.page_scoped(&path, &pending, 0, limit.min(1000), true, before, channel)?;
        Ok((rows, more))
    }
    pub fn history_preview(&self, channel: &str, watermark: Option<f64>) -> VivianResult<(Option<HistoryEntry>, usize)> {
        let _access = self.history_access()?;
        let _io = self.history_io.lock(); let pending = self.buffer.lock().clone(); let path = self.history_jsonl_file();
        let mut cached = self.history_index.lock(); let index = cached.get_or_insert_with(|| jsonl_index::HistoryIndex::restore(&path)); index.refresh(&path)?;
        let count = watermark.map_or(0, |t| index.unread(&pending,channel,t));
        let scope = format!("{channel}_exact");
        let (mut rows, _, _) = index.page_scoped(&path, &pending, 0, 1, true, None, Some(&scope))?;
        Ok((rows.pop(), count))
    }

    /// Validate queued evidence after an async review without rereading historical bodies.
    pub fn existing_history_source_ids(&self, ids: &[String]) -> VivianResult<std::collections::HashSet<String>> {
        let _access = self.history_access()?;
        let _io = self.history_io.lock();
        let pending = self.buffer.lock();
        let path = self.history_jsonl_file();
        let mut cached = self.history_index.lock();
        let index = cached.get_or_insert_with(|| jsonl_index::HistoryIndex::restore(&path));
        index.refresh(&path)?;
        Ok(ids.iter().filter(|id| index.contains(id) || pending.iter().any(|entry| &entry.id == *id))
            .cloned().collect())
    }


    /// Read only the recent bodies, merging unflushed entries in timestamp order.
    pub fn get_recent_messages(&self, n: usize) -> Vec<HistoryEntry> {
        self.indexed_page(0, n, true).0
    }


    /// 获取历史长度
    pub fn get_history_length(&self) -> usize {
        self.messages.lock().len()
    }


    /// 最近一条 assistant 发言的 Unix 秒时间戳。
    ///
    /// 供主动对话判断「自己刚说过话」。普通聊天回复只写入本管理器，不更新
    /// `ProactiveState::last_proactive_speech_time`，因此需要直接读这里。
    pub fn last_assistant_timestamp(&self) -> Option<f64> {
        self.messages.lock().iter().rev()
            .find(|message| Self::is_own_utterance(message, &self.char_id))
            .and_then(|message| message.timestamp)
            .map(|ts| ts.timestamp_millis() as f64 / 1000.0)
    }

    /// Read only the visible tail. Polling the pet must never repair a history
    /// while the main conversation is still waiting for tool results.
    pub(crate) fn recent_utterances(&self, limit: usize) -> Vec<ChatMessage> {
        let mut recent: Vec<_> = self.messages.lock().iter().rev()
            .filter(|message| matches!(message.role.as_str(), "assistant" | "user")
                && message.tool_calls.as_ref().is_none_or(Vec::is_empty)
                && message.tool_call_id.is_none() && !message.content.trim().is_empty()
                && message.meta.as_ref().is_none_or(|meta| meta.source.is_memory_eligible()))
            .take(limit).cloned().collect();
        recent.reverse();
        recent
    }

    pub(crate) fn is_own_utterance(message: &ChatMessage, char_id: &str) -> bool {
        message.role == "assistant" && !message.content.trim().is_empty()
            && message.tool_calls.as_ref().is_none_or(Vec::is_empty)
            && message.meta.as_ref().is_none_or(|meta| meta.source.is_memory_eligible()
                && meta.communication.as_ref().and_then(|c| c.speaker.as_deref())
                    .is_none_or(|speaker| speaker == char_id || speaker == "assistant"))
    }

    pub(crate) fn is_user_utterance(message: &ChatMessage) -> bool {
        message.role == "user" && !message.content.trim().is_empty()
            && message.tool_call_id.is_none()
            && message.meta.as_ref().is_none_or(|meta| meta.source == crate::messages::MessageSource::User
                && meta.channel.as_deref() != Some("cross_character"))
            && message.meta.as_ref().and_then(|meta| meta.communication.as_ref())
                .and_then(|context| context.speaker.as_deref()).map_or_else(|| {
                    crate::cross_character::parse_any_speaker_prefix(&message.content).1
                        .as_deref().is_none_or(|name| !crate::mind::is_known_char_name(name) && name != "I")
                }, |name| name.eq_ignore_ascii_case("user"))
    }

    pub(crate) fn last_user_utterance_timestamp(&self) -> Option<f64> {
        self.messages.lock().iter().rev().find(|message| Self::is_user_utterance(message))
            .and_then(|message| message.timestamp)
            .map(|ts| ts.timestamp_millis() as f64 / 1000.0)
    }

    /// Attach a late result only to the message which requested it. Clearing
    /// history or reinstalling a character must never retarget the operation.
    pub(crate) fn attach_voice(&self, receipt: &crate::types::response::EntryReceipt,
        path: &str, duration: f64) -> std::io::Result<bool> {
        let Ok(_access) = self.history_access() else { return Ok(false) };
        if receipt.character_id != self.char_id { return Ok(false); }
        let started = std::time::Instant::now();
        let _io = self.history_io.lock();
        let wait_us = started.elapsed().as_micros() as u64;
        let matches = |e: &HistoryEntry| e.id == receipt.id && e.role == "assistant"
            && e.session_id == receipt.session_id;
        let patch = |e: &mut HistoryEntry| {
            if !e.metadata.is_object() { e.metadata = serde_json::json!({}); }
            e.metadata["kind"] = "voice".into();
            e.metadata["audio_path"] = path.into();
            e.metadata["duration"] = duration.into();
        };
        if let Some(entry) = self.buffer.lock().iter_mut().rev().find(|e| matches(e)) {
            patch(entry);
            tracing::debug!(wait_us, disk = false, bytes_written = 0, "history voice update");
            return Ok(true);
        }
        let file = self.history_jsonl_file();
        let modified = jsonl_index::file_modified(&file);
        let updated = voice_patch::rewrite(&file, &receipt.id, matches, patch);
        let elapsed_us = started.elapsed().as_micros() as u64;
        let bytes_written = updated.as_ref().ok().and_then(|v| v.as_ref())
            .filter(|update| update.written).map_or(0, |update| update.after);
        tracing::debug!(wait_us, elapsed_us, disk = true, bytes_written, failed = updated.is_err(),
            "history voice update");
        let Some(updated) = updated? else { return Ok(false) };
        if let Some(entry) = self.written_tail.lock().iter_mut().find(|e| matches(e)) {
            *entry = updated.entry;
        }
        if updated.written {
            let mut cache = self.history_index.lock();
            if let Some(index) = cache.as_mut() {
                if !index.voice_rewritten(&file, &receipt.id, updated.offset,
                    (updated.before, modified), updated.after) {
                    *cache = None;
                }
            }
        }
        Ok(true)
    }

}

impl Default for DialogueManager {
    fn default() -> Self {
        Self::new(10, "default")
    }
}

// ===== ChatMessageHistory trait 实现 =====

#[async_trait]
impl ChatMessageHistory for DialogueManager {
    async fn add_message(&self, message: ChatMessage) {
        // 委托给现有同步方法（内部已处理内存窗口截断 + 缓冲区写入）
        DialogueManager::add_message(self, message);
    }

    async fn messages(&self) -> Vec<ChatMessage> {
        self.get_history()
    }

    async fn clear(&self) {
        DialogueManager::clear(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeping_data_flushes_before_removal_and_a_failed_flush_aborts_it() {
        let id = format!("keep-{}", uuid::Uuid::new_v4());
        let manager = DialogueManager::new(10, &id);
        let file = manager.history_jsonl_file();
        manager.add_message(ChatMessage::user("last buffered turn"));
        // Make the JSONL destination unwritable without relying on host ACLs.
        std::fs::create_dir(&file).unwrap();
        assert!(manager.retire_on_uninstall(true, || panic!("must not uninstall")).is_err());
        assert_eq!(manager.buffer.lock().len(), 1);
        std::fs::remove_dir(&file).unwrap();
        manager.retire_on_uninstall(true, || {
            assert!(std::fs::read_to_string(&file).unwrap().contains("last buffered turn"));
            Ok(())
        }).unwrap();
        manager.add_message(ChatMessage::user("late"));
        manager.force_flush().unwrap();
        let restored = DialogueManager::new(10, &id).get_all_history().unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].content, "last buffered turn");
    }

    #[test]
    fn failed_move_reopens_history_and_successful_purge_rejects_old_writers() {
        let id = format!("purge-{}", uuid::Uuid::new_v4());
        let manager = DialogueManager::new(10, &id);
        let file = manager.history_jsonl_file();
        let receipt = manager.record_message(ChatMessage::assistant("old reply"),
            serde_json::json!({"utterance_id":"retired"})).unwrap();
        assert!(manager.retire_on_uninstall(false, || Err("file busy".into())).is_err());
        assert!(manager.attach_voice(&receipt, "before.wav", 1.0).unwrap());
        manager.add_message(ChatMessage::user("still installed"));
        assert_eq!(manager.buffer.lock().len(), 2);

        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                manager.force_flush().unwrap();
                assert!(!manager.attach_voice(&receipt, "late.wav", 1.0).unwrap());
                assert!(manager.record_message(ChatMessage::user("late"), serde_json::json!({})).is_none());
            });
            manager.retire_on_uninstall(false, || {
                barrier.wait();
                Ok(())
            }).unwrap();
        });
        assert!(manager.buffer.lock().is_empty());
        assert!(!file.exists());
        // An old read/clear/voice callback must not touch a replacement instance.
        let next = DialogueManager::new(10, &id);
        next.record_message(ChatMessage::assistant("new reply"),
            serde_json::json!({"utterance_id":"retired"})).unwrap();
        next.force_flush().unwrap();
        let before = std::fs::read(&file).unwrap();
        assert!(manager.clear_history_file().is_err());
        assert!(manager.get_all_history().is_err());
        assert!(!manager.attach_voice(&receipt, "late.wav", 1.0).unwrap());
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn private_delivery_does_not_change_the_interactive_session() {
        let manager = DialogueManager::new(10, "private-session-test");
        manager.set_session_id(Some("desktop".into()));
        let sent = manager.record_in_session(
            ChatMessage::assistant("same"), serde_json::json!({"utterance_id":"outgoing"}),
            Some("private".into()),
        ).unwrap();
        let reply = manager.record_message(
            ChatMessage::assistant("same"), serde_json::json!({"utterance_id":"reply"}),
        ).unwrap();
        assert_eq!(sent.session_id.as_deref(), Some("private"));
        assert_eq!(reply.session_id.as_deref(), Some("desktop"));
        let buffer = manager.buffer.lock();
        assert_eq!(buffer[0].session_id, sent.session_id);
        assert_eq!(buffer[1].session_id, reply.session_id);
    }

    #[test]
    fn buffered_voice_uses_the_actual_session_and_entry_id() {
        let manager = DialogueManager::new(10, "voice-receipt-test");
        manager.set_session_id(Some("session-a".into()));
        let put = |id: &str| manager.record_message(ChatMessage::assistant("same"),
            serde_json::json!({"utterance_id":id}));
        let receipt = put("A").unwrap();
        assert!(put("A").is_none());
        manager.set_session_id(Some("session-b".into()));
        put("B").unwrap();
        manager.attach_voice(&receipt, "A.wav", 1.5).unwrap();
        let buffer = manager.buffer.lock();
        assert_eq!(buffer[0].metadata["audio_path"], "A.wav");
        assert!(buffer[1].metadata.get("audio_path").is_none());
    }

    #[test]
    fn stable_utterance_is_saved_once_and_distinct_repeats_survive() {
        let mgr = DialogueManager::new(10, "utterance-test");
        let meta = |id: &str| serde_json::json!({"utterance_id":id,"channel":"cross_character"});
        mgr.add_message_with_metadata(ChatMessage::assistant("同一句话"), meta("one"));
        mgr.add_message_with_metadata(ChatMessage::assistant("同一句话"), meta("one"));
        mgr.add_message_with_metadata(ChatMessage::assistant("同一句话"), meta("two"));
        assert_eq!(mgr.get_history().len(), 2);
        let entries = mgr.buffer.lock();
        assert_eq!(entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["one", "two"]);
        let mut second = entries[1].clone();
        second.timestamp = entries[0].timestamp;
        assert!(!DialogueManager::is_duplicate(&second, &entries[..1]));
        assert!(DialogueManager::is_duplicate(&entries[0], &entries[..1]));
    }

    #[test]
    fn test_add_and_truncate() {
        let mgr = DialogueManager::new(3, "test");
        for i in 0..5 {
            mgr.add_message(ChatMessage::user(format!("msg {}", i)));
        }
        assert_eq!(mgr.get_history().len(), 3);
        assert_eq!(mgr.get_history()[0].content, "msg 2");
    }

    #[test]
    fn bystander_observation_restores_as_non_memory_system_data() {
        let mgr = DialogueManager::new(10, "test");
        let entry = HistoryEntry {
            id: "obs".into(),
            role: "system".into(),
            content: "[OBSERVED EXCHANGE] user -> vivian".into(),
            timestamp: chrono::Local::now().timestamp() as f64,
            session_id: None,
            metadata: serde_json::json!({
                "source": "bystander_observation",
                "is_memory_disabled": true,
                "channel": "proactive",
                "communication": {"speaker": "user", "listener": "test", "knowledge_source": "observed"}
            }),
        };
        let message = mgr.restore_message(entry);
        assert_eq!(message.role, "system");
        let meta = message.meta.unwrap();
        assert_eq!(meta.source, crate::messages::MessageSource::Mirror);
        assert!(meta.is_memory_disabled);
        assert_eq!(meta.channel.as_deref(), Some("proactive"));
    }

    #[test]
    fn test_clear() {
        let mgr = DialogueManager::new(10, "test");
        mgr.add_message(ChatMessage::user("hello"));
        mgr.clear();
        assert!(mgr.get_history().is_empty());
    }

    #[test]
    fn test_is_duplicate_uuid() {
        let entry = HistoryEntry {
            id: "abc-123".to_string(),
            role: "user".to_string(),
            content: "hello".to_string(),
            timestamp: 1000.5,
            session_id: None,
            metadata: serde_json::json!({}),
        };
        let existing = vec![entry.clone()];
        // 相同 UUID → 重复
        assert!(DialogueManager::is_duplicate(&entry, &existing));
    }

    #[test]
    fn test_is_duplicate_triple() {
        let entry = HistoryEntry {
            id: "new-id".to_string(),
            role: "user".to_string(),
            content: "  hello  ".to_string(),
            timestamp: 1000.7,
            session_id: None,
            metadata: serde_json::json!({}),
        };
        let existing_entry = HistoryEntry {
            id: "old-id".to_string(),
            role: "user".to_string(),
            content: "hello".to_string(),
            timestamp: 1000.9, // 同一秒
            session_id: None,
            metadata: serde_json::json!({}),
        };
        let existing = vec![existing_entry];
        // UUID 不同但 内容+时间戳(秒)+角色 相同 → 重复
        assert!(DialogueManager::is_duplicate(&entry, &existing));
    }

    #[test]
    fn test_not_duplicate() {
        let entry = HistoryEntry {
            id: "new-id".to_string(),
            role: "assistant".to_string(),
            content: "world".to_string(),
            timestamp: 2000.0,
            session_id: None,
            metadata: serde_json::json!({}),
        };
        let existing_entry = HistoryEntry {
            id: "old-id".to_string(),
            role: "user".to_string(),
            content: "hello".to_string(),
            timestamp: 1000.0,
            session_id: None,
            metadata: serde_json::json!({}),
        };
        let existing = vec![existing_entry];
        // 完全不同 → 不重复
        assert!(!DialogueManager::is_duplicate(&entry, &existing));
    }

    #[test]
    fn test_buffer_accumulates() {
        // 缓冲区在 add_message 后应有累积（未满 10 条不触发刷新）
        let mgr = DialogueManager::new(50, "test");
        mgr.add_message(ChatMessage::user("buffer test"));
        let buf = mgr.buffer.lock();
        assert_eq!(buf.len(), 1);
    }
}

#[cfg(test)]
mod companion_optimization_tests {
    use super::*;
    #[test]
    fn queued_source_recovery_keeps_ids_and_previews_include_unflushed_turns() {
        let id=format!("history-optimization-{}",uuid::Uuid::new_v4()); let mut dialogue=DialogueManager::new(3,&id);
        let source=crate::memory::extraction_queue::SourceTurn {id:"original-source".into(),role:"user".into(),content:"崩溃前的原话".into(),timestamp:1.0,session_id:Some("session".into()),metadata:serde_json::json!({"utterance_id":"original-source","speaker":"user","channel":"wechat"})};
        dialogue.recover_extraction_sources(&[source.clone()]).unwrap(); dialogue.recover_extraction_sources(&[source]).unwrap();
        assert_eq!(dialogue.get_all_history().unwrap().len(),1);
        dialogue.add_message_with_metadata(ChatMessage::assistant("还没刷新到磁盘的回复"),serde_json::json!({"utterance_id":"reply","speaker":id,"channel":"wechat"}));
        let (latest,unread)=dialogue.history_preview("wechat",Some(0.0)).unwrap(); assert_eq!(latest.unwrap().id,"reply");assert_eq!(unread,1);
        dialogue.force_flush().unwrap(); dialogue.load_history().unwrap(); assert_eq!(dialogue.get_history().len(),2);
        let (rows,more)=dialogue.history_page_before(Some("reply"),20,Some("wechat")).unwrap(); assert_eq!(rows[0].id,"original-source");assert!(!more);
    }
    #[test]
    fn append_after_damaged_tail_does_not_lose_new_turns() {
        let id=format!("history-tail-{}",uuid::Uuid::new_v4()); let dialogue=DialogueManager::new(3,&id);
        std::fs::write(dialogue.history_jsonl_file(),"broken partial line").unwrap();
        dialogue.add_message(ChatMessage::user("新的消息"));dialogue.force_flush().unwrap();
        assert_eq!(dialogue.get_recent_messages(3)[0].content,"新的消息");
    }
}
