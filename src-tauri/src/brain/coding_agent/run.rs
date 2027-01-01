//! One session run owns its scoped router, cancellation handle and settlement.
use super::{CodingAgentService, ModelRouter, ToolSystem};
use std::sync::Arc;
use tauri::Manager;

impl CodingAgentService {
    /// 主循环入口：执行 agent loop，结束后把本轮对话摘要写入角色记忆库。
    pub(super) async fn run_loop(
        self: &Arc<Self>,
        app: tauri::AppHandle,
        session_id: &str,
        router: &ModelRouter,
        tool_system: Arc<ToolSystem>,
        max_rounds: usize,
        run: crate::brain::coding_cancel::Run,
    ) {
        let default_router = router;
        let config = app.try_state::<Arc<crate::state::AppState>>().map(|state| state.config.read().get_all());
        let Ok(selected) = self.session_model_id(session_id) else { return };
        let model = match crate::brain::work_model::resolve(router, config.as_ref(), selected.as_deref()) {
            Ok(model) => model,
            Err((reason, recovery)) => {
                self.finish_stopped_turn(&app, session_id, router, &reason, recovery).await;
                return;
            }
        };
        drop(config);
        if let Some(window) = model.context_window { self.set_context_window(session_id, window); }
        let router = &model.router;
        let planning = self.sessions.read().get(session_id).is_some_and(|s| s.plan_mode);
        if !planning { Self::resume_project_memory_jobs(router); }
        tokio::select! { biased; _ = run.cancelled() => {}, _ = self.recall_role_memory(session_id) => {} }
        let canceled = tokio::select! {
            biased;
            _ = run.cancelled() => { self.finish_canceled_turn(app.clone(), session_id); true },
            _ = self.run_loop_inner(app.clone(), session_id, router, tool_system.clone(), max_rounds, model.options.as_ref()) => self.is_canceled(session_id),
        };
        drop(run);
        // A user stop must not start another model request for a memory summary.
        if canceled { return; }
        // Draft plans stay in their session and do not enter long-term memory as execution records.
        if !planning {
            let completed_session = self.get_session(session_id);
            let svc = Arc::clone(self);
            let app_clone = app.clone();
            let router_clone = router.clone();
            let sid = session_id.to_string();
            tauri::async_runtime::spawn(async move {
                if let Some(session) = completed_session { svc.summarize_turn_to_memory(app_clone, &sid, &router_clone, session).await; }
            });
        }
        self.dispatch_input_queue(app, session_id, default_router.clone(), tool_system, max_rounds);
    }
}
