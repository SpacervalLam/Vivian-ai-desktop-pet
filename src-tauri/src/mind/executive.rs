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
use super::conversation::ConversationOpportunity;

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
    /// 若 Some(topic)，大脑决定开始一次私下探索阅读
    pub trigger_private_explore: Option<String>,
    /// 若 Some(focus)，大脑决定进行一次私下反思/内心独白
    pub trigger_private_reflect: Option<String>,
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
    pub pending_explore_topic: Option<String>,
    pub pending_reflect_focus: Option<String>,
}

struct ExecutiveState {
    active_intention: CommittedIntention,
    agenda: PersonalAgenda,
    last_trigger: Option<DeliberationTrigger>,
    recent_intentions: Vec<CommittedIntention>,
    /// 一次性待执行的非社交意图载荷（由 resident/cognitive_tick 消费）
    pending_explore_topic: Option<String>,
    pending_reflect_focus: Option<String>,
    /// 避免短时间内重复派发同一次私下探索或反思
    last_explore_dispatched_at: i64,
    last_reflect_dispatched_at: i64,
}

/// 单个角色的统一大脑决策中枢（线程安全）
pub struct BrainExecutive {
    state: RwLock<ExecutiveState>,
    agenda_path: PathBuf,
}

impl BrainExecutive {
    pub fn load_or_init(agenda_path: PathBuf) -> Self {
        Self::load_or_init_at(agenda_path, chrono::Utc::now().timestamp())
    }

    pub fn load_or_init_at(agenda_path: PathBuf, now: i64) -> Self {
        let mut agenda = PersonalAgenda::load(&agenda_path);
        agenda.prune(now);
        Self {
            state: RwLock::new(ExecutiveState {
                active_intention: CommittedIntention {
                    committed_at: now,
                    expires_at: now + 3600,
                    ..Default::default()
                },
                agenda,
                last_trigger: None,
                recent_intentions: Vec::new(),
                pending_explore_topic: None,
                pending_reflect_focus: None,
                last_explore_dispatched_at: 0,
                last_reflect_dispatched_at: 0,
            }),
            agenda_path,
        }
    }

    pub fn persist(&self) -> std::io::Result<()> {
        let agenda = self.state.read().agenda.clone();
        agenda.save(&self.agenda_path)
    }

    pub fn reset(&self) -> std::io::Result<()> {
        let now = chrono::Utc::now().timestamp();
        {
            let mut st = self.state.write();
            st.active_intention = CommittedIntention {
                committed_at: now,
                expires_at: now + 3600,
                ..Default::default()
            };
            st.agenda = PersonalAgenda::default();
            st.last_trigger = None;
            st.recent_intentions.clear();
            st.pending_explore_topic = None;
            st.pending_reflect_focus = None;
            st.last_explore_dispatched_at = 0;
            st.last_reflect_dispatched_at = 0;
        }
        self.persist()
    }

    /// 获取当前已提交的大脑意图
    pub fn active_intention(&self) -> CommittedIntention {
        self.state.read().active_intention.clone()
    }

    /// 获取供 Inspector / 前端查看的完整快照
    pub fn snapshot(&self) -> ExecutiveSnapshot {
        let st = self.state.read();
        ExecutiveSnapshot {
            active_intention: st.active_intention.clone(),
            last_trigger: st.last_trigger.clone(),
            open_agenda: st.agenda.open_blocks().into_iter().cloned().collect(),
            recent_intentions: st.recent_intentions.clone(),
            pending_explore_topic: st.pending_explore_topic.clone(),
            pending_reflect_focus: st.pending_reflect_focus.clone(),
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
        format!("{cur_line}\n{agenda_str}")
    }

    /// 消费挂起的私下探索主题（15 分钟内不重复派发）
    pub fn take_pending_explore(&self, now: i64) -> Option<String> {
        let mut st = self.state.write();
        if now - st.last_explore_dispatched_at < 900 {
            return None;
        }
        let topic = st.pending_explore_topic.take()?;
        st.last_explore_dispatched_at = now;
        Some(topic)
    }

    /// 消费挂起的私下反思焦点（10 分钟内不重复派发）
    pub fn take_pending_reflect(&self, now: i64) -> Option<String> {
        let mut st = self.state.write();
        if now - st.last_reflect_dispatched_at < 600 {
            return None;
        }
        let focus = st.pending_reflect_focus.take()?;
        st.last_reflect_dispatched_at = now;
        Some(focus)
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
            if st.agenda.prune(now) {
                agenda_dirty = true;
            }

            // 1. 当前意图若自然到期，平稳回落到健康的安静共处
            if now >= st.active_intention.expires_at
                && st.active_intention.kind != BrainIntentionKind::QuietPresence
            {
                let was_rest = st.active_intention.kind == BrainIntentionKind::RestAndRecover;
                let sp = endocrine.sleep_pressure();
                if was_rest && sp > SLEEP_GATE_EXIT_THRESHOLD {
                    // 还没睡够：自然续一段休息而不是硬醒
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
                if let Some(due) = st.agenda.due_block(now).cloned() {
                    let trig = DeliberationTrigger::PersonalAgendaDue(due.id.clone());
                    st.last_trigger = Some(trig.clone());
                    directive.wake_system2 = Some(trig);
                    // 若是自己排的休息或私下探索块，同步预填建议动作
                    match due.kind {
                        AgendaKind::Explore => {
                            if let Some(ref t) = due.topic {
                                st.pending_explore_topic.get_or_insert_with(|| t.clone());
                            } else {
                                st.pending_explore_topic
                                    .get_or_insert_with(|| due.title.clone());
                            }
                        }
                        AgendaKind::Reflect => {
                            st.pending_reflect_focus
                                .get_or_insert_with(|| due.title.clone());
                        }
                        _ => {}
                    }
                }
            }

            // 5. 若已有可派发的非社交意图载荷且未处于休息，供上层异步执行
            if st.active_intention.kind == BrainIntentionKind::PrivateExplore {
                if let Some(ref topic) = st.pending_explore_topic {
                    if now - st.last_explore_dispatched_at >= 900 {
                        directive.trigger_private_explore = Some(topic.clone());
                    }
                }
            }
            if st.active_intention.kind == BrainIntentionKind::ReflectAndJournal {
                if let Some(ref focus) = st.pending_reflect_focus {
                    if now - st.last_reflect_dispatched_at >= 600 {
                        directive.trigger_private_reflect = Some(focus.clone());
                    }
                }
            }
        }

        if agenda_dirty {
            let _ = self.persist();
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
            Some(other) => other,
            None => {
                // 兼容未显式产出 primary_intention 的旧模型回复：仅当有已验证对话机会时才进入社交意图
                match validated_opportunity {
                    Some(opp) if opp.intent.is_peer() => BrainIntentionKind::EngagePeer,
                    Some(_) => BrainIntentionKind::EngageUser,
                    None if endocrine.wants_biological_rest() => BrainIntentionKind::RestAndRecover,
                    None => BrainIntentionKind::QuietPresence,
                }
            }
        };

        let mut agenda_dirty = false;
        {
            let mut st = self.state.write();

            if !agenda_updates.is_empty() && st.agenda.apply_updates(agenda_updates, now) {
                agenda_dirty = true;
            }

            let topic = match resolved_kind {
                BrainIntentionKind::EngageUser | BrainIntentionKind::EngagePeer => {
                    validated_opportunity.map(|o| o.topic.clone())
                }
                BrainIntentionKind::PrivateExplore => agenda_updates
                    .iter()
                    .find_map(|u| u.topic.clone().filter(|t| !t.trim().is_empty()))
                    .or_else(|| {
                        st.agenda
                            .open_blocks()
                            .into_iter()
                            .find(|b| b.kind == AgendaKind::Explore)
                            .and_then(|b| b.topic.clone().or_else(|| Some(b.title.clone())))
                    })
                    .or_else(|| {
                        let s: String = thought.trim().chars().take(60).collect();
                        (!s.is_empty()).then_some(s)
                    }),
                BrainIntentionKind::ReflectAndJournal => {
                    let s: String = thought.trim().chars().take(80).collect();
                    (!s.is_empty()).then_some(s)
                }
                _ => None,
            };

            let duration_secs = match resolved_kind {
                BrainIntentionKind::RestAndRecover => 25 * 60,
                BrainIntentionKind::PrivateExplore => 20 * 60,
                BrainIntentionKind::ReflectAndJournal => 12 * 60,
                BrainIntentionKind::EngageUser | BrainIntentionKind::EngagePeer => 8 * 60,
                BrainIntentionKind::QuietPresence => 45 * 60,
            };

            let was_rest = st.active_intention.kind == BrainIntentionKind::RestAndRecover;
            let rationale: String = thought.trim().chars().take(100).collect();
            let agenda_block_id = st.agenda.active_block().map(|b| b.id.clone());

            Self::transition_locked(
                &mut st,
                CommittedIntention {
                    kind: resolved_kind,
                    rationale,
                    topic: topic.clone(),
                    committed_at: now,
                    expires_at: now + duration_secs,
                    agenda_block_id,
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
                BrainIntentionKind::PrivateExplore => {
                    if was_rest {
                        sync_resting = Some(false);
                    }
                    if let Some(t) = topic {
                        st.pending_explore_topic = Some(t);
                    }
                }
                BrainIntentionKind::ReflectAndJournal => {
                    if was_rest {
                        sync_resting = Some(false);
                    }
                    if let Some(f) = topic {
                        st.pending_reflect_focus = Some(f);
                    }
                }
                BrainIntentionKind::EngageUser | BrainIntentionKind::EngagePeer => {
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

        if agenda_dirty {
            let _ = self.persist();
        }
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
        let dir_res = exec.evaluate_system1_tick(&endo, Some(BiologicalSignal::SleepGateCrossed), false, now);
        assert_eq!(exec.active_intention().kind, BrainIntentionKind::RestAndRecover);
        assert_eq!(dir_res.sync_resting, Some(true));
        assert!(matches!(
            dir_res.wake_system2,
            Some(DeliberationTrigger::BiologicalShift(BiologicalSignal::SleepGateCrossed))
        ));

        // 休息一段时间、腺苷清除后自然恢复安静清醒
        endo.is_resting = true;
        endo.adenosine = 0.15;
        endo.melatonin = 0.12;
        let wake_res = exec.evaluate_system1_tick(&endo, Some(BiologicalSignal::RefreshedAwake), false, now + 600);
        assert_eq!(exec.active_intention().kind, BrainIntentionKind::QuietPresence);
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
        assert_eq!(exec.active_intention().kind, BrainIntentionKind::QuietPresence);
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
        assert!(exec.evaluate_system1_tick(&endo, None, false, now + 120).wake_system2.is_none());
        let due_dir = exec.evaluate_system1_tick(&endo, None, false, now + 11 * 60);
        assert!(matches!(due_dir.wake_system2, Some(DeliberationTrigger::PersonalAgendaDue(_))));
    }
}
