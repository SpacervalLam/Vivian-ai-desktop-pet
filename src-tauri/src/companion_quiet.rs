//! User-controlled temporary silence. Office/work execution is deliberately independent.
use std::{sync::{Arc, atomic::{AtomicBool, Ordering}}, time::Instant};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};
use crate::{desktop_menu_policy::QuietTransitions, state::AppState};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static RESTORED: AtomicBool = AtomicBool::new(false);
static TRANSITIONS: Lazy<Mutex<QuietTransitions>> = Lazy::new(Default::default);
static RESTORE: Lazy<Mutex<Vec<String>>> = Lazy::new(Default::default);
static COMMAND_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

pub fn active() -> bool { ACTIVE.load(Ordering::Acquire) }

/// Restore the gate before any windows or background work start; no transition/model calls.
pub fn restore(enabled: bool) {
    *TRANSITIONS.lock() = QuietTransitions::restored(enabled);
    RESTORED.store(enabled, Ordering::Release);
    ACTIVE.store(enabled, Ordering::Release);
}

pub fn blocks_route(task: &str) -> bool {
    active() && crate::providers::task_catalog::find(task).is_some_and(|spec| spec.spoken)
}

#[tauri::command]
pub fn companion_quiet_status() -> Value {
    let revision = TRANSITIONS.lock().revision;
    json!({"active":active(),"revision":revision})
}

#[tauri::command]
pub async fn set_companion_quiet(app: AppHandle, state: tauri::State<'_, Arc<AppState>>, enabled: bool) -> Result<Value, String> {
    let _command_guard = COMMAND_LOCK.lock().await;
    {
        let transitions = TRANSITIONS.lock();
        if transitions.active == enabled {
            return Ok(json!({"active":transitions.active,"changed":false,"revision":transitions.revision}));
        }
    }
    {
        let config = state.config.read();
        let previous = config.get_all().companion.do_not_disturb;
        if let Err(error) = config.set("companion.do_not_disturb", json!(enabled)) {
            let _ = config.set_no_save("companion.do_not_disturb", json!(previous));
            return Err(error.to_string());
        }
    }

    let revision = {
        let mut transitions = TRANSITIONS.lock();
        transitions.set(enabled);
        ACTIVE.store(enabled, Ordering::Release);
        transitions.revision
    };
    let characters: Vec<_> = state.characters.read().values().cloned().collect();
    if enabled {
        let mut restore = RESTORE.lock();
        restore.clear();
        let active_id = state.active_character_id.read().clone();
        for character in &characters {
            state.set_generation_cancel(&character.id, true);
            let _ = character.brain.tts.stop();
            character.realtime_voice.stop_call();
            character.brain.proactive.drain_messages();
            if let Some(window) = app.get_webview_window(&character.id) {
                if window.is_visible().unwrap_or(false) {
                    restore.push(character.id.clone());
                    let _ = window.hide();
                }
                if character.id == active_id {
                    crate::webview_lifecycle::set_webview_low_memory(&window, true);
                } else {
                    crate::webview_lifecycle::freeze_webview(&window);
                }
            }
            if let Some(window) = app.get_webview_window(&format!("{}_bubble", character.id)) {
                let _ = window.hide();
                crate::webview_lifecycle::freeze_webview(&window);
            }
            if let Some(window) = app.get_webview_window(&format!("{}_toast", character.id)) {
                let _ = window.hide();
                // Keep toast WebView unfrozen so office/work and settings toasts still work during DND.
                crate::webview_lifecycle::set_webview_low_memory(&window, true);
            }
        }
    } else {
        for character in &characters {
            state.reset_generation_cancel(&character.id);
        }
        if RESTORED.swap(false, Ordering::AcqRel) {
            RESTORE.lock().extend(characters.iter().filter(|c| *c.online.read()).map(|c| c.id.clone()));
        }
        for label in RESTORE.lock().drain(..) {
            if let Some(window) = app.get_webview_window(&label) {
                // Old speech bubbles are never replayed on returning from quiet mode.
                if characters.iter().any(|character| character.id == label) {
                    crate::webview_lifecycle::thaw_webview(&window);
                    let _ = window.show();
                }
            }
        }
        for character in &characters {
            // Thaw auxiliary windows while keeping them hidden so future bubbles/toasts are not stuck suspended.
            if let Some(window) = app.get_webview_window(&format!("{}_bubble", character.id)) {
                crate::webview_lifecycle::thaw_webview(&window);
            }
            if let Some(window) = app.get_webview_window(&format!("{}_toast", character.id)) {
                crate::webview_lifecycle::set_webview_low_memory(&window, false);
            }
        }
    }
    let _ = app.emit("companion:quiet-changed", json!({"active":enabled,"revision":revision}));
    // Stop queued audio while still serialized under COMMAND_LOCK so an older enter cannot outrun a later exit.
    if enabled {
        let planner = crate::speech::get_planner().await;
        for character in &characters { let _ = planner.stop_speaker(&character.id).await; }
        state.playback_gate.mark_finished();
    }
    drop(_command_guard);

    let state = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(crate::desktop_menu_policy::QUIET_NOTICE_SETTLE).await;
        let Some(side_effects) = TRANSITIONS.lock().claim_settled(revision, Instant::now()) else {
            return;
        };
        let notice = if side_effects.active {
            "我现在要专注于手头的事情，请你们暂时保持安静。等我关闭勿扰模式后，再回来陪我。"
        } else {
            "我已结束专注，勿扰模式关闭了。请你们回来陪我，我们可以继续交流了。"
        };
        for character in &characters {
            character.brain.dialogue.add_message_with_metadata(
                crate::types::response::ChatMessage::user(notice),
                json!({"source":"quiet_control","channel":"control","speaker":"user","listener":character.id,"revision":revision}),
            );
        }
        for character in characters {
            // 每次稳定切换记录系统通知；勿扰时的内心 OS 只进工作记忆，不落库为可检索记忆。
            let metadata = json!({"source":"quiet_control","channel":"control","revision":revision,"active":side_effects.active});
            let _ = character.brain.memory.add_memory_with_metadata(
                notice,
                crate::memory::types::MemoryType::CasualConversation,
                0.4,
                vec!["user".into(), "quiet_control".into()],
                metadata,
            ).await;
            if !side_effects.generate_monologue || !active() || TRANSITIONS.lock().revision != revision { continue; }
            if !character.brain.router.ambient_available() {
                tracing::info!(character = %character.id, "勿扰独白因后台陪伴预算上限跳过，保持静默");
                continue;
            }
            let lang = crate::pipeline::prompt_modules::normalize_lang(&crate::i18n::get_language());
            let anchor = crate::notebook::persona_brief::recall_voice_anchor(&character.id, lang);
            let instructions = format!(
                "你是 {}。{}\n用户要专注，已开启勿扰。用一句平实口语的第一人称内心想法记下此刻，通常一句话，不写动作旁白、不抒情、不向用户说话、不调用工具。",
                character.name, anchor
            );
            let request = crate::providers::base::LLMRequest::new("inner_monologue", vec![
                crate::types::response::ChatMessage::system(instructions),
                crate::types::response::ChatMessage::user(notice)])
                .with_character_id(character.id.clone()).with_usage_tag("quiet_transition").with_max_tokens(120);
            match tokio::time::timeout(std::time::Duration::from_secs(30), character.brain.router.generate(request)).await {
                Ok(Ok(thought)) if !thought.trim().is_empty() => {
                    if !active() || TRANSITIONS.lock().revision != revision { continue; }
                    character.brain.mind.push_working_memory(
                        thought.trim().to_string(),
                        crate::mind::WorkingMemorySource::InnerMonologue,
                    );
                    character.brain.mind.thought_refresh_requested.store(true, std::sync::atomic::Ordering::Release);
                    character.brain.mind.cognition_wake.notify_one();
                }
                Ok(Err(crate::error::VivianError::Provider(msg))) if msg.contains("后台陪伴预算不足") => {
                    tracing::info!(character = %character.id, "勿扰独白因后台陪伴预算上限跳过，保持静默");
                }
                result => tracing::warn!(character = %character.id, ?result, "勿扰独白未生成，保持静默"),
            }
        }
        drop(state);
    });
    Ok(json!({"active":enabled,"changed":true,"revision":revision}))
}
