//! 角色化系统错误反馈文案

/// 将系统级错误（API 配置、网络异常等）映射为角色口吻的提示台词。
pub fn system_error_to_character_text(error_type: &str) -> String {
    match error_type {
        "no_main_api" => "我好像还不太能说话呢…需要先配置好才能聊天哦。",
        "invalid_api_key" => "API Key 好像不对呢，去设置里检查一下吧。",
        "insufficient_balance" => "账户余额不足了哦，需要充值后才能继续聊天。",
        "api_quota_exceeded" => "今天说得有点多了，稍后再聊吧？",
        "rate_limited" => "等一下下哦，太快了我有点跟不上。",
        "network_error" => "信号不太好呢，听不太清楚…",
        "timeout" => "让我再想想…刚才的话好像没说完。",
        "model_not_found" => "配置的模型好像不存在呢，去设置里看看吧。",
        "context_length" => "聊得太久了，之前的事情我有点记不住了…开个新话题吧？",
        "content_policy" => "这个话题我不太能聊呢，换个话题吧？",
        "server_error" | "overloaded" => "服务器有点忙，等一下下再试试吧。",
        "circuit_breaker" => "最近出错太多了，先休息一下再聊吧。",
        _ => "出了点小问题，不过没关系，我在呢。",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_system_error_character_text() {
        let text = system_error_to_character_text("no_main_api");
        assert!(text.contains("配置"));
        assert!(!text.contains("no_main_api"));
    }

    #[test]
    fn test_unknown_error_fallback() {
        assert!(!system_error_to_character_text("unknown_error_xyz").is_empty());
    }
}
