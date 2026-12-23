//! 陪伴智能体的内部续思考信号。
//!
//! `continue_thinking` 不读取或修改外部状态，也不要求模型暴露完整思维链。
//! 它只让陪伴侧现有 ReAct 循环再运行一轮，使复杂问题可以先检查假设、
//! 验证结论或决定下一步工具，而不是首轮草稿一生成就结束。

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::tools::types::{
    PermissionResult, Tool, ToolCategory, ToolResult, ToolRiskTier, ToolUseContext,
    ToolSemantics, ValidationResult,
};

pub const CONTINUE_THINKING_TOOL: &str = "continue_thinking";

pub struct ContinueThinkingTool;

impl ContinueThinkingTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ContinueThinkingTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for ContinueThinkingTool {
    fn name(&self) -> &str {
        CONTINUE_THINKING_TOOL
    }

    fn description(&self) -> &str {
        "Continue the companion agent's private deliberation for one more round without changing external state. Use before the final answer when a complex request still needs assumption checking, verification, decomposition, or a decision about which real tool to call. Treat this round as a scratchpad stepping stone rather than a final draft: pass a short high-level focus, optionally jot rough constraints/hypotheses/revisions in note (not chain-of-thought), set draft_status, and set pin=true only to keep a reusable fragment in the character's scratchpad. Do not use for greetings, casual chat, or when the answer is already clear."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "让陪伴智能体在不改变外部状态的情况下继续推演一轮。把本轮当成草稿纸垫脚石而非终稿：复杂请求仍需检查假设、核验结论、拆解步骤或决定下一项真实工具时调用。只传简短关注点 focus，可选用 note 记下粗糙假设/约束/改写点（勿写完整思维链），用 draft_status 标明 rough/revise/ready；仅在需要跨轮复用该质料时传 pin=true。寒暄、闲聊或答案已明确时不要使用。",
            "ja" => "外部状態を変更せず、コンパニオンエージェントの検討をもう1ラウンド続けます。このラウンドを最終稿ではなく下書きの足場として使います：前提確認・結論検証・分解・次に使う実ツールの判断が必要な場合に呼びます。短い focus に加え、任意の note に荒い仮説・制約・修正点（完全な思考過程は不可）を書き、draft_status で rough/revise/ready を示し、後で再利用したい断片だけ pin=true にします。挨拶、雑談、答えが明確な場合は使用しません。",
            _ => self.description(),
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "stage": {
                    "type": "string",
                    "enum": ["analyze", "verify", "plan", "reflect"],
                    "description": "The kind of deliberation needed next"
                },
                "focus": {
                    "type": "string",
                    "description": "One short high-level checkpoint for the next round; do not include chain-of-thought",
                    "maxLength": 160
                },
                "note": {
                    "type": "string",
                    "description": "Optional rough scratchpad note (hypothesis, checked constraint, discarded angle, or partial outline) used as stepping-stone material, not final prose",
                    "maxLength": 280
                },
                "draft_status": {
                    "type": "string",
                    "enum": ["rough", "revise", "ready"],
                    "description": "Whether the current working idea is still a rough stepping stone, under revision, or ready to wrap up"
                },
                "pin": {
                    "type": "boolean",
                    "description": "Keep note on the character's persistent scratchpad for later thinking/diaries (default false)"
                }
            },
            "required": ["stage", "focus"],
            "additionalProperties": false
        })
    }

    async fn validate_input(&self, input: &Value, _ctx: &ToolUseContext) -> ValidationResult {
        let valid_stage = matches!(
            input.get("stage").and_then(Value::as_str),
            Some("analyze" | "verify" | "plan" | "reflect")
        );
        let focus = input.get("focus").and_then(Value::as_str).unwrap_or("").trim();
        if !valid_stage {
            return ValidationResult::failure(
                "stage 必须是 analyze / verify / plan / reflect",
                2,
            );
        }
        if focus.is_empty() || focus.chars().count() > 160 {
            return ValidationResult::failure("focus 必须为不超过 160 字符的简短关注点", 2);
        }
        if let Some(note) = input.get("note").and_then(Value::as_str) {
            if note.chars().count() > 280 {
                return ValidationResult::failure("note 必须为不超过 280 字符的简短草稿质料", 2);
            }
        }
        if let Some(status) = input.get("draft_status").and_then(Value::as_str) {
            if !matches!(status, "rough" | "revise" | "ready") {
                return ValidationResult::failure("draft_status 必须是 rough / revise / ready", 2);
            }
        }
        ValidationResult::success(Some(input.clone()))
    }

    async fn check_permissions(&self, _input: &Value, _ctx: &ToolUseContext) -> PermissionResult {
        PermissionResult::allow()
    }

    async fn call(&self, args: Value, ctx: &ToolUseContext) -> ToolResult {
        let stage = args.get("stage").and_then(Value::as_str).unwrap_or("analyze");
        let focus = args.get("focus").and_then(Value::as_str).unwrap_or("").trim();
        let note = args.get("note").and_then(Value::as_str).unwrap_or("").trim();
        let draft_status = args
            .get("draft_status")
            .and_then(Value::as_str)
            .unwrap_or("rough");
        let pin = args.get("pin").and_then(Value::as_bool).unwrap_or(false);
        let mut pinned = false;
        if pin && !note.is_empty() && !ctx.char_id.trim().is_empty() {
            if let Some(brain) = crate::character_registry::get_brain(&ctx.char_id) {
                let kind = match (stage, draft_status) {
                    (_, "revise") | ("reflect", _) => crate::mind::scratchpad::ScratchKind::Revision,
                    ("analyze" | "verify", _) => crate::mind::scratchpad::ScratchKind::Hypothesis,
                    _ => crate::mind::scratchpad::ScratchKind::Fragment,
                };
                pinned = brain.mind.record_scratch_material(
                    kind,
                    focus,
                    note,
                    None,
                    "deliberation",
                    chrono::Utc::now().timestamp(),
                );
            }
        }
        let msg = if pinned {
            "Scratchpad draft pinned. Build on it with a tool call or deliver the final reply."
        } else {
            "Scratchpad step noted. Treat it as a stepping stone; call a real tool if needed or give the final reply."
        };
        ToolResult::standard_success(
            msg,
            Some(json!({
                "continue": true,
                "stage": stage,
                "focus": focus,
                "draft_status": draft_status,
                "pinned": pinned
            })),
        )
    }

    fn is_read_only(&self) -> bool {
        true
    }

    // 虽然实现上只读，但它不是“向用户转述检索结果”的检索工具。
    // 标为 Action 可避免 ReAct 收尾错误注入资料转述提示。
    fn semantics(&self) -> ToolSemantics {
        ToolSemantics::Action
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
        "continue deliberate verify reflect think"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn validates_bounded_high_level_checkpoint() {
        let tool = ContinueThinkingTool::new();
        let ctx = ToolUseContext::default();
        assert!(tool
            .validate_input(&json!({"stage": "verify", "focus": "检查关键假设"}), &ctx)
            .await
            .result);
        assert!(!tool
            .validate_input(&json!({"stage": "unknown", "focus": "x"}), &ctx)
            .await
            .result);
        assert!(!tool
            .validate_input(&json!({"stage": "analyze", "focus": ""}), &ctx)
            .await
            .result);
    }

    #[tokio::test]
    async fn is_side_effect_free_and_does_not_complete_goal() {
        let tool = ContinueThinkingTool::new();
        let result = tool
            .call(
                json!({"stage": "reflect", "focus": "比较两种解释"}),
                &ToolUseContext::default(),
            )
            .await;
        assert!(result.success);
        assert!(!result.goal_completed);
        assert_eq!(result.data.unwrap()["data"]["continue"], true);
    }

    #[tokio::test]
    async fn validates_and_records_scratchpad_metadata() {
        let tool = ContinueThinkingTool::new();
        let ctx = ToolUseContext::default();
        assert!(tool
            .validate_input(
                &json!({"stage": "plan", "focus": "拆分约束", "note": "先比A和B，再查缺口", "draft_status": "rough", "pin": false}),
                &ctx
            )
            .await
            .result);
        assert!(!tool
            .validate_input(
                &json!({"stage": "plan", "focus": "拆分约束", "draft_status": "final"}),
                &ctx
            )
            .await
            .result);
        assert!(!tool
            .validate_input(
                &json!({"stage": "plan", "focus": "拆分约束", "note": "x".repeat(281)}),
                &ctx
            )
            .await
            .result);
        let res = tool
            .call(
                json!({"stage": "analyze", "focus": "草拟角度", "note": "备选方案1不满足约束", "draft_status": "revise"}),
                &ctx,
            )
            .await;
        assert!(res.success);
        let data = res.data.unwrap();
        assert_eq!(data["data"]["draft_status"], "revise");
        assert_eq!(data["data"]["pinned"], false);
    }
}
