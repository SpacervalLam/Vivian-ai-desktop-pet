//! 长任务进度文档工具（工作智能体专用）。
//!
//! 与 `work_todo_write` 分工：待办是"接下来要做哪些步骤"的执行计划，
//! 进度文档是"任务整体跑到哪了"的可恢复状态快照——跨多轮、跨值守唤醒
//! 后不必回放全量历史就能接上。
//!
//! 预算纪律：索引（目标/状态/要点）常驻每轮上下文；明细不常驻，
//! 只在 `action=read` 时返回，与延迟加载工具同一套按需拉取模式。

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::brain::task_progress::{self, DetailsMode};
use crate::tools::types::{PermissionResult, Tool, ToolResult, ToolUseContext, ValidationResult};

const DESC_EN: &str = "Maintain the durable progress document for the current long task. \
The INDEX (goal, status, one-line key points: finished milestones, next steps, blockers, key \
decisions) is injected into EVERY turn as the resident task state — keep it short and current. \
DETAILS (verification logs, decision rationale, longer notes) are NOT resident; append them to \
the document and pull them back with action=read only when needed. \
Actions: `write` updates any subset of goal/status/index/details (index replaces the whole list; \
details_mode=append adds to the tail, replace overwrites); `read` returns the full details. \
Update the index whenever the task state materially changes — a wake-up run should be able to \
continue from the index alone without replaying history.";

const DESC_ZH: &str = "维护当前长任务的持久进度文档。\
索引（目标/状态/一行一条的要点：已完成的里程碑、下一步、阻塞、关键决定）会作为常驻任务状态\
注入每一轮上下文——保持简短、保持最新。\
明细（验证记录、决策依据、较长的笔记）不常驻：写进文档后，只在需要时用 action=read 拉回。\
动作：`write` 可只更新 goal/status/index/details 的任意子集（index 整表替换；\
details_mode=append 追加到尾部，replace 整体覆盖）；`read` 返回完整明细。\
任务状态有实质变化就更新索引——值守唤醒的一轮应当只靠索引就能接上进度，而不必回放全量历史。";

pub struct TaskProgressTool;

impl TaskProgressTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for TaskProgressTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for TaskProgressTool {
    fn name(&self) -> &str {
        "task_progress"
    }

    fn description(&self) -> &str {
        DESC_EN
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => DESC_ZH,
            _ => DESC_EN,
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "更新任务进度\n记下进度明细\n读取进度文档",
            "en" => "update task progress\nrecord progress details\nread the progress document",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["write", "read"],
                    "description": "write: update the document; read: fetch the non-resident details."
                },
                "goal": { "type": "string", "description": "One-line task goal (terminal state)." },
                "status": {
                    "type": "string",
                    "enum": ["pending", "in_progress", "blocked", "done"]
                },
                "index": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "COMPLETE index list, replaces the previous one. Short lines only."
                },
                "details": { "type": "string", "description": "Details text to store (not resident)." },
                "details_mode": { "type": "string", "enum": ["append", "replace"] }
            },
            "required": ["action"]
        })
    }

    async fn validate_input(&self, input: &Value, _ctx: &ToolUseContext) -> ValidationResult {
        match input.get("action").and_then(|v| v.as_str()) {
            Some("write") | Some("read") => ValidationResult::success(Some(input.clone())),
            _ => ValidationResult::failure("action 必须是 write 或 read", 2),
        }
    }

    async fn check_permissions(&self, _input: &Value, _ctx: &ToolUseContext) -> PermissionResult {
        PermissionResult::allow()
    }

    async fn call(&self, args: Value, context: &ToolUseContext) -> ToolResult {
        let default_char = crate::character_packages::default_character_id();
        let char_id = if context.char_id.is_empty() { default_char.as_str() } else { context.char_id.as_str() };
        let session_id = context.session_id.as_str();
        if session_id.is_empty() {
            return ToolResult::standard_error("缺少会话上下文：进度文档按会话存储", Some("TaskProgressError"), None);
        }
        let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("write");
        if action == "read" {
            return match task_progress::load(char_id, session_id) {
                Some(progress) if !progress.details.is_empty() => {
                    ToolResult::standard_success(&progress.details, None)
                }
                Some(progress) => ToolResult::standard_success(
                    &format!("明细为空。当前索引：\n{}", task_progress::render_index(&progress)),
                    None,
                ),
                None => ToolResult::standard_success("本会话还没有进度文档。", None),
            };
        }
        let goal = args.get("goal").and_then(|v| v.as_str());
        let status = args.get("status").and_then(|v| v.as_str());
        let index = args
            .get("index")
            .and_then(|v| v.as_array())
            .map(|raw| raw.iter().filter_map(|item| item.as_str().map(String::from)).collect::<Vec<_>>());
        let details = args.get("details").and_then(|v| v.as_str());
        let details_mode = match args.get("details_mode").and_then(|v| v.as_str()) {
            Some("append") => DetailsMode::Append,
            _ => DetailsMode::Replace,
        };
        match task_progress::write(char_id, session_id, goal, status, index, details, details_mode) {
            Ok(progress) => ToolResult::standard_success(
                &format!("进度文档已更新。\n{}", task_progress::render_index(&progress)),
                None,
            ),
            Err(error) => ToolResult::standard_error(&error, Some("TaskProgressError"), None),
        }
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn category(&self) -> crate::tools::types::ToolCategory {
        crate::tools::types::ToolCategory::System
    }

    fn risk(&self) -> crate::tools::types::ToolRiskTier {
        crate::tools::types::ToolRiskTier::FsWrite
    }

    fn always_load(&self) -> bool {
        true
    }

    fn search_hint(&self) -> &str {
        "task progress document index details resume long task checkpoint"
    }
}
