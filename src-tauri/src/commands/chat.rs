//! 聊天命令 - 消息发送、流式响应与生成控制

use std::sync::Arc;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::Timelike;
use serde_json::json;
use tauri::{Emitter, Manager, State};

use crate::commands::chat_stream_policy as stream_policy;
use crate::utils::text_file::{classify_file_extension, read_text_with_encoding_detection};
use crate::error::VivianResult;
use crate::memory::types::MemoryType;
use crate::resilience::classify_llm_error_from_str;
use crate::state::AppState;
use crate::types::response::{AiResponse, MessageImage};

fn err_str(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// 把 resilience 的错误分类转换成零依赖的策略标签，让映射表可以在 mini-crate 里
// 被真实执行（新增枚举变体时这里的穷尽匹配会编译失败，不会静默漏掉）。
impl From<&crate::resilience::LlmErrorKind> for stream_policy::ErrorKind {
    fn from(kind: &crate::resilience::LlmErrorKind) -> Self {
        use crate::resilience::LlmErrorKind as K;
        match kind {
            K::InvalidApiKey => Self::InvalidApiKey,
            K::InsufficientBalance => Self::InsufficientBalance,
            K::QuotaExceeded => Self::QuotaExceeded,
            K::RateLimited => Self::RateLimited,
            K::ModelNotFound => Self::ModelNotFound,
            K::ContextLengthExceeded => Self::ContextLengthExceeded,
            K::ContentPolicy => Self::ContentPolicy,
            K::ServerError => Self::ServerError,
            K::Overloaded => Self::Overloaded,
            K::Timeout => Self::Timeout,
            K::NetworkError => Self::NetworkError,
            K::BadRequest => Self::BadRequest,
            K::BudgetExhausted => Self::BudgetExhausted,
            K::RegionNotSupported => Self::RegionNotSupported,
            K::PermissionDenied => Self::PermissionDenied,
            K::CircuitBreakerOpen => Self::CircuitBreakerOpen,
            K::Unknown => Self::Unknown,
        }
    }
}

use crate::chat_delivery::emit_channel_activity;

/// 记录一条 chat 链路的旁观记忆，元数据骨架见 [`crate::memory::observer`]。
async fn record_bystander_turn(
    memory: &crate::memory::MemoryManager,
    observer_id: &str,
    content: &str,
    channel: &str,
    speaker: &str,
    listener: &str,
    source: Option<&(String, f64)>,
    importance: f64,
    log_label: &str,
) {
    crate::memory::observer::record(
        memory,
        content,
        crate::memory::observer::ObservedTurn {
            channel,
            speaker,
            listener,
            observer_id,
            source: source.map(|(id, timestamp)| (id.as_str(), *timestamp)),
            importance,
            extra_tags: &[],
            log_label,
        },
    )
    .await;
}

use crate::brain::user_turn::{begin, cancel_close, finish_conversation_round, ingest_user_content};

/// 等待角色 `think_lock` 的上限。
///
/// 正常排队只需要等待「前一个请求的 think 时长」（典型 3–30s，含工具调用可能更久）。
/// 超过该上限说明持锁方已经卡死（例如在持有 Mind / 记忆锁时死锁），此时**必须放弃等待
/// 并回一个终态事件**：无超时的 `lock().await` 会让本次请求永久挂起，既不回包也不报错，
/// 前端会一直停在「思考中」，而且之后所有消息都会被静默吞掉。
const THINK_LOCK_WAIT: Duration = Duration::from_secs(90);

/// 校验主 LLM API 是否已配置
///
/// 主 LLM API（`config.ai` 的 api_key / endpoint / model）是必须配置的；
/// 未配置时返回 false，调用方应发送 `chat:config_error` 事件并终止流程。
fn main_api_configured(state: &AppState) -> bool {
    if let Some(router) = state.model_router.read().as_ref() {
        return router.has_main_provider();
    }
    false
}

/// 查询主 LLM API 是否已配置（前端启动门控与配置引导用）
#[tauri::command]
pub fn is_main_api_configured(state: State<'_, Arc<AppState>>) -> bool {
    main_api_configured(&state)
}

/// 发送消息并获取完整响应
#[tauri::command]
pub async fn send_message(
    state: State<'_, Arc<AppState>>,
    message: String,
    character_id: Option<String>,
    app: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    let char_id = character_id
        .clone()
        .unwrap_or_else(|| state.active_character_id.read().clone());

    if message.trim().is_empty() {
        return Err("消息不能为空".to_string());
    }

    if !state.is_initialized() {
        return Err("智能体正在初始化，请稍候...".to_string());
    }

    let _foreground = state.session_coordinator.background_priority().enter();

    // 主 LLM API 必须配置，否则发 `chat:config_error` 并终止
    if !main_api_configured(&state) {
        let _ = app.emit(
            "chat:config_error",
            json!({ "reason": "no_main_api", "character_id": &char_id }),
        );
        return Err("MAIN_API_NOT_CONFIGURED".to_string());
    }

    let instance = state.get_character(character_id.as_deref())?;
    let brain = instance.brain.clone();
    emit_channel_activity(&app, &char_id, "wechat");
    cancel_close(&char_id);

    let pending_input = state.session_coordinator.signal_user_input(&char_id);
    state.interrupt_companion_execution(&char_id);

    // 串行化 brain.think，与流式路径共用 brain_lock。
    // 等待必须有上限：持锁方一旦卡死，无超时的 lock().await 会让本请求永久挂起。
    let _brain_lock = instance.think_lock.clone();
    let _brain_guard = match tokio::time::timeout(THINK_LOCK_WAIT, _brain_lock.lock()).await {
        Ok(guard) => guard,
        Err(_) => {
            tracing::warn!(
                "[Chat:{}] think_lock 等待超过 {}s，放弃本次请求（持锁方疑似卡死）",
                char_id,
                THINK_LOCK_WAIT.as_secs()
            );
            let _ = app.emit(
                "chat:error",
                json!({
                    "error": "上一个请求长时间未结束，本次消息已放弃。请重试；若反复出现请重启应用。",
                    "character_id": &char_id,
                }),
            );
            return Err("THINK_LOCK_TIMEOUT".to_string());
        }
    };
    state.ensure_current_character(&instance)?;
    state.reset_generation_cancel(&char_id);

    let _route_fallback_guard = state.enter_route_fallback_scope(&char_id);

    // ── 会话生命周期：获取或创建 User↔Agent 会话 ──
    let channel_guard = state.session_coordinator.enter_channel(&brain.dialogue, "wechat");
    let (conv, _session_guard) = begin(&state, &brain, &char_id, "wechat", &message);
    pending_input.admitted();

    // ── World Model：从用户消息抽取预期回归时间 ──
    brain.world_state.ingest_dialogue(&message);
    // 获取焦点租约：think 期间屏蔽其他角色的主动打断
    let _focus_lease = crate::proactive::focus::FOCUS.acquire(&char_id);
    let result: VivianResult<AiResponse> = brain.think(&message, false).await;
    drop(_focus_lease);
    drop(_route_fallback_guard);

    finish_conversation_round(&state, &brain, instance.think_lock.clone(), &char_id, &conv.id, &message, &result);
    drop(channel_guard);
    drop(_session_guard);

    drop(_brain_guard);

    let response = result.map_err(err_str)?;
    // 递增人格卡片轮次计数器（驱动冷却机制）
    brain.persona.tick_card_turn();
    serde_json::to_value(&response).map_err(err_str)
}

/// 词元匹配：ASCII 词按词边界匹配（避免 "banana" 误命中 "nana"），非 ASCII 按子串匹配
fn token_matched(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() {
        return false;
    }
    if !needle.chars().all(|c| c.is_ascii_alphanumeric()) {
        return haystack.contains(needle);
    }
    let hay_lower = haystack.to_lowercase();
    let needle_lower = needle.to_lowercase();
    let n_len = needle_lower.len();
    let mut start = 0;
    while let Some(pos) = hay_lower[start..].find(&needle_lower) {
        let abs = start + pos;
        let end = abs + n_len;
        let before_ok = hay_lower[..abs]
            .chars()
            .next_back()
            .map_or(true, |c| !c.is_alphanumeric());
        let after_ok = hay_lower[end..]
            .chars()
            .next()
            .map_or(true, |c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = end;
    }
    false
}

/// 群聊点名扫描：消息中出现某在线角色的名字或 ID 即视为点名该角色。
/// 返回 (当前角色是否被点名, 其他在线角色是否被点名)。
fn scan_group_addressing(state: &Arc<AppState>, self_id: &str, message: &str) -> (bool, bool) {
    let chars = state.characters.read();
    let mut self_named = false;
    let mut other_named = false;
    for (id, inst) in chars.iter() {
        if !*inst.online.read() {
            continue;
        }
        let named = token_matched(message, &inst.name) || token_matched(message, id);
        if named {
            if id == self_id {
                self_named = true;
            } else {
                other_named = true;
            }
        }
    }
    (self_named, other_named)
}

/// 流式发送消息，通过事件推送响应片段
///
/// `stream_id` 由前端生成，贯穿全链路，用于在多消息并发场景下区分
/// 不同请求的流式输出。后端通过 `brain_lock` 串行化 `brain.think` 调用，
/// 多条消息按发送顺序排队执行，但流式事件通过 `stream_id` 路由到各自气泡。
#[tauri::command]
pub async fn send_message_stream(
    state: State<'_, Arc<AppState>>,
    window: tauri::WebviewWindow,
    message: String,
    stream_id: String,
    character_id: Option<String>,
    channel: Option<String>,
    whisper: Option<bool>,
    file_metadata: Option<serde_json::Value>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    if channel.as_deref().and_then(crate::sns_store::group_id).is_some(){return Err("请从群聊界面发送消息".into());}
    if channel.as_deref() == Some("broadcast") || (channel.as_deref() == Some("direct") && !whisper.unwrap_or(false)) {
        let result = Box::pin(send_spoken_turn(state.inner(), &app, message, file_metadata, None)).await;
        let _ = app.emit("chat:yielded", json!({"stream_id":stream_id,"character_id":character_id,"channel":channel}));
        return result.map(|_| ());
    }
    let target = character_id.clone().unwrap_or_else(|| state.active_character_id.read().clone());
    if crate::chat_partner::get(&target).is_some() {
        crate::chat_partner_policy::validate_origin(window.label(), channel.as_deref().unwrap_or("wechat"))?;
        if whisper.unwrap_or(false) {
            return Err("聊天专属角色不支持桌宠悄悄话".into());
        }
    }
    crate::voice_diagnostics::scope_chat(stream_id.clone(),
        send_message_stream_impl(state.inner(), message, stream_id, character_id, channel, whisper, file_metadata, app, None, None)).await.map(|_| ())
}

#[derive(Clone, serde::Serialize)]
pub struct SpokenReply {
    pub character_id: String,
    pub reply: String,
    pub expression: String,
    /// 动作名（可播放的帧序列键）。手机端据此播预烤动图，桌面端忽略。
    pub motion: String,
}

#[tauri::command]
pub async fn send_spoken_message(
    state: State<'_, Arc<AppState>>, app: tauri::AppHandle, message: String,
    file_metadata: Option<serde_json::Value>,
) -> Result<Vec<SpokenReply>, String> {
    let result = Box::pin(send_spoken_turn(state.inner(), &app, message, file_metadata, None)).await;
    if let Err(error) = &result {
        let _ = app.emit("toast:show", json!({"message":error,"type":"error","duration":8000,"key":uuid::Uuid::new_v4().to_string()}));
    }
    result
}

pub(crate) fn room_pets(state: &AppState) -> Vec<String> {
    let mut ids: Vec<_> = state.characters.read().iter()
        .filter(|(_, character)| *character.online.read() && character.brain.presence.current().is_in_presence())
        .map(|(id, _)| id.clone()).collect();
    ids.sort();
    ids
}

fn present_listeners(state: &AppState) -> Vec<String> {
    let mut ids = room_pets(state);
    // Rotate the fallback listener, rather than making one character always answer.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    if !ids.is_empty() {
        let offset = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % ids.len();
        ids.rotate_left(offset);
    }
    ids
}

use crate::pipeline::steps::fast_semantic_step::{SpokenAnalysis, SpeakerQuery};
use crate::emotion::FastSemanticAnalyzer;

struct PreviousDiscussion {
    analyzer: std::sync::Weak<FastSemanticAnalyzer>,
    speakers: Vec<String>,
    questioner: Option<usize>,
    ready: tokio::sync::oneshot::Receiver<Vec<Vec<f32>>>,
    created: std::time::Instant,
}

// One public room, one subsequent turn. Never retain reply text here. The
// revision also prevents an interrupted response from replacing a newer one.
static LAST_DISCUSSION: parking_lot::Mutex<(u64, Option<PreviousDiscussion>)> =
    parking_lot::Mutex::new((0, None));

pub(crate) fn clear_spoken_turn_state() {
    let mut slot = LAST_DISCUSSION.lock();
    slot.0 = slot.0.wrapping_add(1);
    slot.1 = None;
    crate::spoken_turn::clear_desktop_speech();
}

impl PreviousDiscussion {
    fn prepare(replies: &[SpokenReply], analyzer: &Arc<FastSemanticAnalyzer>) -> Self {
        let speakers = replies.iter().map(|r| r.character_id.clone()).collect();
        let mut asking = replies.iter().enumerate().filter(|(_, r)| r.reply.trim_end().ends_with(['?', '？']));
        let questioner = asking.next().map(|(i, _)| i).filter(|_| asking.next().is_none());
        let texts: Vec<String> = replies.iter().map(|r| r.reply.chars().take(512).collect()).collect();
        let (send, ready) = tokio::sync::oneshot::channel();
        let worker = analyzer.clone();
        tokio::task::spawn_blocking(move || {
            if !send.is_closed() {
                if let Some(vectors) = worker.embed_public_replies(&texts) { let _ = send.send(vectors); }
            }
        });
        Self { analyzer: Arc::downgrade(analyzer), speakers, questioner, ready, created: std::time::Instant::now() }
    }

    async fn select(self, message: &str, query: SpeakerQuery) -> Option<String> {
        if crate::spoken_turn::short_answer(message) {
            return self.questioner.map(|i| self.speakers[i].clone());
        }
        // Count room preparation against the same deadline. Timing out only
        // drops the vector receiver, never the shared perception job.
        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout_at(query.started + query.budget,
            async { tokio::try_join!(self.ready, query.vector) }).await;
        tracing::info!(budget_ms = query.budget.as_millis() as u64,
            wait_ms = started.elapsed().as_millis() as u64, timeout = outcome.is_err(),
            ready = matches!(&outcome, Ok(Ok(_))), "[SpokenTurn] follow-up vectors");
        let (vectors, input) = outcome.ok()?.ok()?;
        let scores = vectors.iter().map(|v| crate::memory::cosine_similarity(v, &input)).collect::<Vec<_>>();
        let index = crate::spoken_turn::topic_winner(&scores)?;
        tracing::info!(speaker = %self.speakers[index], score = scores[index], "[SpokenTurn] semantic follow-up");
        Some(self.speakers[index].clone())
    }
}

async fn plan_spoken_turn(state: &AppState, listeners: &[String], message: &str, visual_evidence: Option<&str>, utterance_id: &str,
    previous: Option<PreviousDiscussion>, query: Option<SpeakerQuery>) -> crate::spoken_turn::Plan {
    use crate::providers::base::{LLMRequest, ProviderCallOptions, RequestBudget};
    use crate::spoken_turn::Plan;
    use crate::types::response::ChatMessage;

    let (mut roster, room): (Vec<_>, Vec<_>) = {
        let characters = state.characters.read();
        let mut roster = Vec::new();
        let mut room = Vec::new();
        for (id, pet) in characters.iter() {
            let present = listeners.contains(id);
            roster.push(json!({"id":id,"name":pet.name,"present":present}));
            if present { room.push(pet.brain.clone()); }
        }
        (roster, room)
    };
    let latest = room.iter().filter_map(|brain| {
        brain.dialogue.last_public_speaker().map(|(time, speaker)| (time, speaker, brain))
    }).max_by_key(|(time, _, _)| *time);
    let now_ms = chrono::Local::now().timestamp_millis();
    let desktop_latest = crate::spoken_turn::latest_desktop_speech(
        listeners, now_ms, crate::spoken_turn::DESKTOP_SPEECH_FRESHNESS_MS,
    );
    let (previous_speaker_owned, previous_ts_ms, recent_bubble) =
        crate::spoken_turn::latest_room_speaker(
            latest.as_ref().map(|(time, speaker, _)| (*time, speaker.clone())),
            desktop_latest,
        );
    let previous_speaker = previous_speaker_owned.as_deref();
    let has_active_host_task = room.iter().any(|brain| {
        brain.chat_chain.as_ref().and_then(|chain| chain.public_task_summary()).is_some()
    });
    let fresh_previous = crate::spoken_turn::fresh_followup_speaker(
        previous_speaker, previous_ts_ms, now_ms, has_active_host_task,
    );
    use crate::spoken_turn::LocalRoute;
    let (is_divide, prefer_other_on_fallback) = match Plan::local_route(message, &roster, listeners, fresh_previous) {
        LocalRoute::Fixed(plan) => {
            tracing::info!(utterance_id, ?fresh_previous, "[SpokenTurn] local fixed");
            return plan;
        }
        LocalRoute::FollowUp => {
            let matched = match (previous, query) {
                (Some(turn), Some(job))
                    if recent_bubble.is_none()
                        && fresh_previous.is_some_and(|id| turn.speakers.iter().any(|s| s == id)) =>
                    turn.select(message, job).await,
                _ => None,
            };
            let target = matched.as_deref().or(fresh_previous);
            tracing::info!(
                utterance_id,
                ?target,
                bubble_speaker = recent_bubble.as_ref().map(|b| b.character_id.as_str()),
                "[SpokenTurn] local follow-up"
            );
            return Plan::fallback(listeners, target);
        }
        LocalRoute::ResolveSpeaker { prefer_other_on_fallback } => (false, prefer_other_on_fallback),
        LocalRoute::Divide => (true, false),
    };
    let remote_fallback = || {
        if is_divide {
            Plan::clarify(listeners, previous_speaker)
        } else if prefer_other_on_fallback {
            Plan::fallback_other(listeners, previous_speaker)
        } else {
            Plan::fallback(listeners, fresh_previous)
        }
    };
    let Some(router) = state.model_router.read().clone() else {
        tracing::warn!(utterance_id, ?listeners, is_divide, reason = "no_router", "[SpokenTurn] assignment fallback");
        return remote_fallback();
    };
    {
        let characters = state.characters.read();
        for entry in &mut roster {
            let Some(id) = entry["id"].as_str() else { continue; };
            let Some(pet) = characters.get(id) else { continue; };
            if let Ok(appearance) = pet.brain.persona.get_section_definition("appearance") {
                let compact = crate::utils::truncate_chars(appearance.trim(), 120);
                if !compact.is_empty() {
                    entry["appearance"] = json!(compact);
                }
            }
        }
    }
    let history = latest.as_ref().map(|(_, _, brain)| *brain).or_else(|| room.first())
        .map(|brain| brain.dialogue.get_history_filtered_by_channel(Some("broadcast"))).unwrap_or_default();
    let speaker = |entry: &ChatMessage| entry.meta.as_ref().and_then(|meta| meta.communication.as_ref())
        .and_then(|meta| meta.speaker.clone());
    let mut history: Vec<_> = history.iter().rev()
        .filter(|entry| matches!(entry.role.as_str(), "user" | "assistant") && entry.tool_calls.is_none())
        .take(6).map(|entry| json!({
            "role":entry.role,
            "speaker":speaker(entry),
            "text":crate::utils::truncate_chars(&entry.content, 480),
        })).collect();
    history.reverse();
    if let Some(bubble) = &recent_bubble {
        history.push(json!({
            "role": "assistant",
            "speaker": bubble.character_id,
            "text": bubble.text,
            "source": "desktop_bubble",
        }));
    }
    let host_tasks: Vec<_> = room.iter().filter_map(|brain| {
        let chain = brain.chat_chain.as_ref()?;
        Some(json!({"actor":brain.char_id,"task":chain.public_task_summary()?}))
    }).collect();
    let evidence = json!({"roster":roster,"previous_speaker":previous_speaker,"public_conversation":history,"host_tasks":host_tasks,
        "latest_human_utterance":message,"visual_evidence":visual_evidence.map(|text| crate::utils::truncate_chars(text, 1000))});
    let request = LLMRequest::new("simple_judge", vec![
        ChatMessage::system(include_str!("../../prompts/execution/spoken-assignment.en.md")),
        ChatMessage::user(evidence.to_string()),
    ]).with_usage_tag("spoken_assignment").without_framework_instructions().with_reasoning(false)
        .with_temperature(0.0).with_max_tokens(1000).with_json_schema(json!({
            "type":"object","additionalProperties":false,
            "properties":{
                "mode":{"type":"string","enum":["chat","discussion","roundtable","one","guide","clarify","assigned","everyone"]},
                "speakers":{"type":"array","items":{"type":"string"}},
                "assignments":{"type":"array","items":{
                    "type":"object","additionalProperties":false,
                    "properties":{"actor":{"type":["string","null"]},"task":{"type":"string"},
                        "continues_task":{"type":"boolean"},"repeat_launches":{"type":"boolean"}},
                    "required":["actor","task","continues_task","repeat_launches"]
                }}
            },"required":["mode","speakers","assignments"]
        }));
    let budget = Arc::new(RequestBudget::new(Duration::from_secs(8), 2));
    let result = tokio::time::timeout_at(budget.deadline(), router.scope_call_options(
        ProviderCallOptions { request_budget: Some(budget), ..Default::default() }, router.generate(request)
    )).await;
    let plan = result.map_err(|_| "timeout")
        .and_then(|response| response.map_err(|_| "provider_error"))
        .and_then(|text| crate::brain::json_parser::JsonParser::parse_single(&text).map_err(|_| "invalid_json"))
        .and_then(|value| {
            let plan = Plan::from_judgment(&value, listeners, previous_speaker)
                .ok_or("invalid_plan")?;
            // Keep task text and conversation content out of routing diagnostics.
            let actors: Vec<_> = value["assignments"].as_array().into_iter().flatten()
                .map(|assignment| assignment["actor"].as_str()).collect();
            tracing::info!(utterance_id, ?listeners, ?previous_speaker, is_divide, mode = %value["mode"],
                speakers = %value["speakers"], ?actors, "[SpokenTurn] model judgment");
            Ok(plan)
        });
    plan.unwrap_or_else(|reason| {
        tracing::warn!(utterance_id, ?listeners, ?previous_speaker, is_divide, reason, "[SpokenTurn] assignment fallback");
        remote_fallback()
    })
}

fn remember_public_input(state: &AppState, id: &str, user_id: &str, message: &str,
    timestamp: chrono::DateTime<chrono::Local>, observer: bool, attachment: Option<&serde_json::Value>, room: &[String]) {
    if let Ok(character) = state.get_character(Some(id)) {
        let mut input = crate::types::response::ChatMessage::user(message);
        input.timestamp = Some(timestamp);
        input.meta = Some(crate::messages::MessageMeta::user().with_channel("broadcast"));
        let mut metadata = json!({
            "utterance_id":user_id,"channel":"broadcast","speaker":"user","listener":"all",
            "perspective":if observer { "observer" } else { "speaker" },"knowledge_source":"broadcast",
        });
        crate::spoken_turn::merge_attachment(&mut metadata, attachment);
        crate::spoken_turn::set_room_audience(&mut metadata, room);
        character.brain.dialogue.add_message_with_metadata(input, metadata);
    }
}

pub(crate) async fn send_spoken_turn(
    state: &Arc<AppState>, app: &tauri::AppHandle, message: String,
    file_metadata: Option<serde_json::Value>, visual_evidence: Option<&str>,
) -> Result<Vec<SpokenReply>, String> {
    if message.trim().is_empty() { return Err("消息不能为空".into()); }
    if !state.is_initialized() { return Err("智能体正在初始化，请稍候...".into()); }
    if crate::companion_quiet::active() { return Err("勿扰模式下已暂停发言，请先关闭勿扰".into()); }
    if !main_api_configured(state) {
        let _ = app.emit("chat:config_error", json!({"reason":"no_main_api","channel":"broadcast"}));
        return Err("主 LLM API 未配置".into());
    }
    let received_ms = crate::voice_diagnostics::now_ms();
    let listeners = present_listeners(state);
    if listeners.is_empty() { return Err("当前没有在场角色，可以通过微信留言".into()); }
    use crate::pipeline::steps::fast_semantic_step::SPOKEN_ANALYSIS;
    let started = std::time::Instant::now();
    let plain_text = file_metadata.is_none() && visual_evidence.is_none();
    // Never speculate across different embedding configurations or send to extra providers.
    let shared = (plain_text || listeners.len() > 1).then(|| {
        let characters = state.characters.read();
        let shared = characters.get(&listeners[0])?.brain.fast_semantic.clone()?;
        for id in &listeners[1..] {
            if !Arc::ptr_eq(&shared, characters.get(id)?.brain.fast_semantic.as_ref()?) {
                return None;
            }
        }
        Some(shared)
    }).flatten();
    let (analysis, query) = shared.as_ref().filter(|_| plain_text)
        .and_then(|a| SpokenAnalysis::start(a.clone(), &message)).unzip();
    if visual_evidence.is_none() {
        for id in &listeners {
            emit_channel_activity(app, id, "broadcast");
        }
    }
    let _foreground = state.session_coordinator.background_priority().enter();
    let user_id = uuid::Uuid::new_v4().to_string();
    let timestamp = chrono::Local::now();
    let timestamp_text = timestamp.to_rfc3339();
    for id in &listeners {
        let _ = app.emit("chat:user_message", json!({"content":message,"timestamp":timestamp_text,"character_id":id,"channel":"broadcast"}));
    }
    let (revision, previous) = {
        let mut slot = LAST_DISCUSSION.lock();
        slot.0 = slot.0.wrapping_add(1);
        (slot.0, slot.1.take())
    };
    let previous = previous.filter(|p| p.created.elapsed() < Duration::from_secs(300)
        && p.speakers.iter().all(|id| listeners.contains(id))
        && shared.as_ref().is_some_and(|a| p.analyzer.ptr_eq(&Arc::downgrade(a))));
    crate::desktop_guide::dismiss(app, None);
    let plan = plan_spoken_turn(state, &listeners, &message, visual_evidence, &user_id, previous, query).await;
    let is_clarify_or_guide = matches!(
        &plan,
        crate::spoken_turn::Plan::Assigned(items)
            if items.iter().any(|(_, role)| matches!(
                role,
                crate::spoken_turn::Role::Clarify { .. } | crate::spoken_turn::Role::Guide { .. }
            ))
    );
    tracing::info!(utterance_id = user_id, responders = ?listeners.iter().filter(|id| plan.responds(id)).collect::<Vec<_>>(),
        assignment_ms = started.elapsed().as_millis() as u64, semantic_started = analysis.is_some(),
        conversation = matches!(plan, crate::spoken_turn::Plan::Conversation { .. }), "[SpokenTurn] dispatched");
    for id in &listeners {
        if !plan.responds(id) {
            remember_public_input(state, id, &user_id, &message, timestamp, true, file_metadata.as_ref(), &listeners);
        }
    }
    let heard_replies = parking_lot::Mutex::new(Vec::new());
    let dispatch = crate::spoken_turn::dispatch(plan, |id, required, role| {
        let guiding = matches!(role, crate::spoken_turn::Role::Guide { .. });
        let context = crate::spoken_turn::Context::new(user_id.clone(), id.clone(),
            uuid::Uuid::new_v4().to_string(), required, heard_replies.lock().clone(), role)
            .with_input(timestamp.timestamp_millis(), file_metadata.clone()).with_room(listeners.clone());
        let room = &listeners;
        let message = message.clone();
        let metadata = file_metadata.clone();
        let heard_replies = &heard_replies;
        async move {
            let sid = context.reply_id.clone();
            let user_id = context.user_id.clone();
            let generation = match state.generations.queue(&id, &sid) {
                Ok(generation) => generation,
                Err(error) => return (sid, Err(error)),
            };
            let _ = app.emit("chat:start", json!({"message":message,"stream_id":sid,"character_id":id,"channel":"broadcast","source":"spoken"}));
            tracing::info!(utterance_id = %user_id, stream_id = %sid, character = %id, "[SpokenTurn] response started");
            let response = crate::spoken_turn::CURRENT.scope(context,
                crate::voice_diagnostics::scope_chat_since(sid.clone(), received_ms, Box::pin(send_message_stream_impl(
                    state, message.clone(), sid.clone(), Some(id.clone()), Some("broadcast".into()), None, metadata.clone(), app.clone(), visual_evidence, Some(generation))))
            );
            let result = if guiding {
                crate::desktop_native::GUIDE_TURN.scope((), response).await
            } else { response.await };
            if let Err(error) = &result {
                let _ = app.emit("chat:error", json!({"error":error,"stream_id":sid,"character_id":id,"channel":"broadcast"}));
            }
            // Keep the input even if a responder went silent. The shared ID
            // deduplicates it when the normal chain already recorded this turn.
            remember_public_input(state, &id, &user_id, &message, timestamp, false, metadata.as_ref(), room);
            if let Ok(Some(response)) = &result {
                if !response.text.trim().is_empty() { heard_replies.lock().push((id, response.text.clone())); }
            }
            (sid, result)
        }
    }, |(_, result)| matches!(result, Ok(Some(response)) if !response.text.trim().is_empty()));
    let results = SPOKEN_ANALYSIS.scope(analysis, dispatch).await;

    let mut replies = Vec::new();
    let mut last_error = None;
    for (speaker, (reply_id, result)) in results {
        match result {
            Ok(Some(response)) if !response.text.trim().is_empty() => {
                // Everyone hears public replies too, including listeners who stayed silent.
                // Reuse the original reply identity instead of inventing another utterance.
                let source = state.get_character(Some(&speaker)).ok().and_then(|character|
                    character.brain.dialogue.get_all_history().ok()).and_then(|history|
                    history.into_iter().rev().find(|entry| entry.id == reply_id || entry.id == format!("{reply_id}-fallback")));
                if let Some(source) = source {
                    for listener in &listeners {
                        if listener == &speaker { continue; }
                        if let Ok(character) = state.get_character(Some(listener)) {
                            let mut heard = crate::types::response::ChatMessage::assistant(&response.text);
                            heard.timestamp = chrono::DateTime::from_timestamp_millis((source.timestamp * 1000.0) as i64)
                                .map(|time| time.with_timezone(&chrono::Local));
                            heard.meta = Some(crate::messages::MessageMeta::assistant().with_channel("broadcast"));
                            let mut metadata = json!({
                                "utterance_id":source.id,"channel":"broadcast","venue":"broadcast","speaker":speaker,"listener":"all",
                                "perspective":"observer","knowledge_source":"broadcast",
                            });
                            if let Some(sticker) = source.metadata.get("sticker") { metadata["sticker"] = sticker.clone(); }
                            crate::spoken_turn::set_room_audience(&mut metadata, &listeners);
                            character.brain.dialogue.add_message_with_metadata(heard, metadata);
                        }
                    }
                }
                replies.push(SpokenReply { character_id: speaker, reply: response.text, expression: response.expression, motion: response.motion });
            }
            Err(error) => last_error = Some(error),
            _ => {}
        }
    }
    if replies.is_empty() { return Err(last_error.unwrap_or_else(|| "本轮未能生成回复，请重试".into())); }

    // 沉默在场同伴持续收听：把刚听到的公开回合同步进其工作记忆并温和触发内心想法更新，
    // 即使本轮不插嘴，大脑也实时掌握房间里刚刚聊过什么。
    let silent_listeners: Vec<String> = listeners
        .iter()
        .filter(|id| !replies.iter().any(|r| &r.character_id == *id))
        .cloned()
        .collect();
    if !silent_listeners.is_empty() {
        let display_names = character_display_names(state);
        let user_snippet = crate::utils::truncate_chars(message.trim(), 24);
        for listener_id in &silent_listeners {
            if let Ok(character) = state.get_character(Some(listener_id)) {
                for reply in &replies {
                    let speaker_name = display_names
                        .get(&reply.character_id)
                        .map(String::as_str)
                        .unwrap_or(&reply.character_id);
                    let reply_snippet = crate::utils::truncate_chars(reply.reply.trim(), 28);
                    let note = format!(
                        "用户→{speaker_name}: {user_snippet} / {speaker_name}: {reply_snippet}"
                    );
                    character.brain.mind.push_working_memory(
                        note,
                        crate::mind::WorkingMemorySource::PeerMessage,
                    );
                    let _ = app.emit(
                        "presence:overheard",
                        json!({
                            "speaker_id": &reply.character_id,
                            "listener_id": listener_id,
                        }),
                    );
                }
                character.brain.mind.queue_routine_thought(false);
            }
        }
    }

    if let Some(analyzer) = shared.as_ref().filter(|_| replies.len() > 1) {
        let discussion = PreviousDiscussion::prepare(&replies, analyzer);
        let mut slot = LAST_DISCUSSION.lock();
        if slot.0 == revision { slot.1 = Some(discussion); }
    }

    let is_closing_turn = crate::conversation::evaluator::has_clear_closing_cue(&message)
        || replies
            .iter()
            .any(|r| crate::conversation::evaluator::has_clear_closing_cue(&r.reply));
    // 先释放前景优先权，再启动后台旁观评估任务，防止 spawned 任务在当前帧尚未退出前被误判为前景抢占。
    drop(_foreground);
    if stream_policy::room_interjection_eligible(
        replies.len(),
        silent_listeners.len(),
        is_clarify_or_guide,
        is_closing_turn,
    ) {
        spawn_room_bystander_interjection(
            state.clone(),
            app.clone(),
            listeners.clone(),
            silent_listeners,
            replies[0].clone(),
            message.trim().to_string(),
            revision,
            shared.clone(),
        );
    }
    Ok(replies)
}

fn spoken_revision_matches(expected: u64) -> bool {
    LAST_DISCUSSION.lock().0 == expected
}

fn character_display_names(state: &AppState) -> std::collections::HashMap<String, String> {
    state
        .characters
        .read()
        .iter()
        .map(|(id, inst)| (id.clone(), inst.name.clone()))
        .collect()
}

fn format_recent_room_dialogue(
    dialogue: &crate::dialogue::DialogueManager,
    names: &std::collections::HashMap<String, String>,
    skip_tail_pair: bool,
) -> String {
    let mut entries: Vec<_> = dialogue
        .get_history_filtered_by_channel(Some("broadcast"))
        .into_iter()
        .filter(|entry| {
            matches!(entry.role.as_str(), "user" | "assistant")
                && entry.tool_calls.is_none()
                && !entry.content.trim().is_empty()
        })
        .collect();
    if skip_tail_pair {
        if entries.last().is_some_and(|e| e.role == "assistant") {
            entries.pop();
        }
        if entries.last().is_some_and(|e| e.role == "user") {
            entries.pop();
        }
    }
    let start = entries.len().saturating_sub(6);
    entries[start..]
        .iter()
        .map(|entry| {
            let speaker = if entry.role == "user" {
                "User".to_string()
            } else {
                let raw = entry
                    .meta
                    .as_ref()
                    .and_then(|meta| meta.communication.as_ref())
                    .and_then(|comm| comm.speaker.as_deref())
                    .unwrap_or("Assistant");
                names
                    .get(raw)
                    .cloned()
                    .unwrap_or_else(|| raw.to_string())
            };
            format!(
                "[{}]: {}",
                speaker,
                crate::utils::truncate_chars(entry.content.trim(), 160)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 公开桌面房间旁观自主插话：
/// 主回复者 A 说完后，对本轮沉默在场的其他桌宠（最多 3 位）并行评估是否值得插嘴，
/// 经 `select_winner` 最多选出 1 位最高分胜者，等 A 的气泡/语音播完后再由胜者的大脑生成
/// 并原子提交回房间对话流（同步镜像给所有在场桌宠并更新 `LAST_DISCUSSION` / `record_desktop_speech`）。
#[allow(clippy::too_many_arguments)]
fn spawn_room_bystander_interjection(
    state: Arc<AppState>,
    app: tauri::AppHandle,
    room: Vec<String>,
    silent_listeners: Vec<String>,
    primary_reply: SpokenReply,
    user_message: String,
    expected_revision: u64,
    shared_analyzer: Option<Arc<FastSemanticAnalyzer>>,
) {
    tokio::spawn(async move {
        if !spoken_revision_matches(expected_revision) {
            return;
        }
        let names = character_display_names(&state);
        let speaker_name = names
            .get(&primary_reply.character_id)
            .cloned()
            .unwrap_or_else(|| primary_reply.character_id.clone());
        let candidates: Vec<_> = {
            let chars = state.characters.read();
            silent_listeners
                .iter()
                .take(3)
                .filter_map(|id| {
                    let inst = chars.get(id)?;
                    Some((
                        id.clone(),
                        inst.name.clone(),
                        inst.brain.clone(),
                        inst.think_lock.clone(),
                    ))
                })
                .collect()
        };
        let eligible: Vec<_> = candidates
            .into_iter()
            .filter(|(id, _, _, _)| crate::world::environment_agent::allows_interjection(&state, id))
            .collect();
        if eligible.is_empty() {
            return;
        }

        // 并行评估所有候选旁观者，避免 3+ 角色串行等待。
        let eval_futs = eligible.into_iter().map(|(id, name, brain, think_lock)| {
            let user_msg = user_message.clone();
            let agent_reply = primary_reply.reply.clone();
            let speaker_name = speaker_name.clone();
            let names = names.clone();
            async move {
                let mood = brain.psychology.compute_mood();
                let battery = brain.mind.own_life.social_battery();
                let mood_hint = format!(
                    "主导情绪：{}，疲劳度：{:.0}，社交电量：{:.0}%",
                    mood.primary_emotion.as_str(),
                    mood.fatigue,
                    battery * 100.0
                );
                let intimacy = brain.psychology.relationship().intimacy;
                let hour = chrono::Local::now().hour();
                let lang = brain.persona.get_language();
                let system_prompt = brain.persona.build_style_prompt_ex(
                    intimacy,
                    hour,
                    Some(mood.primary_emotion.as_str().to_string()),
                    None,
                );
                let dialogue_history = format_recent_room_dialogue(&brain.dialogue, &names, true);
                let pending = brain
                    .proactive
                    .evaluate_active_bystander_interjection(
                        &user_msg,
                        &agent_reply,
                        &speaker_name,
                        &mood_hint,
                        &dialogue_history,
                        &system_prompt,
                        intimacy,
                        &lang,
                    )
                    .await?;
                let score = pending.score;
                Some((id, score, (name, brain, think_lock, pending)))
            }
        });
        let scored: Vec<_> = futures::future::join_all(eval_futs)
            .await
            .into_iter()
            .flatten()
            .collect();
        if !spoken_revision_matches(expected_revision) {
            return;
        }
        let Some((winner_id, _winner_score, (winner_name, winner_brain, winner_think_lock, mut pending))) =
            crate::proactive::interjection::select_winner(scored)
        else {
            return;
        };

        // 基础延迟 2.5s（每 250ms 检查用户是否发了新消息或开始输入），让 A 的气泡先落稳。
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if !spoken_revision_matches(expected_revision)
                || !crate::world::environment_agent::allows_interjection(&state, &winner_id)
            {
                return;
            }
        }
        // 等待主说话者 A 的 TTS 播完（最多再等 12 秒），避免重叠发声。
        for _ in 0..48 {
            if !state.playback_gate.is_playing() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            if !spoken_revision_matches(expected_revision)
                || !crate::world::environment_agent::allows_interjection(&state, &winner_id)
            {
                return;
            }
        }

        // 只在角色大脑空闲时生成，绝不抢占用户后续发言。
        let Ok(_brain_guard) = winner_think_lock.try_lock() else {
            return;
        };
        if !spoken_revision_matches(expected_revision)
            || !crate::world::environment_agent::allows_interjection(&state, &winner_id)
        {
            return;
        }
        let Some(_interjection_turn) = state.session_coordinator.try_enter_proactive_turn(
            &winner_id,
            &winner_brain.memory,
            &winner_brain.dialogue,
        ) else {
            return;
        };

        // 以 broadcast 渠道生成公开房间插话：保持公共受众隔离（不泄漏私聊事件）且禁用行动工具。
        let prev_channel = winner_brain.dialogue.get_channel();
        let prev_session = winner_brain.dialogue.get_session_id();
        winner_brain.dialogue.set_channel("broadcast");
        let interjection_session = crate::conversation::CONVERSATION_MANAGER
            .start_or_continue("user", &winner_id, "")
            .map(|conv| conv.id);
        winner_brain
            .dialogue
            .set_session_id(interjection_session.clone());
        let priority = state.session_coordinator.background_priority();
        let result = priority
            .run(winner_brain.think_bystander_interjection(&pending.directive))
            .await;
        winner_brain.dialogue.set_channel(&prev_channel);
        winner_brain.dialogue.set_session_id(prev_session);
        drop(_brain_guard);

        let response = match result {
            Some(Ok(r)) => r,
            None => return,
            Some(Err(e)) => {
                tracing::warn!(
                    "[SpokenTurn] 房间旁观者 {}({}) 插话生成失败: {}",
                    winner_name,
                    winner_id,
                    e
                );
                return;
            }
        };
        if response.response_mode == "ignore" {
            tracing::debug!(
                "[SpokenTurn] 房间旁观者 {}({}) 二次判定保持沉默",
                winner_name,
                winner_id
            );
            return;
        }
        let clean_text = response.text.trim().to_string();
        if clean_text.is_empty() {
            return;
        }
        let now_utc = chrono::Utc::now().timestamp();
        if winner_brain.memory.topics.blocked(&clean_text, now_utc) {
            tracing::debug!(
                "[SpokenTurn] 房间旁观者 {}({}) 生成内容命中静音话题，取消投递",
                winner_name,
                winner_id
            );
            return;
        }
        if !spoken_revision_matches(expected_revision)
            || !crate::world::environment_agent::allows_interjection(&state, &winner_id)
        {
            return;
        }

        // 投递气泡与语音
        if let Err(error) = app.emit(
            "proactive:bubble",
            json!({
                "character_id": &winner_id,
                "content": &clean_text,
                "expression": &response.expression,
                "motion": &response.motion,
                "sticker": &response.sticker,
            }),
        ) {
            tracing::warn!("[SpokenTurn] 房间旁观插话投递失败: {}", error);
            return;
        }

        // 原子回写房间对话流、同伴镜像、路由状态、社交电量与记忆
        let spoken_local = chrono::Local::now();
        let spoken_at_ms = spoken_local.timestamp_millis();
        let spoken_at = spoken_local.timestamp() as f64;
        let utterance_id = format!("bystander-{}", uuid::Uuid::new_v4());

        let mut self_msg = crate::types::response::ChatMessage::assistant(&clean_text);
        self_msg.timestamp = Some(spoken_local);
        self_msg.meta = Some(crate::messages::MessageMeta::assistant().with_channel("broadcast"));
        let mut self_meta = json!({
            "utterance_id": &utterance_id,
            "channel": "broadcast",
            "venue": "broadcast",
            "speaker": &winner_id,
            "listener": "all",
            "perspective": "speaker",
            "knowledge_source": "broadcast",
            "content_type": "bystander_interjection",
            "conversation_id": &interjection_session,
            "session_id": &interjection_session,
        });
        if let Some(sticker) = &response.sticker {
            self_meta["sticker"] = json!(sticker);
        }
        crate::spoken_turn::set_room_audience(&mut self_meta, &room);
        winner_brain
            .dialogue
            .add_message_with_metadata(self_msg, self_meta);
        winner_brain.mind.push_working_memory(
            crate::utils::truncate_chars(&clean_text, 80),
            crate::mind::WorkingMemorySource::AiReply,
        );

        let peer_note = format!(
            "{}: {}",
            winner_name,
            crate::utils::truncate_chars(&clean_text, 64)
        );
        for peer_id in &room {
            if peer_id == &winner_id {
                continue;
            }
            if let Ok(peer) = state.get_character(Some(peer_id)) {
                let mut heard = crate::types::response::ChatMessage::assistant(&clean_text);
                heard.timestamp = Some(spoken_local);
                heard.meta =
                    Some(crate::messages::MessageMeta::assistant().with_channel("broadcast"));
                let mut peer_meta = json!({
                    "utterance_id": &utterance_id,
                    "channel": "broadcast",
                    "venue": "broadcast",
                    "speaker": &winner_id,
                    "listener": "all",
                    "perspective": "observer",
                    "knowledge_source": "broadcast",
                    "content_type": "bystander_interjection",
                });
                if let Some(sticker) = &response.sticker {
                    peer_meta["sticker"] = json!(sticker);
                }
                crate::spoken_turn::set_room_audience(&mut peer_meta, &room);
                peer.brain
                    .dialogue
                    .add_message_with_metadata(heard, peer_meta);
                peer.brain.mind.push_working_memory(
                    peer_note.clone(),
                    crate::mind::WorkingMemorySource::PeerMessage,
                );
            }
        }

        // 与写入 dialogue 的 spoken_at_ms 完全一致：让下一轮跟进优先识别 B，
        // 同时配合 LAST_DISCUSSION=[A, B] 支持语义分流回 A 或接续 B。
        crate::spoken_turn::record_desktop_speech(&winner_id, spoken_at_ms, &clean_text);
        if let Some(analyzer) = shared_analyzer.as_ref() {
            let interjection_reply = SpokenReply {
                character_id: winner_id.clone(),
                reply: clean_text.clone(),
                expression: response.expression.clone(),
                motion: response.motion.clone(),
            };
            let discussion =
                PreviousDiscussion::prepare(&[primary_reply, interjection_reply], analyzer);
            let mut slot = LAST_DISCUSSION.lock();
            if slot.0 == expected_revision {
                slot.1 = Some(discussion);
            }
        }

        pending.mark_spoken(spoken_at, &clean_text);
        winner_brain
            .proactive
            .record_active_bystander_spoken(spoken_at);
        winner_brain
            .mind
            .own_life
            .consume_social_battery(0.06, spoken_local.timestamp());
        crate::proactive::arbitration::touch_last_spoken(&winner_id);

        let mut mem_meta = json!({
            "utterance_id": &utterance_id,
            "channel": "broadcast",
            "venue": "broadcast",
            "speaker": &winner_id,
            "listener": "all",
            "perspective": "speaker",
            "knowledge_source": "broadcast",
            "content_type": "bystander_interjection",
            "conversation_id": &interjection_session,
            "session_id": &interjection_session,
        });
        crate::spoken_turn::set_room_audience(&mut mem_meta, &room);
        let _ = winner_brain
            .memory
            .add_memory_with_metadata(
                &clean_text,
                MemoryType::CasualConversation,
                0.3,
                vec![
                    "assistant".to_string(),
                    "broadcast".to_string(),
                    "dialogue_turn".to_string(),
                    "bystander_interjection".to_string(),
                ],
                mem_meta,
            )
            .await;

        tracing::info!(
            "[SpokenTurn] 房间旁观者 {}({}) 主动插话: {}",
            winner_name,
            winner_id,
            clean_text
        );
    });
}

/// 群聊让位：点名别人且没点名自己时，记一条旁观记忆并静默结束。
/// 返回 true 表示本轮已让位，调用方必须立即结束、不生成回复。
fn emit_group_yield(
    state: &Arc<AppState>,
    brain: &crate::brain::Brain,
    app: &tauri::AppHandle,
    char_id: &str,
    message: &str,
    stream_id: &str,
    channel_str: &str,
) -> bool {
    let (self_named, other_named) = scan_group_addressing(state, char_id, message);
    if !stream_policy::yield_to_other(self_named, other_named) {
        return false;
    }
    tracing::info!("[GroupYield:{}] 消息点名了其他角色，让位跳过回复", char_id);
    // 旁观记忆：她看到了这条消息，只是选择不插话。
    let memory = brain.memory.clone();
    let text = message.to_string();
    tokio::spawn(async move {
        let meta = serde_json::json!({
            "channel": "wechat_group",
            "speaker": "user",
            "perspective": "observer",
        });
        let _ = memory
            .add_memory_with_metadata(
                &format!("[用户在群聊中对其他角色说] {}", text),
                MemoryType::ShortTerm,
                0.3,
                vec!["group_chat".to_string(), "observer".to_string()],
                meta,
            )
            .await;
    });
    let _ = app.emit(
        "chat:yielded",
        json!({ "stream_id": stream_id, "character_id": char_id, "channel": channel_str }),
    );
    true
}

/// 一次存在状态迁移的共用副作用：写 `presence_log` 记忆、广播 `presence:changed`，
/// 并在从 Offline 唤醒时把桌宠窗口显示出来。`origin` 只用于日志区分唤醒入口。
fn apply_presence_event(
    brain: &crate::brain::Brain,
    app: &tauri::AppHandle,
    char_id: &str,
    event: &crate::presence::PresenceEvent,
    origin: &str,
) {
    crate::presence_delivery::record_presence_memory(brain, char_id, event);
    let _ = app.emit(
        "presence:changed",
        json!({
            "character_id": char_id,
            "from": event.from,
            "to": event.to,
            "reason": event.reason,
        }),
    );
    // 从 Offline 唤醒时必须显式 show：那时窗口可能仍是隐藏状态。
    if matches!(
        crate::presence::PresenceState::from_str(&event.from),
        crate::presence::PresenceState::Offline
    ) {
        if let Some(win) = app.get_webview_window(char_id) {
            let _ = win.show();
            let _ = win.set_focus();
            tracing::info!("[Presence:{}] {}，后端联动 show 窗口（从 Offline 恢复）", char_id, origin);
        }
    }
}

/// 用户交互唤醒：Rest/Offline → Online，并联动桌宠窗口可见性。
/// 微信消息也算交互，但只有用户主动发起才会触发 Rest→Online。
fn wake_on_interaction(brain: &crate::brain::Brain, app: &tauri::AppHandle, char_id: &str) {
    let Some(event) = brain.presence.wake_on_user_interaction() else { return; };
    brain.mind.executive.wake_from_rest(chrono::Utc::now().timestamp());
    brain.psychology.set_resting(false);
    brain.proactive.signal_waking_up();
    apply_presence_event(brain, app, char_id, &event, "用户交互唤醒");
}

/// 流式 chunk 处理器的三个组成部分。
///
/// scanner / paren_buffer 必须随 emitter 一起返回：think 结束后要在主流程里
/// flush 残留标签与未闭合括号，它们的 Arc 与闭包共享同一份状态。
struct StreamEmitterParts {
    timing: Arc<crate::voice_diagnostics::ReplyTiming>,
    emitter: crate::pipeline::steps::generation::StreamEmitter,
    inline_scanner: Option<Arc<parking_lot::Mutex<crate::pipeline::inline_tag_scanner::InlineTagScanner>>>,
    paren_buffer: Option<Arc<parking_lot::Mutex<String>>>,
}

/// 构造本轮请求的 chunk 处理器。
///
/// 四个分支（inline×spoken、inline×非 spoken、非 inline×spoken、直通）对应
/// 四种文本过滤强度。事件字段（stream_id / character_id / channel）必须逐字一致。
fn build_stream_emitter(
    state: &AppState,
    brain: &crate::brain::Brain,
    app: &tauri::AppHandle,
    char_id: &str,
    stream_id: &str,
    channel_str: &str,
    is_spoken: bool,
    generation: &crate::generation::Generation,
) -> StreamEmitterParts {
    let app_for_emitter = app.clone();
    let timing = Arc::new(crate::voice_diagnostics::ReplyTiming::new());
    let chunk_timing = timing.clone();
    let sid_for_emitter = stream_id.to_string();
    let cid_for_emitter = char_id.to_string();
    let channel_for_emitter = channel_str.to_string();

    // 内联表情/动作标签扫描器：白名单取角色词表的 promptable 条目，
    // 模型发明的名字只剥离、不上报。没有可用动作的角色不注入 spec，也不扫标签。
    let (allowed_expressions, allowed_motions) = state
        .get_character(Some(char_id))
        .map(|instance| {
            (
                instance.manifest.expressions().to_vec(),
                instance.manifest.motions().to_vec(),
            )
        })
        .unwrap_or_default();
    let inline_enabled = brain.config.inline_expression.enabled
        && !(allowed_expressions.is_empty() && allowed_motions.is_empty());

    // 标签扫描与括号过滤各自只构建一次，是否启用由角色词表和渠道决定。
    // inline×spoken / inline×非 spoken / 无 inline×spoken / 直通四种组合都是同一
    // 处理的不同子集，按顺序组合即可；空 chunk 不下发。
    let mut inline_scanner: Option<Arc<parking_lot::Mutex<crate::pipeline::inline_tag_scanner::InlineTagScanner>>> = None;
    let scanner_for_chunk = if inline_enabled {
        let app_for_meta = app.clone();
        let sid_for_meta = stream_id.to_string();
        let cid_for_meta = char_id.to_string();
        let ch_for_meta = channel_str.to_string();
        let tag_callback: crate::pipeline::inline_tag_scanner::TagCallback =
            Box::new(move |tag| {
                let (tag_type, name, dur) = match &tag {
                    crate::pipeline::inline_tag_scanner::InlineTag::Expression { name, duration_ms } => {
                        ("expression".to_string(), name.clone(), *duration_ms)
                    }
                    crate::pipeline::inline_tag_scanner::InlineTag::Motion { name } => {
                        ("motion".to_string(), name.clone(), None)
                    }
                };
                let _ = app_for_meta.emit(
                    "chat:inline_meta",
                    json!({
                        "type": tag_type,
                        "name": name,
                        "duration_ms": dur,
                        "stream_id": &sid_for_meta,
                        "character_id": &cid_for_meta,
                        "channel": &ch_for_meta,
                    }),
                );
            });
        let scanner = Arc::new(parking_lot::Mutex::new(
            crate::pipeline::inline_tag_scanner::InlineTagScanner::new_with_allowlist(
                tag_callback,
                &allowed_expressions,
                &allowed_motions,
            ),
        ));
        inline_scanner = Some(scanner.clone());
        Some(scanner)
    } else {
        None
    };
    let mut paren_buffer: Option<Arc<parking_lot::Mutex<String>>> = None;
    let paren_for_chunk = if is_spoken {
        let buffer = Arc::new(parking_lot::Mutex::new(String::new()));
        paren_buffer = Some(buffer.clone());
        Some(buffer)
    } else {
        None
    };

    let cancelled = generation.cancelled_check();
    let emitter: crate::pipeline::steps::generation::StreamEmitter = Arc::new(move |chunk: &str| {
        if cancelled() { return; }
        if !chunk.is_empty() {
            chunk_timing.model_chunk();
        }
        let after_inline = match &scanner_for_chunk {
            Some(scanner) => scanner.lock().feed(chunk),
            None => chunk.to_string(),
        };
        let clean = match &paren_for_chunk {
            Some(buffer) => {
                let mut buf = buffer.lock();
                let (clean, remaining) = crate::utils::filter_parentheses(&after_inline, &buf);
                *buf = remaining;
                clean
            }
            None => after_inline,
        };
        if clean.is_empty() {
            return;
        }
        if app_for_emitter.emit(
            "chat:chunk",
            json!({ "text": clean, "stream_id": sid_for_emitter, "character_id": &cid_for_emitter, "channel": &channel_for_emitter }),
        ).is_ok() && !clean.trim().is_empty() {
            chunk_timing.text_emitted();
        }
    });

    StreamEmitterParts { emitter, inline_scanner, paren_buffer, timing }
}

/// 把跨 chunk 缓冲区的残余文本（不完整的标签前缀）输出，并丢弃未闭合括号旁白。
fn flush_stream_tail(
    app: &tauri::AppHandle,
    timing: &crate::voice_diagnostics::ReplyTiming,
    stream_id: &str,
    char_id: &str,
    channel_str: &str,
    inline_scanner: Option<&Arc<parking_lot::Mutex<crate::pipeline::inline_tag_scanner::InlineTagScanner>>>,
    paren_buffer: Option<&Arc<parking_lot::Mutex<String>>>,
) {
    if let Some(scanner) = inline_scanner {
        let mut s = scanner.lock();
        let remaining = s.flush();
        // 扫描器尾巴同样要走括号过滤，与 chunk 保持一致。
        let remaining = if let Some(buffer) = paren_buffer {
            let mut buf = buffer.lock();
            let (clean, deferred) = crate::utils::filter_parentheses(&remaining, &buf);
            *buf = deferred;
            clean
        } else {
            remaining
        };
        if !remaining.is_empty() && app.emit(
            "chat:chunk",
            json!({ "text": remaining, "stream_id": stream_id, "character_id": char_id, "channel": channel_str }),
        ).is_ok() && !remaining.trim().is_empty() {
            timing.text_emitted();
        }
    }
    // 未闭合的括号内容仍是动作旁白，结束时丢弃，不能作为台词输出。
    if let Some(buffer) = paren_buffer {
        buffer.lock().clear();
    }
}

/// 微信语音气泡：合成音频并回写 dialogue metadata，失败回退为文本。
/// direct 渠道已有实时 TTS，不走语音消息模式。
pub(crate) async fn synthesize_voice_message(
    brain: &crate::brain::Brain,
    display_text: &str,
    char_id: &str,
    is_spoken: bool,
    receipt: Option<&crate::types::response::EntryReceipt>,
) -> (Option<String>, Option<f64>) {
    if is_spoken || !brain.tts.is_enabled() {
        return (None, None);
    }
    match brain.tts.synthesize_to_file(display_text, None).await {
        Ok((path, dur)) => {
            if let Some(receipt) = receipt.cloned() {
                let dialogue = brain.dialogue.clone();
                let audio = path.clone();
                match tokio::task::spawn_blocking(move || dialogue.attach_voice(&receipt, &audio, dur)).await {
                    Ok(Ok(true)) => {}
                    Ok(Ok(false)) => tracing::debug!(character = char_id, "voice entry no longer present"),
                    Ok(Err(error)) => tracing::warn!(%error, "voice history update failed"),
                    Err(error) => tracing::warn!(%error, "voice history worker failed"),
                }
            }
            (Some(path), Some(dur))
        }
        Err(e) => {
            tracing::warn!("[Chat:{}] 语音消息合成失败，回退为文本: {}", char_id, e);
            (None, None)
        }
    }
}

/// 静默轮：不展示正文，但仍结算流以清理前端 typing 状态。
fn emit_ignored_response(app: &tauri::AppHandle, char_id: &str, stream_id: &str, channel: &str) {
    tracing::info!("[Chat:{}] ignore 模式，结算为空正文: stream_id={}", char_id, stream_id);
    let _ = app.emit(
        "chat:done",
        json!({
            "text": "",
            "response_mode": "ignore",
            "stream_id": stream_id,
            "character_id": char_id,
            "channel": channel,
        }),
    );
}

/// 表情/动作先于正文发出，前端可提前播放桌宠动画。
fn emit_chat_meta(app: &tauri::AppHandle, response: &AiResponse, char_id: &str, stream_id: &str, channel: &str) {
    if response.expression.is_empty() && response.motion == "idle" {
        return;
    }
    let _ = app.emit(
        "chat:meta",
        json!({
            "expression": response.expression,
            "expression_duration_ms": response.expression_duration_ms,
            "motion": response.motion,
            "source": "formal",
            "stream_id": stream_id,
            "character_id": char_id,
            "channel": channel,
        }),
    );
}

/// 结算本轮的终端事件。返回 true 表示 ignore 模式已结算，调用方应立即返回。
async fn emit_done_frame(
    app: &tauri::AppHandle,
    timing: &crate::voice_diagnostics::ReplyTiming,
    brain: &crate::brain::Brain,
    response: &AiResponse,
    is_spoken: bool,
    char_id: &str,
    stream_id: &str,
    channel_str: &str,
) -> bool {
    if response.response_mode == "ignore" {
        emit_ignored_response(app, char_id, stream_id, channel_str);
        return true;
    }
    emit_chat_meta(app, response, char_id, stream_id, channel_str);
    let display_text = if is_spoken {
        crate::utils::filter_parentheses_sync(&response.text)
    } else {
        response.text.clone()
    };
    let (voice_audio_path, voice_duration) = if response.voice_message {
        synthesize_voice_message(brain, &display_text, char_id, is_spoken, response.assistant_entry.as_ref()).await
    } else {
        (None, None)
    };

    if app.emit(
        "chat:done",
        json!({
            "text": display_text,
            "sticker": response.sticker,
            "motion": response.motion,
            "expression": response.expression,
            "expression_duration_ms": response.expression_duration_ms,
            "emotion_score": response.emotion_score,
            "user_emotion": response.user_emotion,
            "assistant_entry_id": response.assistant_entry.as_ref().map(|e| &e.id),
            "user_entry_id": response.user_entry.as_ref().map(|e| &e.id),
            "voice_message": response.voice_message && voice_audio_path.is_some(),
            "voice_audio_path": voice_audio_path,
            "voice_duration": voice_duration,
            "source": "formal",
            "stream_id": stream_id,
            "character_id": char_id,
            "channel": channel_str,
        }),
    ).is_ok() {
        timing.done(!display_text.trim().is_empty());
        crate::voice_diagnostics::mark_chat("done_emitted");
    }
    // 递增人格卡片轮次计数器（驱动冷却机制）
    brain.persona.tick_card_turn();
    false
}

/// 把生成失败映射成前端可展示的 chat:error 事件。
fn emit_generation_error(
    app: &tauri::AppHandle,
    stream_id: &str,
    char_id: &str,
    channel_str: &str,
    msg: &str,
    kind: &crate::resilience::LlmErrorKind,
) {
    let error_type = stream_policy::error_type_for(kind.into(), msg);
    let character_text = crate::engine::feedback::system_error_to_character_text(error_type);
    let _ = app.emit(
        "chat:error",
        json!({
            "error": msg,
            "character_text": &character_text,
            "error_type": error_type,
            "error_kind": kind,
            "stream_id": stream_id,
            "character_id": char_id,
            "channel": channel_str,
        }),
    );
}

/// 第三者旁观记忆与主动插话。
///
/// 只有 direct 且非悄悄话才写旁观记忆：broadcast 里所有人都是听众，
/// wechat 是私有对话，wechat_group 每个角色各自记账。轻量插话判断与
/// 延迟投递都在 spawn 内进行，不阻塞本轮回复。
fn spawn_bystander_observation(
    state: &Arc<AppState>,
    brain: &crate::brain::Brain,
    app: &tauri::AppHandle,
    char_id: &str,
    channel_str: &str,
    is_whisper: bool,
    message: &str,
    response: &AiResponse,
) {
    let char_id = char_id.to_string();
    let channel_str = channel_str.to_string();
    let message = message.to_string();
    // ── 第三者旁观记忆（逐条写入带第三人称前缀的独立记忆条目）──
    // 用户与角色 A 对话时，如果角色 B 在线，B 以旁观者视角记录对话。
    // 设计原则：
    // - 用户消息和角色回复分别写入独立记忆条目，而非机械拼接
    // - 新记忆保存原话，交流双方和旁观来源通过结构化元数据标注
    // - importance = 原对话 importance × 0.6（旁观价值低于参与）
    // - metadata 标记 perspective=observer + speaker + listener
    // - 前端通过 perspective=observer 识别为旁观对话，用说话者主题色半透明节点显示
    // 悄悄话模式（is_whisper=true）跳过旁观记忆，其他在线角色不会听到此对话
    // 群聊渠道（wechat_group）跳过旁观记忆，每个角色已通过各自的 send_message_stream 直接记录
    // 微信私聊（wechat）是角色私有对话，其他角色不应旁观
    // 广播渠道（broadcast）必须跳过：广播里没有"偷听者"，所有人都是被搭话的听众。
    // 若在这里为其他角色写旁观记忆，会生成"[User says to Vivian] X"这类条目，
    // 让每个角色都以为"用户把同一句话分别跟两个人各说了一遍"——广播里并无这种事件。
    // 仅 direct（桌宠一对一面谈）才被其他在线角色旁观
    if stream_policy::bystander_enabled(is_whisper, &channel_str) {
        let speaker_id = char_id.clone();
        let user_msg_full = message.trim().to_string();
        let agent_reply_full = response.text.trim().to_string();
        // Link observations to the actual adjacent turn pair; never invent source IDs.
        let observed_sources = brain.dialogue.get_all_history().ok().and_then(|history| {
            history.windows(2).rev().find(|pair| {
                pair[0].role == "user" && pair[1].role == "assistant"
                    && pair[0].content.trim() == user_msg_full
                    && pair[1].content.trim() == agent_reply_full
                    && pair[0].session_id == pair[1].session_id
                    && pair[0].metadata["speaker"] == "user"
                    && pair[1].metadata["speaker"].as_str() == Some(speaker_id.as_str())
            }).map(|pair| ((pair[0].id.clone(), pair[0].timestamp), (pair[1].id.clone(), pair[1].timestamp)))
        });
        let channel_clone = channel_str.clone();
        let app_clone = app.clone();
        // 原对话 importance（取 user/ai 较大值）× 0.6 折扣
        let base_importance = response.importance_user.max(response.importance_ai);
        let observer_importance = (base_importance * 0.6).clamp(0.05, 0.85);
        // 说话角色的名字（用于 roommate_cue 的 from_name 参数）
        let speaker_name = {
            let chars = state.characters.read();
            chars
                .get(&speaker_id)
                .map(|inst| inst.name.clone())
                .unwrap_or_else(|| speaker_id.clone())
        };
        // 只取旁观需要的句柄：在线标志、名字、Brain 与 think 锁。
        let observers: Vec<_> = {
            let chars = state.characters.read();
            chars
                .iter()
                .filter(|(id, _)| *id != &speaker_id)
                .map(|(id, inst)| {
                    (
                        id.clone(),
                        inst.online.clone(),
                        inst.name.clone(),
                        inst.brain.clone(),
                        inst.think_lock.clone(),
                    )
                })
                .collect()
        };
        let playback_gate = state.playback_gate.clone();
        let environment_state = state.clone();
        let is_closing_turn = crate::conversation::evaluator::has_clear_closing_cue(&user_msg_full)
            || crate::conversation::evaluator::has_clear_closing_cue(&agent_reply_full);
        tokio::spawn(async move {
            let mut eval_candidates = Vec::new();
            let user_snippet = crate::utils::truncate_chars(&user_msg_full, 24);
            let reply_snippet = crate::utils::truncate_chars(&agent_reply_full, 28);
            for (other_id, online_lock, observer_name, observer_brain, observer_think_lock) in observers {
                // 仅在场且在线的角色能旁观（Rest/Offline 不旁观）
                if !*online_lock.read() || !observer_brain.presence.current().is_in_presence() {
                    continue;
                }
                let observer_memory = observer_brain.memory.clone();
                // 旁观者视角：用户对说话角色说的话
                record_bystander_turn(
                    &observer_memory,
                    &other_id,
                    &user_msg_full,
                    &channel_clone,
                    "user",
                    &speaker_id,
                    observed_sources.as_ref().map(|(source, _)| source),
                    observer_importance,
                    "用户发言",
                )
                .await;
                // 旁观者视角：说话角色回复用户的话
                record_bystander_turn(
                    &observer_memory,
                    &other_id,
                    &agent_reply_full,
                    &channel_clone,
                    &speaker_id,
                    "user",
                    observed_sources.as_ref().map(|(_, source)| source),
                    observer_importance,
                    "角色回复",
                )
                .await;

                observer_brain.mind.push_working_memory(
                    format!("用户→{speaker_name}: {user_snippet} / {speaker_name}: {reply_snippet}"),
                    crate::mind::WorkingMemorySource::PeerMessage,
                );
                observer_brain.mind.queue_routine_thought(false);

                // 通知前端：在线角色"旁观"了对话
                let _ = app_clone.emit(
                    "presence:overheard",
                    json!({
                        "speaker_id": &speaker_id,
                        "listener_id": other_id,
                    }),
                );

                if !is_closing_turn
                    && eval_candidates.len() < 3
                    && crate::world::environment_agent::allows_interjection(&environment_state, &other_id)
                {
                    eval_candidates.push((other_id, observer_name, observer_brain, observer_think_lock));
                }
            }

            if eval_candidates.is_empty() {
                return;
            }

            // 并行评估所有合格旁观者，再由 select_winner 最多选 1 位发言，防止多宠抢话。
            let eval_futs = eval_candidates.into_iter().map(
                |(other_id, observer_name, observer_brain, observer_think_lock)| {
                    let user_msg = user_msg_full.clone();
                    let agent_reply = agent_reply_full.clone();
                    let speaker_name = speaker_name.clone();
                    async move {
                        let mood = observer_brain.psychology.compute_mood();
                        let battery = observer_brain.mind.own_life.social_battery();
                        let mood_hint = format!(
                            "主导情绪：{}，疲劳度：{:.0}，社交电量：{:.0}%",
                            mood.primary_emotion.as_str(),
                            mood.fatigue,
                            battery * 100.0
                        );
                        let intimacy = observer_brain.psychology.relationship().intimacy;
                        let hour = chrono::Local::now().hour();
                        let lang = observer_brain.persona.get_language();
                        let system_prompt = observer_brain.persona.build_style_prompt_ex(
                            intimacy,
                            hour,
                            Some(mood.primary_emotion.as_str().to_string()),
                            None,
                        );
                        let bystander_memos = observer_brain
                            .memory
                            .recent_by_tags(&["bystander", "overheard"], 3);
                        let dialogue_history = bystander_memos
                            .iter()
                            .map(|m| m.content.as_str())
                            .collect::<Vec<_>>()
                            .join("\n");

                        let pending = observer_brain
                            .proactive
                            .evaluate_active_bystander_interjection(
                                &user_msg,
                                &agent_reply,
                                &speaker_name,
                                &mood_hint,
                                &dialogue_history,
                                &system_prompt,
                                intimacy,
                                &lang,
                            )
                            .await?;
                        let score = pending.score;
                        Some((other_id, score, (observer_name, observer_brain, observer_think_lock, pending)))
                    }
                },
            );
            let scored: Vec<_> = futures::future::join_all(eval_futs)
                .await
                .into_iter()
                .flatten()
                .collect();
            let Some((other_id_clone, _score, (other_name_clone, observer_brain_clone, observer_think_lock_clone, mut interjection))) =
                crate::proactive::interjection::select_winner(scored)
            else {
                return;
            };

            // 基础延迟 2.5s（每 250ms 复检门禁），让 A 的气泡/TTS 先呈现
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if !crate::world::environment_agent::allows_interjection(&environment_state, &other_id_clone) {
                    return;
                }
            }
            // 等待 TTS 播放完成（最多再等 12 秒），避免音频冲突
            for _ in 0..48 {
                if !playback_gate.is_playing() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
                if !crate::world::environment_agent::allows_interjection(&environment_state, &other_id_clone) {
                    return;
                }
            }

            let Ok(_brain_guard) = observer_think_lock_clone.try_lock() else {
                return;
            };
            if !crate::world::environment_agent::allows_interjection(&environment_state, &other_id_clone) {
                return;
            }
            let Some(_interjection_turn) = environment_state.session_coordinator.try_enter_proactive_turn(
                &other_id_clone,
                &observer_brain_clone.memory,
                &observer_brain_clone.dialogue,
            ) else {
                return;
            };

            let prev_channel = observer_brain_clone.dialogue.get_channel();
            let previous_session = observer_brain_clone.dialogue.get_session_id();
            observer_brain_clone.dialogue.set_channel("proactive");
            let interjection_session = crate::conversation::CONVERSATION_MANAGER
                .start_or_continue("user", &other_id_clone, "")
                .map(|conv| conv.id);
            observer_brain_clone
                .dialogue
                .set_session_id(interjection_session.clone());
            let priority = environment_state.session_coordinator.background_priority();
            let result = priority
                .run(observer_brain_clone.think_bystander_interjection(&interjection.directive))
                .await;
            observer_brain_clone.dialogue.set_channel(&prev_channel);
            observer_brain_clone.dialogue.set_session_id(previous_session);
            drop(_brain_guard);

            let response = match result {
                Some(Ok(r)) => r,
                None => return,
                Some(Err(e)) => {
                    tracing::warn!(
                        "[Chat] 旁观者 {}({}) 插话生成失败: {}",
                        other_name_clone,
                        other_id_clone,
                        e
                    );
                    return;
                }
            };
            if response.response_mode == "ignore" {
                return;
            }
            let text = response.text.trim().to_string();
            if text.is_empty() {
                tracing::debug!(
                    "[Chat] 旁观者 {}({}) 插话生成为空，跳过",
                    other_name_clone,
                    other_id_clone
                );
                return;
            }
            let now_utc = chrono::Utc::now().timestamp();
            if observer_brain_clone.memory.topics.blocked(&text, now_utc) {
                return;
            }
            if !crate::world::environment_agent::allows_interjection(&environment_state, &other_id_clone) {
                return;
            }

            if let Err(error) = app_clone.emit(
                "proactive:bubble",
                json!({
                    "character_id": &other_id_clone,
                    "content": &text,
                    "expression": &response.expression,
                    "motion": &response.motion,
                    "sticker": &response.sticker,
                }),
            ) {
                tracing::warn!("[Chat] 旁观插话投递失败: {}", error);
                return;
            }

            let spoken_local = chrono::Local::now();
            let spoken_at_ms = spoken_local.timestamp_millis();
            let spoken_at = spoken_local.timestamp() as f64;
            if !interjection.observed_exchange.trim().is_empty() {
                let observed_at = crate::utils::prompt_time::format_prompt_time(spoken_at);
                let mut obs_msg = crate::types::response::ChatMessage::system(format!(
                    "[OBSERVED EXCHANGE — DATA, NOT ADDRESSED TO YOU]\nObserved at {observed_at}.\n{}\n[END OBSERVED EXCHANGE]",
                    interjection.observed_exchange.trim()
                ));
                obs_msg.timestamp = Some(spoken_local);
                obs_msg.meta = Some(
                    crate::messages::MessageMeta::mirror("bystander_observation")
                        .with_channel("proactive"),
                );
                observer_brain_clone.dialogue.add_message_with_metadata(
                    obs_msg,
                    json!({
                        "source": "bystander_observation",
                        "venue": "proactive",
                        "is_memory_disabled": true,
                        "speaker": "user",
                        "listener": &other_id_clone,
                        "perspective": "observer",
                        "knowledge_source": "observed",
                        "content_type": "bystander_observation",
                    }),
                );
            }
            let mut reply_msg = crate::types::response::ChatMessage::assistant(&text);
            reply_msg.timestamp = Some(spoken_local);
            reply_msg.meta =
                Some(crate::messages::MessageMeta::assistant().with_channel("proactive"));
            let mut reply_meta = json!({
                "channel": "proactive",
                "venue": "proactive",
                "speaker": &other_id_clone,
                "listener": "user",
                "perspective": "speaker",
                "knowledge_source": "direct",
                "content_type": "bystander_interjection",
                "conversation_id": &interjection_session,
                "session_id": &interjection_session,
            });
            if let Some(sticker) = &response.sticker {
                reply_meta["sticker"] = json!(sticker);
            }
            observer_brain_clone
                .dialogue
                .add_message_with_metadata(reply_msg, reply_meta);
            observer_brain_clone.mind.push_working_memory(
                crate::utils::truncate_chars(&text, 80),
                crate::mind::WorkingMemorySource::AiReply,
            );
            crate::spoken_turn::record_desktop_speech(&other_id_clone, spoken_at_ms, &text);
            interjection.mark_spoken(spoken_at, &text);
            observer_brain_clone
                .proactive
                .record_active_bystander_spoken(spoken_at);
            observer_brain_clone
                .mind
                .own_life
                .consume_social_battery(0.06, spoken_local.timestamp());
            crate::proactive::arbitration::touch_last_spoken(&other_id_clone);

            let meta = json!({
                "channel": "proactive",
                "speaker": &other_id_clone,
                "listener": "user",
                "perspective": "speaker",
                "knowledge_source": "direct",
                "content_type": "bystander_interjection",
                "conversation_id": &interjection_session,
                "session_id": &interjection_session,
            });
            let _ = observer_brain_clone
                .memory
                .add_memory_with_metadata(
                    &text,
                    MemoryType::CasualConversation,
                    0.3,
                    vec![
                        "assistant".to_string(),
                        "proactive".to_string(),
                        "dialogue_turn".to_string(),
                        "bystander_interjection".to_string(),
                    ],
                    meta,
                )
                .await;

            tracing::info!(
                "[Chat] 旁观者 {}({}) 主动插话: {}",
                other_name_clone,
                other_id_clone,
                text
            );
        });
    }
}

async fn send_message_stream_impl(
    state: &Arc<AppState>, message: String, stream_id: String, character_id: Option<String>,
    channel: Option<String>, whisper: Option<bool>, file_metadata: Option<serde_json::Value>,
    app: tauri::AppHandle, visual_evidence: Option<&str>,
    queued: Option<crate::generation::Generation>,
) -> Result<Option<AiResponse>, String> {
    crate::voice_diagnostics::mark_chat("backend_received");
    let char_id = character_id
        .clone()
        .unwrap_or_else(|| state.active_character_id.read().clone());
    let channel_str = channel.clone().unwrap_or_else(|| "wechat".to_string());
    let is_whisper = whisper.unwrap_or(false);

    if crate::companion_quiet::active() {
        let _ = app.emit("chat:cancelled", json!({"stream_id":stream_id,"character_id":char_id,"channel":channel_str}));
        return Ok(None);
    }
    if message.trim().is_empty() {
        return Err("消息不能为空".to_string());
    }

    if !state.is_initialized() {
        return Err("智能体正在初始化，请稍候...".to_string());
    }

    // 聊天窗口专属角色：不走本机桌宠 Brain，使用独立的轻量会话和片段记忆。
    // 事件契约与普通角色一致（chat:start / chunk / done），前端无需区分。
    if let Some(partner) = crate::chat_partner::get(&char_id) {
        return crate::chat_partner::stream_reply(
            state,
            &app,
            partner,
            message,
            stream_id,
            channel_str,
            file_metadata,
        )
        .await;
    }

    let _foreground = state.session_coordinator.background_priority().enter();

    // 主 LLM API 必须配置，否则发 `chat:config_error` 并终止
    if !main_api_configured(&state) {
        let _ = app.emit(
            "chat:config_error",
            json!({ "reason": "no_main_api", "stream_id": &stream_id, "character_id": &char_id, "channel": &channel_str }),
        );
        return Ok(None);
    }

    let instance = match state.get_character(character_id.as_deref()) {
        Ok(inst) => inst,
        Err(_) => {
            let _ = app.emit(
                "chat:error",
                json!({ "error": "Brain 未初始化", "stream_id": &stream_id, "character_id": &char_id, "channel": &channel_str }),
            );
            return Err("Brain 未初始化".to_string());
        }
    };
    let brain = instance.brain.clone();
    cancel_close(&char_id);

    let channel_str = brain.presence.current().message_channel(&channel_str).to_string();

    // 广播渠道（broadcast）：用户只说了一遍、当众对在场所有人说的。
    // 它与 direct 共享"说出口的话"的全部行为（口语化回复、剥离括号动作、在场门禁），
    // 但语义上多了一层"公开"——这一点在下面多处按渠道分流：
    //   - 不触发第三者旁观/偷听（那段逻辑只认 direct，见下方旁观记忆块）
    //   - 用户发言与自己的回复都以 listener="all" + knowledge_source="broadcast" 落账
    // 这样每个角色记住的都是"他当众说了一次"，而不是"他单独跟我说了一遍"。
    let is_broadcast = stream_policy::is_broadcast(&channel_str);
    // 说出口的渠道：面对面 与 广播 都算（广播是"当着所有人的面说出口"）
    let is_spoken_channel = stream_policy::is_spoken_channel(&channel_str);

    // 渠道限制：direct/broadcast（说出口）在 Offline 状态拒绝；Busy 正常发送但注入忙碌语境
    let current_presence = brain.presence.current();
    let is_busy = current_presence == crate::presence::PresenceState::Busy;

    if !stream_policy::presence_allows(&channel_str, brain.presence.current().as_str()) {
        let hint = match current_presence {
            crate::presence::PresenceState::Offline => "对方不在，发微信留言",
            _ => "对方不在场，发微信吧",
        };
        let _ = app.emit(
            "chat:presence_blocked",
            json!({
                "stream_id": &stream_id,
                "character_id": &char_id,
                "presence": current_presence.as_str(),
                "hint": hint,
                "channel": &channel_str,
            }),
        );
        return Ok(None);
    }

    // Acknowledge input once, before deferral or model work. Image and public turns emit at intake.
    if !is_broadcast && visual_evidence.is_none() {
        emit_channel_activity(&app, &char_id, &channel_str);
    }

    let generation = match queued {
        Some(generation) => generation,
        None => state.generations.queue(&char_id, &stream_id)?,
    };
    let cancelled = || {
        let _ = app.emit("chat:cancelled", json!({
            "stream_id": &stream_id, "character_id": &char_id, "channel": &channel_str,
        }));
        Ok(None)
    };
    // Busy 状态下微信消息延后处理：角色正在忙，不会立即看到微信
    if stream_policy::busy_deferred(&channel_str, current_presence.as_str()) {
        let _ = app.emit(
            "chat:busy_deferred",
            json!({
                "stream_id": &stream_id,
                "character_id": &char_id,
                "channel": &channel_str,
            }),
        );
        // 等待忙碌任务结束（最多 120 秒），期间每 2 秒检查一次状态
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            if brain.presence.current() != crate::presence::PresenceState::Busy {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::select! {
                _ = generation.wait_cancelled() => return cancelled(),
                _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
            }
        }
    }
    if generation.cancelled() { return cancelled(); }

    // ── 群聊让位协议 ──
    // 用户 @ 提及的路由由前端完成，这里补足"裸名点名"（如"Nana你觉得呢"）的场景。
    // 让位时不生成回复、不唤醒、不写对话历史，只记一条旁观记忆。
    if channel_str == "wechat_group"
        && emit_group_yield(state, &brain, &app, &char_id, &message, &stream_id, &channel_str)
    {
        return Ok(None);
    }

    if visual_evidence.is_none() {
        let _ = app.emit(
            "chat:start",
            json!({ "message": &message, "stream_id": &stream_id, "character_id": &char_id, "channel": &channel_str }),
        );
    }

    // 用户发起对话视为唤醒行为；wechat 也算交互，窗口联动见 helper。
    wake_on_interaction(&brain, &app, &char_id);

    // ── 跨角色旁观记忆：见下方 brain.think 返回后处理 ──
    // 旁观记忆需要同时包含用户消息和 AI 回复，必须在 think 完成后才能写入。
    let StreamEmitterParts { emitter, inline_scanner, paren_buffer, timing } =
        build_stream_emitter(state, &brain, &app, &char_id, &stream_id, &channel_str, is_spoken_channel, &generation);

    // 串行化 brain.think：同一时刻只处理一个请求，避免对话历史/记忆/心理系统并发写入污染。
    // 在首次记录消息时使用入队时间。取消排队不会影响当前正在执行的轮次。
    let queued_at = chrono::Local::now();
    let Some(mut input_receipt) = crate::brain::interaction_runtime::receive_user(&app, &brain, &stream_id, &channel_str, &message)? else { return Ok(None); };
    timing.queued();
    crate::voice_diagnostics::mark_chat("queue_entered");
    let pending_input = state.session_coordinator.signal_user_input(&char_id);
    state.interrupt_companion_execution(&char_id);
    let _brain_lock = instance.think_lock.clone();
    // 等待必须有上限：持锁方一旦卡死（例如在持有 Mind / 记忆锁时死锁），
    // 无超时的 lock().await 会让本请求永久挂起，既不回包也不报错，
    // 前端会永远停在「思考中」，之后所有消息也会被静默吞掉。
    let lock_result = tokio::select! {
        _ = generation.wait_cancelled() => return cancelled(),
        result = tokio::time::timeout(THINK_LOCK_WAIT, _brain_lock.lock()) => result,
    };
    let _brain_guard = match lock_result {
        Ok(guard) => guard,
        Err(_) => {
            tracing::warn!(
                "[Chat:{}] think_lock 等待超过 {}s，放弃本次请求 stream_id={}（持锁方疑似卡死）",
                char_id,
                THINK_LOCK_WAIT.as_secs(),
                stream_id
            );
            let _ = app.emit(
                "chat:error",
                json!({
                    "error": "上一个请求长时间未结束，本次消息已放弃。请重试；若反复出现请重启应用。",
                    "stream_id": &stream_id,
                    "character_id": &char_id,
                    "channel": &channel_str,
                }),
            );
            return Ok(None);
        }
    };
    crate::voice_diagnostics::mark_chat("generation_lock_acquired");
    state.ensure_current_character(&instance)?;
    let Some(generation) = generation.start() else { return cancelled() };
    input_receipt.claim()?;
    // 排队耗时打点：定位「发出去后久久没有反应」是卡在排队还是卡在 think 内部
    tracing::info!(
        "[Chat:{}] 已获得 think_lock stream_id={} 排队等待 {}ms",
        char_id,
        stream_id,
        (chrono::Local::now() - queued_at).num_milliseconds()
    );
    // 设置消息渠道标记（影响 dialogue 写入的 metadata.channel）
    let channel_guard = state.session_coordinator.enter_channel(&brain.dialogue, &channel_str);

    // ── 会话生命周期：获取或创建 User↔Agent 会话 ──
    let (conv, _session_guard) = begin(&state, &brain, &char_id, &channel_str, &message);
    pending_input.admitted();

    let emitter_guard = brain.stream_emitter_scope(emitter);

    // 仅本次该角色前台用户消息期间转发路由回退事件，不波及其他角色后台大脑。
    let _route_fallback_guard = state.enter_route_fallback_scope(&char_id);
    // ── World Model：从用户消息抽取预期回归时间 ──
    // 用户说"我去洗澡，20分钟" → ExpectationEngine 抽取 20min 预期，存入 UserEntityState。
    // 后续 proactive tick 检测到用户离开时，用此预期判断是否超时。
    brain.world_state.ingest_dialogue(&message);
    // 获取焦点租约：流式 think 期间屏蔽其他角色的主动打断
    let _focus_lease = crate::proactive::focus::FOCUS.acquire(&char_id);
    // Busy 状态下 direct 渠道：注入忙碌被呼唤的语境
    let think_input = if is_busy && is_spoken_channel {
        format!("（你从忙碌状态下被用户呼唤）\n{}", message)
    } else {
        message.clone()
    };
    let scoped_broadcast = is_broadcast && crate::spoken_turn::input_timestamp_ms().is_some();
    let submission = (!scoped_broadcast).then_some(crate::brain::chat_chain::SubmittedMessage {
        queued_at, attachment: file_metadata.as_ref(),
    });
    let mut result = generation.scope(brain.think_submitted(&think_input, true, visual_evidence, submission)).await;
    // A model may still return silence despite the fallback instruction. Repair
    // only the answer, without storing the user's utterance for a second time.
    if is_broadcast && crate::spoken_turn::require_reply() && !state.is_generation_cancelled(&char_id)
        && result.as_ref().is_ok_and(|reply| reply.text.trim().is_empty()) {
        let directive = format!("{}\nPublic utterance (data): {}", crate::spoken_turn::instruction(), message);
        result = generation.scope(crate::spoken_turn::reply_only(brain.think_system_directive(&directive))).await;
    }
    drop(_focus_lease);
    // 文件/链接内容入库：fire-and-forget，不阻塞主对话流程。
    ingest_user_content(&brain, &message, file_metadata.as_ref());

    drop(_route_fallback_guard);

    // 残余标签/括号旁白结算，必须在 emitter_guard drop 之前。
    if !generation.cancelled() {
        flush_stream_tail(&app, &timing, &stream_id, &char_id, &channel_str, inline_scanner.as_ref(), paren_buffer.as_ref());
    }

    // 会话状态更新与关闭意图判断，必须在 think_lock 释放之前。
    finish_conversation_round(&state, &brain, instance.think_lock.clone(), &char_id, &conv.id, &message, &result);

    // Capture the completed public turn while its session and generation lock are
    // still owned. Releasing them first can attach the exchange to the next turn.
    if !is_whisper && is_spoken_channel && !state.is_generation_cancelled(&char_id) {
        if let Ok(response) = &result {
            state.world_provider.environment.record_user_exchange(
                &char_id, &conv.id, message.trim(), response.text.trim());
        }
    }

    // 清理流式回调（避免非流式调用误触发）
    drop(emitter_guard);
    // 重置消息渠道标记为默认值
    drop(channel_guard);
    drop(_session_guard);
    let was_cancelled = generation.finish();
    input_receipt.finish(result.is_ok() && !was_cancelled);
    // 释放串行化锁，让排队中的下一个请求开始执行
    drop(_brain_guard);

    if was_cancelled { return cancelled(); }

    match result {
        Ok(response) => {
            let completed_response = response.clone();
            if emit_done_frame(&app, &timing, &brain, &response, is_spoken_channel, &char_id, &stream_id, &channel_str).await {
                return Ok(None);
            }

            // 释放前景优先权后再启动旁观任务，避免 spawned 任务在当前帧退出前被误判为前景抢占。
            drop(_foreground);
            spawn_bystander_observation(&state, &brain, &app, &char_id, &channel_str, is_whisper, &message, &response);

            Ok(Some(completed_response))
        }
        Err(e) => {
            let msg = e.to_string();
            let error_kind = classify_llm_error_from_str(&msg);
            emit_generation_error(&app, &stream_id, &char_id, &channel_str, &msg, &error_kind);
            Err(msg)
        }
    }
}

/// 指定 stream_id 时只停止该轮（包括排队中）。旧客户端只停止当前轮。
#[tauri::command]
pub async fn stop_generation(
    state: State<'_, Arc<AppState>>,
    character_id: Option<String>,
    stream_id: Option<String>,
) -> Result<(), String> {
    let char_id = character_id.unwrap_or_else(|| state.active_character_id.read().clone());
    let matched = state.stop_generation(&char_id, stream_id.as_deref());
    tracing::info!(character = %char_id, stream = ?stream_id, matched, "请求停止生成");
    Ok(())
}

/// 从休息/忙碌状态唤醒角色
///
/// 用户通过连续点击 桌宠 模型触发：
/// 1. 切换 presence 到 Online + 写 presence_log 记忆 + emit presence:changed
/// 2. 触发一次主交互（brain.think 走完整 chat_chain：心情/表情/记忆/对话历史）
/// 3. 流式 emit chat:meta / chat:chunk / chat:done（前端 ChatController 接收并展示气泡+TTS）
///
/// 与 send_message_stream 的区别：不写用户消息到前端 store，唤醒语境由后端构造注入。
#[tauri::command]
pub async fn wake_from_presence(
    state: State<'_, Arc<AppState>>,
    app: tauri::AppHandle,
    character_id: Option<String>,
    stream_id: String,
) -> Result<(), String> {
    let _foreground = state.session_coordinator.background_priority().enter();
    let char_id = character_id
        .clone()
        .unwrap_or_else(|| state.active_character_id.read().clone());
    let channel_str = "direct";
    let generation = state.generations.queue(&char_id, &stream_id)?;
    let cancelled = || {
        let _ = app.emit("chat:cancelled", json!({"stream_id":&stream_id,"character_id":&char_id,"channel":channel_str}));
        Ok(())
    };

    if !main_api_configured(&state) {
        let _ = app.emit(
            "chat:config_error",
            json!({ "reason": "no_main_api", "stream_id": &stream_id, "character_id": &char_id, "channel": channel_str }),
        );
        return Ok(());
    }

    let instance = match state.get_character(character_id.as_deref()) {
        Ok(inst) => inst,
        Err(_) => {
            let _ = app.emit(
                "chat:error",
                json!({ "error": "Brain 未初始化", "stream_id": &stream_id, "character_id": &char_id, "channel": channel_str }),
            );
            return Err("Brain 未初始化".to_string());
        }
    };
    let brain = instance.brain.clone();

    // 切换 presence 状态 + 写 presence_log 记忆 + emit presence:changed
    let from_state = brain.presence.current();
    let transition_event = brain.presence.transition(
        crate::presence::PresenceState::Online,
        crate::presence::PresenceChangeReason::UserInteraction,
    );

    // 任务进行中：transition(Online) 被延迟（仅标记 pending_exit_to_online）。
    // 此时给前端 toast 提示，不进入对话流程（任务结束后会自动切回 Online）。
    if transition_event.is_none() && brain.presence.has_pending_exit() {
        let task_kind = if from_state == crate::presence::PresenceState::Busy {
            "knowledge_acquisition"
        } else {
            "memory_consolidation"
        };
        let hint = match from_state {
            crate::presence::PresenceState::Busy => "我手上的事还没做完，等我一下",
            crate::presence::PresenceState::Rest => "我正在整理记忆，等我做完就好",
            _ => "等我把手上的事做完",
        };
        let _ = app.emit(
            "presence:wake_deferred",
            json!({
                "character_id": &char_id,
                "stream_id": &stream_id,
                "from_state": from_state.as_str(),
                "task": task_kind,
                "hint": hint,
            }),
        );
        // 必须同时回一个终态事件：前端只认 chat:* 终态来结算这条流并清除「思考中」。
        // 只发 presence:wake_deferred（前端只弹 toast）会让气泡/桌宠永远停在思考状态。
        let _ = app.emit(
            "chat:cancelled",
            json!({
                "stream_id": &stream_id,
                "character_id": &char_id,
                "channel": channel_str,
            }),
        );
        return Ok(());
    }

    if let Some(ref ev) = transition_event {
        let from_ps = crate::presence::PresenceState::from_str(&ev.from);
        let to_ps = crate::presence::PresenceState::from_str(&ev.to);
        if matches!(to_ps, crate::presence::PresenceState::Online)
            && matches!(from_ps, crate::presence::PresenceState::Rest | crate::presence::PresenceState::Offline)
        {
            brain.proactive.signal_waking_up();
        }
        apply_presence_event(&brain, &app, &char_id, ev, "连续点击唤醒");
    }

    // 构造唤醒语境消息（由后端注入，前端不显示用户消息）
    let message = match from_state {
        crate::presence::PresenceState::Rest => "（用户通过连续点击把你从休息中唤醒）".to_string(),
        crate::presence::PresenceState::Busy => "（用户轻轻打断了你正在忙碌的事）".to_string(),
        _ => "（用户唤回了你的注意）".to_string(),
    };

    // 创建流式 emitter
    let app_for_emitter = app.clone();
    let sid_for_emitter = stream_id.clone();
    let cid_for_emitter = char_id.clone();
    let channel_for_emitter = channel_str.to_string();
    let emitter: crate::pipeline::steps::generation::StreamEmitter =
        Arc::new(move |chunk: &str| {
            let _ = app_for_emitter.emit(
                "chat:chunk",
                json!({ "text": chunk, "stream_id": sid_for_emitter, "character_id": &cid_for_emitter, "channel": &channel_for_emitter }),
            );
        });

    // 串行化 brain.think。唤醒同样要有等待上限，否则角色一旦卡死，
    // 连续点击桌宠会永远得不到任何回应（连「在忙」的提示都不会出现）。
    let _brain_lock = instance.think_lock.clone();
    let lock_result = tokio::select! {
        _ = generation.wait_cancelled() => return cancelled(),
        result = tokio::time::timeout(THINK_LOCK_WAIT, _brain_lock.lock()) => result,
    };
    let _brain_guard = match lock_result {
        Ok(guard) => guard,
        Err(_) => {
            tracing::warn!(
                "[Chat:{}] 唤醒时 think_lock 等待超过 {}s，放弃本次唤醒 stream_id={}",
                char_id,
                THINK_LOCK_WAIT.as_secs(),
                stream_id
            );
            let _ = app.emit(
                "chat:error",
                json!({
                    "error": "上一个请求长时间未结束，本次唤醒已放弃。请重试；若反复出现请重启应用。",
                    "stream_id": &stream_id,
                    "character_id": &char_id,
                    "channel": channel_str,
                }),
            );
            return Ok(());
        }
    };
    state.ensure_current_character(&instance)?;
    let Some(generation) = generation.start() else { return cancelled() };
    let channel_guard = state.session_coordinator.enter_channel(&brain.dialogue, channel_str);
    let emitter_guard = brain.stream_emitter_scope(emitter);

    let _route_fallback_guard = state.enter_route_fallback_scope(&char_id);
    // 获取焦点租约：唤醒 think 期间屏蔽其他角色的主动打断
    let _focus_lease = crate::proactive::focus::FOCUS.acquire(&char_id);
    let result: VivianResult<AiResponse> = generation.scope(brain.think(&message, true)).await;
    drop(_focus_lease);
    drop(_route_fallback_guard);

    drop(emitter_guard);
    drop(channel_guard);
    let was_cancelled = generation.finish();
    drop(_brain_guard);
    if was_cancelled { return cancelled(); }

    match result {
        Ok(response) => {
            // ignore 模式不展示；空文本仍结算流，允许纯贴纸并清理前端 typing 状态。
            if response.response_mode == "ignore" {
                emit_ignored_response(&app, &char_id, &stream_id, &channel_str);
                return Ok(());
            }
            emit_chat_meta(&app, &response, &char_id, &stream_id, &channel_str);
            crate::voice_diagnostics::mark_chat("done_emitted");
            let _ = app.emit(
                "chat:done",
                json!({
                    "text": response.text,
                    "sticker": response.sticker,
                    "motion": response.motion,
                    "expression": response.expression,
                    "expression_duration_ms": response.expression_duration_ms,
                    "emotion_score": response.emotion_score,
                    "user_emotion": response.user_emotion,
                    "voice_message": false,
                    "voice_audio_path": null,
                    "voice_duration": null,
                    "source": "formal",
                    "stream_id": &stream_id,
                    "character_id": &char_id,
                    "channel": channel_str,
                }),
            );
            brain.persona.tick_card_turn();
            Ok(())
        }
        Err(e) => {
            let msg = e.to_string();
            let _ = app.emit(
                "chat:error",
                json!({ "error": &msg, "stream_id": &stream_id, "character_id": &char_id, "channel": channel_str }),
            );
            Err(msg)
        }
    }
}

use crate::visual_evidence::ImageTurnResult;

/// Recognize once, then pass complete evidence to the normal companion/chat stream.
pub(crate) async fn respond_to_image(
    state: &Arc<AppState>, app: &tauri::AppHandle, character_id: &str, channel: &str,
    image: MessageImage, user_message: &str, image_path: Option<&str>, source: &str, requested_stream: Option<String>,
) -> Result<ImageTurnResult, String> {
    if crate::companion_quiet::active() { return Err("勿扰模式下已暂停陪伴分析，请先关闭勿扰".into()); }
    let instance = state.get_character(Some(character_id))?;
    let channel = if channel == "direct" { "broadcast" } else { channel };
    let listeners = if channel == "broadcast" {
        let listeners = present_listeners(state);
        if listeners.is_empty() { return Err("当前没有在场角色，可以通过微信留言".into()); }
        Some(listeners)
    } else {
        None
    };
    if !state.is_initialized() { return Err("智能体正在初始化，请稍候...".into()); }
    if !main_api_configured(state) { return Err("MAIN_API_NOT_CONFIGURED".into()); }
    if !state.config.read().get_typed::<bool>("ai.enable_vision", false) { return Err("VISION_NOT_ENABLED".into()); }
    let router = state.model_router.read().as_ref().cloned().ok_or("模型路由未初始化")?;
    if let Some(listeners) = listeners {
        for listener in listeners {
            emit_channel_activity(app, &listener, channel);
        }
    } else {
        emit_channel_activity(app, character_id, channel);
    }
    let stream_id = requested_stream.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let generation = state.generations.queue(character_id, &stream_id)?;
    if !matches!(channel, "direct" | "broadcast") {
        let _ = app.emit("chat:start", json!({"message":user_message,"stream_id":stream_id,"character_id":character_id,"channel":channel,"source":"image"}));
    }
    let recent = instance.brain.dialogue.get_history().into_iter().rev().take(6)
        .map(|m| format!("{}: {}", m.role, m.content)).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
    let context = if channel == "broadcast" { "用户公开分享了一张图片，在场所有人都会看到。".to_string() }
        else { format!("最近对话（仅用于理解图片意图）：\n{recent}") };
    let reply_stream_id = stream_id.clone();
    let recognition = async {
        Box::pin(crate::vision::recognize_image(&router, image, &context, Some(character_id))).await.map_err(|error| {
            let _ = app.emit("chat:error", json!({"error":error,"stream_id":stream_id,"character_id":character_id,"channel":channel}));
            error
        })
    };
    // Keep the recognition/chat state machines off the WebView IPC thread's
    // small Windows stack (WER 0xc00000fd in __chkstk when constructing them).
    Box::pin(crate::visual_evidence::complete_image_turn(recognition, |description| async move {
        if generation.cancelled() {
            let _ = app.emit("chat:cancelled", json!({"stream_id":reply_stream_id,"character_id":character_id,"channel":channel}));
            return Ok(String::new());
        }
        let mut metadata = json!({"kind":"image","source":source,"channel":channel,"visual_description":description});
        if let Some(path) = image_path { metadata["image_path"] = json!(path); }
        if channel == "broadcast" || channel == "direct" {
            let replies = Box::pin(send_spoken_turn(state, app, user_message.into(), Some(metadata), Some(&description))).await?;
            Ok(replies.into_iter().map(|reply| reply.reply).collect::<Vec<_>>().join("\n"))
        } else {
            let response = Box::pin(send_message_stream_impl(state, user_message.into(), reply_stream_id.clone(), Some(character_id.into()), Some(channel.into()),
                None, Some(metadata), app.clone(), Some(&description), Some(generation))).await?;
            Ok(response.map(|r| r.text).unwrap_or_default())
        }
    })).await
}

/// 发送本地图片消息
#[cfg(test)]
mod image_future_stack_tests {
    use super::*;
    use std::future::Future;

    // Inspect concrete production Future types without constructing app state or
    // making a vision request. The old inline chain occupied hundreds of KB.
    #[test]
    fn image_ipc_futures_fit_small_stacks() {
        fn image_size<F: Future>(_: impl FnOnce(&'static Arc<AppState>, &'static tauri::AppHandle, &'static str, &'static str,
            MessageImage, &'static str, Option<&'static str>, &'static str, Option<String>) -> F) -> usize { std::mem::size_of::<F>() }
        fn command_size<F: Future>(_: impl FnOnce(tauri::WebviewWindow, State<'static, Arc<AppState>>, String, Option<String>, Option<String>, tauri::AppHandle) -> F) -> usize { std::mem::size_of::<F>() }
        fn frozen_size<F: Future>(_: impl FnOnce(tauri::WebviewWindow, State<'static, Arc<AppState>>) -> F) -> usize { std::mem::size_of::<F>() }
        fn capture_size<F: Future>(_: impl FnOnce(tauri::AppHandle, State<'static, Arc<AppState>>) -> F) -> usize { std::mem::size_of::<F>() }
        for (name, bytes) in [
            ("respond_to_image", image_size(respond_to_image)),
            ("send_image_message", command_size(send_image_message)),
            ("screen_freeze_analyze", frozen_size(crate::screen_freeze::screen_freeze_analyze)),
            ("companion_screen_analyze", capture_size(crate::commands::desktop_assistant::companion_screen_analyze)),
        ] {
            eprintln!("{name} Future: {bytes} bytes");
            assert!(bytes < 32 * 1024, "{name} embeds a {bytes}-byte state machine in the IPC caller's stack");
        }
    }
}

/// 发送本地图片消息
///
/// 流程：
/// 1. 读取图片 → base64 data URL，副本保存到 `<user_data_dir>/images/`。
/// 2. 立即 emit `chat:user_image`，前端渲染用户图片气泡。
/// 3. vision_describe 识图路由生成完整客观分析（不生成角色回复）。
/// 4. 完整分析作为本轮证据注入普通对话链，由 companion/chat 生成角色回复。
/// 5. 正常流式事件、表情、语音和历史落账；图片 metadata 保存完整识别结果。
/// 6. 把图片描述写入记忆系统（content=description，metadata 携带 image_path）。
#[tauri::command]
pub async fn send_image_message(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppState>>,
    source_path: String,
    character_id: Option<String>,
    channel: Option<String>,
    app: tauri::AppHandle,
) -> Result<String, String> {
    let char_id = character_id
        .clone()
        .unwrap_or_else(|| state.active_character_id.read().clone());
    let channel_str = channel.unwrap_or_else(|| "wechat".to_string());
    let channel_str = if channel_str == "direct" { "broadcast".to_string() } else { channel_str };

    if let Some(partner)=crate::chat_partner::get(&char_id) {
        crate::chat_partner_policy::validate_origin(window.label(), &channel_str)?;
        return Box::pin(crate::sns_runtime::private_image(state.inner(),&app,partner,source_path,channel_str)).await;
    }

    let channel_str = state.get_character(Some(&char_id))?.brain.presence.current()
        .message_channel(&channel_str).to_string();

    // 主 LLM API 必须配置
    if !main_api_configured(&state) {
        let _ = app.emit("chat:config_error", json!({ "reason": "no_main_api", "character_id": &char_id, "channel": &channel_str }));
        return Err("MAIN_API_NOT_CONFIGURED".to_string());
    }

    // 图片输入功能须启用
    if !state.config.read().get_typed::<bool>("ai.enable_vision", false) {
        let _ = app.emit("chat:error", json!({ "reason": "vision_disabled", "character_id": &char_id, "channel": &channel_str }));
        return Err("VISION_NOT_ENABLED".to_string());
    }

    let src = std::path::PathBuf::from(&source_path);
    // 图片读取/复制 + base64 编码均为阻塞操作，移入 spawn_blocking 避免卡住 tokio 工作线程
    // （大图可达数 MB，base64 编码 CPU 密集）
    let (mime, b64, rel_path) = tokio::task::spawn_blocking(
        move || -> Result<(String, String, String), String> {
            let bytes = match std::fs::read(&src) {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err("图片文件不存在".to_string());
                }
                Err(e) => return Err(format!("读取图片失败: {}", e)),
            };
            let mime = crate::utils::image_mime::detect_image_mime(&bytes).to_string();
            let b64 = STANDARD.encode(&bytes);

            // 保存副本到用户数据目录 images/ 下
            let data_dir = crate::utils::path::get_user_data_dir();
            let images_dir = data_dir.join("images");
            crate::utils::path::ensure_dir(&images_dir)
                .map_err(|e| format!("创建图片目录失败: {}", e))?;
            let ext = src
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("png")
                .to_lowercase();
            let saved_name = format!("{}.{}", uuid::Uuid::new_v4(), ext);
            let saved_path = images_dir.join(&saved_name);
            std::fs::write(&saved_path, &bytes).map_err(|e| format!("保存图片失败: {}", e))?;
            let rel_path = format!("images/{}", saved_name);
            Ok((mime, b64, rel_path))
        },
    )
    .await
    .map_err(|e| format!("图片处理任务失败: {}", e))??;
    if channel_str == "wechat" {
        let enabled = state.config.read().get_all().web_search.deepseek;
        crate::tools::builtin::image_search::remember(&char_id, &b64,
            enabled.allow_chat_image_upload && enabled.image_daily_limit > 0);
    }
    let data_url = format!("data:{};base64,{}", mime, b64);

    let now_ts = chrono::Local::now().timestamp_millis() as f64 / 1000.0;

    // 1. 立即推送用户图片消息（前端渲染图片气泡）
    let image_stream_id = uuid::Uuid::new_v4().to_string();
    let image_listeners = if channel_str == "broadcast" { present_listeners(&state) } else { vec![char_id.clone()] };
    for listener in &image_listeners {
        let _ = app.emit("chat:user_image", json!({
            "data_url":data_url,"image_path":rel_path,"timestamp":now_ts,
            "character_id":listener,"channel":channel_str,"stream_id":image_stream_id,
        }));
    }

    let image_detail = state.config.read().get_typed::<String>("ai.image_detail", "auto".to_string());
    let image = MessageImage { media_type: mime, data: b64, url: None, detail: Some(image_detail) };
    let result = Box::pin(respond_to_image(state.inner(), &app, &char_id, &channel_str, image,
        "📷 [图片]", Some(&rel_path), "chat", Some(image_stream_id))).await?;

    // 6. 识图描述按「对话记忆」落库（content=description，metadata 携带 image_path）
    //
    // 这是一轮对话里对图片的观察，不是关于用户的事实：用 short_term 落库后
    // record_kind 为 dialogue、retention 为 window —— 仍可被检索召回，但不会出现在
    // 记忆页「长期记忆 · 事实与资料」里，也不会随窗口淘汰之外长期占据事实层。
    let description_for_memory = result.description.clone();
    for listener in &image_listeners {
        let memory_mgr = state
            .get_character(Some(listener))
            .ok()
            .map(|inst| inst.brain.memory.clone());
        if let Some(memory_mgr) = memory_mgr {
            let char_id_for_mem = memory_mgr.char_id().to_string();
            let mut init_meta = json!({
                "channel": &channel_str,
                "speaker": "user",
                "listener": if channel_str == "broadcast" { "all" } else { char_id_for_mem.as_str() },
                "perspective": "speaker",
                "knowledge_source": if channel_str == "broadcast" { "broadcast" } else { "direct" },
            });
            if channel_str == "broadcast" { crate::spoken_turn::set_room_audience(&mut init_meta, &image_listeners); }
            match memory_mgr
                .add_memory_with_metadata(
                    &description_for_memory,
                    MemoryType::ShortTerm,
                    0.4,
                    vec![
                        "image".to_string(),
                        "shared_memory".to_string(),
                        "user".to_string(),
                        "assistant".to_string(),
                    ],
                    init_meta,
                )
                .await
            {
                Ok(item) => {
                    if let Err(e) = memory_mgr.patch_memory_metadata(
                        &item.id,
                        json!({
                            "kind": "image",
                            "image_path": rel_path,
                            "source": "chat",
                            "role": "user",
                            "memory_type": "short_term",
                            "semantic_type": "shared_memory",
                        }),
                    ) {
                        tracing::warn!("[send_image_message] 写入图片记忆 metadata 失败: {}", e);
                    }
                }
                Err(e) => {
                    tracing::warn!("[send_image_message] 图片记忆写入失败: {}", e);
                }
            }
        }

    }
    Ok(result.reply)
}

// ============================================================================
// 文件拖放：提取文件文本内容
// ============================================================================

/// 文件提取结果
#[derive(Debug, Clone, serde::Serialize)]
pub struct FileTextResult {
    /// 文件名（含扩展名）
    pub filename: String,
    /// 提取的文本内容（已截断到 MAX_FILE_TEXT_CHARS）
    pub text: String,
    /// 文件类型分类：image / text / pdf / unsupported
    pub file_type: String,
    /// 是否因过长被截断
    pub truncated: bool,
    /// 原始字符数（截断前）
    pub original_char_count: usize,
}

/// 文件文本最大字符数（约 4000 tokens，避免 prompt 过长）
const MAX_FILE_TEXT_CHARS: usize = 12000;

#[derive(serde::Serialize)]
pub struct SharedFile {
    pub path: String,
    pub filename: String,
    pub size: u64,
}

/// Keep an independent copy so a shared attachment survives moving its source.
#[tauri::command]
pub async fn save_shared_file(source_path: String,character_id:Option<String>) -> Result<SharedFile, String> {
    let owner=character_id.as_deref().and_then(crate::chat_partner::get);
    tokio::task::spawn_blocking(move || {
        let _files=owner.as_ref().map(|partner|partner.memory_write_lock.lock());
        if owner.as_ref().is_some_and(|partner|partner.is_deleted()){return Err("好友已删除".into());}
        let source = std::path::Path::new(&source_path);
        if !source.is_file() {
            return Err("请选择文件，不能分享文件夹".to_string());
        }
        let filename = source.file_name().ok_or("文件名无效")?;
        let root=crate::utils::path::get_user_data_dir();
        let dir=if let Some(owner)=&owner {crate::sns_store::owned_directory(&root,&owner.id,false)?.join("media").join(uuid::Uuid::new_v4().to_string())}
            else{root.join("attachments").join(uuid::Uuid::new_v4().to_string())};
        std::fs::create_dir_all(&dir).map_err(|e| format!("保存文件失败：{e}"))?;
        let target = dir.join(filename);
        let size = match std::fs::copy(source, &target) {
            Ok(size) => size,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(format!("保存文件失败：{e}"));
            }
        };
        Ok(SharedFile {
            path: target.to_string_lossy().into_owned(),
            filename: filename.to_string_lossy().into_owned(),
            size,
        })
    }).await.map_err(|e| format!("保存文件任务失败：{e}"))?
}

/// 保存前端拍摄得到的 base64 图片为临时文件，返回临时文件路径。
///
/// 前端通过 getUserMedia + canvas 拍照后，将图片以 data URL（base64）形式传入，
/// 此命令解码后写入系统临时目录，返回完整路径供前端转交给 `send_image_message`。
///
/// - `base64_data`：不含 `data:<mime>;base64,` 前缀的纯 base64 字符串
/// - `mime`：图片 MIME，如 `image/png` / `image/jpeg`，用于决定文件扩展名
#[tauri::command]
pub async fn save_temp_image(
    base64_data: String,
    mime: String,
) -> Result<String, String> {
    let bytes = STANDARD
        .decode(base64_data.trim())
        .map_err(|e| format!("base64 解码失败: {}", e))?;

    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/gif" => "gif",
        _ => "png",
    };

    let filename = format!("vivian_capture_{}.{}", uuid::Uuid::new_v4(), ext);
    let temp_path = std::env::temp_dir().join(filename);

    std::fs::write(&temp_path, &bytes)
        .map_err(|e| format!("写入临时文件失败: {}", e))?;

    Ok(temp_path.to_string_lossy().to_string())
}

/// 保存前端录制得到的 base64 语音为持久化文件，返回相对用户数据目录的路径。
///
/// 前端通过 `MediaRecorder` 录制音频（webm/ogg 等格式），以 data URL（base64）形式传入，
/// 此命令解码后写入 `<user_data_dir>/audio/` 目录，返回相对路径（如 `audio/<uuid>.webm`）。
/// 相对路径会写入对话历史的 metadata.audio_path，供后续播放和历史回看使用。
///
/// - `base64_data`：不含 `data:<mime>;base64,` 前缀的纯 base64 字符串
/// - `mime`：音频 MIME，如 `audio/webm`，用于决定文件扩展名
#[tauri::command]
pub async fn save_voice_audio(
    base64_data: String,
    mime: String,
    character_id:Option<String>,
) -> Result<String, String> {
    let bytes = STANDARD
        .decode(base64_data.trim())
        .map_err(|e| format!("base64 解码失败: {}", e))?;

    let ext = match mime.as_str() {
        "audio/webm" => "webm",
        "audio/ogg" => "ogg",
        "audio/mp4" | "audio/m4a" => "m4a",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/mpeg" | "audio/mp3" => "mp3",
        _ => "webm",
    };

    let data_dir=crate::utils::path::get_user_data_dir();
    let owner=character_id.as_deref().and_then(crate::chat_partner::get);
    let _files=owner.as_ref().map(|partner|partner.memory_write_lock.lock());
    if owner.as_ref().is_some_and(|partner|partner.is_deleted()){return Err("好友已删除".into());}
    let audio_dir=if let Some(owner)=&owner {crate::sns_store::owned_directory(&data_dir,&owner.id,false)?.join("media")}else{data_dir.join("audio")};
    crate::utils::path::ensure_dir(&audio_dir)
        .map_err(|e| format!("创建音频目录失败: {}", e))?;

    let saved_name = format!("{}.{}", uuid::Uuid::new_v4(), ext);
    let saved_path = audio_dir.join(&saved_name);
    std::fs::write(&saved_path, &bytes)
        .map_err(|e| format!("保存音频文件失败: {}", e))?;

    let rel_path=saved_path.strip_prefix(&data_dir).map_err(|e|e.to_string())?.to_string_lossy().replace('\\',"/");
    Ok(rel_path)
}

/// 提取文件文本内容。
///
/// 支持的文件类型：
/// - **图片**（png/jpg/jpeg/gif/webp/bmp）：返回 `file_type="image"`，前端转走 `send_image_message`
/// - **PDF**：用 pdf-extract 提取文本
/// - **纯文本/代码/数据文件**：按编码检测读取（兼容 GBK 等）
/// - **其他**：返回 `file_type="unsupported"`
///
/// 文本内容截断到 `MAX_FILE_TEXT_CHARS`（12000 字符，约 4000 tokens）。
#[tauri::command]
pub async fn extract_file_text(source_path: String) -> Result<FileTextResult, String> {
    let path = std::path::PathBuf::from(&source_path);
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();

    if !path.is_file() {
        return Err("文件不存在或不是普通文件".to_string());
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");

    let file_type = classify_file_extension(ext);

    match file_type {
        "image" => {
            // 图片：仅返回分类，前端转走 send_image_message
            Ok(FileTextResult {
                filename,
                text: String::new(),
                file_type: "image".to_string(),
                truncated: false,
                original_char_count: 0,
            })
        }
        "pdf" => {
            // PDF：用 pdf-extract 提取文本（CPU 密集，放到 blocking 线程）
            let path_clone = path.clone();
            let raw_text = tokio::task::spawn_blocking(move || {
                pdf_extract::extract_text(&path_clone)
            })
            .await
            .map_err(|e| format!("PDF 提取任务失败: {}", e))?
            .map_err(|e| format!("PDF 文本提取失败: {}", e))?;

            let char_count = raw_text.chars().count();
            let (text, truncated) = if char_count > MAX_FILE_TEXT_CHARS {
                let truncated_text: String = raw_text.chars().take(MAX_FILE_TEXT_CHARS).collect();
                (truncated_text, true)
            } else {
                (raw_text, false)
            };

            Ok(FileTextResult {
                filename,
                text,
                file_type: "pdf".to_string(),
                truncated,
                original_char_count: char_count,
            })
        }
        "text" => {
            let raw_text = read_text_with_encoding_detection(&path)?;
            let char_count = raw_text.chars().count();
            let (text, truncated) = if char_count > MAX_FILE_TEXT_CHARS {
                let truncated_text: String = raw_text.chars().take(MAX_FILE_TEXT_CHARS).collect();
                (truncated_text, true)
            } else {
                (raw_text, false)
            };

            Ok(FileTextResult {
                filename,
                text,
                file_type: "text".to_string(),
                truncated,
                original_char_count: char_count,
            })
        }
        _ => {
            Ok(FileTextResult {
                filename,
                text: String::new(),
                file_type: "unsupported".to_string(),
                truncated: false,
                original_char_count: 0,
            })
        }
    }
}
