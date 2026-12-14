//! 任务轨的命令面：状态权威在 `WorkTaskStore`，这里只做读取、鉴权与转达。
//! 命令不自己拼状态字符串，也不绕过 `transition` 改状态。

use std::sync::Arc;

use serde_json::Value;
use tauri::State;

use crate::brain::work_jobs::{global_work_job_registry, WorkerContinuation};
use crate::state::AppState;

/// 跨会话不能读、不能验收、不能打回。
pub(crate) fn owned_job(session_id: &str, job_id: &str) -> Result<String, String> {
    let job = global_work_job_registry()
        .get(job_id)
        .ok_or_else(|| format!("找不到任务 {job_id}"))?;
    if job.session_id != session_id {
        return Err("该任务不属于当前会话".to_string());
    }
    Ok(job.job_id)
}

/// 记录验收结果时用的模型归因：会话显式选过工作模型就用它，
/// 否则取 `work_agent` 路由实际配置的模型；两者都没有才是默认路由。
pub(crate) fn attributed_model(state: &AppState, session_id: &str) -> String {
    let session_model = crate::commands::coding_agent::CODING_AGENT
        .get_session(session_id)
        .and_then(|session| session.model_id);
    session_model
        .or_else(|| {
            let route = state.config.read().get_all().routing_matrix.get("work_agent").cloned()?;
            (!route.model.trim().is_empty()).then(|| route.model.trim().to_string())
        })
        .unwrap_or_else(|| "default".to_string())
}

/// 跨会话的「需要你」总览：只返回等输入 / 待验收 / 未送达失败的任务摘要。
///
/// 任务是持久执行状态，会话只是界面；用户不该为了找一件等自己的事逐个切会话。
#[tauri::command]
pub fn work_task_attention(state: State<'_, Arc<AppState>>) -> Result<Vec<Value>, String> {
    Ok(attention(state.inner()))
}

pub(crate) fn attention(state: &AppState) -> Vec<Value> {
    let registry = crate::brain::work_question::global_work_question_registry();
    let sessions = crate::commands::coding_agent::CODING_AGENT.list_sessions();
    let known: std::collections::HashSet<_> = sessions.iter().map(|session| session.session_id.as_str()).collect();
    let mut items: Vec<_> = global_work_job_registry()
        .attention()
        .iter()
        .filter(|job| known.contains(job.session_id.as_str()))
        .map(|job| job.summary())
        .collect();
    for approval in crate::brain::work_effects::interrupted_approvals(None).unwrap_or_default() {
        if known.contains(approval.session_id.as_str()) {
            items.push(serde_json::json!({"job_id":format!("approval-{}",approval.request_id),"kind":"interrupted_approval",
                "session_id":approval.session_id,"bucket":"needs_review","task":approval.tool,"label":"需重新确认","expires_at":approval.expires_at}));
        }
    }
    for session in sessions {
        let sid = session.session_id;
        if let Some(question) = registry.pending_for(&sid) {
            items.push(serde_json::json!({"job_id":format!("question-{}",question.question_id),"kind":"question",
                "session_id":sid,"bucket":"needs_input","task":question.question,"label":"待回答","question":question}));
        }
        for approval in state.tool_system.confirmation.list_for_session(Some(&sid)) {
            items.push(serde_json::json!({"job_id":format!("approval-{}",approval.request_id),"kind":"approval",
                "session_id":sid,"bucket":"needs_review","task":approval.tool,"label":"待确认","request_id":approval.request_id}));
        }
    }
    items.sort_by_key(|item| match item["bucket"].as_str() {
        Some("needs_input") => 0,
        Some("needs_review") => 1,
        _ => 2,
    });
    items
}

/// 列出当前会话的任务投影。只发摘要，不把完整结果文本推给前端。
#[tauri::command]
pub fn work_task_list(session_id: String) -> Result<Vec<Value>, String> {
    Ok(global_work_job_registry()
        .list_for(&session_id)
        .iter()
        .map(|job| job.summary())
        .collect())
}

/// 人工验收，必须带当时看到的结果版本；版本变了旧验收作废。
#[tauri::command]
pub fn work_task_accept(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    job_id: String,
    revision: u32,
) -> Result<Value, String> {
    accept_result(state.inner(), &session_id, &job_id, revision)
}

pub(crate) fn accept_result(state: &AppState, session_id: &str, job_id: &str, revision: u32) -> Result<Value, String> {
    let id = owned_job(&session_id, &job_id)?;
    let registry = global_work_job_registry();
    registry.accept(&id, revision)?;
    crate::brain::work_route_stats::global_route_stats().record(
        "work_agent",
        &attributed_model(state, session_id),
        true,
    );
    Ok(registry
        .get(&id)
        .map(|job| job.summary())
        .unwrap_or(Value::Null))
}

/// 打回修改：结果版本 +1，旧验收作废，结算重新排队。
#[tauri::command]
pub fn work_task_reject(
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    session_id: String,
    job_id: String,
    reason: String,
    revision: Option<u32>,
) -> Result<Value, String> {
    let result = continue_worker(app, state.inner(), &session_id, &job_id, WorkerContinuation::Revise { revision, note: &reason })?;
    crate::brain::work_route_stats::global_route_stats().record(
        "work_agent",
        &attributed_model(state.inner(), &session_id),
        false,
    );
    Ok(result)
}

/// 回答「待你输入」那一问：任务回到进行中，结果版本 +1，
/// 由主会话决定续跑还是重新派 Worker。
#[tauri::command]
pub fn work_task_provide_input(
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    session_id: String,
    job_id: String,
    note: String,
) -> Result<Value, String> {
    continue_worker(app, state.inner(), &session_id, &job_id, WorkerContinuation::Input(&note))
}

/// 取消仍在跑的任务；已终结的返回错误，由前端提示。
#[tauri::command]
pub fn work_task_cancel(session_id: String, job_id: String) -> Result<Value, String> {
    let id = owned_job(&session_id, &job_id)?;
    let registry = global_work_job_registry();
    if !registry.cancel(&id) {
        return Err("任务已结束，无法取消".to_string());
    }
    Ok(registry
        .get(&id)
        .map(|job| job.summary())
        .unwrap_or(Value::Null))
}

#[tauri::command]
pub fn work_task_resume(app: tauri::AppHandle, state: State<'_, Arc<AppState>>, session_id: String, job_id: String) -> Result<(), String> {
    continue_worker(app, state.inner(), &session_id, &job_id, WorkerContinuation::Resume).map(|_| ())
}

pub(crate) fn continue_worker(app: tauri::AppHandle, state: &AppState, session_id: &str, job_id: &str,
    continuation: WorkerContinuation<'_>) -> Result<Value, String> {
    let id = owned_job(session_id, job_id)?;
    let jobs = global_work_job_registry();
    if jobs.get(&id).is_some_and(|job| job.has_worker_request()) {
        crate::tools::builtin::work_subagent_tools::resume_worker(app, state, session_id, &id, continuation)?;
    } else {
        match continuation {
            WorkerContinuation::Input(note) => { jobs.provide_input(&id, note)?; }
            WorkerContinuation::Revise { note, .. } => { jobs.reject(&id, note)?; }
            WorkerContinuation::Resume => return Err("旧任务没有可恢复的执行进度".into()),
        }
    }
    Ok(jobs.get(&id).map(|job| job.summary()).unwrap_or(Value::Null))
}
