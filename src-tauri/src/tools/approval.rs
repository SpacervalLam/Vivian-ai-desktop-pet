//! 无人值守工具审批。
//!
//! 后台 run 需要用户拍板的调用不再阻塞等待确认窗口：调用被挂起落盘，
//! 本轮结束；用户在前端确认后恢复原调用，并把结果作为收件消息交回角色。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use super::confirmation::ConfirmationResponse;
use super::types::ToolUseContext;

/// 等待用户审批的挂起调用。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApproval {
    pub id: String,
    /// 对应确认注册表的请求 ID（前端确认命令回传这个值）。
    pub request_id: u64,
    pub char_id: String,
    pub tool: String,
    pub arguments: serde_json::Value,
    pub reason: String,
    /// low / medium / high（与确认注册表的风险等级同名）
    pub risk: String,
    /// 发起调用的自治任务 ID；空表示普通后台 run。
    #[serde(default)]
    pub task_id: String,
    pub working_directory: String,
    pub created_at: i64,
    pub expires_at: i64,
}

fn pending_path(char_id: &str) -> PathBuf {
    crate::utils::path::get_companion_data_dir(char_id)
        .join("approvals")
        .join("pending.json")
}

fn read_all(char_id: &str) -> Vec<PendingApproval> {
    std::fs::read_to_string(pending_path(char_id))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_all(char_id: &str, items: &[PendingApproval]) -> Result<(), String> {
    let path = pending_path(char_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(items).map_err(|e| e.to_string())?;
    crate::utils::fs::write_atomic(&path, &json).map_err(|e| e.to_string())
}

/// 记录一条挂起调用（request_id 幂等覆盖）。
pub fn record(pending: PendingApproval) -> Result<(), String> {
    let char_id = pending.char_id.clone();
    let mut items = read_all(&char_id);
    items.retain(|item| item.request_id != pending.request_id);
    items.push(pending);
    if items.len() > 32 {
        let drop_count = items.len() - 32;
        items.drain(..drop_count);
    }
    write_all(&char_id, &items)
}

/// 取出并删除一条挂起调用（按确认请求 ID）。
pub fn take_by_request(char_id: &str, request_id: u64) -> Option<PendingApproval> {
    let mut items = read_all(char_id);
    let index = items.iter().position(|item| item.request_id == request_id)?;
    let pending = items.remove(index);
    if let Err(error) = write_all(char_id, &items) {
        tracing::warn!("[Approval] 挂起调用落盘失败: {error}");
    }
    Some(pending)
}

/// 列出未过期的挂起调用（前端/诊断用）。
pub fn list(char_id: &str) -> Vec<PendingApproval> {
    let now = chrono::Utc::now().timestamp();
    let mut items = read_all(char_id);
    let before = items.len();
    items.retain(|item| item.expires_at >= now);
    if items.len() != before {
        let _ = write_all(char_id, &items);
    }
    items
}

/// 等待确认结果；拿到答复后恢复原调用，并把结果交回收件箱。
pub fn spawn_listener(
    app: tauri::AppHandle,
    char_id: String,
    request_id: u64,
    rx: tokio::sync::oneshot::Receiver<ConfirmationResponse>,
    timeout_secs: u64,
) {
    tauri::async_runtime::spawn(async move {
        let response = tokio::time::timeout(Duration::from_secs(timeout_secs), rx)
            .await
            .ok()
            .and_then(Result::ok);
        let Some(pending) = take_by_request(&char_id, request_id) else {
            return;
        };
        resume(app, pending, response).await;
    });
}

async fn resume(
    app: tauri::AppHandle,
    pending: PendingApproval,
    response: Option<ConfirmationResponse>,
) {
    use tauri::Manager;

    let Some(state) = app.try_state::<Arc<crate::state::AppState>>() else {
        return;
    };
    let approved = matches!(
        response,
        Some(ConfirmationResponse::AllowOnce | ConfirmationResponse::AllowAlways)
    );

    let summary = if approved {
        let context = ToolUseContext::default()
            .with_char_id(pending.char_id.clone())
            .with_session_id(pending.task_id.clone())
            .with_working_directory(pending.working_directory.clone())
            .with_unattended(false);
        let allowed_name = pending.tool.clone();
        let approve: super::executor::CanUseTool =
            Arc::new(move |name, _args| name == allowed_name);
        let result = super::executor::execute_tool_use(
            &pending.tool,
            pending.arguments.clone(),
            state.tool_system.as_ref(),
            &context,
            Some(approve),
        )
        .await;
        if result.success {
            format!("工具 {} 已按审批执行完成。", pending.tool)
        } else {
            format!(
                "工具 {} 执行失败：{}",
                pending.tool,
                result.error.unwrap_or_else(|| "未知错误".to_string())
            )
        }
    } else if response.is_some() {
        "用户拒绝了该操作，未执行。".to_string()
    } else {
        "审批超时，未执行。".to_string()
    };

    if let Ok(character) = state.get_character(Some(&pending.char_id)) {
        let message = crate::mind::inbox::InboxMessage::new(
            format!("approval:{}", pending.id),
            "system".into(),
            pending.char_id.clone(),
            "approval".into(),
            pending.task_id.clone(),
            crate::mind::inbox::MessageKind::Approval,
            format!("[工具审批] {}\n{summary}", pending.tool),
            chrono::Utc::now().timestamp(),
        );
        if let Err(error) = character.brain.mind.inbox.receive(message) {
            tracing::warn!("[Approval] 审批结果入队失败: {error}");
        }
        character.brain.mind.cognition_wake.notify_one();
    }

    if !pending.task_id.is_empty() {
        let router = state.model_router.read().clone();
        if let Some(router) = router {
            let directive = format!(
                "[审批结果] {summary}\n请据此继续完成原任务；不要重复调用已处理的工具。"
            );
            if let Err(error) = state.task_service.followup(
                &pending.task_id,
                &directive,
                Arc::new(router),
                state.tool_system.clone(),
            ) {
                tracing::warn!("[Approval] 任务恢复失败: {error}");
            }
        }
    }
}
