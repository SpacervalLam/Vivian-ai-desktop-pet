//! 带时间戳的记忆系统：支持时间感知的记忆管理与窗口摘要。
//!
//! - 40 条摘要阈值，保留最近 8 条
//! - `summarize()`：LLM 窗口压缩（注入 ModelRouter 时启用，否则降级为拼接）

use std::sync::Arc;

use chrono::{DateTime, Local};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use tiktoken_rs::cl100k_base;

use crate::providers::base::LLMRequest;
use crate::providers::ModelRouter;
use crate::types::response::ChatMessage;

/// 摘要触发的 token 阈值（30000 × 0.7 = 21000）
const SUMMARY_TOKEN_THRESHOLD: usize = 21000;
/// 桌宠近期原话容量。即使全是短消息，也在原话窗口填满时开始存档。
pub(crate) const COMPANION_HISTORY_CAPACITY: usize = 40;
/// 摘要后保留的最近消息条数
const RETAIN_RECENT: usize = 8;

/// 全局 cl100k_base tokenizer 单例（线程安全，启动时一次性加载）
///
/// 加载失败时降级到 None，token_count 会回退到字符数估算（中文 1 字 ≈ 1.5 token）。
static TOKENIZER: Lazy<Option<tiktoken_rs::CoreBPE>> =
    Lazy::new(|| match cl100k_base() {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!(
                "[TimeStampedMemory] cl100k_base tokenizer 加载失败，降级到字符数估算: {}", e
            );
            None
        }
    });

/// 估算文本的 token 数（公共入口，供记忆上下文截断等场景复用）
///
/// tokenizer 不可用时回退到字符数估算（中文 1 字 ≈ 1.5 token，英文 4 字符 ≈ 1 token）。
pub fn estimate_tokens(text: &str) -> usize {
    if let Some(tok) = TOKENIZER.as_ref() {
        tok.encode_with_special_tokens(text).len()
    } else {
        text.chars()
            .map(|c| if c.is_ascii() { 0.25 } else { 1.5 })
            .sum::<f64>()
            .ceil() as usize
    }
}

/// 带时间戳的摘要模型。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimeStampedSummary {
    pub content: String,
    pub start_time: DateTime<Local>,
    pub end_time: DateTime<Local>,
}

/// 带时间戳的记忆系统。
pub struct TimeStampedMemory {
    messages: Vec<ChatMessage>,
    timestamps: Vec<DateTime<Local>>,
    summaries: Vec<TimeStampedSummary>,
    retain_recent: usize,
    last_interaction_time: Option<DateTime<Local>>,
}

impl TimeStampedMemory {
    pub fn new() -> Self {
        Self {
            messages: Vec::new(),
            timestamps: Vec::new(),
            summaries: Vec::new(),
            retain_recent: RETAIN_RECENT,
            last_interaction_time: None,
        }
    }

    pub fn add_message(&mut self, message: ChatMessage) {
        let ts = message.timestamp.unwrap_or_else(Local::now);
        self.timestamps.push(ts);
        self.last_interaction_time = Some(ts);
        self.messages.push(message);
    }

    pub fn get_messages(&self) -> &[ChatMessage] {
        &self.messages
    }

    pub fn get_summaries(&self) -> &[TimeStampedSummary] {
        &self.summaries
    }

    pub fn should_summarize(&self) -> bool {
        self.messages.len() >= COMPANION_HISTORY_CAPACITY || self.total_tokens() > SUMMARY_TOKEN_THRESHOLD
    }

    /// 计算单条消息的 token 数
    ///
    /// tokenizer 不可用时回退到字符数估算（中文 1 字 ≈ 1.5 token，英文 4 字符 ≈ 1 token）。
    fn token_count(msg: &ChatMessage) -> usize {
        estimate_tokens(&msg.content)
    }

    /// 当前所有消息的总 token 数
    pub fn total_tokens(&self) -> usize {
        self.messages.iter().map(Self::token_count).sum()
    }

    /// 返回待压缩前缀的快照；成功提交摘要后才移除原始消息。
    ///
    /// 调用方在锁外生成摘要，再由 `commit_summary` 校验前缀版本并缩减窗口。
    /// 这样避免在持有 RwLock 期间 await LLM（导致 future 不是 Send）。
    pub fn summarize(&mut self) -> Vec<ChatMessage> {
        if !self.should_summarize() {
            return Vec::new();
        }
        let retain = self.retain_recent.min(self.messages.len());
        let split = self.messages.len() - retain;
        self.messages[..split].to_vec()
    }

    /// 把压缩后的摘要写入 summaries 列表（配合 `summarize` 使用）。
    ///
    /// 摘要源自原始对话的 LLM 压缩，会以 RECAP 形式注入 prompt，落盘前脱敏。
    pub fn can_commit_summary(&self, source: &[ChatMessage]) -> bool {
        super::summary_commit::prefix_current(&self.messages, source)
    }
    pub fn commit_summary(&mut self, content: String, removed: &[ChatMessage]) -> bool {
        if !self.can_commit_summary(removed) { return false; }
        self.messages.drain(..removed.len()); self.timestamps.drain(..removed.len());
        let (safe_content, _, status) =
            crate::memory::redact::redact_content(&content);
        if status == crate::memory::redact::RedactStatus::Redacted {
            tracing::info!("[TimeStampedMemory] 会话摘要含敏感信息，已脱敏");
        }
        let start_time = removed
            .first()
            .and_then(|m| m.timestamp)
            .unwrap_or_else(Local::now);
        let end_time = removed
            .last()
            .and_then(|m| m.timestamp)
            .unwrap_or_else(Local::now);
        self.summaries.push(TimeStampedSummary {
            content: safe_content,
            start_time,
            end_time,
        });
        true
    }

    /// LLM 窗口压缩：把待压缩消息喂给 LLM，输出自包含的语义摘要。
    ///
    /// LLM 看到完整上下文，会自然把"他"消解为"张三"，把碎片对话整理为连贯陈述。
    /// 失败时降级为拼接摘要。
    pub async fn compress_with_llm(
        router: &Arc<ModelRouter>,
        messages: &[ChatMessage],
        char_id: &str,
    ) -> String {
        let conversation = messages
            .iter()
            .map(|m| {
                // 优先从 meta 中识别 speaker；ChatMessage 暂无 speaker 字段，按 role 兜底
                // 不再硬编码 "Vivian"，避免 Nana 等多角色场景下错误标注
                // 使用第一人称标签，与项目记忆存储前缀格式对齐
                let speaker_tag = if m.role == "user" {
                    "[User says to me]"
                } else {
                    "[I say to User]"
                };
                // 时间戳前缀：从 m.timestamp（Option<DateTime<Local>>）格式化为 [HH:MM]
                let time = if let Some(ts) = m.timestamp {
                    format!("[{}] ", ts.format("%H:%M"))
                } else {
                    String::new()
                };
                format!("{}{} {}", time, speaker_tag, m.content)
            })
            .collect::<Vec<_>>()
            .join("\n");

        let lang_norm = crate::pipeline::prompt_modules::normalize_lang(&crate::i18n::get_language());
        let anchor = crate::notebook::persona_brief::recall_voice_anchor(char_id, lang_norm);
        let anchor_line = if anchor.is_empty() {
            String::new()
        } else {
            format!("\n{anchor}")
        };
        let prompt = match lang_norm {
            "en" => format!(
                // 语域：平实白描的第一人称回忆（"you mentioned..., I..."），既不写成第三人称报告体，
                // 也不让小模型自由抒情演人设导致 OOC。
                "Write a short, plain-spoken recap of the following conversation (within 150 words) in unadorned first person, as your own mental note of what happened ('you mentioned..., I...'). Preserve key facts, entity names mentioned by the user, emotions and important events.{anchor_line}\n\
                 Requirements:\n\
                 1. Plain first-person recall ('you' / 'I'), naturally resolving pronouns (e.g., replace 'he' with the specific person's name)\n\
                 2. Preserve chronology and attribution. Prioritize the details needed to resume open threads, the latest corrections, decisions and their status, established preferences, and concrete shared moments or changes in my own outlook. Mark guesses and plans as such; do not turn a one-off remark into a lasting trait.\n\
                 3. Keep it factual and understated — no generic AI pleasantries ('we had a great chat'), no exaggerated roleplay or emotional fluff, and no third-person report/log style; output only the recap\n\n\
                 Conversation:\n{conversation}\n\n\
                 Recap:"
            ),
            "ja" => format!(
                "以下の会話を、自分の頭の中のメモのような素朴で飾らない一人称の短い振り返りにしてください（150文字以内。「あなたが〜と話して、私は〜と返した」のように）。重要な事実、ユーザーが言及したエンティティ名、感情、重要なイベントを保持すること。{anchor_line}\n\
                 要件：\n\
                 1. 飾らない一人称の振り返り。代名詞は自然に解消する（例：「彼」を具体的な名前に置き換える）\n\
                 2. 時系列と発言者を保つ。話の続きを始めるのに必要な固有の情報、最新の訂正、決めたことと進み具合、定着した好み、具体的な共有体験や自分の考え方の変化を優先する。推測や予定はそのまま示し、一度の発言を恒久的な特徴にしない。\n\
                 3. 事実ベースの素朴な記述にする——汎用AIっぽい愛想（「楽しく話した」など）、大げさなキャラ演技や感情の脚色、報告書・三人称ログ口調はすべて禁止。振り返りの内容のみを出力する\n\n\
                 会話内容:\n{conversation}\n\n\
                 振り返り:"
            ),
            _ => format!(
                "把以下对话写成一段平实白描的简洁回顾（150字以内），用自己心里的第一人称回忆记下经过（如「你提到……，我……」「我们上次说到……」），保留关键事实、用户提到的实体名、情绪和重要事件。{anchor_line}\n\
                 要求：\n\
                 1. 平实第一人称回顾，自然消解代词（如把「他」替换为具体人名）\n\
                 2. 保留时序和说话人。优先记下接回未完话题所需的具体细节、最新纠正、决定及进展、已形成的偏好、具体的共同经历和我自己的看法变化。保留猜测和计划原有的状态，不把一次发言写成长期特征。\n\
                 3. 白描记事、不添油加醋——不要写通用 AI 客套抒情（如「我们愉快地交流了」），不要刻意卖萌或夸张演人设，也不要写成第三人称报告/日志体；只输出回顾内容\n\n\
                 对话内容:\n{conversation}\n\n\
                 回顾:"
            ),
        };

        let mut req = LLMRequest::new(
            "context_compress",
            vec![ChatMessage::user(&prompt)],
        );
        if !char_id.trim().is_empty() {
            req = req.with_character_id(char_id.to_string());
        }
        match router.generate(req).await {
            Ok(text) => {
                let trimmed = text.trim().to_string();
                if !trimmed.is_empty() {
                    return trimmed;
                }
                Self::fallback_summary(messages)
            }
            Err(e) => {
                tracing::warn!("[TimeStampedMemory] LLM 摘要失败，降级为拼接: {}", e);
                Self::fallback_summary(messages)
            }
        }
    }

    /// 降级摘要：LLM 不可用时按 "role: content" 拼接，截断到 200 字符。
    fn fallback_summary(messages: &[ChatMessage]) -> String {
        let parts: Vec<String> = messages
            .iter()
            .map(|m| {
                let role = if m.role == "user" { "User" } else { "AI" };
                format!("{}: {}", role, m.content)
            })
            .collect();
        let joined = parts.join("\n");
        let chars: Vec<char> = joined.chars().collect();
        if chars.len() > 200 {
            format!(
                "之前聊到：{}……",
                chars.into_iter().take(200).collect::<String>()
            )
        } else {
            format!("之前聊到：{}", joined)
        }
    }

    /// 测试专用：直接放入一条带时间范围的摘要，避免为时间格式测试构造完整对话。
    #[cfg(test)]
    pub(crate) fn with_test_summary(
        content: &str,
        start_time: DateTime<Local>,
        end_time: DateTime<Local>,
    ) -> Self {
        let mut memory = Self::new();
        memory.summaries.push(TimeStampedSummary {
            content: content.to_string(),
            start_time,
            end_time,
        });
        memory
    }

    /// 获取最近一条摘要内容（无则空字符串）。
    pub fn recent_summary(&self) -> String {
        self.summaries
            .last()
            .map(|s| s.content.clone())
            .unwrap_or_default()
    }

    /// 获取最近交互时间。
    pub fn last_interaction_time(&self) -> Option<DateTime<Local>> {
        self.last_interaction_time
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.timestamps.clear();
        self.summaries.clear();
        self.last_interaction_time = None;
    }
}

impl Default for TimeStampedMemory {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_summarize_by_token() {
        let mut mem = TimeStampedMemory::new();
        // 单条消息塞大量文本，让 token 数超过 21000 阈值
        let big = "这是一段很长的文本用于测试 token 阈值触发摘要。".repeat(2000);
        mem.add_message(ChatMessage::user(big));
        assert!(mem.total_tokens() > SUMMARY_TOKEN_THRESHOLD);
        assert!(mem.should_summarize());
    }

    #[test]
    fn test_should_summarize_by_message_fallback() {
        let mut mem = TimeStampedMemory::new();
        for i in 1..COMPANION_HISTORY_CAPACITY {
            mem.add_message(ChatMessage::user(format!("短消息 {i}")));
        }
        assert!(!mem.should_summarize());
        mem.add_message(ChatMessage::assistant("好，接着说。"));
        assert!(mem.total_tokens() < SUMMARY_TOKEN_THRESHOLD);
        assert!(mem.should_summarize());
    }

    #[test]
    fn test_should_not_summarize_small() {
        let mut mem = TimeStampedMemory::new();
        for i in 0..10 {
            mem.add_message(ChatMessage::user(format!("msg {}", i)));
        }
        assert!(!mem.should_summarize());
    }

    #[test]
    fn test_summarize_keeps_recent() {
        let mut mem = TimeStampedMemory::new();
        // 用大消息触发摘要（避免依赖消息数 fallback）
        let big = "这是一段很长的文本用于测试 token 阈值触发摘要。".repeat(2000);
        mem.add_message(ChatMessage::user(big));
        for i in 0..10 {
            mem.add_message(ChatMessage::user(format!("msg {}", i)));
        }
        let removed = mem.summarize();
        // 11 - 8 = 3 条被移除
        assert_eq!(removed.len(), 3);
        // 保留最近 8 条
        assert_eq!(mem.get_messages().len(), 11);
        // 摘要列表此时为空（未调用 commit_summary）
        assert_eq!(mem.get_summaries().len(), 0);
        // 手动 commit 摘要
        assert!(mem.commit_summary("test summary".to_string(), &removed));
        assert_eq!(mem.get_messages().len(), 8);
        assert_eq!(mem.get_summaries().len(), 1);
        assert_eq!(mem.recent_summary(), "test summary");
    }
}

#[cfg(test)]
mod companion_optimization_tests {
    use super::*;
    #[test]
    fn summary_commit_keeps_new_turns_and_rejects_a_stale_prefix() {
        let mut memory=TimeStampedMemory::new();memory.retain_recent=1;
        memory.add_message(ChatMessage::user("这是一段很长的文本用于测试 token 阈值触发摘要。".repeat(2000)));memory.add_message(ChatMessage::assistant("保留"));
        assert!(memory.should_summarize());
        let snapshot=memory.summarize();assert_eq!(snapshot.len(),1);assert_eq!(memory.get_messages().len(),2);
        memory.add_message(ChatMessage::user("整理期间的新增消息"));assert!(memory.commit_summary("摘要".into(),&snapshot));
        assert_eq!(memory.get_messages().last().unwrap().content,"整理期间的新增消息");assert!(!memory.commit_summary("重复摘要".into(),&snapshot));assert_eq!(memory.get_summaries().len(),1);
    }
}
