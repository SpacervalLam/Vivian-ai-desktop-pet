//! 破冰话题生成器
//!
//! 在用户长时间未交互时生成自然、个性化的破冰内容。
//! 仅使用 LLM 生成，LLM 失败则不交互（保持自然，避免机械化模板词）。

use crate::providers::base::LLMRequest;
use crate::providers::ModelRouter;

/// 破冰强度级别
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceBreakerLevel {
    /// 不破冰
    None,
    /// 轻柔
    Gentle,
    /// 温暖
    Warm,
    /// 重连
    Reengage,
}

impl IceBreakerLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            IceBreakerLevel::None => "none",
            IceBreakerLevel::Gentle => "gentle",
            IceBreakerLevel::Warm => "warm",
            IceBreakerLevel::Reengage => "reengage",
        }
    }

    /// 根据用户空闲秒数自动判定级别
    pub fn from_idle(idle_seconds: f64) -> Self {
        if idle_seconds >= 7200.0 {
            // 2 小时以上 → 重连
            IceBreakerLevel::Reengage
        } else if idle_seconds >= 1800.0 {
            // 30 分钟以上 → 温暖
            IceBreakerLevel::Warm
        } else if idle_seconds >= 600.0 {
            // 10 分钟以上 → 轻柔
            IceBreakerLevel::Gentle
        } else {
            IceBreakerLevel::None
        }
    }
}

/// 破冰内容生成器
pub struct IcebreakerGenerator;

impl IcebreakerGenerator {
    pub(crate) fn scene(ctx: &super::behavior::LlmContext, lang: &str) -> Option<(String, String, String)> {
        let level = IceBreakerLevel::from_idle(ctx.idle_seconds);
        if level == IceBreakerLevel::None || ctx.memory_hint.trim().is_empty() {
            return None;
        }
        let elapsed = super::format_elapsed_lang(ctx.idle_seconds, lang);
        let level = level.as_str();
        let (scene, instruction) = match lang {
            "en" => (format!("No keyboard or pointer activity for {elapsed} ({level}). The user may still be here."), "If a greeting fits, share one brief, ordinary thought. Use memory only for a specific thread that still matters. A long absence alone does not call for a reunion. Otherwise choose DONT_NOTIFY."),
            "ja" => (format!("入力が{elapsed}途切れています（{level}）。離席したとは限りません。"), "挨拶が自然なら短い一言だけ伝えてください。記憶は今も関係のある具体的な話題に使い、時間が空いたことだけで再会を演出せず、適切な話題がなければ DONT_NOTIFY を選んでください。"),
            _ => (format!("键鼠暂停活动约 {elapsed}（{level} 级别），用户可能仍在屏幕前。不要假设对方刚回来。"), "适合打招呼时说一句简短、平常的话。记忆只用于具体且仍相关的话题。时间间隔用来校准语气。没有自然切口时选择 DONT_NOTIFY。"),
        };
        Some((scene, String::new(), instruction.into()))
    }

    /// 生成一句对室友的破冰话。
    ///
    /// 与对用户的破冰不同：这里不需要记忆锚点，也不演重逢——两只桌宠在桌面上走到了
    /// 一起，只需要一句像样的招呼（或此刻心里的小事）。内容经跨角色总线投给室友，
    /// 后续回合由对方的心智自然接手，因此这里只负责"开口"，不写回复逻辑。
    pub async fn generate_peer_greeting(
        router: &ModelRouter,
        step: &crate::pipeline::steps::prompt::PromptBuildingStep,
        lang: &str,
        peer_name: &str,
        char_id: &str,
    ) -> Option<String> {
        let lang_norm = crate::pipeline::prompt_modules::normalize_lang(lang);
        let (scene, instr) = match lang_norm {
            "en" => (
                format!("Scene: on the desktop you have just come up beside your roommate {peer_name}. Both of you are visible to each other."),
                "Say one short, natural line to your roommate in your own voice — notice them, or a small thing on your mind. Do not explain that you walked over, do not force a question, do not narrate actions. Under 20 words.\nJSON: {\"text\": \"...\", \"expression\": \"...\"}",
            ),
            "ja" => (
                format!("シーン：デスクトップでルームメイトの{peer_name}のすぐそばまで来た。お互いに見えている。"),
                "自分の言葉で、ルームメイトに短く自然な一言を。歩いてきた説明や無理な質問、動作の描写はしない。20語以内。\nJSON: {\"text\": \"...\", \"expression\": \"...\"}",
            ),
            _ => (
                format!("场景：在桌面上，你刚好走到室友 {peer_name} 旁边，你们彼此都看得见。"),
                "用你自己的口吻对室友随口说一句短话——注意到 ta 了，或者此刻心里的一点小事。不要解释自己怎么走过来的，不要硬凑问题，不要描述动作，25 字以内。\n严格输出JSON：{\"text\": \"...\", \"expression\": \"...\"}",
            ),
        };
        let state = crate::pipeline::state::PipelineState { current_channel: "direct".into(), ..Default::default() };
        let messages = step.build_event_messages_with_voice_scopes(
            &state,
            &format!("{scene}\n{instr}"),
            &["peer_dynamic", "small_talk"],
        );
        let raw = router
            .generate(
                LLMRequest::new(crate::providers::base::TASK_DIALOGUE, messages)
                    .with_temperature(0.9)
                    .with_character_id(char_id.to_string())
                    .with_usage_tag("peer_icebreaker"),
            )
            .await
            .ok()?;
        Self::parse_response(&raw)
    }

    fn parse_response(raw: &str) -> Option<String> {
        let text = raw.trim();
        let start = text.find('{')?;
        let end = text.rfind('}')?;
        if end < start {
            return None;
        }
        let data: serde_json::Value = serde_json::from_str(&text[start..=end]).ok()?;
        let text: String = data.get("text")?.as_str()?.chars().take(60).collect();
        (!text.is_empty()).then_some(text)
    }
}
