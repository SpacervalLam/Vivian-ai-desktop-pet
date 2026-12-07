//! 待办与定时任务管理命令 - 供专属 UI 窗口调用

use std::sync::Arc;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, State};

use crate::state::AppState;
use crate::tools::builtin::todo_tools;

/// 列出待办事项
#[tauri::command]
pub fn list_todos(include_completed: Option<bool>) -> Result<Value, String> {
    let include = include_completed.unwrap_or(false);
    let items = todo_tools::list_todo_items(include, None);
    Ok(json!({ "items": items, "total": items.len() }))
}

/// 添加待办（含 Scheduler 联动）
#[tauri::command]
pub fn add_todo_item(
    title: String,
    description: Option<String>,
    priority: Option<u32>,
    due_date: Option<String>,
    event_time: Option<String>,
    agreement: Option<crate::memory::ongoing_tasks::AgreementRef>,
) -> Result<Value, String> {
    let item = todo_tools::add_todo_item_with_agreement(
        &title,
        description.as_deref().unwrap_or(""),
        priority.unwrap_or(1),
        due_date.as_deref(),
        event_time.as_deref(),
        // UI 窗口手动操作无角色归属，不弹 toast
        "",
        agreement,
    )?;
    Ok(json!({ "item": item }))
}

/// 更新待办（含 Scheduler 联动）
///
/// `due_date` / `event_time`: None=不修改，Some("")=清除，Some("value")=设置
#[tauri::command]
pub fn update_todo_item(
    id: String,
    title: Option<String>,
    description: Option<String>,
    priority: Option<u32>,
    due_date: Option<String>,
    event_time: Option<String>,
) -> Result<Value, String> {
    let item = todo_tools::update_todo_item(
        &id,
        title.as_deref(),
        description.as_deref(),
        priority,
        due_date.as_deref(),
        event_time.as_deref(),
        // UI 窗口手动操作无角色归属，不弹 toast
        "",
    )?;
    Ok(json!({ "item": item }))
}

/// 标记待办完成
#[tauri::command]
pub fn complete_todo_item(id: String) -> Result<Value, String> {
    let item = todo_tools::complete_todo_item(&id, "")?;
    Ok(json!({ "item": item }))
}

/// 删除待办
#[tauri::command]
pub fn delete_todo_item(id: String) -> Result<bool, String> {
    if todo_tools::delete_todo_item(&id, "") {
        Ok(true)
    } else {
        Err("待办不存在".to_string())
    }
}

/// 列出所有定时任务
#[tauri::command]
pub fn list_scheduled_tasks(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let tasks = state.scheduler.list_tasks();
    Ok(json!({ "tasks": tasks, "total": tasks.len() }))
}

/// 添加定时提醒（手动创建，非待办联动）
#[tauri::command]
pub fn add_scheduled_reminder(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    message: String,
    scheduled_time: f64,
    repeat_interval: Option<u64>,
    daily_start: Option<String>,
    important: Option<bool>,
    advance_minutes: Option<u32>,
) -> Result<Value, String> {
    let message = message.trim().to_string();
    let advance = advance_minutes.unwrap_or(0);
    let fire_at = scheduled_time - f64::from(advance) * 60.0;
    use crate::brain::scheduler::{
        now_ts_public, Priority, ScheduledTask, MAX_ADVANCE_MINUTES, MAX_REMINDER_MESSAGE_CHARS,
        MIN_REPEAT_INTERVAL_SECS,
    };
    let now = now_ts_public();
    if message.is_empty()
        || message.chars().count() > MAX_REMINDER_MESSAGE_CHARS
        || advance > MAX_ADVANCE_MINUTES
        || repeat_interval.is_some_and(|interval| interval < MIN_REPEAT_INTERVAL_SECS)
        || (daily_start.is_some() && repeat_interval.is_some())
    {
        return Err("请填写有效事项和重复方式。提前量不超过 60 分钟，重复间隔至少 60 秒。".into());
    }
    if daily_start.is_none() && (!fire_at.is_finite() || fire_at <= now) {
        return Err("请填写有效事项和未来的提醒时间；提前量不超过 60 分钟，重复间隔至少 60 秒。".into());
    }
    let mut task = match daily_start {
        Some(start) => ScheduledTask::new_daily_reminder(&message, &start, advance, now)?,
        None => ScheduledTask::new_reminder(&message, fire_at),
    };
    task.repeat_interval = repeat_interval;
    task.advance_minutes = advance;
    if important.unwrap_or(false) { task.priority = Priority::Urgent; }
    let event_time = task.scheduled_time + f64::from(advance) * 60.0;
    let daily_local_time = task.daily_local_time;
    let id = state.scheduler.insert_reminder_checked(task)?;
    // 手动 UI 创建的任务无角色归属（char_id 为空），前端据此不弹 toast
    let character_id = state
        .scheduler
        .get_task(&id)
        .map(|t| t.char_id.clone())
        .unwrap_or_default();
    let _ = app.emit(
        "scheduler:changed",
        json!({
            "action": "added",
            "task": {
                "id": id,
                "task_type": "reminder",
                "scheduled_time": event_time,
                "message": message,
                "repeat_interval": repeat_interval,
                "daily_local_time": daily_local_time,
            },
            "character_id": character_id,
            "source": "manual",
        }),
    );
    Ok(json!({ "id": id }))
}

/// 取消定时任务
#[tauri::command]
pub fn cancel_scheduled_task(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<bool, String> {
    let ok = state.scheduler.cancel_task(&id);
    if ok {
        // 归属取任务自身 char_id（角色创建的提醒取消时弹回该角色）
        let character_id = state
            .scheduler
            .get_task(&id)
            .map(|t| t.char_id.clone())
            .unwrap_or_default();
        let _ = app.emit(
            "scheduler:changed",
            json!({
                "action": "cancelled",
                "task": { "id": id },
                "character_id": character_id,
            }),
        );
    }
    Ok(ok)
}

/// 暂停定时任务
#[tauri::command]
pub fn pause_scheduled_task(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<bool, String> {
    let ok = state.scheduler.pause_task(&id);
    if ok {
        let character_id = state
            .scheduler
            .get_task(&id)
            .map(|t| t.char_id.clone())
            .unwrap_or_default();
        let _ = app.emit(
            "scheduler:changed",
            json!({
                "action": "paused",
                "task": { "id": id },
                "character_id": character_id,
            }),
        );
    }
    Ok(ok)
}

/// 恢复定时任务
#[tauri::command]
pub fn resume_scheduled_task(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<bool, String> {
    let ok = state.scheduler.resume_task(&id);
    if ok {
        let character_id = state
            .scheduler
            .get_task(&id)
            .map(|t| t.char_id.clone())
            .unwrap_or_default();
        let _ = app.emit(
            "scheduler:changed",
            json!({
                "action": "resumed",
                "task": { "id": id },
                "character_id": character_id,
            }),
        );
    }
    Ok(ok)
}

/// An acknowledgement means accepted by a presentation surface, not read by the user.
#[tauri::command]
pub fn acknowledge_reminder_delivery(delivery_id: String, state: State<'_, Arc<AppState>>) -> bool {
    state.scheduler.acknowledge_reminder_delivery(&delivery_id)
}

#[tauri::command]
pub fn acknowledge_reminder_deliveries(delivery_ids: Vec<String>, state: State<'_, Arc<AppState>>) -> Vec<String> {
    delivery_ids.into_iter()
        .filter(|id| state.scheduler.acknowledge_reminder_delivery(id))
        .collect()
}

#[tauri::command]
pub fn pending_reminder_notices(state: State<'_, Arc<AppState>>) -> Vec<crate::brain::reminder_delivery::ReminderNotice> {
    state.scheduler.pending_reminder_notices()
}

#[tauri::command]
pub fn acknowledge_reminder_notice(app: AppHandle, state: State<'_, Arc<AppState>>, notice_id: String, snooze: bool) -> Result<Option<String>, String> {
    let result = state.scheduler.acknowledge_reminder_notice(&notice_id, snooze)?;
    let _ = app.emit("reminder:changed", json!({"notice_id":notice_id}));
    let _ = app.emit("scheduler:changed", json!({"action":"notice_acknowledged","source":"manual"}));
    Ok(result)
}
