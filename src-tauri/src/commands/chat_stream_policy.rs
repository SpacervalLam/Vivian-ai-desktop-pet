//! 聊天流式链路的纯判定策略。
//!
//! 这个模块刻意不依赖 `AppState` / `tauri` / 配置层，以便被 mini-crate 直接
//! 编译并跑表驱动断言。所有判定都只吃字符串与布尔值；调用方负责把枚举
//! 转成这里的入参（见 `chat.rs` 的 `From<&LlmErrorKind>`）。
//!
//! 拆 `send_message_stream_impl` 时，本模块里的门控条件是第一优先级不变量：
//! 改这里等于改聊天路由语义，必须先改测试再改实现。

/// 面对面渠道：用户"说出口"的话。广播是当众说出口，也算在内。
pub fn is_spoken_channel(channel: &str) -> bool {
    matches!(channel, "direct" | "broadcast")
}

pub fn is_broadcast(channel: &str) -> bool {
    channel == "broadcast"
}

/// 说出口的渠道在用户不在场时被拒绝。
///
/// 入参 channel 必须是经 `PresenceState::message_channel` 改写后的值：
/// direct + Rest/Offline 会被改写成 wechat，此时不应再走在场门禁。
pub fn presence_allows(channel: &str, presence: &str) -> bool {
    if !is_spoken_channel(channel) {
        return true;
    }
    // PresenceState::as_str(): online / edge / rest / offline。
    // can_direct() 与 is_in_presence() 都是 Online | Busy(edge)。
    matches!(presence, "online" | "edge")
}

/// Busy 状态下微信消息延后处理。
pub fn busy_deferred(channel: &str, presence: &str) -> bool {
    channel == "wechat" && presence == "edge"
}

/// 群聊让位：点名了别人且没点名自己。
pub fn yield_to_other(self_named: bool, other_named: bool) -> bool {
    other_named && !self_named
}

/// 第三者旁观记忆的准入条件。
///
/// 只有 direct（桌宠一对一面谈）才有"偷听者"：
/// - wechat 是私有对话
/// - wechat_group 每个角色各自记自己的账
/// - broadcast 里所有人都是听众，没有旁观者
/// - is_whisper 是悄悄话，其他角色听不到
pub fn bystander_enabled(is_whisper: bool, channel: &str) -> bool {
    !is_whisper && channel == "direct"
}

/// 公开房间（`send_spoken_turn` / `broadcast`）里，主说话者 A 回复完后，
/// 是否允许由本轮沉默在场的其他桌宠 B 自主评估插嘴。
///
/// 仅在单人回复（`responder_count == 1`）、存在至少一位沉默在场同伴、
/// 且不是向导/澄清或告别收尾轮次时开放；多人讨论/圆桌轮不再叠插嘴。
pub fn room_interjection_eligible(
    responder_count: usize,
    silent_listener_count: usize,
    is_clarify_or_guide: bool,
    is_closing_turn: bool,
) -> bool {
    responder_count == 1 && silent_listener_count >= 1 && !is_clarify_or_guide && !is_closing_turn
}

/// 与 `crate::resilience::LlmErrorKind` 一一对应的标签。
/// 新增变体时编译器会强制 `From` 实现同步更新。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    InvalidApiKey,
    InsufficientBalance,
    QuotaExceeded,
    RateLimited,
    ModelNotFound,
    ContextLengthExceeded,
    ContentPolicy,
    ServerError,
    Overloaded,
    Timeout,
    NetworkError,
    BadRequest,
    BudgetExhausted,
    RegionNotSupported,
    PermissionDenied,
    CircuitBreakerOpen,
    Unknown,
}

/// 把错误分类映射成前端 `chat:error` 的 `error_type` 字段。
/// 顺序有意义：具体变体优先，文案兜底只认 `MAIN_API_NOT_CONFIGURED`。
pub fn error_type_for(kind: ErrorKind, msg: &str) -> &'static str {
    match kind {
        ErrorKind::InvalidApiKey => "invalid_api_key",
        ErrorKind::InsufficientBalance => "insufficient_balance",
        ErrorKind::QuotaExceeded => "api_quota_exceeded",
        ErrorKind::RateLimited => "rate_limited",
        ErrorKind::Timeout => "timeout",
        ErrorKind::NetworkError => "network_error",
        ErrorKind::ModelNotFound => "model_not_found",
        ErrorKind::ContextLengthExceeded => "context_length",
        ErrorKind::ContentPolicy => "content_policy",
        ErrorKind::ServerError | ErrorKind::Overloaded => "server_error",
        ErrorKind::CircuitBreakerOpen => "circuit_breaker",
        ErrorKind::BudgetExhausted => "budget_exhausted",
        _ if msg.contains("MAIN_API_NOT_CONFIGURED") => "no_main_api",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_channels_are_direct_and_broadcast_only() {
        for channel in ["direct", "broadcast"] {
            assert!(is_spoken_channel(channel), "{channel}");
            assert_eq!(is_broadcast(channel), channel == "broadcast");
        }
        for channel in ["wechat", "wechat_group", "proactive", "cross_character", ""] {
            assert!(!is_spoken_channel(channel), "{channel}");
        }
    }

    #[test]
    fn presence_gate_only_applies_to_spoken_channels() {
        let cases = [
            ("direct", "online", true),
            ("direct", "edge", true),
            ("direct", "rest", false),
            ("direct", "offline", false),
            ("broadcast", "online", true),
            ("broadcast", "edge", true),
            ("broadcast", "rest", false),
            ("broadcast", "offline", false),
            // message_channel 改写后 direct+Rest/Offline 已是 wechat，不应再拦。
            ("wechat", "offline", true),
            ("wechat", "rest", true),
            ("wechat_group", "offline", true),
        ];
        for (channel, presence, expected) in cases {
            assert_eq!(presence_allows(channel, presence), expected, "{channel}/{presence}");
        }
    }

    #[test]
    fn busy_defers_only_wechat() {
        assert!(busy_deferred("wechat", "edge"));
        assert!(!busy_deferred("wechat", "online"));
        assert!(!busy_deferred("direct", "edge"));
        assert!(!busy_deferred("broadcast", "edge"));
        assert!(!busy_deferred("wechat_group", "edge"));
    }

    #[test]
    fn group_yield_needs_other_named_without_self_named() {
        assert!(yield_to_other(false, true));
        assert!(!yield_to_other(true, true));
        assert!(!yield_to_other(true, false));
        assert!(!yield_to_other(false, false));
    }

    #[test]
    fn bystander_memory_is_direct_only() {
        assert!(bystander_enabled(false, "direct"));
        assert!(!bystander_enabled(true, "direct"));
        for channel in ["broadcast", "wechat", "wechat_group", "proactive", ""] {
            assert!(!bystander_enabled(false, channel), "{channel}");
        }
    }

    #[test]
    fn room_interjection_runs_only_after_single_responder_non_closing_turn() {
        assert!(room_interjection_eligible(1, 1, false, false));
        assert!(room_interjection_eligible(1, 3, false, false));
        // Zero responders, multi-pet discussion, or no silent listeners: skip.
        assert!(!room_interjection_eligible(0, 2, false, false));
        assert!(!room_interjection_eligible(2, 1, false, false));
        assert!(!room_interjection_eligible(1, 0, false, false));
        // Guidance/clarification workflow or farewell turn: do not interrupt.
        assert!(!room_interjection_eligible(1, 2, true, false));
        assert!(!room_interjection_eligible(1, 2, false, true));
    }

    #[test]
    fn error_type_mapping_is_exhaustive() {
        let cases = [
            (ErrorKind::InvalidApiKey, "invalid_api_key"),
            (ErrorKind::InsufficientBalance, "insufficient_balance"),
            (ErrorKind::QuotaExceeded, "api_quota_exceeded"),
            (ErrorKind::RateLimited, "rate_limited"),
            (ErrorKind::Timeout, "timeout"),
            (ErrorKind::NetworkError, "network_error"),
            (ErrorKind::ModelNotFound, "model_not_found"),
            (ErrorKind::ContextLengthExceeded, "context_length"),
            (ErrorKind::ContentPolicy, "content_policy"),
            (ErrorKind::ServerError, "server_error"),
            (ErrorKind::Overloaded, "server_error"),
            (ErrorKind::CircuitBreakerOpen, "circuit_breaker"),
            (ErrorKind::BadRequest, "unknown"),
            (ErrorKind::RegionNotSupported, "unknown"),
            (ErrorKind::PermissionDenied, "unknown"),
            (ErrorKind::Unknown, "unknown"),
        ];
        for (kind, expected) in cases {
            assert_eq!(error_type_for(kind, "some provider error"), expected, "{kind:?}");
        }
    }

    #[test]
    fn main_api_fallback_wins_for_unclassified_errors() {
        assert_eq!(error_type_for(ErrorKind::Unknown, "MAIN_API_NOT_CONFIGURED"), "no_main_api");
        assert_eq!(error_type_for(ErrorKind::BadRequest, "prefix MAIN_API_NOT_CONFIGURED suffix"), "no_main_api");
        // 具体分类优先于文案兜底。
        assert_eq!(error_type_for(ErrorKind::Timeout, "MAIN_API_NOT_CONFIGURED"), "timeout");
    }
}
