//! 定时器统一入口：把所有到期项转成收件箱事件，再由同一处消费。
//!
//! 覆盖两类自治定时器：
//! - 自主唤醒（`schedule_wakeup` 的一次性承诺）
//! - 工作值守（`schedule_repeat` 的周期唤醒）
//!
//! 用户面向的提醒/待办仍由 `Scheduler` 自己持久化与执行，它已经有独立的状态机
//! 和前端面板；这里只接管「到点唤醒一次角色」这类自治调度。
//! 所有消息走 `MessageKind::Timer`，因此具备与用户消息相同的持久化、去重和重试语义。

use tauri::Manager;

use super::work_loops::{global_work_loops, now_secs, wake_text, WorkLoopDispatch};
use crate::mind::inbox::{InboxMessage, MessageKind, MessageState};
use crate::state::AppState;

/// 扫描间隔：到期判断只比较时间戳，静默成本为零。
const TICK_SECS: u64 = 5;

const WAKEUP_CHANNEL: &str = "wakeup";
const WORK_LOOP_CHANNEL: &str = "work_loop";
const WAKEUP_EVENT_PREFIX: &str = "timer:wakeup:";
const WORK_LOOP_EVENT_PREFIX: &str = "timer:work_loop:";

/// 同一 promise 用同一条收件箱事件表示，重复到期只重新武装。
fn wakeup_event_id(wakeup_id: &str) -> String {
    format!("{WAKEUP_EVENT_PREFIX}{wakeup_id}")
}

/// 每个值守轮次是独立事件：同一循环的不同 next_run_at 不互相吞并。
fn work_loop_event_id(loop_id: &str, run_at: i64) -> String {
    format!("{WORK_LOOP_EVENT_PREFIX}{loop_id}:{run_at}")
}

fn work_loop_occurrence(event_id: &str) -> Option<(&str, i64)> {
    let rest = event_id.strip_prefix(WORK_LOOP_EVENT_PREFIX)?;
    let (loop_id, run_at) = rest.rsplit_once(':')?;
    Some((loop_id, run_at.parse().ok()?))
}

pub fn spawn(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(TICK_SECS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            pump(&app).await;
        }
    });
}

async fn pump(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<std::sync::Arc<AppState>>() else { return; };
    enqueue_work_loops(&state);
    let char_ids: Vec<String> = state.characters.read().keys().cloned().collect();
    for char_id in char_ids {
        let Ok(instance) = state.get_character(Some(&char_id)) else { continue; };
        enqueue_wakeup(&instance.brain, &char_id);
        consume(app, &state, &instance).await;
    }
}

/// 到期唤醒 → 收件箱事件（同一 promise 只投递一次）。
fn enqueue_wakeup(brain: &crate::brain::Brain, char_id: &str) {
    let now = now_secs() as f64;
    let scheduler = crate::proactive::wakeup::get_scheduler(char_id);
    let Some(due) = scheduler.next_due(now) else { return; };
    let id = wakeup_event_id(&due.id);
    if matches!(
        brain.mind.inbox.get(&id).map(|m| m.state),
        Some(MessageState::Interrupted) | Some(MessageState::Completed)
    ) {
        // 上次未兑现（安静期/生成失败）又被重新调度时，重新武装同一条事件。
        let _ = brain.mind.inbox.rearm(&id, now as i64);
        return;
    }
    let message = InboxMessage::new(
        id,
        "scheduler".into(),
        char_id.to_string(),
        "wakeup".into(),
        String::new(),
        MessageKind::Timer,
        due.purpose.clone(),
        now as i64,
    );
    if let Err(error) = brain.mind.inbox.receive(message) {
        tracing::warn!(character = char_id, "唤醒事件入队失败: {error}");
    }
}

/// 到期工作值守 → 收件箱事件（按本轮 next_run_at 生成唯一 ID）。
fn enqueue_work_loops(state: &std::sync::Arc<AppState>) {
    let now = now_secs();
    let store = global_work_loops();
    for loop_ in store.due(now) {
        let Some(session) = crate::commands::coding_agent::CODING_AGENT.get_session(&loop_.session_id) else {
            store.dispatch_occurrence(&loop_.id, loop_.next_run_at, now, |_| {
                WorkLoopDispatch::SessionMissing
            });
            continue;
        };
        let char_id = if session.char_id.is_empty() { crate::character_packages::default_character_id() } else { session.char_id.clone() };
        let Ok(instance) = state.get_character(Some(&char_id)) else { continue; };
        let id = work_loop_event_id(&loop_.id, loop_.next_run_at);
        if let Some(existing) = instance.brain.mind.inbox.get(&id) {
            if existing.state == MessageState::Interrupted && existing.not_before <= now {
                let _ = instance.brain.mind.inbox.rearm(&id, now);
            }
            continue;
        }
        let message = InboxMessage::new(
            id,
            "scheduler".into(),
            char_id,
            "work_loop".into(),
            loop_.session_id.clone(),
            MessageKind::Timer,
            wake_text(&loop_),
            now,
        );
        if let Err(error) = instance.brain.mind.inbox.receive(message) {
            tracing::warn!("值守事件入队失败: {error}");
        }
    }
}

/// 消费该角色的 Timer 事件。
async fn consume(
    app: &tauri::AppHandle,
    state: &std::sync::Arc<AppState>,
    instance: &crate::state::CharacterInstance,
) {
    let now = chrono::Utc::now().timestamp();
    let due: Vec<_> = instance
        .brain
        .mind
        .inbox
        .pending(MessageKind::Timer)
        .into_iter()
        .filter(|message| message.not_before <= now)
        .collect();
    for message in due {
        if !matches!(instance.brain.mind.inbox.claim(&message.id, now), Ok(true)) {
            continue;
        }
        let handled = match message.channel.as_str() {
            WAKEUP_CHANNEL => {
                instance.brain.proactive.fire_due_wakeup(now as f64);
                true
            }
            WORK_LOOP_CHANNEL => match work_loop_occurrence(&message.id) {
                Some((loop_id, run_at)) => dispatch_work_loop(app, state, loop_id, run_at),
                None => {
                    tracing::warn!(event = %message.id, "值守事件缺少轮次标识");
                    true
                }
            },
            _ => true,
        };
        if handled {
            let _ = instance
                .brain
                .mind
                .inbox
                .settle(&message.id, MessageState::Completed, None);
        } else if let Err(error) = instance
            .brain
            .mind
            .inbox
            .defer(&message.id, now, true, "timer dispatch failed")
        {
            tracing::warn!("Timer 重试推迟失败: {error}");
        }
    }
}

/// 派发当前轮次；暂时失败时重试原收件箱事件。
fn dispatch_work_loop(
    app: &tauri::AppHandle,
    state: &std::sync::Arc<AppState>,
    loop_id: &str,
    scheduled_at: i64,
) -> bool {
    let agent = &crate::commands::coding_agent::CODING_AGENT;
    let router = state.model_router.read().clone();
    let tool_system = state.tool_system.clone();
    let max_rounds = state.config.read().get_all().tools.max_coding_rounds as usize;
    global_work_loops().dispatch_occurrence(loop_id, scheduled_at, now_secs(), |loop_| {
        if agent.get_session(&loop_.session_id).is_none() {
            return WorkLoopDispatch::SessionMissing;
        }
        let Some(router) = router else { return WorkLoopDispatch::Retry; };
        match agent.send_message(
            app.clone(),
            loop_.session_id.clone(),
            router,
            tool_system,
            wake_text(loop_),
            Vec::new(),
            Vec::new(),
            max_rounds,
            false,
            false,
        ) {
            Ok(()) => WorkLoopDispatch::Dispatched,
            Err(error) => {
                tracing::debug!(loop_id, %error, "Work loop dispatch will retry");
                WorkLoopDispatch::Retry
            }
        }
    })
}
