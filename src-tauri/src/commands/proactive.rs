//! 主动交互命令 - 状态查询、手动触发与消息消费

use std::sync::Arc;

use once_cell::sync::Lazy;
use parking_lot::RwLock;
use serde_json::{json, Value};
use tauri::{Emitter, Manager, State};

use crate::cross_character::{build_speaker_prefix, generate_cross_stream_id, CrossCharacterRequest, CROSS_CHARACTER_BUS};
use crate::messages::{MessageMeta, MessageSource};
use crate::proactive::{OnlineCompanion, TickContext};
use crate::state::AppState;
use crate::types::response::ChatMessage;
use crate::tools::builtin::send_chat_message_tool::deliver_chat_message;

fn retain_topic_channel(char_id: &str, presence: crate::presence::PresenceState, messages: &mut Vec<crate::proactive::ProactiveAction>) {
    use crate::proactive::DeliveryChannel;
    let brain = crate::character_registry::get_brain(char_id);
    let public_speech_in_presence = presence.is_in_presence() && messages.iter().any(|action| action.is_room_speech());
    // Presence overrides an existing direct topic, including messages queued before a transition.
    if presence != crate::presence::PresenceState::Online && !public_speech_in_presence {
        for action in messages.iter_mut().filter(|a| a.listener.as_deref().is_none_or(|listener| listener == "user")) {
            action.delivery_channel = DeliveryChannel::ChatWindow;
        }
        crate::conversation::CONVERSATION_MANAGER.set_user_channel(char_id, "wechat");
    }
    let mut channel = crate::conversation::CONVERSATION_MANAGER.user_channel(char_id)
        .map(|c| if c == "wechat" { DeliveryChannel::ChatWindow } else { DeliveryChannel::Bubble });
    messages.retain(|a| {
        if a.is_room_speech() && (!presence.is_in_presence() || channel == Some(DeliveryChannel::ChatWindow)) {
            if let Some(brain) = &brain { brain.proactive.ack_outbox(a); }
            return false;
        }
        if brain.as_ref().is_some_and(|brain|!brain.mind.personal.contact_allowed(&a.content)){return false;}
        if a.wakeup_id.as_deref().is_some_and(|id| !crate::proactive::wakeup::get_scheduler(char_id).is_due(id, chrono::Utc::now().timestamp() as f64)) { return false; }
        let expected = channel.get_or_insert(a.delivery_channel);
        // A user may have changed channels while generation was in flight. Drop stale prose;
        // never deliver it in a different medium or switch the user's current topic back.
        *expected == a.delivery_channel
    });
}

fn proactive_speech_metadata(
    action: &crate::proactive::ProactiveAction, speaker: &str, session_id: &str, room: &[String],
) -> Value {
    let (channel, listener, source) = if action.is_room_speech() {
        ("broadcast", "all", "broadcast")
    } else if action.delivery_channel == crate::proactive::DeliveryChannel::ChatWindow {
        ("wechat", "user", "direct")
    } else {
        ("proactive", "user", "direct")
    };
    let mut metadata = json!({
        "channel": channel, "speaker": speaker, "listener": listener, "perspective": "speaker",
        "knowledge_source": source, "session_id": session_id,
    });
    if action.is_room_speech() { crate::spoken_turn::set_room_audience(&mut metadata, room); }
    metadata
}

fn remember_delivered_channel(char_id: &str, action: &crate::proactive::ProactiveAction) -> String {
    let manager = &crate::conversation::CONVERSATION_MANAGER;
    let session = manager.start_or_continue("user", char_id, &action.content)
        .unwrap_or_else(|| manager.force_new_session("user", char_id, &action.content));
    let channel = if action.delivery_channel == crate::proactive::DeliveryChannel::ChatWindow { "wechat" } else { "direct" };
    manager.set_user_channel(char_id, channel);
    session.id
}

fn deliverable_proactive_action(action: &crate::proactive::ProactiveAction) -> bool {
    if action.trigger == "system_pressure" || action.trigger == "pressure" { return false; }
    if action.work_notice_id.as_deref().is_some_and(|id| !crate::brain::work_notices::global().has_alert(id)) {
        return false;
    }

    !action.content.trim().is_empty()
        && (!matches!(action.content_type, crate::proactive::ContentType::Share)
            || action.value_score.unwrap_or(0.0) >= crate::proactive::SHARE_VALUE_THRESHOLD)
}

/// 合并投递：同一渠道的多条待投递内容折叠为一条用户可见消息。
///
/// 队列里积压多条 pending（跨 tick 顺延、播放冲突回队等）时，逐条连发等于
/// 一次打断连着一次打断；折叠成一条后，打扰计数、注意力预算与回应率分母
/// 都按"一条消息"计——组内代表条目（第一条）`visible=true`，其余条目只做
/// 队列与去重记账。记忆仍逐条按原文记录，会话归属取代表条目。
///
/// 返回与 `actions` 对齐的会话 ID 列表（供记忆写入配对）。
fn deliver_user_messages_merged(
    app: &tauri::AppHandle,
    state: &AppState,
    brain: &crate::brain::Brain,
    actions: &[crate::proactive::ProactiveAction],
    spoken_at: f64,
    room: &[String],
) -> Result<Vec<String>, String> {
    use crate::proactive::DeliveryChannel;
    let char_id = brain.char_id.as_str();
    // 按渠道分组，保持入队顺序；跨渠道不折叠。
    let mut groups: Vec<((DeliveryChannel, bool), Vec<usize>)> = Vec::new();
    for (i, action) in actions.iter().enumerate() {
        let scope = (action.delivery_channel, action.is_room_speech());
        match groups.iter_mut().find(|(key, _)| *key == scope) {
            Some((_, idxs)) => idxs.push(i),
            None => groups.push((scope, vec![i])),
        }
    }
    let mut sessions: Vec<String> = vec![String::new(); actions.len()];
    let mut visible: Vec<bool> = vec![false; actions.len()];
    for ((channel, public), idxs) in &groups {
        let first = idxs[0];
        visible[first] = true;
        let session_id = remember_delivered_channel(char_id, &actions[first]);
        for &i in idxs {
            sessions[i] = session_id.clone();
        }
        // 折叠内容：去空、去完全重复，空行分隔。
        let mut parts: Vec<String> = Vec::new();
        for &i in idxs {
            let clean = crate::utils::strip_markdown_syntax(&actions[i].content);
            let clean = clean.trim().to_string();
            if !clean.is_empty() && !parts.contains(&clean) {
                parts.push(clean);
            }
        }
        if parts.is_empty() {
            continue;
        }
        let content = parts.join("\n\n");
        if *channel == DeliveryChannel::ChatWindow {
            deliver_chat_message(app, char_id, &content)?;
        } else {
            let mut m = ChatMessage::assistant(&content);
            m.timestamp = chrono::DateTime::from_timestamp_millis((spoken_at * 1000.0).round() as i64)
                .map(|time| time.with_timezone(&chrono::Local));
            m.meta = Some(MessageMeta::assistant().with_channel(if *public { "broadcast" } else { "proactive" }));
            let mut metadata = proactive_speech_metadata(&actions[first], char_id, &session_id, room);
            metadata["utterance_id"] = json!(uuid::Uuid::new_v4().to_string());
            brain.dialogue.add_message_with_metadata(m.clone(), metadata.clone());
            if *public {
                metadata["perspective"] = json!("observer");
                for id in room.iter().filter(|id| id.as_str() != char_id) {
                    if let Ok(peer) = state.get_character(Some(id)) {
                        peer.brain.dialogue.add_message_with_metadata(m.clone(), metadata.clone());
                    }
                }
            }
        }
    }
    // 逐条记账：送达回执（合并可见性）、机会投递、值守/唤醒确认。
    for (i, action) in actions.iter().enumerate() {
        brain.proactive.record_delivered(action, spoken_at, visible[i]);
        if action.trigger == "spontaneous" {
            brain.mind.record_opportunity_delivered(&action.content, spoken_at);
        }
        if let Some(notice_id) = &action.work_notice_id {
            crate::brain::work_notices::global().acknowledge_alert(notice_id);
        }
        if let Some(wakeup_id) = &action.wakeup_id {
            crate::proactive::wakeup::get_scheduler(char_id).acknowledge(wakeup_id);
        }
    }
    Ok(sessions)
}

/// 跨角色发言协调：记录每个角色最近一次主动发言的时间戳。
/// proactive_tick 触发前检查是否有其他角色在冷却窗口内发言过，
/// 若有则跳过本次，避免两个角色同时发言。
static LAST_SPOKEN: Lazy<RwLock<std::collections::HashMap<String, f64>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 查询某角色距上次发言已过多少秒（用于 Public State 暴露）
///
/// 返回 `Some(ago_secs)` 表示该角色曾经发言过；`None` 表示从未发言。
pub fn last_spoken_ago(char_id: &str) -> Option<f64> {
    let spoken = LAST_SPOKEN.read();
    let ts = *spoken.get(char_id)?;
    let now = chrono::Local::now().timestamp() as f64;
    Some((now - ts).max(0.0))
}

pub(crate) fn online_companions(state: &AppState, char_id: &str, now: f64) -> Vec<OnlineCompanion> {
    let characters = state.characters.read();
    let last_spoken = LAST_SPOKEN.read();
    let last_text = LAST_SPOKEN_TEXT.read();
    let mut companions: Vec<_> = characters
        .iter()
        .filter(|(id, instance)| {
            id.as_str() != char_id && *instance.online.read()
                && instance.brain.presence.current() == crate::presence::PresenceState::Online
        })
        .map(|(id, instance)| OnlineCompanion {
            id: id.clone(),
            name: instance.name.clone(),
            last_spoke_secs_ago: last_spoken.get(id).map(|ts| (now - ts).max(0.0)),
            last_spoke_text: last_text.get(id).cloned(),
        })
        .collect();
    companions.sort_by(|a, b| a.id.cmp(&b.id));
    companions
}

/// 记录跨角色对话发言时间戳与文本快照。
///
/// 跨角色对话完成后调用，更新双方的 `LAST_SPOKEN` 和 `LAST_SPOKEN_TEXT`，
/// 让 `CrossCharacterReply` 触发器能感知到室友最近和谁聊过天、聊了什么。
/// 否则非 leader 角色（只发跨角色消息、不发用户消息）的 `LAST_SPOKEN` 永远为空，
/// 导致 leader 切换后对方永远无法触发跨角色回复，形成死锁。
pub fn record_cross_character_spoken(char_id: &str, text: &str) {
    let now_ts = chrono::Local::now().timestamp() as f64;
    {
        let mut last_spoken = LAST_SPOKEN.write();
        last_spoken.insert(char_id.to_string(), now_ts);
    }
    {
        let mut last_spoken_text = LAST_SPOKEN_TEXT.write();
        let truncated: String = text.chars().take(80).collect();
        last_spoken_text.insert(char_id.to_string(), truncated);
    }
    record_speak_history(char_id);
}

/// 仅更新角色的 `LAST_SPOKEN` 时间戳，不覆盖 `LAST_SPOKEN_TEXT`。
///
/// 用于跨角色对话中目标角色非 speak 模式（NonVerbal/Internal/Ignore）：
/// 角色参与了交流（应被 `CrossCharacterReply` 触发器感知），但没有说话（不应覆盖文本快照）。
pub fn touch_last_spoken(char_id: &str) {
    let now_ts = chrono::Local::now().timestamp() as f64;
    let mut last_spoken = LAST_SPOKEN.write();
    last_spoken.insert(char_id.to_string(), now_ts);
    drop(last_spoken);
    record_speak_history(char_id);
}

/// 跨角色发言文本记录：与 `LAST_SPOKEN` 同步写入，保留最近一次发言的文本快照。
/// 供 `CrossCharacterReply` 触发器构造室友最近说了什么的上下文。
static LAST_SPOKEN_TEXT: Lazy<RwLock<std::collections::HashMap<String, String>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 软频率调整值：每角色维护一个 [0.1, 5.0] 浮点乘数，作为发言概率的软调节。
/// 刚发言后调低，随时间回升到基础值；情绪状态可联动调整。
/// 相比硬冷却（CROSS_ROLE_COOLDOWN_SECS），软调整更平滑，避免"冷却一到突然又能说话"的突兀感。
/// value = (调整值, 上次更新时间戳)
static TALK_FREQUENCY_ADJUST: Lazy<RwLock<std::collections::HashMap<String, (f64, f64)>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 软频率调整值上下限
const TALK_FREQ_MIN: f64 = 0.1;
const TALK_FREQ_MAX: f64 = 5.0;

/// 软频率调整值：发言后的即时回落数值
const TALK_FREQ_AFTER_SPOKEN: f64 = 0.3;


/// 设置角色的软频率调整值（立即生效，重置时间戳）
pub fn set_talk_frequency_adjust(char_id: &str, value: f64) {
    let now = chrono::Local::now().timestamp() as f64;
    let clamped = value.clamp(TALK_FREQ_MIN, TALK_FREQ_MAX);
    let mut map = TALK_FREQUENCY_ADJUST.write();
    map.insert(char_id.to_string(), (clamped, now));
}

/// 标记角色刚发言：把软频率调整值压低到 TALK_FREQ_AFTER_SPOKEN
pub fn mark_spoken_frequency(char_id: &str) {
    set_talk_frequency_adjust(char_id, TALK_FREQ_AFTER_SPOKEN);
}

/// 近期发言历史：每角色保留最近 20 条发言时间戳，用于计算发言比例
static RECENT_SPEAK_HISTORY: Lazy<RwLock<std::collections::HashMap<String, Vec<f64>>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 发言历史保留窗口（秒）：超过此时间的记录被清理
const SPEAK_HISTORY_WINDOW_SECS: f64 = 600.0;
/// 每角色保留的最大记录数
const SPEAK_HISTORY_MAX_ENTRIES: usize = 20;

/// 记录一次发言到历史（在 record_cross_character_spoken / touch_last_spoken 中调用）
fn record_speak_history(char_id: &str) {
    let now_ts = chrono::Local::now().timestamp() as f64;
    let mut map = RECENT_SPEAK_HISTORY.write();
    let entry = map.entry(char_id.to_string()).or_default();
    entry.push(now_ts);
    // 清理过期记录
    entry.retain(|&ts| now_ts - ts <= SPEAK_HISTORY_WINDOW_SECS);
    // 限制条数
    if entry.len() > SPEAK_HISTORY_MAX_ENTRIES {
        let drain_count = entry.len() - SPEAK_HISTORY_MAX_ENTRIES;
        entry.drain(..drain_count);
    }
}

/// 计算角色在近 SPEAK_HISTORY_WINDOW_SECS 内的发言占比 [0, 1]
///
/// 返回 0.5 表示双方发言次数均等；> 0.5 表示本角色说得更多。
/// 用于动态调整 reluctance / yield_delay：说得多的一方更克制，说得少的一方更积极。
pub fn compute_speak_ratio(char_id: &str) -> f64 {
    let now_ts = chrono::Local::now().timestamp() as f64;
    let map = RECENT_SPEAK_HISTORY.read();
    let my_count = map
        .get(char_id)
        .map(|v| v.iter().filter(|&&ts| now_ts - ts <= SPEAK_HISTORY_WINDOW_SECS).count())
        .unwrap_or(0);
    let other_count: usize = map
        .iter()
        .filter(|(k, _)| *k != char_id)
        .flat_map(|(_, v)| v.iter())
        .filter(|&&ts| now_ts - ts <= SPEAK_HISTORY_WINDOW_SECS)
        .count();
    let total = my_count + other_count;
    if total == 0 {
        0.5
    } else {
        my_count as f64 / total as f64
    }
}

/// 策略 D：发言优先级仲裁 —— 记录每个角色最近一次"成功产出主动消息"的时间戳。
/// 当两个角色在极短窗口内（5s）同时产出消息时，低优先级角色（priority 数值大）
/// 的消息被抑制，避免用户感知为"同时开口"。
static SPEECH_RESERVATION: Lazy<RwLock<std::collections::HashMap<String, f64>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 策略 D：同时产出的判定窗口（秒）
const SPEECH_COLLISION_WINDOW_SECS: f64 = 5.0;

/// 策略 D：仲裁让步抑制表 —— 记录被仲裁抑制的角色及其抑制起始时间戳。
/// 在 yield_delay_secs 到期前，该角色的所有主动发言请求被直接跳过。
static YIELD_SUPPRESSION: Lazy<RwLock<std::collections::HashMap<String, f64>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 跨角色发言冷却（秒）：一个角色发言后，其他角色在此窗口内不主动发言
const CROSS_ROLE_COOLDOWN_SECS: f64 = 15.0;

/// 跨角色对向互发去重窗口（秒）：一方刚向室友发起跨角色交流后，对方在此窗口内
/// 不再反向发起，避免两个角色的 tick 并行时互相说同一件事。
const CROSS_MUTUAL_DEDUP_SECS: f64 = 180.0;

/// 最近投递的跨角色发起：key = (发起方, 接收方)，value = 投递时间戳。
static RECENT_CROSS_INITIATION: Lazy<RwLock<std::collections::HashMap<(String, String), f64>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 行为日志事件节流表：key = "{char_id}_{event_kind}"，value = 上次写入时间戳。
/// 每类事件至少间隔 1 小时再写一次，避免记忆被反复刷屏。
static LAST_BEHAVIOR_LOG: Lazy<RwLock<std::collections::HashMap<String, f64>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 行为日志事件最小间隔（秒）：1 小时
const BEHAVIOR_LOG_INTERVAL_SECS: f64 = 3600.0;

/// 仲裁状态持久化文件名
const ARBITRATION_STATE_FILE: &str = "arbitration_state.json";

/// 仲裁状态有效窗口（秒）：超过此时间的记录视为过期，不恢复
const ARBITRATION_STATE_TTL: f64 = 600.0;

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct ArbitrationState {
    last_spoken: std::collections::HashMap<String, f64>,
    last_spoken_text: std::collections::HashMap<String, String>,
    yield_suppression: std::collections::HashMap<String, f64>,
}

fn arbitration_state_path() -> std::path::PathBuf {
    crate::utils::path::get_shared_data_dir().join(ARBITRATION_STATE_FILE)
}

/// 从磁盘恢复仲裁状态。应用启动时调用，过期记录自动丢弃。
pub fn load_arbitration_state() {
    let path = arbitration_state_path();
    let data = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(_) => return,
    };
    let state: ArbitrationState = match serde_json::from_str(&data) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("仲裁状态文件解析失败: {}", e);
            return;
        }
    };
    let now = chrono::Local::now().timestamp() as f64;
    let mut last_spoken = LAST_SPOKEN.write();
    for (id, ts) in &state.last_spoken {
        if now - ts <= ARBITRATION_STATE_TTL {
            last_spoken.insert(id.clone(), *ts);
        }
    }
    drop(last_spoken);
    let mut last_spoken_text = LAST_SPOKEN_TEXT.write();
    for (id, text) in &state.last_spoken_text {
        if state.last_spoken.get(id).map_or(false, |ts| now - ts <= ARBITRATION_STATE_TTL) {
            last_spoken_text.insert(id.clone(), text.clone());
        }
    }
    drop(last_spoken_text);
    let mut yield_sup = YIELD_SUPPRESSION.write();
    for (id, ts) in &state.yield_suppression {
        if now - ts <= ARBITRATION_STATE_TTL {
            yield_sup.insert(id.clone(), *ts);
        }
    }
    tracing::info!("已恢复跨角色仲裁状态");
}

/// 将当前仲裁状态持久化到磁盘。应用关闭或周期性调用。
pub fn persist_arbitration_state() {
    let state = ArbitrationState {
        last_spoken: LAST_SPOKEN.read().clone(),
        last_spoken_text: LAST_SPOKEN_TEXT.read().clone(),
        yield_suppression: YIELD_SUPPRESSION.read().clone(),
    };
    let path = arbitration_state_path();
    match serde_json::to_string_pretty(&state) {
        Ok(json) => {
            if let Err(e) = std::fs::write(&path, json) {
                tracing::warn!("仲裁状态持久化失败: {}", e);
            }
        }
        Err(e) => tracing::warn!("仲裁状态序列化失败: {}", e),
    }
}

// ============================================================================
// 焦点租约（Focus Lease）：15s TTL + 检查机制
// ============================================================================
//
// 焦点租约用于在角色正在生成回复 / 处理用户消息 / 跨角色对话期间，
// 暂时屏蔽其他角色的主动打断（主动消息、旁观者插话）。
//
// 与 LAST_SPOKEN / SPEECH_RESERVATION 的区别：
// - LAST_SPOKEN：记录"已说完"的时间戳，用于冷却窗口
// - SPEECH_RESERVATION：声明"打算说"，5s 碰撞窗口
// - FOCUS_LEASE：声明"正在处理 / 正在说"，15s 持有窗口，可主动释放或续期
//
// 三者关系：FOCUS_LEASE 是最外层保护，SPEECH_RESERVATION 是中层意图，
// LAST_SPOKEN 是事后冷却。任一角色在持租约期间，其他角色跳过主动消息。

/// 焦点租约默认 TTL（秒）
const FOCUS_LEASE_TTL_SECS: f64 = 15.0;

/// 焦点租约条目：holder_id → (获取时间戳, TTL)
static FOCUS_LEASE: Lazy<RwLock<std::collections::HashMap<String, (f64, f64)>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));


/// 检查指定角色是否被其他角色的焦点租约阻塞。
///
/// 返回 `Some(other_id)` 表示被另一角色阻塞；
/// `None` 表示无阻塞，可以发起主动消息 / 插话。
pub fn focus_lease_blocked_by_other(char_id: &str) -> Option<String> {
    let now = chrono::Local::now().timestamp() as f64;
    let lease = FOCUS_LEASE.read();
    for (id, &(acquired_at, ttl)) in lease.iter() {
        if id != char_id && now - acquired_at < ttl {
            return Some(id.clone());
        }
    }
    None
}

/// 获取或续期焦点租约。
///
/// 调用时机：角色开始 think / 跨角色回复 / 流式生成开始。
/// 续期场景：长响应（流式 chunk > TTL）周期性续期，避免被误判为释放。
pub fn acquire_focus_lease(char_id: &str) {
    let now = chrono::Local::now().timestamp() as f64;
    FOCUS_LEASE
        .write()
        .insert(char_id.to_string(), (now, FOCUS_LEASE_TTL_SECS));
}


/// 主动释放焦点租约。
///
/// 调用时机：think 完成 / 流式结束 / 异常退出。
/// 若未持有则无操作。
pub fn release_focus_lease(char_id: &str) {
    FOCUS_LEASE.write().remove(char_id);
}


/// 焦点租约守卫：RAII 模式，drop 时自动释放租约。
pub struct FocusLeaseGuard {
    char_id: Option<String>,
}

impl FocusLeaseGuard {
    /// 获取焦点租约并返回守卫。drop 时自动释放。
    pub fn acquire(char_id: impl Into<String>) -> Self {
        let id = char_id.into();
        acquire_focus_lease(&id);
        Self { char_id: Some(id) }
    }

    /// 提前释放租约（等同于 drop，但语义更清晰）。
    pub fn release(mut self) {
        if let Some(id) = self.char_id.take() {
            release_focus_lease(&id);
        }
    }
}

impl Drop for FocusLeaseGuard {
    fn drop(&mut self) {
        if let Some(id) = self.char_id.take() {
            release_focus_lease(&id);
        }
    }
}

/// 检查某类事件是否应当写入（节流），命中则登记时间戳。
fn should_log_behavior(char_id: &str, kind: &str, now: f64) -> bool {
    let key = format!("{}_{}", char_id, kind);
    let can_log = {
        let m = LAST_BEHAVIOR_LOG.read();
        !m.contains_key(&key) || now - m[&key] >= BEHAVIOR_LOG_INTERVAL_SECS
    };
    if can_log {
        LAST_BEHAVIOR_LOG.write().insert(key, now);
    }
    can_log
}

/// 获取主动交互状态
#[tauri::command]
pub fn get_proactive_status(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Value, String> {
    let brain = state.get_character(character_id.as_deref())?.brain;
    let mut status = brain.proactive.get_status();
    status["resident_brain"] = crate::brain::resident::status(&brain.char_id);
    status["private_continuation"] = brain.mind.conversation_opportunities.read().threads.continuation.status();
    status["inbox"] = brain.mind.inbox.status();
    status["perception"] = state.world_provider.environment.perception.status(chrono::Utc::now().timestamp());
    Ok(status)
}

/// Explicitly retry an interrupted peer response; accepted content and routing stay fixed.
#[tauri::command]
pub fn retry_interaction_message(character_id: Option<String>, message_id: String, state: State<'_, Arc<AppState>>) -> Result<bool, String> {
    if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() { return Err("角色正在重建，请稍后重试".into()); }
    let brain = state.get_character(character_id.as_deref())?.brain;
    let retried = brain.mind.inbox.retry_interrupted_peer(&message_id, chrono::Utc::now().timestamp())?;
    if retried { brain.mind.cognition_wake.notify_one(); }
    Ok(retried)
}

/// 启动主动交互
#[tauri::command]
pub fn start_proactive(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let brain = state.get_character(character_id.as_deref())?.brain;
    brain.start_proactive();
    Ok(())
}

/// 停止主动交互
#[tauri::command]
pub fn stop_proactive(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let brain = state.get_character(character_id.as_deref())?.brain;
    brain.stop_proactive();
    Ok(())
}

fn renew_proactive_heartbeat(state: &AppState, char_id: &str) -> Result<bool, String> {
    let instance = state.get_character(Some(char_id))?;
    let present = !matches!(instance.brain.presence.current(),
        crate::presence::PresenceState::Rest | crate::presence::PresenceState::Offline | crate::presence::PresenceState::Busy);
    let online = *instance.online.read();
    let active = *state.active_character_id.read() == char_id;
    Ok(state.leader_coordinator.try_acquire_or_renew(char_id, online, present, active))
}

/// Lightweight liveness independent of long model generations and speech cooldowns.
#[tauri::command]
pub fn proactive_heartbeat(character_id: Option<String>, state: State<'_, Arc<AppState>>) -> Result<bool, String> {
    if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() { return Ok(false); }
    let char_id = character_id.unwrap_or_else(|| state.active_character_id.read().clone());
    renew_proactive_heartbeat(&state, &char_id)
}

/// 单次主动交互 tick（前端每 10 秒调用一次）
#[tauri::command]
pub async fn proactive_tick(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
    app: tauri::AppHandle,
    context: Value,
) -> Result<Value, String> {
    // Tauri constructs and spawns this command future on the WebView UI thread.
    // Keep its inline state small: the full tick makes dispatch + spawn frames
    // exceed Windows' 1 MB UI stack (WER 0xc00000fd).
    // Construct the boxed tick only when this small outer future is polled.
    Box::pin(proactive_tick_inner(character_id, state, app, context)).await
}

async fn proactive_tick_inner(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
    app: tauri::AppHandle,
    context: Value,
) -> Result<Value, String> {
    // 恢复出厂设置 / 记忆向量重建进行中：立即跳过，避免产生新数据干扰
    if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() {
        return Ok(json!({
            "produced": false,
            "messages": [],
            "skipped": true,
            "reason": "busy",
        }));
    }

    let char_id = character_id
        .clone()
        .unwrap_or_else(|| state.active_character_id.read().clone());
    let instance = state.get_character(character_id.as_deref())?;
    let brain = instance.brain.clone();
    let state_arc = state.inner().clone();
    let callback_due = crate::brain::work_notices::global().next_alert_for(&char_id)
        .is_some_and(|notice| notice.required);

    // Renew liveness before cooldown/focus/other early exits. Speech eligibility is
    // evaluated later and must not determine whether a live window has a heartbeat.
    renew_proactive_heartbeat(&state, &char_id)?;
    if crate::companion_quiet::active() {
        brain.proactive.drain_messages();
        return Ok(json!({"produced":false,"messages":[],"skipped":true,"reason":"do_not_disturb"}));
    }
    if crate::companion_runtime::chat_input_active() {
        return Ok(json!({"produced":false,"messages":[],"skipped":true,"reason":"chat_input"}));
    }
    if !callback_due {
        if let Some(reason) = crate::companion_runtime::quiet_reason(&state) {
            return Ok(json!({"produced":false,"messages":[],"skipped":true,"reason":reason}));
        }
    }

    // 优先使用系统级空闲时间（跨应用，权威）；失败时回退到前端 webview 信号
    let system_idle_seconds = crate::utils::get_system_idle_seconds().unwrap_or_else(|| {
        context
            .get("idle_seconds")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
    });
    let mut ctx = TickContext {
        now: chrono::Local::now().timestamp() as f64,
        idle_seconds: system_idle_seconds,
        away_seconds: context
            .get("away_seconds")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        // One absence boundary leaves an actionable interval for idle greetings.
        user_present: system_idle_seconds <= brain.proactive.away_threshold_seconds() as f64,
        user_contact_blocked: false,
        character_presence: brain.presence.current(),
        interaction_count_today: context
            .get("interaction_count_today")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32,
        active_window: context
            .get("active_window")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        window_changed: context
            .get("window_changed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        last_topic_relevant: context
            .get("last_topic_relevant")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        has_relevant_memory: context
            .get("has_relevant_memory")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        drag_distance: context
            .get("drag_distance")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        user_emotion: context
            .get("user_emotion")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        // SelfState 防打扰决策：quiet_mode/今日主动次数上限/被忽略接近阈值/Rest/Offline 任一成立则跳过主动消息
        lay_low: brain.self_state.snapshot().should_lay_low()
            || state.world_provider.environment.contact_suppressed(chrono::Local::now().timestamp() as f64),
        // Only a foreground user turn is busy. An open session or recent keyboard input
        // is context for semantic timing, not a 90-second/30-minute conversation lock.
        is_user_chatting: state.session_coordinator.any_user_turn_active(),
        is_speaking_leader: false,
        // 心智观察器注意力：窗口层现算，页签/会话取自前端上报。
        // 保守缺省——查不到就当作"用户看不见"，宁可多提醒一次。
        visible_work_session: crate::commands::inspector::visible_work_session(&app),
        viewing_work_page: crate::commands::inspector::is_viewing_work_page(&app),
    };

    // ── World Entity State 桥接：把 idle_seconds 翻译为用户在场/离开信号 ──
    {
        let idle = ctx.idle_seconds;
        let away_threshold = brain.proactive.away_threshold_seconds() as f64;
        if idle < 60.0 {
            // Away → Present 转换：生成「你不在时发生了什么」回归摘要
            if let Some(ret) = brain.world_state.mark_user_present() {
                let router = brain.router.clone();
                let memory = brain.memory.clone();
                let cid = char_id.clone();
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = crate::proactive::recap::generate_return_recap(
                        &cid, &router, &memory, ret.away_secs, &app_handle,
                    )
                    .await;
                });
            }
        } else if idle > away_threshold {
            brain.world_state.mark_user_away();
        }
    }

    // 跨角色发言冷却（策略 D：按被阻塞角色的 reluctance 乘数差异化）：
    // 检查其他角色是否在冷却窗口内发言过。
    // 冷却时长 = CROSS_ROLE_COOLDOWN_SECS × 动态 reluctance。
    // 动态调整：近 10 分钟发言比例 > 0.5（说得多）时 reluctance 上浮，让对方有更多机会接话；
    // 比例 < 0.5（说得少）时 reluctance 下调，让自己更容易开口。
    if !callback_due && !brain.proactive.thought_decides_conversation() {
        let now_ts = chrono::Local::now().timestamp() as f64;
        let last_spoken = LAST_SPOKEN.read();
        let behavior = crate::character_behavior::get_behavior(&char_id);
        let speak_ratio = compute_speak_ratio(&char_id);
        // ratio 0.5 → ×1.0（基准），ratio 1.0 → ×1.5（更克制），ratio 0.0 → ×0.6（更积极）
        let ratio_mult = 0.6 + (speak_ratio - 0.5).clamp(-0.5, 0.5) * 1.8;
        let effective_cooldown = CROSS_ROLE_COOLDOWN_SECS * behavior.arbitration.reluctance * ratio_mult;
        let blocked_by = last_spoken.iter().find(|(lbl, &ts)| {
            *lbl != &char_id && (now_ts - ts) < effective_cooldown
        });
        if let Some((other_lbl, ts)) = blocked_by {
            tracing::debug!(
                "[Proactive] {} 跳过：{} 在 {:.1}s 前刚发言（冷却窗口 {:.0}s, ratio={:.2}）",
                char_id,
                other_lbl,
                now_ts - ts,
                effective_cooldown,
                speak_ratio
            );
            return Ok(json!({
                "produced": false,
                "messages": [],
                "skipped": true,
            }));
        }
    }

    // 策略 D：仲裁让步延迟 —— 被仲裁抑制的角色在 yield_delay_secs 内不得发言
    // 动态调整：发言比例高的一方让步延迟更长，给对方更多发言空间
    if !callback_due {
        let now_ts = chrono::Local::now().timestamp() as f64;
        let suppression = YIELD_SUPPRESSION.read();
        if let Some(&suppressed_at) = suppression.get(&char_id) {
            let behavior = crate::character_behavior::get_behavior(&char_id);
            let speak_ratio = compute_speak_ratio(&char_id);
            // ratio 0.5 → ×1.0，ratio 1.0 → ×1.5，ratio 0.0 → ×0.5
            let ratio_mult = 0.5 + (speak_ratio - 0.5).clamp(-0.5, 0.5) * 2.0;
            let delay = behavior.arbitration.yield_delay_secs * ratio_mult;
            if delay > 0.0 && (now_ts - suppressed_at) < delay {
                tracing::debug!(
                    "[Proactive] {} 跳过：仲裁让步延迟中（{:.0}s / {:.0}s, ratio={:.2}）",
                    char_id,
                    now_ts - suppressed_at,
                    delay,
                    speak_ratio
                );
                return Ok(json!({
                    "produced": false,
                    "messages": [],
                    "skipped": true,
                }));
            }
        }
    }

    // 焦点租约检查：其他角色正在 think / 流式生成 / 跨角色对话期间，跳过主动消息。
    // 这是比 LAST_SPOKEN 更即时的保护层，覆盖"正在说"而非"已说完"。
    if let Some(other_id) = focus_lease_blocked_by_other(&char_id) {
        tracing::debug!(
            "[Proactive] {} 跳过：{} 正持有焦点租约",
            char_id,
            other_id
        );
        return Ok(json!({
            "produced": false,
            "messages": [],
            "skipped": true,
            "reason": "focus_lease_held",
        }));
    }

    // 清理超时的会话（Cooling 状态超过 30 秒的自动关闭）
    // 每 10 秒跑一次，轻量操作
    {
        let closed_convs = crate::conversation::CONVERSATION_MANAGER.sweep_cooling();
        if !closed_convs.is_empty() {
            let ids: Vec<&str> = closed_convs.iter().map(|c| c.id.as_str()).collect();
            tracing::debug!(
                "[Proactive] 清理了 {} 个超时的跨角色会话: {:?}",
                closed_convs.len(),
                ids
            );
            // Open Loop 检测：冷却关闭的会话如果最近连续性分数高，标记为待续话题
            for conv in &closed_convs {
                maybe_mark_open_loop(conv, &brain).await;
            }
        }
        // 清理已关闭超过 1 小时的非用户会话，防止 HashMap 无限膨胀
        crate::conversation::CONVERSATION_MANAGER.purge_stale();
    }

    // 清理超时的 User↔Agent 会话（用户长时间未发言 → close(Timeout)）
    // 阈值 30 分钟：与 long_idle 行为日志阈值对齐
    {
        let closed = crate::conversation::CONVERSATION_MANAGER
            .sweep_user_session_timeouts(1800.0);
        if !closed.is_empty() {
            for (cid, reason, conv) in &closed {
                tracing::debug!(
                    "[Proactive] User↔{} 会话因 {} 关闭",
                    cid,
                    reason.as_str()
                );
                // Open Loop 检测：超时关闭的会话如果最近连续性分数高，标记为待续话题
                // 用户主动告别（GoodNight/GoodBye）不触发——但此处都是 Timeout/NoResponse
                maybe_mark_open_loop(conv, &brain).await;
            }
        }
    }

    // 普通会话超时后仍可评估新的话题。晚安和未回应继续抑制主动搭话。
    if !callback_due && crate::conversation::CONVERSATION_MANAGER.is_user_session_closed(&char_id) {
        let reason = crate::conversation::CONVERSATION_MANAGER
            .user_session_close_reason(&char_id);
        let skip = matches!(
            reason,
            Some(crate::conversation::CloseReason::GoodNight)
                | Some(crate::conversation::CloseReason::NoResponse)
        );
        if skip {
            tracing::debug!(
                "[Proactive] {} 跳过主动搭话：User 会话已关闭（{:?}）",
                char_id,
                reason
            );
            ctx.user_contact_blocked = true;
        }
    }

    // 注入流式推送回调：LLM 每产生一个 text 增量即 emit `proactive:chunk` 事件
    // 前端订阅 proactive:chunk 即可实时流式显示气泡，无需等完整响应
    let app_for_emitter = app.clone();
    let cid_for_emitter = char_id.clone();
    let proactive_for_emitter = Arc::downgrade(&brain.proactive);
    let emitter: crate::pipeline::steps::generation::StreamEmitter = Arc::new(move |chunk: &str| {
        if crate::companion_runtime::chat_input_active()
            || proactive_for_emitter.upgrade().is_none_or(|proactive|
                proactive.contact_window() != crate::world::attention::ContactWindow::Open) { return; }
        let _ = app_for_emitter.emit("proactive:chunk", json!({ "text": chunk, "character_id": &cid_for_emitter }));
    });
    brain.proactive.set_stream_emitter(Some(emitter));

    // ── 在场状态自动触发检查 ──
    // 自主出入由每个角色的常驻任务处理；这里仅处理后台工作完成后的延迟切换。
    {
        let presence_config = crate::presence::PresenceConfig::default();
        if let Some((target, reason)) = brain.presence.take_completed_transition(&presence_config) {
            // 切换到 Rest/Offline 前，先生成告别语告知用户
            let farewell_text = if matches!(
                target,
                crate::presence::PresenceState::Rest | crate::presence::PresenceState::Offline
            ) {
                match brain.generate_farewell_greeting(target, reason.clone()).await {
                    Ok(text) => text,
                    Err(error) => {
                        tracing::warn!("[farewell_greeting] {char_id}: {error}");
                        let _ = app.emit("toast:show", serde_json::json!({
                            "character_id": &char_id, "message": error.to_string(),
                            "type": "error", "duration": 5000
                        }));
                        None
                    }
                }
            } else {
                None
            };

            // 告别语写入对话历史 + MemoryManager（作为 dialogue 节点出现在时间轴右侧）
            if let Some(ref farewell) = farewell_text {
                let mut m = ChatMessage::assistant(farewell);
                m.meta = Some(MessageMeta::new(MessageSource::Assistant).with_channel("proactive"));
                brain.dialogue.add_message(m);
                let memory = brain.memory.clone();
                let cid = char_id.clone();
                let text = farewell.clone();
                let session_id = crate::conversation::CONVERSATION_MANAGER.get("user", &char_id).map(|conv| conv.id);
                let spoken_at = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
                tokio::spawn(async move {
                    let meta = serde_json::json!({
                        "channel": "proactive",
                        "speaker": cid,
                        "listener": "user",
                        "perspective": "speaker",
                        "knowledge_source": "direct",
                        "session_id": session_id,
                        "conversation_id": session_id,
                        "spoken_at": spoken_at,
                    });
                    let _ = memory
                        .add_memory_with_metadata(
                            &text,
                            crate::memory::types::MemoryType::CasualConversation,
                            0.3,
                            vec![
                                "assistant".to_string(),
                                "proactive".to_string(),
                                "dialogue_turn".to_string(),
                                "farewell".to_string(),
                            ],
                            meta,
                        )
                        .await;
                });
            }

            if let Some(event) = brain.presence.transition(target, reason) {
                // 内心独白信号
                let to_state = crate::presence::PresenceState::from_str(&event.to);
                if matches!(to_state, crate::presence::PresenceState::Rest | crate::presence::PresenceState::Offline) {
                    brain.proactive.signal_going_to_rest(match to_state {
                        crate::presence::PresenceState::Rest => "累了想休息一下",
                        _ => "有点想离线独处一会儿",
                    });
                    state.leader_coordinator.resign(&char_id);
                }

                let memory_text = brain.presence.memory_text(&event);
                let eid = char_id.clone();
                // 在场状态切换是世界事件，注册到统一事件账本，双角色各自感知
                let now_ts = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
                crate::memory::unified_event_ledger::register_world_event(
                    "presence_change",
                    &memory_text,
                    vec!["behavior".to_string(), "presence_log".to_string(), format!("from:{}", event.from), format!("to:{}", event.to)],
                    now_ts,
                    Some(&char_id),
                );

                // 状态切换事件写入 MemoryManager（带 presence_log 标签，时间轴左侧显示为 episode 节点）
                {
                    let memory = brain.memory.clone();
                    let cid = char_id.clone();
                    let mem_text = memory_text.clone();
                    let to_state = event.to.clone();
                    let from_state = event.from.clone();
                    tokio::spawn(async move {
                        let meta = serde_json::json!({
                            "kind": "presence_log",
                            "character_id": cid,
                            "from": from_state,
                            "to": to_state,
                        });
                        let _ = memory
                            .add_memory_with_metadata(
                                &mem_text,
                                crate::memory::types::MemoryType::ShortTerm,
                                0.4,
                                vec![
                                    "presence_log".to_string(),
                                    "behavior".to_string(),
                                    format!("from:{}", from_state),
                                    format!("to:{}", to_state),
                                ],
                                meta,
                            )
                            .await;
                    });
                }

                let _ = app.emit(
                    "presence:changed",
                    json!({
                        "character_id": &char_id,
                        "from": event.from,
                        "to": event.to,
                        "reason": event.reason,
                        "farewell_text": farewell_text,
                    }),
                );

                // 后端联动 桌宠 窗口可见性
                // 有告别语时跳过后端 hide（让前端先显示气泡再延迟隐藏）
                if farewell_text.is_none() {
                    if let Some(win) = app.get_webview_window(&char_id) {
                        let to_state = crate::presence::PresenceState::from_str(&event.to);
                        let from_state = crate::presence::PresenceState::from_str(&event.from);
                        if matches!(to_state, crate::presence::PresenceState::Offline) {
                            let _ = win.hide();
                            tracing::info!(
                                "[Presence:{}] 后端联动 hide 窗口（Offline）",
                                eid
                            );
                        } else if matches!(from_state, crate::presence::PresenceState::Offline) {
                            let _ = win.show();
                            let _ = win.set_focus();
                            tracing::info!(
                                "[Presence:{}] 后端联动 show 窗口（从 Offline 恢复）",
                                eid
                            );
                        }
                    }
                } else if let Some(win) = app.get_webview_window(&char_id) {
                    // 有告别语：仅处理从 Offline 恢复的 show，hide 交给前端延迟执行
                    let from_state = crate::presence::PresenceState::from_str(&event.from);
                    if matches!(from_state, crate::presence::PresenceState::Offline) {
                        let _ = win.show();
                        let _ = win.set_focus();
                    }
                }

                tracing::info!("[Presence:{}] 自动触发: {} → {}", eid, event.from, event.to);
            }
        }
    }

    // ── 行为日志事件：心情显著变化 / 长时间无互动 / 被忽略 ──
    // 这些是程序确定的事实（World Event），注册到统一事件账本，双角色各自感知。
    // 不再写入 MemoryManager —— Memory 层只保留 AI 主观认为值得记的事。
    // 每类事件按 char_id 节流，至少间隔 1 小时再写一次。
    {
        let now = chrono::Local::now().timestamp() as f64;
        let snap = brain.psychology.snapshot();
        let idle_secs = snap.secs_since_last_interaction();
        let ignored_count = brain.proactive.get_ignored_count();

        // 1. 心情显著变化：取 events 末尾两笔做对比
        if snap.events.len() >= 2 {
            let prev = &snap.events[snap.events.len() - 2].emotion_after;
            let curr = &snap.events[snap.events.len() - 1].emotion_after;
            let mood_shift_text: Option<String> = if prev.joy >= 0.6 && curr.joy <= 0.2 {
                Some(format!("心情事件：从开心变得低落（joy {:.2}→{:.2}）", prev.joy, curr.joy))
            } else if prev.sadness <= 0.3 && curr.sadness >= 0.7 {
                Some(format!("心情事件：突然感到难过（sadness {:.2}→{:.2}）", prev.sadness, curr.sadness))
            } else if prev.anger <= 0.3 && curr.anger >= 0.7 {
                Some(format!("心情事件：变得生气（anger {:.2}→{:.2}）", prev.anger, curr.anger))
            } else {
                None
            };
            if let Some(text) = mood_shift_text {
                if should_log_behavior(&char_id, "mood_event", now) {
                    crate::memory::unified_event_ledger::register_world_event(
                        "mood_shift",
                        &text,
                        vec!["behavior".to_string(), "mood_event".to_string()],
                        now,
                        Some(&char_id),
                    );
                }
            }
        }

        // 2. 长时间无互动：距上次互动 > 30 分钟
        if idle_secs >= 1800.0 && should_log_behavior(&char_id, "long_idle", now) {
            let minutes = (idle_secs / 60.0).round() as u32;
            let text = format!("独自等待：已经 {} 分钟没和用户说话了", minutes);
            crate::memory::unified_event_ledger::register_world_event(
                "idle_timeout",
                &text,
                vec!["behavior".to_string(), "long_idle".to_string(), format!("duration:{}", minutes)],
                now,
                Some(&char_id),
            );
        }

        // 3. 被忽略：连续主动搭话被忽略 >= 3 次
        if ignored_count >= 3 && should_log_behavior(&char_id, "quiet_mode", now) {
            let text = format!("被忽略了：连续 {} 次主动搭话都没得到回应", ignored_count);
            crate::memory::unified_event_ledger::register_world_event(
                "ignored_message",
                &text,
                vec!["behavior".to_string(), "quiet_mode".to_string(), "ignored".to_string(), format!("count:{}", ignored_count)],
                now,
                Some(&char_id),
            );
        }
    }

    // 休息/离线/忙碌状态：不主动发话
    // - Rest = 午睡不主动；Offline = 完全失联；Busy = 在场但不主动（在做知识采集等后台任务）
    // 但前面的自动触发检查与行为日志仍正常执行，状态不会被冻结。
    let current_presence = brain.presence.current();
    if matches!(
        current_presence,
        crate::presence::PresenceState::Rest
            | crate::presence::PresenceState::Offline
            | crate::presence::PresenceState::Busy
    ) {
        return Ok(json!({
            "produced": false,
            "messages": [],
            "presence": current_presence.as_str(),
        }));
    }

    if !brain.cognitive_tick.resident_active() {
        brain.proactive.update_companions_snapshot(online_companions(&state, &char_id, ctx.now));
    }

    // Leader 选举：只有持有发言权的角色才执行触发器评估与消息投递。
    // 非 leader 仍跑 brain.proactive_tick 做状态维护（homeostasis / 内心独白 / 世界事件），
    // 但 tick 内部跳过 evaluate_and_fire_triggers。
    let is_speaking_leader = {
        let is_online = *instance.online.read();
        let is_present = !matches!(
            brain.presence.current(),
            crate::presence::PresenceState::Rest
                | crate::presence::PresenceState::Offline
                | crate::presence::PresenceState::Busy
        );
        let is_active = *state.active_character_id.read() == char_id;
        if !is_present {
            state.leader_coordinator.resign(&char_id);
        }
        state.leader_coordinator.try_acquire_or_renew(
            &char_id,
            is_online,
            is_present,
            is_active,
        )
    };
    ctx.is_speaking_leader = is_speaking_leader;
    // Shared nomination can give this observed event to a character other than the leader.
    if let Some(nominated) = state.world_provider.environment.nominated_user_speaker(&state, ctx.now) {
        ctx.is_speaking_leader = nominated == char_id && !ctx.user_contact_blocked;
    }
    let is_speaking_leader = ctx.is_speaking_leader;

    // 非 leader：跳过发言预占与 turn 登记，直接执行状态维护 tick
    // 但仍处理 CrossCharacterReply 产出的跨角色消息（发给室友，不发给用户）
    if !is_speaking_leader && !callback_due {
        let _ = brain
            .proactive_tick(&ctx)
            .await
            .map_err(|e| e.to_string())?;
        brain.proactive.set_stream_emitter(None);
        let all_messages = brain.drain_proactive_messages();
        // 分离跨角色消息（非 leader 也允许产出 CrossCharacterReply）
        let cross_messages: Vec<_> = all_messages
            .into_iter()
            .filter(|m| m.trigger == "cross_character_reply")
            .collect();
        if !cross_messages.is_empty() {
            let app_clone = app.clone();
            let char_id_clone = char_id.clone();
            tokio::spawn(async move {
                deliver_cross_character_messages(&app_clone, &state_arc, &char_id_clone, cross_messages).await;
            });
        }
        return Ok(json!({
            "produced": false,
            "messages": [],
            "skipped": true,
            "reason": "not_leader",
        }));
    }

    // 策略 D 预占：在昂贵的 LLM tick 之前先声明发言意图，防止两角色并行 tick 同时通过仲裁。
    // 若对方已预占且优先级更高，本次直接跳过；否则写入自己的预占时间戳。
    {
        let now_ts = chrono::Local::now().timestamp() as f64;
        let my_behavior = crate::character_behavior::get_behavior(&char_id);
        let reservation = SPEECH_RESERVATION.read();
        let conflict = reservation.iter().find(|(other_id, &ts)| {
            *other_id != &char_id && (now_ts - ts) < SPEECH_COLLISION_WINDOW_SECS
        });
        if let Some((other_id, _)) = conflict {
            let other_behavior = crate::character_behavior::get_behavior(other_id);
            if other_behavior.arbitration.priority < my_behavior.arbitration.priority {
                tracing::debug!(
                    "[Proactive:{}] 预占冲突：{} 已声明发言意图且优先级更高，跳过",
                    char_id,
                    other_id
                );
                return Ok(json!({
                    "produced": false,
                    "messages": [],
                    "skipped": true,
                }));
            }
        }
        drop(reservation);
        SPEECH_RESERVATION.write().insert(char_id.clone(), now_ts);
    }

    let _proactive_guard = match state.session_coordinator.try_enter_proactive_turn(
        &char_id,
        &brain.memory,
        &brain.dialogue,
    ) {
        Some(g) => g,
        None => {
            SPEECH_RESERVATION.write().remove(&char_id);
            return Ok(json!({
                "produced": false,
                "messages": [],
                "skipped": true,
                "reason": "user_input_pending",
            }));
        }
    };

    let produced = if callback_due && brain.proactive.relay_work_notice(&ctx) {
        true
    } else {
        brain.proactive_tick(&ctx).await.map_err(|e| e.to_string())?
    };

    // 清理流式回调
    brain.proactive.set_stream_emitter(None);

    // 工作侧素材转达（后台任务完成 / 卡在等用户拍板）。
    //
    // 只在角色这一轮本来没打算说话时才补一条——它已经在说别的事了，就别再插队。
    // 放在 tick **之后**而不是 tick 里面，是为了绕开角色侧那两层"少说话"的收敛：
    // lay_low 与安静模式都是角色被冷落后的自我退避，不该把用户自己要求的提醒
    // 一起退掉（安静模式尤其致命：用户埋头干活不搭理桌宠时它必然开着，
    // 而那正是最需要这条提醒的时候）。详见 ProactiveOrchestrator::relay_work_notice。
    //
    // 生成的消息与 tick 产出的消息同路：一起走下面的 drain → 仲裁 → 投递，
    // 因此跨角色碰撞仲裁、发言预占、TTS 播放边界照常生效。
    let produced = if produced {
        produced
    } else {
        brain.proactive.relay_work_notice(&ctx)
    };

    let all_messages = brain.drain_proactive_messages();
    drop(_proactive_guard);

    // 分离跨角色消息（不发给用户，而是通过 CrossCharacterBus 发给室友）
    // 和普通主动消息（走原有路径：对话历史/记忆/LAST_SPOKEN）
    let trigger_name_cross = "cross_character_reply";
    let mut user_messages: Vec<crate::proactive::ProactiveAction> = Vec::new();
    let mut cross_messages: Vec<crate::proactive::ProactiveAction> = Vec::new();
    for msg in all_messages {
        if msg.trigger == trigger_name_cross {
            cross_messages.push(msg);
        } else {
            user_messages.push(msg);
        }
    }

    // 策略 D：优先级仲裁（后校验）—— 两角色在极短窗口内同时产出时，
    // 预占时间戳更晚且优先级更低的角色让位，并记录 yield 抑制。
    let mut produced = produced;
    if produced && !user_messages.is_empty() {
        let now_ts = chrono::Local::now().timestamp() as f64;
        let my_behavior = crate::character_behavior::get_behavior(&char_id);
        let reservation = SPEECH_RESERVATION.read();
        let collision = reservation.iter().find(|(other_id, &ts)| {
            *other_id != &char_id && (now_ts - ts) < SPEECH_COLLISION_WINDOW_SECS
        });
        if let Some((other_id, &other_ts)) = collision {
            let other_behavior = crate::character_behavior::get_behavior(other_id);
            // 对方优先级更高，或优先级相同但对方预占更早 → 本角色让位
            let should_yield = other_behavior.arbitration.priority < my_behavior.arbitration.priority
                || (other_behavior.arbitration.priority == my_behavior.arbitration.priority
                    && other_ts < now_ts);
            if should_yield {
                tracing::info!(
                    "[Proactive:{}] 策略D仲裁让位：{} 优先级更高或预占更早，抑制本次发言",
                    char_id,
                    other_id
                );
                user_messages.clear();
                produced = false;
                // 记录让步抑制时间戳，yield_delay_secs 内不再尝试
                if my_behavior.arbitration.yield_delay_secs > 0.0 {
                    YIELD_SUPPRESSION.write().insert(char_id.clone(), now_ts);
                }
            }
        }
        drop(reservation);
    }

    // 未产出消息：释放预占，避免无谓阻塞对方
    if !produced || user_messages.is_empty() {
        SPEECH_RESERVATION.write().remove(&char_id);
    }

    // 主动行为按 delivery_channel 派发到对应渠道
    // - Bubble：房间发言写入 broadcast，定向搭话写入 proactive。
    // - ChatWindow：写入 dialogue channel="wechat" + emit chat:assistant_message（前端 ChatWindow 立即追加气泡）
    // Keep the planned medium unless the character has gone non-online.
    // Share 类强制 value_score 门槛，未达标跳过发送（待分享池后续阶段实现）

    user_messages.retain(deliverable_proactive_action);
    retain_topic_channel(&char_id, brain.presence.current(), &mut user_messages);
    if crate::companion_runtime::chat_input_active() {
        brain.proactive.requeue_messages(std::mem::take(&mut user_messages));
        SPEECH_RESERVATION.write().remove(&char_id);
    }
    // Non-online presence takes priority over a previously selected spoken topic.

    // Text messages do not compete with speech playback. Defer only spoken bubbles.
    if state.playback_gate.is_playing() {
        let mut deferred = Vec::new();
        user_messages.retain(|action| {
            if action.delivery_channel == crate::proactive::DeliveryChannel::Bubble {
                deferred.push(action.clone());
                false
            } else { true }
        });
        if !deferred.is_empty() { brain.proactive.requeue_messages(deferred); }
    }
    produced = !user_messages.is_empty() || !cross_messages.is_empty();
    // 发言成功：更新跨角色发言时间戳，广播事件让其他角色感知
    // 跨角色对话的 LAST_SPOKEN 更新在 CROSS_CHARACTER_BUS.send 成功后单独处理
    if produced && !user_messages.is_empty() {
        let now_ts = chrono::Local::now().timestamp() as f64;
        {
            let mut last_spoken = LAST_SPOKEN.write();
            last_spoken.insert(char_id.clone(), now_ts);
        }
        {
            let mut last_spoken_text = LAST_SPOKEN_TEXT.write();
            let text: String = user_messages
                .iter()
                .map(|m| m.content.clone())
                .collect::<Vec<_>>()
                .join(" | ");
            let truncated: String = text.chars().take(80).collect();
            last_spoken_text.insert(char_id.clone(), truncated);
        }
        mark_spoken_frequency(&char_id);
        // 记录今日主动发起次数 + 持久化（防打扰决策依据）
        brain.self_state.record_proactive_initiative();
        if let Err(e) = brain.self_state.persist() {
            tracing::warn!("[SelfState:{}] 持久化失败: {}", char_id, e);
        }
        let _ = app.emit(
            "proactive:spoken",
            json!({ "character_id": &char_id, "timestamp": now_ts }),
        );
        persist_arbitration_state();
    }

    // 投递：同渠道多条折叠为一条（合并投递），记账逐条。
    let spoken_at = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
    let room = super::chat::room_pets(&state);
    let delivered_sessions = deliver_user_messages_merged(&app, &state, &brain, &user_messages, spoken_at, &room)?;

    // 主动消息存入记忆系统（fire-and-forget，不阻塞 tick 返回）
    // 让记忆系统对主动对话有感知，后续 RAG 检索可召回
    if !user_messages.is_empty() {
        let memory = brain.memory.clone();
        let msgs_clone = user_messages.clone();
        let char_id_for_mem = char_id.clone();
        tokio::spawn(async move {
            for (action, session_id) in msgs_clone.iter().zip(&delivered_sessions) {
                // Share 类未达发送阈值：直接跳过（不再入待分享池）
                // 设计变更：知识采集时已直接通过微信面板发送分享类链接，
                // Spontaneous/MoodDriven 触发器产出的 Share 若未达阈值则丢弃，
                // 让 LLM 在下次触发器中自主决定是否再次尝试分享。
                if matches!(action.content_type, crate::proactive::ContentType::Share) {
                    let score = action.value_score.unwrap_or(0.0);
                    if score < crate::proactive::SHARE_VALUE_THRESHOLD {
                        tracing::info!(
                            "[Proactive:{}] Share 未达阈值，丢弃: score={:.2}",
                            char_id_for_mem,
                            score
                        );
                        continue;
                    }
                }

                let mut meta = proactive_speech_metadata(action, &char_id_for_mem, session_id, &room);
                meta["content_type"] = json!(format!("{:?}", action.content_type).to_lowercase());
                meta["conversation_id"] = json!(session_id);
                meta["spoken_at"] = json!(spoken_at);
                let clean_for_mem = crate::utils::strip_markdown_syntax(&action.content);
                let _ = memory
                    .add_memory_with_metadata(
                        &clean_for_mem,
                        crate::memory::types::MemoryType::CasualConversation,
                        action.importance as f64,
                        vec![
                            "assistant".to_string(),
                            "proactive".to_string(),
                            "dialogue_turn".to_string(),
                            action.trigger.clone(),
                        ],
                        meta,
                    )
                    .await;
            }
        });

        // 第三者旁观记忆：主动消息也应被在线室友旁观记录
        // 仅桌宠气泡（Bubble）渠道的主动消息被旁观——这是角色在桌面上公开发出的声音。
        // 微信窗口（ChatWindow）是角色私聊通道，其他角色不应旁观。
        let speaker_id = char_id.clone();
        let user_msgs_for_observer: Vec<_> = user_messages
            .iter()
            .filter(|m| m.delivery_channel == crate::proactive::DeliveryChannel::Bubble && !m.is_room_speech())
            .cloned()
            .collect();
        if !user_msgs_for_observer.is_empty() {
            let observers: Vec<_> = {
                let chars = state.characters.read();
                chars
                    .iter()
                    .filter(|(id, _)| *id != &speaker_id)
                    .map(|(id, inst)| {
                        (id.clone(), inst.online.clone(), inst.brain.memory.clone())
                    })
                    .collect()
            };
            tokio::spawn(async move {
                for (other_id, online_lock, observer_memory) in observers {
                    if !*online_lock.read() {
                        continue;
                    }
                    for msg in &user_msgs_for_observer {
                        let agent_prefix = build_speaker_prefix(&speaker_id, "user", &other_id);
                        let agent_observation = format!("{} {}", agent_prefix, msg.content);
                        crate::memory::observer::record(
                            &observer_memory,
                            &agent_observation,
                            crate::memory::observer::ObservedTurn {
                                channel: "proactive",
                                speaker: &speaker_id,
                                listener: "user",
                                observer_id: &other_id,
                                source: None,
                                importance: 0.28,
                                extra_tags: &["proactive"],
                                log_label: "主动消息",
                            },
                        )
                        .await;
                    }
                }
            });
        }
    }

    // 跨角色消息：通过 CrossCharacterBus 发送给第一个在线室友
    // 这些消息是 LLM 为室友量身生成的（"对她说的话"），不走对话历史/记忆/LAST_SPOKEN
    if !cross_messages.is_empty() {
        deliver_cross_character_messages(&app, &state_arc, &char_id, cross_messages).await;
    }

    // 计算推荐的下次 tick 间隔（毫秒）
    // adaptive_tick_enabled=true 时根据空闲时间动态调整；否则使用配置的固定间隔
    // 策略 A：传入 char_id 让每个角色获得独立的随机抖动因子，tick 相位自然漂移
    let recommended_next_interval_ms = if brain.config.proactive.adaptive_tick_enabled {
        crate::proactive::compute_adaptive_tick_ms(ctx.idle_seconds, &char_id)
    } else {
        (brain.config.proactive.tick_interval * 1000) as u64
    };

    // 策略 D：告知前端本角色的跨角色冷却时长（对方发言后本角色应等待的毫秒数）
    // 使用与仲裁逻辑一致的动态 reluctance
    let behavior = crate::character_behavior::get_behavior(&char_id);
    let speak_ratio = compute_speak_ratio(&char_id);
    let ratio_mult = 0.6 + (speak_ratio - 0.5).clamp(-0.5, 0.5) * 1.8;
    let effective_cross_cooldown_ms =
        (CROSS_ROLE_COOLDOWN_SECS * behavior.arbitration.reluctance * ratio_mult * 1000.0) as u64;

    Ok(json!({
        "produced": produced,
        "messages": user_messages,
        "recommended_next_interval_ms": recommended_next_interval_ms,
        "effective_cross_cooldown_ms": effective_cross_cooldown_ms,
    }))
}

/// 投递跨角色消息给第一个在线室友
///
/// 从 `proactive_tick` 的 leader 和非 leader 路径抽取的公共逻辑。
/// 跨角色消息通过 `CROSS_CHARACTER_BUS` 发送，不写入对话历史/记忆/LAST_SPOKEN。
pub(crate) async fn deliver_cross_character_messages(
    app: &tauri::AppHandle,
    state: &Arc<AppState>,
    char_id: &str,
    cross_messages: Vec<crate::proactive::ProactiveAction>,
) {
    if cross_messages.is_empty() {
        return;
    }
    let mut deferred = Vec::new();
    for msg in &cross_messages {
        if crate::companion_runtime::quiet_reason(state).is_some() { break; }
        let Ok(source) = state.get_character(Some(char_id)) else { break; };
        if !msg.peer_social_spark
            && !source.brain.mind.peer_draft_is_current(&msg.content, chrono::Utc::now().timestamp())
        {
            continue;
        }
        let source_allowed = state.characters.read().get(char_id).is_some_and(|source|
            *source.online.read() && source.brain.proactive.autonomous_contact_allowed()
                && source.brain.presence.current() == crate::presence::PresenceState::Online);
        if !source_allowed { break; }
        let target = {
            // Never redirect a composed message to another character if the original leaves.
            // 指定了 listener 就只投给它；未指定时选关系最近的在线同伴，而不是随机第一个。
            let characters = state.characters.read();
            let eligible = |id: &str, inst: &crate::state::CharacterInstance| {
                id != char_id
                    && *inst.online.read()
                    && inst.brain.presence.current() == crate::presence::PresenceState::Online
            };
            let selected = if let Some(listener) = msg.listener.as_deref() {
                characters
                    .iter()
                    .find(|(id, inst)| eligible(id, inst) && id.as_str() == listener)
                    .map(|(id, inst)| (id.clone(), inst.name.clone()))
            } else {
                let social = crate::psychology::social_state::social_state();
                characters
                    .iter()
                    .filter(|(id, inst)| eligible(id, inst))
                    .max_by(|(a, _), (b, _)| {
                        let ia = social.get_pair(char_id, a).intimacy;
                        let ib = social.get_pair(char_id, b).intimacy;
                        ia.partial_cmp(&ib).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(id, inst)| (id.clone(), inst.name.clone()))
            };
            drop(characters);
            selected
        };
        if let Some((target_id, _)) = target {
            if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() {
                deferred.push(msg.clone());
                continue;
            }
            if msg.content.trim().is_empty() {
                tracing::info!(
                    "[Proactive:{}] 跨角色空文本消息，跳过发送: trigger={}",
                    char_id,
                    msg.trigger
                );
                continue;
            }
            // 对向互发去重：室友刚向本角色发起过跨角色交流时，本角色不再反向发起，
            // 否则两边的 tick 会各自把同一件事当成新鲜事对着说一遍。
            let claim_ts = chrono::Utc::now().timestamp() as f64;
            let reverse_initiated = {
                let mut recent = RECENT_CROSS_INITIATION.write();
                recent.retain(|_, ts| claim_ts - *ts < CROSS_MUTUAL_DEDUP_SECS);
                let reverse = recent
                    .get(&(target_id.clone(), char_id.to_string()))
                    .is_some();
                if !reverse {
                    recent.insert((char_id.to_string(), target_id.clone()), claim_ts);
                }
                reverse
            };
            if reverse_initiated {
                source.brain.proactive.ack_outbox(msg);
                tracing::info!(
                    "[Proactive:{}] 跳过对向互发：{} 刚向本角色发起过跨角色交流",
                    char_id,
                    target_id
                );
                continue;
            }
            let stream_id = generate_cross_stream_id();
            let req = CrossCharacterRequest {
                source_id: char_id.to_string(),
                target_id: target_id.clone(),
                message: msg.content.clone(),
                source_message_id: None,
                stream_id,
            };
            match CROSS_CHARACTER_BUS.send_autonomous(app, state, req).await {
                Ok(reply) => {
                    if reply.message_id.is_some() {
                        if let Ok(source) = state.get_character(Some(char_id)) {
                            source.brain.mind.record_opportunity_delivered(&msg.content, chrono::Utc::now().timestamp() as f64);
                            source.brain.proactive.ack_outbox(msg);
                        }
                    }
                    tracing::info!(
                        "[Proactive:{}] 跨角色对话 → {}: {:?} | 回复: {:?}",
                        char_id,
                        target_id,
                        msg.content,
                        reply
                    );
                    // Path B 续聊：由 PeerExchangePacer 控制有界多轮微对话（最多 2-3 拍）与拟人停顿。
                    // 任何一拍前若用户切回聊天、进入安静模式或下一位社交电量不足，立即自然收束。
                    let init_next_battery = state
                        .get_character(Some(char_id))
                        .map(|inst| inst.brain.mind.own_life.social_battery())
                        .unwrap_or(0.75);
                    let init_user_present = state
                        .get_character(Some(char_id))
                        .map(|inst| inst.brain.proactive.is_user_present_cached())
                        .unwrap_or(true);
                    if crate::proactive::PeerExchangePacer::should_continue_hop(
                        1,
                        reply.should_continue,
                        &reply.response_mode,
                        &reply.reply,
                        init_next_battery,
                        init_user_present,
                    ) {
                        let app_clone = app.clone();
                        let state_clone = state.clone();
                        let mut cur_source = target_id.clone();
                        let mut cur_target = char_id.to_string();
                        let mut cur_reply = reply;
                        tokio::spawn(async move {
                            let mut hop: u8 = 1;
                            loop {
                                let delay_ms = crate::proactive::PeerExchangePacer::pacing_delay_ms(
                                    hop,
                                    cur_reply.reply.chars().count(),
                                );
                                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                                if crate::companion_runtime::quiet_reason(&state_clone).is_some()
                                    || crate::companion_runtime::chat_input_active()
                                    || !crate::world::environment_agent::allows_peer_contact(
                                        &state_clone,
                                        &cur_source,
                                        &cur_target,
                                    )
                                {
                                    break;
                                }
                                let followup_req = CrossCharacterRequest {
                                    source_id: cur_source.clone(),
                                    target_id: cur_target.clone(),
                                    message: cur_reply.reply.clone(),
                                    source_message_id: cur_reply.message_id.clone(),
                                    stream_id: generate_cross_stream_id(),
                                };
                                match CROSS_CHARACTER_BUS
                                    .send_autonomous(&app_clone, &state_clone, followup_req)
                                    .await
                                {
                                    Ok(next_reply) => {
                                        hop = hop.saturating_add(1);
                                        std::mem::swap(&mut cur_source, &mut cur_target);
                                        let next_battery = state_clone
                                            .get_character(Some(&cur_target))
                                            .map(|inst| inst.brain.mind.own_life.social_battery())
                                            .unwrap_or(0.5);
                                        let user_present = state_clone
                                            .get_character(Some(&cur_target))
                                            .map(|inst| inst.brain.proactive.is_user_present_cached())
                                            .unwrap_or(true);
                                        if !crate::proactive::PeerExchangePacer::should_continue_hop(
                                            hop,
                                            next_reply.should_continue,
                                            &next_reply.response_mode,
                                            &next_reply.reply,
                                            next_battery,
                                            user_present,
                                        ) {
                                            break;
                                        }
                                        cur_reply = next_reply;
                                    }
                                    Err(_) => break,
                                }
                            }
                        });
                    }
                }
                Err(e) => {
                    // Autonomous send now only accepts into durable mail. An error
                    // means it was not accepted; keep the same draft and identity.
                    // 同时撤销互发占位：本次未送达，不该压制对方的反向发起。
                    let mut recent = RECENT_CROSS_INITIATION.write();
                    if recent
                        .get(&(char_id.to_string(), target_id.clone()))
                        .is_some_and(|ts| (*ts - claim_ts).abs() < f64::EPSILON)
                    {
                        recent.remove(&(char_id.to_string(), target_id.clone()));
                    }
                    drop(recent);
                    deferred.push(msg.clone());
                    tracing::warn!(
                        "[Proactive:{}] 跨角色对话失败 → {}: {}",
                        char_id,
                        target_id,
                        e
                    );
                }
            }
        } else {
            deferred.push(msg.clone());
            tracing::debug!(character = char_id, listener = ?msg.listener,
                "跨角色消息原定对象不在线，暂缓并保留原对象");
        }
    }
    if !deferred.is_empty() {
        if let Ok(source) = state.get_character(Some(char_id)) {
            source.brain.proactive.requeue_messages(deferred);
        }
    }
}

/// 消费所有待发送的主动行为
#[tauri::command]
pub async fn drain_proactive_messages(
    character_id: Option<String>,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Value, String> {
    let brain = state.get_character(character_id.as_deref())?.brain;
    if crate::companion_quiet::active() {
        brain.drain_proactive_messages();
        return Ok(json!({"messages":[],"produced":false,"reason":"do_not_disturb"}));
    }
    if crate::companion_runtime::chat_input_active() {
        return Ok(json!({"messages":[],"produced":false,"reason":"chat_input"}));
    }
    let mut messages = brain.drain_proactive_messages();
    messages.retain(deliverable_proactive_action);
    let cross_messages: Vec<_> = messages.iter()
        .filter(|message| message.trigger == "cross_character_reply").cloned().collect();
    messages.retain(|message| message.trigger != "cross_character_reply");
    deliver_cross_character_messages(&app, &state, &brain.char_id, cross_messages).await;
    if crate::companion_runtime::chat_input_active() {
        brain.proactive.requeue_messages(messages);
        return Ok(json!({"messages":[],"produced":false,"reason":"chat_input"}));
    }
    retain_topic_channel(&brain.char_id, brain.presence.current(), &mut messages);
    // Alternate drain must have exactly the same realtime/private-history delivery contract:
    // 投递：与 proactive_tick 同一份合并投递与记账契约。
    let spoken_at = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
    let room = super::chat::room_pets(&state);
    let delivered_sessions = deliver_user_messages_merged(&app, &state, &brain, &messages, spoken_at, &room)?;

    // 主动消息存入记忆系统
    if !messages.is_empty() {
        let char_id_for_mem = brain.char_id.clone();
        for (action, session_id) in messages.iter().zip(&delivered_sessions) {
            let mut meta = proactive_speech_metadata(action, &char_id_for_mem, session_id, &room);
            meta["content_type"] = json!(format!("{:?}", action.content_type).to_lowercase());
            meta["conversation_id"] = json!(session_id);
            meta["spoken_at"] = json!(spoken_at);
            let clean_for_mem = crate::utils::strip_markdown_syntax(&action.content);
            let _ = brain
                .memory
                .add_memory_with_metadata(
                    &clean_for_mem,
                    crate::memory::types::MemoryType::CasualConversation,
                    action.importance as f64,
                    vec![
                        "assistant".to_string(),
                        "proactive".to_string(),
                        "dialogue_turn".to_string(),
                        action.trigger.clone(),
                    ],
                    meta,
                )
                .await;
        }
    }

    Ok(json!({ "messages": messages }))
}

/// 标记本次主动消息被忽略
#[tauri::command]
pub async fn mark_proactive_ignored(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let brain = state.get_character(character_id.as_deref())?.brain;
    brain
        .proactive
        .on_ignored()
        .map_err(|e| e.to_string())
}

/// 桌宠相遇/相撞的两两冷却：同一对角色在窗口内只处理一次。
///
/// 两个窗口会各自上报一次"我碰到它了"，必须由后端按角色对去重，
/// 否则一次相遇会生成两条破冰、发起两次靠近。
static PEER_PROXIMITY_AT: Lazy<parking_lot::Mutex<std::collections::HashMap<String, f64>>> =
    Lazy::new(|| parking_lot::Mutex::new(std::collections::HashMap::new()));

/// 桌宠相遇上报：把"刚刚碰上室友"变成一次可感知的真实事件。
///
/// 两种触点，来自前端两条不同的位移链路：
/// - `bump`：窗口真的撞在一起（重力模式的同伴接触冲量，或巡游路径重叠）。
///   只记账 + 影响关系/情绪 + 留下思考素材，由前端播一个踉跄，不主动开话题。
/// - `greet`：两只桌宠走到了彼此身边。冷却允许时由本角色说一句破冰话，
///   经跨角色总线投给室友；对方的心智会自然接话，不再由这里编排。
///
/// 生成放到后台任务里，命令立即返回——前端巡游正处在 `ambientMoveInFlight`，
/// 不能被一次模型调用卡住，否则对方靠近的走位会一直等不到窗口空闲。
#[tauri::command]
pub async fn peer_proximity_event(
    character_id: String,
    peer_id: String,
    kind: String,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Value, String> {
    let bump = kind == "bump";
    if character_id == peer_id || crate::companion_quiet::active() {
        return Ok(json!({"accepted": false}));
    }
    let me = state.get_character(Some(&character_id))?;
    let peer = state.get_character(Some(&peer_id))?;
    let online = |instance: &crate::state::CharacterInstance| {
        *instance.online.read()
            && instance.brain.presence.current() == crate::presence::PresenceState::Online
    };
    if !online(&me) || !online(&peer) {
        return Ok(json!({"accepted": false, "reason": "offline"}));
    }

    let pair = if character_id < peer_id {
        format!("{character_id}:{peer_id}")
    } else {
        format!("{peer_id}:{character_id}")
    };
    let now = chrono::Local::now().timestamp() as f64;
    {
        let mut seen = PEER_PROXIMITY_AT.lock();
        seen.retain(|_, at| now - *at < 3600.0);
        let cooldown = if bump { 120.0 } else { 900.0 };
        if seen.get(&pair).is_some_and(|at| now - *at < cooldown) {
            return Ok(json!({"accepted": false, "reason": "cooldown"}));
        }
    }

    // 共享事实：两边的世界账本各记一条，彼此的私有心智也各留一份素材。
    // 撞到/遇到室友是桌面上真实发生的事，值得被想起来，而不是一次无声的穿模。
    let my_name = me.name.clone();
    let peer_name = peer.name.clone();
    let (event_kind, mine, theirs) = if bump {
        (
            "peer_bump",
            format!("在桌面上和 {peer_name} 撞到了一起"),
            format!("在桌面上和 {my_name} 撞到了一起"),
        )
    } else {
        (
            "peer_nearby",
            format!("走到 {peer_name} 身边，两个人正好对上眼"),
            format!("{my_name} 走到你身边，两个人正好对上眼"),
        )
    };
    for (instance, id, text) in [(&me, character_id.as_str(), &mine), (&peer, peer_id.as_str(), &theirs)] {
        crate::memory::unified_event_ledger::register_world_event(
            event_kind,
            text,
            vec!["behavior".to_string(), "peer".to_string(), event_kind.to_string()],
            now,
            Some(id),
        );
        instance.brain.mind.push_working_memory(
            text.clone(),
            crate::mind::WorkingMemorySource::WorldEvent,
        );
        instance.brain.mind.request_thought_refresh();
    }
    let sentiment = if bump { 0.15 } else { 0.35 };
    me.brain.psychology.apply_relationship_update(sentiment, 0.2);
    peer.brain.psychology.apply_relationship_update(sentiment, 0.2);

    if bump || !me.brain.proactive.autonomous_contact_allowed() {
        // 撞到只记这一次（去抖）；相遇但此刻不方便开口则不占用冷却，
        // 等角色状态恢复后还能真的打个招呼。
        if bump {
            PEER_PROXIMITY_AT.lock().insert(pair, now);
            return Ok(json!({"accepted": true, "spoken": false, "reason": "bump"}));
        }
        return Ok(json!({"accepted": false, "reason": "not_speaking"}));
    }
    PEER_PROXIMITY_AT.lock().insert(pair, now);
    crate::proactive::peer_social::record_pair_initiated(&character_id, &peer_id, now);

    let lang = me.brain.persona.get_language();
    let Some(prompt_step) = me.brain.chat_chain.as_ref().map(|chain| chain.prompt_step.clone()) else {
        return Ok(json!({"accepted": true, "spoken": false, "reason": "prompt_unavailable"}));
    };
    let router = Arc::clone(&me.brain.router);
    let source_id = character_id.clone();
    let target_id = peer_id.clone();
    let app_for_send = app.clone();
    let state_for_send = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        let Some(text) = crate::proactive::icebreaker::IcebreakerGenerator::generate_peer_greeting(
            &router,
            &prompt_step,
            &lang,
            &peer_name,
            &source_id,
        )
        .await
        else {
            tracing::debug!("[peer_proximity] 破冰生成失败，本次相遇保持安静");
            return;
        };
        let request = CrossCharacterRequest {
            source_id,
            target_id,
            message: text,
            source_message_id: None,
            stream_id: generate_cross_stream_id(),
        };
        if let Err(error) = CROSS_CHARACTER_BUS
            .send_autonomous(&app_for_send, &state_for_send, request)
            .await
        {
            tracing::warn!("[peer_proximity] 破冰投递失败: {error}");
        }
    });
    Ok(json!({"accepted": true}))
}

/// 即时更新主动对话运行时配置（设置面板保存后调用，无需 reinitialize）
///
/// 从当前 AppConfig 读取 proactive 段并注入 ProactiveOrchestrator，
/// 让 enabled / tick_interval / idle_threshold / min_trigger_interval /
/// proactivity / enable_idle_trigger / enable_window_change_trigger /
/// enable_away_reminder 8 个字段立即影响后续 tick。
#[tauri::command]
pub fn update_proactive_config(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let cfg = state.config.read().get_all().proactive.clone();
    if let Some(cid) = character_id {
        let brain = state.get_character(Some(&cid))?.brain;
        brain.proactive.set_config(cfg);
    } else {
        // 共享窗口（ConfigWindow）不指定角色时，更新所有角色的 proactive 配置
        let characters = state.characters.read();
        for instance in characters.values() {
            instance.brain.proactive.set_config(cfg.clone());
        }
    }
    Ok(())
}

/// 即时更新世界感知配置（设置面板保存后调用，无需 reinitialize）
///
/// 从当前 AppConfig 读取 world 段并注入 WorldStateProvider，
/// 让 enable / enable_weather / enable_inner_monologue /
/// latitude / longitude / sleep_start_hour / sleep_end_hour
/// 等字段立即生效。
/// 注意：`enable_memory_consolidation` 不在此列——它只在 Brain 构造时读取一次决定是否创建
/// MemoryConsolidator，实际靠 handleSave 中的 `reinitialize` 重建 Brain 生效。
/// - 关闭天气功能时同步清空天气缓存
/// - 总开关切换时启停活动日志后台线程
#[tauri::command]
pub fn update_world_config(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let cfg = state.config.read().get_all().world.clone();

    // 天气功能关闭时清空缓存，避免继续使用旧天气数据
    if !cfg.enable_weather {
        state.world_provider.clear_weather();
    }
    // 天气功能启用但还没注入天气源时（刚打开、或刚重启），自动注入
    if cfg.enable_weather && !state.world_provider.has_weather_source() {
        state.world_provider.set_weather_source(std::sync::Arc::new(crate::world::WeatherSource::new()));
    }
    // 更新全局共享的 WorldStateProvider 配置（跨角色只更新一次）
    state.world_provider.update_config(cfg.clone());

    // 各角色的 ActivityJournal 仍按角色独立启停（每角色独立的行为日志）
    // 同时：内心独白开关关闭时立即清空 current_thought 缓存（与当前想法共享同一滑块）
    let apply_journal = |brain: &crate::brain::brain::Brain| {
        let journal = brain.proactive.activity_journal().clone();
        if cfg.enable {
            journal.start();
        } else {
            journal.stop();
        }
        if !cfg.enable_inner_monologue {
            brain.mind.clear_current_thought();
        }
    };
    if let Some(cid) = character_id {
        let brain = state.get_character(Some(&cid))?.brain;
        apply_journal(&brain);
    } else {
        let characters = state.characters.read();
        for instance in characters.values() {
            apply_journal(&instance.brain);
        }
    }
    Ok(())
}

/// 自动检测设备地理位置（Windows 系统定位优先，IP 定位兜底）。
///
/// 检测成功后写入配置并更新 WorldStateProvider，返回 (纬度, 经度)。
/// 失败返回 None，用户可手动填写。
#[tauri::command]
pub async fn auto_detect_location(
    _character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Option<(f64, f64)>, String> {
    let location = crate::world::geolocation::detect_location().await;

    if let Some(ref info) = location {
        // 写入配置文件
        let cm = state.config.read();
        cm.set("world.latitude", json!(info.latitude))
            .map_err(|e| format!("保存纬度失败: {e}"))?;
        cm.set("world.longitude", json!(info.longitude))
            .map_err(|e| format!("保存经度失败: {e}"))?;
        cm.set("world.city", json!(info.city))
            .map_err(|e| format!("保存城市失败: {e}"))?;
        cm.set("world.region", json!(info.region))
            .map_err(|e| format!("保存地区失败: {e}"))?;
        cm.set("world.country", json!(info.country))
            .map_err(|e| format!("保存国家失败: {e}"))?;
        drop(cm);

        // 更新全局共享的 WorldStateProvider（地理位置为全局信息，跨角色只更新一次）
        let cfg = state.config.read().get_all().world.clone();
        state.world_provider.update_config(cfg);
        state.world_provider.set_location(crate::world::LocationSnapshot {
            latitude: info.latitude,
            longitude: info.longitude,
            city: info.city.clone(),
            region: info.region.clone(),
            country: info.country.clone(),
        });
    }

    Ok(location.map(|i| (i.latitude, i.longitude)))
}

/// Open Loop 检测的调用包装：从 brain 取出 router 后转发到 conversation 模块
async fn maybe_mark_open_loop(
    conv: &crate::conversation::Conversation,
    brain: &crate::brain::Brain,
) {
    crate::conversation::maybe_mark_open_loop(conv, &brain.memory, &brain.router).await;
}

/// 导出去向台账为 JSONL，作为离线评估集。
///
/// 每行包含角色、触发器、线程、来源、结果、原因码与折叠次数；
/// 不包含对话原文，可持续用真实运行数据回放「为什么说/为什么没说」。
#[tauri::command]
pub fn export_proactive_admission(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Value, String> {
    let ids: Vec<String> = match character_id {
        Some(id) => vec![id],
        None => state.characters.read().keys().cloned().collect(),
    };
    let dir = crate::utils::path::get_user_data_dir().join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建导出目录失败: {e}"))?;
    let path = dir.join(format!(
        "proactive_admission_{}.jsonl",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    ));
    let mut output = String::new();
    let mut count = 0usize;
    for id in &ids {
        for entry in crate::proactive::admission::dispositions(id) {
            let row = json!({
                "character_id": id,
                "id": entry.id,
                "at": entry.at,
                "trigger": entry.trigger,
                "thread": entry.thread,
                "origin": entry.origin,
                "outcome": entry.outcome,
                "reason": entry.reason,
                "detail": entry.detail,
                "count": entry.count,
            });
            output.push_str(&row.to_string());
            output.push('\n');
            count += 1;
        }
    }
    crate::utils::fs::write_atomic(&path, &output).map_err(|e| format!("写入导出文件失败: {e}"))?;
    Ok(json!({
        "path": path.to_string_lossy(),
        "characters": ids,
        "count": count,
    }))
}

#[cfg(test)]
mod topic_transport_tests {
    use super::*;
    use crate::proactive::{DeliveryChannel, ProactiveAction, ProactiveTrigger};
    #[test]
    fn proactive_command_future_fits_ui_stack() {
        // Infer the returned future type without constructing application state
        // or executing a tick (which would touch user data and model APIs).
        fn future_size<F: std::future::Future>(
            _: impl FnOnce(Option<String>, State<'static, Arc<AppState>>, tauri::AppHandle, Value) -> F,
        ) -> usize {
            std::mem::size_of::<F>()
        }
        let command_bytes = future_size(proactive_tick);
        let tick_bytes = future_size(proactive_tick_inner);
        assert!(command_bytes < 4096, "UI command future grew to {command_bytes} bytes");
        assert!(command_bytes < tick_bytes, "tick state must stay outside the IPC future");
        println!("proactive_tick IPC future: {command_bytes} bytes; inner tick: {tick_bytes} bytes");
    }

    #[test]
    fn non_online_presence_reroutes_queued_bubbles() {
        for presence in [crate::presence::PresenceState::Busy, crate::presence::PresenceState::Rest, crate::presence::PresenceState::Offline] {
            let id = format!("presence-channel-{}", presence.as_str());
            let manager = &crate::conversation::CONVERSATION_MANAGER;
            manager.force_new_session("user", &id, "same topic");
            manager.set_user_channel(&id, "direct");
            let mut actions = vec![ProactiveAction::from_trigger(ProactiveTrigger::Spontaneous, "hello".into(), 0.0)];
            retain_topic_channel(&id, presence, &mut actions);
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].delivery_channel, DeliveryChannel::ChatWindow);
            assert_eq!(manager.user_channel(&id).as_deref(), Some("wechat"));
            manager.close_pair_with_reason("user", &id, crate::conversation::CloseReason::Natural);
        }
    }

    #[test]
    fn queued_text_cannot_switch_a_spoken_topic() {
        let id = "channel-queue-test";
        let manager = &crate::conversation::CONVERSATION_MANAGER;
        manager.force_new_session("user", id, "same topic");
        manager.set_user_channel(id, "direct");
        let spoken = ProactiveAction::from_trigger(ProactiveTrigger::Spontaneous, "spoken".into(), 0.0);
        let mut text = spoken.clone();
        text.delivery_channel = DeliveryChannel::ChatWindow;
        let mut actions = vec![text.clone(), spoken];
        retain_topic_channel(id, crate::presence::PresenceState::Online, &mut actions);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].delivery_channel, DeliveryChannel::Bubble);
        manager.close_pair_with_reason("user", id, crate::conversation::CloseReason::Natural);
        let mut new_topic = vec![text];
        retain_topic_channel(id, crate::presence::PresenceState::Online, &mut new_topic);
        assert_eq!(new_topic.len(), 1);
    }

    #[test]
    fn room_speech_stays_public_while_present_and_drops_if_the_pet_leaves() {
        use crate::presence::PresenceState;
        let id = "room-queue-test";
        let manager = &crate::conversation::CONVERSATION_MANAGER;
        manager.force_new_session("user", id, "same topic");
        manager.set_user_channel(id, "direct");
        let mut action = ProactiveAction::from_trigger(ProactiveTrigger::Spontaneous, "hello, everyone".into(), 0.0);
        action.listener = Some("all".into());
        let mut actions = vec![action];
        retain_topic_channel(id, PresenceState::Busy, &mut actions);
        assert!(actions[0].is_room_speech());
        let meta = proactive_speech_metadata(&actions[0], id, "session", &[id.into(), "peer".into()]);
        assert_eq!(meta["listener"], "all");
        assert_eq!(meta["channel"], "broadcast");
        assert_eq!(meta["audience"], json!(["user", id, "peer"]));
        retain_topic_channel(id, PresenceState::Rest, &mut actions);
        assert!(actions.is_empty());
        manager.close_pair_with_reason("user", id, crate::conversation::CloseReason::Natural);
    }
}
