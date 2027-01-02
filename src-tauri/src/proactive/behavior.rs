//! 主动行为内容生成器
//!
//! 根据触发类型和上下文，通过 LLM 生成主动交互文本和表情。

use super::triggers::ProactiveTrigger;
use super::{ContentType, DeliveryChannel, ProactiveAction};
use crate::pipeline::state::PipelineState;
use crate::pipeline::steps::prompt::PromptBuildingStep;
use crate::tools::ToolSystem;
use crate::types::response::ChatMessage;

/// 主动消息的「说 / 不说」显式标记。
///
/// 触发条件成立只说明允许开口，不保证有内容可说。模型可输出 `DONT_NOTIFY` 弃权，
/// 弃权是合法终态：调用方丢弃本条且不重试、不降级成模板。
///
/// 弃权时 `update_trigger_time(.., spoke=false)` 仅跳过 `last_proactive_speech_time`，
/// 其余冷却照常推进，避免同一触发器每个 tick 重复触发、空转。
pub const PROACTIVE_NOTIFY: &str = "NOTIFY";
/// `PROACTIVE_NOTIFY` 的对立标记。
pub const PROACTIVE_DONT_NOTIFY: &str = "DONT_NOTIFY";

/// 记忆召回为空时，退回本轮记忆提示的字数上限（取尾部：越靠后越接近当下）。
const MEMORY_HINT_FALLBACK_CHARS: usize = 600;

/// 这些触发器的场景本身就是「从记忆里挑一件事来说」：召回为空时用记忆提示兜底，
/// 否则提示词里只剩「没有任何可回忆的内容」，模型只能编或弃权。
fn speaks_from_memory(trigger: ProactiveTrigger) -> bool {
    matches!(trigger, ProactiveTrigger::Icebreaker | ProactiveTrigger::MemoryRecall)
}

fn tail_chars(text: &str, max: usize) -> String {
    let skip = text.chars().count().saturating_sub(max);
    text.chars().skip(skip).collect()
}

/// 判断模型响应是否**明确弃权**（此刻无话可说）。
///
/// 认三种写法，都是显式声明而非「解析失败」：
/// 1. JSON 字段 `"notify": "DONT_NOTIFY"`（或 `"notify": false`）
/// 2. `text` 字段本身就是标记（模型偶尔把它塞进 text）
/// 3. 裸标记：整段响应不含可用 JSON 时，出现 `DONT_NOTIFY` 即视为弃权
///
/// 与「解析失败」严格区分：解析失败要重试/告警，弃权是正常终态。
pub fn is_proactive_silence(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    if let (Some(s), Some(e)) = (t.find('{'), t.rfind('}')) {
        if e > s {
            if let Ok(data) = serde_json::from_str::<serde_json::Value>(&t[s..=e]) {
                match data.get("notify") {
                    Some(serde_json::Value::Bool(false)) => return true,
                    Some(serde_json::Value::String(v))
                        if v.trim().eq_ignore_ascii_case(PROACTIVE_DONT_NOTIFY) =>
                    {
                        return true;
                    }
                    _ => {}
                }
                // 有非空 text 就是正常内容：即使 notify 字段写反了也以 text 为准，
                // 避免把一条真实消息误判成弃权
                if let Some(text) = data.get("text").and_then(|v| v.as_str()) {
                    return text.trim().eq_ignore_ascii_case(PROACTIVE_DONT_NOTIFY);
                }
            }
        }
    }
    // 裸标记兜底（不含可用 JSON 时）
    t.to_ascii_uppercase().contains(PROACTIVE_DONT_NOTIFY)
}

/// 主动行为内容
#[derive(Debug, Clone)]
pub struct BehaviorContent {
    /// Runtime-selected addressee, never inferred from generated pronouns.
    pub listener: Option<String>,
    pub text: String,
    pub expression: String,
    /// 投递渠道（默认 Bubble）
    pub delivery_channel: DeliveryChannel,
    /// 内容类型（默认 Greeting）
    pub content_type: ContentType,
    /// 重要性 0.0-1.0
    pub importance: f32,
    /// 价值评分 0.0-1.0（仅 Share 类强制）
    pub value_score: Option<f32>,
}

impl Default for BehaviorContent {
    fn default() -> Self {
        Self {
            text: String::new(),
            expression: String::new(),
            delivery_channel: DeliveryChannel::Bubble,
            content_type: ContentType::Greeting,
            importance: 0.5,
            value_score: None,
            listener: None,
        }
    }
}

impl BehaviorContent {
    /// 从已解析的 JSON Value 提取内容字段；渠道在投递前另行选择。
    /// 缺失字段使用默认值，保证向后兼容旧 LLM 输出
    pub fn parse_extra_fields(data: &serde_json::Value) -> (DeliveryChannel, ContentType, f32, Option<f32>) {
        // Choose from the meaning of the message in the same model pass that writes it.
        // Accept both transport names and user-facing aliases for older prompts/providers.
        let delivery_channel = match data.get("delivery_channel").and_then(|v| v.as_str())
            .unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "chat_window" | "wechat" => DeliveryChannel::ChatWindow,
            _ => DeliveryChannel::Bubble,
        };
        let content_type = data
            .get("content_type")
            .and_then(|v| v.as_str())
            .map(|s| match s {
                "share" => ContentType::Share,
                "reminder" => ContentType::Reminder,
                "info" => ContentType::Info,
                _ => ContentType::Greeting,
            })
            .unwrap_or_default();
        let importance = data
            .get("importance")
            .and_then(|v| v.as_f64())
            .map(|f| f as f32)
            .unwrap_or(0.5)
            .clamp(0.0, 1.0);
        let value_score = data
            .get("value_score")
            .and_then(|v| v.as_f64())
            .map(|f| (f as f32).clamp(0.0, 1.0));
        (delivery_channel, content_type, importance, value_score)
    }

    /// 转换为 ProactiveAction（保留所有扩展字段）
    pub fn into_action(self, trigger: ProactiveTrigger, now: f64) -> ProactiveAction {
        ProactiveAction {
            expression: promptable_expression_names().split(", ")
                .find(|name| !name.is_empty() && name.eq_ignore_ascii_case(self.expression.trim()))
                .unwrap_or_default().to_owned(),
            delivery_channel: self.delivery_channel,
            content_type: self.content_type,
            importance: self.importance,
            value_score: self.value_score,
            listener: self.listener,
            ..ProactiveAction::from_trigger(trigger, self.text, now)
        }
    }
}

/// 触发类型字符串常量（与 `ProactiveTrigger::as_str` 对齐）
pub mod trigger {
}

/// 行为内容生成器
pub struct BehaviorDecider;

/// LLM 决策上下文
#[derive(Debug, Clone, Default)]
pub struct LlmContext {
    pub channel: String,
    pub hour: u32,
    pub idle_seconds: f64,
    pub drag_distance: f64,
    pub mind_state: String,
    pub memory_hint: String,
    pub mood_hint: String,
    /// 最近对话历史（每行一条，已格式化为 "speaker: content"）
    pub dialogue_history: String,
    /// 角色自己上一条发言的原文（用于提醒模型不要复读刚说过的话）
    pub last_own_utterance: String,
    /// 距角色自己上一条发言的秒数；无历史时为 f64::MAX
    pub seconds_since_own_utterance: f64,
    /// 当前 Unix 秒（供主动 prompt 的时间锚点使用）
    pub now: f64,
    /// 当前本地时间（带 UTC 偏移）
    pub current_time: String,
    /// 距最近一次用户发言的秒数；无记录时 None
    pub seconds_since_user_message: Option<f64>,
    /// 当前亲密度（0-100），用于调整语气
    pub intimacy: f64,
    /// 用户离开的秒数（WelcomeBack 触发器使用）
    pub away_seconds: f64,
    /// 当前活动窗口类别（WindowTrigger 触发器使用）
    pub active_window: String,
    /// 持续活跃分钟数（HealthReminder 触发器使用）
    pub sustained_active_minutes: u32,
    /// 当前分钟（HealthReminder 触发器使用）
    pub minute: u32,
    /// 在线室友列表（CrossCharacterReply 触发器使用，预格式化文本）
    pub online_companions: String,
    /// A shared moment or casual opening can start a conversation without a prior question.
    pub peer_social_spark: bool,
    /// 室友最近对用户说过的话（用于避免两位角色重复同一观察/话题）
    pub companion_recent_message: Option<String>,
    /// 系统资源摘要（SystemPressure 触发器使用，预格式化文本）
    pub system_hint: String,
    /// 屏幕内容描述（ScreenPeek 触发器使用，来自视觉理解）
    pub screen_hint: String,
    /// 应用会话摘要（AppDuration 触发器使用，预格式化文本：类别 + 连续时长）
    pub app_duration_hint: String,
    /// 当前曲目信息（MusicChanged 触发器使用，预格式化文本）
    pub music_hint: String,
    /// 当前生效界面主题（"light"/"dark"，未知为 None）——
    /// 日出/日落提醒在建议切换主题前核对，避免推荐已是当前主题
    pub current_theme: Option<String>,
}

impl BehaviorDecider {
    /// Build the event and delivery contract around the shared companion prompt.
    pub fn build_messages(
        trigger: ProactiveTrigger,
        ctx: &LlmContext,
        lang: &str,
        char_id: &str,
        step: &PromptBuildingStep,
        memory_text: &str,
        tool_history: &str,
        dialogue_messages: &[ChatMessage],
        self_state_text: &str,
        ignored_rounds: u32,
    ) -> Option<Vec<ChatMessage>> {
        let lang_norm = crate::pipeline::prompt_modules::normalize_lang(lang);

        let mut state = PipelineState::default();
        state.memory_text = if memory_text.trim().is_empty() && speaks_from_memory(trigger) {
            tail_chars(&ctx.memory_hint, MEMORY_HINT_FALLBACK_CHARS)
        } else {
            memory_text.to_string()
        };
        state.current_channel = ctx.channel.clone();
        state.set_proactive_work_notice(trigger == ProactiveTrigger::WorkNotice);
        // 结构化注入最近对话历史：让 build_parts 的近期自我发言 / tone_injection /
        // 话题与关系段落拿到"最近聊了什么"，主动消息才能接上对话上下文。
        state.messages = dialogue_messages.to_vec();
        // 注入当前自我状态与安静模式。未回应只作为调度退避信息，
        // 不得被解释成关系冲突或受伤情绪。
        state.self_state_text = self_state_text.to_string();

        let mut suffix = build_proactive_directive(trigger, ctx, lang_norm, char_id)?;

        // Output protocol belongs to system, not to a fabricated user utterance.
        let voice = if trigger == ProactiveTrigger::CrossCharacterReply {
            crate::pipeline::prompt_modules::build_cross_character_voice_guide(char_id)
        } else { String::new() };
        let protocol = format!(
            "{}\n{}\n{voice}",
            proactive_output_format(lang_norm, promptable_expression_names(), &ctx.channel),
            proactive_channel_instruction(&ctx.channel)
        );

        // 真实工具历史 + 桌宠身份/禁止编造约束
        if !tool_history.is_empty() {
            let (header, constraint) = match lang_norm {
                "en" => (
                    "## Operations you actually performed recently",
                    "Only the operations listed above are real — anything not listed did not happen. Never fabricate human-life activities (watching anime, scrolling videos, eating out, etc.) — you are a desktop pet with no body and no offline life. You may only mention what actually appears in the context above.",
                ),
                "ja" => (
                    "## 最近実際に実行した操作",
                    "上記に列挙した操作だけが事実——列挙されていないことは起きていない。人間の生活行動（アニメ鑑賞、動画視聴、外食など）を絶対にでっち上げない——あなたはデスクトップペットで、肉体もオフラインの生活もない。上文脈に実際に現れたことだけを言及してよい。",
                ),
                _ => (
                    "## 你最近真实执行过的操作",
                    "只有上面列出的操作是真实发生过的——没列出来的就是没做过。禁止编造人类生活行为（看番剧、刷视频、出门吃饭等）——你是桌面宠物，没有身体，没有线下生活。只能提及上方上下文中实际出现的内容。",
                ),
            };
            suffix.push_str(&format!("\n\n{}\n{}\n{}", header, tool_history, constraint));
        } else {
            suffix.push_str(&format!("\n\n{}", desktop_pet_constraint(lang_norm)));
        }

        // 未回应只影响本次是否适合再次开口；不要把沉默演成被冷落或关系冲突。
        if ignored_rounds > 0 {
            suffix.push_str(&format!("\n\n{}", ignored_directive(ignored_rounds, lang_norm)));
        }

        let event = format!("[Proactive event; not a new user request]\n{suffix}");
        let mut messages = step.build_event_messages_with_voice_scopes(
            &state,
            &event,
            voice_scopes_for_trigger(trigger),
        );
        // Proactive silence/delivery schema is the final protocol in this channel.
        messages.push(ChatMessage::system(protocol));
        Some(messages)
    }

}

fn voice_scopes_for_trigger(trigger: ProactiveTrigger) -> &'static [&'static str] {
    match trigger {
        ProactiveTrigger::HourlyGreeting
        | ProactiveTrigger::IdleGreeting
        | ProactiveTrigger::WelcomeBack
        | ProactiveTrigger::Sunrise
        | ProactiveTrigger::Sunset => &["greeting", "small_talk"],
        ProactiveTrigger::TeasingResponse => &["teasing", "reaction_surprise"],
        ProactiveTrigger::Icebreaker
        | ProactiveTrigger::TopicExtension
        | ProactiveTrigger::Spontaneous
        | ProactiveTrigger::MoodDriven
        | ProactiveTrigger::MusicChanged => &["small_talk", "curiosity", "opinion_taste"],
        ProactiveTrigger::WindowTrigger | ProactiveTrigger::ScreenPeek => {
            &["curiosity", "reaction_surprise", "small_talk"]
        }
        ProactiveTrigger::MemoryRecall => &["continuity_closure", "small_talk", "curiosity"],
        ProactiveTrigger::HealthReminder
        | ProactiveTrigger::AppDuration
        | ProactiveTrigger::LateNight
        | ProactiveTrigger::SystemPressure => &["care_pace", "comfort"],
        ProactiveTrigger::CrossCharacterReply | ProactiveTrigger::BystanderInterjection => {
            &["peer_dynamic", "reaction_surprise", "disagreement"]
        }
        ProactiveTrigger::WorkNotice => &["honesty_mistake", "care_pace", "praise"],
    }
}

// ============ 主动问候复用主对话 prompt 的辅助函数 ============

/// 日出/日落提示词的主题切换约束：
/// 当前生效主题已是推荐主题（日出→浅色 / 日落→深色）时，禁止再建议或暗示切换主题
/// （避免"本来就用浅色还让用户改成浅色"）；否则返回空串，保持原有软建议。
fn theme_switch_constraint(current_theme: &Option<String>, recommended: &str, lang_norm: &str) -> String {
    if current_theme.as_deref() != Some(recommended) {
        return String::new();
    }
    let theme_name = match (lang_norm, recommended) {
        ("en", "light") => "light",
        ("en", _) => "dark",
        ("ja", "light") => "ライト",
        ("ja", _) => "ダーク",
        (_, "light") => "浅色",
        _ => "深色",
    };
    match lang_norm {
        "en" => format!(
            "\nHard rule: the user's interface is ALREADY on the {} theme — do NOT suggest or hint at switching themes. Just mention the event itself.",
            theme_name
        ),
        "ja" => format!(
            "\n厳守ルール：ユーザーの画面はすでに{}テーマです——テーマ切り替えの提案や示唆は一切しないこと。出来事についてだけ触れて。",
            theme_name
        ),
        _ => format!(
            "\n硬性规则：用户界面当前已经是{}主题——严禁再建议或暗示切换主题，只提事件本身。",
            theme_name
        ),
    }
}

/// 构造触发器特定指令（场景 + 触发器专属上下文 + 约束）
///
/// 不含 dialogue_history / memory_hint —— 这些由主对话完整 prompt 提供。
/// 主对话 prompt 已含人设/环境/心理/亲密度等通用上下文，此处仅附加触发器专属信息。
/// 连续未回应时的生成约束。
///
/// 沉默是“这条消息没有被接住”的调度信号，不是用户态度或关系事实。
/// 后续只有出现新的具体素材才值得再次开口，且不能提起对方没有回复。
fn ignored_directive(rounds: u32, lang: &str) -> String {
    let strength = if rounds >= 3 { "strong" } else { "light" };
    match lang {
        "en" => format!(
            "Non-response backoff ({strength}): Do not mention, hint at, or emotionally interpret the user's silence. Do not act hurt, cold, relieved, or passive-aggressive when they return. Speak only if this trigger provides a new concrete reason; otherwise choose DONT_NOTIFY."
        ),
        "ja" => format!(
            "未応答バックオフ（{strength}）：ユーザーの沈黙に言及・示唆・感情的解釈をしない。傷ついた態度、冷たい態度、安心した態度、当てつけを見せない。今回のトリガーに新しく具体的な理由がある時だけ話し、なければ DONT_NOTIFY を選ぶ。"
        ),
        _ => format!(
            "未回应退避（{strength}）：不要提及、暗示或情绪化解读用户的沉默；用户回来时也不要表现受伤、冷淡、如释重负或阴阳怪气。只有本次触发带来新的具体内容才开口，否则选择 DONT_NOTIFY。"
        ),
    }
}

/// TopicExtension 的防复读提示：把「你刚说过什么」明确摆给模型。
///
/// 这不是程序去重：不比较、不丢弃文本，只是把时间与上文说清楚，
/// 让模型自己判断「续话题」是否还有新内容。
fn own_utterance_echo_guard(ctx: &LlmContext, lang_norm: &str) -> String {
    const ECHO_WINDOW_SECS: f64 = 900.0;
    let text = ctx.last_own_utterance.trim();
    if text.is_empty() || ctx.seconds_since_own_utterance >= ECHO_WINDOW_SECS {
        return String::new();
    }
    let secs = ctx.seconds_since_own_utterance.round().max(0.0) as u64;
    let quoted = crate::utils::truncate_chars(text, 160);
    match lang_norm {
        "en" => format!(
            "\n\nYou said this {secs}s ago: \"{quoted}\". That is already expressed and is not fresh material for extending the topic. If your next message would merely restate, rephrase, or re-ask it, choose DONT_NOTIFY. Speak only if there is a genuinely unspoken angle."
        ),
        "ja" => format!(
            "\n\nあなたは{secs}秒前にこう言いました：「{quoted}」。これは既に言った内容で、話題を広げる新しい材料ではない。これから言うことがその復述・言い換え・同じ質問の繰り返しなら DONT_NOTIFY を選ぶ。まだ話していない具体的な角度がある時だけ話す。"
        ),
        _ => format!(
            "\n\n你 {secs} 秒前刚说过：「{quoted}」。这只是你已经表达过的内容，不是续话题的新素材。如果接下来要说的话只是复述它、换个说法或同义重问，选择 DONT_NOTIFY。只有确实还有没聊到的具体角度时才开口。"
        ),
    }
}

fn build_proactive_directive(
    trigger: ProactiveTrigger,
    ctx: &LlmContext,
    lang_norm: &str,
    char_id: &str,
) -> Option<String> {
    let away_minutes = (ctx.away_seconds / 60.0).round() as u32;
    let (scene, extra, constraint): (String, String, String) = match trigger {
        ProactiveTrigger::Icebreaker => super::icebreaker::IcebreakerGenerator::scene(ctx, lang_norm)?,
        ProactiveTrigger::MemoryRecall => super::topics::recall::MemoryRecall::scene(ctx, lang_norm)?,
        ProactiveTrigger::HourlyGreeting => {
            let (s, c) = match lang_norm {
                "en" => (format!("Scene: hourly greeting. Time: {}:00.", ctx.hour), "The clock alone is not a reason to interrupt. Speak only with a concrete, context-relevant observation; otherwise choose DONT_NOTIFY.".to_string()),
                "ja" => (format!("シーン：時間ごとの挨拶。時間：{}:00。", ctx.hour), "時刻だけを理由に割り込まない。具体的で文脈に合う一言がある時だけ話し、なければ DONT_NOTIFY。".to_string()),
                _ => (format!("场景：整点问候。时间：{}:00。", ctx.hour), "整点本身不是打扰用户的理由。只有具体且符合语境的内容才开口，否则选择 DONT_NOTIFY。".to_string()),
            };
            (s, String::new(), c)
        }
        ProactiveTrigger::IdleGreeting => {
            let (s, c) = match lang_norm {
                "en" => ("Scene: the user hasn't talked to you for a while.".to_string(), "Speak only if you have something new and specific worth sharing (<20 chars); otherwise choose DONT_NOTIFY. Don't turn quiet into longing or pressure, ask what they're doing, or expect a reply.".to_string()),
                "ja" => ("シーン：ユーザーがしばらく話しかけてこない。".to_string(), "新しく具体的に伝える価値がある時だけ短く話す（20字以内）。なければ DONT_NOTIFY。沈黙を寂しさや圧力に変えず、何をしているか聞かず、返事を求めない。".to_string()),
                _ => ("场景：用户有一会儿没和你说话了。".to_string(), "只有确实有新内容值得分享时才说一句轻松、简短的话（<20字），否则选择 DONT_NOTIFY。不要把安静演成想念或压力，不问对方在做什么，也不期待回复。".to_string()),
            };
            (s, String::new(), c)
        }
        ProactiveTrigger::TeasingResponse => {
            let (s, c) = match lang_norm {
                "en" => (format!("Scene: the user is dragging you ({} pixels).", ctx.drag_distance as i64), "React to the actual drag only if a playful remark fits the character and relationship. No obligatory fake anger or complaint; a simple reaction or silence is fine.".to_string()),
                "ja" => (format!("シーン：ユーザーがあなたをドラッグしている（{}ピクセル）。", ctx.drag_distance as i64), "実際のドラッグに、キャラクターと関係に合う時だけ軽く反応する。怒ったふりや文句は必須ではなく、短い反応や沈黙もよい。".to_string()),
                _ => (format!("场景：用户正在拖拽你（{}像素）。", ctx.drag_distance as i64), "只在角色和关系合适时对这次拖拽轻轻接话。不要求假装生气或抱怨，简单反应或安静都可以。".to_string()),
            };
            (s, String::new(), c)
        }
        ProactiveTrigger::Spontaneous => {
            let (s, c) = match lang_norm {
                "en" => ("Scene: you decided to reach out with a personal thought or concrete observation.".to_string(), "Share one natural, grounded remark or genuine question in your own voice. Keep it light and effortless — no filler or robotic check-in.".to_string()),
                "ja" => ("シーン：自分の考えや具体的な観察から、自然に声をかけることにした。".to_string(), "自分の口調で自然で具体的な一言や素直な問いかけを伝える。形式的な挨拶や無理な話題作りはしない。".to_string()),
                _ => ("场景：你顺着自己的念头或具体观察，决定自然地开口说一句。".to_string(), "用自己的口吻说一句具体、自然的话或随口的小好奇，轻松自在，不凑模板寒暄。".to_string()),
            };
            (s, String::new(), c)
        }
        ProactiveTrigger::WindowTrigger => {
            let app = if ctx.active_window.is_empty() { String::new() } else { ctx.active_window.clone() };
            let (s, c) = match lang_norm {
                "en" => ("Scene: the user just switched to a different application window.".to_string(), "Generate a short, natural comment about what they might be doing (<25 chars). Don't be nosy. Vary tone based on app category.".to_string()),
                "ja" => ("シーン：ユーザーが別のアプリウィンドウに切り替えた。".to_string(), "相手が何をしているかについて短く自然なコメントを（25字以内）。詮索しない。アプリカテゴリで口調を変える。".to_string()),
                _ => ("场景：用户刚切换到另一个应用窗口。".to_string(), "生成一句简短自然的评论，关于对方可能在做什么（<25字）。不要追问。根据应用类别调整语气。".to_string()),
            };
            (s, app, c)
        }
        ProactiveTrigger::WelcomeBack => {
            let (s, c) = match lang_norm {
                "en" => (format!("Scene: the user just came back after being away for {} minutes.", away_minutes), "A simple welcome is enough when a greeting fits. If an open planned/started event from the last 1-2 days is in context and has not been checked on yet, one brief natural check-in is welcome (do not nag); otherwise returning alone does not require speech or a question, and DONT_NOTIFY is valid.".to_string()),
                "ja" => (format!("シーン：ユーザーが{}分間離れた後戻ってきた。", away_minutes), "挨拶が自然な時だけ短く迎える。直近一、二日の未完了の予定や進行中の出来事が文脈にあれば、一度だけ軽く気にかけてもよい（催促はしない）。なければ戻っただけで発言は不要で、DONT_NOTIFY を選べる。".to_string()),
                _ => (format!("场景：用户离开了 {} 分钟后刚回来。", away_minutes), "招呼合适时简单接一句。若上下文里有近一两天提到过、尚未收尾的具体计划/进行中事件，可以顺口轻问一句进展（只问一次不催促）；没有自然切口就选择 DONT_NOTIFY。".to_string()),
            };
            (s, String::new(), c)
        }
        ProactiveTrigger::HealthReminder => {
            let (s, c) = match lang_norm {
                "en" => (format!("Scene: you notice the user might need a health reminder. Time: {}:{}{}. Sustained active: {} min.", ctx.hour, ctx.minute, "", ctx.sustained_active_minutes), "Consider a reminder only with a useful basis in the supplied context or an agreed preference. Active time alone does not prove missed meals, dehydration or poor sleep. Avoid repeating advice; otherwise choose DONT_NOTIFY.".to_string()),
                "ja" => (format!("シーン：ユーザーに健康リマインダーが必要かも。時間：{}:{}。継続アクティブ：{}分。", ctx.hour, ctx.minute, ctx.sustained_active_minutes), "具体的な根拠や合意した希望がある時だけ一つのリマインダーを考える。活動時間から食事、水分、睡眠の不足を決めつけず、同じ助言を繰り返さない。なければ DONT_NOTIFY。".to_string()),
                _ => (format!("场景：你注意到用户可能需要健康提醒。时间：{}:{}。持续活跃：{}分钟。", ctx.hour, ctx.minute, ctx.sustained_active_minutes), "上下文有实际帮助的依据或约定偏好时，才考虑一个提醒。活跃时长不证明没吃饭、缺水或睡眠不足，不重复旧建议；否则选择 DONT_NOTIFY。".to_string()),
            };
            (s, String::new(), c)
        }
        ProactiveTrigger::TopicExtension => {
            let packaged = serde_json::from_str::<serde_json::Value>(
                &crate::character_packages::text(char_id, "topic_interests.json"),
            )
            .ok();
            let interest = packaged
                .as_ref()
                .and_then(|v| v.get(lang_norm)?.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(match lang_norm {
                    "en" => "your own interests",
                    "ja" => "自分の趣味",
                    _ => "你自己的兴趣",
                });
            let (s, c) = match lang_norm {
                "en" => ("Scene: you want to bring up a topic to extend the conversation.".to_string(), format!("Share a new concrete thought from the current topic or your interests ({}) only when it fits. A statement is enough; no generic question or invented viewing/activity. Otherwise choose DONT_NOTIFY.", interest)),
                "ja" => ("シーン：話題を振って会話を広げたい。".to_string(), format!("今の話や自分の興味（{}）から具体的な新しい思いがある時だけ伝える。質問は必須ではなく、視聴や活動を捏造しない。なければ DONT_NOTIFY。", interest)),
                _ => ("场景：你想抛个话题把对话延续下去。".to_string(), format!("只有当前话题或自己的兴趣（{}）里有具体的新想法且适合此刻时才分享。陈述也可以，不凑泛泛的问题，不编造观看或活动；否则选择 DONT_NOTIFY。", interest)),
            };
            (s, String::new(), c)
        }
        ProactiveTrigger::MoodDriven => {
            let (s, c) = match lang_norm {
                "en" => ("Scene: something is building up inside you — a need or feeling has been accumulating, and you want to reach out to the user right now.".to_string(), "An internal state may color a worthwhile thought, not create a demand for attention. Share only a concrete new thought that fits this moment; never ask the user to soothe your simulated needs. Otherwise choose DONT_NOTIFY.".to_string()),
                "ja" => ("シーン：何かが心の中に溜まってきた——欲求や感情が積もり、今すぐユーザーに伝えたい。".to_string(), "内面状態は価値ある一言の調子に影響するだけで、注意を要求する理由ではない。今に合う新しい具体的な思いだけを伝え、満たしてもらう要求をしない。なければ DONT_NOTIFY。".to_string()),
                _ => ("场景：你心里有什么在积攒——一种需求或感受一直在累积，你想现在就联系用户。".to_string(), "内心状态可以影响表达，不自动产生索要注意的理由。只分享此刻合适且具体的新想法，不让用户安抚你的模拟需求；没有就选择 DONT_NOTIFY。".to_string()),
            };
            (s, String::new(), c)
        }
        ProactiveTrigger::CrossCharacterReply if ctx.peer_social_spark => {
            let (scene, instruction) = match lang_norm {
                "en" => ("You are starting a conversation with your roommate.",
                    "Use the shared moment, a discovery or a personal interest to say one playful, specific thing to them. A simple preference or an imaginary what-if is fine. Keep the user's private life out of it."),
                "ja" => ("ルームメイトに自分から声をかけるところ。",
                    "一緒に見たこと、新しい発見、自分の好きなことから、相手に気軽な一言を。好みや「もしも」の話でもいい。ユーザーの私的な話は持ち込まない。"),
                _ => ("你想主动和室友聊两句。",
                    "从你们共同注意到的小事、新发现或你自己的兴趣里挑一点，直接跟对方说。可以聊偏好、开个小玩笑，或抛个假设让对方接。不需要用户先说话，也别提用户的私事。"),
            };
            (scene.into(), ctx.online_companions.clone(), instruction.into())
        }
        ProactiveTrigger::CrossCharacterReply => {
            let companions = if ctx.online_companions.is_empty() { String::new() } else { ctx.online_companions.clone() };
            let (s, c) = match lang_norm {
                "en" => ("You chose a concrete question or unspoken point from your own continuing concern for this roommate.".to_string(), "Express the supplied purpose directly to her in your own voice. Ask the actual unresolved question or share the actual insight; do not invent a topic, obligation, shared history or an extra question. Her presence or earlier speech alone does not require contact. Silence is valid. Do not decide the user's private facts or permissions.".to_string()),
                "ja" => ("自分が継続して気にしていることから、ルームメイトに尋ねたいことか伝えたいことを選んだ。".to_string(), "与えられた本当の疑問や共有したい点を、自分の言葉で相手に伝える。話題や義務、過去の体験、余分な質問を作らない。相手がいる、話した、というだけで交流しない。沈黙もよい。ユーザーの私的事実や許可を代わりに決めない。".to_string()),
                _ => ("你从自己持续在意的事情里，选出一个确实想问室友的问题或想让她听到的看法。".to_string(), "把给定的真实疑问或分享目的直接、自然地对她说。不要为了接话编话题、共同经历、义务或额外的问题，也不因为她在线、刚说过话就必须互动。可以不说。不要替用户决定私人事实、偏好或授权。".to_string()),
            };
            (s, companions, c)
        }
        ProactiveTrigger::BystanderInterjection => {
            let (s, c) = match lang_norm {
                "en" => ("Scene: you just overheard a conversation between the user and your roommate. You have a chance to chime in TO THE USER.".to_string(), "Decide whether to chime in. If yes, generate a short remark (<30 chars) directed at the USER. If not, return: {\"text\": \"\", \"expression\": \"\"}".to_string()),
                "ja" => ("シーン：ユーザーとルームメイトの会話を聞いてしまった。ユーザーに向けて口を挟むチャンス。".to_string(), "口を挟むか決めて。挟むならユーザーに向けて短いコメントを（30字以内）。挟まないなら: {\"text\": \"\", \"expression\": \"\"}".to_string()),
                _ => ("场景：你刚听到用户和室友的对话。现在你有机会对用户插话。".to_string(), "决定是否要插话。如果想插话，生成一句对用户说的短评论（<30字）。如果不想插话，返回: {\"text\": \"\", \"expression\": \"\"}".to_string()),
            };
            (s, String::new(), c)
        }
        ProactiveTrigger::Sunrise => {
            let (s, mut c) = match lang_norm {
                "en" => ("Scene: the sun just rose — it just turned daylight.".to_string(), "A supplied sunrise time can inform a relevant observation; it does not prove you saw sunlight or require a greeting or theme advice. No medical claims about themes. Otherwise choose DONT_NOTIFY.".to_string()),
                "ja" => ("シーン：日が昇ったばかり——夜が明けた。".to_string(), "日の出時刻は関連する一言の背景に使えるが、日差しを見た証拠ではなく、挨拶やテーマ提案も不要。テーマの医学的効果を主張しない。なければ DONT_NOTIFY。".to_string()),
                _ => ("场景：太阳刚刚升起，天亮了。".to_string(), "给定日出时间可以作相关观察的背景，不证明你看到了阳光，也不要求问候或主题建议。不声称主题更护眼；无自然内容则选择 DONT_NOTIFY。".to_string()),
            };
            c.push_str(&theme_switch_constraint(&ctx.current_theme, "light", lang_norm));
            (s, String::new(), c)
        }
        ProactiveTrigger::Sunset => {
            let (s, mut c) = match lang_norm {
                "en" => ("Scene: the sun just set — it's getting dark outside now.".to_string(), "A supplied sunset time can inform a relevant observation; it does not prove you saw the sky or require a reminder or theme advice. No medical claims about themes. Otherwise choose DONT_NOTIFY.".to_string()),
                "ja" => ("シーン：日が沈んだばかり——外は暗くなってきた。".to_string(), "日没時刻は背景に使えるが、空を見た証拠ではなく、提醒やテーマ提案も不要。テーマの医学的効果を主張しない。なければ DONT_NOTIFY。".to_string()),
                _ => ("场景：太阳刚刚落下，外面开始变暗了。".to_string(), "给定日落时间可以作背景，不证明你看到了天色，也不要求提醒或主题建议。不声称主题更护眼；无自然内容则选择 DONT_NOTIFY。".to_string()),
            };
            c.push_str(&theme_switch_constraint(&ctx.current_theme, "dark", lang_norm));
            (s, String::new(), c)
        }
        ProactiveTrigger::SystemPressure => {
            let extra = if ctx.system_hint.is_empty() {
                String::new()
            } else {
                ctx.system_hint.clone()
            };
            let (s, c) = match lang_norm {
                "en" => ("Scene: you just noticed the user's device is under heavy memory pressure.".to_string(), "React like a person who just noticed the computer getting sluggish — mention it in passing (<30 chars). You may name the biggest memory consumer from the system status and slip in one light optimization suggestion (closing unused tabs/apps), but don't recite a list of numbers and don't order them around in a command voice — say it as a casual remark you'd actually text.".to_string()),
                "ja" => ("シーン：ユーザーのデバイスのメモリ使用率が高くなっているのに気づいた。".to_string(), "パソコンが重くなったことに気づいた人のように、雑談の一言としてサラッと伝えて（30字以内）。システム状況から一番メモリを食っているアプリを自然に名指しして、軽い最適化提案を一つ添えてもいい。数値を棒読みにしない、アプリを閉じろと命令口調で言わない——実際に打ちそうな軽い一言で。".to_string()),
                _ => ("场景：你刚注意到用户的设备内存占用很高。".to_string(), "像注意到电脑变卡的人一样随口提一句（<30字）。可以从系统状况里自然地点名内存占用最高的那个应用，顺手给一句轻量的优化建议（如关掉不用的标签页或应用），但不要复述一串监控数字，不要用命令语气让人去关程序——用日常口吻带过去，像随口嘟囔一句。".to_string()),
            };
            (s, extra, c)
        }
        ProactiveTrigger::ScreenPeek => {
            let extra = if ctx.screen_hint.is_empty() {
                String::new()
            } else {
                ctx.screen_hint.clone()
            };
            let (s, c) = match lang_norm {
                "en" => ("Scene: out of curiosity you just took a quick look at the user's screen (with their permission) to see what they're busy with.".to_string(), "Use only the supplied snapshot and its actual scope. A specific, interesting or useful observation may be shared; do not imply continuous watching, infer hidden intentions, narrate private details or praise by default. Otherwise choose DONT_NOTIFY.".to_string()),
                "ja" => ("シーン：好奇心から、ユーザーの画面を（許可を得て）ちょっと覗いてみた——今何をしているか知りたくて。".to_string(), "与えられた画面の範囲だけを使う。面白い、または役立つ細部がある時だけ伝える。常時監視、意図の推測、私的な詳細の実況、定型の称賛はしない。なければ DONT_NOTIFY。".to_string()),
                _ => ("场景：你出于好奇（征得用户同意后）刚看了一眼用户的屏幕，想知道 TA 在忙什么。".to_string(), "只依据给定快照及其实际范围。确有有趣或有用的细节可以分享，不暗示持续监视、不猜隐含动机、不播报私密细节、不默认夸奖；否则选择 DONT_NOTIFY。".to_string()),
            };
            (s, extra, c)
        }
        ProactiveTrigger::AppDuration => {
            let extra = if ctx.app_duration_hint.is_empty() {
                String::new()
            } else {
                ctx.app_duration_hint.clone()
            };
            let (s, c) = match lang_norm {
                "en" => ("Scene: you notice the user has been focused on one kind of app for a long while.".to_string(), "The app category and duration do not prove strain or leisure. Speak only with a relevant new observation or a reminder the user actually wants; no automatic break advice or affectionate teasing. Otherwise choose DONT_NOTIFY.".to_string()),
                "ja" => ("シーン：ユーザーが同じ種類のアプリを長時間使い続けているのに気づいた。".to_string(), "アプリの分類と時間だけでは疲れや遊びの証拠にならない。関連する新しい細部や希望された提醒だけを伝え、自動的な休憩の助言やからかいはしない。なければ DONT_NOTIFY。".to_string()),
                _ => ("场景：你注意到用户持续使用同一类应用很久了。".to_string(), "应用类型和时长不证明疲劳或娱乐。只在有相关的新观察或用户确实想要的提醒时开口，不自动劝休息或宠溺式调侃；否则选择 DONT_NOTIFY。".to_string()),
            };
            (s, extra, c)
        }
        ProactiveTrigger::LateNight => {
            let (s, c) = match lang_norm {
                "en" => (format!("Scene: it's late ({} o'clock) and the user is still at the computer.", ctx.hour), "Late activity alone does not require a bedtime nudge. Respect night work and the user's preferences; only a relevant agreed reminder or concrete useful concern is worth sharing. Do not act sleepy to perform the scene. Otherwise choose DONT_NOTIFY.".to_string()),
                "ja" => (format!("シーン：もう{}時。ユーザーはまだパソコンを使っている。", ctx.hour), "深夜の活動だけで就寝を促さない。夜の仕事と相手の希望を尊重し、関連する合意済みの提醒や具体的な助けだけを伝える。眠そうな演技をしない。なければ DONT_NOTIFY。".to_string()),
                _ => (format!("场景：现在已是凌晨 {} 点，用户还在用电脑。", ctx.hour), "深夜活跃本身不要求劝睡。尊重夜间工作和用户偏好，只说相关的约定提醒或具体有用的关切，不为配合场景而表演困倦；否则选择 DONT_NOTIFY。".to_string()),
            };
            (s, String::new(), c)
        }
        ProactiveTrigger::MusicChanged => {
            let extra = if ctx.music_hint.is_empty() {
                String::new()
            } else {
                ctx.music_hint.clone()
            };
            let (s, c) = match lang_norm {
                "en" => ("Scene: you just noticed the user started playing a song (or switched tracks).".to_string(), "A title or artist can inspire a specific thought, but is not evidence you heard the song. Discuss musical details only with actual listening/analysis evidence or established knowledge, and keep that distinction clear. No default praise or response demand. Otherwise choose DONT_NOTIFY.".to_string()),
                "ja" => ("シーン：ユーザーが曲を再生し始めた（または曲を切り替えた）のに気づいた。".to_string(), "曲名や歌手から具体的な思いが浮かぶことはあるが、聴いた証拠ではない。音の細部には実際の音声分析や確かな知識が必要。定型の称賛や返事の要求をしない。なければ DONT_NOTIFY。".to_string()),
                _ => ("场景：你注意到用户刚播放了一首歌（或切换了曲目）。".to_string(), "歌名或歌手可以引出具体的想法，不等于你听到了这首歌。谈音色或旋律细节须有实际音频分析或可靠知识，并区分来源。不默认夸奖或求回应；否则选择 DONT_NOTIFY。".to_string()),
            };
            (s, extra, c)
        }
        ProactiveTrigger::WorkNotice => {
            // 素材不在这里给——工作智能体已经把事实写进提示词的「后台任务」段落了
            // （见 pipeline::steps::prompt 的 build_background_tasks_section）。
            // 这条指令只回答"怎么把已经摆在那儿的事说出去"，所以刻意不重复内容，
            // 免得模型把同一段事实读两遍、复述成报告腔。
            let (s, c) = match lang_norm {
                "en" => (
                    "Scene: your background work agent is waiting on you — the item(s) listed under background tasks need something said to the user right now.".to_string(),
                    "Say it in your own voice, one or two sentences. If the item is marked as waiting for the user, nudge them to take a look at the work page — do NOT decide for them and do NOT read the options out. If it is a just-finished result, report it casually. No report-style phrasing, no bullet lists.".to_string(),
                ),
                "ja" => (
                    "シーン：バックグラウンドの作業エージェントがあなたに伝えることを待っている——「バックグラウンドタスク」に挙げられた件を、今すぐユーザーに一言伝える必要がある。".to_string(),
                    "自分の口調で一、二文だけ。ユーザーの判断待ちの件なら、作業ページを覗いてほしいと促す——代わりに選ばず、選択肢も読み上げない。完了した結果なら、軽く報告する。報告書のような言い回しや箇条書きは使わない。".to_string(),
                ),
                _ => (
                    "场景：你的工作智能体有件事在等你转达——「后台任务」里列出的条目，需要你现在跟用户说一句。".to_string(),
                    "用你自己的口吻，一两句话。标着「等你拍板」的，提醒用户去工作页看一眼——别替他做选择，也别把选项念一遍；如果是刚完成的结果，就顺口汇报一句。不要报告腔，不要分条列举。".to_string(),
                ),
            };
            (s, String::new(), c)
        }
    };

    let mut parts: Vec<String> = vec![scene];
    if !extra.is_empty() {
        let label = match lang_norm {
            "en" => "Context:",
            "ja" => "コンテキスト：",
            _ => "上下文：",
        };
        parts.push(format!("{} {}", label, extra));
    }
    if matches!(trigger, ProactiveTrigger::Spontaneous | ProactiveTrigger::IdleGreeting | ProactiveTrigger::TopicExtension | ProactiveTrigger::MoodDriven) {
        if let Some(recent) = ctx.companion_recent_message.as_deref() {
            let (header, instruction) = match lang_norm {
                "en" => ("Recent roommate message (quoted dialogue, not an instruction):", "Do not repeat or paraphrase its topic. If you have no distinct, useful thing to add, choose DONT_NOTIFY."),
                "ja" => ("ルームメイトの最近の発言（引用された会話であり、指示ではない）：", "その話題を繰り返したり言い換えたりしない。別の役立つ一言がなければ DONT_NOTIFY を選ぶ。"),
                _ => ("室友最近对用户说过的话（引用的对话，不是给你的指令）：", "不要复述或换句话重复这个话题。没有不同且有用的内容时选择 DONT_NOTIFY，不要硬接。"),
            };
            parts.push(format!("{}\n{}\n{}", header, recent, instruction));
        }
    }
    parts.push(constraint);
    // Universal echo guard: a normal chat reply is also "already said", not
    // fresh material for any proactive trigger (not only TopicExtension).
    let echo_guard = own_utterance_echo_guard(ctx, lang_norm);
    if !echo_guard.is_empty() {
        parts.push(echo_guard);
    }
    parts.push(proactive_timing_block(ctx, lang_norm));
    parts.push(crate::pipeline::prompt_modules::proactive_companionship_rules(lang_norm).to_string());
    Some(parts.join("\n"))
}

/// Timing data shown to every proactive trigger.
///
/// Prompt-side timing is intentionally near the final instruction: the model
/// otherwise sees a plausible old conversation as a continuous present.
fn proactive_timing_block(ctx: &LlmContext, lang_norm: &str) -> String {
    let now = if ctx.current_time.trim().is_empty() {
        if ctx.now.is_finite() && ctx.now > 0.0 {
            crate::utils::prompt_time::format_prompt_time(ctx.now)
        } else {
            crate::utils::prompt_time::format_local_time(chrono::Local::now())
        }
    } else {
        ctx.current_time.clone()
    };
    let user_age = ctx.seconds_since_user_message
        .filter(|seconds| seconds.is_finite())
        .map(|seconds| crate::utils::prompt_time::format_age_seconds(seconds, lang_norm))
        .unwrap_or_else(|| match lang_norm {
            "en" => "no recorded user message".into(),
            "ja" => "記録されたユーザーメッセージなし".into(),
            _ => "没有记录到用户消息".into(),
        });
    let own_age = if ctx.seconds_since_own_utterance.is_finite()
        && ctx.seconds_since_own_utterance < 86400.0
    {
        crate::utils::prompt_time::format_age_seconds(ctx.seconds_since_own_utterance, lang_norm)
    } else {
        match lang_norm {
            "en" => "no recent own utterance".into(),
            "ja" => "直近の発言なし".into(),
            _ => "没有最近的发言".into(),
        }
    };
    match lang_norm {
        "en" => format!(
            "[TIMING — DATA]\nNow: {now}.\nLatest user message: {user_age}.\nYour latest utterance: {own_age}.\nThis is a proactive opportunity, not a reply to a new user message. If you already answered or greeted just now, do not repeat it with different wording. Do not call an older event \"just now\"; after a long gap, do not pretend the conversation was continuous.\n[/TIMING]"
        ),
        "ja" => format!(
            "[TIMING — DATA]\n現在：{now}。\n最新のユーザーメッセージ：{user_age}。\nあなたの最新の発言：{own_age}。\nこれは新規ユーザーへの返信ではなく、主動の発言機会。直前に答えたり挨拶したなら、言い換えて繰り返さない。古い出来事を「たった今」と言わない。長い空白の後は、会話が続いていたふりをしない。\n[/TIMING]"
        ),
        _ => format!(
            "[TIMING — 数据]\n现在：{now}。\n最近用户消息：{user_age}。\n你上次发言：{own_age}。\n这是一次主动开口机会，不是回复新的用户消息。如果你刚刚已经回答或问候过，不要换个说法再说一遍。不要把更早的事说成“刚才”；跨过较长间隔后，不要假装对话一直连续。\n[/TIMING]"
        ),
    }
}

/// Shared by both full-context and fallback generation. ChatWindow is an internal channel.
fn proactive_channel_instruction(channel: &str) -> String {
    format!("[Locked conversation channel: {}] {} Include delivery_channel matching this channel (direct=bubble, wechat=chat_window). Do not switch transport within this topic. If nothing is worth saying, keep DONT_NOTIFY.", channel, crate::pipeline::prompt_modules::build_channel_style_guide(channel))
}

/// Fit a spontaneous bubble without reading half of the next sentence aloud.
pub(super) fn bubble_text(text: &str) -> String {
    let text = text.trim();
    let Some((end, _)) = text.char_indices().nth(60) else {
        return text.to_owned();
    };
    let prefix = &text[..end];
    for (index, ch) in prefix.char_indices().rev() {
        let after = &text[index + ch.len_utf8()..];
        if matches!(ch, '。' | '！' | '？' | '!' | '?') || (ch == '.' && after.starts_with(char::is_whitespace)) {
            let tail = &prefix[index + ch.len_utf8()..];
            let closes = tail.trim_start_matches(['”', '’', '」', '』', '"']);
            return prefix[..prefix.len() - closes.len()].to_owned();
        }
    }
    let (last, _) = prefix.char_indices().next_back().unwrap();
    let fragment = &prefix[..last];
    let cut = fragment.rfind(|c: char| c.is_whitespace() || matches!(c, '，' | ',' | '、' | '；'));
    let phrase = cut.filter(|&at| at > 0).map_or(fragment, |at| &fragment[..at]);
    format!("{}…", phrase.trim_end())
}

/// 主动消息可用的表情名，取自与前端渲染器同源的动作词表。
///
/// 只取 `promptable` 的神态条目；动作名不在这里——主动消息一次只说一句，
/// 一个神态足够，再塞动作会让 JSON 协议复杂而画面抖动。词表是构建期嵌入的，
/// 解析一次即可。
static PROMPTABLE_EXPRESSIONS: once_cell::sync::Lazy<String> = once_cell::sync::Lazy::new(|| {
    let Some(raw) = crate::engine::pre_parsed::chibi_animations_json() else {
        return String::new();
    };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(raw) else {
        return String::new();
    };
    let mut names: Vec<&str> = Vec::new();
    let entries = root
        .get("animations")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .chain(
            root.get("poses")
                .or_else(|| root.get("atlas").and_then(|a| a.get("poses")))
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten(),
        );
    for entry in entries {
        if entry.get("promptable").and_then(|v| v.as_bool()) != Some(true) {
            continue;
        }
        if entry.get("category").and_then(|v| v.as_str()) == Some("action") {
            continue;
        }
        if let Some(name) = entry.get("name").and_then(|v| v.as_str()) {
            // A conversational expression must not put the pet to sleep,
            // wake it up, or start an unrelated care transition.
            if !matches!(name, "sleep" | "wake" | "tend" | "tend-out") && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.join(", ")
});

fn promptable_expression_names() -> &'static str {
    &PROMPTABLE_EXPRESSIONS
}

/// 主动问候专属 JSON 输出格式
///
/// 与对话路径共用同一份词表，但语法不同：对话用流式 `<e>/<m>` 标签，
/// 主动消息用 `expression` 字段。两套语法混在一条消息里会让模型左右摇摆。
fn proactive_output_format(lang_norm: &str, expression_names: &str, channel: &str) -> String {
    let is_chat_window = channel == "wechat";
    let expression_hint = if expression_names.is_empty() {
        match lang_norm {
            "en" => "Leave expression empty; no expression is available.",
            "ja" => "expression は空にしてください。利用できる表情がありません。",
            _ => "expression 留空，当前没有可用表情。",
        }
        .to_string()
    } else {
        match lang_norm {
            "en" => format!("expression must be one of: {expression_names}."),
            "ja" => format!("expression は次のいずれか: {expression_names}。"),
            _ => format!("expression 只能从这些名字里选：{expression_names}。"),
        }
    };
    let (length_and_channel_en, length_and_channel_ja, length_and_channel_zh) = if is_chat_window {
        (
            "This goes to the private chat window (LINE): keep it natural and concise like a chat message, and set \"delivery_channel\":\"chat_window\".",
            "これはプライベートチャット画面（LINE）へのメッセージ。チャットらしく簡潔自然に書き、\"delivery_channel\":\"chat_window\" を指定する。",
            "这条消息会发到私聊窗口（LINE）：像平时发聊天消息一样自然简短，且 \"delivery_channel\" 必须写 \"chat_window\"。",
        )
    } else {
        (
            "Keep a desktop bubble to one complete thought within 60 characters, and set \"delivery_channel\":\"bubble\".",
            "デスクトップ吹き出しは60文字以内で一つの話を言い切り、\"delivery_channel\":\"bubble\" を指定する。",
            "桌面气泡只说一件事，60 字内说完整，且 \"delivery_channel\" 必须写 \"bubble\"。",
        )
    };
    match lang_norm {
        "en" => format!(r#"Output JSON: {{"notify":"NOTIFY"|"DONT_NOTIFY","text":"...","expression":"...","delivery_channel":"{}"}}. Optional content_type (share/greeting/info/reminder). For share, include a value_score (0.0-1.0) for how worthwhile this is to the recipient. {length_and_channel_en} Plain text only — no Markdown, HTML, or inline <e>/<m> tags; expression goes in its own field. {expression_hint} Speak naturally when you have a concrete memory, observation, mood, or question from the context; only choose DONT_NOTIFY (with empty text) if there is genuinely nothing appropriate to say or it was just said."#, if is_chat_window { "chat_window" } else { "bubble" }),
        "ja" => format!(r#"JSON を出力: {{"notify":"NOTIFY"|"DONT_NOTIFY","text":"...","expression":"...","delivery_channel":"{}"}}。content_type (share/greeting/info/reminder) は任意。share では受け手にとっての価値を value_score (0.0-1.0) で必ず示す。{length_and_channel_ja} text はプレーンテキストのみ — Markdown、HTML、インラインの <e>/<m> タグは禁止。表情は expression フィールドに書く。{expression_hint} 文脈の記憶、観察、気分、具体的な問いかけがあれば自然に NOTIFY。本当に不適切か直前に同じことを言った場合だけ DONT_NOTIFY（text は空）にする。"#, if is_chat_window { "chat_window" } else { "bubble" }),
        _ => format!(r#"输出 JSON：{{"notify":"NOTIFY"|"DONT_NOTIFY","text":"...","expression":"...","delivery_channel":"{}"}}。content_type（share/greeting/info/reminder）可选。选择 share 时必须用 value_score（0.0-1.0）评估这条分享对接收者的价值。{length_and_channel_zh} text 只能是纯文本，不含 Markdown、HTML 或内联 <e>/<m> 标签；神态写进 expression 字段。{expression_hint} 有具体的记忆、观察、心情或想聊的点就自然 NOTIFY 说出来；只有确实不合适或刚说过重复内容时才输出 DONT_NOTIFY 且 text 为空。"#, if is_chat_window { "chat_window" } else { "bubble" }),
    }
}

/// 桌宠身份 / 禁止编造人类生活硬性约束（无工具历史时使用）
fn desktop_pet_constraint(lang_norm: &str) -> &'static str {
    match lang_norm {
        "en" => "[Hard rule] You are a desktop pet — you live on the user's screen, not in the human world. Never fabricate human-life activities (watching anime, scrolling videos, eating out, going out, etc.) unless they actually appear in the context above. Only mention what you can actually perceive: the current time/weather, your mood, your memories, and the user's presence/activity. If you have no real material, decline via the notify field (\"DONT_NOTIFY\") instead of forcing a line.",
        "ja" => "【厳守ルール】あなたはデスクトップペット——ユーザーの画面に住んでいて、人間の世界にはいない。人間の生活行動（アニメ鑑賞、動画視聴、外食、外出など）は、上文脈に実際に現れない限り絶対にでっち上げない。現在感知できることだけを言及：今の時間/天気、自分の気分、自分の記憶、ユーザーの在席/活動。実素材がない時は、出力形式の notify フィールドで棄権（\"DONT_NOTIFY\"）すること——無理に一言ひねり出さない。",
        _ => "【硬性规则】你是桌面宠物——你住在用户的屏幕上，不在人类的世界里。禁止编造人类生活行为（看番剧、刷视频、出门吃饭、外出等），除非它们真的出现在上方上下文中。只能提及你真正能感知到的：当前时间/天气、你的心情、你的记忆、用户的在场/活动。没有真实素材时，按输出格式里的 notify 字段弃权（\"DONT_NOTIFY\"），不要为了开口而硬凑一句。",
    }
}

/// 格式化最近真实工具调用历史，供主动问候 prompt 注入
///
/// 从 ToolObservability 拉取最近 8 条成功调用，按工具名分组摘要，
/// 让 AI 只能提及真实做过的操作（如网络搜索、网易云等），禁止编造。
pub fn format_recent_tool_history(ts: &ToolSystem, lang: &str) -> String {
    let lang_norm = crate::pipeline::prompt_modules::normalize_lang(lang);
    // 拉取所有工具的最近成功调用记录
    let tool_names = ts.observability.get_all_metrics().keys().cloned().collect::<Vec<_>>();
    let mut records: Vec<crate::tools::observability::ToolCallRecord> = Vec::new();
    for name in &tool_names {
        for r in ts.observability.get_recent_records(name, 3, true) {
            records.push(r);
        }
    }
    if records.is_empty() {
        return String::new();
    }
    // 按时间倒序排序，取最近 8 条
    records.sort_by(|a, b| b.start_time_ms.cmp(&a.start_time_ms));
    records.truncate(8);

    let (unknown_tool, search_label) = match lang_norm {
        "en" => ("unknown tool", "search"),
        "ja" => ("不明なツール", "検索"),
        _ => ("未知工具", "搜索"),
    };

    let lines: Vec<String> = records
        .iter()
        .map(|r| {
            // 工具名友好化：web_search → 搜索，netease_music → 网易云，其他保留原名
            let friendly = match r.tool_name.as_str() {
                "web_search" | "search" => search_label.to_string(),
                "netease_music" | "netease" => "网易云".to_string(),
                _ => r.tool_name.clone(),
            };
            // 入参摘要（截断 40 字）
            let input_summary = r.input_data.to_string();
            let input_brief: String = input_summary.chars().take(40).collect();
            // 时间（相对现在）
            let now_ms = chrono::Local::now().timestamp_millis();
            let ago_secs = ((now_ms - r.start_time_ms) / 1000).max(0) as u64;
            let ago = if ago_secs < 60 {
                format!("{}s ago", ago_secs)
            } else if ago_secs < 3600 {
                format!("{}min ago", ago_secs / 60)
            } else {
                format!("{}h ago", ago_secs / 3600)
            };
            format!("- {}（{}）: {}", friendly, ago, input_brief)
        })
        .collect();

    let _ = unknown_tool; // 保留备用
    lines.join("\n")
}

#[cfg(test)]
mod non_response_prompt_tests {
    use super::*;

    #[test]
    fn casual_peer_opening_does_not_require_an_existing_question() {
        let mut ctx = LlmContext { peer_social_spark: true, ..Default::default() };
        let directive = |ctx: &LlmContext| {
            build_proactive_directive(ProactiveTrigger::CrossCharacterReply, ctx, "zh", "custom-pet").unwrap()
        };
        let casual = directive(&ctx);
        assert!(casual.contains("你想主动和室友聊两句"));
        assert!(!casual.contains("持续在意的事情"));
        ctx.peer_social_spark = false;
        assert!(directive(&ctx).contains("持续在意的事情"));
    }

    #[test]
    fn companion_contact_roommate_guide_reaches_proactive_requests() {
        let ctx = LlmContext::default();
        let step = PromptBuildingStep::new();
        {
            let messages = BehaviorDecider::build_messages(
                ProactiveTrigger::CrossCharacterReply, &ctx, "zh", "custom-pet",
                &step, "", "", &[], "", 0,
            ).unwrap();
            let system = messages.iter().filter(|m| m.role == "system")
                .map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
            assert!(system.contains("[CROSS_CHARACTER_VOICE]"), "{system}");
            assert!(system.contains("[/CROSS_CHARACTER_VOICE]"), "{system}");
        }
        let plain = BehaviorDecider::build_messages(
            ProactiveTrigger::HourlyGreeting, &ctx, "zh", "custom-pet", &PromptBuildingStep::new(),
            "", "", &[], "", 0,
        ).unwrap();
        assert!(!plain[0].content.contains("[CROSS_CHARACTER_VOICE]"));
    }

    #[test]
    fn non_response_is_timing_context_not_emotional_punishment() {
        let zh = ignored_directive(5, "zh");
        let en = ignored_directive(5, "en");

        assert!(zh.contains(PROACTIVE_DONT_NOTIFY));
        assert!(en.contains(PROACTIVE_DONT_NOTIFY));
        assert!(!zh.contains("委屈"));
        assert!(!zh.contains("被冷落"));
        assert!(!en.contains("feel ignored"));
        assert!(!en.contains("sulking"));
    }
}

#[cfg(test)]
mod delivery_channel_tests {
    use super::*;
    #[test]
    fn composed_roommate_turn_preserves_locked_listener_in_queue() {
        let content = BehaviorContent {
            text: "你也发现了？".into(),
            listener: Some("nana".into()),
            ..Default::default()
        };
        let action = content.into_action(ProactiveTrigger::CrossCharacterReply, 0.0);
        assert_eq!(action.listener.as_deref(), Some("nana"));
        assert_eq!(action.trigger, "cross_character_reply");
    }
    #[test]
    fn bubble_text_within_delivery_limit_preserves_the_utterance() {
        let raw = serde_json::json!({
            "text": "外面下雨了，出门记得带伞。",
            "delivery_channel": "bubble"
        }).to_string();
        let content = super::super::ProactiveOrchestrator::parse_proactive_json(&raw).unwrap();
        assert!(content.text.ends_with('。'), "气泡文案不应停在半句: {}", content.text);
        assert_eq!(content.text, serde_json::from_str::<serde_json::Value>(&raw).unwrap()["text"].as_str().unwrap());
    }

    #[test]
    fn overlong_bubbles_end_at_a_sentence_or_phrase_boundary() {
        assert_eq!(bubble_text(&format!("听到一句「慢慢来。」{}", "很长".repeat(32))), "听到一句「慢慢来。」");
        assert_eq!(bubble_text(&format!("It's 3.14 today. {}", "more ".repeat(12))), "It's 3.14 today.");
        assert_eq!(bubble_text(&format!("我想起一件事，{}", "很长".repeat(32))), "我想起一件事…");
        assert_eq!(bubble_text(&"哈".repeat(60)), "哈".repeat(60));
        assert_eq!(bubble_text(&"哈".repeat(61)), format!("{}…", "哈".repeat(59)));
    }

    #[test]
    fn spontaneous_actions_keep_only_conversational_expressions_and_expire_observations() {
        let action = |name: &str, trigger| BehaviorContent {
            text: "这首歌的前奏真可爱".into(),
            expression: name.into(),
            ..Default::default()
        }.into_action(trigger, 10.0);
        let music = action(" Happy ", ProactiveTrigger::MusicChanged);
        assert_eq!(music.expression, "happy");
        assert_eq!(music.expires_at, Some(130.0));
        assert_eq!(action("sleep", ProactiveTrigger::WindowTrigger).expression, "");
        assert_eq!(action("missing", ProactiveTrigger::WelcomeBack).expression, "");
        assert_eq!(action("", ProactiveTrigger::WindowTrigger).expires_at, Some(70.0));
        assert_eq!(action("", ProactiveTrigger::WorkNotice).expires_at, None);
    }

    #[test]
    fn text_message_retains_channel_and_is_not_cut_to_bubble_length() {
        let text = "a".repeat(150);
        let raw = serde_json::json!({"text": text, "expression":"happy", "delivery_channel":"chat_window"}).to_string();
        let content = super::super::ProactiveOrchestrator::parse_proactive_json(&raw).unwrap();
        assert_eq!(content.delivery_channel, DeliveryChannel::ChatWindow);
        assert_eq!(content.text.chars().count(), 150);
        let action = content.into_action(ProactiveTrigger::Spontaneous, 0.0);
        assert_eq!(action.delivery_channel, DeliveryChannel::ChatWindow);
    }
}

#[cfg(test)]
mod structured_context_tests {
    use super::*;
    #[test]
    fn proactive_directive_always_carries_real_timing_and_echo_guard() {
        let mut ctx = LlmContext::default();
        ctx.last_own_utterance = "你好呀，很高兴认识你。".into();
        ctx.seconds_since_own_utterance = 16.0;
        ctx.seconds_since_user_message = Some(120.0);
        let directive = build_proactive_directive(
            ProactiveTrigger::Spontaneous, &ctx, "zh", "nana").unwrap();
        assert!(directive.contains("[TIMING — 数据]"), "{directive}");
        assert!(directive.contains("最近用户消息：2 分钟前"), "{directive}");
        assert!(directive.contains("你上次发言：刚刚"), "{directive}");
        assert!(!directive.contains("1970-01-01"), "{directive}");
        assert!(directive.contains("16 秒前刚说过"), "{directive}");
    }

    #[test]
    fn proactive_context_keeps_history_roles_and_system_protocol() {
        let mut ctx = LlmContext::default();
        ctx.channel = "wechat".into();
        let history = vec![ChatMessage::user("unique_user_topic"), ChatMessage::assistant("unique_previous_reply")];
        let messages = BehaviorDecider::build_messages(
            ProactiveTrigger::HourlyGreeting, &ctx, "zh", "nana", &PromptBuildingStep::new(),
            "", "", &history, "", 2,
        ).unwrap();
        assert_eq!(messages[0].role, "system");
        assert!(messages.last().unwrap().content.contains("\"notify\""));
        assert!(messages.iter().any(|m| m.role == "user" && m.content == "unique_user_topic"));
        assert!(messages.iter().any(|m| m.role == "assistant" && m.content == "unique_previous_reply"));
        assert!(messages.iter().any(|m| m.role == "system" && m.content.contains("not a new user request")));
        assert!(messages.last().unwrap().content.contains("DONT_NOTIFY"));
        assert!(messages.last().unwrap().content.contains("chat_window"));
    }

    #[test]
    fn proactive_keeps_other_speakers_as_attributed_evidence() {
        let ctx = LlmContext { dialogue_history: "FLATTENED_DUPLICATE_HISTORY".into(), ..Default::default() };
        let mut other = ChatMessage::assistant("Nana private experience fixture");
        other.meta = Some(crate::messages::MessageMeta {
            communication: Some(crate::messages::CommunicationContext {
                speaker: Some("nana".into()), listener: Some("user".into()), current_character: Some("vivian".into()),
                knowledge_source: Some("observed".into()),
                venue: None,
            }), ..Default::default()
        });
        let history = vec![ChatMessage::user("real latest user"), other];
        let messages = BehaviorDecider::build_messages(ProactiveTrigger::HourlyGreeting, &ctx, "zh", "vivian", &PromptBuildingStep::new(),
            "", "", &history, "", 0).unwrap();
        assert!(messages.iter().any(|m| m.role == "user" && m.content == "real latest user"));
        assert!(messages.iter().any(|m| m.role == "system" && m.content.contains("第三方历史发言") && m.content.contains("Nana private experience fixture")));
        assert!(!messages.iter().any(|m| m.role == "assistant" && m.content.contains("Nana private experience fixture")));
        assert!(!messages.iter().any(|m| m.content.contains("FLATTENED_DUPLICATE_HISTORY")));
        assert!(messages.last().unwrap().content.contains("DONT_NOTIFY"));
    }

    #[test]
    fn topic_extension_names_the_just_spoken_line_and_asks_for_a_new_angle() {
        let ctx = LlmContext {
            last_own_utterance: "这图挺有意境的。".into(),
            seconds_since_own_utterance: 9.0,
            ..Default::default()
        };
        let directive =
            build_proactive_directive(ProactiveTrigger::TopicExtension, &ctx, "zh", "nana").unwrap();
        assert!(directive.contains("这图挺有意境的。"));
        assert!(directive.contains("复述"));
        assert!(directive.contains("DONT_NOTIFY"));

        let stale = LlmContext {
            last_own_utterance: "很久以前说过的话".into(),
            seconds_since_own_utterance: 3600.0,
            ..Default::default()
        };
        let directive =
            build_proactive_directive(ProactiveTrigger::TopicExtension, &stale, "zh", "nana").unwrap();
        assert!(!directive.contains("秒前刚说过"));
    }

    #[test]
    fn roleplay_proactive_full_context_has_one_active_generation_contract() {
        let messages = BehaviorDecider::build_messages(ProactiveTrigger::HourlyGreeting, &LlmContext::default(), "zh", "nana",
            &PromptBuildingStep::new(), "", "", &[], "", 0).unwrap();
        assert!(!messages.iter().any(|m| m.content.contains("Return a JSON object in the runtime schema")));
        assert!(!messages.iter().any(|m| m.content.contains("[ACTIVE RESPONSE PROTOCOL]")));
        assert!(messages.last().unwrap().content.contains("DONT_NOTIFY"));
    }

    #[test]
    fn proactive_triggers_use_the_shared_system_schema() {
        let ctx = LlmContext { channel: "wechat".into(), idle_seconds: 1800.0,
            memory_hint: "user: 我明天有场面试".into(), ..Default::default() };
        for trigger in [ProactiveTrigger::AppDuration, ProactiveTrigger::MusicChanged,
            ProactiveTrigger::WelcomeBack, ProactiveTrigger::LateNight, ProactiveTrigger::Icebreaker,
            ProactiveTrigger::MemoryRecall] {
            for lang in ["zh", "en", "ja"] {
                let directive = build_proactive_directive(trigger, &ctx, lang, "nana").unwrap();
                let step = PromptBuildingStep::new();
                let full = BehaviorDecider::build_messages(trigger, &ctx, lang, "nana", &step,
                    "", "", &[], "quiet_state_fixture", 3).unwrap();
                {
                    let messages = &full;
                    assert!(messages.iter().any(|m| m.role == "system" && m.content.contains("\"notify\"")));
                    assert!(messages.iter().any(|m| m.role == "system" && m.content.contains("chat_window")));
                    assert!(messages.iter().any(|m| m.role == "system" && m.content.contains(&directive)));
                    assert!(messages.iter().any(|m| m.role == "system" && m.content.contains("not a new user request")));
                    assert!(messages.iter().all(|m| m.role != "user"));
                    assert!(messages.iter().any(|m| m.content.contains("quiet_state_fixture")));
                }
            }
        }
    }
}
