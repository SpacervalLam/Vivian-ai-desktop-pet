//! 端到端生物神经内分泌 + 统一类人脑执行器模拟与红线不变量测试。

use std::sync::Arc;

use crate::engine::IdleStage;
use crate::mind::agenda::{AgendaAction, AgendaKind, AgendaUpdate};
use crate::mind::conversation::{ConversationIntent, ConversationSource, ThoughtSynthesisOutput};
use crate::mind::executive::{
    BrainExecutive, BrainIntentionKind, DeliberationTrigger, SelfRegulationIntent,
};
use crate::mind::thought_threads::ThoughtGrounding;
use crate::mind::Mind;
use crate::proactive::triggers::ProactiveTrigger;
use crate::psychology::appraisal::Appraisal;
use crate::psychology::behavior_drive::{DriveLabel, RuleBasedDriveResolver};
use crate::psychology::endocrine::{
    BiologicalSignal, EndocrineState, EndocrineStimulus, SLEEP_GATE_ENTER_THRESHOLD,
    SLEEP_GATE_EXIT_THRESHOLD,
};
use crate::psychology::mood::compute_mood_with_endocrine;
use crate::psychology::persona::PersonaProfile;
use crate::psychology::{PsychologyManager, PsychologySnapshot};

#[test]
fn day_night_24h_borbely_cycle_fixes_inverted_fatigue_and_auto_sleep() {
    let dir = tempfile::tempdir().unwrap();
    let exec = BrainExecutive::load_or_init(dir.path().join("agenda.json"));
    let persona = PersonaProfile::default();
    let needs = crate::psychology::NeedsState::default();
    let emotion = crate::psychology::EmotionState::default();
    let rel = crate::psychology::RelationshipState::default();

    // 1. 清晨 08:30 刚醒，精力充沛
    let mut endo = EndocrineState::for_persona(&persona, 0.6, 8.5);
    let morning_mood = compute_mood_with_endocrine(&emotion, &needs, &rel, &endo, &persona);
    assert!(morning_mood.energy > 65.0, "morning energy should be high: {}", morning_mood.energy);
    assert!(morning_mood.dominance > 0.35);

    // 2. 上午安静独处 2 小时（不聊天），疲劳度仅微升，绝不会因“用户没说话”而骤然疲惫或白天秒睡
    endo.tick(&persona, 0.6, 10.5, 2.0 * 3600.0, 0.75, true);
    let mid_morning_mood = compute_mood_with_endocrine(&emotion, &needs, &rel, &endo, &persona);
    assert!(
        mid_morning_mood.fatigue < 45.0,
        "quiet morning solitude must NOT cause high fatigue: {}",
        mid_morning_mood.fatigue
    );
    // 即使鼠标静止 20 分钟（1200s），白天精力充沛时绝不机械切 Asleep
    assert_eq!(
        IdleStage::from_seconds_with_biology(1200, endo.sleep_pressure(), endo.is_resting),
        IdleStage::Long
    );

    // 3. 持续清醒至深夜 23:45 并经历多次脑力/社交耗能 → Borbély 双过程睡眠压跨过门控
    for h in 11..24 {
        endo.tick(&persona, 0.6, h as f64, 3600.0, 1.25, true);
    }
    let night_sp = endo.sleep_pressure();
    assert!(
        night_sp >= SLEEP_GATE_ENTER_THRESHOLD,
        "late-night accumulated sleep pressure should cross sleep gate: {night_sp}"
    );
    assert_eq!(
        IdleStage::from_seconds_with_biology(800, night_sp, endo.is_resting),
        IdleStage::Asleep
    );

    // 4. 驱动力解析自动优先休息并抑制强行搭话
    let night_drive = RuleBasedDriveResolver::resolve_with_endocrine(&needs, &emotion, &persona, &endo);
    assert_eq!(night_drive.dominant().0, DriveLabel::Rest);
    assert!(night_drive.rest >= 0.75);

    // 5. System 1 自动提交 RestAndRecover，休息数小时后腺苷清除并自然转醒
    let now = 1_700_000_000;
    let d1 = exec.evaluate_system1_tick(&endo, Some(BiologicalSignal::SleepGateCrossed), false, now);
    assert_eq!(exec.active_intention().kind, BrainIntentionKind::RestAndRecover);
    assert_eq!(d1.sync_resting, Some(true));

    endo.is_resting = true;
    // 睡过一夜至早晨 07:30
    for step in 0..7 {
        let hr = (0.5 + step as f64) % 24.0;
        endo.tick(&persona, 0.6, hr, 3600.0, 0.5, true);
    }
    endo.tick(&persona, 0.6, 8.5, 3600.0, 0.5, true);
    assert!(
        endo.sleep_pressure() <= SLEEP_GATE_EXIT_THRESHOLD,
        "after overnight rest sleep pressure should clear: {}",
        endo.sleep_pressure()
    );
    let d2 = exec.evaluate_system1_tick(&endo, Some(BiologicalSignal::RefreshedAwake), false, now + 8 * 3600);
    assert_eq!(exec.active_intention().kind, BrainIntentionKind::QuietPresence);
    assert_eq!(d2.sync_resting, Some(false));
}

#[test]
fn personality_and_chronotype_produce_distinct_endocrine_and_drive_responses() {
    // 角色 A：高好奇、偏独立（偏夜猫探索型，如 Nana）
    let explorer = PersonaProfile::from_expression(0.3, 0.15, 0.45, 0.5, 0.35, 0.95);
    // 角色 B：高温暖、偏黏人（偏常规作息亲近型，如 Vivian）
    let companion = PersonaProfile::from_expression(0.1, 0.85, 0.75, 0.2, 0.90, 0.45);

    let mut endo_a = EndocrineState::for_persona(&explorer, 0.5, 22.0);
    let mut endo_b = EndocrineState::for_persona(&companion, 0.5, 22.0);

    // 22:00 时，夜猫探索型褪黑素应低于偏早睡陪伴型
    assert!(
        endo_a.melatonin < endo_b.melatonin,
        "explorer chronotype should have lower melatonin at 22:00: {} vs {}",
        endo_a.melatonin,
        endo_b.melatonin
    );

    // 经历同样的轻度拒绝/威胁事件 + 温柔安抚，敏感度与催产素缓冲呈现差异
    let stress_app = Appraisal {
        threat: 0.6,
        rejection: 0.5,
        significance: 0.8,
        ..Default::default()
    };
    endo_a.apply_stimulus(
        EndocrineStimulus::Appraisal(&stress_app),
        explorer.traits.sensitivity_multiplier(),
    );
    endo_b.apply_stimulus(
        EndocrineStimulus::Appraisal(&stress_app),
        companion.traits.sensitivity_multiplier(),
    );
    assert!(endo_b.oxytocin > endo_a.oxytocin);
}

#[test]
fn unified_brain_blocks_clock_triggers_and_enforces_somatic_and_grounding_guards() {
    // 1. 所有非即时反应型的“为了互动而互动”定时/场景触发器都必须经统一大脑授权
    for clock_or_scene_trigger in [
        ProactiveTrigger::HourlyGreeting,
        ProactiveTrigger::IdleGreeting,
        ProactiveTrigger::Icebreaker,
        ProactiveTrigger::WindowTrigger,
        ProactiveTrigger::HealthReminder,
        ProactiveTrigger::MoodDriven,
        ProactiveTrigger::WelcomeBack,
        ProactiveTrigger::Sunrise,
        ProactiveTrigger::Sunset,
        ProactiveTrigger::AppDuration,
        ProactiveTrigger::LateNight,
        ProactiveTrigger::MusicChanged,
        ProactiveTrigger::ScreenPeek,
        ProactiveTrigger::Spontaneous,
        ProactiveTrigger::TopicExtension,
        ProactiveTrigger::MemoryRecall,
    ] {
        assert!(
            clock_or_scene_trigger.requires_thought_opportunity(),
            "{:?} must require unified brain approval",
            clock_or_scene_trigger
        );
    }

    // 即时反应型保持响应能力
    for reactive in [
        ProactiveTrigger::TeasingResponse,
        ProactiveTrigger::CrossCharacterReply,
        ProactiveTrigger::BystanderInterjection,
        ProactiveTrigger::WorkNotice,
        ProactiveTrigger::SystemPressure,
    ] {
        assert!(
            !reactive.requires_thought_opportunity(),
            "{:?} should stay reactive",
            reactive
        );
    }

    // 2. 验证 Mind::set_current_thought 的躯体标记护栏与严格证据校验
    let dir = tempfile::tempdir().unwrap();
    let psy = Arc::new(PsychologyManager::load_or_init(dir.path().join("psychology.json")));
    let mind = Mind::load_or_init("test_brain_core_guard", psy.clone());
    let now = 1_700_000_000.0;
    let ver = mind
        .thought_context_version
        .load(std::sync::atomic::Ordering::SeqCst);
    let grounding = ThoughtGrounding {
        persona: "",
        user_quotes: &[("我刚写完一个超难的异步调度器", now as i64 - 60)],
        world: &[],
        scene: &[],
        reflections: &[],
    };

    // Case A: 大脑选择 RestAndRecover 时，即使模型顺带填了 greet，也会被躯体标记撤回发言提案并进入休息
    let sleepy_out = ThoughtSynthesisOutput {
        thought: "有点困了，先闭眼歇会儿".into(),
        social_urge: 0.9,
        conversation_intent: ConversationIntent::Greet,
        conversation_source: ConversationSource::None,
        conversation_topic: "打个招呼".into(),
        conversation_evidence: String::new(),
        conversation_reason: "随口打招呼".into(),
        conversation_key: "sleepy_greet".into(),
        conversation_event_id: String::new(),
        thread_updates: Vec::new(),
        scratchpad_updates: Vec::new(),
        learning_updates: Vec::new(),
        next_thought: None,
        private_review: None,
        primary_intention: Some(BrainIntentionKind::RestAndRecover),
        agenda_updates: Vec::new(),
        self_regulation: Some(SelfRegulationIntent {
            calm: 0.4,
            enter_rest: true,
        }),
    };
    mind.set_current_thought(sleepy_out, &grounding, true, now, ver);
    assert!(mind.fresh_conversation_opportunity(now + 1.0).is_none());
    assert_eq!(
        mind.executive.active_intention().kind,
        BrainIntentionKind::RestAndRecover
    );
    assert!(psy.endocrine().is_resting);

    // Case B: 无真实引文证据的 EngageUser 会被降级回 QuietPresence
    let ungrounded_out = ThoughtSynthesisOutput {
        thought: "想聊一下天气".into(),
        social_urge: 0.85,
        conversation_intent: ConversationIntent::FollowUp,
        conversation_source: ConversationSource::UserMessage,
        conversation_topic: "问问旅行计划".into(),
        conversation_evidence: "不存在的引文".into(),
        conversation_reason: "胡编跟进".into(),
        conversation_key: "fake_trip".into(),
        conversation_event_id: String::new(),
        thread_updates: Vec::new(),
        scratchpad_updates: Vec::new(),
        learning_updates: Vec::new(),
        next_thought: None,
        private_review: None,
        primary_intention: Some(BrainIntentionKind::EngageUser),
        agenda_updates: Vec::new(),
        self_regulation: None,
    };
    mind.set_current_thought(ungrounded_out, &grounding, true, now + 10.0, ver);
    assert!(mind.fresh_conversation_opportunity(now + 11.0).is_none());
    assert_eq!(
        mind.executive.active_intention().kind,
        BrainIntentionKind::QuietPresence
    );

    // Case C: 具备真实引文锚定且动机清晰的 EngageUser 顺利放行
    let grounded_out = ThoughtSynthesisOutput {
        thought: "那个异步调度器挺有意思的".into(),
        social_urge: 0.7,
        conversation_intent: ConversationIntent::FollowUp,
        conversation_source: ConversationSource::UserMessage,
        conversation_topic: "聊聊刚写完的异步调度器".into(),
        conversation_evidence: "异步调度器".into(),
        conversation_reason: "顺着用户刚才的成就自然接一句".into(),
        conversation_key: "async_scheduler_followup".into(),
        conversation_event_id: String::new(),
        thread_updates: Vec::new(),
        scratchpad_updates: Vec::new(),
        learning_updates: Vec::new(),
        next_thought: None,
        private_review: None,
        primary_intention: Some(BrainIntentionKind::EngageUser),
        agenda_updates: Vec::new(),
        self_regulation: None,
    };
    mind.set_current_thought(grounded_out, &grounding, true, now + 20.0, ver);
    assert!(mind.fresh_conversation_opportunity(now + 21.0).is_some());
    assert_eq!(
        mind.executive.active_intention().kind,
        BrainIntentionKind::EngageUser
    );
}

#[test]
fn personal_agenda_persists_across_restart_and_wakes_brain_on_due() {
    let dir = tempfile::tempdir().unwrap();
    let agenda_path = dir.path().join("agenda.json");
    let now = 1_700_000_000;
    let endo = EndocrineState::default();

    {
        let exec = BrainExecutive::load_or_init_at(agenda_path.clone(), now);
        let updates = vec![AgendaUpdate {
            action: AgendaAction::Add,
            id: String::new(),
            kind: Some(AgendaKind::Explore),
            title: "看看神经科学里的双过程睡眠模型".into(),
            rationale: "刚才突然对昼夜节律产生好奇".into(),
            topic: Some("双过程睡眠模型".into()),
            delay_mins: Some(15),
            duration_mins: Some(25),
        }];
        exec.commit_system2_decision(
            Some(BrainIntentionKind::QuietPresence),
            "先安静陪着，过一刻钟再自己翻翻资料",
            None,
            &updates,
            None,
            &endo,
            now,
        );
    }

    // 重启重新加载 agenda.json（同一模拟时刻，未过期的自排计划完整保留）
    let reloaded = BrainExecutive::load_or_init_at(agenda_path, now + 60);
    let snap = reloaded.snapshot();
    assert_eq!(snap.open_agenda.len(), 1);
    assert_eq!(snap.open_agenda[0].kind, AgendaKind::Explore);

    // 到期前不打扰；到期后 System 1 发出 PersonalAgendaDue 信号
    assert!(reloaded
        .evaluate_system1_tick(&endo, None, false, now + 5 * 60)
        .wake_system2
        .is_none());
    let due_dir = reloaded.evaluate_system1_tick(&endo, None, false, now + 16 * 60);
    assert!(matches!(
        due_dir.wake_system2,
        Some(DeliberationTrigger::PersonalAgendaDue(_))
    ));
}

#[test]
fn legacy_psychology_json_deserializes_cleanly_and_prompts_never_leak_numbers() {
    let legacy_json = serde_json::json!({
        "persona": PersonaProfile::default(),
        "needs": crate::psychology::NeedsState::default(),
        "emotion": crate::psychology::EmotionState::default(),
        "relationship": crate::psychology::RelationshipState::default(),
        "last_appraisal": null,
        "last_drive": null,
        "last_interaction_time": 1700000000.0,
        "last_tick_time": 1700000000.0,
        "events": []
    })
    .to_string();

    let parsed: PsychologySnapshot = serde_json::from_str(&legacy_json).unwrap();
    assert!(parsed.endocrine.serotonin > 0.0 && parsed.endocrine.serotonin <= 1.0);
    assert!(!parsed.endocrine.is_resting);

    // 验证心理提示词在高压/困倦状态下也绝不泄漏浮点数或激素术语
    let dir = tempfile::tempdir().unwrap();
    let psy = PsychologyManager::load_or_init(dir.path().join("psych.json"));
    psy.set_resting(true);
    for lang in ["zh", "en", "ja"] {
        let prompt = psy.build_psychology_prompt("", lang);
        for forbidden in ["dopamine", "serotonin", "cortisol", "adenosine", "melatonin", "0."] {
            assert!(
                !prompt.to_lowercase().contains(forbidden),
                "prompt leaked `{forbidden}` in `{lang}`: {prompt}"
            );
        }
    }
}
