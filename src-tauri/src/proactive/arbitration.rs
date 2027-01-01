//! Shared speech history, rate adjustment and cooldowns for all conversation paths.
use crate::proactive::OnlineCompanion;
use crate::state::AppState;
use once_cell::sync::Lazy;
use parking_lot::RwLock;

/// 跨角色发言协调：记录每个角色最近一次主动发言的时间戳。
/// proactive_tick 触发前检查是否有其他角色在冷却窗口内发言过，
/// 若有则跳过本次，避免两个角色同时发言。
pub(crate) static LAST_SPOKEN: Lazy<RwLock<std::collections::HashMap<String, f64>>> =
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
            id.as_str() != char_id
                && *instance.online.read()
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
pub(crate) static LAST_SPOKEN_TEXT: Lazy<RwLock<std::collections::HashMap<String, String>>> =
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
        .map(|v| {
            v.iter()
                .filter(|&&ts| now_ts - ts <= SPEAK_HISTORY_WINDOW_SECS)
                .count()
        })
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
pub(crate) static SPEECH_RESERVATION: Lazy<RwLock<std::collections::HashMap<String, f64>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 策略 D：同时产出的判定窗口（秒）
pub(crate) const SPEECH_COLLISION_WINDOW_SECS: f64 = 5.0;

/// 策略 D：仲裁让步抑制表 —— 记录被仲裁抑制的角色及其抑制起始时间戳。
/// 在 yield_delay_secs 到期前，该角色的所有主动发言请求被直接跳过。
pub(crate) static YIELD_SUPPRESSION: Lazy<RwLock<std::collections::HashMap<String, f64>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 跨角色发言冷却（秒）：一个角色发言后，其他角色在此窗口内不主动发言
pub(crate) const CROSS_ROLE_COOLDOWN_SECS: f64 = 15.0;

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
        if state
            .last_spoken
            .get(id)
            .map_or(false, |ts| now - ts <= ARBITRATION_STATE_TTL)
        {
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

/// 检查某类事件是否应当写入（节流），命中则登记时间戳。
pub(crate) fn should_log_behavior(char_id: &str, kind: &str, now: f64) -> bool {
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
