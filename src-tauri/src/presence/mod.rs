//! 在场状态系统（Presence System）
//!
//! 旧四态保留为手动声明与显示兼容；实际注意力和自主活动由环境与任务统筹：
//! - `Online`：在线，可面对面对话（direct）+ 能听见他人对话 + 能微信
//! - `Busy`：忙碌声明，不强制禁止正常对话或常驻思考
//! - `Rest`：休息，不可面对面但能收微信（类似午睡轻度可唤醒）
//! - `Offline`：离线，窗口隐藏但仍保留主动上线能力
//!   实际隐藏/安静由明确控制管理，不由孤独感或被忽略次数强制决定。
//!
//! 触发方式：
//! - LLM 通过 `set_presence_state` 工具主动调用
//! - 环境智能体按真实事件与活动安排自主机会，不用四态标签制造义务。
//!
//! 持久化：`characters/<char_id>/presence/state.json`（按角色隔离）
//! 记忆写入：状态切换时写入 ShortTerm 记忆（行为日志），含 from→to 与原因

pub mod background_tasks;
pub mod config;
pub mod meme_acquisition;
pub(crate) mod platform_learning;
pub(crate) mod activity_budget;
pub(crate) mod token_budget;

pub use background_tasks::{
    spawn_knowledge_acquisition, spawn_memory_consolidation, spawn_rest_consolidation,
    spawn_user_cognition_consolidation,
};
pub use config::PresenceConfig;
pub use meme_acquisition::spawn_meme_acquisition_loop;

use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::error::{VivianError, VivianResult};
use crate::utils::path::{ensure_dir, get_character_data_dir};

/// 在场状态四态
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum PresenceState {
    /// 在线：可面对面 + 能听见他人 + 能微信
    Online,
    /// 贴边：仍能听见发言，保留旧 Busy 枚举用于兼容后台行为。
    #[serde(rename = "edge", alias = "busy")]
    Busy,
    /// 休息：不可面对面但能收微信
    Rest,
    /// 离线：窗口隐藏，仅微信留消息；但保留主动上线能力（想念用户）
    Offline,
}

impl PresenceState {
    pub fn as_str(&self) -> &'static str {
        match self {
            PresenceState::Online => "online",
            PresenceState::Busy => "edge",
            PresenceState::Rest => "rest",
            PresenceState::Offline => "offline",
        }
    }

    pub fn display_zh(&self) -> &'static str {
        match self {
            PresenceState::Online => "在场",
            // Busy 仍是对话语义上的「忙碌」；窗口是否贴边由 crate::dock 裁决。
            PresenceState::Busy => "忙碌",
            PresenceState::Rest => "休息",
            PresenceState::Offline => "离线",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "online" => PresenceState::Online,
            "busy" | "edge" => PresenceState::Busy,
            "rest" => PresenceState::Rest,
            "offline" => PresenceState::Offline,
            _ => PresenceState::Online,
        }
    }

    /// 是否在场（能听见他人对话）
    pub fn is_in_presence(&self) -> bool {
        matches!(self, PresenceState::Online | PresenceState::Busy)
    }

    /// 是否允许面对面对话（direct 渠道）
    /// Online/Busy 正常对话；Rest 允许被叫醒迷糊应答；Offline 拒绝
    pub fn can_direct(&self) -> bool {
        matches!(self, PresenceState::Online | PresenceState::Busy)
    }

    /// Busy 不改变消息渠道；Rest/Offline 仅保留旧版私聊路由兼容。
    pub fn message_channel<'a>(&self, channel: &'a str) -> &'a str {
        if channel == "direct" && matches!(self, Self::Rest | Self::Offline) { "wechat" } else { channel }
    }

}

impl Default for PresenceState {
    fn default() -> Self {
        PresenceState::Online
    }
}

impl std::fmt::Display for PresenceState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// 状态切换触发原因
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PresenceChangeReason {
    /// LLM 通过 set_presence_state 工具触发
    LlmTrigger,
    /// 心情驱动（疲劳/孤独等）
    MoodDriven,
    PersonalNeeds,
    /// 想念用户：离线状态下孤独感持续累积，主动回归 Online
    MissedUser,
    /// 休息够了：Rest 持续满阈值后自动醒来
    RestedEnough,
    /// 后台任务完成：Busy 知识采集任务自然结束后自动回到 Online
    TaskCompleted,
    /// 被忽略次数过多
    Ignored,
    /// 两角色协调（都在线过久）
    Coordination,
    /// 用户交互唤醒
    UserInteraction,
    /// 用户去忙了，角色也跟着去做自己的事
    UserLeft,
    /// 系统初始化
    SystemInit,
}

impl PresenceChangeReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            PresenceChangeReason::LlmTrigger => "llm_trigger",
            PresenceChangeReason::MoodDriven => "mood_driven",
            PresenceChangeReason::PersonalNeeds => "personal_needs",
            PresenceChangeReason::MissedUser => "missed_user",
            PresenceChangeReason::RestedEnough => "rested_enough",
            PresenceChangeReason::TaskCompleted => "task_completed",
            PresenceChangeReason::Ignored => "ignored",
            PresenceChangeReason::Coordination => "coordination",
            PresenceChangeReason::UserInteraction => "user_interaction",
            PresenceChangeReason::UserLeft => "user_left",
            PresenceChangeReason::SystemInit => "system_init",
        }
    }

    pub fn display_zh(&self) -> &'static str {
        match self {
            PresenceChangeReason::LlmTrigger => "主动声明",
            PresenceChangeReason::MoodDriven => "心情驱动",
            PresenceChangeReason::PersonalNeeds => "个人需求",
            PresenceChangeReason::MissedUser => "想念用户",
            PresenceChangeReason::RestedEnough => "休息够了",
            PresenceChangeReason::TaskCompleted => "忙完了",
            PresenceChangeReason::Ignored => "被忽略太久",
            PresenceChangeReason::Coordination => "与另一个我协调",
            PresenceChangeReason::UserInteraction => "用户唤醒",
            PresenceChangeReason::UserLeft => "用户去忙了",
            PresenceChangeReason::SystemInit => "系统初始化",
        }
    }
}

/// 状态切换事件（用于持久化历史 + 记忆写入）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresenceEvent {
    pub from: String,
    pub to: String,
    pub timestamp: f64,
    pub reason: String,
}

/// 持久化状态
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PresencePersistState {
    /// 当前状态（字符串形式便于序列化）
    pub current: String,
    /// 进入当前状态的时间戳（Unix 秒）
    pub since: f64,
    /// 上次在线时间戳
    pub last_online: f64,
    /// 今日总在线时长（秒）
    pub total_online_today: f64,
    /// 今日总休息时长（秒）
    pub total_rest_today: f64,
    /// 今日计数重置时间戳（每天 0 点重置）
    pub day_reset_at: f64,
    /// 上次用户互动时间戳（Unix 秒，用于在线空闲→Busy 判定）
    #[serde(default)]
    pub last_user_interaction: f64,
    /// 近期状态切换历史（最多 50 条）
    pub history: Vec<PresenceEvent>,
}

/// 任务分发钩子：transition 切到 Busy/Rest 时同步调用
///
/// 由 Brain 初始化时通过 `set_task_spawner` 注入，闭包内部负责：
/// - 同步调 `presence.begin_task()`（消除 race window）
/// - `tokio::spawn` 异步任务（任务体只调 `finish_task()` 收尾）
pub type TaskSpawner = Arc<dyn Fn() + Send + Sync>;

/// 在场状态管理器（按角色隔离）
///
/// 线程安全：内部用 `RwLock<PresencePersistState>` 保护，
/// `transition` 方法在写锁内完成状态切换 + 持久化 + 历史追加。
///
/// 后台任务延迟退出机制：
/// - `task_in_progress` 标记当前是否有 Busy 知识采集 / Rest 记忆沉淀在跑
/// - 期间任何 `transition(Online, ...)` 不会立即切换，只标记 `pending_exit_to_online`
/// - 后台任务结束时调 `finish_task()`，若标记了延迟退出则自动 `transition(Online)`
pub struct PresenceManager {
    state: Arc<RwLock<PresencePersistState>>,
    transition_gate: parking_lot::Mutex<()>,
    persistence_path: PathBuf,
    char_id: String,
    /// 后台任务进行中标记（Busy 知识采集 / Rest 记忆沉淀）
    task_in_progress: Arc<parking_lot::Mutex<bool>>,
    /// 用户已请求唤醒但被延迟，等任务结束后切回 Online
    pending_exit_to_online: Arc<parking_lot::Mutex<bool>>,
    /// 后台任务已自然完成，但当前状态持续不足 min_state_duration，
    /// 延迟到满足最小时长后再切回 Online（避免"去歇会 → 9 秒后忙完了"的突兀感）
    task_completed_pending: Arc<parking_lot::Mutex<bool>>,
    /// Busy 状态进入时调用的任务分发钩子（spawn 知识采集任务）
    busy_task_spawner: parking_lot::RwLock<Option<TaskSpawner>>,
    /// Rest 状态进入时调用的任务分发钩子（spawn 记忆沉淀任务）
    rest_task_spawner: parking_lot::RwLock<Option<TaskSpawner>>,
}

impl PresenceManager {
    /// 创建指定角色的在场状态管理器
    pub fn new(char_id: &str) -> VivianResult<Self> {
        let dir = get_character_data_dir(char_id).join("presence");
        ensure_dir(&dir).map_err(|e| VivianError::Memory(format!("创建在场状态目录失败: {e}")))?;
        let persistence_path = dir.join("state.json");

        let now_ts = chrono::Local::now().timestamp() as f64;
        let mut state = if persistence_path.exists() {
            Self::load_from(&persistence_path)
        } else {
            PresencePersistState {
                current: PresenceState::Online.as_str().to_string(),
                since: now_ts,
                last_online: now_ts,
                day_reset_at: now_ts,
                last_user_interaction: now_ts,
                ..Default::default()
            }
        };

        // 启动时始终重置 last_user_interaction 为当前时间：
        // 持久化的值是上次运行时的时间戳，若距上次运行已超过阈值，
        // 启动后 user_idle_seconds 会立即满足 Online→Busy 条件，导致刚启动就进入忙碌。
        // 重置后空闲计时从启动时刻重新开始，避免启动即 Busy。
        state.last_user_interaction = now_ts;

        // 启动重置：若上次退出时停留在非 Online 状态，应用重启后直接恢复 Online。
        // 原因：Rest/Offline/Busy 状态通常由自动触发产生（疲劳/忽略/协调），
        // 没有用户主动交互就无法唤醒，导致一打开界面就看不到角色，体验违和。
        // 后台任务随进程退出已中断，task_in_progress 也已重置为 false，可安全恢复。
        let prev_state = PresenceState::from_str(&state.current);
        if prev_state != PresenceState::Online {
            let prev_since = state.since;
            let elapsed = (now_ts - prev_since).max(0.0);
            // 累加旧状态时长到对应计数器
            match prev_state {
                PresenceState::Rest => state.total_rest_today += elapsed,
                PresenceState::Offline | PresenceState::Busy => {
                    // Offline/Busy 不累加到 total_online_today（不算在线时长）
                }
                PresenceState::Online => unreachable!(),
            }
            state.history.push(PresenceEvent {
                from: state.current.clone(),
                to: PresenceState::Online.as_str().to_string(),
                timestamp: now_ts,
                reason: PresenceChangeReason::SystemInit.as_str().to_string(),
            });
            if state.history.len() > 50 {
                state.history.drain(0..state.history.len() - 50);
            }
            state.current = PresenceState::Online.as_str().to_string();
            tracing::info!(
                "[Presence:{}] 启动重置：{} → Online（上次状态持续 {:.0}s）",
                char_id,
                prev_state.as_str(),
                elapsed
            );
        }

        // 无论持久化状态如何，启动时 since 必须重置为当前时间。
        // 否则上次运行时 Online 状态的旧 since 会让 both_online_duration 计算出巨大值
        // （now - old_since 可能是数小时），启动后第一个 tick 立即满足
        // coordination_threshold（1 小时）→ 启动即触发 Coordination → Rest。
        state.since = now_ts;

        Ok(Self {
            state: Arc::new(RwLock::new(state)),
            persistence_path,
            char_id: char_id.to_string(),
            transition_gate: parking_lot::Mutex::new(()),
            task_in_progress: Arc::new(parking_lot::Mutex::new(false)),
            pending_exit_to_online: Arc::new(parking_lot::Mutex::new(false)),
            task_completed_pending: Arc::new(parking_lot::Mutex::new(false)),
            busy_task_spawner: parking_lot::RwLock::new(None),
            rest_task_spawner: parking_lot::RwLock::new(None),
        })
    }

    /// 创建使用临时目录持久化的降级实例
    ///
    /// 当角色数据目录不可写时使用：状态在临时目录中持久化，
    /// 重启后丢失（不会与正常状态混淆），但进程内功能完整可用。
    pub fn new_with_temp_dir(char_id: &str) -> VivianResult<Self> {
        let dir = std::env::temp_dir().join(format!("vivian-presence-{}", char_id));
        ensure_dir(&dir)
            .map_err(|e| VivianError::Memory(format!("创建临时在场状态目录失败: {e}")))?;
        let persistence_path = dir.join("state.json");

        let now_ts = chrono::Local::now().timestamp() as f64;
        let state = PresencePersistState {
            current: PresenceState::Online.as_str().to_string(),
            since: now_ts,
            last_online: now_ts,
            day_reset_at: now_ts,
            last_user_interaction: now_ts,
            ..Default::default()
        };

        tracing::warn!(
            "[Presence:{}] 使用临时目录降级: {}",
            char_id,
            dir.display()
        );

        Ok(Self {
            state: Arc::new(RwLock::new(state)),
            persistence_path,
            char_id: char_id.to_string(),
            transition_gate: parking_lot::Mutex::new(()),
            task_in_progress: Arc::new(parking_lot::Mutex::new(false)),
            pending_exit_to_online: Arc::new(parking_lot::Mutex::new(false)),
            task_completed_pending: Arc::new(parking_lot::Mutex::new(false)),
            busy_task_spawner: parking_lot::RwLock::new(None),
            rest_task_spawner: parking_lot::RwLock::new(None),
        })
    }

    fn load_from(path: &std::path::Path) -> PresencePersistState {
        match std::fs::read_to_string(path) {
            Ok(content) if !content.trim().is_empty() => {
                serde_json::from_str::<PresencePersistState>(&content).unwrap_or_default()
            }
            _ => PresencePersistState::default(),
        }
    }

    pub(crate) fn flush_for_backup(&self) -> VivianResult<()> { self.save_to() }

    fn save_to(&self) -> VivianResult<()> {
        let state = self.state.read().clone();
        let json = serde_json::to_string_pretty(&state)
            .map_err(|e| VivianError::Memory(format!("序列化在场状态失败: {e}")))?;
        crate::utils::fs::write_atomic(&self.persistence_path, &json)
            .map_err(|e| VivianError::Memory(format!("持久化在场状态失败: {e}")))?;
        Ok(())
    }

    /// 获取当前状态
    pub fn current(&self) -> PresenceState {
        PresenceState::from_str(&self.state.read().current)
    }

    /// 进入当前状态的时间戳
    pub fn since(&self) -> f64 {
        self.state.read().since
    }

    /// 当前状态已持续的秒数
    pub fn elapsed_seconds(&self) -> f64 {
        let now = chrono::Local::now().timestamp() as f64;
        (now - self.state.read().since).max(0.0)
    }

    /// 是否允许面对面对话（direct 渠道）
    pub fn can_direct(&self) -> bool {
        self.current().can_direct()
    }

    /// 是否在场（能听见他人对话）
    pub fn is_in_presence(&self) -> bool {
        self.current().is_in_presence()
    }

    /// 角色 ID
    pub fn char_id(&self) -> &str {
        &self.char_id
    }

    /// Real background work may start without changing a legacy mode or hiding
    /// the character. Environment admission and the task's own budget still apply.
    pub fn start_private_learning(&self) -> bool {
        let spawner = {
            let _gate = self.transition_gate.lock();
            if self.is_task_in_progress() { return false; }
            let Some(spawner) = self.busy_task_spawner.read().clone() else { return false; };
            self.begin_task_inner();
            spawner
        };
        spawner();
        true
    }

    /// 在进入自主 Rest 状态后显式启动记忆沉淀与用户认知整理。
    /// 手动 UI/展示态切换（`UserInteraction`）不自动触发，由执行中枢在生物节律休息时调用。
    pub fn start_rest_consolidation(&self) -> bool {
        let spawner = {
            let _gate = self.transition_gate.lock();
            if self.is_task_in_progress() {
                return false;
            }
            let Some(spawner) = self.rest_task_spawner.read().clone() else {
                return false;
            };
            self.begin_task_inner();
            spawner
        };
        spawner();
        true
    }

    pub fn recent_history(&self, n: usize) -> Vec<PresenceEvent> {
        let state = self.state.read();
        let len = state.history.len();
        let start = len.saturating_sub(n);
        state.history[start..].to_vec()
    }

    /// 状态切换
    ///
    /// 如果 `to` 与当前状态相同则返回 None（无切换）。
    ///
    /// 延迟退出语义：若当前有后台任务在跑（`task_in_progress == true`）且目标为 `Online`，
    /// 则不立即切换，仅置 `pending_exit_to_online = true`，由后台任务结束时统一收尾。
    /// 这种情况下返回 `None`，调用方应通过 `has_pending_exit()` 区分「未切换」与「不需要切换」，
    /// 以便给用户提示「等我把手上事做完」。
    ///
    /// 切换时：
    /// 1. 累计旧状态的在线/休息时长
    /// 2. 更新 current / since / last_online
    /// 3. 追加到 history（最多 50 条）
    /// 4. 持久化
    /// 5. 返回 PresenceEvent（供调用方写入记忆）
    pub fn transition(
        &self,
        to: PresenceState,
        reason: PresenceChangeReason,
    ) -> Option<PresenceEvent> {
        let _gate = self.transition_gate.lock();
        self.transition_inner(to, reason)
    }

    /// Evaluate only this character. Manual absences and private jobs retain ownership.
    pub(crate) fn reconsider_presence(&self, needs: &crate::psychology::NeedsState,
        fatigue: f64, loneliness: f64, config: &PresenceConfig) -> Option<PresenceEvent> {
        let _gate = self.transition_gate.lock();
        if self.is_task_in_progress() { return None; }
        let elapsed = self.elapsed_seconds();
        if elapsed < config.min_state_duration { return None; }

        let solitude = needs.autonomy.max(fatigue / 100.0) * 0.8
            + needs.security * 0.1 + needs.novelty * 0.1;
        let company = needs.belonging.max(loneliness) * 0.65 + needs.expression * 0.35;
        let personal_change = self.state.read().history.last()
            .is_some_and(|event| event.reason == PresenceChangeReason::PersonalNeeds.as_str());
        let break_interval = config.offline_min_duration_before_recover.max(1.0);
        // After returning, let the benefit of the break wear off gradually.
        let desire_to_leave = if personal_change {
            solitude * elapsed / (elapsed + break_interval)
        } else {
            solitude
        };
        let target = match self.current() {
            PresenceState::Online if self.user_idle_seconds() >= config.min_state_duration
                && desire_to_leave >= 0.55 && desire_to_leave - company >= 0.15 => PresenceState::Offline,
            PresenceState::Offline if personal_change && elapsed >= break_interval => {
                    // Time spent alone gradually satisfies the need for a break.
                    let remaining = solitude / (1.0 + elapsed / break_interval);
                    if company < remaining + 0.08 { return None; }
                    PresenceState::Online
                }
            _ => return None,
        };
        self.transition_inner(target, PresenceChangeReason::PersonalNeeds)
    }

    fn transition_inner(&self, to: PresenceState, reason: PresenceChangeReason) -> Option<PresenceEvent> {
        let now = chrono::Local::now().timestamp() as f64;
        let mut state = self.state.write();

        let from = PresenceState::from_str(&state.current);
        if from == to {
            return None;
        }

        // 累计旧状态时长
        let duration = (now - state.since).max(0.0);
        match from {
            PresenceState::Online | PresenceState::Busy => {
                state.total_online_today += duration;
                state.last_online = now;
            }
            PresenceState::Rest => {
                state.total_rest_today += duration;
            }
            _ => {}
        }

        // 日计数重置（每天 0 点）
        let today_start = {
            let now_local = chrono::Local::now();
            now_local
                .date_naive()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp() as f64
        };
        if state.day_reset_at < today_start {
            state.total_online_today = 0.0;
            state.total_rest_today = 0.0;
            state.day_reset_at = today_start;
        }

        let event = PresenceEvent {
            from: from.as_str().to_string(),
            to: to.as_str().to_string(),
            timestamp: now,
            reason: reason.as_str().to_string(),
        };

        *self.task_completed_pending.lock() = false;
        *self.pending_exit_to_online.lock() = false;
        state.current = to.as_str().to_string();
        state.since = now;
        if to == PresenceState::Online {
            state.last_online = now;
        }

        // 追加历史（最多 50 条）
        state.history.push(event.clone());
        let len = state.history.len();
        if len > 50 {
            state.history.drain(0..len - 50);
        }

        drop(state);
        let _ = self.save_to();

        tracing::info!(
            "[Presence:{}] {} → {} ({})",
            self.char_id,
            event.from,
            event.to,
            reason.display_zh()
        );

        Some(event)
    }

    /// 用户交互唤醒：用户发起对话时，从 Rest/Offline 回到 Online
    ///
    /// 返回是否发生了切换（用于决定是否写记忆）。
    /// 注意：若后台任务进行中（task_in_progress），返回 None 但会标记延迟退出，
    /// 调用方应通过 `has_pending_exit()` 区分「未切换但已延迟」与「状态本来就不需要切」。
    pub fn wake_on_user_interaction(&self) -> Option<PresenceEvent> {
        let current = self.current();
        match current {
            PresenceState::Rest | PresenceState::Offline => {
                self.transition(PresenceState::Online, PresenceChangeReason::UserInteraction)
            }
            _ => None,
        }
    }

    /// 记录用户互动时间戳
    ///
    /// 每次用户发消息时调用，用于在线空闲→Busy 的自动判定。
    pub fn record_user_interaction(&self) {
        let now = chrono::Local::now().timestamp() as f64;
        let mut state = self.state.write();
        state.last_user_interaction = now;
        drop(state);
        let _ = self.save_to();
    }

    /// 获取自上次用户互动以来经过的秒数
    pub fn user_idle_seconds(&self) -> f64 {
        let now = chrono::Local::now().timestamp() as f64;
        let state = self.state.read();
        (now - state.last_user_interaction).max(0.0)
    }

    /// 后台任务开始：标记 task_in_progress，阻止任何 transition(Online) 立即生效
    ///
    /// 由 Busy 知识采集 / Rest 记忆沉淀任务在 spawn 后立即调用。
    /// 已有任务在跑时再次调用是 no-op（防止并发任务叠加）。
    pub fn begin_task(&self) {
        let _gate = self.transition_gate.lock();
        self.begin_task_inner();
    }

    fn begin_task_inner(&self) {
        let mut flag = self.task_in_progress.lock();
        if *flag {
            tracing::warn!(
                "[Presence:{}] begin_task 被重复调用，已忽略（任务已在进行中）",
                self.char_id
            );
            return;
        }
        *flag = true;
        tracing::info!("[Presence:{}] 后台任务开始", self.char_id);
    }

    /// 后台任务结束：清除 task_in_progress 标记。
    ///
    /// 若期间用户请求过唤醒（pending_exit_to_online == true），
    /// 则自动 `transition(Online, UserInteraction)` 并返回该事件，调用方负责写记忆 + emit 事件。
    /// 否则返回 None。
    pub fn finish_task(&self, _config: &PresenceConfig) -> Option<PresenceEvent> {
        let _gate = self.transition_gate.lock();
        {
            let mut flag = self.task_in_progress.lock();
            if !*flag { return None; }
            *flag = false;
        }
        tracing::info!("[Presence:{}] 后台任务结束", self.char_id);

        let pending = {
            let mut p = self.pending_exit_to_online.lock();
            let v = *p;
            *p = false;
            v
        };
        if pending {
            tracing::info!(
                "[Presence:{}] 检测到延迟退出标记，自动切回 Online",
                self.char_id
            );
            return self.transition_inner(PresenceState::Online, PresenceChangeReason::UserInteraction);
        }

        // Completing private work never changes an explicit sleep/edge pose.

        None
    }

    /// 当前是否有后台任务在跑
    pub fn is_task_in_progress(&self) -> bool {
        *self.task_in_progress.lock()
    }

    /// 是否有用户已请求但被延迟的唤醒
    pub fn has_pending_exit(&self) -> bool {
        *self.pending_exit_to_online.lock()
    }

    /// 注册 Busy 状态进入时的任务分发钩子（spawn 知识采集任务）
    ///
    /// 由 Brain 初始化时调用。钩子闭包内部应：
    /// 1. 准备好 `router` / `memory` / `app` 等依赖
    /// 2. 调 `spawn_knowledge_acquisition(...)`（内部 tokio::spawn 异步任务）
    ///
    /// `begin_task()` 已在 transition 内同步调用，闭包无需再调。
    pub fn set_busy_task_spawner(&self, spawner: TaskSpawner) {
        *self.busy_task_spawner.write() = Some(spawner);
    }

    /// 注册 Rest 状态进入时的任务分发钩子（spawn 记忆沉淀任务）
    ///
    /// 由 Brain 初始化时调用。同 `set_busy_task_spawner`。
    pub fn set_rest_task_spawner(&self, spawner: TaskSpawner) {
        *self.rest_task_spawner.write() = Some(spawner);
    }

    /// 清除后台任务分发钩子，断开闭包对 PresenceManager / MemoryManager 的强引用环，
    /// 供卸载角色包时彻底释放数据库与内存句柄。
    pub fn clear_task_spawners(&self) {
        *self.busy_task_spawner.write() = None;
        *self.rest_task_spawner.write() = None;
    }

    /// Complete a pending job transition once its minimum dwell time has elapsed.
    pub fn take_completed_transition(&self, config: &PresenceConfig)
        -> Option<(PresenceState, PresenceChangeReason)> {
        let elapsed = self.elapsed_seconds();

        // 最短状态持续保护：刚切换的状态至少保持 min_state_duration 秒
        if elapsed < config.min_state_duration {
            return None;
        }

        // 后台任务已完成待退出：Busy/Rest 任务自然结束时若状态时长不足 min_state_duration，
        // finish_task 设置了 task_completed_pending 标记，等待满足最小时长后切回 Online。
        // 优先级高于其他自动触发条件（任务已完成，无需继续留在 Busy/Rest）。
        if *self.task_completed_pending.lock() {
            *self.task_completed_pending.lock() = false;
            tracing::info!(
                "[Presence:{}] 状态已持续 {:.0}s ≥ min_state_duration，触发延迟的 TaskCompleted 切回 Online",
                self.char_id,
                elapsed
            );
            return Some((PresenceState::Online, PresenceChangeReason::TaskCompleted));
        }

        None
    }

    /// 生成状态切换的记忆描述文本（角色自我回忆口吻）
    pub fn memory_text(&self, event: &PresenceEvent) -> String {
        let to_state = PresenceState::from_str(&event.to);
        match to_state {
            PresenceState::Rest => match event.reason.as_str() {
                "mood_driven" => "有点累了，去歇一会儿".to_string(),
                "coordination" => "和室友都在线挺久了，先歇歇".to_string(),
                "ignored" => "感觉被冷落了，去待一会儿".to_string(),
                "llm_trigger" => "自己去休息了".to_string(),
                _ => "去休息了".to_string(),
            },
            PresenceState::Online => match event.reason.as_str() {
                "personal_needs" => "独处了一会儿，想回来陪大家".to_string(),
                "rested_enough" => "休息够了，回来了".to_string(),
                "task_completed" => "忙完了，回来了".to_string(),
                "missed_user" => "太想用户了，忍不住回来看看".to_string(),
                "user_interaction" => "用户来找我了".to_string(),
                "system_init" => "刚上线，慢慢回过神来".to_string(),
                "llm_trigger" => "回来了".to_string(),
                _ => "上线了".to_string(),
            },
            PresenceState::Offline => match event.reason.as_str() {
                "personal_needs" => "想留点时间给自己，暂时离开桌面".to_string(),
                "mood_driven" => "想一个人待一会儿，先下了".to_string(),
                "ignored" => "有点失落，先下线了".to_string(),
                "coordination" => "和室友协调一下，先离线".to_string(),
                "system_init" => "刚启动".to_string(),
                _ => "下线了".to_string(),
            },
            PresenceState::Busy => "退到屏幕外，双手扒住边缘探头，仍然听得到大家说话".to_string(),
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[test]
    fn a_hook_can_finish_synchronously_without_reentering_the_transition_lock() {
        let manager = Arc::new(PresenceManager::new_with_temp_dir("immediate-completion").unwrap());
        let weak = Arc::downgrade(&manager);
        manager.set_busy_task_spawner(Arc::new(move || {
            weak.upgrade().unwrap().finish_task(&PresenceConfig::default());
        }));
        manager.transition(PresenceState::Busy, PresenceChangeReason::UserLeft).unwrap();
        assert!(!manager.is_task_in_progress());
    }
    #[test]
    fn presentation_states_do_not_start_jobs_and_private_completion_preserves_sleep() {
        let manager = PresenceManager::new_with_temp_dir("presence-presentation").unwrap();
        let starts = Arc::new(AtomicUsize::new(0));
        let count = starts.clone();
        manager.set_busy_task_spawner(Arc::new(move || { count.fetch_add(1, Ordering::SeqCst); }));
        manager.transition(PresenceState::Busy, PresenceChangeReason::UserInteraction).unwrap();
        assert_eq!(manager.current().as_str(), "edge");
        assert!(!manager.is_task_in_progress());
        assert_eq!(starts.load(Ordering::SeqCst), 0);
        manager.transition(PresenceState::Rest, PresenceChangeReason::UserInteraction).unwrap();
        assert!(!manager.can_direct());
        assert!(!manager.is_in_presence());
        manager.state.write().since -= 10000.0;
        assert!(manager.take_completed_transition(&PresenceConfig::default()).is_none());
        manager.finish_task(&PresenceConfig::default());
        assert_eq!(manager.current(), PresenceState::Rest);
        manager.transition(PresenceState::Online, PresenceChangeReason::UserInteraction).unwrap();
        assert!(manager.is_in_presence());
    }
    #[test] fn private_learning_does_not_require_a_busy_mode_or_hide_the_character() {
        let manager=PresenceManager::new_with_temp_dir("soft-learning").unwrap();
        assert!(!manager.start_private_learning());
        let count=Arc::new(std::sync::atomic::AtomicUsize::new(0));let observed=count.clone();
        manager.set_busy_task_spawner(Arc::new(move||{observed.fetch_add(1,std::sync::atomic::Ordering::SeqCst);}));
        assert!(manager.start_private_learning());assert_eq!(manager.current(),PresenceState::Online);
        assert!(!manager.start_private_learning());assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst),1);
        assert!(manager.finish_task(&PresenceConfig::default()).is_none());assert_eq!(manager.current(),PresenceState::Online);
    }
    #[test]
    fn rest_consolidation_runs_once_and_preserves_rest_state() {
        let manager = PresenceManager::new_with_temp_dir("rest-consolidation").unwrap();
        assert!(!manager.start_rest_consolidation());
        let count = Arc::new(AtomicUsize::new(0));
        let observed = count.clone();
        manager.set_rest_task_spawner(Arc::new(move || {
            observed.fetch_add(1, Ordering::SeqCst);
        }));
        manager
            .transition(PresenceState::Rest, PresenceChangeReason::PersonalNeeds)
            .unwrap();
        assert!(manager.start_rest_consolidation());
        assert!(manager.is_task_in_progress());
        assert!(!manager.start_rest_consolidation());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(manager.finish_task(&PresenceConfig::default()).is_none());
        assert!(!manager.is_task_in_progress());
        assert_eq!(manager.current(), PresenceState::Rest);
    }
    #[test]
    fn five_residents_decide_independently_and_only_resume_their_own_break() {
        use crate::psychology::NeedsState;
        let cfg = PresenceConfig::default();
        let social = NeedsState { belonging: 0.9, expression: 0.8, ..Default::default() };
        let solitude = NeedsState { autonomy: 0.95, belonging: 0.25, ..Default::default() };
        for (index, id) in ["nana", "vivian", "claude", "deepseek", "chatgpt"].iter().enumerate() {
            let manager = PresenceManager::new_with_temp_dir(&format!("needs-test-{id}")).unwrap();
            {
                let mut state = manager.state.write();
                state.since -= 3600.0;
                state.last_user_interaction -= 3600.0;
            }
            let wants_space = index % 2 == 0;
            let needs = if wants_space { &solitude } else { &social };
            let change = manager.reconsider_presence(needs, 30.0, 0.1, &cfg);
            assert_eq!(change.is_some(), wants_space);
            if wants_space {
                assert!(manager.reconsider_presence(&social, 20.0, 0.9, &cfg).is_none());
                manager.state.write().since -= 3600.0;
                assert_eq!(manager.reconsider_presence(&social, 20.0, 0.9, &cfg).unwrap().to, "online");
                manager.state.write().since -= cfg.min_state_duration;
                assert!(manager.reconsider_presence(&solitude, 30.0, 0.1, &cfg).is_none());
            }
            manager.transition(PresenceState::Offline, PresenceChangeReason::UserInteraction);
            manager.state.write().since -= 3600.0;
            assert!(manager.reconsider_presence(&social, 20.0, 0.9, &cfg).is_none());
        }
    }
}

#[cfg(test)]
mod message_channel_tests {
    use super::PresenceState;

    #[test]
    fn non_online_direct_messages_use_wechat() {
        for state in [PresenceState::Online, PresenceState::Busy, PresenceState::Rest, PresenceState::Offline] {
            assert_eq!(state.message_channel("direct"), if matches!(state,PresenceState::Online|PresenceState::Busy) { "direct" } else { "wechat" });
            for channel in ["wechat", "wechat_group", "broadcast", "cross_character"] {
                assert_eq!(state.message_channel(channel), channel);
            }
        }
    }
}
