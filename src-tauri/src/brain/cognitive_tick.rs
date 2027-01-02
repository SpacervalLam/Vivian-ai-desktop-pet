//! Six-stage companion cognition: ingest world events, update state, observe, think, act, speak.
//!
//! World events are applied before decisions. The speech stage reuses that prepared state and
//! does not repeat homeostasis or event detection. Think decisions gate inner-monologue calls;
//! Act dispatches the action planner at most once per minute. Background memory arbitration and
//! thought synthesis have independent budgets and do not block the tick.

use std::sync::Arc;

use parking_lot::Mutex;

use crate::error::VivianResult;
use crate::proactive::TickContext;
use crate::tools::types::ToolUseContext;

use super::action_planner::{ActionExecutor, ActionPlanner};
use super::Brain;

/// Cognitive Tick 的六个阶段（按执行顺序）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CognitiveTickPhase {
    /// 1. 摄入世界状态：WorldState 超时检测
    WorldIngest,
    /// 2. 更新自我：homeostasis + mind_tick
    SelfUpdate,
    /// 3. 决策是否主动观察 —— 规则层
    Observe,
    /// 4. 决策是否进行内部思考 —— 规则层
    Think,
    /// 5. 决策是否执行行动 —— 规则与模型判定
    Act,
    /// 6. 决策是否说话 —— 规则 + LLM
    Speak,
}

impl CognitiveTickPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::WorldIngest => "world_ingest",
            Self::SelfUpdate => "self_update",
            Self::Observe => "observe",
            Self::Think => "think",
            Self::Act => "act",
            Self::Speak => "speak",
        }
    }
}

/// 单阶段决策结果
#[derive(Debug, Clone, Default)]
pub struct PhaseDecision {
    /// 是否执行该阶段
    pub executed: bool,
    /// 跳过原因（executed=false 时填）
    pub skip_reason: Option<String>,
    /// 该阶段产出（如生成了消息/独白/工具调用）
    pub produced: bool,
}

impl PhaseDecision {
    fn executed() -> Self {
        Self {
            executed: true,
            skip_reason: None,
            produced: false,
        }
    }

    fn skipped(reason: impl Into<String>) -> Self {
        Self {
            executed: false,
            skip_reason: Some(reason.into()),
            produced: false,
        }
    }

    fn executed_with_produced() -> Self {
        Self {
            executed: true,
            skip_reason: None,
            produced: true,
        }
    }
}

/// 一次 Cognitive Tick 的完整结果
#[derive(Debug, Clone, Default)]
pub struct CognitiveTickResult {
    /// World ingest 阶段
    pub world_ingest: PhaseDecision,
    /// Self update 阶段
    pub self_update: PhaseDecision,
    /// Observe 阶段
    pub observe: PhaseDecision,
    /// Think 阶段
    pub think: PhaseDecision,
    /// Act 阶段
    pub act: PhaseDecision,
    /// Speak 阶段
    pub speak: PhaseDecision,
    /// 本 tick 是否产生了用户可见消息
    pub produced_user_message: bool,
}

impl CognitiveTickResult {
    /// 本 tick 是否产生了任何输出（消息/独白/工具调用）
    pub fn any_produced(&self) -> bool {
        self.world_ingest.produced
            || self.self_update.produced
            || self.observe.produced
            || self.think.produced
            || self.act.produced
            || self.speak.produced
    }

    /// 调试用：把每阶段决策渲染为紧凑文本
    pub fn render_summary(&self) -> String {
        let fmt = |phase: &str, d: &PhaseDecision| {
            if d.executed {
                if d.produced {
                    format!("{}=exec+produced", phase)
                } else {
                    format!("{}=exec", phase)
                }
            } else {
                format!(
                    "{}=skip({})",
                    phase,
                    d.skip_reason.as_deref().unwrap_or("?")
                )
            }
        };
        vec![
            fmt("world", &self.world_ingest),
            fmt("self", &self.self_update),
            fmt("obs", &self.observe),
            fmt("think", &self.think),
            fmt("act", &self.act),
            fmt("speak", &self.speak),
        ]
        .join(" | ")
    }
}

/// Cognitive Tick 调度器
///
/// Native actors run the private phases; presentation reuses their prepared state.
/// Thought synthesis and maintenance run asynchronously with independent budgets.
pub struct CognitiveTickRunner {
    resident_owned: std::sync::atomic::AtomicBool,
    private_pulse: Mutex<()>,
    last_private_result: Mutex<CognitiveTickResult>,
    share_ready_until: Mutex<Option<f64>>,
    presence_event: Mutex<Option<crate::presence::PresenceEvent>>,
    last_seed_at: Mutex<f64>,
    /// 上次完整 mind_tick 时间戳（30s 节流）
    last_self_update_at: Arc<Mutex<f64>>,
    /// 上次 Think 决策通过时间戳（5 分钟节流）
    last_think_at: Arc<Mutex<f64>>,
    /// 上次 Observe 决策通过时间戳
    last_observe_at: Arc<Mutex<f64>>,
    observed_revision: Mutex<u64>,
    /// 上次 Act 决策通过时间戳（60s 节流）
    last_act_at: Arc<Mutex<f64>>,
    /// 上次 pending conflict 仲裁时间戳（5 分钟节流，fire-and-forget）
    last_conflict_arbitration_at: Arc<Mutex<f64>>,
    /// 上次触发 current_thought 合成的时间戳（用于冷启动失败重试与温和自主巡检节流）
    last_thought_attempt_at: Arc<Mutex<f64>>,
}

impl Default for CognitiveTickRunner {
    fn default() -> Self {
        Self {
            resident_owned: std::sync::atomic::AtomicBool::new(false),
            private_pulse: Mutex::new(()),
            last_private_result: Mutex::new(CognitiveTickResult::default()),
            share_ready_until: Mutex::new(None),
            presence_event: Mutex::new(None),
            last_seed_at: Mutex::new(0.0),
            last_self_update_at: Arc::new(Mutex::new(0.0)),
            last_think_at: Arc::new(Mutex::new(0.0)),
            last_observe_at: Arc::new(Mutex::new(0.0)),
            observed_revision: Mutex::new(0),
            last_act_at: Arc::new(Mutex::new(0.0)),
            last_conflict_arbitration_at: Arc::new(Mutex::new(0.0)),
            last_thought_attempt_at: Arc::new(Mutex::new(0.0)),
        }
    }
}

impl CognitiveTickRunner {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn take_presence_event(&self) -> Option<crate::presence::PresenceEvent> {
        self.presence_event.lock().take()
    }

    /// Presentation pass. Private phases are a fallback only before native attachment.
    pub fn run(&self, brain: &Brain, context: &TickContext) -> VivianResult<CognitiveTickResult> {
        if crate::companion_quiet::active() {
            return Ok(CognitiveTickResult::default());
        }
        let mut result = if self.resident_active() {
            self.last_private_result.lock().clone()
        } else {
            self.run_private(brain, context)
        };
        result.speak = self.phase_speak(brain, context)?;
        result.produced_user_message = result.speak.produced;
        Ok(result)
    }

    pub fn resident_active(&self) -> bool {
        self.resident_owned
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Native actor owns private cognition; presentation polling cannot repeat it.
    pub fn run_background(&self, brain: &Brain, context: &TickContext) -> CognitiveTickResult {
        self.resident_owned
            .store(true, std::sync::atomic::Ordering::Release);
        self.run_private(brain, context)
    }

    fn run_private(&self, brain: &Brain, context: &TickContext) -> CognitiveTickResult {
        let Some(_pulse) = self.private_pulse.try_lock() else {
            return self.last_private_result.lock().clone();
        };
        let now = context.now;
        let mut result = CognitiveTickResult::default();

        // ── 阶段 1: World ingest ──
        // 每次 tick 都执行：WorldState 超时检测
        // 注：窗口轮询/世界事件检测由阶段 6 的 proactive.tick 完成
        result.world_ingest = self.phase_world_ingest(brain, context);

        // ── 阶段 2: Self update ──
        // homeostasis 每次执行；mind_tick 30s 节流
        result.self_update = self.phase_self_update(brain, context);

        // ── 阶段 3: Observe decision ──
        // 基于焦点变化定向注意力。
        result.observe = self.phase_observe(brain, context, now);

        // ── 阶段 4: Think decision ──
        // 规则决策：是否需要内部 LLM 思考
        result.think = self.phase_think(brain, context, now);

        // ── 阶段 5: Act decision ──
        // 规则决策：是否执行工具/操作。按规划结果分流执行。
        result.act = self.phase_act(brain, context, now);

        // ── 阶段 6: Speak decision ──
        // 规则 + LLM：是否产生用户可见消息
        // speech 使用前面阶段准备的状态，继续处理：
        // - poll_window / update_sustained_activity / behavior_mode
        // - update_mind_state
        // - try_special_date_greeting / 触发器检查 / 内容生成（Speak）
        // - 私下独白已在 Think 调度，Speak 只重审分享条件
        *self.last_private_result.lock() = result.clone();
        result
    }

    // ── 阶段 1: World ingest ──
    //
    // 在自我更新和行动决策前摄入世界事件；窗口轮询仍在 speech 阶段处理。
    fn phase_world_ingest(&self, brain: &Brain, context: &TickContext) -> PhaseDecision {
        brain.proactive.ingest_world_events(context);
        PhaseDecision::executed()
    }

    // ── 阶段 2: Self update ──
    //
    // 更新自我认知：
    // - homeostasis_tick：每次执行，让 Needs/Emotion 向 set point 回归（10s 级）
    // - mind_tick：30s 节流，Attention Drift + Goal Update + Belief Consolidation + Working Memory Decay + CurrentActivity 过期
    // - current_activity.update_from_snapshot：每次执行，根据世界/自我状态自动切换活动
    //
    // speech 阶段复用此次更新，不重复调用 homeostasis_tick。
    fn phase_self_update(&self, brain: &Brain, context: &TickContext) -> PhaseDecision {
        let now = context.now;
        let inner_monologue = brain.world_provider.config().enable_inner_monologue;
        // Homeostasis + 神经内分泌 ODE tick（每次执行）
        brain.psychology.homeostasis_tick();

        // System 1 大脑执行中枢稳态评估：将生物睡眠压/阈值信号/个人日程到期统一收口
        {
            let now_i64 = now as i64;
            let bio_signal = brain.psychology.take_biological_signal();
            let endo = brain.psychology.endocrine();
            let directive = brain.mind.executive.evaluate_system1_tick(
                &endo,
                bio_signal,
                context.is_user_chatting,
                now_i64,
            );

            use crate::presence::{PresenceChangeReason, PresenceState};
            let intent = brain.mind.executive.active_intention();
            let resting = intent.kind == crate::mind::BrainIntentionKind::RestAndRecover;
            let presence = brain.presence.current();
            let event = if resting
                && presence == PresenceState::Online
                && !context.is_user_chatting
                && !brain.presence.is_task_in_progress()
            {
                let ev = brain
                    .presence
                    .transition(PresenceState::Rest, PresenceChangeReason::PersonalNeeds);
                if ev.is_some() {
                    let _ = brain.presence.start_rest_consolidation();
                }
                ev
            } else if !resting
                && presence == PresenceState::Rest
                && brain
                    .presence
                    .recent_history(1)
                    .last()
                    .is_some_and(|e| e.reason == PresenceChangeReason::PersonalNeeds.as_str())
                && !brain.presence.is_task_in_progress()
            {
                brain
                    .presence
                    .transition(PresenceState::Online, PresenceChangeReason::RestedEnough)
            } else {
                None
            };
            if event.is_some() {
                *self.presence_event.lock() = event;
            }
            let sleeping = brain.presence.current() == PresenceState::Rest;
            if sleeping != endo.is_resting {
                brain.psychology.set_resting(sleeping);
            }
            if directive.wake_system2.is_some() {
                brain
                    .mind
                    .thought_refresh_requested
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }

        // Current Activity 状态机更新（每次执行，规则层）
        // 根据当前 presence/behavior_mode/对话状态自动切换活动类型，
        // 让"持续状态"随世界变化而更新。
        {
            let snapshot = brain.self_state.snapshot();
            let now_i64 = now as i64;
            let presence_busy = matches!(snapshot.presence, crate::presence::PresenceState::Busy);
            let presence_rest = matches!(snapshot.presence, crate::presence::PresenceState::Rest);
            let behavior_mode = brain.proactive.activity_mode();
            use crate::mind::continuity::{Focus, Signals};
            use crate::mind::current_activity::ActivityKind;
            let signals = Signals {
                resting: presence_rest
                    || snapshot.presence == crate::presence::PresenceState::Offline,
                busy: presence_busy || brain.presence.is_task_in_progress(),
                chatting: context.is_user_chatting,
                present: context.user_present,
                thinking: brain
                    .mind
                    .thought_refresh_in_flight
                    .load(std::sync::atomic::Ordering::Acquire),
                tired: brain.psychology.compute_mood().fatigue > 72.0,
                blocked: context.user_contact_blocked || context.lay_low,
                enabled: inner_monologue && !crate::companion_quiet::active(),
            };
            if brain.mind.executive.advance(&signals, now_i64) {
                // Internal deadlines coalesce with external refreshes. They cannot invalidate
                // user evidence or cancel a separate thread's continuation.
                brain
                    .mind
                    .thought_refresh_requested
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            let view = brain.mind.executive.conscious();
            let tracker = &brain.mind.current_activity;
            match view.focus {
                Focus::Away | Focus::Rest => tracker.transition_to(ActivityKind::Idle, "", now_i64),
                Focus::Listening => tracker.transition_to(ActivityKind::Talking, "", now_i64),
                Focus::Reading => tracker.transition_to(
                    ActivityKind::Focusing,
                    view.subject.unwrap_or_default(),
                    now_i64,
                ),
                Focus::Reflecting | Focus::Considering => tracker.transition_to(
                    ActivityKind::Thinking,
                    view.subject.unwrap_or_default(),
                    now_i64,
                ),
                Focus::Busy => tracker.transition_to(ActivityKind::BackgroundTask, "", now_i64),
                _ => {
                    let mode_active = matches!(behavior_mode, "follow" | "guardian" | "companion");
                    let recent_speech = snapshot.last_spoken_secs_ago.is_some_and(|age| age < 60.0);
                    if !mode_active
                        && !recent_speech
                        && tracker.current_kind() != ActivityKind::Idle
                    {
                        tracker.transition_to(ActivityKind::Idle, "", now_i64);
                    }
                    tracker.update_from_snapshot(
                        presence_busy,
                        presence_rest,
                        behavior_mode,
                        snapshot.last_spoken_secs_ago,
                        context.idle_seconds,
                        now_i64,
                    );
                }
            }

            // 自主数字生活节律推进：社交电量与好奇心自然恢复、过期焦点回归待机
            brain
                .mind
                .own_life
                .tick_rhythm(now_i64, presence_rest, context.is_user_chatting);

            // 若私下数字生活有未向用户分享的新鲜发现，送入思考素材池由大脑自主决定是否分享
            // （用户不在或专注时也可由大脑选择通过 LINE 私聊留消息；仅标记已入池，不提前对室友冷却）。
            if !presence_rest && !context.is_user_chatting && !context.lay_low {
                if let Some(disc) = brain.mind.own_life.unshared_discovery_for_user(now_i64) {
                    let key = format!("own_life_discovery:{}", disc.id);
                    let fact = format!("私下发现了一个有趣的内容「{}」：{}", disc.title, disc.takeaway);
                    let admitted = brain
                        .mind
                        .conversation_opportunities
                        .write()
                        .observe_material(&key, fact, now);
                    if admitted {
                        brain.mind.own_life.mark_discovery_queued_for_user(&disc.id);
                        brain.mind.queue_routine_thought(false);
                    }
                }
            }

            // 到期个人事务私下复核：触发一次事件驱动想法刷新，决定是否需要跟进
            if brain.mind.personal.review_due(now_i64).unwrap_or(false) {
                brain
                    .mind
                    .thought_refresh_requested
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }

        // mind_tick（30s 节流；首拍初始化时间戳并夹逼 dt <= 300s，避免开机/休眠唤醒首拍按数十年衰减清空认知状态）
        let mut last = self.last_self_update_at.lock();
        let decision = if *last <= 0.0 {
            *last = now;
            PhaseDecision::skipped("mind_tick initialized baseline timestamp")
        } else {
            let dt = (now - *last).max(0.0);
            if dt >= 30.0 {
                let clamped_dt = dt.min(300.0);
                brain.mind.mind_tick(clamped_dt, now as i64);
                *last = now;
                PhaseDecision::executed()
            } else {
                PhaseDecision::skipped(format!("mind_tick throttled (dt={:.0}s < 30s)", dt))
            }
        };
        drop(last);

        // 记忆冲突 LLM 仲裁（5 分钟节流，fire-and-forget）
        // 消费 QueueLlm 推入的 pending_conflicts 队列，调 LLM 仲裁矛盾记忆
        {
            let mut last_arb = self.last_conflict_arbitration_at.lock();
            let arb_dt = now - *last_arb;
            if arb_dt >= 300.0 && brain.memory.pending_conflict_count() > 0 {
                *last_arb = now;
                drop(last_arb);
                let memory = Arc::clone(&brain.memory);
                let router = Arc::clone(&brain.router);
                tauri::async_runtime::spawn(async move {
                    let arbiter: std::sync::Arc<dyn crate::memory::conflict::ConflictLlmArbiter> =
                        std::sync::Arc::new(crate::memory::conflict::DefaultConflictArbiter::new(
                            router,
                        ));
                    let processed = memory.process_pending_conflicts(&arbiter).await;
                    if processed > 0 {
                        tracing::info!(
                            "[cognitive_tick] 记忆冲突仲裁：本次处理 {} 条 pending conflicts",
                            processed
                        );
                    }
                });
            }
        }

        // ── current_thought 合成：事件驱动 + 低频自主心智苏醒 ──
        // 响应真实的场景/对话/机会变化请求（request_thought_refresh），并在用户长时间未开口
        // 或冷启动首轮思考失败/被预算延迟后，按低频生物节律做一次温和自主巡检（GentleCheckIn），
        // 让角色大脑能自然展开私下探索、反思或恰当时机的搭话，而不是在无用户输入时永久停摆。
        {
            if inner_monologue {
                let can_think = !context.is_user_chatting
                    && !crate::companion_quiet::active()
                    && !matches!(
                        brain.mind.executive.conscious().focus,
                        crate::mind::continuity::Focus::Rest | crate::mind::continuity::Focus::Busy
                    )
                    && !brain
                        .mind
                        .thought_refresh_in_flight
                        .load(std::sync::atomic::Ordering::SeqCst);
                let has_due_continuation = can_think && brain.mind.has_due_continuation(now as i64);
                let gentle_due = can_think
                    && !context.lay_low
                    && !context.user_contact_blocked
                    && !brain.proactive.in_meeting()
                    && brain.mind.executive.active_intention().kind
                        == crate::mind::BrainIntentionKind::QuietPresence
                    && gentle_checkin_due(
                        now,
                        *brain.mind.thought_generated_at.read(),
                        *self.last_thought_attempt_at.lock(),
                        brain.proactive.checkin_proactivity(),
                    );
                let refresh_requested = brain.mind.thought_refresh_requested();
                if should_refresh_thought(refresh_requested, has_due_continuation, gentle_due)
                    && can_think
                    && brain.router.ambient_available()
                {
                    let Some(permit) = crate::mind::conversation::ThoughtRefreshPermit::acquire(
                        &brain.mind.thought_refresh_in_flight,
                    ) else {
                        return decision;
                    };
                    *self.last_thought_attempt_at.lock() = now;
                    // 仅在准入许可与后台通道都就绪后才真正领取 continuation，避免限流/争用时空烧预算并永久锁死 in_flight。
                    if has_due_continuation {
                        brain.mind.claim_due_continuation(now as i64);
                    }
                    // Only consume after admission. A rapid second user event remains pending.
                    brain.mind.consume_thought_refresh();
                    let mind = Arc::clone(&brain.mind);
                    let memory = Arc::clone(&brain.memory);
                    let router = Arc::clone(&brain.router);
                    let world_provider = Arc::clone(&brain.world_provider);
                    let lang = lang_code_from_config(&brain.config);
                    let conversation_context = brain
                        .proactive
                        .thought_conversation_context(context);
                    let persona_context = brain.persona.thought_persona_context();
                    let user_present = context.user_present;
                    tauri::async_runtime::spawn(async move {
                        let refresh = crate::mind::thought_synthesis::refresh_current_thought(
                            &mind,
                            &memory,
                            &router,
                            &world_provider,
                            &lang,
                            &conversation_context,
                            &persona_context,
                            user_present,
                            permit,
                        );
                        tokio::select! {
                            _ = crate::utils::cancel_token::cancel_token().cancelled() => {
                                mind.retry_continuation(chrono::Utc::now().timestamp());
                            },
                            result = tokio::time::timeout(std::time::Duration::from_secs(120), refresh) => {
                                if result.is_err() {
                                    mind.retry_continuation(chrono::Utc::now().timestamp());
                                    tracing::warn!(character=%mind.char_id, "私下思考超时，保留有界接续计划");
                                }
                            }
                        }
                    });
                }
            } else {
                // 功能禁用：清空可能残留的旧想法缓存
                brain.mind.clear_current_thought();
            }
        }

        decision
    }

    // ── 阶段 3: Observe decision ──
    //
    // Baseline ingestion always runs. Orient attention once per change rather than
    // reinforcing the same observation every heartbeat.
    fn phase_observe(&self, brain: &Brain, context: &TickContext, now: f64) -> PhaseDecision {
        use crate::mind::continuity::Focus;
        let view = brain.mind.executive.conscious();
        let mut revision = self.observed_revision.lock();
        if *revision == view.revision && !context.window_changed {
            return PhaseDecision::skipped("unchanged attention");
        }
        *revision = view.revision;
        *self.last_observe_at.lock() = now;
        match view.focus {
            Focus::Rest => return PhaseDecision::skipped("asleep"),
            Focus::Returning | Focus::Listening => {
                brain.mind.boost_attention("user", 0.24, now as i64)
            }
            Focus::Reading | Focus::Reflecting => brain.mind.boost_attention(
                view.subject.as_deref().unwrap_or("self"),
                0.18,
                now as i64,
            ),
            _ if context.window_changed && context.user_present => {
                brain.mind.boost_attention("desktop", 0.12, now as i64)
            }
            _ => return PhaseDecision::executed(),
        }
        PhaseDecision::executed_with_produced()
    }

    // ── 阶段 4: Think decision ──
    //
    // 规则决策：是否需要进行内部 LLM 思考（inner monologue）。
    //
    // 触发条件（任一满足即决策通过）：
    // 1. social_urge 高但被 lay_low 阻止说话 → 内心独白替代
    // 2. 用户长时间不在 → 让内心生活继续
    // 3. 长时间未发言 + 非安静模式 → 自我对话
    //
    // **人格权重调整**：think_propensity 高的角色（如 Nana）更容易触发思考，
    // 低的角色（如 Vivian）需要更强的信号才会思考。
    // 具体：基础 social_urge 阈值 0.6，按 think_threshold() 调整。
    //
    // 节流：5 分钟一次（避免频繁 LLM 独白）
    //
    // The private actor advances the lifecycle even without a presentation poll.
    fn phase_think(&self, brain: &Brain, context: &TickContext, now: f64) -> PhaseDecision {
        if !brain.world_provider.config().enable_inner_monologue
            || !brain.proactive.enabled()
            || context.is_user_chatting
            || context.lay_low
            || crate::companion_quiet::active()
            || brain
                .mind
                .thought_refresh_in_flight
                .load(std::sync::atomic::Ordering::Acquire)
            || matches!(
                brain.mind.executive.conscious().focus,
                crate::mind::continuity::Focus::Rest | crate::mind::continuity::Focus::Busy
            )
        {
            return PhaseDecision::skipped("private thought not available");
        }
        if now - *self.last_seed_at.lock() < 60.0 {
            return PhaseDecision::skipped("seed cooldown");
        }
        // 节流检查
        const THINK_MIN_INTERVAL: f64 = 300.0; // 5 分钟
        {
            let last = self.last_think_at.lock();
            let dt = now - *last;
            if dt < THINK_MIN_INTERVAL {
                return PhaseDecision::skipped(format!(
                    "think throttled (dt={:.0}s < {:.0}s)",
                    dt, THINK_MIN_INTERVAL
                ));
            }
        }

        // 读取人格与大脑执行器/生物内分泌状态：
        // - 明确处于 ReflectAndJournal 意图时优先允许深思
        // - 处于 RestAndRecover 生理休息态且无显著应激时，让大脑安静休息而不是空转独白
        let active_intention = brain.mind.executive.active_intention().kind;
        let endo = brain.psychology.endocrine();
        if active_intention == crate::mind::BrainIntentionKind::RestAndRecover
            && endo.cortisol < 0.55
        {
            return PhaseDecision::skipped("resting quietly (RestAndRecover)");
        }

        let persona_weights = brain.persona.decision_weights();
        let urge_threshold = persona_weights.think_threshold();
        let deliberation_depth = endo
            .cognitive_modulation(
                &brain.psychology.persona(),
                brain.mind.own_life.social_battery(),
            )
            .deliberation_depth;

        // 规则决策
        let snapshot = brain.self_state.snapshot();
        let should_think = {
            let brain_wants_reflect =
                active_intention == crate::mind::BrainIntentionKind::ReflectAndJournal;
            // 条件 1：social_urge 高但被防打扰阻止（阈值受人格影响）
            let urge_blocked = snapshot.social_urge > urge_threshold
                && (context.user_contact_blocked || snapshot.quiet_mode);
            // 条件 2：用户长时间不在 → 让内心生活继续
            let user_away = context.idle_seconds > 300.0;
            // 条件 3：长时间未发言 + 非安静模式
            let long_silent = snapshot
                .last_spoken_secs_ago
                .map(|s| s > 600.0)
                .unwrap_or(false)
                && !snapshot.quiet_mode;

            brain_wants_reflect
                || (deliberation_depth >= 0.35 && (urge_blocked || user_away || long_silent))
        };

        if !should_think {
            return PhaseDecision::skipped(format!(
                "think condition not met (urge_thr={:.2}, urge={:.2})",
                urge_threshold, snapshot.social_urge
            ));
        }

        *self.last_seed_at.lock() = now;
        let (spawned, ready) = brain.proactive.advance_monologue(context);
        if ready {
            *self.share_ready_until.lock() = Some(now + 300.0);
        }
        if spawned {
            *self.last_think_at.lock() = now;
        }
        PhaseDecision::executed()
    }

    // ── 阶段 5: Act decision ──
    //
    // 规则决策：是否执行工具/操作。
    //
    // 由 ActionPlanner 从 Goal/BehaviorDrive/WorldState 推导候选动作序列，
    // ActionExecutor 按 ActionActivationType 分流执行：
    //   ALWAYS / RANDOM / KEYWORD → 立即执行
    //   LLM_JUDGE → 并行 LLM 判定（带 30s 缓存）后执行
    //   NEVER → 跳过
    //
    // 节流：60s 一次，避免频繁主动调用工具
    fn phase_act(&self, brain: &Brain, context: &TickContext, now: f64) -> PhaseDecision {
        const ACT_MIN_INTERVAL: f64 = 60.0;
        {
            let last = self.last_act_at.lock();
            let dt = now - *last;
            if dt < ACT_MIN_INTERVAL {
                return PhaseDecision::skipped(format!(
                    "act throttled (dt={:.0}s < {:.0}s)",
                    dt, ACT_MIN_INTERVAL
                ));
            }
        }

        // 防打扰窗口或大脑处于生理休息态时不主动执行外显工具动作
        if context.lay_low || context.user_contact_blocked {
            return PhaseDecision::skipped("lay_low or user contact blocked");
        }
        let active_intention = brain.mind.executive.active_intention().kind;
        if matches!(
            brain.mind.executive.conscious().focus,
            crate::mind::continuity::Focus::Reading | crate::mind::continuity::Focus::Reflecting
        ) {
            return PhaseDecision::skipped("private work in progress");
        }
        if active_intention == crate::mind::BrainIntentionKind::RestAndRecover {
            return PhaseDecision::skipped("resting quietly (RestAndRecover)");
        }

        // 收集规划输入：active goals + current behavior drive
        let goals: Vec<crate::mind::goal::Goal> = {
            let store = brain.mind.goals.read();
            store.active_top_n(3).into_iter().cloned().collect()
        };
        // 在 QuietPresence 且没有任何明确活跃 Goal 时，避免无意义的 60s 周期随机工具轮询
        if active_intention == crate::mind::BrainIntentionKind::QuietPresence && goals.is_empty() {
            return PhaseDecision::skipped("quiet_presence with no active goals");
        }
        let drive = brain.psychology.current_drive();

        let sequence = ActionPlanner::plan(&goals, drive.as_ref(), context);
        if sequence.is_empty() {
            return PhaseDecision::skipped("no actionable plan");
        }

        *self.last_act_at.lock() = now;

        // fire-and-forget：不阻塞认知循环，并将实际工具观测结果回灌到 Mind::working_memory
        let executor = ActionExecutor::new(
            Some(Arc::clone(&brain.router)),
            Arc::clone(&brain.tool_system),
            brain.char_id.clone(),
        );
        let mind = Arc::clone(&brain.mind);
        let tool_ctx = ToolUseContext::default()
            .with_char_id(brain.char_id.clone())
            .with_agent_kind(brain.char_id.clone());
        let ctx = context.clone();
        let seq = sequence.clone();
        let char_id = brain.char_id.clone();
        tauri::async_runtime::spawn(async move {
            match executor.execute(&seq, &ctx, &tool_ctx).await {
                Ok(results) => {
                    let executed = results.iter().filter(|r| r.executed).count();
                    for res in results.iter().filter(|r| r.executed) {
                        if let Some(ref tr) = res.tool_result {
                            if tr.success {
                                if let Some(ref data) = tr.data {
                                    let rendered = match data {
                                        serde_json::Value::String(s) => s.clone(),
                                        other => other.to_string(),
                                    };
                                    let brief: String = rendered.trim().chars().take(180).collect();
                                    if !brief.is_empty() && brief != "null" && brief != "{}" {
                                        mind.push_working_memory(
                                            format!("[工具观察:{}] {}", res.tool_name, brief),
                                            crate::mind::WorkingMemorySource::WorldEvent,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    if executed > 0 {
                        tracing::info!(
                            "[cognitive_tick:{}] act executed {}/{} actions (plan: {})",
                            char_id,
                            executed,
                            results.len(),
                            seq.rationale
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!("[cognitive_tick:{}] act execution failed: {}", char_id, e);
                }
            }
        });

        PhaseDecision::executed()
    }

    // ── 阶段 6: Speak decision ──
    //
    // 规则 + LLM：是否产生用户可见消息。
    //
    // 调用 proactive.tick 完成实际决策，它内部按顺序处理：
    // 1. 安静模式检查（lay_low 时跳过）
    // 2. BehaviorDrive 计算
    // 3. CapabilityPlanner.plan（决定是否跳过行动）
    // 4. try_special_date_greeting（最高优先级）
    // 5. ordered_active_triggers + check_trigger + generate_content + push_message
    // 6. maybe_sunrise_sunset_reminder / maybe_system_pressure_reminder（事件驱动提醒）
    // 7. maybe_screen_peek（主动截屏观察，异步：权限确认→截屏→视觉理解→搭话）
    // 8. 仅重审已经成熟的分享候选
    //
    // 返回 produced=true 表示产生了用户可见消息。
    fn phase_speak(&self, brain: &Brain, context: &TickContext) -> VivianResult<PhaseDecision> {
        // tick 以 Arc<Self> 为接收者（内部 spawn 的截屏任务需要持有 orchestrator 引用）
        let share_ready = !context.lay_low
            && !context.is_user_chatting
            && brain.world_provider.config().enable_inner_monologue
            && self
                .share_ready_until
                .lock()
                .take()
                .is_some_and(|until| context.now <= until);
        let produced = std::sync::Arc::clone(&brain.proactive)
            .tick_after_cognitive_update(context, share_ready)?;
        if produced {
            Ok(PhaseDecision::executed_with_produced())
        } else {
            Ok(PhaseDecision::executed())
        }
    }
}

/// These signals request a single deliberation, never an automatic utterance.
fn should_refresh_thought(requested: bool, continuation: bool, checkin: bool) -> bool {
    requested || continuation || checkin
}

/// 温和自主巡检节律：
/// - 尚未成功产生过任何想法（如开机时因瞬态网络/预算失败）→ 距上次尝试 >= 120s 重试；
/// - 长时间处于 `QuietPresence` 无事件刺激 → 按主动度每 10~20 分钟自然苏醒一次（默认 15 分钟），
///   让角色大脑有机会自发阅读探索、反思或恰当搭话，而不是在用户沉默时永久休眠。
fn gentle_checkin_due(now: f64, generated_at: f64, last_attempt_at: f64, proactivity: f64) -> bool {
    if !now.is_finite() || proactivity <= 0.05 {
        return false;
    }
    if generated_at <= 0.0 {
        return last_attempt_at <= 0.0 || (now - last_attempt_at) >= 120.0;
    }
    let interval = (1200.0 - 600.0 * proactivity.clamp(0.0, 1.0)).clamp(600.0, 1200.0);
    (now - generated_at) >= interval && (last_attempt_at <= 0.0 || (now - last_attempt_at) >= 300.0)
}

#[cfg(test)]
mod thought_refresh_tests {
    use super::{gentle_checkin_due, should_refresh_thought};

    #[test]
    fn only_requested_or_due_deliberation_wakes_thought() {
        assert!(!should_refresh_thought(false, false, false));
        assert!(should_refresh_thought(true, false, false));
        assert!(should_refresh_thought(false, true, false));
        assert!(should_refresh_thought(false, false, true));
    }

    #[test]
    fn gentle_checkin_retries_missing_startup_thought_and_wakes_after_long_quiet() {
        // 未成功合成过想法时，120s 后允许重试
        assert!(gentle_checkin_due(1000.0, 0.0, 0.0, 0.5));
        assert!(!gentle_checkin_due(1060.0, 0.0, 1000.0, 0.5));
        assert!(gentle_checkin_due(1125.0, 0.0, 1000.0, 0.5));
        // proactivity=0.5 → 间隔 900s (15 min)
        assert!(!gentle_checkin_due(1800.0, 1000.0, 1000.0, 0.5));
        assert!(gentle_checkin_due(1900.0, 1000.0, 1000.0, 0.5));
        // 主动度关闭时不巡检
        assert!(!gentle_checkin_due(5000.0, 1000.0, 1000.0, 0.0));
    }
}

/// 从 AppConfig 提取语言代码，返回 "zh" / "en" / "ja"
fn lang_code_from_config(config: &crate::config::manager::AppConfig) -> String {
    let lang = &config.base.language;
    if lang.starts_with("ja") {
        "ja"
    } else if lang.starts_with("en") {
        "en"
    } else {
        "zh"
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_decision_executed_correct() {
        let d = PhaseDecision::executed();
        assert!(d.executed);
        assert!(!d.produced);
        assert!(d.skip_reason.is_none());
    }

    #[test]
    fn phase_decision_skipped_correct() {
        let d = PhaseDecision::skipped("test reason");
        assert!(!d.executed);
        assert!(!d.produced);
        assert_eq!(d.skip_reason.as_deref(), Some("test reason"));
    }

    #[test]
    fn phase_decision_executed_with_produced_correct() {
        let d = PhaseDecision::executed_with_produced();
        assert!(d.executed);
        assert!(d.produced);
        assert!(d.skip_reason.is_none());
    }

    #[test]
    fn cognitive_tick_result_any_produced_logic() {
        let mut r = CognitiveTickResult::default();
        assert!(!r.any_produced());

        r.world_ingest.produced = true;
        assert!(r.any_produced());

        r.world_ingest.produced = false;
        r.speak.produced = true;
        assert!(r.any_produced());
    }

    #[test]
    fn cognitive_tick_result_render_summary_format() {
        let mut r = CognitiveTickResult::default();
        r.world_ingest = PhaseDecision::executed();
        r.self_update = PhaseDecision::skipped("throttled");
        r.observe = PhaseDecision::executed();
        r.think = PhaseDecision::skipped("condition not met");
        r.act = PhaseDecision::skipped("not implemented");
        r.speak = PhaseDecision::executed_with_produced();

        let summary = r.render_summary();
        assert!(summary.contains("world=exec"));
        assert!(summary.contains("self=skip(throttled)"));
        assert!(summary.contains("speak=exec+produced"));
    }

    #[test]
    fn runner_default_initializes_zero_timestamps() {
        let runner = CognitiveTickRunner::new();
        assert_eq!(*runner.last_self_update_at.lock(), 0.0);
        assert_eq!(*runner.last_think_at.lock(), 0.0);
        assert_eq!(*runner.last_observe_at.lock(), 0.0);
    }

    #[test]
    fn phase_enum_as_str_correct() {
        assert_eq!(CognitiveTickPhase::WorldIngest.as_str(), "world_ingest");
        assert_eq!(CognitiveTickPhase::SelfUpdate.as_str(), "self_update");
        assert_eq!(CognitiveTickPhase::Observe.as_str(), "observe");
        assert_eq!(CognitiveTickPhase::Think.as_str(), "think");
        assert_eq!(CognitiveTickPhase::Act.as_str(), "act");
        assert_eq!(CognitiveTickPhase::Speak.as_str(), "speak");
    }
}
