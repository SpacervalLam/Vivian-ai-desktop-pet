use super::agenda::{AgendaAction, AgendaKind, AgendaUpdate, PersonalAgenda};
use super::continuity::*;
use super::conversation::PrivateReview;
use super::executive::{BrainExecutive, BrainIntentionKind as I, CommittedIntention};
use crate::psychology::endocrine::EndocrineState;
const NOW: i64 = 1_800_000_000;

#[tokio::test]
async fn real_mind_only_rewards_verified_local_reading_and_rejects_stale_turns() {
    use super::own_life::LifeEventKind;
    use std::sync::{atomic::Ordering, Arc};
    let owner = format!("review-{}", uuid::Uuid::new_v4());
    let dir = tempfile::tempdir().unwrap();
    let psy = Arc::new(crate::psychology::PsychologyManager::load_or_init(
        dir.path().join("psy.json"),
    ));
    let mind = super::Mind::load_or_init(&owner, psy.clone());
    let memory =
        crate::memory::MemoryManager::new(&crate::config::AppConfig::default(), &owner).unwrap();
    let now = chrono::Utc::now().timestamp();
    let base = psy.endocrine().dopamine;
    mind.own_life.record_discovery(
        LifeEventKind::Reading,
        "深海发光",
        "深海生物会发光来吸引猎物",
        vec![],
        now - 120,
    );
    explore(&mind.executive, now - 60);
    mind.executive.advance(&signals(), now - 55);
    assert!(mind.executive.advance(&signals(), now - 20));
    let work = mind.executive.reviewing(now).unwrap();
    let material = work.material(&mind, &memory, now).await.unwrap();
    assert!(material.source.starts_with("discovery:"));
    let reply = || {
        serde_json::from_value::<super::conversation::ThoughtSynthesisOutput>(serde_json::json!({
        "thought":"发光的代价挺有意思","primary_intention":"quiet_presence",
        "private_review":{"key":work.key(),"quote":"发光来吸引猎物","note":"我有点好奇这会不会同时暴露自己的位置"}
    })).unwrap()
    };
    let grounding = super::thought_threads::ThoughtGrounding {
        persona: "",
        user_quotes: &[],
        world: &[],
        scene: &[],
        reflections: &[],
    };
    let old = mind.thought_context_version.load(Ordering::SeqCst);
    mind.invalidate_conversation_opportunity();
    mind.apply_reviewed_thought(reply(), &grounding, true, now as f64, old, Some(&material));
    assert_eq!(psy.endocrine().dopamine, base);
    assert_eq!(mind.own_life.snapshot(now).recent_activity_count, 1);
    let current = mind.thought_context_version.load(Ordering::SeqCst);
    mind.apply_reviewed_thought(
        reply(),
        &grounding,
        true,
        now as f64,
        current,
        Some(&material),
    );
    let reward = psy.endocrine().dopamine;
    assert!(reward > base);
    assert!(mind
        .working_memory
        .read()
        .top_n(3)
        .iter()
        .any(|e| e.content.contains("暴露自己的位置")));
    assert!(mind.fresh_conversation_opportunity(now as f64).is_none());
    mind.apply_reviewed_thought(
        reply(),
        &grounding,
        true,
        now as f64,
        current,
        Some(&material),
    );
    assert_eq!(psy.endocrine().dopamine, reward);
    assert_eq!(mind.own_life.snapshot(now).recent_activity_count, 2);
    mind.reset_all().unwrap();
    assert!(mind.executive.snapshot().continuity.history.is_empty());
    assert!(mind.own_life.format_for_prompt("zh", now).is_none());
}

#[test]
fn failed_checkpoint_cannot_pay_out_an_uncommitted_reward() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("blocked");
    std::fs::write(&parent, b"file").unwrap();
    let e = BrainExecutive::load_or_init_at(parent.join("agenda.json"), NOW);
    explore(&e, NOW);
    e.advance(&signals(), NOW);
    assert!(e.advance(&signals(), NOW + 31));
    let (m, r) = proof(&e.reviewing(NOW + 31).unwrap());
    assert!(e.assess(Some(&m), Some(&r), NOW + 32).is_none());
    assert!(e.snapshot().continuity.history.is_empty());
    assert!(e.reviewing(NOW + 33).is_some());
}

#[test]
fn new_activities_defer_old_work_and_cancelled_work_stays_closed() {
    use super::agenda::AgendaStatus;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agenda.json");
    let e = BrainExecutive::load_or_init_at(path.clone(), NOW);
    let endo = EndocrineState::default();
    let add = |kind, title: &str| AgendaUpdate {
        action: AgendaAction::Add,
        id: String::new(),
        kind: Some(kind),
        title: title.into(),
        rationale: String::new(),
        topic: None,
        delay_mins: None,
        duration_mins: None,
    };
    e.commit_system2_decision(
        Some(I::PrivateExplore),
        "去看看",
        None,
        &[add(AgendaKind::Explore, "深海发光")],
        None,
        &endo,
        NOW,
    );
    e.advance(&signals(), NOW);
    e.commit_system2_decision(
        Some(I::ReflectAndJournal),
        "回想刚才",
        None,
        &[add(AgendaKind::Reflect, "回顾今天的发现")],
        None,
        &endo,
        NOW + 10,
    );
    let blocks = e.snapshot().open_agenda;
    assert_eq!(blocks[0].status, AgendaStatus::Deferred);
    assert_eq!(blocks[1].status, AgendaStatus::Active);
    let action = |action| AgendaUpdate {
        action,
        id: blocks[1].id.clone(),
        ..add(AgendaKind::Reflect, "")
    };
    e.commit_system2_decision(
        Some(I::QuietPresence),
        "过一会儿",
        None,
        &[action(AgendaAction::Defer)],
        None,
        &endo,
        NOW + 20,
    );
    assert!(!e.advance(&signals(), NOW + 100));
    assert_eq!(e.snapshot().continuity.work.unwrap().stage, Stage::Paused);
    e.commit_system2_decision(
        Some(I::QuietPresence),
        "取消",
        None,
        &[action(AgendaAction::Abandon)],
        None,
        &endo,
        NOW + 110,
    );
    let restored = BrainExecutive::load_or_init_at(path, NOW + 120);
    assert!(restored.snapshot().continuity.work.is_none());
    assert!(restored
        .snapshot()
        .continuity
        .history
        .iter()
        .all(|e| e.activity.stage == Stage::Abandoned));
    assert_eq!(restored.snapshot().open_agenda.len(), 1);
}

fn signals() -> Signals {
    Signals {
        resting: false,
        busy: false,
        chatting: false,
        present: true,
        thinking: false,
        tired: false,
        blocked: false,
        enabled: true,
    }
}
fn explore(exec: &BrainExecutive, now: i64) {
    exec.commit_system2_decision(
        Some(I::PrivateExplore),
        "深海发光",
        None,
        &[],
        None,
        &EndocrineState::default(),
        now,
    );
}
fn proof(w: &Activity) -> (Material, PrivateReview) {
    (
        Material {
            key: w.key(),
            source: "discovery:abyss".into(),
            text: "某些深海生物会发光来吸引猎物".into(),
        },
        PrivateReview {
            key: w.key(),
            quote: "发光来吸引猎物".into(),
            note: "我很好奇这种光会不会也引来天敌".into(),
        },
    )
}

#[test]
fn verified_work_survives_interruptions_and_commits_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agenda.json");
    let e = BrainExecutive::load_or_init_at(path.clone(), NOW);
    explore(&e, NOW);
    assert_eq!(e.snapshot().continuity.work.unwrap().stage, Stage::Planned);
    assert!(!e.advance(&signals(), NOW + 10));
    assert_eq!(e.conscious().focus, Focus::Reading);
    assert!(e.advance(&signals(), NOW + 40));
    let (m, r) = proof(&e.reviewing(NOW + 40).unwrap());
    let mut chat = signals();
    chat.chatting = true;
    assert!(!e.advance(&chat, NOW + 41));
    assert_eq!(e.conscious().focus, Focus::Listening);
    assert!(e.assess(Some(&m), Some(&r), NOW + 42).is_none());
    let other = BrainExecutive::load_or_init_at(dir.path().join("other.json"), NOW + 45);
    assert!(other.snapshot().continuity.work.is_none());
    let e = BrainExecutive::load_or_init_at(path.clone(), NOW + 50);
    assert_eq!(e.active_intention().kind, I::PrivateExplore);
    assert_eq!(e.snapshot().continuity.work.unwrap().stage, Stage::Paused);
    assert!(!e.advance(&signals(), NOW + 75));
    assert!(e.advance(&signals(), NOW + 170));
    let current = e.reviewing(NOW + 170).unwrap();
    assert!(!current.accepts(&m, &r, NOW + 170));
    let (m, r) = proof(&current);
    let episode = e.assess(Some(&m), Some(&r), NOW + 171).unwrap();
    assert_eq!(episode.activity.stage, Stage::Completed);
    assert_eq!(episode.outcome, r.note);
    assert!(e.assess(Some(&m), Some(&r), NOW + 172).is_none());
    let e = BrainExecutive::load_or_init_at(path.clone(), NOW + 180);
    assert_eq!(e.snapshot().continuity.history.len(), 1);
    assert!(e.snapshot().continuity.work.is_none());
    e.advance(&signals(), NOW + 180);
    assert_eq!(e.conscious().focus, Focus::Curious);
    assert_eq!(e.conscious().cause.as_deref(), Some("深海发光"));
    e.advance(&signals(), NOW + 2000);
    assert_eq!(e.conscious().feeling, None);
    e.reset().unwrap();
    assert!(BrainExecutive::load_or_init_at(path, NOW + 2010)
        .snapshot()
        .continuity
        .history
        .is_empty());
}

#[test]
fn no_evidence_no_reward_no_unbounded_retry_over_a_full_day() {
    let mut state = Continuity::default();
    state.plan(
        &CommittedIntention {
            kind: I::PrivateExplore,
            topic: Some("深海发光".into()),
            ..Default::default()
        },
        NOW,
    );
    let mut wakes = 0;
    for t in (0..86400).step_by(10) {
        if state.advance(NOW + t, None, true) {
            wakes += 1;
            let (m, mut r) = proof(state.work.as_ref().unwrap());
            r.quote = "原文里没有这句话".into();
            assert!(state.assess(Some(&m), Some(&r), NOW + t).is_none());
        }
    }
    assert_eq!(wakes, 2);
    assert_eq!(state.history.len(), 1);
    assert_eq!(state.history[0].activity.stage, Stage::Failed);
    assert!(state.history[0].source.is_none());
    assert!(state.work.is_none());
    assert!(state.feeling(NOW + 86399).is_none());
}

#[test]
fn expiry_and_rest_do_not_manufacture_completed_activities() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agenda.json");
    let mut old = PersonalAgenda::default();
    old.add_block(
        AgendaKind::Explore,
        "深海发光",
        "好奇",
        None,
        NOW,
        2,
        30,
        false,
    )
    .unwrap();
    old.save(&path).unwrap();
    let e = BrainExecutive::load_or_init_at(path.clone(), NOW + 1);
    assert_eq!(e.snapshot().open_agenda.len(), 1);
    let endo = EndocrineState::default();
    assert!(e
        .evaluate_system1_tick(&endo, None, false, NOW + 120)
        .wake_system2
        .is_some());
    let e = BrainExecutive::load_or_init_at(path.clone(), NOW + 121);
    for dt in (130..1000).step_by(10) {
        assert!(e
            .evaluate_system1_tick(&endo, None, false, NOW + dt)
            .wake_system2
            .is_none());
    }
    explore(&e, NOW + 1020);
    let id = e.snapshot().open_agenda[0].id.clone();
    e.commit_system2_decision(
        Some(I::PrivateExplore),
        "继续",
        None,
        &[AgendaUpdate {
            action: AgendaAction::Complete,
            id,
            kind: None,
            title: String::new(),
            rationale: String::new(),
            topic: None,
            delay_mins: None,
            duration_mins: None,
        }],
        None,
        &endo,
        NOW + 1030,
    );
    assert_eq!(e.snapshot().open_agenda.len(), 1);
    let mut s = signals();
    s.resting = true;
    assert!(!e.advance(&s, NOW + 1040));
    assert_eq!(e.conscious().focus, Focus::Rest);
    assert!(!e.advance(&s, NOW + 24000));
    assert_eq!(
        e.snapshot().continuity.history[0].activity.stage,
        Stage::Abandoned
    );
    assert_eq!(
        PersonalAgenda::load(&path).blocks[0].status,
        super::agenda::AgendaStatus::Abandoned
    );
    let after = BrainExecutive::load_or_init_at(path, NOW + 25000);
    assert_eq!(after.active_intention().kind, I::QuietPresence);
}

#[test]
fn no_duplicate_wakes_on_return_or_timeout_and_bounded_history() {
    let mut c = Continuity::default();
    assert!(!c.observe_presence(false, NOW));
    assert!(c.observe_presence(true, NOW + 301));
    assert!(!c.observe_presence(true, NOW + 302));
    for i in 0..24 {
        let t = NOW + i * 3600;
        c.plan(
            &CommittedIntention {
                kind: I::ReflectAndJournal,
                topic: Some(format!("关注的问题{i}")),
                ..Default::default()
            },
            t,
        );
        assert!(!c.advance(t, None, true));
        assert!(!c.advance(t + 30, None, false));
        assert!(c.advance(t + 40, None, true));
        assert!(!c.advance(t + 41, None, true));
        assert!(c.advance(t + 190, None, true));
        assert!(!c.advance(t + 340, None, true));
        assert!(c.work.is_none());
        assert!(c.history.len() <= 12);
    }
    assert_eq!(c.history.len(), 12);
}

#[test]
fn real_turn_appraisal_decays_and_a_constructive_turn_can_resolve_it() {
    let mut c = Continuity::default();
    let mut a = crate::psychology::appraisal::Appraisal {
        threat: 0.9,
        significance: 0.9,
        ..Default::default()
    };
    c.appraise(&a, NOW);
    assert_eq!(c.feeling(NOW).unwrap().0, "uncertain");
    assert!(c.feeling(NOW + 600).unwrap().2 < c.feeling(NOW).unwrap().2);
    a.threat = 0.0;
    a.control = 0.9;
    a.fairness = 0.9;
    c.appraise(&a, NOW + 660);
    assert_eq!(c.feeling(NOW + 660).unwrap().0, "settled");
    assert!(c.feeling(NOW + 2460).is_none());
}

#[test]
fn completed_note_is_an_experience_not_a_permanent_pose() {
    use super::own_life::{LifeEventKind, OwnLifeEngine};
    let life = OwnLifeEngine::in_memory("test");
    assert!(life.reading_material(&["深海".into()], NOW).is_none());
    life.record_discovery(LifeEventKind::Reading, "深海", "一些鱼会发光", vec![], NOW);
    assert!(life.reading_material(&["深海".into()], NOW).is_some());
    assert!(life.reading_material(&["音乐".into()], NOW).is_none());
    life.record_finished(
        LifeEventKind::ThoughtSpark,
        "深海",
        "我在想发光也可能招来天敌",
        NOW + 20,
    );
    let view = Continuity::default().project(
        &Default::default(),
        I::QuietPresence,
        &Signals {
            chatting: true,
            ..signals()
        },
        NOW + 30,
    );
    let prompt = life.format_with_state("zh", NOW + 30, Some(&view)).unwrap();
    assert!(prompt.contains("listening") && prompt.contains("招来天敌"));
    assert!(!prompt.contains("此刻状态"));
}
