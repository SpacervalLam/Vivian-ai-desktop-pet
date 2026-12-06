//! 定时任务工具 - schedule_reminder / manage_scheduled
//!
//! 让 LLM 能管理定时任务：
//! - 定时提醒（Reminder）：到时发系统通知 + 对话气泡
//! - 任务管理（Manage）：列出/取消/暂停/恢复已创建的定时任务
//!
//! 时间参数支持两种格式：
//! - ISO 8601 日期时间：`2024-01-15T10:30:00`
//! - ISO 8601 持续时间：`PT2M`（2分钟后）、`PT2H30M`、`P1DT2H`、`PT30S`

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::brain::scheduler::{
    next_interval_time, now_ts_public, parse_time_spec, Priority, ScheduledTask, Scheduler, TaskType,
};
use crate::tools::types::{
    PermissionResult, Tool, ToolCategory, ToolResult, ToolUseContext, ValidationResult,
    ToolRiskTier,
};

/// 获取全局 Scheduler（由 state.rs::initialize 注入到 todo_tools，这里复用）
fn get_scheduler() -> Option<std::sync::Arc<Scheduler>> {
    crate::tools::builtin::todo_tools::get_scheduler()
}

/// 把 Priority 转为可读字符串
fn priority_str(p: Priority) -> &'static str {
    match p {
        Priority::Low => "low",
        Priority::Normal => "normal",
        Priority::High => "high",
        Priority::Urgent => "urgent",
    }
}

/// 解析 priority 参数（1-4 数字或 low/normal/high/urgent 字符串）
fn parse_priority(v: Option<&Value>) -> Priority {
    match v {
        Some(Value::Number(n)) => match n.as_u64() {
            Some(0) => Priority::Low,
            Some(1) => Priority::Normal,
            Some(2) => Priority::High,
            Some(3) => Priority::Urgent,
            _ => Priority::Normal,
        },
        Some(Value::String(s)) => match s.to_lowercase().as_str() {
            "low" => Priority::Low,
            "high" => Priority::High,
            "urgent" => Priority::Urgent,
            _ => Priority::Normal,
        },
        _ => Priority::Normal,
    }
}

/// 把 ScheduledTask 序列化为前端友好的 JSON
fn task_to_json(task: &crate::brain::scheduler::ScheduledTask) -> Value {
    json!({
        "id": task.id,
        "task_type": match task.task_type {
            TaskType::Reminder => "reminder",
            TaskType::ToolCall => "tool_call",
        },
        "scheduled_time": task.scheduled_time,
        "message": task.message,
        "tool_name": task.tool_name,
        "tool_arguments": task.tool_arguments,
        "repeat_interval": task.repeat_interval,
        "daily_local_time": task.daily_local_time,
        "status": format!("{:?}", task.status).to_lowercase(),
        "priority": priority_str(task.priority),
        "remaining_seconds": task.remaining_seconds(),
        "reminder_context": if task.task_type == TaskType::Reminder {
            Some(crate::brain::reminder_delivery::ReminderContext::new(task.scheduled_time, crate::brain::scheduler::now_ts_public(), &task.delivery))
        } else { None },
    })
}

/// emit scheduler:changed 事件
fn emit_scheduler_changed(action: &str, task_id: &str) {
    crate::tools::builtin::todo_tools::emit_scheduler_changed(action, task_id);
}

// ===== schedule_reminder 工具 =====

pub struct ScheduleReminderTool;

fn reminder_from_input(input: &Value, now: f64) -> Result<ScheduledTask, String> {
    let message = input.get("message").and_then(Value::as_str).map(str::trim)
        .filter(|message| !message.is_empty()).ok_or("message 是必填项")?;
    let interval = input.get("repeat_interval_seconds").filter(|value| !value.is_null());
    let time_spec = input.get("time_spec").filter(|value| !value.is_null());
    if let Some(daily) = input.get("daily_at").filter(|value| !value.is_null()) {
        if time_spec.is_some() || interval.is_some() {
            return Err("daily_at 不能与 time_spec 或 repeat_interval_seconds 同时使用。".into());
        }
        let start = daily.as_str().ok_or("daily_at 应为本地钟点字符串。")?;
        return ScheduledTask::new_daily_reminder(message, start, 0, now);
    }
    let time_spec = time_spec.and_then(Value::as_str).ok_or("请提供 time_spec 或 daily_at。")?;
    let mut fire_at = parse_time_spec(time_spec)?;
    let repeat_interval = interval.map(|value| {
        value.as_u64().filter(|&seconds| seconds >= crate::brain::scheduler::MIN_REPEAT_INTERVAL_SECS)
            .ok_or("repeat_interval_seconds 必须为至少 60 的整数。")
    }).transpose()?;
    if let Some(seconds) = repeat_interval {
        fire_at = next_interval_time(fire_at, seconds, now).ok_or("无法计算下次提醒时间。")?;
    }
    let mut task = ScheduledTask::new_reminder(message, fire_at);
    task.repeat_interval = repeat_interval;
    Ok(task)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_reminder_distinguishes_daily_and_fixed_interval() {
        let now = now_ts_public();
        let daily = reminder_from_input(&json!({"message":"Check in","daily_at":"09:00"}), now).unwrap();
        assert_eq!(daily.daily_local_time, chrono::NaiveTime::from_hms_opt(9, 0, 0));
        assert_eq!(daily.repeat_interval, None);
        assert!(daily.scheduled_time > now);

        let interval = reminder_from_input(&json!({
            "message":"Check in","time_spec":"2020-01-01T09:00","repeat_interval_seconds":86400
        }), now).unwrap();
        assert_eq!(interval.repeat_interval, Some(86400));
        assert_eq!(interval.daily_local_time, None);
        assert!(interval.scheduled_time > now);

        for input in [
            json!({"message":"Check in","daily_at":"09:00","time_spec":"PT2M"}),
            json!({"message":"Check in","daily_at":"09:00","repeat_interval_seconds":3600}),
            json!({"message":"Check in","time_spec":"PT2M","repeat_interval_seconds":0}),
            json!({"message":"Check in","daily_at":"25:00"}),
        ] {
            assert!(reminder_from_input(&input, now).is_err(), "{input}");
        }
    }
}

impl ScheduleReminderTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ScheduleReminderTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for ScheduleReminderTool {
    fn name(&self) -> &str {
        "schedule_reminder"
    }

    fn description(&self) -> &str {
        "Create a scheduled reminder. When the time arrives, Vivian will send a system desktop notification and proactively remind the user in the chat window.\n\n\
         Time format (time_spec parameter):\n\
         - ISO 8601 datetime: 2024-01-15T10:30:00\n\
         - ISO 8601 duration: PT2M (2 minutes later), PT2H30M (2 hours 30 minutes later), P1DT2H (1 day 2 hours later), PT30S (30 seconds later)\n\n\
         For a daily reminder at a local clock time, use daily_at (HH:MM, on this computer) and omit time_spec. For an elapsed interval, use time_spec and repeat_interval_seconds.\n\n\
         Examples:\n\
         - \"Remind me to drink water in 2 minutes\" -> time_spec=\"PT2M\", message=\"Time to drink water\"\n\
         - \"Remind me to check in at 9am every day\" -> daily_at=\"09:00\", message=\"Check-in time\""
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "创建定时提醒。当时间到达时，Vivian 会发送系统桌面通知并在聊天窗口主动提醒用户。\n\n\
         时间格式（time_spec 参数）：\n\
         - ISO 8601 日期时间：2024-01-15T10:30:00\n\
         - ISO 8601 持续时间：PT2M（2分钟后）、PT2H30M（2小时30分钟后）、P1DT2H（1天2小时后）、PT30S（30秒后）\n\n\
         每天按电脑本地钟点提醒时使用 daily_at（HH:MM），省略 time_spec。按固定间隔重复时使用 time_spec 和 repeat_interval_seconds（秒）。\n\n\
         示例：\n\
         - \"2分钟后提醒我喝水\" -> time_spec=\"PT2M\", message=\"该喝水了\"\n\
         - \"每天早上9点提醒我打卡\" -> daily_at=\"09:00\", message=\"打卡时间\"",
            "ja" => "スケジュールされたリマインダーを作成する。時間が来ると、Vivian はシステムデスクトップ通知を送信し、チャットウィンドウでユーザーに自発的にリマインドする。\n\n\
         時間形式（time_spec パラメータ）：\n\
         - ISO 8601 日時：2024-01-15T10:30:00\n\
         - ISO 8601 持続時間：PT2M（2分後）、PT2H30M（2時間30分後）、P1DT2H（1日2時間後）、PT30S（30秒後）\n\n\
         毎日同じローカル時刻に通知する場合は daily_at（HH:MM）を指定し、time_spec を省略する。固定間隔で繰り返す場合は time_spec と repeat_interval_seconds（秒単位）を指定する。\n\n\
         例：\n\
         - \"2分後に水を飲むようリマインド\" -> time_spec=\"PT2M\", message=\"水を飲む時間です\"\n\
         - \"毎朝9時にチェックインをリマインド\" -> daily_at=\"09:00\", message=\"チェックイン時間\"",
            _ => self.description(),
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "提醒我一下\n到时候叫我\n设个提醒",
            "en" => "remind me\nlet me know when it's time\nset a reminder",
            "ja" => "リマインドして\nその時に知らせて\nreminderを設定",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "message": {"type": "string", "description": "Reminder message content"},
                "time_spec": {"type": "string", "description": "Trigger time: ISO 8601 datetime (2024-01-15T10:30:00) or duration (PT2M/PT2H30M/P1DT2H/PT30S)"},
                "daily_at": {"type": "string", "description": "Daily clock time on this computer (HH:MM). Use by itself as the schedule."},
                "repeat_interval_seconds": {"type": "integer", "minimum": 60, "description": "Fixed elapsed interval in seconds, used with time_spec"},
                "priority": {"type": "string", "description": "Priority: low/normal/high/urgent (default normal)", "enum": ["low", "normal", "high", "urgent"]}
            },
            "required": ["message"]
        })
    }

    fn parameters_schema_in(&self, lang: &str) -> Value {
        match lang {
            "zh" => json!({
                "type": "object",
                "properties": {
                    "message": {"type": "string", "description": "提醒消息内容"},
                    "time_spec": {"type": "string", "description": "触发时间：ISO 8601 日期时间（2024-01-15T10:30:00）或持续时间（PT2M/PT2H30M/P1DT2H/PT30S）"},
                    "daily_at": {"type": "string", "description": "每天提醒的电脑本地钟点（HH:MM）。单独作为时间参数使用。"},
                    "repeat_interval_seconds": {"type": "integer", "minimum": 60, "description": "固定重复间隔（秒），与 time_spec 一同使用"},
                    "priority": {"type": "string", "description": "优先级：low/normal/high/urgent（默认 normal）", "enum": ["low", "normal", "high", "urgent"]}
                },
                "required": ["message"]
            }),
            "ja" => json!({
                "type": "object",
                "properties": {
                    "message": {"type": "string", "description": "リマインダーメッセージ内容"},
                    "time_spec": {"type": "string", "description": "トリガー時間：ISO 8601 日時（2024-01-15T10:30:00）または持続時間（PT2M/PT2H30M/P1DT2H/PT30S）"},
                    "daily_at": {"type": "string", "description": "毎日通知する、このコンピューターのローカル時刻（HH:MM）。時刻指定にはこの項目だけを使用する。"},
                    "repeat_interval_seconds": {"type": "integer", "minimum": 60, "description": "固定の繰り返し間隔（秒単位）。time_spec と合わせて指定する。"},
                    "priority": {"type": "string", "description": "優先度：low/normal/high/urgent（デフォルト normal）", "enum": ["low", "normal", "high", "urgent"]}
                },
                "required": ["message"]
            }),
            _ => self.parameters_schema(),
        }
    }

    async fn validate_input(&self, input: &Value, _ctx: &ToolUseContext) -> ValidationResult {
        match reminder_from_input(input, now_ts_public()) {
            Ok(_) => ValidationResult::success(Some(input.clone())),
            Err(error) => ValidationResult::failure(&error, 2),
        }
    }

    async fn check_permissions(&self, _input: &Value, _ctx: &ToolUseContext) -> PermissionResult {
        PermissionResult::allow()
    }

    async fn call(&self, args: Value, ctx: &ToolUseContext) -> ToolResult {
        let scheduler = match get_scheduler() {
            Some(s) => s,
            None => {
                return ToolResult::standard_error(
                    "调度器未初始化",
                    Some("SchedulerNotInitialized"),
                    None,
                );
            }
        };

        let priority = parse_priority(args.get("priority"));
        let mut task = match reminder_from_input(&args, now_ts_public()) {
            Ok(task) => task,
            Err(error) => return ToolResult::standard_error(&error, Some("InvalidTimeSpec"), None),
        };
        task.priority = priority;
        task.char_id = ctx.char_id.clone();
        let details = json!({
            "id": task.id,
            "scheduled_time": task.scheduled_time,
            "repeat_interval": task.repeat_interval,
            "daily_local_time": task.daily_local_time,
            "priority": priority_str(priority),
        });
        let task_id = match scheduler.insert_reminder_checked(task) {
            Ok(id) => id,
            Err(error) => return ToolResult::standard_error(&error, Some("ReminderSaveFailed"), None),
        };
        emit_scheduler_changed("added", &task_id);
        ToolResult::standard_success("已创建定时提醒", Some(details))
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    /// 权限风险等级：写入本地文件 / 持久化数据
    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::FsWrite
    }

    fn should_defer(&self) -> bool {
        true
    }

    fn search_hint(&self) -> &str {
        "create scheduled reminder"
    }
}

// ===== manage_scheduled =====

pub struct ManageScheduledTool;

impl ManageScheduledTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ManageScheduledTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for ManageScheduledTool {
    fn name(&self) -> &str {
        "manage_scheduled"
    }

    fn description(&self) -> &str {
        "Manage scheduled tasks. action: list/cancel/pause/resume. list: list all tasks (optional include_completed, default false); cancel/pause/resume: pass id to operate on a single task."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "管理定时任务。action：list/cancel/pause/resume。list：列出所有任务（可选 include_completed，默认 false）；cancel/pause/resume：传入 id 操作单个任务。",
            "ja" => "スケジュールされたタスクを管理する。action：list/cancel/pause/resume。list：すべてのタスクを一覧表示（任意 include_completed、デフォルト false）；cancel/pause/resume：id を渡して単一タスクを操作。",
            _ => self.description(),
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "看看有什么提醒\n取消那个提醒\n改一下提醒时间",
            "en" => "what reminders do I have\ncancel that reminder\nchange the reminder time",
            "ja" => "リマインダー一覧\nあのリマインドを消して\n提醒を変更",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "cancel", "pause", "resume"], "description": "Management action"},
                "id": {"type": "string", "description": "Task ID (not required for list)"},
                "include_completed": {"type": "boolean", "description": "Whether to include completed/cancelled tasks (list only, default false)"}
            },
            "required": ["action"]
        })
    }

    fn parameters_schema_in(&self, lang: &str) -> Value {
        match lang {
            "zh" => json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "cancel", "pause", "resume"], "description": "管理操作"},
                    "id": {"type": "string", "description": "任务 ID（list 不需要）"},
                    "include_completed": {"type": "boolean", "description": "是否包含已完成/已取消的任务（仅 list，默认 false）"}
                },
                "required": ["action"]
            }),
            "ja" => json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "cancel", "pause", "resume"], "description": "管理アクション"},
                    "id": {"type": "string", "description": "タスク ID（list には不要）"},
                    "include_completed": {"type": "boolean", "description": "完了/キャンセル済みタスクを含めるか（list のみ、デフォルト false）"}
                },
                "required": ["action"]
            }),
            _ => self.parameters_schema(),
        }
    }

    async fn validate_input(&self, input: &Value, _ctx: &ToolUseContext) -> ValidationResult {
        let action = match input.get("action").and_then(|v| v.as_str()) {
            Some(a) if !a.is_empty() => a.to_string(),
            _ => return ValidationResult::failure("action 是必填项", 2),
        };
        if !matches!(action.as_str(), "list" | "cancel" | "pause" | "resume") {
            return ValidationResult::failure(
                "action 必须是 list/cancel/pause/resume 之一",
                2,
            );
        }
        // list 不需要 id；其他操作必须提供 id
        if action != "list" {
            match input.get("id").and_then(|v| v.as_str()) {
                Some(id) if !id.is_empty() => {}
                _ => return ValidationResult::failure("id 是必填项（list 除外）", 2),
            }
        }
        ValidationResult::success(Some(input.clone()))
    }

    async fn check_permissions(&self, input: &Value, _ctx: &ToolUseContext) -> PermissionResult {
        let action = input.get("action").and_then(|v| v.as_str()).unwrap_or("");
        if action == "cancel" {
            PermissionResult::ask("取消定时任务不可逆，需要用户确认")
        } else {
            PermissionResult::allow()
        }
    }

    async fn call(&self, args: Value, _ctx: &ToolUseContext) -> ToolResult {
        let scheduler = match get_scheduler() {
            Some(s) => s,
            None => {
                return ToolResult::standard_error(
                    "调度器未初始化",
                    Some("SchedulerNotInitialized"),
                    None,
                );
            }
        };

        let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
        let task_id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");

        match action {
            "list" => {
                let include_completed = args
                    .get("include_completed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                let all_tasks = scheduler.list_tasks();
                let filtered: Vec<Value> = all_tasks
                    .iter()
                    .filter(|t| {
                        if include_completed {
                            true
                        } else {
                            !matches!(
                                t.status,
                                crate::brain::scheduler::TaskStatus::Completed
                                    | crate::brain::scheduler::TaskStatus::Cancelled
                                    | crate::brain::scheduler::TaskStatus::Failed
                            )
                        }
                    })
                    .map(task_to_json)
                    .collect();

                ToolResult::standard_success(
                    &format!("共 {} 个定时任务", filtered.len()),
                    Some(json!({ "tasks": filtered, "count": filtered.len() })),
                )
            }
            "cancel" => {
                if scheduler.cancel_task(task_id) {
                    emit_scheduler_changed("cancelled", task_id);
                    ToolResult::standard_success("已取消定时任务", Some(json!({ "id": task_id })))
                } else {
                    ToolResult::standard_error(
                        &format!("未找到任务 {}", task_id),
                        Some("TaskNotFound"),
                        None,
                    )
                }
            }
            "pause" => {
                if scheduler.pause_task(task_id) {
                    emit_scheduler_changed("paused", task_id);
                    ToolResult::standard_success("已暂停定时任务", Some(json!({ "id": task_id })))
                } else {
                    ToolResult::standard_error(
                        &format!("暂停失败：任务 {} 不存在或非 pending 状态", task_id),
                        Some("TaskNotPausable"),
                        None,
                    )
                }
            }
            "resume" => {
                if scheduler.resume_task(task_id) {
                    emit_scheduler_changed("resumed", task_id);
                    ToolResult::standard_success("已恢复定时任务", Some(json!({ "id": task_id })))
                } else {
                    ToolResult::standard_error(
                        &format!("恢复失败：任务 {} 不存在或非 paused 状态", task_id),
                        Some("TaskNotResumable"),
                        None,
                    )
                }
            }
            _ => ToolResult::standard_error(
                "不支持的 action",
                Some("action 必须是 list/cancel/pause/resume"),
                None,
            ),
        }
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    /// 权限风险等级：写入本地文件 / 持久化数据
    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::FsWrite
    }

    fn should_defer(&self) -> bool {
        true
    }

    fn search_hint(&self) -> &str {
        "list cancel pause resume scheduled task"
    }
}
