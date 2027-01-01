//! Resolve a work turn against one configuration snapshot. Never mutate the
//! shared router when a session has selected a different model.
use super::work_reasoning::Options;
use crate::config::manager::AppConfig;
use crate::providers::router::ModelRouter;

/// 解析会话的上下文窗口：工作模型显式配置 → 主配置 → 厂商默认窗口。
pub(crate) fn resolve_context_window(cfg: &AppConfig, model_id: Option<&str>) -> u64 {
    if let Some(mid) = model_id {
        if let Some(m) = cfg.work_models.iter().find(|m| m.id == mid) {
            if let Some(w) = m.route.context_window {
                return w;
            }
            return crate::providers::capabilities::default_context_window(&m.route.model);
        }
    }
    if let Some(w) = cfg.ai.context_window {
        return w;
    }
    crate::providers::capabilities::default_context_window(&cfg.ai.model)
}

pub(super) struct WorkModel {
    pub router: ModelRouter,
    pub options: Option<Options>,
    pub context_window: Option<u64>,
}

pub(super) fn resolve(
    default: &ModelRouter, config: Option<&AppConfig>, session_model: Option<&str>,
) -> Result<WorkModel, (String, &'static str)> {
    let selected = session_model.or_else(|| config?.active_work_model.as_deref());
    let context_window = config.map(|cfg| resolve_context_window(cfg, selected));
    let (Some(cfg), Some(id)) = (config, selected) else {
        return Ok(WorkModel { router: default.clone(), options: None, context_window });
    };
    let model = cfg.work_models.iter().find(|model| model.id == id)
        .ok_or_else(|| ("所选工作模型已不存在".into(), "请重新选择工作模型后继续。"))?;
    let router = default.for_work_model(&model.route, cfg)
        .map_err(|error| (error.to_string(), "检查当前会话的工作模型配置后继续。"))?;
    Ok(WorkModel { router, options: Some(Options::for_route(&model.route)), context_window })
}
