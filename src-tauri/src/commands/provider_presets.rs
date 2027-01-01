//! Only the settings window may request or control a preset verification job.
use crate::provider_preset_service::{self as service, UpdateInfo};
use crate::provider_preset_updates::UpdateJob;
use crate::state::AppState;
use std::sync::Arc;
use tauri::{AppHandle, State, WebviewWindow};

fn config_window(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == "config" {
        Ok(())
    } else {
        Err("模型预设更新只允许设置窗口发起".into())
    }
}

#[tauri::command]
pub fn provider_preset_update_info(window: WebviewWindow) -> Result<UpdateInfo, String> {
    config_window(&window)?;
    service::info()
}

#[tauri::command]
pub fn provider_preset_update_status(window: WebviewWindow) -> Result<Option<UpdateJob>, String> {
    config_window(&window)?;
    Ok(service::status())
}

#[tauri::command]
pub fn start_provider_preset_update(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    char_id: String,
    provider_ids: Vec<String>,
    language: Option<String>,
) -> Result<UpdateJob, String> {
    config_window(&window)?;
    service::start(app, state.inner().clone(), char_id, provider_ids, language)
}

#[tauri::command]
pub fn stop_provider_preset_update(
    window: WebviewWindow,
    app: AppHandle,
    job_id: String,
) -> Result<(), String> {
    config_window(&window)?;
    service::stop(app, job_id)
}
