//! 消息元数据与来源标记
//!
//! 标记每条对话消息的真实来源、投递渠道与通信上下文，供记忆准入与跨角色路由使用。

use serde::{Deserialize, Serialize};

/// 消息来源类型
///
/// - `User` / `Assistant`：正常对话路径，允许进入记忆
/// - `Tool`：工具执行结果，不抽取为用户事实
/// - `InnerMonologue`：角色内心独白，不进入对话记忆
/// - `Mirror`：外部控制器注入的内容（插件/游戏/Agent 回调），默认不进入记忆
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MessageSource {
    #[default]
    User,
    Assistant,
    Tool,
    InnerMonologue,
    Mirror,
}

impl MessageSource {
    /// 是否为可进入记忆的来源（用户真实发言或角色生成的回复）
    pub fn is_memory_eligible(self) -> bool {
        matches!(self, MessageSource::User | MessageSource::Assistant)
    }
}

/// Trusted routing metadata, kept separate from utterance text.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CommunicationContext {
    #[serde(default)] pub speaker: Option<String>,
    #[serde(default)] pub listener: Option<String>,
    #[serde(default)] pub knowledge_source: Option<String>,
    #[serde(default)] pub current_character: Option<String>,
    /// 场合：这条消息发生时双方处在哪种相处里（"direct" 面对面 / "wechat" 隔着屏幕）。
    ///
    /// 与 [`MessageMeta::channel`] 正交：channel 决定投递通道，venue 表示真实相处场合。
    #[serde(default)] pub venue: Option<String>,
}

impl CommunicationContext {
    pub fn from_metadata(value: &serde_json::Value, owner: &str) -> Self {
        let field = |key| value.get(key).and_then(|v| v.as_str()).map(str::to_owned);
        Self {
            speaker: field("speaker"),
            listener: field("listener"),
            knowledge_source: field("knowledge_source"),
            current_character: Some(owner.to_owned()),
            venue: field("venue"),
        }
    }
}

/// 消息元数据 — 标记内容来源、记忆策略与投递渠道
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MessageMeta {
    /// 内容来源
    #[serde(default)]
    pub source: MessageSource,
    /// 是否禁止进入记忆系统（true 则 AutoExtractor / UserFactStore 跳过）
    #[serde(default)]
    pub is_memory_disabled: bool,
    /// 镜像消息的外部控制器标签（如 "game" / "plugin"），仅 source=Mirror 时有意义
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror_kind: Option<String>,
    /// 消息渠道（"wechat" 聊天面板 / "direct" 直接说话），影响回复风格
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// 内容类型标记（"file" / "image"），由后端写入，不可被前端伪造。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker: Option<crate::stickers::StickerRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub communication: Option<CommunicationContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) recall_preview: Option<RecallPreview>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RecallPreview {
    pub conversation_id: String,
    pub memory_ids: Vec<String>,
}

impl MessageMeta {
    pub fn new(source: MessageSource) -> Self {
        let is_memory_disabled = !source.is_memory_eligible();
        Self {
            source,
            is_memory_disabled,
            mirror_kind: None,
            channel: None,
            kind: None,
            sticker: None,
            communication: None,
            recall_preview: None,
        }
    }

    pub fn with_mirror_kind(mut self, kind: impl Into<String>) -> Self {
        self.mirror_kind = Some(kind.into());
        self
    }

    pub fn with_channel(mut self, channel: impl Into<String>) -> Self {
        self.channel = Some(channel.into());
        self
    }

    pub fn user() -> Self {
        Self::new(MessageSource::User)
    }

    pub fn assistant() -> Self {
        Self::new(MessageSource::Assistant)
    }

    pub fn tool() -> Self {
        Self::new(MessageSource::Tool)
    }

    pub fn mirror(kind: impl Into<String>) -> Self {
        Self::new(MessageSource::Mirror).with_mirror_kind(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_source_memory_eligibility() {
        assert!(MessageSource::User.is_memory_eligible());
        assert!(MessageSource::Assistant.is_memory_eligible());
        assert!(!MessageSource::Tool.is_memory_eligible());
        assert!(!MessageSource::InnerMonologue.is_memory_eligible());
        assert!(!MessageSource::Mirror.is_memory_eligible());
        assert!(MessageMeta::mirror("game").is_memory_disabled);
        assert!(!MessageMeta::user().is_memory_disabled);
    }
}
