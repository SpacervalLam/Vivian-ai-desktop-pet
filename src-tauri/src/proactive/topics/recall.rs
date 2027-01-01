//! 回忆话题的专属指令。消息角色、语气和静默协议由陪伴拼装统一提供。

pub struct MemoryRecall;

impl MemoryRecall {
    pub(crate) fn scene(ctx: &crate::proactive::behavior::LlmContext, lang: &str) -> Option<(String, String, String)> {
        // Cached hooks and assistant wording can inform context, but they do not
        // establish that the user wants to revisit a topic.
        ctx.memory_hint.lines().rev().any(|line| {
            line.trim().strip_prefix("user:").is_some_and(|text| !text.trim().is_empty())
        }).then_some(())?;
        let elapsed = ctx.seconds_since_user_message
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
            .map(|seconds| crate::proactive::format_elapsed_lang(seconds, lang))
            .unwrap_or_else(|| match lang {
                "en" => "unknown".into(),
                "ja" => "不明".into(),
                _ => "未知".into(),
            });
        let (scene, instruction) = match lang {
            "en" => (format!("Time since last talk: {elapsed}."), "Follow up only when the user’s own words support a specific unfinished matter. Keep it under 30 characters, allow a statement, and avoid inventing an outcome or promise. If there is no opening, choose DONT_NOTIFY."),
            "ja" => (format!("最後の会話から: {elapsed}。"), "ユーザー自身が話した未完了の話題にだけ、30文字以内で軽く触れてください。質問は必須ではありません。結果や約束を作らず、自然なきっかけがなければ DONT_NOTIFY を選んでください。"),
            _ => (format!("距用户上次发言的时间为 {elapsed}。"), "只在用户原话确有值得接续的未完事项时，写一句 30 字以内的轻松接话。可以用陈述，保留原来的事实和归属。有自然切口才开口，否则选择 DONT_NOTIFY。"),
        };
        Some((scene, String::new(), instruction.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::MemoryRecall;
    use crate::proactive::behavior::LlmContext;

    #[test]
    fn recall_requires_an_attributed_user_turn() {
        let mut ctx = LlmContext { memory_hint: "assistant: 晚安".into(), ..Default::default() };
        assert!(MemoryRecall::scene(&ctx, "zh").is_none());
        ctx.memory_hint = "user: 明天要面试\nassistant: 祝你顺利".into();
        assert!(MemoryRecall::scene(&ctx, "zh").is_some());
    }
}
