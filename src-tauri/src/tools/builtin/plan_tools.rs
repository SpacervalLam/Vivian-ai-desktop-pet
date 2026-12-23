//! Review a plan through the same pending registry as other interactive tools.
use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::brain::plan_mode::PlanDraft;
use crate::tools::confirmation::{ConfirmationResponse, ConfirmationRisk};
use crate::tools::types::{
    PermissionResult, Tool, ToolCategory, ToolResult, ToolRiskTier, ToolUseContext, ValidationResult,
};

/// 全局 AppHandle（lib.rs setup 注入）
static APP_HANDLE: Lazy<RwLock<Option<AppHandle>>> = Lazy::new(|| RwLock::new(None));

/// 注入 AppHandle（lib.rs setup 调用）
pub fn set_app_handle(handle: AppHandle) {
    *APP_HANDLE.write() = Some(handle);
}

fn tool_system() -> Option<std::sync::Arc<crate::tools::registry::ToolSystem>> {
    let handle = APP_HANDLE.read().clone()?;
    let state = handle.try_state::<std::sync::Arc<crate::state::AppState>>()?;
    Some(state.tool_system.clone())
}

/// plan_task 工具：产出计划并等待用户批准。
pub struct PlanTaskTool;

impl PlanTaskTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for PlanTaskTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for PlanTaskTool {
    fn name(&self) -> &str {
        "plan_task"
    }

    fn description(&self) -> &str {
        "Call alone. Before executing a complex or multi-step task, produce a plan (objective + ordered steps) and wait for user approval. The user reviews and approves/rejects. Only proceed with execution after approval. Use for risky, multi-file, or destructive operations."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "必须单独调用。在执行复杂或多步骤任务前，先产出一份计划（目标 + 有序步骤）并等待用户批准。用户审阅后批准/否决。只有批准后才继续执行。用于高风险、多文件或破坏性操作。",
            "ja" => "複雑または多段階のタスクを実行する前に、計画（目標＋順序付きステップ）を作成し、ユーザーの承認を待つ。ユーザーが確認して承認/却下する。承認後にのみ実行を続行する。リスクが高い、多ファイル、または破壊的な操作に使用。",
            _ => self.description(),
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "帮我规划一下\n先出个方案\n这个怎么拆\n给我个步骤",
            "en" => "help me plan this out\ndraft an approach\nbreak this down for me",
            "ja" => "計画を立てて\n段取りを考えて\n手順を出して",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "objective": {"type": "string", "description": "What the plan aims to accomplish"},
                "steps": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "description": {"type": "string", "description": "What this step does"},
                            "tool_hint": {"type": "string", "description": "Optional hint of the tool to use (e.g. read_file, edit_file)"}
                        },
                        "required": ["description"]
                    }
                }
            },
            "required": ["objective", "steps"]
        })
    }

    fn parameters_schema_in(&self, lang: &str) -> Value {
        match lang {
            "zh" => json!({
                "type": "object",
                "properties": {
                    "objective": {"type": "string", "description": "计划要达成的目标"},
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "description": {"type": "string", "description": "这一步做什么"},
                                "tool_hint": {"type": "string", "description": "可选的工具提示（如 read_file、edit_file）"}
                            },
                            "required": ["description"]
                        }
                    }
                },
                "required": ["objective", "steps"]
            }),
            "ja" => json!({
                "type": "object",
                "properties": {
                    "objective": {"type": "string", "description": "計画が達成しようとする目標"},
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "description": {"type": "string", "description": "このステップの内容"},
                                "tool_hint": {"type": "string", "description": "使用ツールの任意ヒント（例：read_file、edit_file）"}
                            },
                            "required": ["description"]
                        }
                    }
                },
                "required": ["objective", "steps"]
            }),
            _ => self.parameters_schema(),
        }
    }

    async fn validate_input(&self, input: &Value, _ctx: &ToolUseContext) -> ValidationResult {
        match PlanDraft::parse(input) {
            Ok(draft) => ValidationResult::success(Some(json!(draft))),
            Err(message) => ValidationResult::failure(message, 2),
        }
    }

    async fn check_permissions(&self, _input: &Value, _ctx: &ToolUseContext) -> PermissionResult {
        PermissionResult::allow()
    }

    fn execution_timeout(&self, _: &Value) -> Option<std::time::Duration> {
        let seconds = tool_system()?.confirmation_timeout_secs();
        Some(std::time::Duration::from_secs(seconds.saturating_add(5)))
    }

    async fn call(&self, args: Value, context: &ToolUseContext) -> ToolResult {
        let draft = match PlanDraft::parse(&args) {
            Ok(draft) => draft,
            Err(message) => return ToolResult::standard_error(message, Some("InvalidPlan"), None),
        };
        let Some(system) = tool_system() else {
            return ToolResult::standard_error("Plan review unavailable", Some("PermissionDenied"), None);
        };
        let mut plan = json!(draft);
        plan["plan_id"] = json!(format!("plan-{}", uuid::Uuid::new_v4().simple()));
        let response = system.request_confirmation_for_task(
            self.name(), &plan, draft.objective, ConfirmationRisk::Low,
            &context.char_id, "session", context,
        ).await;
        match response {
            Some(ConfirmationResponse::AllowOnce) => {
                plan["status"] = json!("approved");
                ToolResult::standard_success("Plan approved. Each operation still needs its own permissions.", Some(plan))
            }
            Some(ConfirmationResponse::Deny) => {
                plan["status"] = json!("rejected");
                ToolResult::standard_error("Plan rejected. Stop execution.", Some("UserDenied"), Some(plan))
            }
            _ => {
                plan["status"] = json!("unconfirmed");
                ToolResult::standard_error("Plan not approved. Stop execution.", Some("PermissionDenied"), Some(plan))
            }
        }
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::Safe
    }

    fn always_load(&self) -> bool {
        true
    }

    fn search_hint(&self) -> &str {
        "plan approve task steps"
    }
}
