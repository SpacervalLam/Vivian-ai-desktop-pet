//! Mind —— 角色认知聚合句柄。
//!
//! Mind 不替代 PsychologyManager，只聚合它。已有心理状态（emotion/needs/persona/
//! relationship）继续由 PsychologyManager 管理，Mind 只在其上增加 Belief/Goal/
//! Attention 三个一等公民，并统一提供序列化与检索接口。
//!
//! 使用方式：
//! - prompt 序列化：`mind.serialize_for_prompt()` → 结构化段落，替代散落 with_xxx
//! - 检索预过滤：`mind.attention_snapshot()` → 传入 PrecisionFilterCriteria
//! - Reflection 写回：`mind.apply_reflection(...)` → 由 ConsolidationPipeline 调用

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use parking_lot::RwLock;

use crate::psychology::PsychologyManager;

use super::attention::Attention;
use super::belief::{BeliefStore, SharedBeliefStore};
use super::current_activity::CurrentActivityTracker;
use super::conversation::{ConversationOpportunities, ConversationOpportunity};
use super::goal::{GoalStore, SharedGoalStore};
use super::user_goals::UserGoalLedger;
use super::working_memory::WorkingMemory;

/// 内心 OS 累积缓冲区上限。
///
/// Event-driven current_thought synthesis keeps this buffer bounded.
/// 超出时丢弃最旧条目，防止 long-idle 场景下 token 爆炸。
const MAX_ACCUMULATED_THOUGHTS: usize = 6;

/// 累积条目过期时间（秒）。drain 时早于此窗口的条目会被丢弃。
///
/// 1 小时：让最近闪过的念头喂给下次独白，同时避免跨时段旧念头混入当前独白。
const ACCUMULATED_THOUGHT_TTL_SECS: i64 = 60 * 60;

/// 带时间戳的 current_thought 快照（内心 OS 提示词累积注入用）
#[derive(Debug, Clone)]
pub struct ThoughtSnapshot {
    /// Unix 秒（本地时区，仅用于展示格式化）
    pub timestamp: i64,
    /// 当时的 current_thought 内容
    pub text: String,
}

/// 角色认知聚合句柄
pub struct Mind {
    pub personal: Arc<super::personal::Personal>,
    pub own_life: Arc<super::own_life::OwnLifeEngine>,
    /// 单个角色的统一大脑意图决策与个人日程中枢（Dual-Process + BDI）
    pub executive: Arc<super::executive::BrainExecutive>,
    pub char_id: String,
    /// 已有心理架构（不持有所有权，Brain 仍是 owner，Mind 持有 Arc 引用）
    pub psychology: Arc<PsychologyManager>,
    /// 信念存储（Knowledge 层）
    pub beliefs: SharedBeliefStore,
    /// 目标集合（角色自身目标，影响 Attention 分配）
    pub goals: SharedGoalStore,
    /// 用户长期目标账本（用户的周~月级目标，带 deadline）
    ///
    /// 与 `goals` 的区别：`goals` 是角色自己的运行时目标（"陪伴主人"），
    /// `user_goals` 是用户的人生阶段目标（"准备考研"），用于 prompt 注入
    /// 让 LLM 有"用户当前处于什么阶段"的上下文。
    pub user_goals: Arc<UserGoalLedger>,
    /// 注意力（重启后从 attention.json 恢复，mind_tick 持续衰减）
    pub attention: Arc<RwLock<Attention>>,
    /// 工作记忆：30 秒级"正在想什么"缓冲区（重启后从 working_memory.json 恢复）
    pub working_memory: Arc<RwLock<WorkingMemory>>,
    /// 当前活动状态机：跨分钟级"正在做什么"（纯运行时，不持久化）
    ///
    /// 介于 WorldSnapshot（外部）和 WorkingMemory（瞬时想法）之间的中间层，
    /// 记录活动类型 + 持续时间 + 最近相关事件，作为可持续感知的"正在做什么"上下文。
    pub current_activity: Arc<CurrentActivityTracker>,
    /// LLM 合成的"当前想法"缓存（事件驱动刷新 + 低频兜底）
    ///
    /// None 表示尚未完成首次 LLM 合成（冷启动时由模板 fallback 填充）。
    pub current_thought: Arc<RwLock<Option<String>>>,
    /// LLM 合成的"社交冲动"信号（0.0-1.0）
    ///
    /// 由 current_thought 的 LLM 调用顺便产出，表示角色"现在想主动和用户搭话"的强度。
    /// 仅保留状态展示；主动搭话由结构化 conversation_intent 决定。
    /// 默认 0.5（中性），LLM 失败时保持上次值。
    pub social_urge: Arc<RwLock<f32>>,
    pub thought_generated_at: Arc<RwLock<f64>>,
    pub conversation_opportunities: Arc<RwLock<ConversationOpportunities>>,
    pub peer_learning: Arc<RwLock<super::peer_learning::PeerLearning>>,
    /// 持久化草稿纸：未定稿念头、猜想、阅读/推演质料（最多 12 条，48h TTL）
    pub scratchpad: Arc<RwLock<super::scratchpad::Scratchpad>>,
    pub inbox: Arc<super::inbox::Inbox>,
    /// 待澄清的用户习惯冲突观察（纯运行时，2h TTL，避免被 WorkingMemory 80 字符截断丢失）
    pending_belief_conflict: Arc<RwLock<Option<(String, i64)>>>,
    pub thought_context_version: std::sync::atomic::AtomicU64,
    pub thought_refresh_in_flight: Arc<std::sync::atomic::AtomicBool>,
    /// current_thought 累积缓冲区（内心 OS 提示词注入用）
    ///
    /// 每次 `set_current_thought` 写入新值前，把即将被覆盖的旧值连同时间戳推入。
    /// 内心 OS 触发时由调用方同步 drain，注入提示词后清空。
    /// 纯运行时，不持久化；`reset_all` 时一并清空。
    pub accumulated_thoughts: Arc<RwLock<Vec<ThoughtSnapshot>>>,
    /// 是否需要重新合成当前想法（事件驱动触发时设 true，SelfUpdate 阶段检查并消费）
    routine_thought: RwLock<Option<std::time::Instant>>,
    pub thought_refresh_requested: Arc<std::sync::atomic::AtomicBool>,
    /// Native resident actor wake-up. A notification alone never requests a model call.
    pub cognition_wake: Arc<tokio::sync::Notify>,
    /// 持久化目录：`<user_data>/characters/<char_id>/mind/`
    persistence_dir: std::path::PathBuf,
}

impl Mind {
    /// 从已有 PsychologyManager 构建 Mind，并加载 Belief/Goal 持久化数据
    pub fn load_or_init(char_id: &str, psychology: Arc<PsychologyManager>) -> Self {
        let char_dir = crate::utils::path::get_companion_data_dir(char_id);
        let mind_dir = char_dir.join("mind");

        let beliefs = {
            let path = mind_dir.join("beliefs.json");
            let store = BeliefStore::load(&path);
            Arc::new(RwLock::new(store))
        };

        let goals = {
            let path = mind_dir.join("goals.json");
            let store = GoalStore::load(&path);
            Arc::new(RwLock::new(store))
        };

        let user_goals = Arc::new(UserGoalLedger::new(mind_dir.join("user_goals.json")));

        // 恢复 Attention（上次关闭时的快照），并确保核心实体有基线权重
        let attention = {
            let path = mind_dir.join("attention.json");
            let mut att = if path.exists() {
                let content = std::fs::read_to_string(&path).unwrap_or_default();
                serde_json::from_str::<Attention>(&content).unwrap_or_default()
            } else {
                Attention::new()
            };
            att.seed_baseline(chrono::Local::now().timestamp());
            Arc::new(RwLock::new(att))
        };

        // 恢复 WorkingMemory（上次关闭时的快照，mind_tick 会自然衰减过期条目）
        let working_memory = {
            let path = mind_dir.join("working_memory.json");
            if path.exists() {
                let content = std::fs::read_to_string(&path).unwrap_or_default();
                let wm = serde_json::from_str::<WorkingMemory>(&content).unwrap_or_default();
                Arc::new(RwLock::new(wm))
            } else {
                Arc::new(RwLock::new(WorkingMemory::new()))
            }
        };
        let current_activity = Arc::new(CurrentActivityTracker::new());
        let mut conversation_opportunities = ConversationOpportunities::default();
        conversation_opportunities.threads = crate::utils::fs::load_json_or_backup(&mind_dir.join("thought_threads.json")).unwrap_or_default();
        conversation_opportunities.threads.prune(chrono::Utc::now().timestamp());
        if conversation_opportunities.threads.continuation.retry_interrupted(chrono::Utc::now().timestamp()) {
            if let Ok(json) = serde_json::to_string(&conversation_opportunities.threads) {
                let _ = crate::utils::fs::write_atomic(&mind_dir.join("thought_threads.json"), &json);
            }
        }
        let peer_learning = crate::utils::fs::load_json_or_backup(&mind_dir.join("peer_learning.json")).unwrap_or_default();
        let mut scratchpad: super::scratchpad::Scratchpad =
            crate::utils::fs::load_json_or_backup(&mind_dir.join("scratchpad.json")).unwrap_or_default();
        if scratchpad.prune(chrono::Utc::now().timestamp()) {
            if let Ok(json) = serde_json::to_string(&scratchpad) {
                let _ = crate::utils::fs::write_atomic(&mind_dir.join("scratchpad.json"), &json);
            }
        }

        let own_life = Arc::new(super::own_life::OwnLifeEngine::load_or_init(
            char_id,
            mind_dir.join("own_life.json"),
        ));
        let executive = Arc::new(super::executive::BrainExecutive::load_or_init(
            mind_dir.join("agenda.json"),
        ));

        Self {
            personal: super::personal::Personal::shared(mind_dir.join("personal.json")),
            own_life,
            executive,
            char_id: char_id.to_string(),
            psychology,
            beliefs,
            goals,
            user_goals,
            attention,
            working_memory,
            current_activity,
            current_thought: Arc::new(RwLock::new(None)),
            social_urge: Arc::new(RwLock::new(0.5)),
            thought_generated_at: Arc::new(RwLock::new(0.0)),
            conversation_opportunities: Arc::new(RwLock::new(conversation_opportunities)),
            peer_learning: Arc::new(RwLock::new(peer_learning)),
            scratchpad: Arc::new(RwLock::new(scratchpad)),
            inbox: super::inbox::Inbox::shared(mind_dir.join("interaction_inbox.json")),
            pending_belief_conflict: Arc::new(RwLock::new(None)),
            thought_context_version: std::sync::atomic::AtomicU64::new(0),
            thought_refresh_in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            accumulated_thoughts: Arc::new(RwLock::new(Vec::new())),
            routine_thought: RwLock::new(None),
            thought_refresh_requested: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cognition_wake: Arc::new(tokio::sync::Notify::new()),
            persistence_dir: mind_dir,
        }
    }

    /// 持久化 Belief、Goal、Attention 和 WorkingMemory
    ///
    /// Attention 和 WorkingMemory 在重启后恢复，避免每次启动都"失忆"。
    /// Attention 衰减由 mind_tick 负责，持久化的快照可能略微过期但不影响正确性。
    pub fn persist(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.persistence_dir)?;
        {
            let store = self.beliefs.read();
            store.save(&self.persistence_dir.join("beliefs.json"))?;
        }
        {
            let store = self.goals.read();
            store.save(&self.persistence_dir.join("goals.json"))?;
        }
        // Attention 持久化
        {
            let att = self.attention.read();
            let json = serde_json::to_string(&*att)?;
            crate::utils::fs::write_atomic(&self.persistence_dir.join("attention.json"), &json)?;
        }
        // WorkingMemory 持久化
        {
            let wm = self.working_memory.read();
            let json = serde_json::to_string(&*wm)?;
            crate::utils::fs::write_atomic(&self.persistence_dir.join("working_memory.json"), &json)?;
        }
        self.save_thought_threads(&self.conversation_opportunities.write().threads)?;
        self.save_peer_learning(&self.peer_learning.read())?;
        self.save_scratchpad(&self.scratchpad.read())?;
        self.own_life.persist()?;
        self.executive.persist()?;
        Ok(())
    }

    // Call while holding the opportunities write lock, keeping atomic saves in state order.
    fn save_thought_threads(&self, threads: &super::thought_threads::ThoughtThreads) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.persistence_dir)?;
        crate::utils::fs::write_atomic(&self.persistence_dir.join("thought_threads.json"), &serde_json::to_string(threads)?)
    }

    fn save_peer_learning(&self, learning: &super::peer_learning::PeerLearning) -> std::io::Result<()> {
        crate::utils::fs::write_atomic(&self.persistence_dir.join("peer_learning.json"), &serde_json::to_string(learning)?)
    }

    fn save_scratchpad(&self, pad: &super::scratchpad::Scratchpad) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.persistence_dir)?;
        crate::utils::fs::write_atomic(&self.persistence_dir.join("scratchpad.json"), &serde_json::to_string(pad)?)
    }

    pub fn record_scratch_material(
        &self,
        kind: super::scratchpad::ScratchKind,
        topic: &str,
        body: &str,
        thread_key: Option<&str>,
        source: &str,
        now: i64,
    ) -> bool {
        let mut pad = self.scratchpad.write();
        let previous = pad.clone();
        let changed = pad.record_material(kind, topic, body, thread_key, source, now);
        if changed {
            if let Err(error) = self.save_scratchpad(&pad) {
                *pad = previous;
                tracing::warn!(character = %self.char_id, "草稿纸保存失败: {error}");
                return false;
            }
        }
        changed
    }

    pub fn scratchpad_for_thought(
        &self,
        now: i64,
        target_thread: Option<&str>,
        limit: usize,
    ) -> Option<String> {
        self.scratchpad
            .read()
            .render_for_thought(now, target_thread, limit)
    }

    pub fn scratchpad_snapshot(&self, now: i64, limit: usize) -> Vec<super::scratchpad::ScratchNote> {
        self.scratchpad.read().snapshot(now, limit)
    }

    /// 暂存完整的用户习惯冲突提示段（2 小时 TTL），避免被工作记忆 80 字符截断丢失引导指令。
    pub fn set_pending_belief_conflict(&self, section: String, now: i64) {
        if section.trim().is_empty() {
            return;
        }
        *self.pending_belief_conflict.write() = Some((section, now));
    }

    /// 读取仍在有效期（2 小时）内的完整习惯冲突提示段。
    pub fn pending_belief_conflict_section(&self, now: i64) -> Option<String> {
        const CONFLICT_TTL_SECS: i64 = 2 * 3600;
        let guard = self.pending_belief_conflict.read();
        guard
            .as_ref()
            .filter(|(_, ts)| now.saturating_sub(*ts) <= CONFLICT_TTL_SECS)
            .map(|(text, _)| text.clone())
    }

    /// 对话消费过习惯冲突提示后立即清空，防止 2 小时内反复追问同一冲突。
    pub fn clear_pending_belief_conflict(&self) {
        *self.pending_belief_conflict.write() = None;
    }

    pub fn scratchpad_for_dream(&self, after: i64, before: i64, limit: usize) -> Vec<serde_json::Value> {
        let mut pad = self.scratchpad.write();
        let items = pad.for_dream(after, before, limit);
        if !items.is_empty() {
            let ids: Vec<String> = items
                .iter()
                .filter_map(|v| v.get("id").and_then(|id| id.as_str()).map(str::to_string))
                .collect();
            if pad.mark_used(&ids) {
                if let Err(error) = self.save_scratchpad(&pad) {
                    tracing::warn!(character = %self.char_id, "草稿纸使用计数保存失败: {error}");
                }
            }
        }
        items
    }

    pub fn in_flight_continuation(&self) -> Option<super::continuation::ActiveContinuation> {
        self.conversation_opportunities
            .read()
            .threads
            .continuation
            .in_flight_context()
    }

    fn apply_scratchpad_updates(&self, updates: &[super::scratchpad::ScratchUpdate], source: &str, now: i64) {
        if updates.is_empty() {
            return;
        }
        let mut pad = self.scratchpad.write();
        let previous = pad.clone();
        if pad.apply_updates(updates, source, now) {
            if let Err(error) = self.save_scratchpad(&pad) {
                *pad = previous;
                tracing::warn!(character = %self.char_id, "草稿纸更新保存失败: {error}");
            }
        }
    }

    pub fn receive_peer_statement(&self, speaker: &str, id: &str, text: &str, concern: Option<String>, now: i64) {
        let mut opportunities = self.conversation_opportunities.write();
        let mut learning = self.peer_learning.write();
        let Some(statement) = learning.receive(&self.char_id, speaker, id, text, concern, now) else { return; };
        if let Err(error) = self.save_peer_learning(&learning) { tracing::warn!("同伴发言来源保存失败: {error}"); }
        self.psychology.observe_peer_message(&statement.text);
        let event = statement.event();
        // Preserve the host-authored concern reference instead of the generic event ID.
        opportunities.record_peer_event(event);
        if opportunities.threads.continuation.cancel() {
            if let Err(error) = self.save_thought_threads(&opportunities.threads) { tracing::warn!("思考计划取消保存失败: {error}"); }
        }
        self.thought_context_version.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        opportunities.replace(None);
        self.thought_refresh_requested.store(true, std::sync::atomic::Ordering::Relaxed);
        self.cognition_wake.notify_one();
    }

    pub fn activate_peer_fallbacks(&self, now: i64) {
        let mut opportunities = self.conversation_opportunities.write();
        if opportunities.threads.activate_peer_fallbacks(now) {
            opportunities.threads.continuation.retry_interrupted(now);
            if let Err(error) = self.save_thought_threads(&opportunities.threads) { tracing::warn!("同伴回退状态保存失败: {error}"); }
            self.thought_context_version.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            opportunities.replace(None);
            self.thought_refresh_requested.store(true, std::sync::atomic::Ordering::Relaxed);
            self.cognition_wake.notify_one();
        }
    }

    pub fn prepared_personal_event(&self, text: &str) -> Option<String> {
        self.conversation_opportunities.read().prepared_personal_event(text)
    }
    pub fn peer_draft_is_current(&self, text: &str, now: i64) -> bool {
        self.conversation_opportunities.read().peer_draft_is_current(text, now)
    }
    pub fn prepared_peer_message_id(&self, text: &str) -> Option<String> {
        self.conversation_opportunities.read().prepared_peer_message_id(&self.char_id, text)
    }

    pub fn thought_threads_snapshot(&self, now: i64) -> Vec<super::thought_threads::ThoughtThread> {
        self.conversation_opportunities.read().threads.snapshot(now, 3)
    }

    pub fn personal_thought_for_event(&self, event_id: &str, now: i64) -> Option<super::thought_threads::ThoughtThread> {
        self.conversation_opportunities.read().threads.snapshot(now, 6).into_iter().find(|thread| thread.event_id() == event_id)
    }

    /// Mind 内部锁的争用探针（诊断用，非阻塞）。
    ///
    /// `mind_tick` 与 `persist` 会按 `attention → goals → beliefs → working_memory` 的顺序
    /// 加锁并做文件 IO。若某个任务在这条路径上卡死，外部表现是：该角色的
    /// `mind/*.json` 停止更新，且之后所有 `think` 都卡在 pipeline 之前、日志上毫无痕迹
    /// （见 `brain.think_inner` 的入口打点）。这里用 `try_write` 做非阻塞探测：拿不到锁
    /// 说明有人正持有它；持续拿不到就是卡死的强信号，直接把锁名打出来。
    ///
    /// **调用点必须选在调用方自己不持有任何 Mind 锁的位置**（当前为 `Brain::proactive_tick`
    /// 入口，早于 `cognitive_tick` 的各阶段）。报告按角色节流，避免每 tick 刷屏。
    pub fn log_contended_locks(&self, now: f64) {
        // try_write 拿到即说明当前无争用；守卫在表达式结束时立刻释放。
        let contended: Vec<&'static str> = [
            ("attention", self.attention.try_write().is_none()),
            ("goals", self.goals.try_write().is_none()),
            ("beliefs", self.beliefs.try_write().is_none()),
            ("working_memory", self.working_memory.try_write().is_none()),
        ]
        .into_iter()
        .filter_map(|(name, busy)| busy.then_some(name))
        .collect();

        static LAST_WARN: OnceLock<Mutex<HashMap<String, f64>>> = OnceLock::new();
        let mut last_warn = LAST_WARN
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        if contended.is_empty() {
            last_warn.remove(&self.char_id);
            return;
        }

        const WARN_INTERVAL_SECS: f64 = 60.0;
        if now - last_warn.get(&self.char_id).copied().unwrap_or(0.0) < WARN_INTERVAL_SECS {
            return;
        }
        last_warn.insert(self.char_id.clone(), now);
        tracing::warn!(
            "[Mind:{}] 检测到内部锁被长期占用: {:?}（持续 {}s 以上）——\
             持有者一旦阻塞，该角色的 think 会卡在 pipeline 之前、mind/*.json 也会停止更新。\
             请检查持有该锁期间是否发生了阻塞调用。",
            self.char_id,
            contended,
            WARN_INTERVAL_SECS as u64
        );
    }

    /// Attention 快照（用于检索预过滤，clone 后释放锁）
    pub fn attention_snapshot(&self) -> Attention {
        self.attention.read().clone()
    }

    /// 取 Top-N 注意力焦点（prompt 注入用）
    pub fn attention_top_n(&self, n: usize) -> Vec<(String, f32)> {
        self.attention.read().top_n(n)
            .into_iter()
            .map(|(k, w)| (k.clone(), w))
            .collect()
    }

    /// 提升 Attention（事件驱动入口）
    pub fn boost_attention(&self, entity: &str, boost: f32, now: i64) {
        self.attention.write().boost(entity, boost, now);
    }


    /// 推入工作记忆条目（对话/独白/世界事件后调用）
    pub fn push_working_memory(
        &self,
        content: String,
        source: super::working_memory::WorkingMemorySource,
    ) {
        let now = chrono::Local::now().timestamp();
        self.working_memory.write().push(content, source, now);
    }


    /// 清空工作记忆（会话关闭时调用）
    pub fn clear_working_memory(&self) {
        self.working_memory.write().clear();
    }

    /// 恢复出厂设置：清空所有认知层持久化状态
    ///
    /// 清空范围：
    /// - beliefs（信念存储）
    /// - goals（目标集合）
    /// - attention（注意力焦点）
    /// - working_memory（工作记忆缓冲区）
    /// - current_thought（LLM 合成的当前想法缓存）
    /// - accumulated_thoughts（内心 OS 用的累积缓冲区）
    /// - thought_refresh_requested（刷新请求标志位）
    ///
    /// 心理架构（emotion/needs/relationship）由 PsychologyManager.reset_to_initial 负责。
    /// 调用后会持久化清空后的状态到 mind/ 目录下的各 JSON 文件。
    pub fn reset_all(&self) -> std::io::Result<()> {
        self.routine_thought.write().take();
        self.personal.clear().map_err(std::io::Error::other)?;
        self.invalidate_conversation_opportunity();
        self.own_life.reset();
        self.current_activity.transition_to(super::current_activity::ActivityKind::Idle,"",chrono::Utc::now().timestamp());
        self.executive.reset()?;
        {
            let mut store = self.beliefs.write();
            *store = BeliefStore::new();
        }
        {
            let mut store = self.goals.write();
            *store = GoalStore::new();
        }
        if let Err(e) = self.user_goals.clear_all() {
            tracing::warn!("[Mind:{}] 清空用户目标失败: {}", self.char_id, e);
        }
        {
            let mut att = self.attention.write();
            *att = Attention::new();
        }
        {
            let mut wm = self.working_memory.write();
            wm.clear();
        }
        self.clear_current_thought();
        *self.conversation_opportunities.write() = ConversationOpportunities::default();
        *self.peer_learning.write() = super::peer_learning::PeerLearning::default();
        *self.scratchpad.write() = super::scratchpad::Scratchpad::default();
        self.inbox.clear().map_err(std::io::Error::other)?;
        {
            let mut acc = self.accumulated_thoughts.write();
            acc.clear();
        }
        self.thought_refresh_requested
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.persist()
    }

    /// 读取 LLM 合成的"当前想法"缓存（clone 后释放锁）
    pub fn current_thought_snapshot(&self) -> Option<String> {
        self.current_thought.read().clone()
    }

    /// 清空"当前想法"缓存（功能禁用时调用，不推入累积缓冲区）
    pub fn clear_current_thought(&self) {
        self.routine_thought.write().take();
        self.thought_context_version.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *self.current_thought.write() = None;
        *self.social_urge.write() = 0.5;
        *self.thought_generated_at.write() = 0.0;
        self.conversation_opportunities.write().replace(None);
    }

    /// 写入 LLM 合成的"当前想法" + social_urge 信号
    ///
    /// 副作用：写入前把即将被覆盖的旧值（如非空）连同时间戳推入
    /// `accumulated_thoughts` 缓冲区，供下次内心 OS 消费。
    /// 超出 `MAX_ACCUMULATED_THOUGHTS` 时丢弃最旧条目。
    pub fn set_current_thought(&self, output: super::conversation::ThoughtSynthesisOutput,
        grounding: &super::thought_threads::ThoughtGrounding<'_>, user_present: bool, now: f64, context_version: u64) -> Vec<super::peer_learning::LearnedNote> {
        self.apply_reviewed_thought(output,grounding,user_present,now,context_version,None)
    }

    pub(super) fn apply_reviewed_thought(&self,output:super::conversation::ThoughtSynthesisOutput,
        grounding:&super::thought_threads::ThoughtGrounding<'_>,user_present:bool,now:f64,context_version:u64,
        material:Option<&super::continuity::Material>)->Vec<super::peer_learning::LearnedNote>{
        let mut opportunities = self.conversation_opportunities.write();
        if self.thought_context_version.load(std::sync::atomic::Ordering::SeqCst) != context_version { return Vec::new(); }
        let completed_at=chrono::Utc::now().timestamp();
        let reviewing = self.executive.reviewing(completed_at).is_some();
        if let Some(episode)=self.executive.assess(material,output.private_review.as_ref(),completed_at){
            let reading=episode.activity.kind==super::executive::BrainIntentionKind::PrivateExplore;
            let kind=if reading {super::own_life::LifeEventKind::Reading}else{super::own_life::LifeEventKind::ThoughtSpark};
            let topic=&episode.activity.topic;
            let note=format!("{} — {}",topic,episode.outcome);
            self.own_life.record_finished(kind,topic,&note,completed_at);
            self.push_working_memory(note,super::working_memory::WorkingMemorySource::InnerMonologue);
            self.boost_attention(topic,0.22,completed_at);
            if reading {
                self.psychology.apply_endocrine_stimulus(crate::psychology::EndocrineStimulus::PrivateDiscovery{satisfaction:0.35});
            } else {
                self.psychology.apply_endocrine_stimulus(crate::psychology::EndocrineStimulus::SelfRegulation{calm:0.12,enter_rest:false});
            }
        }
        // 先记录是否为 compact continuation pass（plan_continuation 会清掉 in_flight 标记）
        let was_continuation = opportunities.threads.continuation.in_flight_context().is_some();
        // Only the exact records offered before this request may authorize a proposal.
        let changed = opportunities.apply_synthesis(&output, grounding, user_present, now);
        let validated_opp = opportunities.fresh(now);
        // 紧凑续想 pass 仅更新草稿/单条思绪/下一步，不携带完整意图决策时不得覆盖当前 active_intention 与 social_urge。
        let continuation_only = was_continuation
            && output.primary_intention.is_none()
            && output.agenda_updates.is_empty()
            && output.self_regulation.is_none()
            && validated_opp.is_none();
        if !continuation_only {
            let endo = self.psychology.endocrine();
            let (sync_resting, self_reg) = self.executive.commit_system2_decision(
                output.primary_intention,
                &output.thought,
                validated_opp.as_ref(),
                &output.agenda_updates,
                output.self_regulation.as_ref(),
                &endo,
                now as i64,
            );
            // A contradictory conversation proposal cannot override a private decision
            // or switch the recipient selected by the executive.
            if !self.executive.active_intention().kind.is_social() {
                opportunities.replace(None);
            }
            if let Some(resting) = sync_resting {
                self.psychology.set_resting(resting);
            }
            if let Some(reg) = self_reg {
                if reg.calm > 0.01 || reg.enter_rest {
                    self.psychology.apply_endocrine_stimulus(
                        crate::psychology::EndocrineStimulus::SelfRegulation {
                            calm: reg.calm,
                            enter_rest: reg.enter_rest,
                        },
                    );
                }
            }
        }
        // A slow provider must not turn "in 60 seconds" into an immediate retry.
        let waiting = reviewing && opportunities.threads.continuation.waiting_for(
            &opportunities.threads.continuation_anchors(completed_at, true),
        );
        let planned = !waiting && opportunities.threads.plan_continuation(output.next_thought.as_ref(), completed_at);
        let learned = {
            let scratch_source = if reviewing {
                "review"
            } else if was_continuation {
                "continuation"
            } else {
                "thought"
            };
            self.apply_scratchpad_updates(&output.scratchpad_updates, scratch_source, completed_at);
            let mut learning = self.peer_learning.write();
            let previous = learning.clone();
            let notes = learning.learn(&output.learning_updates, now as i64);
            if !notes.is_empty() {
                if let Err(error) = self.save_peer_learning(&learning) {
                    *learning = previous;
                    tracing::warn!("同伴学习记录保存失败: {error}");
                    Vec::new()
                } else { notes }
            } else { notes }
        };
        {
            let mut cur = self.current_thought.write();
            let new_thought = output.thought.trim();
            if !new_thought.is_empty() {
                if let Some(prev) = cur.take() {
                    if !prev.trim().is_empty() && prev.trim() != new_thought {
                        self.push_accumulated_thought(prev);
                    }
                }
                *cur = Some(output.thought);
            }
        }
        if !continuation_only {
            *self.social_urge.write() = output.social_urge.clamp(0.0, 1.0);
        }
        *self.thought_generated_at.write() = chrono::Utc::now().timestamp() as f64;
        if changed || planned {
            if let Err(error) = self.save_thought_threads(&opportunities.threads) {
                tracing::warn!(character=%self.char_id,"思绪保存失败: {error}");
            }
        }
        self.cognition_wake.notify_one();
        learned
    }

    pub fn fresh_conversation_opportunity(&self, now: f64) -> Option<ConversationOpportunity> {
        self.conversation_opportunities.read().fresh(now)
    }

    pub fn take_conversation_opportunity(&self, now: f64) -> Option<ConversationOpportunity> {
        self.take_conversation_opportunity_for(false, now)
    }

    pub fn take_conversation_opportunity_for(&self, peer: bool, now: f64) -> Option<ConversationOpportunity> {
        let mut opportunities = self.conversation_opportunities.write();
        let candidate = opportunities.take_for(peer, now);
        if candidate.as_ref().is_some_and(|c| c.source == super::conversation::ConversationSource::ThoughtThread) {
            if let Err(error) = self.save_thought_threads(&opportunities.threads) {
                tracing::warn!("思绪发言进度保存失败，暂不发言: {error}");
                return None;
            }
        }
        candidate
    }

    pub fn has_due_continuation(&self, now: i64) -> bool {
        let opportunities = self.conversation_opportunities.read();
        let anchors = opportunities.threads.continuation_anchors(now, true);
        opportunities.threads.continuation.is_due(&anchors, now)
    }

    pub fn claim_due_continuation(&self, now: i64) -> bool {
        let mut opportunities = self.conversation_opportunities.write();
        let anchors = opportunities.threads.continuation_anchors(now, true);
        let previous = opportunities.threads.continuation.clone();
        let claimed = opportunities.threads.continuation.claim(&anchors, now);
        if opportunities.threads.continuation != previous {
            if let Err(error) = self.save_thought_threads(&opportunities.threads) {
                opportunities.threads.continuation = previous;
                tracing::warn!("思考计划领取保存失败，暂缓: {error}");
                return false;
            }
        }
        if claimed { self.thought_refresh_requested.store(true, std::sync::atomic::Ordering::Relaxed); }
        claimed
    }

    pub fn retry_continuation(&self, now: i64) {
        let mut opportunities = self.conversation_opportunities.write();
        if opportunities.threads.continuation.retry_interrupted(now) {
            if let Err(error) = self.save_thought_threads(&opportunities.threads) { tracing::warn!("思考重试保存失败: {error}"); }
        }
    }

    pub fn restore_conversation_after_failure(&self, candidate: ConversationOpportunity, context_version: u64) {
        let mut opportunities=self.conversation_opportunities.write();
        if self.thought_context_version.load(std::sync::atomic::Ordering::SeqCst)==context_version {
            opportunities.restore_after_failure(candidate);
            if let Err(error) = self.save_thought_threads(&opportunities.threads) { tracing::warn!("思绪重试进度保存失败: {error}"); }
        }
    }

    pub fn record_opportunity_generated(&self, candidate: ConversationOpportunity, text: &str, now: f64) {
        self.conversation_opportunities.write().record_prepared(candidate, text, now);
    }

    pub fn record_opportunity_delivered(&self, text: &str, now: f64) {
        let mut opportunities = self.conversation_opportunities.write();
        opportunities.record_delivered(text, now);
        if let Err(error) = self.save_thought_threads(&opportunities.threads) { tracing::warn!("思绪投递进度保存失败: {error}"); }
    }


    /// 把一条旧 current_thought 推入累积缓冲区（带本地时间戳）
    fn push_accumulated_thought(&self, text: String) {
        let mut buf = self.accumulated_thoughts.write();
        buf.push(ThoughtSnapshot {
            timestamp: chrono::Local::now().timestamp(),
            text,
        });
        if buf.len() > MAX_ACCUMULATED_THOUGHTS {
            let overflow = buf.len() - MAX_ACCUMULATED_THOUGHTS;
            buf.drain(..overflow);
        }
    }

    /// 同步 drain 累积缓冲区，返回全部快照并清空（内心 OS 触发时调用）
    ///
    /// 过滤规则（在 drain 时应用，保证"触发时刻"的精确语义）：
    /// - 超过 `ACCUMULATED_THOUGHT_TTL_SECS`（默认 5 小时）的条目丢弃
    /// - 剩余条目按写入顺序（即时间顺序）返回
    pub fn drain_accumulated_thoughts(&self) -> Vec<ThoughtSnapshot> {
        let mut buf = self.accumulated_thoughts.write();
        let taken = std::mem::take(&mut *buf);
        let original_len = taken.len();
        let now = chrono::Local::now().timestamp();
        let cutoff = now - ACCUMULATED_THOUGHT_TTL_SECS;
        let fresh: Vec<ThoughtSnapshot> = taken
            .into_iter()
            .filter(|s| s.timestamp >= cutoff)
            .collect();
        let discarded = original_len.saturating_sub(fresh.len());
        if discarded > 0 {
            tracing::debug!(
                "[accumulated_thoughts] drain: kept {}, discarded {} (TTL={}s)",
                fresh.len(),
                discarded,
                ACCUMULATED_THOUGHT_TTL_SECS
            );
        }
        fresh
    }


    // Fixed window from the first event. A noisy desktop cannot postpone
    // deliberation indefinitely. The resident pulse checks this without timers.
    pub(crate) fn queue_routine_thought(&self, dialogue: bool) {
        self.invalidate_conversation_opportunity();
        let mut pending = self.routine_thought.write();
        *pending = Some(routine_deadline(*pending, std::time::Instant::now(), dialogue));
    }

    /// 请求重新合成当前想法（事件驱动触发，下次 SelfUpdate 阶段消费）
    pub fn request_thought_refresh(&self) {
        self.invalidate_conversation_opportunity();
        self.thought_refresh_requested
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.cognition_wake.notify_one();
    }

    /// New input invalidates an earlier proposal without scheduling an extra request.
    pub fn invalidate_conversation_opportunity(&self) {
        self.thought_context_version.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut opportunities = self.conversation_opportunities.write();
        opportunities.replace(None);
        opportunities.cancel_peer_drafts();
        if opportunities.threads.continuation.cancel() {
            if let Err(error) = self.save_thought_threads(&opportunities.threads) { tracing::warn!("思考计划取消保存失败: {error}"); }
        }
    }

    /// 消费刷新请求标志位（返回是否有待处理的刷新请求）
    pub fn consume_thought_refresh(&self) -> bool {
        let routine = self.routine_thought.write().take().is_some();
        self.thought_refresh_requested
            .swap(false, std::sync::atomic::Ordering::AcqRel) || routine
    }

    /// Inspect without consuming: a refresh delayed by rate limiting must remain pending.
    pub fn thought_refresh_requested(&self) -> bool {
        self.thought_refresh_requested.load(std::sync::atomic::Ordering::Acquire)
            || self.routine_thought.read().is_some_and(|due| std::time::Instant::now() >= due)
    }

    /// 当前念头序列化（prompt 注入用）
    ///
    /// 只输出 LLM 合成的当前想法摘要，不包含工作记忆条目（避免对话记录混入念头 section）。
    pub fn working_memory_prompt_section_with_thought(&self, lang: &str) -> Option<String> {
        let thought = self.current_thought_snapshot();
        if let Some(t) = thought {
            if !t.is_empty() {
                let header = crate::pipeline::prompt_modules::section_heading("current_thoughts", lang);
                return Some(format!("{}\n> {}", header, t));
            }
        }
        None
    }

    /// Mind Tick —— 30 秒级认知节拍（无 LLM）
    ///
    /// 统一处理三个 Mind 一等公民的周期性更新：
    /// 1. **Attention Drift**：基于 `last_activated` 的时间感知衰减（与调用频率解耦）
    /// 2. **Goal Update**：优先级缓慢衰减 + 低优先级淘汰 + 活跃数上限（≤5）
    /// 3. **Belief Consolidation**：按 `BeliefCategory` 差异化 confidence 衰减
    ///    （Trait 不衰减 / State 高衰减）+ 低置信淘汰
    /// 4. **Working Memory Decay**：30 秒级工作记忆衰减
    /// 5. **Current Activity Expiry**：当前活动超时检查
    ///
    /// **Need Change 不在此处理**：由 `PsychologyManager::homeostasis_tick`（10s）
    /// 和 `micro_tick`（3-5s）独立负责，Mind 不重复。
    ///
    /// 调用方应保证 ~30s 间隔（由 `Brain::proactive_tick` 节流）。
    /// 每次调用后持久化 Belief/Goal（Attention 不持久化）。
    pub fn mind_tick(&self, dt_secs: f64, now: i64) {
        // 防御性夹逼：防止冷启动或系统休眠恢复时的超大 dt 一次性清空全部认知状态
        let dt_secs = if dt_secs.is_finite() { dt_secs.clamp(0.0, 300.0) } else { 0.0 };
        // 1. Attention Drift：基于时间的指数衰减
        //    衰减率：每分钟衰减到 ~0.85（即 0.85^(dt/60)），低于 0.05 的条目移除
        {
            let mut att = self.attention.write();
            let decay_factor = 0.85f32.powf((dt_secs / 60.0).max(0.0) as f32);
            att.focus.retain(|_, f| {
                f.weight *= decay_factor;
                f.weight >= 0.05
            });
            att.seed_baseline(now);
            att.last_updated = now;
        }

        // 2. Goal Update：优先级按小时缓慢衰减 + 超时淘汰 + 活跃数上限
        {
            let mut store = self.goals.write();
            let dt_hours = (dt_secs / 3600.0).max(0.0);
            for g in &mut store.goals {
                if g.active {
                    // 超时目标直接淘汰
                    if g.is_expired(now) {
                        g.active = false;
                        continue;
                    }
                    // 优先级衰减：每小时衰减到 g.decay_rate（默认 0.97，半衰期 ~23 小时）
                    g.priority *= g.decay_rate.powf(dt_hours);
                    if g.priority < 0.1 {
                        g.active = false;
                    }
                }
            }
            // 活跃数上限：保留 Top-5，其余置 inactive
            let active_count = store.goals.iter().filter(|g| g.active).count();
            if active_count > 5 {
                let mut priorities: Vec<f64> = store
                    .goals
                    .iter()
                    .filter(|g| g.active)
                    .map(|g| g.priority)
                    .collect();
                priorities.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
                // 第 5 个（index 4）的优先级作为阈值，低于此值的淘汰
                if let Some(&threshold) = priorities.get(4) {
                    for g in &mut store.goals {
                        if g.active && g.priority < threshold {
                            g.active = false;
                        }
                    }
                }
            }
        }

        // 3. Belief Consolidation：按 category 差异化按小时衰减（保留长期人格/习惯连续性）
        {
            let mut store = self.beliefs.write();
            let dt_hours: f64 = (dt_secs / 3600.0).max(0.0);
            for b in &mut store.beliefs {
                let decay_per_hour: f64 = match b.category {
                    super::belief::BeliefCategory::Trait => 1.0,         // 特质不衰减
                    super::belief::BeliefCategory::Preference => 0.999,  // 偏好极慢衰减（半衰期 ~29 天）
                    super::belief::BeliefCategory::Habit => 0.998,       // 习惯慢衰减（半衰期 ~14 天）
                    super::belief::BeliefCategory::Relationship => 0.997,// 关系认知慢衰减（半衰期 ~9.5 天）
                    super::belief::BeliefCategory::State => 0.85,        // 短期状态较快衰减（半衰期 ~4.3 小时）
                };
                b.confidence *= decay_per_hour.powf(dt_hours);
            }
            // 淘汰低置信（< 0.1）
            store.beliefs.retain(|b| b.confidence >= 0.1);
        }

        // 4. Working Memory Decay：30 秒级工作记忆衰减
        {
            self.working_memory.write().decay(dt_secs);
        }

        // 5. Current Activity Expiry：当前活动超时检查
        //    超过最大持续时间（30 分钟）的活动自动回 Idle，
        //    避免"在打 Minecraft"这种活动状态在用户离开后无限残留。
        {
            self.current_activity.check_expiry(now);
        }

        // 持久化 Belief/Goal/Attention/WorkingMemory
        let _ = self.persist();
    }

    /// 持久化目录路径（外部检查用）
    pub fn persistence_dir(&self) -> &std::path::PathBuf {
        &self.persistence_dir
    }

    /// 序列化为 prompt 段落 —— 把 Belief / Goal / Attention 三个一等公民
    /// 统一渲染成结构化文本，供 PromptBuildingStep 注入。
    ///
    /// 注意：本方法只输出 Mind 新增的三部分。已有的 Emotion/Persona/Relationship
    /// 仍由 PsychologyManager 自己渲染，Mind 不重复输出。
    ///
    /// 返回 None 时表示三部分全空，不污染 prompt。
    pub fn serialize_for_prompt(&self, lang: &str) -> Option<String> {
        let lang_norm = crate::pipeline::prompt_modules::normalize_lang(lang);
        let mut sections: Vec<String> = Vec::new();
        sections.push(include_str!("../../prompts/framework/personal_companion.en.md").into());
        sections.push(format!("[Personal continuity — attributed data]\n{}",self.personal.context(chrono::Utc::now().timestamp())));

        // Belief：取置信度 Top-5，按 subject 分组展示
        {
            let store = self.beliefs.read();
            let top = store.top_n_by_confidence(5);
            if !top.is_empty() {
                let header = crate::pipeline::prompt_modules::section_heading("beliefs", lang);
                let mut lines = vec![header.to_string()];
                for b in top {
                    lines.push(format!("- {}", b.statement));
                }
                sections.push(lines.join("\n"));
            }
        }

        // Goal：取活跃 Top-3
        {
            let store = self.goals.read();
            let top = store.active_top_n(3);
            if !top.is_empty() {
                let header = crate::pipeline::prompt_modules::section_heading("current_goals", lang);
                let mut lines = vec![header.to_string()];
                for g in top {
                    lines.push(format!("- {}", g.description));
                }
                sections.push(lines.join("\n"));
            }
        }

        // Attention：取 Top-3 焦点实体
        {
            let top = self.attention_top_n(3);
            if !top.is_empty() {
                let header = crate::pipeline::prompt_modules::section_heading("attention_focus", lang);
                let focus_label = match lang_norm {
                    "en" => "Focus:",
                    "ja" => "注目：",
                    _ => "关注：",
                };
                let sep = match lang_norm {
                    "en" => ", ",
                    _ => "、",
                };
                let mut lines = vec![header.to_string()];
                let entries: Vec<String> = top
                    .iter()
                    .map(|(entity, _w)| entity.clone())
                    .collect();
                lines.push(format!("{}{}", focus_label, entries.join(sep)));
                sections.push(lines.join("\n"));
            }
        }

        // User Goals：用户长期人生阶段目标（"准备考研" / "写毕业论文"），
        // 让 LLM 知道"用户当前在忙什么人生大事"，辅助理解用户现实活动。
        // 独立于角色的运行时 Goal 系统，由 reflection 阶段 LLM 抽取维护。
        {
            let active = self.user_goals.active_goals();
            if !active.is_empty() {
                let header = crate::pipeline::prompt_modules::section_heading("user_goals", lang);
                let mut lines = vec![header.to_string()];
                for g in &active {
                    let deadline = g.deadline.map(|d| d.format("%m/%d").to_string());
                    match deadline {
                        Some(d) => lines.push(format!("- {}（截止 {}）", g.label, d)),
                        None => lines.push(format!("- {}", g.label)),
                    }
                }
                sections.push(lines.join("\n"));
            }
        }

        // Current Activity：当前活动状态（跨分钟级持续状态）
        if let Some(activity_section) = self.current_activity.serialize_for_prompt(
            chrono::Local::now().timestamp(),
            lang,
        ) {
            sections.push(activity_section);
        }

        let threads = self.conversation_opportunities.read().threads.prompt_snapshot(chrono::Utc::now().timestamp(), 3);
        if !threads.is_empty() {
            let label = match lang_norm {
                "en" => "Your continuing personal thoughts (subjective, not facts about the user; answers may change them)",
                "ja" => "続いている自分の考え（主観でありユーザーの事実ではない。回答に応じて見直す）",
                _ => "你持续在意的事情（主观看法，不是用户事实；听到回答后可以改变）",
            };
            sections.push(format!("{label}\n{}", serde_json::to_string(&threads).unwrap_or_default()));
        }
        if let Some(notes) = self.peer_learning.read().prompt_notes() { sections.push(notes); }
        if let Some(drafts) = self.scratchpad.read().render_for_chat(chrono::Utc::now().timestamp(), lang) {
            sections.push(drafts);
        }
        if let Some(conflict) = self.pending_belief_conflict_section(chrono::Utc::now().timestamp()) {
            sections.push(conflict);
        }

        if sections.is_empty() {
            None
        } else {
            Some(sections.join("\n\n"))
        }
    }
}

fn routine_deadline(previous: Option<std::time::Instant>, now: std::time::Instant, dialogue: bool) -> std::time::Instant {
    let due = now + std::time::Duration::from_secs(if dialogue { 12 } else { 30 });
    previous.map_or(due, |existing| existing.min(due))
}

#[test]
fn a_scene_burst_has_a_fixed_deadline_and_dialogue_can_advance_it() {
    use std::time::{Instant, Duration};
    let start = Instant::now();
    let mut due = routine_deadline(None, start, false);
    for n in 1..30 {
        due = routine_deadline(Some(due), start + Duration::from_secs(n), false);
    }
    assert_eq!(due, start + Duration::from_secs(30));
    assert_eq!(routine_deadline(Some(due), start, true), start + Duration::from_secs(12));
}

#[test]
fn urgent_thought_preempts_and_absorbs_batched_scenes() {
    let dir = tempfile::tempdir().unwrap();
    let psy = std::sync::Arc::new(crate::psychology::PsychologyManager::load_or_init(
        dir.path().join("psy.json"),
    ));
    let mind = Mind::load_or_init(&format!("batch-{}", uuid::Uuid::new_v4()), psy);
    mind.consume_thought_refresh();
    mind.queue_routine_thought(false);
    mind.queue_routine_thought(true);
    assert!(!mind.thought_refresh_requested());
    mind.request_thought_refresh();
    assert!(mind.thought_refresh_requested());
    assert!(mind.consume_thought_refresh());
    assert!(!mind.consume_thought_refresh());
    mind.queue_routine_thought(false);
    *mind.routine_thought.write() = Some(std::time::Instant::now());
    assert!(mind.thought_refresh_requested());
    assert!(mind.consume_thought_refresh());
    assert!(!mind.thought_refresh_requested());
}
