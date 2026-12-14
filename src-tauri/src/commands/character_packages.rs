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

#[tauri::command]
pub async fn uninstall_character_package(
    id: String,
    keep_data: bool,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if !state.is_initialized() {
        return Err("应用仍在初始化，请稍后再试".into());
    }
    if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() {
        return Err("正在维护数据，请稍后再试".into());
    }
    let _lifecycle = state.reinitialize_lock.lock().await;
    if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() {
        return Err("正在维护数据，请稍后再试".into());
    }

    // 1. Pre-flight check BEFORE mutating any runtime state (also enforces ≥1 character remaining).
    let check_id = id.clone();
    tauri::async_runtime::spawn_blocking(move || character_packages::can_uninstall(&check_id))
        .await
        .map_err(|e| e.to_string())??;

    // 2. Gracefully tear down live runtime state for this character.
    state.set_generation_cancel(&id, true);
    let existing = state.characters.read().get(&id).cloned();
    if let Some(instance) = existing {
        *instance.online.write() = false;
        instance.pet_controller.stop();
        instance.brain.stop_proactive();
        instance.realtime_voice.stop_call();
        instance.brain.presence.clear_task_spawners();
        // Wait briefly for any in-flight generation turn to observe cancellation and exit.
        let _ = tokio::time::timeout(Duration::from_secs(3), instance.think_lock.lock()).await;
        state.characters.write().remove(&id);
        crate::character_registry::unregister_character(&id);
        state.world_provider.remove_foreground_listener(&id);
        crate::speech::get_planner().await.unregister(&id).await;
        crate::brain::resident::ensure_started(&app, state.inner());
        state.generation_cancel.write().remove(&id);
        drop(instance);
    } else {
        crate::character_registry::unregister_character(&id);
        state.world_provider.remove_foreground_listener(&id);
        crate::speech::get_planner().await.unregister(&id).await;
        state.generation_cancel.write().remove(&id);
    }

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

    // 4. Remove the installed package from disk and ACTIVE snapshot.
    let remove_id = id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        character_packages::remove_character_package(remove_id)
    })
    .await
    .map_err(|e| e.to_string())??;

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
    if let Some(next_id) = switched_active {
        let _ = app.emit(
            "character:active_changed",
            serde_json::json!({ "character_id": next_id }),
        );
    }

    // 6. Sync config (prunes characters.list & updates active_id), model router, TTS & residency.
    let config_manager = state.config.read().clone();
    let mut cfg = config_manager.get_all();
    if !keep_data {
        cfg.routing_matrix.remove(&format!("companion_{id}"));
    }
    config_manager
        .replace_all(cfg)
        .map_err(|e| e.to_string())?;
    state.reload_model_router()?;
    if let Some(router) = state.model_router.read().as_ref() {
        router.set_app_handle(app.clone());
    }
    state.sync_tts_managers().await;
    if !keep_data {
        let _ = crate::character_residency::remove_resident(&character_packages::root(), &id);
    }
    state.notify_residency();

    // 7. Optionally remove personal chat & memory data after all DB handles have dropped.
    if !keep_data {
        use md5::{Digest, Md5};
        let user_data_dir = crate::utils::path::get_user_data_dir();
        let app_data_dir = app.path().app_data_dir().ok();
        let dialog_file = format!("realtime_dialog_{:x}.txt", Md5::digest(id.as_bytes()));
        let data_id = id.clone();
        tauri::async_runtime::spawn_blocking(move || {
            character_packages::remove_character_personal_data(
                &user_data_dir,
                app_data_dir.as_deref(),
                &data_id,
                &[dialog_file.as_str()],
            )
        })
        .await
        .map_err(|e| e.to_string())??;
    }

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
    Ok(())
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
            .replace_all(config_manager.get_all())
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
        let _ = manager.replace_all(manager.get_all());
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
