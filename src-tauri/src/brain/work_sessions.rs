//! Work session operations shared by IPC, remote clients and tools.
use super::coding_agent::{CodingSession, CODING_AGENT};
use super::work_model::resolve_context_window;
use crate::state::AppState;
use tauri::{AppHandle, Emitter};

/// 同步指定会话的上下文窗口（未绑定专属模型时跟随 `active_work_model` 或主配置）。
pub(crate) fn sync_session_context_window(
    cfg: &crate::config::manager::AppConfig,
    session_id: &str,
) {
    CODING_AGENT.sync_session_context_window(session_id, |model_id| {
        resolve_context_window(cfg, model_id.or(cfg.active_work_model.as_deref()))
    });
}

/// 同步内存态所有会话的上下文窗口（配置保存、重载或切换全局工作模型时调用）。
pub(crate) fn sync_all_session_context_windows(cfg: &crate::config::manager::AppConfig) {
    CODING_AGENT.sync_context_windows(|model_id| {
        resolve_context_window(cfg, model_id.or(cfg.active_work_model.as_deref()))
    });
}

/// Effective default without creating directories; shared with the work page.
pub(crate) fn create_work_session(
    char_id: &str,
    working_directory: &str,
    mode: &str,
    isolation: Option<crate::brain::work_workspace::Isolation>,
    cfg: &crate::config::manager::AppConfig,
    reasoning_level: Option<&str>,
    permission: Option<&str>,
) -> CodingSession {
    let directory = isolation.as_ref().map(|item| item.directory.clone());
    let profile = cfg
        .work_models
        .iter()
        .find(|entry| Some(&entry.id) == cfg.active_work_model.as_ref());
    let model = crate::brain::coding_agent::SessionModel {
        id: profile.map(|entry| entry.id.clone()),
        level: profile
            .map(|entry| {
                crate::brain::work_reasoning::Options::for_route(&entry.route)
                    .keep_or_default(reasoning_level.unwrap_or("auto"))
            })
            .unwrap_or("auto"),
        context_window: resolve_context_window(cfg, cfg.active_work_model.as_deref()),
    };
    CODING_AGENT.create_session_in_workspace(
        char_id,
        directory.as_deref().unwrap_or(working_directory),
        mode,
        isolation,
        model,
        permission,
    )
}

pub(crate) fn respond_work_question(
    app: AppHandle,
    state: &AppState,
    question_id: u64,
    answer: crate::brain::work_question::WorkQuestionAnswer,
) -> Result<(), String> {
    let registry = crate::brain::work_question::global_work_question_registry();
    let restored = registry.resumed_session(question_id);
    registry.respond(question_id, answer)?;
    let _ = app.emit(
        "coding:question_resolved",
        serde_json::json!({"question_id": question_id}),
    );
    if let Some(id) = restored {
        if CODING_AGENT
            .get_session(&id)
            .is_some_and(|session| session.resume_available)
        {
            let router = state
                .model_router
                .read()
                .clone()
                .ok_or("回答已保存。请配置模型后继续任务。")?;
            let rounds = state.config.read().get_all().tools.max_coding_rounds as usize;
            if let Err(error) =
                CODING_AGENT.resume(app, id.clone(), router, state.tool_system.clone(), rounds)
            {
                if !CODING_AGENT.get_session(&id).is_some_and(|session| {
                    session.status == crate::brain::coding_agent::CodingStatus::Running
                }) {
                    return Err(format!("回答已保存。{error}"));
                }
            }
        }
    }
    Ok(())
}
