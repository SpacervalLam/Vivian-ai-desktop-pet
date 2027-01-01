//! One native cognition actor per character. Webviews present speech; they do not
//! own the character's lifetime, private state, or self-scheduled next thought.
use crate::{presence::PresenceState, proactive::TickContext, state::AppState};
use parking_lot::Mutex;
use serde::Serialize;
use std::{
    sync::{Arc, LazyLock, Weak},
    time::{Duration, Instant},
};
use tauri::Emitter;

#[derive(Default, Serialize)]
struct ActorStatus {
    heartbeat_at: i64,
    private_tick_at: i64,
    pulses: u64,
    restarts: u64,
    phase: String,
}
static ACTORS: LazyLock<Mutex<super::resident_tasks::ResidentTasks<Arc<Mutex<ActorStatus>>>>> =
    LazyLock::new(Default::default);

/// Called by Scheduler's native heartbeat. A still-running actor is never replaced.
pub(crate) fn ensure_started(app: &tauri::AppHandle, state: &Arc<AppState>) {
    if crate::utils::cancel_token::cancel_token().is_cancelled() {
        return;
    }
    let ids: Vec<String> = state.characters.read().keys().cloned().collect();
    let mut actors = ACTORS.lock();
    actors.retain(&ids);
    for id in ids {
        actors.ensure(
            &id,
            |previous| {
                previous
                    .map(|status| {
                        status.lock().restarts += 1;
                        tracing::warn!(character=%id, "常驻认知任务已退出，重新启动");
                        status
                    })
                    .unwrap_or_else(|| Arc::new(Mutex::new(ActorStatus::default())))
            },
            |status| tokio::spawn(run(app.clone(), Arc::downgrade(state), id.clone(), status)),
        );
    }
}

pub(crate) fn status(id: &str) -> serde_json::Value {
    let actors = ACTORS.lock();
    actors
        .get(id)
        .map(|actor| {
            serde_json::json!({
                "running": !actor.task.is_finished(), "state": *actor.state.lock(),
                "owner": "native", "private_tick_seconds": 10,
            })
        })
        .unwrap_or_else(|| serde_json::json!({"running":false,"owner":"native"}))
}

struct PeerJob(Option<tokio::task::JoinHandle<()>>);
impl Drop for PeerJob {
    fn drop(&mut self) {
        if let Some(job) = &self.0 {
            job.abort();
        }
    }
}

async fn run(
    app: tauri::AppHandle,
    state: Weak<AppState>,
    id: String,
    status: Arc<Mutex<ActorStatus>>,
) {
    let cancel = crate::utils::cancel_token::cancel_token();
    let mut identity = 0usize;
    let mut observations = super::resident_tasks::ResidentObservations::default();
    let mut last_pose = None;
    let mut last_pulse = Instant::now() - Duration::from_secs(10);
    let mut last_maintenance = Instant::now() - Duration::from_secs(60);
    let mut wake_requested = true;
    let mut peer_job = PeerJob(None);
    let mut inbox_job = PeerJob(None);
    let mut supervisor_job = PeerJob(None);
    loop {
        let Some(state) = state.upgrade() else {
            return;
        };
        if cancel.is_cancelled() {
            return;
        }
        let instance = state.get_character(Some(&id)).ok();
        let wake = instance
            .as_ref()
            .map(|instance| instance.brain.mind.cognition_wake.clone());
        let now = chrono::Utc::now().timestamp();
        status.lock().heartbeat_at = now;
        let enabled = state.initialized.load(std::sync::atomic::Ordering::Acquire)
            && !state.is_factory_reset_in_progress()
            && !state.is_rebuild_in_progress();
        if let Some(instance) = instance.filter(|instance| enabled && *instance.online.read()) {
            let brain = &instance.brain;
            let current = Arc::as_ptr(&brain.cognitive_tick) as usize;
            if current != identity {
                if let Some(job) = inbox_job.0.take() {
                    job.abort();
                }
                if let Some(job) = peer_job.0.take() {
                    job.abort();
                }
                if let Some(job) = supervisor_job.0.take() {
                    job.abort();
                }
                identity = current;
                observations = Default::default();
                last_pose = None;
                if let Err(error) = brain.mind.inbox.interrupt_peer_processing() {
                    tracing::warn!("收件工作恢复失败: {error}");
                }
                // Reinitialize creates new instances: never keep reasoning with an old Brain.
                if brain.config.proactive.enabled {
                    brain.start_proactive();
                }
                // Preserve a restored continuation; cold-start evaluation is not new evidence.
                if !brain
                    .mind
                    .conversation_opportunities
                    .read()
                    .threads
                    .continuation
                    .has_pending()
                {
                    brain
                        .mind
                        .thought_refresh_requested
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                wake_requested = true;
            }
            if wake_requested || last_pulse.elapsed() >= Duration::from_secs(10) {
                wake_requested = false;
                last_pulse = Instant::now();
                match brain.mind.personal.review_due(now) {
                    Ok(true) => {
                        brain
                            .mind
                            .thought_refresh_requested
                            .store(true, std::sync::atomic::Ordering::Release);
                    }
                    Err(error) => tracing::warn!(character=%id,"事务跟进状态保存失败: {error}"),
                    _ => {}
                }
                let active_user = state.session_coordinator.any_user_turn_active();
                let talking_to_me = state.session_coordinator.has_pending_user(&id)
                    || matches!(
                        state.session_coordinator.current_turn_kind(&id),
                        Some(crate::utils::session_coordinator::TurnKind::UserChat)
                    );
                let quiet = crate::companion_runtime::quiet_reason(&state).is_some();
                let maintenance_due = last_maintenance.elapsed() >= Duration::from_secs(60);
                // 保持 Borbély Process S 生理休息态与 Presence::Rest 同步
                brain
                    .psychology
                    .set_resting(brain.presence.current() == PresenceState::Rest);
                let brain_intention = brain.mind.executive.active_intention().kind;
                let brain_owns_solitude = matches!(
                    brain_intention,
                    crate::mind::BrainIntentionKind::RestAndRecover
                        | crate::mind::BrainIntentionKind::PrivateExplore
                        | crate::mind::BrainIntentionKind::ReflectAndJournal
                );
                if maintenance_due
                    && !quiet
                    && !brain_owns_solitude
                    && brain.config.proactive.enabled
                    && brain.proactive.is_running()
                    && !state.session_coordinator.has_pending_user(&id)
                    && state.session_coordinator.current_turn_kind(&id).is_none()
                {
                    if let Ok(_guard) = instance.think_lock.try_lock() {
                        if let Some(event) = brain.presence.reconsider_presence(
                            &brain.psychology.needs(),
                            brain.psychology.compute_mood().fatigue,
                            brain.psychology.emotion().loneliness,
                            &Default::default(),
                        ) {
                            if event.to == "offline" {
                                state.leader_coordinator.resign(&id);
                            }
                            crate::presence_delivery::publish_presence(&app, &instance, &event);
                            state.notify_residency();
                        }
                    }
                }
                let presence = brain.presence.current();
                let idle = crate::utils::get_system_idle_seconds().unwrap_or(3600.0);
                let away_threshold = brain.proactive.away_threshold_seconds() as f64;
                let user_present_now = idle <= away_threshold;
                // 无头常驻模式下同步 WorldState 在场状态，并把回归那一拍的真实离开时长透传给 TickContext
                if !user_present_now {
                    brain.world_state.mark_user_away();
                } else if idle < 60.0 {
                    let _ = brain.world_state.mark_user_present();
                }
                let effective_away_secs = observations.observe_idle(user_present_now, idle);
                brain
                    .world_provider
                    .set_user_presence(brain.world_state.user_entity_snapshot());
                let cur_window = state
                    .world_provider
                    .environment
                    .external_foreground()
                    .map(|window| window.title)
                    .unwrap_or_default();
                let window_changed = observations.window_changed(&cur_window);
                let self_snap = brain.self_state.snapshot();
                let context = TickContext {
                    now: now as f64,
                    idle_seconds: idle,
                    user_present: user_present_now,
                    character_presence: presence,
                    user_contact_blocked: state
                        .world_provider
                        .environment
                        .contact_suppressed(now as f64),
                    is_user_chatting: talking_to_me,
                    away_seconds: effective_away_secs,
                    is_speaking_leader: false,
                    lay_low: quiet
                        || active_user
                        || self_snap.should_lay_low()
                        || !brain.proactive.is_running()
                        || !brain.config.proactive.enabled,
                    active_window: cur_window,
                    window_changed,
                    ..Default::default()
                };
                brain.proactive.update_companions_snapshot(
                    crate::proactive::arbitration::online_companions(&state, &id, context.now),
                );
                brain.mind.log_contended_locks(context.now);
                super::interaction_runtime::ingest(brain);
                if super::work_supervisor::has_due_work(&id, now)
                    && supervisor_job.0.as_ref().is_none_or(|job| job.is_finished())
                {
                    supervisor_job.0 = Some(tokio::spawn(
                        super::work_supervisor::supervise_character_work(
                            app.clone(),
                            state.clone(),
                            id.clone(),
                        ),
                    ));
                }
                brain.cognitive_tick.run_background(brain, &context);
                if let Some(event) = brain.cognitive_tick.take_presence_event() {
                    if brain.presence.current().as_str() == event.to {
                        crate::presence_delivery::publish_presence(&app, &instance, &event);
                        state.notify_residency();
                    }
                }
                // Webviews only need a posture cue. Do not broadcast topics, memories or model output.
                let view = brain.mind.executive.conscious();
                if last_pose
                    .is_none_or(|(revision, at)| revision != view.revision || now - at >= 20)
                {
                    if app
                        .emit(
                            "pet:focus",
                            serde_json::json!({"character_id":&id,"focus":view.focus,
                        "revision":view.revision,"since":view.since}),
                        )
                        .is_ok()
                    {
                        last_pose = Some((view.revision, now));
                    }
                }
                if maintenance_due {
                    last_maintenance = Instant::now();
                    brain.check_memory_maintenance();
                }
                {
                    let mut status = status.lock();
                    status.private_tick_at = now;
                    status.pulses += 1;
                    status.phase = if brain
                        .mind
                        .thought_refresh_in_flight
                        .load(std::sync::atomic::Ordering::Acquire)
                    {
                        "thinking"
                    } else if presence == PresenceState::Rest {
                        "resting"
                    } else {
                        "waiting"
                    }
                    .into();
                }
                let can_dispatch = !context.lay_low
                    && brain.presence.current() == PresenceState::Online
                    && !matches!(
                        view.focus,
                        crate::mind::continuity::Focus::Rest
                            | crate::mind::continuity::Focus::Reading
                            | crate::mind::continuity::Focus::Reflecting
                    );
                if can_dispatch && peer_job.0.as_ref().is_none_or(|job| job.is_finished()) {
                    let brain = brain.clone();
                    let state = state.clone();
                    let app = app.clone();
                    let id = id.clone();
                    peer_job.0 = Some(tokio::spawn(async move {
                        brain
                            .proactive
                            .fire_character_peer_opportunity(&context, context.now);
                        if !state.get_character(Some(&id)).is_ok_and(|current| {
                            Arc::ptr_eq(&current.brain.cognitive_tick, &brain.cognitive_tick)
                        }) {
                            return;
                        }
                        let messages = brain.proactive.drain_peer_messages();
                        crate::proactive::peer_delivery::deliver_cross_character_messages(
                            &app, &state, &id, messages,
                        )
                        .await;
                    }));
                }
                if can_dispatch && inbox_job.0.as_ref().is_none_or(|job| job.is_finished()) {
                    inbox_job.0 = Some(tokio::spawn(super::interaction_runtime::process_peer(
                        app.clone(),
                        state.clone(),
                        id.clone(),
                    )));
                }
            }
        } else {
            status.lock().phase = "offline".into();
        }
        // Notify wakes a character promptly; the one-second delay coalesces event bursts.
        // A completed synthesis only wakes delivery; it does not set refresh_requested.
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(1)) => {},
            _ = async { match wake { Some(wake) => wake.notified().await, None => std::future::pending::<()>().await } } => {
                wake_requested = true;
                tokio::select! { _ = cancel.cancelled() => return, _ = tokio::time::sleep(Duration::from_secs(1)) => {} }
            },
        }
    }
}
