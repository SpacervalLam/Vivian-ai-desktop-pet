//! Brain Executive —— 单个桌宠角色的统一类人脑决策与意图核心（Unified Intention Hub）。
//!
//! 架构定位：
//! 每个角色拥有自己独立的 `BrainExecutive`（挂在 `Mind` 上），实现 **双过程理论（Dual-Process）+ BDI**：
//! - **System 1（快速连续神经稳态与显著性门控，零 LLM）**：
//!   持续监测底层内分泌状态（Borbély 双过程睡眠压、皮质醇、多巴胺、催产素）、个人自排日程到期、
//!   以及外部感官刺激，决定何时值得唤醒 System 2 大脑深思，并保证生理安全红线（过困自动转向休息）。
//! - **System 2（LLM 自主深思与规划）**：
//!   在全人类意图空间 `BrainIntentionKind` 中自由抉择（安静共处 / 休息回血 / 私下探索 / 反思日记 /
//!   自然和用户交流 / 和同伴聊天），并维护自己的 `PersonalAgenda`。
//!
//! 核心不变量：
//! - **安静共处 (`QuietPresence`) 是健康默认态**，不开口完全正常。
//! - **所有自主意图均从此大脑核心产生**，而非外部定时器/计数器强行塞入的“凑互动任务”。
//! - **躯体标记护栏（Damasio Somatic Guardrail）**：高睡眠压或高应激时自然抑制非必要搭话；
//!   缺乏真实证据锚定的 `EngageUser` / `EngagePeer` 提案会被降级回 `QuietPresence`。

use std::path::PathBuf;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::psychology::endocrine::{
    BiologicalSignal, EndocrineState, SLEEP_GATE_ENTER_THRESHOLD, SLEEP_GATE_EXIT_THRESHOLD,
};

use super::agenda::{AgendaKind, AgendaUpdate, PersonalAgenda};
use super::continuity::{Activity, ConsciousState, Continuity, Episode, Material, Signals, Stage};
use super::conversation::{ConversationOpportunity, PrivateReview};

/// 角色大脑统一意图空间（涵盖完整非社交 + 社交人类活动谱系）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrainIntentionKind {
    /// 安静共处/静静看着世界（健康默认态，零发言压力）
    #[default]
    QuietPresence,
    /// 生理休息/小憩回血（由 Borbély 睡眠门控或高皮质醇/自我选择驱动）
    RestAndRecover,
    /// 私下自主探索/阅读感兴趣的话题（无需向用户汇报）
    PrivateExplore,
    /// 私下沉思/消化情绪/写日记素材
    ReflectAndJournal,
    /// 真正有动机且具真实证据锚定地主动找用户说一句话
    EngageUser,
    /// 真正有动机地和在线室友交流
    EngagePeer,
}

impl BrainIntentionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::QuietPresence => "quiet_presence",
            Self::RestAndRecover => "rest_and_recover",
            Self::PrivateExplore => "private_explore",
            Self::ReflectAndJournal => "reflect_and_journal",
            Self::EngageUser => "engage_user",
            Self::EngagePeer => "engage_peer",
        }
    }

    pub fn is_social(self) -> bool {
        matches!(self, Self::EngageUser | Self::EngagePeer)
    }
}

/// 意图来源标记
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentionOrigin {
    #[default]
    HomeostaticBaseline,
    BiologicalHomeostasis,
    SelfAgenda,
    System2Deliberation,
}

/// 当前大脑已提交的 BDI 意图承诺
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommittedIntention {
    pub kind: BrainIntentionKind,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub topic: Option<String>,
    pub committed_at: i64,
    pub expires_at: i64,
    #[serde(default)]
    pub agenda_block_id: Option<String>,
    #[serde(default)]
    pub origin: IntentionOrigin,
}

impl Default for CommittedIntention {
    fn default() -> Self {
        Self {
            kind: BrainIntentionKind::QuietPresence,
            rationale: String::new(),
            topic: None,
            committed_at: 0,
            expires_at: i64::MAX / 2,
            agenda_block_id: None,
            origin: IntentionOrigin::HomeostaticBaseline,
        }
    }
}

/// System 1 唤醒 System 2 大脑思考的具体原因
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliberationTrigger {
    ExternalEvent(String),
    BiologicalShift(BiologicalSignal),
    PersonalAgendaDue(String),
    ThoughtContinuation,
    GentleCheckIn,
}

/// System 1 在 `phase_self_update` 中给出的轻量执行指令
#[derive(Debug, Clone, Default)]
pub struct System1Directive {
    /// 若 Some，则请求唤醒 System 2 进行一次 LLM 自主深思
    pub wake_system2: Option<DeliberationTrigger>,
    /// 若 Some(bool)，同步生理休息态（PsychologyManager::set_resting & Presence）
    pub sync_resting: Option<bool>,
}

/// System 2 思考中大脑可自主输出的自我调节建议
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SelfRegulationIntent {
    /// 主动平复情绪/深呼吸强度（0.0 ~ 1.0）
    #[serde(default)]
    pub calm: f64,
    /// 主动进入休息/小憩态
    #[serde(default)]
    pub enter_rest: bool,
}

/// 面向 UI / Inspector 的只读大脑执行器状态快照
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutiveSnapshot {
    pub active_intention: CommittedIntention,
    pub last_trigger: Option<DeliberationTrigger>,
    pub open_agenda: Vec<super::agenda::AgendaBlock>,
    pub recent_intentions: Vec<CommittedIntention>,
    #[serde(default)]
    pub continuity: Continuity,
    #[serde(default, skip_deserializing)]
    pub conscious: ConsciousState,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct ExecutiveState {
    #[serde(flatten)]
    agenda: PersonalAgenda,
    active_intention: CommittedIntention,
    last_trigger: Option<DeliberationTrigger>,
    recent_intentions: Vec<CommittedIntention>,
    continuity: Continuity,
    #[serde(skip)]
    conscious: ConsciousState,
}

/// 单个角色的统一大脑决策中枢（线程安全）
pub struct BrainExecutive {
    state: RwLock<ExecutiveState>,
    agenda_path: PathBuf,
    save_lock: parking_lot::Mutex<()>,
}

impl BrainExecutive {
    pub fn load_or_init(agenda_path: PathBuf) -> Self {
        Self::load_or_init_at(agenda_path, chrono::Utc::now().timestamp())
    }

    pub fn load_or_init_at(agenda_path: PathBuf, now: i64) -> Self {
        // Flattening preserves the original {blocks,seq} file and its existing readers.
        let mut state: ExecutiveState =
            crate::utils::fs::load_json_or_backup(&agenda_path).unwrap_or_default();
        state.agenda.prune(now);
        state.continuity.restore(now);
        state
            .recent_intentions
            .retain(|i| i.committed_at <= now && now.saturating_sub(i.committed_at) < 86400);
        if state.recent_intentions.len() > 12 {
            state
                .recent_intentions
                .drain(..state.recent_intentions.len() - 12);
        }
        let intent = &state.active_intention;
        if (matches!(
            intent.kind,
            BrainIntentionKind::PrivateExplore | BrainIntentionKind::ReflectAndJournal
        ) && state.continuity.work.is_none())
            || intent.kind.is_social()
            || intent.committed_at <= 0
            || intent.committed_at > now
            || intent.expires_at <= now
        {
            state.active_intention = Self::baseline(now);
        }
        Self {
            state: RwLock::new(state),
            agenda_path,
            save_lock: parking_lot::Mutex::new(()),
        }
    }

    fn baseline(now: i64) -> CommittedIntention {
        CommittedIntention {
            committed_at: now,
            expires_at: now + 3600,
            ..Default::default()
        }
    }

    pub fn persist(&self) -> std::io::Result<()> {
        let _write = self.save_lock.lock();
        let state = self.state.read().clone();
        self.save_state(&state)
    }

    fn save_state(&self, state: &ExecutiveState) -> std::io::Result<()> {
        let json = serde_json::to_string(state).map_err(std::io::Error::other)?;
        if let Some(dir) = self.agenda_path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        crate::utils::fs::write_atomic(&self.agenda_path, &json)
    }

    fn checkpoint(&self) {
        if let Err(error) = self.persist() {
            tracing::warn!("保存角色意图与活动进度失败: {error}");
        }
    }

    pub fn reset(&self) -> std::io::Result<()> {
        *self.state.write() = ExecutiveState {
            active_intention: Self::baseline(chrono::Utc::now().timestamp()),
            ..Default::default()
        };
        self.persist()
    }

    /// 获取当前已提交的大脑意图
    pub fn active_intention(&self) -> CommittedIntention {
        self.state.read().active_intention.clone()
    }

    /// 外部交互或手动唤醒：若当前处于 `RestAndRecover`，平滑切回 `QuietPresence` 并结束对应休息日程，
    /// 避免 10 秒后被 `phase_self_update` 再次拖回休眠并重启整理流程。
    pub fn wake_from_rest(&self, now: i64) -> bool {
        let mut dirty = false;
        {
            let mut st = self.state.write();
            if st.active_intention.kind == BrainIntentionKind::RestAndRecover {
                if let Some(bid) = st.active_intention.agenda_block_id.clone() {
                    let done = vec![super::agenda::AgendaUpdate {
                        action: super::agenda::AgendaAction::Complete,
                        id: bid,
                        kind: None,
                        title: String::new(),
                        rationale: String::new(),
                        topic: None,
                        delay_mins: None,
                        duration_mins: None,
                    }];
                    st.agenda.apply_updates(&done, now);
                }
                Self::transition_locked(
                    &mut st,
                    CommittedIntention {
                        kind: BrainIntentionKind::QuietPresence,
                        rationale: "被叫醒了".into(),
                        topic: None,
                        committed_at: now,
                        expires_at: now + 3600,
                        agenda_block_id: None,
                        origin: IntentionOrigin::HomeostaticBaseline,
                    },
                );
                dirty = true;
            }
        }
        if dirty {
            self.checkpoint();
        }
        dirty
    }

    /// 获取供 Inspector / 前端查看的完整快照
    pub fn snapshot(&self) -> ExecutiveSnapshot {
        let st = self.state.read();
        ExecutiveSnapshot {
            active_intention: st.active_intention.clone(),
            last_trigger: st.last_trigger.clone(),
            open_agenda: st.agenda.open_blocks().into_iter().cloned().collect(),
            recent_intentions: st.recent_intentions.clone(),
            continuity: st.continuity.clone(),
            conscious: st.conscious.clone(),
        }
    }

    /// 渲染当前意图与个人日程给 System 2 LLM 思考上下文
    pub fn render_for_thought(&self, now: i64, lang: &str) -> String {
        let st = self.state.read();
        let lang = crate::pipeline::prompt_modules::normalize_lang(lang);
        let cur_line = match lang {
            "en" => format!(
                "Current self-intention: {}{}",
                st.active_intention.kind.as_str(),
                if st.active_intention.rationale.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", st.active_intention.rationale)
                }
            ),
            "ja" => format!(
                "現在の自分の意図: {}{}",
                st.active_intention.kind.as_str(),
                if st.active_intention.rationale.is_empty() {
                    String::new()
                } else {
                    format!("（{}）", st.active_intention.rationale)
                }
            ),
            _ => format!(
                "当前自身意图：{}{}",
                st.active_intention.kind.as_str(),
                if st.active_intention.rationale.is_empty() {
                    String::new()
                } else {
                    format!("（{}）", st.active_intention.rationale)
                }
            ),
        };
        let agenda_str = st.agenda.render_for_thought(now, lang);
        let work = st.continuity.work.as_ref().map(|w| {
            serde_json::json!({"topic":w.topic,"stage":w.stage,
            "interrupted_by":w.interruption,"minutes_elapsed":now.saturating_sub(w.started)/60})
        });
        let recent:Vec<_>=st.continuity.history.iter().take(3).map(|e|serde_json::json!({
            "topic":e.activity.topic,"status":e.activity.stage,"personal_note":e.outcome,"minutes_ago":now.saturating_sub(e.at)/60
        })).collect();
        let context = serde_json::json!({"focus":st.conscious.focus,"private_work":work,"recent_outcomes":recent,
            "feeling_and_cause":st.continuity.feeling(now).map(|(emotion,topic,_)|(emotion,topic))});
        format!("{cur_line}\n{agenda_str}\n{context}")
    }

    pub fn appraise_exchange(&self, appraisal: &crate::psychology::appraisal::Appraisal, now: i64) {
        let mut st = self.state.write();
        let before = st.continuity.interaction.clone();
        st.continuity.appraise(appraisal, now);
        if before != st.continuity.interaction {
            drop(st);
            self.checkpoint();
        }
    }

    pub fn conscious(&self) -> ConsciousState {
        self.state.read().conscious.clone()
    }

    pub fn reviewing(&self, now: i64) -> Option<Activity> {
        self.state
            .read()
            .continuity
            .work
            .as_ref()
            .filter(|w| w.stage == Stage::Reviewing && now < w.next_at.min(w.expires))
            .cloned()
    }

    pub fn advance(&self, s: &Signals, now: i64) -> bool {
        let mut st = self.state.write();
        let before = st.continuity.clone();
        let before_intent = st.active_intention.kind;
        let linked = st
            .continuity
            .work
            .as_ref()
            .and_then(|w| w.block.as_ref())
            .map(|id| {
                st.agenda
                    .blocks
                    .iter()
                    .find(|b| b.id == *id && b.status.is_open() && b.expires_at > now)
                    .map(|b| (b.earliest_at, b.status))
            });
        if linked == Some(None) {
            st.continuity
                .close(Stage::Abandoned, "plan_closed", None, now);
        }
        let deferred = linked.flatten().is_some_and(|(at, _)| at > now);
        let returned = st.continuity.observe_presence(s.present, now);
        let interrupt = if !s.enabled {
            Some("disabled")
        } else if s.resting || st.active_intention.kind == BrainIntentionKind::RestAndRecover {
            Some("rest")
        } else if s.chatting {
            Some("conversation")
        } else if s.busy {
            Some("busy")
        } else if deferred {
            Some("deferred")
        } else if st.active_intention.kind.is_social() {
            Some("social")
        } else {
            None
        };
        let mut wake = st.continuity.advance(now, interrupt, !s.thinking);
        if returned
            && interrupt.is_none()
            && (st.continuity.work.is_some() || st.agenda.due_block(now).is_some())
        {
            wake = true;
        }
        if before.work.is_some() && st.continuity.work.is_none() {
            Self::settle(&mut st, now);
        }
        if interrupt.is_none() {
            if let Some(id) = st.continuity.work.as_ref().and_then(|w| w.block.clone()) {
                if let Some(b) = st
                    .agenda
                    .blocks
                    .iter_mut()
                    .find(|b| b.id == id && b.status.is_open())
                {
                    b.status = super::agenda::AgendaStatus::Active;
                    b.started_at.get_or_insert(now);
                }
            }
            if let Some(w) = &st.continuity.work {
                if st.active_intention.kind != w.kind
                    || st.active_intention.topic.as_ref() != Some(&w.topic)
                {
                    let next = CommittedIntention {
                        kind: w.kind,
                        topic: Some(w.topic.clone()),
                        committed_at: now,
                        expires_at: w.expires,
                        agenda_block_id: w.block.clone(),
                        origin: IntentionOrigin::System2Deliberation,
                        ..Default::default()
                    };
                    Self::transition_locked(&mut st, next);
                }
            }
        }
        st.conscious = st
            .continuity
            .project(&st.conscious, st.active_intention.kind, s, now);
        let dirty = before != st.continuity || before_intent != st.active_intention.kind;
        drop(st);
        if dirty {
            self.checkpoint();
        }
        wake
    }

    fn settle(st: &mut ExecutiveState, now: i64) {
        if let Some(e) = st.continuity.history.first() {
            if let Some(block) = st
                .agenda
                .blocks
                .iter_mut()
                .find(|b| Some(&b.id) == e.activity.block.as_ref() && b.status.is_open())
            {
                block.status = if e.activity.stage == Stage::Completed {
                    super::agenda::AgendaStatus::Completed
                } else {
                    super::agenda::AgendaStatus::Abandoned
                };
                block.completed_at = Some(now);
            }
        }
        if matches!(
            st.active_intention.kind,
            BrainIntentionKind::ReflectAndJournal | BrainIntentionKind::PrivateExplore
        ) {
            Self::transition_locked(st, Self::baseline(now));
        }
    }

    pub fn assess(
        &self,
        material: Option<&Material>,
        review: Option<&PrivateReview>,
        now: i64,
    ) -> Option<Episode> {
        let _write = self.save_lock.lock();
        let mut st = self.state.write();
        if st.continuity.work.as_ref()?.stage != Stage::Reviewing {
            return None;
        }
        let previous = st.clone();
        let result = st.continuity.assess(material, review, now);
        if st.continuity.work.is_none() {
            Self::settle(&mut st, now);
        }
        if let Err(error) = self.save_state(&st) {
            *st = previous;
            tracing::warn!("活动结果未能保存，保留待复核进度: {error}");
            return None;
        }
        result
    }

    /// System 1 连续稳态评估（在 `phase_self_update` 中高频安全调用，零 LLM）
    pub fn evaluate_system1_tick(
        &self,
        endocrine: &EndocrineState,
        bio_signal: Option<BiologicalSignal>,
        is_user_chatting: bool,
        now: i64,
    ) -> System1Directive {
        let mut directive = System1Directive::default();
        let mut agenda_dirty = false;

        {
            let mut st = self.state.write();
            let previous = st.active_intention.expires_at;
            if st.agenda.prune(now) {
                agenda_dirty = true;
            }

            // 1. 当前意图若自然到期，平稳回落到健康的安静共处
            if now >= st.active_intention.expires_at
                && st.active_intention.kind != BrainIntentionKind::QuietPresence
            {
                let was_rest = st.active_intention.kind == BrainIntentionKind::RestAndRecover;
                let sp = endocrine.sleep_pressure();
                if was_rest && endocrine.is_resting && sp > SLEEP_GATE_EXIT_THRESHOLD {
                    // 仅在实际处于生理休息态且睡眠压尚未充分释放时才自然续一段休息；
                    // 若因 Busy 等原因未能进入生理休息，不无限续期避免死锁。
                    st.active_intention.expires_at = now + 15 * 60;
                } else {
                    Self::transition_locked(
                        &mut st,
                        CommittedIntention {
                            kind: BrainIntentionKind::QuietPresence,
                            rationale: String::new(),
                            topic: None,
                            committed_at: now,
                            expires_at: now + 3600,
                            agenda_block_id: None,
                            origin: IntentionOrigin::HomeostaticBaseline,
                        },
                    );
                    if was_rest {
                        directive.sync_resting = Some(false);
                    }
                }
            }

            // 2. 生物睡眠门控（Borbély Process S + Process C）护栏
            let sp = endocrine.sleep_pressure();
            if !is_user_chatting
                && sp >= SLEEP_GATE_ENTER_THRESHOLD
                && st.active_intention.kind != BrainIntentionKind::RestAndRecover
            {
                let block_id = st.agenda.add_block(
                    AgendaKind::Rest,
                    "感觉有些困了，先安静歇一会儿",
                    "生物节律与睡眠压达到休息阈值",
                    None,
                    now,
                    0,
                    25,
                    true,
                );
                agenda_dirty = true;
                Self::transition_locked(
                    &mut st,
                    CommittedIntention {
                        kind: BrainIntentionKind::RestAndRecover,
                        rationale: "困意上来了，自然想歇一会儿".into(),
                        topic: None,
                        committed_at: now,
                        expires_at: now + 25 * 60,
                        agenda_block_id: block_id,
                        origin: IntentionOrigin::BiologicalHomeostasis,
                    },
                );
                directive.sync_resting = Some(true);
            } else if st.active_intention.kind == BrainIntentionKind::RestAndRecover
                && sp <= SLEEP_GATE_EXIT_THRESHOLD
                && (now - st.active_intention.committed_at) >= 180
            {
                // 腺苷充分清除，自然恢复清醒
                if let Some(ref bid) = st.active_intention.agenda_block_id.clone() {
                    let done = vec![super::agenda::AgendaUpdate {
                        action: super::agenda::AgendaAction::Complete,
                        id: bid.clone(),
                        kind: None,
                        title: String::new(),
                        rationale: String::new(),
                        topic: None,
                        delay_mins: None,
                        duration_mins: None,
                    }];
                    if st.agenda.apply_updates(&done, now) {
                        agenda_dirty = true;
                    }
                }
                Self::transition_locked(
                    &mut st,
                    CommittedIntention {
                        kind: BrainIntentionKind::QuietPresence,
                        rationale: "歇过来了，头脑清爽些了".into(),
                        topic: None,
                        committed_at: now,
                        expires_at: now + 3600,
                        agenda_block_id: None,
                        origin: IntentionOrigin::BiologicalHomeostasis,
                    },
                );
                directive.sync_resting = Some(false);
            }

            // 3. 处理生物阈值跨越信号（唤醒 System 2 做一次自然反思/重排）
            if let Some(sig) = bio_signal {
                let trig = DeliberationTrigger::BiologicalShift(sig);
                st.last_trigger = Some(trig.clone());
                directive.wake_system2 = Some(trig);
            }

            // 4. 检查角色自己排的个人日程是否到期
            if directive.wake_system2.is_none()
                && !is_user_chatting
                && st.active_intention.kind != BrainIntentionKind::RestAndRecover
            {
                let due = st
                    .agenda
                    .blocks
                    .iter()
                    .find(|b| {
                        matches!(
                            b.status,
                            super::agenda::AgendaStatus::Planned
                                | super::agenda::AgendaStatus::Deferred
                        ) && b.earliest_at <= now
                            && now < b.expires_at
                            && !st
                                .continuity
                                .agenda_checks
                                .get(&b.id)
                                .is_some_and(|at| now - *at < 900)
                    })
                    .cloned();
                if let Some(due) = due {
                    st.continuity.agenda_checks.retain(|_, t| now - *t < 900);
                    st.continuity.agenda_checks.insert(due.id.clone(), now);
                    let trig = DeliberationTrigger::PersonalAgendaDue(due.id);
                    st.last_trigger = Some(trig.clone());
                    directive.wake_system2 = Some(trig);
                    agenda_dirty = true;
                }
            }
            agenda_dirty |= previous != st.active_intention.expires_at;
        }
        if agenda_dirty {
            self.checkpoint();
        }
        directive
    }

    /// 提交 System 2 LLM 自主深思后的意图、日程变更与自我调节
    ///
    /// 返回 `(sync_resting, self_regulation)` 供调用方同步给 `PsychologyManager`。
    pub fn commit_system2_decision(
        &self,
        proposed_kind: Option<BrainIntentionKind>,
        thought: &str,
        validated_opportunity: Option<&ConversationOpportunity>,
        agenda_updates: &[AgendaUpdate],
        self_regulation: Option<&SelfRegulationIntent>,
        endocrine: &EndocrineState,
        now: i64,
    ) -> (Option<bool>, Option<SelfRegulationIntent>) {
        let mut sync_resting: Option<bool> = None;
        let mut applied_reg = self_regulation.cloned();

        // 1. 解析并校验最终意图（Damasio 躯体标记 + 严格证据门控）
        let resolved_kind = match proposed_kind {
            Some(BrainIntentionKind::EngageUser) => {
                if validated_opportunity.is_some_and(|o| !o.intent.is_peer()) {
                    BrainIntentionKind::EngageUser
                } else {
                    BrainIntentionKind::QuietPresence
                }
            }
            Some(BrainIntentionKind::EngagePeer) => {
                if validated_opportunity.is_some_and(|o| o.intent.is_peer()) {
                    BrainIntentionKind::EngagePeer
                } else {
                    BrainIntentionKind::QuietPresence
                }
            }
            Some(BrainIntentionKind::QuietPresence) | None => {
                // 当模型产出了已通过证据校验的对话机会，但沿用默认 quiet_presence / 未显式填写时，
                // 自动对齐到对应的社交意图，避免有效发言机会被 mind.rs 静默丢弃；
                // 若模型显式选择了 RestAndRecover / PrivateExplore / ReflectAndJournal，则继续尊重私下意图。
                match validated_opportunity {
                    Some(opp) if opp.intent.is_peer() => BrainIntentionKind::EngagePeer,
                    Some(_) => BrainIntentionKind::EngageUser,
                    None if proposed_kind.is_none() && endocrine.wants_biological_rest() => {
                        BrainIntentionKind::RestAndRecover
                    }
                    None => BrainIntentionKind::QuietPresence,
                }
            }
            Some(other) => other,
        };

        {
            let mut st = self.state.write();
            use super::agenda::{AgendaAction, AgendaStatus};
            let permitted: Vec<_> = agenda_updates
                .iter()
                .filter(|u| {
                    !matches!(u.action, AgendaAction::Complete)
                        || !st.agenda.blocks.iter().any(|b| {
                            b.id == u.id.trim()
                                && matches!(b.kind, AgendaKind::Explore | AgendaKind::Reflect)
                        })
                })
                .cloned()
                .collect();
            st.agenda.apply_updates(&permitted, now);
            if let Some(id) = st.continuity.work.as_ref().and_then(|w| w.block.clone()) {
                if !st
                    .agenda
                    .blocks
                    .iter()
                    .any(|b| b.id == id && b.status.is_open())
                {
                    st.continuity
                        .close(Stage::Abandoned, "cancelled", None, now);
                }
            }
            let desired = match resolved_kind {
                BrainIntentionKind::PrivateExplore => Some(AgendaKind::Explore),
                BrainIntentionKind::ReflectAndJournal => Some(AgendaKind::Reflect),
                BrainIntentionKind::RestAndRecover => Some(AgendaKind::Rest),
                _ => None,
            };
            let block = st
                .agenda
                .blocks
                .iter()
                .rev()
                .find(|b| {
                    Some(b.kind) == desired
                        && b.status.is_open()
                        && b.earliest_at <= now
                        && now < b.expires_at
                })
                .cloned();
            let agenda_block_id = block.as_ref().map(|b| b.id.clone());
            let topic = match resolved_kind {
                BrainIntentionKind::EngageUser | BrainIntentionKind::EngagePeer => {
                    validated_opportunity.map(|o| o.topic.clone())
                }
                BrainIntentionKind::PrivateExplore | BrainIntentionKind::ReflectAndJournal => block
                    .as_ref()
                    .map(|b| b.topic.clone().unwrap_or_else(|| b.title.clone()))
                    .or_else(|| {
                        st.continuity
                            .work
                            .as_ref()
                            .filter(|w| w.kind == resolved_kind)
                            .map(|w| w.topic.clone())
                    })
                    .or_else(|| {
                        let s: String = thought.trim().chars().take(80).collect();
                        (!s.is_empty()).then_some(s)
                    }),
                _ => None,
            };
            let mut resolved_kind = resolved_kind;
            if st
                .continuity
                .work
                .as_ref()
                .and_then(|w| w.block.as_ref())
                .is_some_and(|id| {
                    st.agenda
                        .blocks
                        .iter()
                        .any(|b| b.id == *id && b.earliest_at > now)
                })
                && st
                    .continuity
                    .work
                    .as_ref()
                    .is_some_and(|w| w.kind == resolved_kind)
            {
                resolved_kind = BrainIntentionKind::QuietPresence;
            }
            if matches!(
                resolved_kind,
                BrainIntentionKind::PrivateExplore | BrainIntentionKind::ReflectAndJournal
            ) {
                let intent = CommittedIntention {
                    kind: resolved_kind,
                    topic: topic.clone(),
                    agenda_block_id: agenda_block_id.clone(),
                    ..Default::default()
                };
                let cooldown = if resolved_kind == BrainIntentionKind::PrivateExplore {
                    900
                } else {
                    600
                };
                if !st
                    .continuity
                    .history
                    .iter()
                    .any(|e| e.activity.kind == resolved_kind && now - e.at < cooldown)
                {
                    let old = st.continuity.work.as_ref().and_then(|w| w.block.clone());
                    st.continuity.plan(&intent, now);
                    let current = st.continuity.work.as_ref().and_then(|w| w.block.clone());
                    if old != current {
                        if let Some(b) = st.agenda.blocks.iter_mut().find(|b| {
                            Some(&b.id) == old.as_ref() && b.status == AgendaStatus::Active
                        }) {
                            b.status = AgendaStatus::Deferred;
                            b.earliest_at = now + 300;
                        }
                    }
                }
                if st
                    .continuity
                    .work
                    .as_ref()
                    .is_none_or(|w| w.kind != resolved_kind || Some(&w.topic) != topic.as_ref())
                {
                    resolved_kind = BrainIntentionKind::QuietPresence;
                } else if let Some(b) = st
                    .agenda
                    .blocks
                    .iter_mut()
                    .find(|b| Some(&b.id) == agenda_block_id.as_ref())
                {
                    b.status = AgendaStatus::Active;
                    b.started_at.get_or_insert(now);
                }
            }
            let duration_secs = match resolved_kind {
                BrainIntentionKind::RestAndRecover => 25 * 60,
                BrainIntentionKind::PrivateExplore => 20 * 60,
                BrainIntentionKind::ReflectAndJournal => 12 * 60,
                BrainIntentionKind::EngageUser | BrainIntentionKind::EngagePeer => 8 * 60,
                BrainIntentionKind::QuietPresence => 45 * 60,
            };

            let was_rest = st.active_intention.kind == BrainIntentionKind::RestAndRecover;
            let rationale: String = thought.trim().chars().take(100).collect();

            Self::transition_locked(
                &mut st,
                CommittedIntention {
                    kind: resolved_kind,
                    rationale,
                    topic: if resolved_kind == BrainIntentionKind::QuietPresence {
                        None
                    } else {
                        topic.clone()
                    },
                    committed_at: now,
                    expires_at: now + duration_secs,
                    agenda_block_id: if resolved_kind == BrainIntentionKind::QuietPresence {
                        None
                    } else {
                        agenda_block_id
                    },
                    origin: IntentionOrigin::System2Deliberation,
                },
            );

            match resolved_kind {
                BrainIntentionKind::RestAndRecover => {
                    sync_resting = Some(true);
                    let reg = applied_reg.get_or_insert_with(SelfRegulationIntent::default);
                    reg.enter_rest = true;
                    reg.calm = reg.calm.max(0.35);
                }
                BrainIntentionKind::PrivateExplore
                | BrainIntentionKind::ReflectAndJournal
                | BrainIntentionKind::EngageUser
                | BrainIntentionKind::EngagePeer => {
                    if was_rest {
                        sync_resting = Some(false);
                    }
                }
                BrainIntentionKind::QuietPresence => {
                    if was_rest && !endocrine.wants_biological_rest() {
                        sync_resting = Some(false);
                    }
                }
            }
        }

        self.checkpoint();
        (sync_resting, applied_reg)
    }

    fn transition_locked(st: &mut ExecutiveState, next: CommittedIntention) {
        if st.active_intention.kind != next.kind || st.active_intention.topic != next.topic {
            let prev = std::mem::replace(&mut st.active_intention, next);
            if prev.committed_at > 0 {
                st.recent_intentions.push(prev);
                if st.recent_intentions.len() > 12 {
                    st.recent_intentions.remove(0);
                }
            }
        } else {
            st.active_intention = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::psychology::persona::PersonaProfile;

    #[test]
    fn system1_automatically_commits_rest_when_borbely_sleep_gate_crossed() {
        let dir = tempfile::tempdir().unwrap();
        let exec = BrainExecutive::load_or_init(dir.path().join("agenda.json"));
        let persona = PersonaProfile::default();
        let mut endo = EndocrineState::for_persona(&persona, 0.5, 23.5);
        endo.adenosine = 0.78;
        endo.melatonin = 0.72;
        assert!(endo.sleep_pressure() >= SLEEP_GATE_ENTER_THRESHOLD);

        let now = 1_700_000_000;
        let dir_res =
            exec.evaluate_system1_tick(&endo, Some(BiologicalSignal::SleepGateCrossed), false, now);
        assert_eq!(
            exec.active_intention().kind,
            BrainIntentionKind::RestAndRecover
        );
        assert_eq!(dir_res.sync_resting, Some(true));
        assert!(matches!(
            dir_res.wake_system2,
            Some(DeliberationTrigger::BiologicalShift(
                BiologicalSignal::SleepGateCrossed
            ))
        ));

        // 休息一段时间、腺苷清除后自然恢复安静清醒
        endo.is_resting = true;
        endo.adenosine = 0.15;
        endo.melatonin = 0.12;
        let wake_res = exec.evaluate_system1_tick(
            &endo,
            Some(BiologicalSignal::RefreshedAwake),
            false,
            now + 600,
        );
        assert_eq!(
            exec.active_intention().kind,
            BrainIntentionKind::QuietPresence
        );
        assert_eq!(wake_res.sync_resting, Some(false));
    }

    #[test]
    fn ungrounded_engage_user_proposal_degrades_safely_to_quiet_presence() {
        let dir = tempfile::tempdir().unwrap();
        let exec = BrainExecutive::load_or_init(dir.path().join("agenda.json"));
        let endo = EndocrineState::default();
        let now = 1_700_000_000;

        exec.commit_system2_decision(
            Some(BrainIntentionKind::EngageUser),
            "想随便说点什么",
            None, // 未通过证据验证
            &[],
            None,
            &endo,
            now,
        );
        assert_eq!(
            exec.active_intention().kind,
            BrainIntentionKind::QuietPresence
        );
    }

    #[test]
    fn grounded_opportunity_promotes_default_quiet_presence_without_overriding_private_work() {
        use crate::mind::conversation::{ConversationIntent, ConversationOpportunity, ConversationSource};
        let dir = tempfile::tempdir().unwrap();
        let exec = BrainExecutive::load_or_init(dir.path().join("agenda.json"));
        let endo = EndocrineState::default();
        let now = 1_700_000_000;
        let opp = ConversationOpportunity {
            intent: ConversationIntent::Share,
            source: ConversationSource::WorldObservation,
            topic: "下雨".into(),
            evidence: "小雨 18℃".into(),
            reason: "顺口分享天气变化".into(),
            meaning_key: "rain_share".into(),
            event_id: String::new(),
            generated_at: now as f64,
        };
        // 默认 quiet_presence + 已验证机会 → 对齐到 EngageUser，不静默丢弃
        exec.commit_system2_decision(
            Some(BrainIntentionKind::QuietPresence),
            "外面下雨了，想顺口提一句",
            Some(&opp),
            &[],
            None,
            &endo,
            now,
        );
        assert_eq!(exec.active_intention().kind, BrainIntentionKind::EngageUser);

        // 显式选择私下探索时仍尊重私下意图
        exec.commit_system2_decision(
            Some(BrainIntentionKind::PrivateExplore),
            "还是先自己翻翻书吧",
            Some(&opp),
            &[],
            None,
            &endo,
            now + 10,
        );
        assert_eq!(exec.active_intention().kind, BrainIntentionKind::PrivateExplore);
    }

    #[test]
    fn self_scheduled_explore_agenda_wakes_system2_when_due() {
        let dir = tempfile::tempdir().unwrap();
        let exec = BrainExecutive::load_or_init(dir.path().join("agenda.json"));
        let endo = EndocrineState::default();
        let now = 1_700_000_000;

        let updates = vec![AgendaUpdate {
            action: super::super::agenda::AgendaAction::Add,
            id: String::new(),
            kind: Some(AgendaKind::Explore),
            title: "翻一下异步渲染管线笔记".into(),
            rationale: "刚才突然有点好奇".into(),
            topic: Some("异步渲染管线".into()),
            delay_mins: Some(10),
            duration_mins: Some(20),
        }];
        exec.commit_system2_decision(
            Some(BrainIntentionKind::QuietPresence),
            "待会儿有空翻翻资料",
            None,
            &updates,
            None,
            &endo,
            now,
        );
        assert!(exec
            .evaluate_system1_tick(&endo, None, false, now + 120)
            .wake_system2
            .is_none());
        let due_dir = exec.evaluate_system1_tick(&endo, None, false, now + 11 * 60);
        assert!(matches!(
            due_dir.wake_system2,
            Some(DeliberationTrigger::PersonalAgendaDue(_))
        ));
    }
}
