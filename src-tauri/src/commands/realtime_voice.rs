//! 端到端实时语音通话命令
//!
//! 与现有 ASR/LLM/TTS pipeline 平行的独立通话模式。
//! 前端通过 `invoke('start_realtime_call')` 启动，监听 `realtime:event` 事件驱动 UI。
//!
//! 多角色适配：所有命令接受 `character_id` 参数，路由到对应角色的 RealtimeVoiceManager。

use std::sync::{Arc, Weak, atomic::{AtomicBool, Ordering}};
use parking_lot::Mutex;
use crate::speech::realtime_voice::RealtimeVoiceManager;

use serde_json::Value;
use tauri::{AppHandle, State};

use crate::config::manager::RealtimeVoiceConfig;
use crate::state::AppState;

fn err_str(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// 为所有实时语音后端（Gemini Live / MOSS Live / 豆包）拼装统一的紧凑实时记忆与情感上下文。
fn build_realtime_live_context(brain: &crate::brain::Brain, lang: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(chain) = &brain.chat_chain {
        let facts = chain.user_facts.format_for_prompt();
        if !facts.trim().is_empty() {
            parts.push(facts.chars().take(600).collect());
        }
    }
    let rel = brain.psychology.relationship_section(lang);
    if !rel.trim().is_empty() {
        parts.push(rel.chars().take(400).collect());
    }
    let mood = brain.psychology.build_psychology_prompt_with_battery(
        "",
        brain.mind.own_life.social_battery(),
        lang,
    );
    if !mood.trim().is_empty() {
        parts.push(mood.chars().take(350).collect());
    }
    let now = chrono::Utc::now().timestamp();
    if let Some(pulse) = brain.mind.own_life.format_for_prompt(lang, now) {
        parts.push(pulse.chars().take(350).collect());
    }
    let recent: Vec<String> = brain
        .dialogue
        .get_user_visible_history()
        .into_iter()
        .rev()
        .filter(|m| matches!(m.role.as_str(), "user" | "assistant") && !m.content.trim().is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|m| {
            let who = if m.role == "user" { "User" } else { "You" };
            let snippet: String = m.content.trim().chars().take(120).collect();
            format!("- {who}: {snippet}")
        })
        .collect();
    if !recent.is_empty() {
        parts.push(format!("Recent text chat:\n{}", recent.join("\n")));
    }
    parts.join("\n\n")
}

// Only a call initiated by the phone may keep that window open. The event
// publisher owns its lifetime, including connection setup and remote hangup.
struct PhoneCall {
    cancelled: Weak<AtomicBool>,
    manager: Weak<RealtimeVoiceManager>,
}

static PHONE_CALL: Mutex<Option<PhoneCall>> = Mutex::new(None);

pub(crate) fn phone_in_call() -> bool {
    PHONE_CALL.lock().as_ref().is_some_and(|call| call.cancelled.strong_count() != 0)
}

/// 任一角色处于实时语音通话中（含连接中/通话中），用于全局防打扰，防止主动气泡和整点报时打断通话。
pub(crate) fn any_in_call(state: &AppState) -> bool {
    if phone_in_call() {
        return true;
    }
    state.characters.read().values().any(|inst| {
        inst.realtime_voice.state() != crate::speech::realtime_voice::CallState::Idle
    })
}

pub(crate) fn release_phone_call(owner: Option<&Arc<RealtimeVoiceManager>>) {
    let mut phone = PHONE_CALL.lock();
    let Some(call) = phone.as_ref() else { return };
    if owner.is_some_and(|manager| !call.manager.ptr_eq(&Arc::downgrade(manager))) { return; }
    if let Some(cancelled) = call.cancelled.upgrade() {
        cancelled.store(true, Ordering::Release);
        if let Some(manager) = call.manager.upgrade() { manager.request_stop(); }
    }
    *phone = None;
}

/// 获取实时语音通话状态
#[tauri::command]
pub fn get_realtime_status(
    state: State<'_, Arc<AppState>>,
    character_id: Option<String>,
) -> Result<Value, String> {
    let instance = state.get_character(character_id.as_deref())?;
    let mut status = instance.realtime_voice.audio_status();
    status["character_id"] = Value::String(instance.id.clone());
    Ok(status)
}

/// 启动实时语音通话
///
/// 从配置中读取 RealtimeVoiceConfig，建立 WebSocket 连接，
/// 启动麦克风采集和扬声器播放。通话期间持续向前端 emit `realtime:event` 事件。
#[tauri::command]
pub async fn start_realtime_call(
    app: AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppState>>,
    character_id: Option<String>,
) -> Result<(), String> {
    if character_id.as_deref().is_some_and(|id| crate::chat_partner::get(id).is_some()) {
        return Err("聊天专属角色不支持实时通话，可使用语音转写聊天".into());
    }
    let (config, proxy) = {
        let cm = state.config.read();
        let config = cm.get_all();
        (
            config.realtime_voice.clone(),
            crate::network::proxy::ProxyConfig::from_app_config(&config),
        )
    };
    if !config.enabled {
        return Err("实时语音通话未启用，请先在设置中开启".to_string());
    }
    config.validate_connection().map_err(err_str)?;
    let instance = state.get_character(character_id.as_deref())?;
    let lang = crate::i18n::get_language();
    let live_ctx = build_realtime_live_context(&instance.brain, &lang);
    let persona = crate::speech::realtime_voice::RealtimePersona::from_config(
        &instance.id, &instance.brain.persona.get_config(),
    )
    .with_live_context(&live_ctx);
    let cancelled = Arc::new(AtomicBool::new(false));
    if window.label() == "chat" {
        let mut phone = PHONE_CALL.lock();
        if phone.as_ref().is_some_and(|call| call.cancelled.strong_count() != 0) {
            return Err("当前已有通话".into());
        }
        *phone = Some(PhoneCall {
            cancelled: Arc::downgrade(&cancelled),
            manager: Arc::downgrade(&instance.realtime_voice),
        });
    }
    state.asr.stop_recognition().await.map_err(err_str)?;
    crate::speech::get_planner().await.stop_all().await.map_err(err_str)?;
    state.playback_gate.clear();
    instance
        .realtime_voice
        .start_call(app, config, persona, proxy, cancelled)
        .await
        .map_err(err_str)
}

/// 停止实时语音通话
#[tauri::command]
pub fn stop_realtime_call(
    state: State<'_, Arc<AppState>>,
    character_id: Option<String>,
) -> Result<(), String> {
    let instance = state.get_character(character_id.as_deref())?;
    release_phone_call(Some(&instance.realtime_voice));
    instance.realtime_voice.stop_call();
    // The manager persists the dialog under this character's own key.
    Ok(())
}

/// 获取实时语音配置
#[tauri::command]
pub fn get_realtime_config(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let config = {
        let cm = state.config.read();
        cm.get_all().realtime_voice.clone()
    };
    serde_json::to_value(config).map_err(err_str)
}

/// 更新实时语音配置（仅修改内存，需调用 save_config 持久化）
#[tauri::command]
pub fn set_realtime_config(
    state: State<'_, Arc<AppState>>,
    config: Value,
) -> Result<(), String> {
    let realtime_config: RealtimeVoiceConfig =
        serde_json::from_value(config).map_err(err_str)?;
    let cm = state.config.read();
    cm.set_no_save(
        "realtime_voice",
        serde_json::to_value(&realtime_config).map_err(err_str)?,
    )
    .map_err(err_str)
}

/// 在通话中发送文本 query（代替音频输入）
#[tauri::command]
pub fn send_realtime_text(
    state: State<'_, Arc<AppState>>,
    text: String,
    character_id: Option<String>,
) -> Result<(), String> {
    let instance = state.get_character(character_id.as_deref())?;
    instance
        .realtime_voice
        .send_text_query(&text)
        .map_err(err_str)
}


#[tauri::command]
pub async fn test_moss_live_connection(
    state: State<'_, Arc<AppState>>,
    config: crate::config::moss_live::MossLiveConfig,
) -> Result<(), String> {
    let proxy = crate::network::proxy::ProxyConfig::from_app_config(&state.config.read().get_all());
    crate::speech::moss_live::test_connection(&config, &proxy).await.map_err(err_str)
}

#[tauri::command]
pub fn set_realtime_audio(
    state: State<'_, Arc<AppState>>,
    character_id: String,
    call_id: String,
    muted: Option<bool>,
    speaker_on: Option<bool>,
) -> Result<Value, String> {
    let instance = state.get_character(Some(&character_id))?;
    instance.realtime_voice.set_audio(&call_id, muted, speaker_on)?;
    get_realtime_status(state, Some(character_id))
}

// Use the local session catalog only. Never forward task titles, messages or
// tool results to a voice provider, or load archived transcripts on a timer.
#[tauri::command]
pub fn realtime_work_items(
    state: State<'_, Arc<AppState>>,
    character_id: String,
    call_id: String,
) -> Result<Vec<crate::brain::coding_agent::CompanionWorkItem>, String> {
    let instance = state.get_character(Some(&character_id))?;
    let call = instance.realtime_voice.audio_status();
    if instance.id != character_id || call["state"] != "active" || call["call_id"] != call_id || call_id.is_empty() {
        return Err("通话已更换或结束".into());
    }
    Ok(super::coding_agent::CODING_AGENT.companion_work_items(&character_id))
}

// Revalidate the call, owner, delegation and available action at click time.
#[tauri::command]
pub async fn control_realtime_work(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    character_id: String,
    call_id: String,
    session_id: String,
    action: String,
    revision: u64,
    message: Option<String>,
) -> Result<(), String> {
    let work = realtime_work_items(state.clone(), character_id.clone(), call_id)?;
    let item = work.iter().find(|s| s.session_id == session_id).ok_or("任务已结束或不属于当前通话角色")?;
    if item.revision != revision {
        return Err("任务已有新进展，请确认后再操作".into());
    }
    match action.as_str() {
        "steer" if item.running && item.stage != "answer" => {
            let text = message.as_deref().unwrap_or_default().trim();
            if text.is_empty() || text.chars().count() > 2000 || text.starts_with('/') {
                return Err("请填写 1 到 2000 字的普通补充说明".into());
            }
            let queued = super::coding_agent::CODING_AGENT.enqueue_companion_message(
                Some(&app), &character_id, &session_id, text, vec![], vec![], "steer", "user", Some(revision),
            )?;
            if queued {
                crate::brain::work_supervisor::global().observe_manual_user_activity(&session_id);
                return Ok(());
            }
        }
        "stop" if item.running => {
            if super::coding_agent::coding_cancel_session(session_id).await? {
                return Ok(());
            }
        }
        "resume" if item.resumable => return super::coding_agent::coding_resume_session(app, state, session_id),
        _ => {}
    }
    Err("任务状态已变化，请查看最新进度".into())
}
