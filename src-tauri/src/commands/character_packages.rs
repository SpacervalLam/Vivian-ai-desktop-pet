use std::{path::Path, sync::Arc, time::Duration};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{
    character_packages::{self, CharacterPackage},
    state::AppState,
};

#[derive(Serialize)]
pub struct PackageBatchItem {
    pub source: String,
    pub id: Option<String>,
    pub error: Option<String>,
}

impl PackageBatchItem {
    pub(super) fn from_result(source: String, result: Result<CharacterPackage, String>) -> Self {
        match result {
            Ok(manifest) => Self {
                source,
                id: Some(manifest.id),
                error: None,
            },
            Err(error) => Self {
                source,
                id: None,
                error: Some(error),
            },
        }
    }
}

#[tauri::command]
pub fn character_package_status(
    state: tauri::State<'_, std::sync::Arc<crate::state::AppState>>,
) -> serde_json::Value {
    let mut status = character_packages::character_package_status();
    status["initialized"] =
        serde_json::json!(state.characters.read().keys().cloned().collect::<Vec<_>>());
    status["pending_cleanup"] = serde_json::json!(PENDING_PURGES.lock().values().cloned().collect::<Vec<_>>());
    status["initializing"] = (!state.is_initialized()).into();
    status
}
#[tauri::command]
pub async fn import_character_package(
    source: String,
    app: tauri::AppHandle,
    state: tauri::State<'_, std::sync::Arc<crate::state::AppState>>,
) -> Result<CharacterPackage, String> {
    stage_and_activate(&app, state.inner(), move || {
        character_packages::import_character_package(source)
    })
    .await
}

#[tauri::command]
pub async fn import_character_packages(
    sources: Vec<String>,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<PackageBatchItem>, String> {
    let mut results = Vec::with_capacity(sources.len());
    for source in sources {
        let name = Path::new(&source)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| source.clone());
        let result = stage_and_activate(&app, state.inner(), move || {
            character_packages::import_character_package(source)
        })
        .await;
        results.push(PackageBatchItem::from_result(name, result));
    }
    Ok(results)
}

// Retry authorizations only exist for this running instance and this uninstall.
// Invalidate them on every import while holding the same lifecycle lock.
#[derive(Clone, Serialize)]
struct PendingPurge {
    id: String,
    ticket: String,
    error: String,
}

static PENDING_PURGES: once_cell::sync::Lazy<parking_lot::Mutex<std::collections::BTreeMap<String, PendingPurge>>> =
    once_cell::sync::Lazy::new(Default::default);

async fn purge_data(app: &AppHandle, id: String) -> Result<(), String> {
    use md5::{Digest, Md5};
    let user_data_dir = crate::utils::path::get_user_data_dir();
    let app_data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let dialog_file = format!("realtime_dialog_{:x}.txt", Md5::digest(id.as_bytes()));
    tauri::async_runtime::spawn_blocking(move || {
        let mut failures = Vec::new();
        if let Err(error) = crate::character_residency::remove_resident(&character_packages::root(), &id) {
            failures.push(error);
        }
        if let Err(error) = character_packages::remove_character_personal_data(
            &user_data_dir, Some(&app_data_dir), &id, &[&dialog_file],
        ) {
            failures.push(error);
        }
        if failures.is_empty() { Ok(()) } else { Err(failures.join("、")) }
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn retry_character_cleanup(
    id: String, ticket: String, app: AppHandle, state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let _lifecycle = state.reinitialize_lock.lock().await;
    if !state.is_initialized() || state.is_factory_reset_in_progress() || state.is_rebuild_in_progress()
        || !PENDING_PURGES.lock().get(&id).is_some_and(|p| p.ticket == ticket)
        || state.characters.read().contains_key(&id) || character_packages::contains(&id)
        || character_packages::root().join(&id).try_exists().map_err(|e| e.to_string())?
    {
        return Err("清理请求已失效或角色已重新安装".into());
    }
    purge_data(&app, id.clone()).await?;
    PENDING_PURGES.lock().remove(&id);
    let _ = app.emit("character-package:changed", serde_json::json!({"id":id,"phase":"cleaned"}));
    Ok(())
}

#[derive(Serialize)]
pub struct RemovalResult {
    warning: Option<String>,
    cleanup_pending: bool,
}

async fn lock_for_uninstall(
    lock: Arc<tokio::sync::Mutex<()>>,
    timeout: Duration,
    busy: impl FnOnce() -> bool,
) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
    let idle = tokio::time::timeout(timeout, lock.lock_owned()).await
        .map_err(|_| "角色正在对话，请稍后再卸载".to_string())?;
    if busy() {
        return Err("角色正在执行任务，请稍后再卸载".into());
    }
    Ok(idle)
}

#[tauri::command]
pub async fn uninstall_character_package(
    id: String,
    keep_data: bool,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<RemovalResult, String> {
    if !state.is_initialized() {
        return Err("应用仍在初始化，请稍后再试".into());
    }
    if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() {
        return Err("正在维护数据，请稍后再试".into());
    }
    let _lifecycle = state.reinitialize_lock.lock().await;
    if !state.is_initialized() || state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() {
        return Err("正在维护数据，请稍后再试".into());
    }

    // 1. Pre-flight check BEFORE mutating any runtime state (also enforces ≥1 character remaining).
    let check_id = id.clone();
    tauri::async_runtime::spawn_blocking(move || character_packages::can_uninstall(&check_id))
        .await
        .map_err(|e| e.to_string())??;

    // Hold the actual instance lock through removal. A failed disk operation
    // must leave the runtime (including cancellation and windows) untouched.
    let existing = state.characters.read().get(&id).cloned();
    let _idle = if let Some(instance) = &existing {
        Some(lock_for_uninstall(instance.think_lock.clone(), Duration::from_secs(3), || {
            instance.brain.presence.is_task_in_progress() || state.task_service.running_count(&id) > 0
        }).await?)
    } else { None };
    let remove_id = id.clone();
    let dialogue = existing.as_ref().map(|instance| instance.brain.dialogue.clone());
    tauri::async_runtime::spawn_blocking(move || {
        let remove = || character_packages::remove_character_package(remove_id);
        match dialogue {
            Some(history) => history.retire_on_uninstall(keep_data, remove),
            None => remove(),
        }
    }).await.map_err(|e| e.to_string())??;

    state.characters.write().remove(&id);
    if let Some(instance) = existing {
        *instance.online.write() = false;
        instance.pet_controller.stop();
        instance.brain.stop_proactive();
        instance.realtime_voice.stop_call();
        instance.brain.presence.clear_task_spawners();
    }
    crate::character_registry::unregister_character(&id);
    state.world_provider.remove_foreground_listener(&id);
    crate::speech::get_planner().await.unregister(&id).await;
    crate::brain::resident::ensure_started(&app, state.inner());
    state.generations.remove(&id);

    // 3. Close desktop pet & per-character auxiliary windows.
    for label in [
        id.clone(),
        format!("{id}_status"),
        format!("{id}_bubble"),
        format!("{id}_toast"),
    ] {
        if let Some(win) = app.get_webview_window(&label) {
            let _ = win.destroy();
        }
    }

    // 5. Switch active_character_id if the uninstalled character was active.
    let switched_active = {
        let current_active = state.active_character_id.read().clone();
        if current_active == id {
            let next_id = {
                let chars = state.characters.read();
                chars
                    .values()
                    .find(|c| *c.online.read())
                    .or_else(|| chars.values().next())
                    .map(|c| c.id.clone())
            }
            .unwrap_or_else(character_packages::default_character_id);
            *state.active_character_id.write() = next_id.clone();
            Some(next_id)
        } else {
            None
        }
    };
    if let Some(next_id) = &switched_active {
        let _ = app.emit(
            "character:active_changed",
            serde_json::json!({ "character_id": next_id }),
        );
    }

    // 6. Sync config (prunes characters.list & updates active_id), model router, TTS & residency.
    let config_manager = state.config.read().clone();
    // The directory move committed. Finish reconciling the UI even if a
    // downstream operation fails, and distinguish that from an uninstall error.
    let mut warnings = Vec::new();
    if let Err(error) = config_manager.sync_character_packages(
        switched_active.as_deref(), (!keep_data).then_some(id.as_str()),
    ) {
        warnings.push(format!("配置更新失败，请重启应用 ({error})"));
    }
    if let Err(error) = state.reload_model_router() {
        warnings.push(format!("模型路由更新失败，请重启应用 ({error})"));
    }
    if let Some(router) = state.model_router.read().as_ref() {
        router.set_app_handle(app.clone());
    }
    state.sync_tts_managers().await;
    let mut cleanup_pending = false;
    if !keep_data {
        if let Err(error) = purge_data(&app, id.clone()).await {
            cleanup_pending = true;
            PENDING_PURGES.lock().insert(id.clone(), PendingPurge {
                id: id.clone(), ticket: uuid::Uuid::new_v4().to_string(), error,
            });
        }
    }
    state.notify_residency();

    let _ = app.emit(
        "character:online_changed",
        serde_json::json!({ "character_id": id, "online": false }),
    );
    let _ = app.emit(
        "character-package:changed",
        serde_json::json!({ "id": id, "phase": "removed", "keep_data": keep_data }),
    );
    tracing::info!(
        "[character_packages] 已卸载角色包 {} (keep_data={})",
        id,
        keep_data
    );
    Ok(RemovalResult {
        warning: (!warnings.is_empty()).then(|| warnings.join("、")),
        cleanup_pending,
    })
}

pub(super) async fn stage_and_activate(
    app: &AppHandle,
    state: &Arc<AppState>,
    stage: impl FnOnce() -> Result<CharacterPackage, String> + Send + 'static,
) -> Result<CharacterPackage, String> {
    let lifecycle = state.reinitialize_lock.lock().await;
    let manifest = tauri::async_runtime::spawn_blocking(stage)
        .await
        .map_err(|e| e.to_string())??;
    PENDING_PURGES.lock().remove(&manifest.id);
    drop(lifecycle);
    let id = manifest.id.clone();
    let state = state.clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = load_live(&app, &state, &id).await;
        if let Err(error) = &result {
            character_packages::report_error(format!("角色 {id} 热装载失败: {error}"));
        }
        let _=app.emit("character-package:changed",serde_json::json!({"id":id,"phase":if result.is_ok(){"loaded"}else{"error"},"error":result.err()}));
    });
    Ok(manifest)
}
async fn load_live(
    app: &tauri::AppHandle,
    state: &std::sync::Arc<crate::state::AppState>,
    id: &str,
) -> Result<(), String> {
    if !state.is_initialized() {
        return Err("应用仍在初始化，请稍后重新导入".into());
    }
    let cancel = crate::utils::cancel_token::cancel_token();
    let (_lifecycle, existing, _idle) = loop {
        let lifecycle = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            guard = state.reinitialize_lock.lock() => guard,
        };
        let existing = state.characters.read().get(id).cloned();
        let Some(character) = &existing else {
            break (lifecycle, None, None);
        };
        // A busy character must not hold up staging or activation of other packages.
        if let Ok(idle) = character.think_lock.clone().try_lock_owned() {
            if !character.brain.presence.is_task_in_progress() && !state.playback_gate.is_playing()
            {
                break (lifecycle, existing, Some(idle));
            }
        }
        drop(lifecycle);
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() {
        return Err("正在维护数据，请稍后重新导入".into());
    }
    let previous = character_packages::active_root(id);
    let old_factory = crate::persona::schemas::default_persona_for(id);
    let changed = character_packages::activate(id)?;
    if !changed && existing.is_some() {
        return Ok(());
    }
    let result: Result<(), String> = async {
        let config_manager = state.config.read().clone();
        config_manager
            .sync_character_packages(None, None)
            .map_err(|e| e.to_string())?;
        state.reload_model_router()?;
        if let Some(router) = state.model_router.read().as_ref() {
            router.set_app_handle(app.clone());
        }
        if let Some(character) = &existing {
            character
                .brain
                .persona
                .refresh_package(id, &old_factory)
                .map_err(|e| e.to_string())?;
        } else {
            let config = state.config.read().get_all();
            let entry = config
                .characters
                .list
                .iter()
                .find(|c| c.id == id)
                .ok_or("角色配置未注册")?;
            let router = state.model_router.read().clone().ok_or("模型路由未就绪")?;
            let instance = state.build_character(entry, router.clone()).await?;
            crate::character_registry::register_character(
                id,
                (*instance.brain.memory).clone(),
                instance.brain.psychology.clone(),
                instance.manifest.clone(),
                std::sync::Arc::new(router),
            );
            crate::character_registry::register_brain(id, instance.brain.clone());
            state.characters.write().insert(id.into(), instance.clone());
            crate::start_character_services(app, &instance);
            state.sync_tts_managers().await;
            if *instance.online.read() {
                instance.pet_controller.start();
            }
            crate::brain::resident::ensure_started(app, state);
        }
        state.notify_residency();
        crate::create_character_windows(app, state);
        let online = state
            .get_character(Some(id))
            .map(|c| *c.online.read())
            .unwrap_or(false);
        let _ = app.emit(
            "character:online_changed",
            serde_json::json!({"character_id":id,"online":online}),
        );
        Ok(())
    }
    .await;
    if let Err(error) = &result {
        character_packages::restore_active(id, previous)
            .map_err(|rollback| format!("{error}；恢复角色包失败: {rollback}"))?;
        let manager = state.config.read().clone();
        if let Err(error) = manager.sync_character_packages(None, None) {
            character_packages::report_error(format!("回滚角色 {id} 配置失败: {error}"));
        }
        let _ = state.reload_model_router();
        if let Some(router) = state.model_router.read().as_ref() {
            router.set_app_handle(app.clone());
        }
        // Reconcile only the factory corpus; preserve local edits in its three-way merge.
        if existing.is_some() {
            let _ = crate::persona::example_library::ensure_base(id);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn uninstall_stops_before_commit_when_busy_and_keeps_the_idle_guard() {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let running = lock.lock().await;
        let error = lock_for_uninstall(lock.clone(), Duration::from_millis(5),
            || panic!("task preflight requires the idle lock")).await.unwrap_err();
        assert!(error.contains("正在对话"));
        drop(running);
        let error = lock_for_uninstall(lock.clone(), Duration::from_secs(1), || true)
            .await.unwrap_err();
        assert!(error.contains("正在执行任务"));
        let idle = lock_for_uninstall(lock.clone(), Duration::from_secs(1), || false)
            .await.unwrap();
        assert!(lock.try_lock().is_err());
        drop(idle);
        assert!(lock.try_lock().is_ok());
    }
}
