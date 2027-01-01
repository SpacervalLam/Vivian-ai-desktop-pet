//! 记忆流水线步骤：检索、用户消息保存、AI 回复+长期记忆保存。
//!
//! - [`MemoryRetrievalStep`]：检索步骤（带 MemoryFilter 跨会话过滤）
//! - [`UserMemorySavingRunnable`]：用户消息早期保存
//! - [`MemorySavingRunnable`]：AI 回复 + 长期记忆保存

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Local};
use parking_lot::RwLock;
use serde_json::{json, Value};

use crate::cross_character::{build_speaker_prefix, parse_any_speaker_prefix};
use crate::error::VivianResult;
use crate::memory::filter::MemoryFilter;
use crate::memory::retention::recall_confidence;
use crate::memory::user_model::UserModelManager;
use crate::memory::types::current_timestamp;
use crate::memory::{estimate_tokens, MemoryManager, MemoryType, RetrievalStrategy};
use crate::pipeline::base::{Runnable, RunnableConfig};
use crate::pipeline::prompt_modules::MEMORY_CONTEXT_MAX_TOKENS;
use crate::pipeline::state::PipelineState;

/// 记忆重要度引导阈值：importance 不低于该值的关键记忆在注入时打上 [重点] 标记。
const IMPORTANCE_EMPHASIS_THRESHOLD: f64 = 0.7;
const VAGUE_RECALL_THRESHOLD: f64 = 0.55;
const SPONTANEOUS_RECALL_PROBABILITY: f64 = 0.01;

fn is_authored_context(memory: &crate::memory::MemoryItem) -> bool {
    crate::memory::provenance::authored_context(&memory.id, &memory.metadata)
}

/// 本轮召回的"深度档位"。
///
/// 固定 6 条在两种场景里都不最优：闲聊时 6 条事实会把"此刻"挤成资料库，
/// 倾诉/回忆时 6 条又撑不起一段共同经历。按用户这句话的语义分两档即可，
/// 不必引入新的分类器。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecallDepth {
    Chat,
    Deep,
}

impl RecallDepth {
    fn top_k(self) -> usize {
        match self {
            Self::Chat => 4,
            Self::Deep => 9,
        }
    }
}

/// 回忆 / 倾诉类线索：命中即进入深度档（更多条数、允许前史上浮、允许"忽然想起"）。
pub(crate) fn needs_deep_context(input: &str) -> bool {
    recall_depth(input) == RecallDepth::Deep || asks_for_recall_details(input)
}

fn recall_depth(user_input: &str) -> RecallDepth {
    const DEEP_CUES: &[&str] = &[
        // 回忆与共同经历
        "记得", "记不记得", "以前", "那次", "那时", "当时", "之前", "上次", "小时候", "回忆",
        "曾经", "第一次", "去年", "前年", "答应过", "说过",
        // 情绪倾诉
        "难过", "难受", "烦", "累", "疲惫", "委屈", "想哭", "崩溃", "压力", "低落", "睡不着", "焦虑", "撑不住",
        "remember", "last time", "back then", "used to", "that time", "when we", "promised",
        "sad", "upset", "overwhelmed", "stressed", "anxious", "can't sleep", "exhausted",
        "覚えて", "前回", "あの時", "以前", "昔", "つらい", "疲れ", "不安", "眠れない",
    ];
    let lower = user_input.to_lowercase();
    if DEEP_CUES.iter().any(|cue| lower.contains(cue)) {
        RecallDepth::Deep
    } else {
        RecallDepth::Chat
    }
}

/// 闲聊轮判定：非执行类请求 + 快速语义标签属于 chat/sharing/complaint。
fn is_casual_dialogue(state: &PipelineState) -> bool {
    !super::generation::AIResponseGenerationRunnable::requests_execution(state)
        && state.fast_perception.as_ref().is_some_and(|fp| {
            matches!(fp.intent.label.as_str(), "chat" | "sharing" | "complaint")
        })
}

/// 「再讲讲上一轮提过的事」这类整句追问：命中后沿用上一轮的召回预览，不重新召回。
const GENERIC_RECALL_FOLLOWUPS: &[&str] = &[
    "展开讲讲", "详细说说", "多说一点", "具体说说", "再说点", "说说看", "然后呢",
    "tell me more", "can you tell me more", "could you tell me more", "go on", "more details",
    "詳しく聞かせて", "もっと聞かせて", "続けて",
];

/// 追问具体细节：可以命中整句任意位置，用于要求更精确的召回。
const RECALL_DETAIL_CUES: &[&str] = &[
    "当时具体", "那次具体", "原话是什么", "还记得哪些细节", "具体发生了什么",
    "what exactly happened", "what did i say", "what were the exact words",
    "あの時のことを詳しく", "当時のことを詳しく",
];

fn is_generic_recall_followup(input: &str) -> bool {
    let text = crate::pipeline::message_context::normalized_utterance(input);
    GENERIC_RECALL_FOLLOWUPS.contains(&text.as_str())
}

fn asks_for_recall_details(input: &str) -> bool {
    let lower = input.to_lowercase();
    is_generic_recall_followup(input) || RECALL_DETAIL_CUES.iter().any(|cue| lower.contains(cue))
}

fn previous_recall_preview(state: &PipelineState) -> &[String] {
    if state.conversation_id.is_empty() || !is_generic_recall_followup(&state.user_input) {
        return &[];
    }
    state.messages.iter().rev().find(|message| {
        matches!(message.role.as_str(), "user" | "assistant")
            && message.meta.as_ref().is_none_or(|meta| meta.source.is_memory_eligible())
    }).filter(|message| message.role == "assistant")
        .and_then(|message| message.meta.as_ref())
        .filter(|meta| meta.channel.as_deref() == Some(state.current_channel.as_str()))
        .and_then(|meta| meta.recall_preview.as_ref())
        .filter(|preview| preview.conversation_id == state.conversation_id)
        .map_or(&[], |preview| preview.memory_ids.as_slice())
}

fn extract_negation_phrase(text: &str) -> Option<String> {
    // 中文/日文否定与忌口词直接在原串查找（保证 UTF-8 字节边界安全）
    for cue in [
        "不能吃", "不喜欢", "不吃", "不喝", "讨厌", "过敏", "忌口", "不爱", "不想", "不要", "害怕",
        "嫌い", "苦手", "アレルギー",
    ] {
        if let Some(pos) = text.find(cue) {
            let phrase: String = text[pos..]
                .chars()
                .take_while(|c| !matches!(c, '，' | '。' | '！' | '？' | ',' | '.' | '!' | '?' | ';' | '；' | '\n'))
                .take(12)
                .collect();
            let trimmed = phrase.trim();
            if !trimmed.is_empty() && !trimmed.chars().any(char::is_numeric) {
                return Some(trimmed.to_string());
            }
        }
    }
    let lower = text.to_lowercase();
    for cue in ["don't like", "doesn't like", "allergic", "dislike", "never", "hate"] {
        if let Some(pos) = lower.find(cue) {
            let phrase: String = lower[pos..]
                .chars()
                .take_while(|c| !matches!(c, ',' | '.' | '!' | '?' | ';' | '\n'))
                .take(24)
                .collect();
            let trimmed = phrase.trim();
            if !trimmed.is_empty() && !trimmed.chars().any(char::is_numeric) {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn recall_hint(memory: &crate::memory::MemoryItem, plain: &str) -> String {
    let topics = memory.description.as_deref().filter(|description| !description.trim().is_empty()).unwrap_or(plain);
    let mut words = crate::memory::recall_policy::query_terms(topics).into_iter()
        .filter(|word| word.chars().count() <= 24 && !word.chars().any(char::is_numeric))
        .take(4).collect::<Vec<_>>();
    // 保留否定/忌口/过敏极性短语，避免闲聊线索把“不吃香菜”退化成“香菜”
    if let Some(neg) = extract_negation_phrase(topics).or_else(|| extract_negation_phrase(plain)) {
        if !words.iter().any(|w| w.contains(&neg)) {
            words.retain(|w| !neg.contains(w.as_str()));
            words.insert(0, neg);
            words.truncate(4);
        }
    }
    words.join(" / ")
}

/// 心境一致召回（Mood-Congruent Recall）微调制系数：
/// 仅在当前情绪效价明显偏离中性（|valence| >= 0.25）且记忆携带情感极性标注时，
/// 对同极性记忆施加温和加权（1.00 ~ 1.08），让相关性始终主导、情绪只作自然底色偏移。
fn mood_congruence_factor(memory: &crate::memory::MemoryItem, current_valence: f64) -> f64 {
    if !current_valence.is_finite() || current_valence.abs() < 0.25 {
        return 1.0;
    }
    let mem_valence = memory
        .metadata
        .get("emotion_valence")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .or_else(|| {
            let tag = memory
                .metadata
                .get("mood_tag")
                .or_else(|| memory.metadata.get("user_emotion"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_lowercase());
            match tag.as_deref() {
                Some("happy" | "good" | "joy" | "excited" | "warm") => Some(0.7),
                Some("sad" | "angry" | "anxious" | "tired" | "frustrated" | "lonely") => Some(-0.7),
                _ => None,
            }
        })
        .or_else(|| {
            if memory.tags.iter().any(|t| matches!(t.to_lowercase().as_str(), "happy" | "good" | "joy")) {
                Some(0.6)
            } else if memory.tags.iter().any(|t| matches!(t.to_lowercase().as_str(), "sad" | "angry" | "anxious" | "tired")) {
                Some(-0.6)
            } else {
                None
            }
        });
    match mem_valence {
        Some(mv) if mv * current_valence > 0.0 => {
            1.0 + 0.08 * (mv * current_valence).clamp(0.0, 1.0)
        }
        _ => 1.0,
    }
}

fn permits_spontaneous_recall(state: &PipelineState) -> bool {
    crate::types::channel::is_pair_vocabulary(&state.current_channel)
        && !state.is_command
        && !state.is_system_directive()
        && !state.is_proactive_greeting()
        && !state.skips_memory_save()
        && is_casual_dialogue(state)
}

/// 召回条目的时间标签。
///
/// 唯一实现：和对话历史、RECAP、存档共用 `format_timestamp_age`，因此日界统一按
/// **本地**自然日判断，措辞随界面语言切换。预置背景与运行期事件不是同一类时间，
/// 它们只标来源，不给相对年龄——把初始化时间说成"3 天前发生过"会让模型误判。
#[cfg(test)]
fn memory_time_label(
    memory: &crate::memory::MemoryItem,
    now: DateTime<Local>,
    lang: &str,
) -> String {
    memory_time_label_for_turn(memory, now, lang, false)
}

fn memory_time_label_for_turn(
    memory: &crate::memory::MemoryItem,
    now: DateTime<Local>,
    lang: &str,
    soften_old: bool,
) -> String {
    if memory.metadata["source"] == "system_seed" && memory.metadata["fictional_backstory"] == true {
        format!("前史设定时间：{}", crate::utils::prompt_time::format_timestamp_age(memory.timestamp, now, lang))
    } else if is_authored_context(memory) {
        "预置背景".into()
    } else if memory.metadata["source"] == "dialogue_extraction" {
        crate::utils::prompt_time::format_prompt_time(
            memory.metadata["source_timestamp"].as_f64().unwrap_or(memory.timestamp))
    } else if soften_old {
        crate::utils::prompt_time::format_fuzzy_memory_age(memory.timestamp, now, lang)
    } else {
        crate::utils::prompt_time::format_timestamp_age(memory.timestamp, now, lang)
    }
}

/// 当跨日旧记忆的正文里含有「明天 / 今天 / 下周 / 昨晚」等相对时间词时，
/// 附加一个简短的记录日期锚点，避免模型把五天前说的「明天」误当成现在的明天。
fn relative_time_anchor_hint(
    memory: &crate::memory::MemoryItem,
    now: DateTime<Local>,
    lang: &str,
) -> String {
    if crate::memory::fact_time::overdue(&memory.metadata, now.date_naive()) {
        return match crate::pipeline::prompt_modules::normalize_lang(lang) {
            "en" => " (past plan, outcome unknown)".into(),
            "ja" => "（過去の予定、結果は未確認）".into(),
            _ => "（原计划日期已过，结果未确认）".into(),
        };
    }
    if is_authored_context(memory) || !memory.timestamp.is_finite() || memory.timestamp <= 0.0 {
        return String::new();
    }
    let Some(dt) = chrono::DateTime::from_timestamp(memory.timestamp as i64, 0) else {
        return String::new();
    };
    let days = (now.date_naive() - dt.with_timezone(&Local).date_naive()).num_days();
    if days < 1 || !crate::utils::prompt_time::has_relative_time_deixis(&memory.content) {
        return String::new();
    }
    let Some(short_date) = crate::utils::prompt_time::format_short_date(memory.timestamp, lang) else {
        return String::new();
    };
    match crate::pipeline::prompt_modules::normalize_lang(lang) {
        "en" => format!(" (as of {short_date})"),
        "ja" => format!("（{short_date}時点の表現）"),
        _ => format!("（以{short_date}为准）"),
    }
}

// ============================================================================
// MemoryRetrievalStep：原有检索步骤（保留，扩展 MemoryFilter 接入点）
// ============================================================================

/// 记忆检索步骤 —— 从记忆系统检索与用户输入相关的记忆。
///
/// 当注入 `memory_filter` 时，会进行跨会话过滤：
/// - 新会话（问候语或 >1 小时间隔）只保留长期偏好记忆
/// - 老会话保留临时话题 + 长期偏好（按时间衰减权重排序）
pub struct MemoryRetrievalStep {
    pub memory: Arc<MemoryManager>,
    dialogue: Option<Arc<crate::dialogue::DialogueManager>>,
    /// 可选的记忆过滤器：跨会话过滤临时话题、保留长期偏好
    pub memory_filter: Option<Arc<RwLock<MemoryFilter>>>,
    /// 检索策略（由配置注入；None 时回退到 Auto）
    pub strategy: Option<RetrievalStrategy>,
    /// Mind 句柄（用于 Attention-weighted 重排序）
    ///
    /// 注入后，检索结果会按 `Score = base × Attention(entity) × Recency × Importance`
    /// 重排序，让当前注意力聚焦的实体相关记忆优先保留。
    /// None 时退回原行为（MemoryFilter 排序）。
    pub mind: Option<Arc<crate::mind::Mind>>,
    /// 可选的 LLM 路由器：注入后启用检索后验证（verifier），
    /// 用小模型过滤掉与问题无关的检索结果，减少幻觉噪声。
    pub router: Option<Arc<crate::providers::ModelRouter>>,
    /// 用户认知模型：注入后启用多跳关联检索。
    ///
    /// 基础向量检索命中表面相似的记忆后，通过 UserModel 的特征/项目展开关联话题，
    /// 再召回"概念相关但字面不相似"的旧记忆并合并，模拟"想起很久以前说过但能联系起来的内容"。
    pub user_model: Option<Arc<UserModelManager>>,
}

impl MemoryRetrievalStep {
    pub fn new(memory: Arc<MemoryManager>) -> Self {
        Self {
            memory,
            dialogue: None,
            memory_filter: None,
            strategy: None,
            mind: None,
            router: None,
            user_model: None,
        }
    }


    /// 构造带检索策略和 MemoryFilter 的检索步骤。
    pub fn with_filter_and_strategy(
        memory: Arc<MemoryManager>,
        memory_filter: Arc<RwLock<MemoryFilter>>,
        strategy: RetrievalStrategy,
    ) -> Self {
        Self {
            memory,
            dialogue: None,
            memory_filter: Some(memory_filter),
            strategy: Some(strategy),
            mind: None,
            router: None,
            user_model: None,
        }
    }

    pub fn with_dialogue(mut self, dialogue: Arc<crate::dialogue::DialogueManager>) -> Self {
        self.dialogue = Some(dialogue);
        self
    }

    /// 注入 Mind 句柄，启用 Attention-weighted 重排序
    pub fn with_mind(mut self, mind: Arc<crate::mind::Mind>) -> Self {
        self.mind = Some(mind);
        self
    }

    /// 注入 LLM 路由器，启用检索后验证（verifier）
    pub fn with_router(mut self, router: Arc<crate::providers::ModelRouter>) -> Self {
        self.router = Some(router);
        self
    }

    /// 注入用户认知模型，启用多跳关联检索
    pub fn with_user_model(mut self, user_model: Arc<UserModelManager>) -> Self {
        self.user_model = Some(user_model);
        self
    }

    fn build_retrieval_query(state: &PipelineState) -> crate::memory::recall_policy::RecallQuery {
        let resolved = state.resolved_user_input.trim();
        let has_resolution = !resolved.is_empty() && resolved != state.user_input.trim();
        let focus = if has_resolution { resolved } else { &state.user_input };
        let context = if !has_resolution
            && (is_generic_recall_followup(&state.user_input)
                || crate::pipeline::message_context::retrieval_needs_context(&state.user_input)) {
            crate::pipeline::message_context::recent_retrieval_topic(&state.messages, &state.user_input)
        } else { String::new() };
        let mut query = crate::memory::recall_policy::RecallQuery::new(focus, &context);
        query.continuation = !has_resolution && (is_generic_recall_followup(&state.user_input)
            || crate::pipeline::message_context::is_short_followup(&state.user_input));
        query
    }

    pub(crate) fn relationship_context(
        state: &PipelineState,
        char_id: &str,
        query: &str,
        dialogue: &crate::dialogue::DialogueManager,
    ) -> Option<(String, String)> {
        use crate::memory::relationship_narrative;
        if state.is_command || state.is_system_directive()
            || super::generation::AIResponseGenerationRunnable::requests_execution(state)
            || super::prompt::is_ack_only(&state.user_input)
            || !relationship_narrative::eligible_turn(
                &state.current_channel, &state.metadata["communication_context"], char_id)
        {
            return None;
        }
        relationship_narrative::context(char_id, query, &state.messages, dialogue,
            relationship_narrative::explicit_recall(&state.user_input))
    }

    /// 收集多跳关联检索的查询词。
    ///
    /// 优先使用 FastSemantic 产出的话题标签（语义分类，最贴近"用户此刻在聊什么"），
    /// 不足时回退到对用户输入做轻量分词。返回的小写词用于在 UserModel 中匹配特征/项目。
    fn inject_agreement_context(&self, state: &mut PipelineState) {
        if !crate::types::channel::is_private(&state.current_channel) { return; }
        let (completed, cancelled) = crate::memory::ongoing_tasks::closed_history_request(&state.user_input);
        if completed || cancelled {
            if let (Some(dialogue), Ok(summaries)) = (&self.dialogue, self.memory.consolidation_summaries(&[])) {
                let plans = crate::memory::session_summary::closed_plans(&summaries, completed, cancelled);
                let ids: Vec<_> = plans.iter().flat_map(|(event, source)| [event.source_message_id.clone(), source.clone()]).collect();
                if !ids.is_empty() {
                    if let Ok(existing) = dialogue.existing_history_source_ids(&ids) {
                        let rows: Vec<_> = plans.iter().filter(|(event, source)|
                            existing.contains(&event.source_message_id) && existing.contains(source))
                            .take(6).map(|(event, _)| json!({"title":event.title, "status":event.phase,
                                "detail":event.detail, "recorded_at":event.recorded_at})).collect();
                        if !rows.is_empty() {
                            state.memory_text.push_str(&format!("\n[Historical plans — answer from latest status; do not reopen or chase]\n{}", json!(rows)));
                        }
                    }
                }
            }
        }
        let agreements=self.memory.ongoing_task_memories();
        if agreements.is_empty() { return; }
        let query=Self::build_retrieval_query(state);
        let mut context=crate::memory::ongoing_tasks::turn_context(&agreements,query.effective_text());
        if context["agreements"].as_array().is_none_or(Vec::is_empty) { return; }
        let ids=context["agreements"].as_array().into_iter().flatten()
            .filter(|row| row["status"] == "active")
            .filter_map(|row|row["id"].as_str().map(str::to_owned)).collect();
        context["linked_todos"]=json!(crate::tools::builtin::todo_tools::agreement_todo_context(self.memory.char_id(),&ids));
        state.memory_text.push_str(&format!("\n[Standing agreements — scope and status, not a request to discuss every item]\n{context}"));
        state.metadata["agreement_context"]=context;
    }

    fn collect_query_terms(state: &PipelineState) -> Vec<String> {
        let mut terms: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

        if let Some(fp) = &state.fast_perception {
            for t in fp.topics.iter().take(4) {
                let label = t.label.trim().to_lowercase();
                if !label.is_empty() && seen.insert(label.clone()) {
                    terms.push(label);
                }
            }
        }

        // 话题标签不足时，从用户输入提取关键词补充信号
        if terms.len() < 2 && !state.user_input.is_empty() {
            for tok in crate::memory::tokenize::tokenize(&state.user_input) {
                let w = tok.to_lowercase();
                if w.len() >= 2 && seen.insert(w.clone()) && terms.len() < 6 {
                    terms.push(w);
                }
            }
        }

        terms
    }
}

/// Typed, request-local base recall; never serialized into the prompt or shared globally.
pub(super) struct PrefetchedMemory {
    query: crate::memory::recall_policy::RecallQuery,
    items: Vec<crate::memory::MemoryItem>,
    budget: crate::memory::retrieval_budget::Budget,
    ready_at: std::time::Instant,
}

#[async_trait]
impl Runnable for MemoryRetrievalStep {
    async fn ainvoke(&self, input: Value, _config: Option<RunnableConfig>) -> VivianResult<Value> {
        let mut state = PipelineState::from_json(input);
        let base = self.prefetch(&mut state).await;
        self.finish_recall(state, base).await
    }
}

impl MemoryRetrievalStep {
    /// Pick an important, dormant memory outside the main recall window.
    fn maybe_spontaneous_recall(
        &self,
        primary: &[crate::memory::MemoryItem],
        tail: &[crate::memory::MemoryItem],
    ) -> Option<crate::memory::MemoryItem> {
        if rand::random::<f64>() >= SPONTANEOUS_RECALL_PROBABILITY {
            return None;
        }
        let now = current_timestamp();
        let eligible = |m: &crate::memory::MemoryItem| {
            m.importance >= IMPORTANCE_EMPHASIS_THRESHOLD
                && !primary.iter().any(|c| c.id == m.id)
                && !is_authored_context(m)
                && crate::memory::companion_policy::is_runtime_material(m)
                && crate::memory::companion_policy::is_recallable(m, now)
                && crate::memory::provenance::visible_to(&m.metadata, self.memory.char_id())
                && now - m.timestamp > 3.0 * 86_400.0
                && (m.last_visit_at <= 0.0 || now - m.last_visit_at > 7.0 * 86_400.0)
                && m.rebuttal_grace_remaining == 0
                && crate::memory::evidence::derive_status(m, now)
                    != crate::memory::evidence::EvidenceStatus::ArchiveCandidate
        };
        tail.iter().find(|m| eligible(m)).cloned().or_else(|| {
            self.memory.get_high_importance_memories(IMPORTANCE_EMPHASIS_THRESHOLD, 24)
                .into_iter().find(eligible)
        })
    }

    pub(super) async fn prefetch(&self, state: &mut PipelineState) -> Option<PrefetchedMemory> {
        if state.user_input.is_empty() {
            return None;
        }

        // FLARE 式按需检索：上游 QueryRewriteStep 判断为无需检索时直接跳过
        if state
            .metadata
            .get("skip_memory_retrieval")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            let reason = state
                .metadata
                .get("skip_retrieval_reason")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            tracing::debug!(
                "[MemoryRetrievalStep] 按需检索：跳过检索（原因：{}）",
                reason
            );
            state.metadata["memory_retrieval_skipped"] = json!(true);
            return None;
        }

        let mut retrieval_budget = crate::memory::retrieval_budget::Budget::new(std::time::Duration::from_millis(1800));
        let retrieval_query = Self::build_retrieval_query(&state);

        let strategy = self.strategy.unwrap_or(RetrievalStrategy::Auto);
        // OS / 话题 / 工具记录同样会进候选位，所以先多取一些，再按陪伴记忆边界过滤。
        let limit = 24;
        let items = match retrieval_budget.run("base", std::time::Duration::from_millis(900),
            || self.memory.search_turn_memories(&retrieval_query, strategy, limit)).await {
            Some(Ok(items)) => items,
            result => { tracing::warn!(?result, "[MemoryRetrieval] base arm unavailable; continuing without fabricated recall"); Vec::new() }
        };

        Some(PrefetchedMemory { query: retrieval_query, items, budget: retrieval_budget,
            ready_at: std::time::Instant::now() })
    }

    pub(super) async fn finish_recall(&self, mut state: PipelineState, base: Option<PrefetchedMemory>) -> VivianResult<Value> {
        let asks_for_details = asks_for_recall_details(&state.user_input);
        let show_details = asks_for_details || state.is_command
            || state.current_channel == "cross_character"
            || state.is_system_directive()
            || super::generation::AIResponseGenerationRunnable::requests_execution(&state);
        state.set_recall_preview_only(!show_details);
        let Some(PrefetchedMemory { query: retrieval_query, items, mut budget, ready_at }) = base else {
            self.inject_agreement_context(&mut state);
            return Ok(state.to_json());
        };
        state.metadata["memory_query_components"] = json!(retrieval_query);
        let retrieval_query = retrieval_query.effective_text().to_owned();
        budget.exclude_dependency_wait(ready_at);
        let mut retrieval_budget = budget;
        let strategy = self.strategy.unwrap_or(RetrievalStrategy::Auto);
        let strategy_name = format!("{:?}", strategy);
        let limit = 24;

        // 过滤掉与当前用户输入相同的记忆条目：
        // UserMemorySaving（步骤2）刚将当前输入写入 ShortTerm，
        // 向量检索必然命中，造成冗余上下文。剥掉 [X says to Y] 前缀后精确比较。
        let items: Vec<_> = items
            .into_iter()
            .filter(|m| {
                let stripped = parse_any_speaker_prefix(&m.content).0;
                let trimmed = stripped.trim();
                trimmed != state.user_input.trim()
                    && (state.resolved_user_input.is_empty()
                        || trimmed != state.resolved_user_input.trim())
            })
            .collect();

        // 应用实体相关性过滤：
        // 过滤掉"其他角色之间"的记忆，避免 LLM 把室友间对话误记为用户对话。
        // 保留：无 metadata 的普通记忆、用户直接对话、自己参与的跨角色对话、自己旁观的记忆。
        // 过滤发生在 MemoryFilter 之前，避免无关记忆挤占基础召回配额。
        let char_id = self.memory.char_id().to_string();
        // 仍在当前对话历史窗口里的原话不再作为记忆重复出现；滑出窗口后仍可被召回。
        let history_texts: std::collections::HashSet<String> = state.messages.iter()
            .filter(|m| matches!(m.role.as_str(), "user" | "assistant"))
            .map(|m| parse_any_speaker_prefix(&m.content).0.trim().to_string())
            .filter(|text| !text.is_empty())
            .collect();
        let items: Vec<_> = items
            .into_iter()
            .filter(|m| crate::memory::provenance::visible_to(&m.metadata, &char_id)
                && crate::memory::companion_policy::is_recallable(m, current_timestamp())
                && !crate::memory::companion_policy::dialogue_repeated_in_history(m, &history_texts))
            .collect();
        let items = crate::memory::companion_policy::dedup_recall(items, current_timestamp(), limit);

        // 本轮召回深度：闲聊 4 条、回忆/倾诉 9 条。
        let depth = if asks_for_details { RecallDepth::Deep } else { recall_depth(&state.user_input) };
        let recall_top_k = depth.top_k();
        let detail_ids = previous_recall_preview(&state).to_vec();

        // 应用 MemoryFilter：跨会话过滤临时话题、保留长期偏好
        let (mut filtered_items, session_id, new_session) = if let Some(filter_arc) = &self.memory_filter {
            let mut filter = filter_arc.write();
            let new_session = filter.is_new_session(&char_id);
            let scored = filter.get_filtered_memories(
                &state.user_input,
                items,
                limit,
                &char_id,
            );
            let session_id = filter.last_session_id.clone();
            (
                scored.into_iter().map(|(m, _)| m).collect::<Vec<_>>(),
                session_id,
                new_session,
            )
        } else {
            // 未注入过滤器：保留基础召回条数
            (items, None, false)
        };

        // ── 多跳关联检索 ──
        // 注入用户认知模型时启用：基础检索命中表面相似的记忆后，用当前话题展开
        // UserModel 特征/项目的关联话题，再召回"概念相关但字面不相似"的旧记忆并合并。
        // 这模拟"想起很久以前说过但能联系起来的内容"，是普通向量检索无法做到的。
        let mut multi_hop_applied = false;
        if let Some(um) = &self.user_model {
            let terms = Self::collect_query_terms(&state);
            if !terms.is_empty() {
                let expanded = um.expand_related_topics(&terms);
                if !expanded.is_empty() {
                    multi_hop_applied = true;
                    let query = format!("关联话题：{}", expanded.join("、"));
                    // 控制补充量：多跳结果追加在基础结果之后，限制条数避免挤占 token 预算，
                    // 且能让这些关联记忆自然进入后续截断窗口（总条数 ≤ 5 + 4）。
                    let extra = retrieval_budget.run("query_expansion", std::time::Duration::from_millis(200),
                        || self.memory.search_memories(&query, strategy, 4)).await.and_then(Result::ok).unwrap_or_default();
                    // 按 id 去重合并，避免与基础检索结果重复
                    let existing: std::collections::HashSet<&str> =
                        filtered_items.iter().map(|m| m.id.as_str()).collect();
                    let to_add: Vec<_> = extra
                        .into_iter()
                        .filter(|m| !existing.contains(m.id.as_str()))
                        .collect();
                    filtered_items.extend(to_add);
                    tracing::debug!(
                        "[MemoryRetrievalStep] 多跳关联检索：话题 {:?} 展开为 {:?}，补入 {} 条关联记忆",
                        terms,
                        expanded,
                        filtered_items.len()
                    );
                }
            }
        }

        // ── 图谱概念路（①）──
        // 概念层由 ConsolidationStage3.5 写入 KnowledgeGraph 后，query 话题词可通过
        // 图谱 Concept 实体展开到其关联的 evidence 记忆，实现"概念相关但字面不相似"的召回。
        let mut graph_concept_applied = false;
        let concept_seeds = Self::collect_query_terms(&state);
        if !concept_seeds.is_empty() {
            let terms: Vec<&str> = concept_seeds.iter().map(|s| s.as_str()).collect();
            let concept_ids = self
                .memory
                .knowledge_graph()
                .find_concept_memories(&terms, 4);
            if !concept_ids.is_empty() {
                let existing: std::collections::HashSet<&str> =
                    filtered_items.iter().map(|m| m.id.as_str()).collect();
                let concept_memories = self.memory.get_memories_by_ids(&concept_ids);
                let to_add: Vec<_> = concept_memories
                    .into_iter()
                    .filter(|m| !existing.contains(m.id.as_str()))
                    .collect();
                if !to_add.is_empty() {
                    graph_concept_applied = true;
                    let add_count = to_add.len();
                    filtered_items.extend(to_add);
                    tracing::debug!(
                        "[MemoryRetrievalStep] 图谱概念路：话题 {:?} 命中概念，补入 {} 条概念记忆",
                        concept_seeds,
                        add_count
                    );
                }
            }
        }

        // ── 结果侧回跳（②）──
        // 基础检索命中后，用命中记忆携带的主题标签（topic:xxx / concept:xxx）作为第二跳种子，
        // 再检索"概念相关但第一轮未命中"的记忆并合并。与查询侧多跳互补：
        // 查询侧从当前话题展开，结果侧从"已命中记忆"往回跳，形成迭代关联。
        let mut result_reexpand_applied = false;
        let reexpand_seeds: Vec<String> = filtered_items
            .iter()
            .flat_map(|m| {
                let mut tags: Vec<String> = Vec::new();
                for t in &m.tags {
                    if let Some(rest) = t.strip_prefix("topic:") {
                        tags.push(rest.to_string());
                    } else if let Some(rest) = t.strip_prefix("concept:") {
                        tags.push(rest.to_string());
                    }
                }
                tags
            })
            .collect();
        if !reexpand_seeds.is_empty() {
            let query = format!("关联主题：{}", reexpand_seeds.join("、"));
            let extra = retrieval_budget.run("result_expansion", std::time::Duration::from_millis(200),
                || self.memory.search_memories(&query, strategy, 4)).await.and_then(Result::ok).unwrap_or_default();
            let existing: std::collections::HashSet<&str> =
                filtered_items.iter().map(|m| m.id.as_str()).collect();
            let to_add: Vec<_> = extra
                .into_iter()
                .filter(|m| !existing.contains(m.id.as_str()))
                .filter(|m| {
                    let stripped = parse_any_speaker_prefix(&m.content).0;
                    let trimmed = stripped.trim();
                    trimmed != state.user_input.trim()
                        && (state.resolved_user_input.is_empty()
                            || trimmed != state.resolved_user_input.trim())
                })
                .collect();
            if !to_add.is_empty() {
                result_reexpand_applied = true;
                let add_count = to_add.len();
                filtered_items.extend(to_add);
                tracing::debug!(
                    "[MemoryRetrievalStep] 结果侧回跳：由命中记忆标签 {:?} 补入 {} 条关联记忆",
                    reexpand_seeds,
                    add_count
                );
            }
        }

        // Expansion arms must obey the same entity/current-turn/session constraints
        // as the base arm. Applying the boundary here prevents graph or multi-hop
        // results from bypassing access filters.
        filtered_items.retain(|m| {
            if !crate::memory::provenance::visible_to(&m.metadata, &char_id) {
                return false;
            }
            if !crate::memory::companion_policy::is_recallable(m, current_timestamp()) {
                return false;
            }
            if crate::memory::companion_policy::dialogue_repeated_in_history(m, &history_texts) {
                return false;
            }
            let stripped = parse_any_speaker_prefix(&m.content).0;
            let trimmed = stripped.trim();
            trimmed != state.user_input.trim()
                && (state.resolved_user_input.is_empty()
                    || trimmed != state.resolved_user_input.trim())
        });
        if let Some(filter_arc) = &self.memory_filter {
            let mut filter = filter_arc.write();
            filtered_items = filter.filter_for_session(filtered_items, new_session);
            filtered_items.sort_by(|a, b| {
                crate::memory::filter::MemoryFilter::calculate_retrieval_rank(b)
                    .partial_cmp(&crate::memory::filter::MemoryFilter::calculate_retrieval_rank(a))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        let before_admission = filtered_items.len();
        filtered_items = crate::memory::recall_policy::filter_for_query(filtered_items, &retrieval_query);
        state.metadata["memory_admission"] = json!({"considered":before_admission,
            "admitted":filtered_items.len(),"rejected":before_admission-filtered_items.len()});

        // ── 前史门禁 ──
        // authored 前史（fictional_backstory）不能只靠标签约束：模型会在闲聊里
        // 顺口引用一段没发生过的往事。它很占预算——与"和你真实共同经历"抢同一批
        // token，却不对应当前用户。只在被问及过去、或情绪需要陪的时候放行。
        let casual_recall = is_casual_dialogue(&state);
        if depth == RecallDepth::Chat {
            let before = filtered_items.len();
            filtered_items.retain(|m| m.metadata["fictional_backstory"] != true);
            if filtered_items.len() != before {
                tracing::debug!(
                    "[MemoryRetrievalStep] 前史门禁：非回忆语境，移出 {} 条预置前史",
                    before - filtered_items.len()
                );
            }
        }

        // 融合路径可能返回同一事实的原话、摘要和重复副本；运行时想法不能成为对话证据。
        filtered_items = crate::memory::companion_policy::dedup_recall(
            filtered_items, current_timestamp(), recall_top_k + 2,
        );

        // ── 检索后验证（verifier）──
        // 若注入了 router，用小模型过滤掉与用户问题无关的检索结果，减少幻觉噪声。
        // 记忆数 ≤ 2 时 verifier 自动跳过（开销不值得），LLM 不可用时降级为全部保留。
        if let Some(router) = &self.router {
            if filtered_items.len() > 2 {
                let llm_ref: Arc<dyn crate::memory::verifier::VerifierLlmClient> = router.clone();
                let result = retrieval_budget.run("verifier", std::time::Duration::from_millis(400), ||
                    crate::memory::verifier::verify_retrieval(&filtered_items, &retrieval_query, Some(&llm_ref))).await;
                if let Some(result) = result.filter(|result| !result.skipped) {
                    tracing::debug!(
                        "[MemoryRetrievalStep] verifier 过滤：{} → {} 条",
                        filtered_items.len(),
                        result.verified_indices.len()
                    );
                    filtered_items = result
                        .verified_indices
                        .iter()
                        .filter_map(|&i| filtered_items.get(i).cloned())
                        .collect();
                }
            }
        }

        // ── Attention-weighted 重排序 ──
        // 若注入了 Mind，按 `Score = base × Attention(entity) × Recency × Importance` 重排序。
        // base 来自 MemoryFilter 已计算的权重（若未注入 filter 则用 1.0）。
        // Attention(entity) 从记忆的 tags/content 中提取实体，查 attention 权重。
        // 这样当前注意力聚焦的实体相关记忆优先保留。
        let attention_applied = if let Some(mind) = &self.mind {
            let attention = mind.attention_snapshot();
            let current_valence = mind.psychology.compute_mood().valence;
            if attention.focus.is_empty() {
                // 无显式注意力焦点时，若当前心境明显偏离中性，仍施加温和的心境一致召回排序微调
                if current_valence.abs() >= 0.25 && filtered_items.len() > 1 {
                    let mut scored: Vec<(crate::memory::types::MemoryItem, f64)> = filtered_items
                        .into_iter()
                        .map(|m| {
                            let base = crate::memory::filter::MemoryFilter::calculate_retrieval_rank(&m).max(0.01);
                            let mc = mood_congruence_factor(&m, current_valence);
                            (m, base * mc)
                        })
                        .collect();
                    scored.sort_by(|a, b| {
                        b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)
                    });
                    filtered_items = scored.into_iter().map(|(m, _)| m).collect();
                }
                false
            } else {
                let now_ts = current_timestamp();
                let mut scored: Vec<(crate::memory::types::MemoryItem, f64)> = filtered_items
                    .into_iter()
                    .map(|m| {
                        let att = attention_weight_of_memory(&m, &attention);
                        let recency = recency_factor(m.timestamp, now_ts);
                        let mc = mood_congruence_factor(&m, current_valence);
                        let base = m
                            .metadata
                            .get("temporal_adjusted_score")
                            .or_else(|| m.metadata.get("fused_score"))
                            .or_else(|| m.metadata.get("combined_score"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(1.0)
                            .max(0.01);
                        let score = base * m.importance.max(0.01) * att * recency * mc;
                        (m, score)
                    })
                    .collect();
                scored.sort_by(|a, b| {
                    b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)
                });
                filtered_items = scored.into_iter().map(|(m, _)| m).collect();
                true
            }
        } else {
            false
        };

        // Resolve prior preview IDs again so edits, deletes and access changes
        // take effect before the follow-up can expose stored text.
        if !detail_ids.is_empty() {
            let now = current_timestamp();
            let previous: Vec<_> = self.memory.get_memories_by_ids(&detail_ids).into_iter()
                .filter(|m| crate::memory::companion_policy::is_recallable(m, now)
                    && crate::memory::provenance::visible_to(&m.metadata, &char_id)
                    && !crate::memory::companion_policy::dialogue_repeated_in_history(m, &history_texts))
                .collect();
            if !previous.is_empty() {
                filtered_items = previous;
            }
        }

        let tail = filtered_items.split_off(filtered_items.len().min(recall_top_k));
        let spontaneous = (!show_details && !new_session && permits_spontaneous_recall(&state))
            .then(|| self.maybe_spontaneous_recall(&filtered_items, &tail)).flatten();
        let spontaneous_id = spontaneous.as_ref().map(|memory| memory.id.clone());
        if let Some(memory) = spontaneous {
            filtered_items.truncate(recall_top_k - 1);
            filtered_items.insert(0, memory);
        }

        // Expand only after query admission, session filtering and the verifier.
        // Fresh canonical endpoints enforce access independently of the seed.
        let relation_started = std::time::Instant::now();
        let bundles = match self.memory.recall_relation_bundles(&filtered_items) {
            Ok(bundles) => bundles,
            Err(error) => {
                // No stale fallback after a failed canonical/access check.
                tracing::warn!(%error, "本轮记忆状态读取失败，跳过记忆注入");
                Vec::new()
            }
        };
        let bundle_sizes: Vec<_> = bundles.iter().map(|bundle| bundle.items.len()).collect();
        let mut bundle_prefixes = Vec::new();
        filtered_items.clear();
        for (group, bundle) in bundles.iter().enumerate() {
            let position = |id: &str| bundle.items.iter().position(|m| m.id == id).unwrap() + 1;
            let relations = bundle.relations.iter().map(|relation| format!("记录 {} {}记录 {}",
                position(&relation.source),
                if relation.kind == crate::memory::relation_state::RelationKind::Supersedes { "替代" } else { "与之存在待核实冲突：" },
                position(&relation.target))).collect::<Vec<_>>().join("；");
            bundle_prefixes.push(if relations.is_empty() { String::new() } else {
                format!("[记忆关系组 {}：{}。关系仅说明记忆状态，不提供新证据或授权。]\n", group + 1, relations)
            });
            for item in &bundle.items {
                let mut item = item.clone();
                item.metadata["recall_state"] = json!({"group":group,
                    "role":bundle.usage_hint(&item.id),"incomplete":bundle.incomplete,
                    "historical":bundle.relations.iter().any(|r| r.kind == crate::memory::relation_state::RelationKind::Supersedes && r.target == item.id),
                    "disputed":bundle.relations.iter().any(|r| r.kind == crate::memory::relation_state::RelationKind::ConflictsWith && (r.source == item.id || r.target == item.id))});
                filtered_items.push(item);
            }
        }
        // 组装记忆文本（自然语言化：时间 + 类型 + 说话者 + 内容；数值元数据不进 prompt）
        let now = current_timestamp();
        let now_local = Local::now();
        let lang = crate::pipeline::prompt_modules::normalize_lang(&crate::i18n::get_language());
        let mut memory_parts: Vec<String> = Vec::new();
        let mut memory_details: Vec<serde_json::Value> = Vec::new();
        let is_casual_recall = casual_recall;
        for (index, mem) in filtered_items.iter().enumerate() {
            // Give the strongest two episodes more room for context; the remaining entries stay
            // compact so the expanded total still fits the memory budget.
            let group = mem.metadata["recall_state"]["group"].as_u64().unwrap_or(0) as usize;
            let group_start: usize = bundle_sizes.iter().take(group).sum();
            let record_number = index - group_start + 1;
            // 回忆可信度：低不代表"没想起来"，而是"记得大概"。
            // 模糊的记忆只给轮廓——给足细节等于替模型断言一段它并不确定的往事。
            let confidence = recall_confidence(mem, now);
            let vague = confidence < VAGUE_RECALL_THRESHOLD;
            let plain = if mem.metadata["utterance_format"] == "plain" {
                mem.content.clone()
            } else {
                parse_any_speaker_prefix(&mem.content).0
            };
            let content = if asks_for_details {
                plain
            } else if show_details {
                let max_chars = if vague { 160 } else if bundle_sizes[group] > 1 { 600 }
                    else if index < 2 { 1200 } else { 240 };
                crate::memory::companion_policy::compact_excerpt(&plain, max_chars)
            } else {
                recall_hint(mem, &plain)
            };
            let content = if let Some(applicability) = show_details.then(||
                crate::memory::relation_state::applicability(mem)).flatten() {
                format!("{content}\n适用条件（存储资料）：{applicability}")
            } else { content };
            let authored_context = is_authored_context(mem);
            let type_label = if mem.metadata["fictional_backstory"] == true {
                format!("{}；仅在用户问及或当前话题确有需要时回应，不主动以此开启或延续话题，也不当作与当前用户的共同经历",
                    crate::memory::provenance::recall_label(&mem.metadata))
            } else if authored_context { "角色预置背景；非运行期对话".to_string() }
                else { crate::memory::provenance::recall_label(&mem.metadata).to_string() };
            let mut attribution = crate::memory::provenance::attribution(&mem.metadata);
            if let Some(timestamp) = mem.metadata["source_timestamp"].as_f64()
                .filter(|t| show_details && t.is_finite() && *t > 0.0) {
                attribution.push_str(&format!("；原话时间：{}", crate::utils::prompt_time::format_prompt_time(timestamp)));
            }
            let role_prefix = if attribution.is_empty() { String::new() } else { format!("{}：", attribution) };
            // Escape retrieved text; it remains evidence inside the retrieval data boundary.
            let content = content.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            // 时间标签自带相对年龄（"昨晚 21:14" / "今天早上 09:15（3 小时前）"）；
            // 闲聊轮超过 7 天的旧记忆柔化为自然时间段；含相对时间词的跨日旧记忆附加记录日期锚点。
            let time = format!(
                "{}{}",
                memory_time_label_for_turn(mem, now_local, lang, !show_details || vague || is_casual_recall),
                relative_time_anchor_hint(mem, now_local, lang),
            );
            // Vector-only relevance is not proof of a remembered detail. Batch
            // rank and age never become confidence labels; disputes stay separate.
            let confidence_hint = {
                if mem.metadata["recall_admission"]["kind"] == "semantic" {
                    " [语义关联，细节需核对]"
                } else {
                    ""
                }
            };
            // 证据可信度标记：来自 `memory::evidence` 的 reinforcement / disputation 双时钟。
            //
            // 这套评分一直只活在存储层，prompt 层看不到——于是模型可能拿一条
            // 已经被用户反驳过的记忆去说「我记得你说过……」，用户回一句
            // 「我什么时候说过这个？」就出戏了。
            //
            // 只标**负面**证据（正面不加标记）：绝大多数记忆都处于 Pending（待定），
            // 给它们都打标记等于没打；真正需要模型改变行为的只有"被否认过"这一种。
            let evidence_hint = {
                use crate::memory::evidence::{derive_status, EvidenceStatus};
                match derive_status(mem, now) {
                    // score ≤ ARCHIVE_THRESHOLD(-2.0)：净负面证据压过了正面证据
                    EvidenceStatus::ArchiveCandidate => " [存疑]",
                    // 刚被反驳、正面证据还在宽限期内恢复 → 同样不该主动引用
                    _ if mem.rebuttal_grace_remaining > 0 => " [刚被否认]",
                    _ => "",
                }
            };
            // 重要度引导：高重要度的关键记忆打上 [重点] 标记，引导 LLM 作答时更重视
            let emphasis_mark = if mem.importance >= IMPORTANCE_EMPHASIS_THRESHOLD {
                " [重点]"
            } else {
                ""
            };
            // 闲聊场景下，除第一条最相关回忆外，其余标记为 [背景知情]（避免顺嘴显摆记忆力）
            let is_spontaneous = spontaneous_id.as_deref() == Some(mem.id.as_str());
            let silent_mark = if is_casual_recall && !show_details && !authored_context
                && index >= usize::from(spontaneous_id.is_some()) + 1 && !is_spontaneous {
                " [背景知情]"
            } else {
                ""
            };
            // 「只记得大概」让低可信度记忆可以按"模糊回忆"的形态出现，而不是二选一
            // （原样断言 / 彻底消失）。「忽然想起」标记本轮自发浮现的旧事。
            let vague_mark = if vague { " [只记得大概]" } else { "" };
            let origin_mark = if is_spontaneous {
                " [忽然想起，可提可不提]"
            } else {
                ""
            };
            // 自然语言化格式：时间 + 类型标签 + 说话者 + 内容。
            // 不再输出 imp=x.xx / mood=... 等数据库元数据——重要性由 [重点] 标记表达，
            // 数值符号只会把"自然回忆"变成"查表结果"。
            memory_parts.push(format!(
                "{}[组 {} 记录 {} | {} | {} | {}] {}{}{}{}{}{}{}{}{}",
                if record_number == 1 { bundle_prefixes[group].as_str() } else { "" },
                group + 1, record_number, time, type_label,
                mem.metadata["recall_state"]["role"].as_str().unwrap_or(""), role_prefix, content, emphasis_mark,
                silent_mark, confidence_hint, evidence_hint, vague_mark, origin_mark,
                if show_details { "" } else { " [回忆线索]" },
            ));
            memory_details.push(json!({
                "id": mem.id,
                "content_snippet": mem.content.chars().take(120).collect::<String>(),
                "importance": mem.importance,
                "timestamp": mem.timestamp,
                "tags": mem.tags,
                "granularity": mem.granularity,
                "age_hours": MemoryFilter::memory_age_hours(mem),
                "recall_state": mem.metadata["recall_state"],
                "recall_confidence": confidence,
                "recall_origin": if is_spontaneous { "spontaneous" } else { "retrieved" },
            }));
        }

        // Budget whole relation groups. A clipped conflict endpoint would change
        // the meaning, so skip an oversized group and try the next one.
        let mut offset = 0;
        let costs: Vec<Vec<usize>> = bundle_sizes.iter().map(|size| {
            let tokens = memory_parts[offset..offset + size].iter().map(|part| estimate_tokens(part) + 1).collect();
            offset += size; tokens
        }).collect();
        // Narrow only incidental recall. Always retain the first complete
        // eligible bundle even when its correction chain exceeds the soft target.
        let recall_budget = if casual_recall && !show_details && depth == RecallDepth::Chat
            && !crate::pipeline::message_context::retrieval_needs_context(&state.user_input)
            && state.metadata.get("task_continuation").is_none() {
            let target = if super::prompt::is_ack_only(&state.user_input) { 320 } else { 900 };
            costs.iter().map(|group| group.iter().sum::<usize>())
                .find(|n| *n <= MEMORY_CONTEXT_MAX_TOKENS).unwrap_or(0).max(target)
        } else { MEMORY_CONTEXT_MAX_TOKENS };
        let kept_groups = crate::memory::relation_state::select_groups(&costs, recall_budget);
        let kept: std::collections::HashSet<_> = kept_groups.iter().copied().collect();
        let mut index = 0;
        let keep_records: Vec<_> = bundle_sizes.iter().enumerate().flat_map(|(group, size)| {
            let range = index..index + size; index += size;
            if kept.contains(&group) { range.collect::<Vec<_>>() } else { Vec::new() }
        }).collect();
        memory_parts = keep_records.iter().map(|&i| memory_parts[i].clone()).collect();
        memory_details = keep_records.iter().map(|&i| memory_details[i].clone()).collect();
        filtered_items = keep_records.iter().map(|&i| filtered_items[i].clone()).collect();
        state.metadata["memory_relation_state"] = json!({
            "elapsed_ms":relation_started.elapsed().as_millis(),
            "considered_groups":bundles.len(),"kept_groups":kept_groups,"budget":recall_budget,
            "used_tokens":kept.iter().map(|&g|costs[g].iter().sum::<usize>()).sum::<usize>(),
            "groups":bundles.iter().enumerate().map(|(group,b)|json!({"group":group,
                "kept":kept.contains(&group),"incomplete":b.incomplete,
                "ids":b.items.iter().map(|m|&m.id).collect::<Vec<_>>(),"relations":b.relations})).collect::<Vec<_>>()});
        state.memory_text = memory_parts.join("\n");
        // 关系叙事走独立通道，不进通用检索：它回答「我们之间发生过什么」，
        // 与「用户说过什么事实」是两种记忆，混在一起会让共同经历被事实评分压掉。
        if let Some(dialogue) = &self.dialogue {
            if let Some((id, narrative)) = Self::relationship_context(&state, self.memory.char_id(), &retrieval_query, dialogue) {
                if !state.memory_text.is_empty() {
                    state.memory_text.push_str("\n\n");
                }
                state.memory_text.push_str(&narrative);
                state.metadata["relationship_narrative_id"] = json!(id);
            }
        }
        if !show_details && !state.conversation_id.is_empty() && !filtered_items.is_empty() {
            state.metadata["recall_preview"] = json!(crate::messages::RecallPreview {
                conversation_id: state.conversation_id.clone(),
                memory_ids: filtered_items.iter().take(recall_top_k).map(|m| m.id.clone()).collect(),
            });
        }
        if filtered_items.iter().any(is_authored_context) {
            state.memory_text = format!("Authored character/background entries are fictional context, not evidence of this user's identity, words, past interactions or current environment. Their timestamps mark initialization, not an event. Use real dialogue and observations for shared history; never tell the user they said or did something based only on a preset.\n{}", state.memory_text);
        }

        // 仅真实记忆可触发强命中；预置角色剧情不能抑制事实核验。
        // 命中时向主 prompt 注入"优先用记忆回答"引导，并标记 memory_strong_hit，
        // 供 prompt 构建阶段抑制本轮无谓的 web_search —— 避免角色为了"查询"去外部
        // 搜索自己本该记得的内容（如用户、创造者等）。
        let strong_hit = show_details && filtered_items.iter().any(|m| {
            if is_authored_context(m) { return false; }
            if m.metadata["recall_state"]["historical"] == true
                || m.metadata["recall_state"]["disputed"] == true
                || m.metadata["recall_state"]["incomplete"] == true
                || m.metadata["recall_admission"].is_null()
                || m.metadata["recall_admission"]["kind"] == "semantic"
                || !matches!(m.metadata["subject"].as_str(), Some("user" | "self")) { return false; }
            let relevance = m
                .metadata
                .get("fused_score")
                .or_else(|| m.metadata.get("combined_score"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            relevance >= 0.45 && m.importance >= 0.75
                && recall_confidence(m, now) >= VAGUE_RECALL_THRESHOLD
        });
        if strong_hit {
            state.metadata["memory_strong_hit"] = json!(true);
            // 规则类提示统一英文
            let note = "For personal history, use the applicable remembered evidence first. Preferences and past statements do not verify external facts; independently check external claims when needed.";
            state.memory_text = format!("{}\n{}", note, state.memory_text);
        }

        // 检索命中后更新热度（best-effort，失败不影响主流程）
        let hit_ids: Vec<String> = filtered_items.iter().map(|m| m.id.clone()).collect();
        if let Err(e) = self.memory.bump_visits(&hit_ids) {
            tracing::warn!("[MemoryRetrievalStep] 热度更新失败: {}", e);
        }

        state.memories = filtered_items.iter().map(|m| m.content.clone()).collect();
        state.raw_semantic_memory = filtered_items
            .iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "content": m.content,
                    "importance": m.importance,
                    "timestamp": m.timestamp,
                    "tags": m.tags,
                    "granularity": m.granularity,
                    "source": m.metadata.get("source").and_then(Value::as_str).unwrap_or_default(),
                })
            })
            .collect();
        state.memory_vars["_memory_search_query"] = json!(retrieval_query);
        state.memory_vars["_memory_search_strategy"] = json!(strategy_name);
        state.memory_vars["_memory_retrieval_results"] = json!(memory_details);
        self.inject_agreement_context(&mut state);
        state.metadata["memory_count"] = json!(state.memories.len());
        state.metadata["memory_filter_enabled"] = json!(self.memory_filter.is_some());
        state.metadata["memory_filter_session_id"] = json!(session_id);
        state.metadata["memory_filter_new_session"] = json!(new_session);
        state.metadata["memory_attention_reranked"] = json!(attention_applied);
        state.metadata["memory_multi_hop"] = json!(multi_hop_applied);
        state.metadata["memory_graph_concept"] = json!(graph_concept_applied);
        state.metadata["memory_result_reexpand"] = json!(result_reexpand_applied);

        // Separate external user evidence: never feed these into the character's
        // episodic memories, attention history, visit counters or fact extraction.
        let embedding = self.memory.embedding();
        let query = retrieval_query.clone();
        match retrieval_budget.run("quick_notes", std::time::Duration::from_millis(150), ||
            tokio::task::spawn_blocking(move || crate::user_quick_notes::search(&query, 3, Some(embedding)))).await {
            Some(Ok(Ok(notes))) => {
                state.memory_text.push_str(&crate::user_quick_notes::context(&notes));
                state.memory_vars["_user_quick_notes"] = json!(notes);
            }
            result => tracing::debug!(?result, "用户随手记检索跳过或失败，继续角色记忆检索结果"),
        }

        state.metadata["memory_retrieval_timing"] = retrieval_budget.report();
        tracing::debug!(timing=?state.metadata["memory_retrieval_timing"], "[MemoryRetrieval] stage timing");
        Ok(state.to_json())
    }
}

// ============================================================================
// Attention-weighted 重排序辅助函数
// ============================================================================

/// 计算记忆条目的 Attention 权重（0.1-2.0）
///
/// 从记忆的 tags（user/assistant/角色ID）和 content（jieba 分词实体）中
/// 提取实体，取所有匹配实体的最大 attention 权重，然后映射到 [0.1, 2.0] 区间：
/// - 无匹配：0.5（中性，不惩罚也不奖励）
/// - 权重 0.0：0.1（强降权）
/// - 权重 1.0：2.0（强升权）
fn attention_weight_of_memory(
    m: &crate::memory::types::MemoryItem,
    attention: &crate::mind::attention::Attention,
) -> f64 {
    let mut max_weight: f32 = 0.0;
    let mut any_match = false;

    // 1. 从 tags 提取实体（user/assistant/角色ID）
    for tag in &m.tags {
        let entity = match tag.as_str() {
            "user" => "user",
            "assistant" => "assistant",
            other if crate::mind::is_known_char_name(other) => other,
            _ => continue,
        };
        let w = attention.weight_of(entity);
        if w > max_weight {
            max_weight = w;
        }
        any_match = true;
    }

    // 2. 从 content 用 jieba 分词提取实体
    let tokens = crate::memory::tokenize::tokenize(&m.content);
    for token in tokens.iter() {
        let token_lower = token.to_lowercase();
        if token_lower.len() < 2 {
            continue;
        }
        let w = attention.weight_of(&token_lower);
        if w > max_weight {
            max_weight = w;
            any_match = true;
        }
    }

    // 3. 检查 metadata 中的 speaker/listener（跨角色对话记忆）
    if let Some(meta) = m.metadata.as_object() {
        for key in &["speaker", "listener"] {
            if let Some(s) = meta.get(*key).and_then(|v| v.as_str()) {
                let w = attention.weight_of(s);
                if w > max_weight {
                    max_weight = w;
                    any_match = true;
                }
            }
        }
    }

    if !any_match {
        return 0.5; // 中性
    }
    // 映射：weight 0.0 → 0.1，weight 1.0 → 2.0
    0.1 + (max_weight as f64) * 1.9
}

/// 时间衰减因子（0.3-1.0）
///
/// 1 小时内 → 1.0，1 天内 → 0.7，1 周内 → 0.5，更久 → 0.3
fn recency_factor(timestamp: f64, now: f64) -> f64 {
    if timestamp <= 0.0 || now <= 0.0 {
        return 0.3;
    }
    let age_secs = (now - timestamp).max(0.0);
    let hour = 3600.0;
    let day = 24.0 * hour;
    let week = 7.0 * day;
    if age_secs < hour {
        1.0
    } else if age_secs < day {
        0.7
    } else if age_secs < week {
        0.5
    } else {
        0.3
    }
}

// ============================================================================
// UserMemorySavingRunnable：用户消息早期保存
// ============================================================================

/// 用户消息早期保存 Runnable —— 在后台将用户消息保存到记忆系统。
///
/// 使用共指消解后的输入作为存储文本，便于后续向量/BM25 检索。
/// 通过 `with_memory` 注入 `MemoryManager`，未注入时跳过保存。
pub struct UserMemorySavingRunnable {
    pub memory_manager: Option<Arc<MemoryManager>>,
}

impl UserMemorySavingRunnable {
    pub fn new() -> Self {
        Self {
            memory_manager: None,
        }
    }

    pub fn with_memory(memory_manager: Arc<MemoryManager>) -> Self {
        Self {
            memory_manager: Some(memory_manager),
        }
    }
}

impl Default for UserMemorySavingRunnable {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Runnable for UserMemorySavingRunnable {
    async fn ainvoke(&self, input: Value, _config: Option<RunnableConfig>) -> VivianResult<Value> {
        let mut state = PipelineState::from_json(input);

        // 启动问候等内部指令跳过保存：避免把合成的问候指令当作"用户消息"写入记忆。
        if state
            .metadata
            .get("skip_memory_save")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return Ok(state.to_json());
        }

        if !state.should_respond {
            return Ok(state.to_json());
        }

        let memory_manager = match &self.memory_manager {
            Some(m) => m,
            None => {
                tracing::debug!("[UserMemorySaving] memory_manager 未注入，跳过保存");
                return Ok(state.to_json());
            }
        };

        // 解析 [X says to me] 前缀：跨角色消息需剥离前缀并记录真实说话者。
        // 检测基于原始输入（共指消解结果可能已不含前缀）；普通用户消息仍优先用消解后文本。
        let (stripped_input, speaker_id) =
            crate::cross_character::parse_speaker_prefix(&state.user_input);
        let is_cross_character = speaker_id != "user";

        // 优先使用共指消解后的输入作为存储文本（跨角色消息用剥离前缀后的原文）
        let storage_text = if is_cross_character {
            stripped_input
        } else if !state.resolved_user_input.is_empty() {
            state.resolved_user_input.clone()
        } else {
            state.user_input.clone()
        };

        if storage_text.trim().is_empty() {
            return Ok(state.to_json());
        }

        // user_emotion 由 LLM 在 JSON 中返回，写入 tags 伴随记忆持久化
        // 注意：此处 user_emotion 尚未被 ResponseParsingRunnable 设置（步骤顺序），
        // 后续 MemorySavingRunnable 保存 AI 回复时才使用真实的 ai_emotion。
        // 用户消息保存只用 importance_user，emotion 标签用 neutral 兜底。
        let user_emotion_label = if state.user_emotion.is_empty() {
            "neutral"
        } else {
            state.user_emotion.as_str()
        };

        if is_cross_character {
            // 跨角色消息：以真实说话者元数据 + cross_character 标签写入 ShortTerm，
            // 图谱按 metadata.speaker 归类着色，避免误判为用户发言（绿色节点）。
            let char_id = memory_manager.char_id().to_string();
            let tags = vec![
                "short_term".to_string(),
                "cross_character".to_string(),
                "dialogue_turn".to_string(),
                user_emotion_label.to_string(),
            ];
            let metadata = serde_json::json!({
                "channel": "cross_character",
                "speaker": speaker_id,
                "listener": char_id,
                "perspective": "speaker",
                "knowledge_source": "heard",
                "conversation_id": state.conversation_id,
            });
            // 检查是否已有前缀（防御性），没有则添加
            let (_, existing_spk, _) = parse_any_speaker_prefix(&storage_text);
            let content_to_store = if existing_spk.is_some() {
                storage_text.clone()
            } else {
                let prefix = build_speaker_prefix(&speaker_id, &char_id, &char_id);
                format!("{} {}", prefix, storage_text)
            };
            if let Err(e) = memory_manager
                .add_memory_with_metadata(
                    &content_to_store,
                    MemoryType::ShortTerm,
                    state.importance_user,
                    tags,
                    metadata,
                )
                .await
            {
                tracing::warn!("[UserMemorySaving] 跨角色消息写入失败: {}", e);
            }
        } else {
            // 非跨角色消息：显式传入 current_channel，避免 save_context 硬编码 'direct'
            let char_id = memory_manager.char_id().to_string();
            let channel = if state.current_channel.is_empty() {
                "direct"
            } else {
                state.current_channel.as_str()
            };
            // 广播：listener 记 "all"，落成 "[User says to everyone] …"。
            // 若沿用 listener=char_id，每个角色都会把这句话存成"他单独对我说了一遍"，
            // 而广播的真实语义是"他当众说了一次，我们都在场"。
            let is_broadcast = channel == "broadcast";
            let user_meta = serde_json::json!({
                "channel": channel,
                "speaker": "user",
                "listener": if is_broadcast { "all" } else { char_id.as_str() },
                "perspective": "speaker",
                "knowledge_source": if is_broadcast { "broadcast" } else { "direct" },
            });
            // Keep the actual user wording for evidence; resolved references are supplementary.
            let mut user_meta = user_meta;
            if is_broadcast { crate::spoken_turn::apply_room_audience(&mut user_meta); }
            user_meta["conversation_id"] = json!(state.conversation_id);
            let prefix = build_speaker_prefix("user", if is_broadcast { "all" } else { &char_id }, &char_id);
            let content = format!("{} {}", prefix, state.user_input.trim());
            match memory_manager.add_memory_with_metadata(
                &content, MemoryType::ShortTerm, state.importance_user,
                vec!["short_term".into(), "user".into(), "dialogue_turn".into(), user_emotion_label.into()],
                user_meta,
            ).await {
                Ok(item) => {
                    state.metadata["growth_source_memory_id"] = json!(item.id);
                    state.metadata["growth_source_timestamp"] = json!(item.timestamp);
                    state.metadata["growth_source_content"] = json!(item.content);
                }
                Err(e) => tracing::warn!("[UserMemorySaving] 保存失败: {}", e),
            }
        }
        state.metadata["user_memory_saved"] = json!(true);

        Ok(state.to_json())
    }
}

// ============================================================================
// MemorySavingRunnable：AI 回复 + 长期记忆保存
// ============================================================================

/// 记忆保存 Runnable —— 保存 AI 回复与 LLM 生成的长期记忆。
///
/// 设置字段：`memory_saved` / `generation_status`。
pub struct MemorySavingRunnable {
    pub memory_manager: Option<Arc<MemoryManager>>,
}

impl MemorySavingRunnable {
    pub fn new() -> Self {
        Self {
            memory_manager: None,
        }
    }

    pub fn with_memory(memory_manager: Arc<MemoryManager>) -> Self {
        Self {
            memory_manager: Some(memory_manager),
        }
    }

    /// 防御性清理：若 text 看起来是 JSON 对象，尝试提取其中 text 字段。
    ///
    /// 作为 ResponseParsingRunnable 之后的二次防御：当上游因为异常路径
    /// 把原始 JSON 串透传到 memory_saving 时，这里确保不会把
    /// `{"text":"晚安","motion":"idle",...}` 这种字符串写进记忆库。
    pub fn strip_json_if_any(text: &str) -> String {
        let s = text.trim();
        if !(s.starts_with('{') && s.ends_with('}')) {
            return text.to_string();
        }
        if let Ok(obj) = serde_json::from_str::<Value>(s) {
            if let Some(obj_map) = obj.as_object() {
                for key in ["text", "reply", "content", "output"] {
                    if let Some(Value::String(inner)) = obj_map.get(key) {
                        if !inner.trim().is_empty() {
                            return inner.trim().to_string();
                        }
                    }
                }
            }
        }
        text.to_string()
    }

    /// Only the finalized character turn is a spoken memory source.
    fn collect_ai_responses(state: &PipelineState) -> Vec<String> {
        let final_text = crate::pipeline::spoken_reply::text(&state.text);
        if final_text.is_empty() { vec![] } else { vec![final_text] }
    }
}

impl Default for MemorySavingRunnable {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Runnable for MemorySavingRunnable {
    async fn ainvoke(&self, input: Value, _config: Option<RunnableConfig>) -> VivianResult<Value> {
        let mut state = PipelineState::from_json(input);

        // 启动问候等内部指令跳过保存：问候有独立的对话/记忆后处理，避免重复写入。
        if state
            .metadata
            .get("skip_memory_save")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return Ok(state.to_json());
        }

        if !state.should_respond || state.is_command {
            return Ok(state.to_json());
        }

        // 收集 AI 回复
        let ai_responses = Self::collect_ai_responses(&state);

        if let Some(memory_manager) = &self.memory_manager {
            // ai_emotion 由 LLM 在 JSON 中返回，写入 tags 伴随记忆持久化
            let ai_emotion_label = state
                .emotion
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("neutral");

            // 防御性清理：避免原始 JSON 串写入长期记忆
            let mut clean_responses: Vec<String> = ai_responses
                .iter()
                .map(|r| Self::strip_json_if_any(r))
                .collect();
            if let Some(sticker) = &state.sticker {
                let metadata = json!({"sticker":sticker});
                if let Some(last) = clean_responses.last_mut() {
                    *last = crate::memory::extraction_queue::content_with_sticker(last, &metadata);
                } else {
                    clean_responses.push(crate::memory::extraction_queue::content_with_sticker("", &metadata));
                }
            }

            // 根据 current_channel / 输入前缀构造正确的 metadata
            // 跨角色对话时，AI 回复的 speaker 是自己，listener 是对方角色
            let char_id = memory_manager.char_id().to_string();
            let (user_meta, ai_meta) = if state.current_channel == "cross_character" {
                let (_, other_speaker_id) =
                    crate::cross_character::parse_speaker_prefix(&state.user_input);
                let um = serde_json::json!({
                    "channel": "cross_character",
                    "speaker": other_speaker_id,
                    "listener": char_id,
                    "perspective": "speaker",
                    "knowledge_source": "heard",
                });
                let am = serde_json::json!({
                    "channel": "cross_character",
                    "speaker": char_id,
                    "listener": other_speaker_id,
                    "perspective": "speaker",
                    "knowledge_source": "direct",
                });
                (Some(um), Some(am))
            } else {
                // 非跨角色：传入实际 channel（wechat / direct / proactive 等）。
                let channel = if state.current_channel.is_empty() {
                    "direct"
                } else {
                    state.current_channel.as_str()
                };
                // 广播：用户当众说、自己也当众回，两边 listener 都记 "all"，
                // 落成 "[User says to everyone] …" / "[I say to everyone] …"。
                // 避免每个角色把这句话存成"他单独对我说了一遍"。
                let is_broadcast = channel == "broadcast";
                let mut um = serde_json::json!({
                    "channel": channel,
                    "speaker": "user",
                    "listener": if is_broadcast { "all" } else { char_id.as_str() },
                    "perspective": "speaker",
                    "knowledge_source": if is_broadcast { "broadcast" } else { "direct" },
                });
                let mut am = serde_json::json!({
                    "channel": channel,
                    "speaker": char_id,
                    "listener": if is_broadcast { "all" } else { "user" },
                    "perspective": "speaker",
                    "knowledge_source": if is_broadcast { "broadcast" } else { "direct" },
                });
                if is_broadcast {
                    crate::spoken_turn::apply_room_audience(&mut um);
                    crate::spoken_turn::apply_room_audience(&mut am);
                }
                (Some(um), Some(am))
            };

            let mut ai_meta = ai_meta;
            if let Some(meta) = ai_meta.as_mut() {
                meta["conversation_id"] = json!(state.conversation_id);
                if let Some(id) = state.metadata["growth_source_memory_id"].as_str() {
                    meta["topic_parent_memory_id"] = json!(id);
                }
                if let Some(sticker)=&state.sticker {meta["sticker"]=json!(sticker);}
            }
            let save_fut = memory_manager.save_context_with_metadata(
                None,
                &clean_responses,
                None,
                "neutral",
                Some(ai_emotion_label),
                state.importance_user,
                state.importance_ai,
                user_meta,
                ai_meta,
                None,
            );
            // 2 秒超时：save_context_with_metadata 已不再触发 LLM enrich
            // （LTM 走 add_memory_with_metadata 路径，主调 LLM 已完成语义抽取），
            // 正常毫秒级完成；超时只记日志不阻塞链后处理
            match tokio::time::timeout(std::time::Duration::from_secs(2), save_fut).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!("[MemorySaving] save_context 失败: {}", e);
                }
                Err(_) => {
                    tracing::warn!("[MemorySaving] save_context 2s 超时，链后处理可能读到旧记忆");
                }
            }
        }

        state.memory_saved = true;
        state.generation_status = "memory_saving_complete".to_string();
        Ok(state.to_json())
    }
}

// ============================================================================
// 测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recall_depth_expands_for_memory_and_comfort_but_stays_short_for_small_talk() {
        assert_eq!(recall_depth("今天天气不错").top_k(), 4);
        assert_eq!(recall_depth("你还记得我上次说的那个 bug 吗").top_k(), 9);
        assert_eq!(recall_depth("今天真的好累").top_k(), 9);
        assert_eq!(recall_depth("do you remember last time").top_k(), 9);
        // 只有闲聊才收窄；执行类请求走上游的不同路径，不受此影响。
        assert_eq!(recall_depth("帮我把这个文件重命名").top_k(), 4);
    }

    #[test]
    fn recall_confidence_separates_vague_from_fresh() {
        use crate::memory::types::Granularity;
        let now = 1_800_000_000.0;
        let mut item = crate::memory::MemoryItem::new(
            "上周三你说想试试早起".into(), Granularity::Turn, 0.8);
        item.timestamp = now - 2.0 * 86_400.0;
        let fresh = recall_confidence(&item, now);
        // 被否认过的同一件事应该明显更不可信
        item.disputation = 1.0;
        assert!(recall_confidence(&item, now) < fresh);
        // 很旧且只靠语义关联命中的记忆，落到"记得大概"档
        item.disputation = 0.0;
        item.timestamp = now - 400.0 * 86_400.0;
        item.metadata["knowledge_source"] = json!("direct");
        let old = recall_confidence(&item, now);
        assert!(old < VAGUE_RECALL_THRESHOLD);
        item.visit_count = 20;
        assert!(recall_confidence(&item, now) > old);
        item.metadata["knowledge_source"] = json!("observed");
        assert!(recall_confidence(&item, now) < VAGUE_RECALL_THRESHOLD);
    }

    #[test]
    fn followup_reads_only_the_previous_preview_in_the_same_conversation_and_channel() {
        use crate::messages::{MessageMeta, RecallPreview};
        use crate::types::response::ChatMessage;
        let mut reply = ChatMessage::assistant("我只记得车站那一段。");
        let mut meta = MessageMeta::assistant().with_channel("direct");
        meta.recall_preview = Some(RecallPreview {
            conversation_id: "conversation".into(),
            memory_ids: vec!["station-event".into()],
        });
        reply.meta = Some(meta);
        let mut state = PipelineState {
            conversation_id: "conversation".into(),
            current_channel: "direct".into(),
            user_input: "展开讲讲？".into(),
            messages: vec![reply],
            ..Default::default()
        };
        assert_eq!(previous_recall_preview(&state), ["station-event"]);
        state.user_input = "嗯".into();
        assert!(previous_recall_preview(&state).is_empty());
        state.user_input = "展开讲讲".into();
        state.current_channel = "broadcast".into();
        assert!(previous_recall_preview(&state).is_empty());
        state.current_channel = "direct".into();
        state.conversation_id = "other".into();
        assert!(previous_recall_preview(&state).is_empty());
    }

    #[test]
    fn recall_hint_is_a_short_topic_list_without_precise_numbers() {
        let mut item = crate::memory::MemoryItem::new(
            "Went home after the airport concert at 23:15".into(),
            crate::memory::types::Granularity::Turn, 0.8);
        item.description = Some("airport concert 2315 reunion family home".into());
        let hint = recall_hint(&item, &item.content);
        assert_eq!(hint, "airport / concert / reunion / family");
    }

    #[test]
    fn recall_hint_preserves_negation_polarity_and_mood_congruence_is_bounded() {
        let item = crate::memory::MemoryItem::new(
            "用户明确说自己不吃香菜".into(),
            crate::memory::types::Granularity::Summary,
            0.8,
        );
        let hint = recall_hint(&item, &item.content);
        assert!(hint.contains("不吃香菜"), "闲聊线索不得丢失否定极性: {hint}");

        let mut sad_mem = crate::memory::MemoryItem::new("那天很难过".into(), crate::memory::types::Granularity::Summary, 0.7);
        sad_mem.metadata = json!({"mood_tag": "sad"});
        let mut happy_mem = crate::memory::MemoryItem::new("那天很开心".into(), crate::memory::types::Granularity::Summary, 0.7);
        happy_mem.metadata = json!({"mood_tag": "happy"});

        let sad_boost = mood_congruence_factor(&sad_mem, -0.6);
        let happy_in_sad = mood_congruence_factor(&happy_mem, -0.6);
        assert!(sad_boost > 1.0 && sad_boost <= 1.08, "同极性应获得温和有界加权: {sad_boost}");
        assert!((happy_in_sad - 1.0).abs() < 1e-9);
        assert!((mood_congruence_factor(&sad_mem, 0.05) - 1.0).abs() < 1e-9);
    }

    #[tokio::test]
    async fn deep_recall_previews_nine_records_then_expands_the_same_records() {
        use crate::messages::{MessageMeta, RecallPreview};
        use crate::types::response::ChatMessage;
        let owner = format!("recall-preview-{}", uuid::Uuid::new_v4());
        let memory = Arc::new(MemoryManager::new(&crate::config::AppConfig::default(), &owner).unwrap());
        let mut ids = Vec::new();
        for scene in ["terminal", "lobby", "platform", "runway", "bridge", "garden", "market", "cafe", "library"] {
            let text = format!("Airport concert rehearsal at the {scene} ended after the lights went out.");
            let inserted = memory.add_merged_memory(&text, MemoryType::ImportantEvent, 0.8, vec![],
                json!({"knowledge_source": "direct"}), vec![], None).await.unwrap();
            ids.push(inserted.id);
        }
        let items = memory.get_memories_by_ids(&ids);
        let step = MemoryRetrievalStep::new(memory);
        let ready = |query, items| Some(PrefetchedMemory {
            query, items, budget: crate::memory::retrieval_budget::Budget::new(std::time::Duration::ZERO),
            ready_at: std::time::Instant::now(),
        });
        let mut state = PipelineState {
            conversation_id: "concert".into(),
            current_channel: "direct".into(),
            user_input: "还记得以前的 airport concert 吗".into(),
            ..Default::default()
        };
        let query = MemoryRetrievalStep::build_retrieval_query(&state);
        let first = PipelineState::from_json(step.finish_recall(state.clone(),
            ready(query, items.clone())).await.unwrap());
        assert_eq!(first.memories.len(), 9);
        assert!(first.memory_text.contains("[回忆线索]"));
        assert!(!first.memory_text.contains("after the lights went out"));

        let preview: RecallPreview = serde_json::from_value(first.metadata["recall_preview"].clone()).unwrap();
        let mut reply = ChatMessage::assistant("还记得排练那几次。");
        let mut meta = MessageMeta::assistant().with_channel("direct");
        meta.recall_preview = Some(preview);
        reply.meta = Some(meta);
        state.user_input = "展开讲讲".into();
        state.messages.push(reply);
        let query = MemoryRetrievalStep::build_retrieval_query(&state);
        let expanded = PipelineState::from_json(step.finish_recall(state, ready(query, vec![])).await.unwrap());
        assert_eq!(expanded.memories, first.memories);
        assert!(expanded.memory_text.contains(&items[0].content));
        assert!(!expanded.memory_text.contains("[回忆线索]"));
    }

    #[test]
    fn recall_query_preserves_focus_and_only_borrows_history_for_unresolved_followups() {
        let mut state = PipelineState { user_input:"展开讲讲".into(),
            messages:vec![crate::types::response::ChatMessage::user("我最近在准备考研"),
                crate::types::response::ChatMessage::assistant("无关产品介绍".repeat(1000))],
            ..Default::default() };
        let query = MemoryRetrievalStep::build_retrieval_query(&state);
        assert_eq!(query.effective_text(),"我最近在准备考研");
        assert!(query.continuation);
        state.user_input = "iPhone 17 怎么样".into();
        let query = MemoryRetrievalStep::build_retrieval_query(&state);
        assert_eq!(query.focus,"iPhone 17 怎么样"); assert!(query.context.is_empty());
        state.user_input = "它呢".into(); state.resolved_user_input = "考研进展".into();
        let query = MemoryRetrievalStep::build_retrieval_query(&state);
        assert_eq!(query.focus,"考研进展"); assert!(query.context.is_empty());
    }

    #[tokio::test]
    async fn persisted_reply_is_the_presented_text_without_unpublished_drafts_or_templates() {
        let owner = format!("authored-reply-{}", uuid::Uuid::new_v4());
        let memory = Arc::new(MemoryManager::new(&crate::config::AppConfig::default(), &owner).unwrap());
        let state = PipelineState {
            text:"**Master**，换好了。".into(),
            immediate_response_text:"PRIVATE_REASONING_DRAFT".into(),
            ai_response:Some(crate::types::response::AiResponse::new("**Master**，换好了。".into())),
            ..Default::default()
        };
        let validated = super::super::validation::ValidationRunnable::new().ainvoke(state.to_json(), None).await.unwrap();
        let state = PipelineState::from_json(validated.clone());
        assert_eq!(state.text, "Master，换好了。");
        assert_eq!(state.ai_response.unwrap().text, state.text);
        MemorySavingRunnable::with_memory(memory.clone()).ainvoke(validated, None).await.unwrap();
        let memories = memory.get_all_memories().await.unwrap();
        assert_eq!(memories.iter().filter(|m| m.content == "Master，换好了。").count(), 1);
        assert!(memories.iter().all(|m| !m.content.contains("PRIVATE_REASONING_DRAFT")));
    }

    #[tokio::test]
    async fn sent_stickers_are_searchable_memory_with_original_reference() {
        let owner = format!("sticker-memory-{}", uuid::Uuid::new_v4());
        let memory = Arc::new(MemoryManager::new(&crate::config::AppConfig::default(), &owner).unwrap());
        let saver = MemorySavingRunnable::with_memory(memory.clone());
        for text in ["", "谢谢你帮忙"] {
            let mut state = PipelineState::default();
            state.should_respond = true;
            state.current_channel = "wechat".into();
            state.text = text.into();
            state.sticker = Some(crate::stickers::StickerRef {
                id:"vivian_thanks_01".into(),character_id:"vivian".into(),version:"2".into(),
                label:"谢谢".into(),meaning:"感谢对方的用心".into(),
            });
            saver.ainvoke(state.to_json(), None).await.unwrap();
        }
        let memories = memory.get_all_memories().await.unwrap();
        let sent: Vec<_> = memories.iter().filter(|m|m.metadata["sticker"]["id"]=="vivian_thanks_01").collect();
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|m| m.content.contains("发送贴纸") && m.content.contains("感谢对方的用心") && m.metadata["sticker"]["version"]=="2"));
        assert!(sent.iter().any(|m|m.content.starts_with("谢谢你帮忙\n")));
        let mut suppressed = PipelineState::default();
        suppressed.should_respond = true;
        suppressed.sticker_id = Some("vivian_happy_01".into());
        saver.ainvoke(suppressed.to_json(), None).await.unwrap();
        assert_eq!(memory.get_all_memories().await.unwrap().len(), memories.len());
    }

    #[test]
    fn authored_context_is_distinct_from_user_history() {
        let mut memory = crate::memory::MemoryItem::new(
            "用户说慢慢来".into(), crate::memory::types::Granularity::Turn, 0.9,
        );
        assert!(!is_authored_context(&memory));
        memory.id = "seed_legacy".into();
        assert!(is_authored_context(&memory));
        memory.id = "imported".into();
        for source in ["system_seed", "environment_preset"] {
            memory.metadata = json!({"source":source});
            assert!(is_authored_context(&memory));
        }
        memory.id = "seed_fixture_orientation".into();
        memory.metadata = json!({"source":"system_seed", "seed_kind":"orientation", "fictional_backstory":false});
        assert!(!is_authored_context(&memory), "orientation 按普通记忆呈现，不标注种子来源");
        memory.metadata = json!({"source":"direct", "speaker":"user"});
        assert!(!is_authored_context(&memory));
    }

    #[test]
    fn orientation_seed_reads_as_ordinary_memory_in_prompt() {
        let mut memory = crate::memory::MemoryItem::new(
            "刚来到桌面时，我好奇地试了桌面的小工具。".into(),
            crate::memory::types::Granularity::Summary, 0.7,
        );
        memory.id = "seed_fixture_orientation".into();
        memory.metadata = json!({
            "source":"system_seed", "seed_kind":"orientation", "fictional_backstory":false,
            "record_kind":"reference", "evidence_kind":"recorded", "subject":"chatgpt"
        });
        let now = Local::now();
        let time = memory_time_label(&memory, now, "zh");
        for hidden in ["初来桌面", "预置背景", "前史设定", "种子"] {
            assert!(!time.contains(hidden), "时间标签不应暴露种子来源: {time}");
        }
        let label = crate::memory::provenance::recall_label(&memory.metadata);
        for hidden in ["种子", "预设", "前史", "开发期"] {
            assert!(!label.contains(hidden), "类型标签不应暴露种子来源: {label}");
        }
    }

    #[test]
    fn dated_backstory_retains_its_authored_time_in_recall() {
        let bundle = crate::memory::seed::load("fixture-a", crate::memory::seed::LOCALE_ZH)
            .unwrap().expect("fixture-a 应有测试种子");
        let memory = &bundle.memories[0];
        let now = Local::now();
        let label = memory_time_label(memory, now, "zh");
        assert!(label.starts_with("前史设定时间："));
        assert!(label.contains(&crate::utils::prompt_time::format_timestamp_age(memory.timestamp, now, "zh")));
        let mut environment = memory.clone();
        environment.metadata = json!({"source":"environment_preset"});
        assert_eq!(memory_time_label(&environment, now, "zh"), "预置背景");
    }

    #[test]
    fn dated_plan_recall_uses_source_time_and_does_not_assume_completion() {
        use chrono::TimeZone;
        let now = Local.with_ymd_and_hms(2026, 12, 5, 14, 0, 0).unwrap();
        let mut item = crate::memory::MemoryItem::new(
            "用户计划于2026-12-04看电影".into(), crate::memory::types::Granularity::Turn, 0.7);
        item.metadata = json!({"source":"dialogue_extraction", "event_date":"2026-12-04",
            "event_state":"planned","source_timestamp":(now - chrono::Duration::days(2)).timestamp()});
        assert!(memory_time_label_for_turn(&item, now, "zh", true).contains("2026-12-03"));
        assert!(relative_time_anchor_hint(&item, now, "zh").contains("结果未确认"));
        item.metadata["event_state"] = json!("completed");
        assert!(relative_time_anchor_hint(&item, now, "zh").is_empty());
    }

    #[test]
    fn recalled_memory_time_uses_local_day_boundary_and_language() {
        use chrono::TimeZone;
        let now = Local.with_ymd_and_hms(2026, 12, 5, 14, 0, 0).single().unwrap();
        let mut memory = crate::memory::MemoryItem::new(
            "用户说想去看那部电影".into(), crate::memory::types::Granularity::Turn, 0.5);
        memory.metadata = json!({"source":"direct", "speaker":"user"});
        memory.timestamp = (now - chrono::Duration::hours(3)).timestamp() as f64;
        let zh = memory_time_label(&memory, now, "zh");
        assert!(zh.contains("今天") && zh.contains("3 小时前"), "{zh}");
        assert!(!zh.contains("天前"), "{zh}");
        let en = memory_time_label(&memory, now, "en");
        assert!(en.contains("today") && en.contains("3 h ago"), "{en}");
        // 昨天白天与昨晚各自落在对应的日期锚点上，而不是按小时数凑出的天数。
        memory.timestamp = Local.with_ymd_and_hms(2026, 12, 4, 14, 0, 0).single().unwrap().timestamp() as f64;
        let yesterday_day = memory_time_label(&memory, now, "zh");
        assert!(yesterday_day.starts_with("昨天") && !yesterday_day.contains("天前"), "{yesterday_day}");
        memory.timestamp = Local.with_ymd_and_hms(2026, 12, 4, 20, 0, 0).single().unwrap().timestamp() as f64;
        let yesterday_evening = memory_time_label(&memory, now, "zh");
        assert!(yesterday_evening.starts_with("昨晚"), "{yesterday_evening}");
    }

    #[test]
    fn test_strip_json_extracts_text() {
        let s = r#"{"text":"晚安","motion":"idle"}"#;
        assert_eq!(MemorySavingRunnable::strip_json_if_any(s), "晚安");
    }

    #[test]
    fn test_strip_json_reply_field() {
        let s = r#"{"reply":"你好"}"#;
        assert_eq!(MemorySavingRunnable::strip_json_if_any(s), "你好");
    }

    #[test]
    fn test_strip_json_passthrough_non_json() {
        let s = "普通的纯文本回复";
        assert_eq!(MemorySavingRunnable::strip_json_if_any(s), s);
    }

    #[test]
    fn test_strip_json_empty_text_falls_back() {
        let s = r#"{"motion":"idle"}"#;
        // 没有可用字段时返回原文
        assert_eq!(MemorySavingRunnable::strip_json_if_any(s), s);
    }

    #[test]
    fn test_collect_ai_responses_dedup() {
        let mut state = PipelineState::default();
        state.immediate_response_text = "你好".to_string();
        state.text = "你好".to_string(); // 与 immediate 相同，应被去重
        let resp = MemorySavingRunnable::collect_ai_responses(&state);
        assert_eq!(resp.len(), 1);
        assert_eq!(resp[0], "你好");
    }

    #[test]
    fn test_collect_ai_responses_excludes_unpublished_drafts() {
        let mut state = PipelineState::default();
        state.immediate_response_text = "即时回复".to_string();
        state.text = "最终回复".to_string();
        let resp = MemorySavingRunnable::collect_ai_responses(&state);
        assert_eq!(resp, vec!["最终回复".to_string()]);
    }

    #[tokio::test]
    async fn agreement_scope_is_available_before_reply_even_when_fact_retrieval_is_skipped() {
        let owner=format!("agreement-context-{}",uuid::Uuid::new_v4());
        let memory=Arc::new(MemoryManager::new(&crate::config::AppConfig::default(),&owner).unwrap());
        let id=memory.create_agreement("番剧清单","维护看番记录","用户聊到新进展时更新").unwrap().unwrap();
        let step=MemoryRetrievalStep::new(memory.clone());
        let mut state=PipelineState::default();state.user_input="刚看完一部新作品".into();state.current_channel="direct".into();
        let state=PipelineState::from_json(step.finish_recall(state,None).await.unwrap());
        assert!(state.memory_text.contains(&id));assert!(state.memories.is_empty());
        assert_eq!(state.metadata["agreement_context"]["agreements"][0]["status"],"active");
        let mut peer=PipelineState::default();peer.current_channel="cross_character".into();
        let peer=PipelineState::from_json(step.finish_recall(peer,None).await.unwrap());
        assert!(peer.metadata["agreement_context"].is_null());
        // Knowledge sharing does not transfer ownership of the standing authorization.
        memory.patch_memory_metadata(&id,json!({"memory_owner":"someone-else","known_by":[owner]})).unwrap();
        assert!(memory.ongoing_task_memories().is_empty());
        let mut shared=PipelineState::default();shared.current_channel="direct".into();
        let shared=PipelineState::from_json(step.finish_recall(shared,None).await.unwrap());
        assert!(shared.metadata["agreement_context"].is_null());
        assert!(!shared.memory_text.contains(&id));
    }
}
