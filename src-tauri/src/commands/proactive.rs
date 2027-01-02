//! 主动交互命令 - 状态查询、手动触发与消息消费

use std::sync::Arc;

use once_cell::sync::Lazy;
use serde_json::{json, Value};
use tauri::{Emitter, Manager, State};

use crate::cross_character::{build_speaker_prefix, generate_cross_stream_id, CrossCharacterRequest, CROSS_CHARACTER_BUS};
use crate::messages::{MessageMeta, MessageSource};
use crate::proactive::arbitration::{
    compute_speak_ratio, online_companions, should_log_behavior, CROSS_ROLE_COOLDOWN_SECS,
    LAST_SPOKEN, SPEECH_COLLISION_WINDOW_SECS, SPEECH_RESERVATION, YIELD_SUPPRESSION,
};
use crate::proactive::focus::FOCUS;
use crate::proactive::peer_delivery::deliver_cross_character_messages;
use crate::proactive::TickContext;
use crate::state::AppState;
use crate::types::response::ChatMessage;

mod delivery;

// Only the author can express a personal thought. Keep one such presentation
// in flight across all pet windows, including slow model calls.
static USER_THOUGHT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn claim_user_thought(char_id: &str, now: f64) -> Option<tokio::sync::MutexGuard<'static, ()>> {
    let permit = USER_THOUGHT.try_lock().ok()?;
    if LAST_SPOKEN.read().iter().any(|(other, at)| {
        other != char_id && now - at < CROSS_ROLE_COOLDOWN_SECS
    }) {
        return None;
    }
    Some(permit)
}

use delivery::{deliver_user_messages_merged, prepare_user_delivery, proactive_speech_metadata};
#[cfg(test)]
use delivery::{presentation_turns, retain_topic_channel};

/// 获取主动交互状态
#[tauri::command]
pub fn get_proactive_status(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Value, String> {
    let brain = state.get_character(character_id.as_deref())?.brain;
    let mut status = brain.proactive.get_status();
    status["resident_brain"] = crate::brain::resident::status(&brain.char_id);
    status["private_continuation"] = brain.mind.conversation_opportunities.read().threads.continuation.status();
    status["inbox"] = brain.mind.inbox.status();
    status["perception"] = state.world_provider.environment.perception.status(chrono::Utc::now().timestamp());
    Ok(status)
}

/// Explicitly retry an interrupted peer response; accepted content and routing stay fixed.
#[tauri::command]
pub fn retry_interaction_message(character_id: Option<String>, message_id: String, state: State<'_, Arc<AppState>>) -> Result<bool, String> {
    if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() { return Err("角色正在重建，请稍后重试".into()); }
    let brain = state.get_character(character_id.as_deref())?.brain;
    let retried = brain.mind.inbox.retry_interrupted_peer(&message_id, chrono::Utc::now().timestamp())?;
    if retried { brain.mind.cognition_wake.notify_one(); }
    Ok(retried)
}

/// 启动主动交互
#[tauri::command]
pub fn start_proactive(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let brain = state.get_character(character_id.as_deref())?.brain;
    brain.start_proactive();
    Ok(())
}

/// 停止主动交互
#[tauri::command]
pub fn stop_proactive(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let brain = state.get_character(character_id.as_deref())?.brain;
    brain.stop_proactive();
    Ok(())
}

fn renew_proactive_heartbeat(state: &AppState, char_id: &str) -> Result<bool, String> {
    let instance = state.get_character(Some(char_id))?;
    let present = !matches!(instance.brain.presence.current(),
        crate::presence::PresenceState::Rest | crate::presence::PresenceState::Offline | crate::presence::PresenceState::Busy);
    let online = *instance.online.read();
    let active = *state.active_character_id.read() == char_id;
    Ok(state.leader_coordinator.try_acquire_or_renew(char_id, online, present, active))
}

/// Lightweight liveness independent of long model generations and speech cooldowns.
#[tauri::command]
pub fn proactive_heartbeat(character_id: Option<String>, state: State<'_, Arc<AppState>>) -> Result<bool, String> {
    if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() { return Ok(false); }
    let char_id = character_id.unwrap_or_else(|| state.active_character_id.read().clone());
    renew_proactive_heartbeat(&state, &char_id)
}

/// 单次主动交互 tick（前端每 10 秒调用一次）
#[tauri::command]
pub async fn proactive_tick(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
    app: tauri::AppHandle,
    context: Value,
) -> Result<Value, String> {
    // Tauri constructs and spawns this command future on the WebView UI thread.
    // Keep its inline state small: the full tick makes dispatch + spawn frames
    // exceed Windows' 1 MB UI stack (WER 0xc00000fd).
    // Construct the boxed tick only when this small outer future is polled.
    Box::pin(proactive_tick_inner(character_id, state, app, context)).await
}

async fn proactive_tick_inner(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
    app: tauri::AppHandle,
    context: Value,
) -> Result<Value, String> {
    // 恢复出厂设置 / 记忆向量重建进行中：立即跳过，避免产生新数据干扰
    if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() {
        return Ok(json!({
            "produced": false,
            "messages": [],
            "skipped": true,
            "reason": "busy",
        }));
    }

    let char_id = character_id
        .clone()
        .unwrap_or_else(|| state.active_character_id.read().clone());
    let instance = state.get_character(character_id.as_deref())?;
    let brain = instance.brain.clone();
    let state_arc = state.inner().clone();
    let now_i64 = chrono::Utc::now().timestamp();
    let supervisor = crate::brain::work_supervisor::global();
    let callback_due = crate::brain::work_notices::global()
        .next_relayable_alert_for(&char_id, |a| {
            !supervisor.should_defer_relay(&char_id, &a.session_id, now_i64)
        })
        .is_some_and(|notice| notice.required);

    // Renew liveness before cooldown/focus/other early exits. Speech eligibility is
    // evaluated later and must not determine whether a live window has a heartbeat.
    renew_proactive_heartbeat(&state, &char_id)?;
    if crate::companion_quiet::active() {
        brain.proactive.discard_optional_messages();
        return Ok(json!({"produced":false,"messages":[],"skipped":true,"reason":"do_not_disturb"}));
    }
    if crate::companion_runtime::chat_input_active() {
        return Ok(json!({"produced":false,"messages":[],"skipped":true,"reason":"chat_input"}));
    }
    if !callback_due {
        if let Some(reason) = crate::companion_runtime::quiet_reason(&state) {
            brain.proactive.discard_optional_messages();
            return Ok(json!({"produced":false,"messages":[],"skipped":true,"reason":reason}));
        }
    }

    // 优先使用系统级空闲时间（跨应用，权威）；失败时回退到前端 webview 信号
    let system_idle_seconds = crate::utils::get_system_idle_seconds().unwrap_or_else(|| {
        context
            .get("idle_seconds")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
    });
    let mut ctx = TickContext {
        now: chrono::Utc::now().timestamp_millis() as f64 / 1000.0,
        idle_seconds: system_idle_seconds,
        away_seconds: context
            .get("away_seconds")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        // One absence boundary leaves an actionable interval for idle greetings.
        user_present: system_idle_seconds <= brain.proactive.away_threshold_seconds() as f64,
        user_contact_blocked: false,
        character_presence: brain.presence.current(),
        interaction_count_today: context
            .get("interaction_count_today")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32,
        active_window: context
            .get("active_window")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        window_changed: context
            .get("window_changed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        last_topic_relevant: context
            .get("last_topic_relevant")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        has_relevant_memory: context
            .get("has_relevant_memory")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        drag_distance: context
            .get("drag_distance")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        user_emotion: context
            .get("user_emotion")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        // SelfState 防打扰决策：quiet_mode/今日主动次数上限/被忽略接近阈值/Rest/Offline 任一成立则跳过主动消息
        lay_low: brain.self_state.snapshot().should_lay_low()
            || state.world_provider.environment.contact_suppressed(chrono::Local::now().timestamp() as f64),
        // Only a foreground user turn is busy. An open session or recent keyboard input
        // is context for semantic timing, not a 90-second/30-minute conversation lock.
        is_user_chatting: state.session_coordinator.any_user_turn_active(),
        is_speaking_leader: false,
        // 心智观察器注意力：窗口层现算，页签/会话取自前端上报。
        // 保守缺省——查不到就当作"用户看不见"，宁可多提醒一次。
        visible_work_session: crate::inspector_attention::visible_work_session(&app),
        viewing_work_page: crate::inspector_attention::is_viewing_work_page(&app),
    };

    // ── World Entity State 桥接：把 idle_seconds 翻译为用户在场/离开信号 ──
    {
        let idle = ctx.idle_seconds;
        let away_threshold = brain.proactive.away_threshold_seconds() as f64;
        if idle < 60.0 {
            // Away → Present 转换：生成「你不在时发生了什么」回归摘要
            if let Some(ret) = brain.world_state.mark_user_present() {
                let router = brain.router.clone();
                let memory = brain.memory.clone();
                let cid = char_id.clone();
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = crate::proactive::recap::generate_return_recap(
                        &cid, &router, &memory, ret.away_secs, &app_handle,
                    )
                    .await;
                });
            }
        } else if idle > away_threshold {
            brain.world_state.mark_user_away();
        }
        // 同步到 WorldStateProvider，确保不打开心智观察器时世界快照也有真实在场状态
        brain
            .world_provider
            .set_user_presence(brain.world_state.user_entity_snapshot());
    }

    // 跨角色发言冷却（策略 D：按被阻塞角色的 reluctance 乘数差异化）：
    // 检查其他角色是否在冷却窗口内发言过。
    // 冷却时长 = CROSS_ROLE_COOLDOWN_SECS × 动态 reluctance。
    // 动态调整：近 10 分钟发言比例 > 0.5（说得多）时 reluctance 上浮，让对方有更多机会接话；
    // 比例 < 0.5（说得少）时 reluctance 下调，让自己更容易开口。
    if !callback_due && !brain.proactive.thought_decides_conversation() {
        let now_ts = chrono::Local::now().timestamp() as f64;
        let last_spoken = LAST_SPOKEN.read();
        let behavior = crate::character_behavior::get_behavior(&char_id);
        let speak_ratio = compute_speak_ratio(&char_id);
        // ratio 0.5 → ×1.0（基准），ratio 1.0 → ×1.5（更克制），ratio 0.0 → ×0.6（更积极）
        let ratio_mult = 0.6 + (speak_ratio - 0.5).clamp(-0.5, 0.5) * 1.8;
        let effective_cooldown = CROSS_ROLE_COOLDOWN_SECS * behavior.arbitration.reluctance * ratio_mult;
        let blocked_by = last_spoken.iter().find(|(lbl, &ts)| {
            *lbl != &char_id && (now_ts - ts) < effective_cooldown
        });
        if let Some((other_lbl, ts)) = blocked_by {
            tracing::debug!(
                "[Proactive] {} 跳过：{} 在 {:.1}s 前刚发言（冷却窗口 {:.0}s, ratio={:.2}）",
                char_id,
                other_lbl,
                now_ts - ts,
                effective_cooldown,
                speak_ratio
            );
            return Ok(json!({
                "produced": false,
                "messages": [],
                "skipped": true,
            }));
        }
    }

    // 策略 D：仲裁让步延迟 —— 被仲裁抑制的角色在 yield_delay_secs 内不得发言
    // 动态调整：发言比例高的一方让步延迟更长，给对方更多发言空间
    if !callback_due {
        let now_ts = chrono::Local::now().timestamp() as f64;
        let suppression = YIELD_SUPPRESSION.read();
        if let Some(&suppressed_at) = suppression.get(&char_id) {
            let behavior = crate::character_behavior::get_behavior(&char_id);
            let speak_ratio = compute_speak_ratio(&char_id);
            // ratio 0.5 → ×1.0，ratio 1.0 → ×1.5，ratio 0.0 → ×0.5
            let ratio_mult = 0.5 + (speak_ratio - 0.5).clamp(-0.5, 0.5) * 2.0;
            let delay = behavior.arbitration.yield_delay_secs * ratio_mult;
            if delay > 0.0 && (now_ts - suppressed_at) < delay {
                tracing::debug!(
                    "[Proactive] {} 跳过：仲裁让步延迟中（{:.0}s / {:.0}s, ratio={:.2}）",
                    char_id,
                    now_ts - suppressed_at,
                    delay,
                    speak_ratio
                );
                return Ok(json!({
                    "produced": false,
                    "messages": [],
                    "skipped": true,
                }));
            }
        }
    }

    // 焦点租约检查：其他角色正在 think / 流式生成 / 跨角色对话期间，跳过主动消息。
    // 这是比 LAST_SPOKEN 更即时的保护层，覆盖"正在说"而非"已说完"。
    if let Some(other_id) = FOCUS.blocked_by_other(&char_id) {
        tracing::debug!(
            "[Proactive] {} 跳过：{} 正持有焦点租约",
            char_id,
            other_id
        );
        return Ok(json!({
            "produced": false,
            "messages": [],
            "skipped": true,
            "reason": "focus_lease_held",
        }));
    }

    // 清理超时的会话（Cooling 状态超过 30 秒的自动关闭）
    // 每 10 秒跑一次，轻量操作
    {
        let closed_convs = crate::conversation::CONVERSATION_MANAGER.sweep_cooling();
        if !closed_convs.is_empty() {
            let ids: Vec<&str> = closed_convs.iter().map(|c| c.id.as_str()).collect();
            tracing::debug!(
                "[Proactive] 清理了 {} 个超时的跨角色会话: {:?}",
                closed_convs.len(),
                ids
            );
            // Open Loop 检测：冷却关闭的会话如果最近连续性分数高，标记为待续话题
            for conv in &closed_convs {
                maybe_mark_open_loop(conv, &brain).await;
            }
        }
        // 清理已关闭超过 1 小时的非用户会话，防止 HashMap 无限膨胀
        crate::conversation::CONVERSATION_MANAGER.purge_stale();
    }

    // 清理超时的 User↔Agent 会话（用户长时间未发言 → close(Timeout)）
    // 阈值 30 分钟：与 long_idle 行为日志阈值对齐
    {
        let closed = crate::conversation::CONVERSATION_MANAGER
            .sweep_user_session_timeouts(1800.0);
        if !closed.is_empty() {
            for (cid, reason, conv) in &closed {
                tracing::debug!(
                    "[Proactive] User↔{} 会话因 {} 关闭",
                    cid,
                    reason.as_str()
                );
                // Open Loop 检测：超时关闭的会话如果最近连续性分数高，标记为待续话题
                // 用户主动告别（GoodNight/GoodBye）不触发——但此处都是 Timeout/NoResponse
                maybe_mark_open_loop(conv, &brain).await;
            }
        }
    }

    // 未回应由送达回执控制退避，不把一次没接话变成永久静音。
    ctx.user_contact_blocked = !crate::conversation::CONVERSATION_MANAGER.allows_new_user_topic(&char_id);

    // ── 在场状态自动触发检查 ──
    // 自主出入由每个角色的常驻任务处理；这里仅处理后台工作完成后的延迟切换。
    {
        let presence_config = crate::presence::PresenceConfig::default();
        if let Some((target, reason)) = brain.presence.take_completed_transition(&presence_config) {
            // 切换到 Rest/Offline 前，先生成告别语告知用户
            let farewell_text = if matches!(
                target,
                crate::presence::PresenceState::Rest | crate::presence::PresenceState::Offline
            ) {
                match brain.generate_farewell_greeting(target, reason.clone()).await {
                    Ok(text) => text,
                    Err(error) => {
                        tracing::warn!("[farewell_greeting] {char_id}: {error}");
                        let _ = app.emit("toast:show", serde_json::json!({
                            "character_id": &char_id, "message": error.to_string(),
                            "type": "error", "duration": 5000
                        }));
                        None
                    }
                }
            } else {
                None
            };

            // 告别语写入对话历史 + MemoryManager（作为 dialogue 节点出现在时间轴右侧）
            if let Some(ref farewell) = farewell_text {
                let mut m = ChatMessage::assistant(farewell);
                m.meta = Some(MessageMeta::new(MessageSource::Assistant).with_channel("proactive"));
                brain.dialogue.add_message(m);
                let memory = brain.memory.clone();
                let cid = char_id.clone();
                let text = farewell.clone();
                let session_id = crate::conversation::CONVERSATION_MANAGER.get("user", &char_id).map(|conv| conv.id);
                let spoken_at = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
                tokio::spawn(async move {
                    let meta = serde_json::json!({
                        "channel": "proactive",
                        "speaker": cid,
                        "listener": "user",
                        "perspective": "speaker",
                        "knowledge_source": "direct",
                        "session_id": session_id,
                        "conversation_id": session_id,
                        "spoken_at": spoken_at,
                    });
                    let _ = memory
                        .add_memory_with_metadata(
                            &text,
                            crate::memory::types::MemoryType::CasualConversation,
                            0.3,
                            vec![
                                "assistant".to_string(),
                                "proactive".to_string(),
                                "dialogue_turn".to_string(),
                                "farewell".to_string(),
                            ],
                            meta,
                        )
                        .await;
                });
            }

            if let Some(event) = brain.presence.transition(target, reason) {
                // 内心独白信号
                let to_state = crate::presence::PresenceState::from_str(&event.to);
                if matches!(to_state, crate::presence::PresenceState::Rest | crate::presence::PresenceState::Offline) {
                    brain.proactive.signal_going_to_rest(match to_state {
                        crate::presence::PresenceState::Rest => "累了想休息一下",
                        _ => "有点想离线独处一会儿",
                    });
                    state.leader_coordinator.resign(&char_id);
                }

                let memory_text = brain.presence.memory_text(&event);
                let eid = char_id.clone();
                // 在场状态切换是世界事件，注册到统一事件账本，双角色各自感知
                let now_ts = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
                crate::memory::unified_event_ledger::register_world_event(
                    "presence_change",
                    &memory_text,
                    vec!["behavior".to_string(), "presence_log".to_string(), format!("from:{}", event.from), format!("to:{}", event.to)],
                    now_ts,
                    Some(&char_id),
                );

                // 状态切换事件写入 MemoryManager（带 presence_log 标签，时间轴左侧显示为 episode 节点）
                {
                    let memory = brain.memory.clone();
                    let cid = char_id.clone();
                    let mem_text = memory_text.clone();
                    let to_state = event.to.clone();
                    let from_state = event.from.clone();
                    tokio::spawn(async move {
                        let meta = serde_json::json!({
                            "kind": "presence_log",
                            "character_id": cid,
                            "from": from_state,
                            "to": to_state,
                        });
                        let _ = memory
                            .add_memory_with_metadata(
                                &mem_text,
                                crate::memory::types::MemoryType::ShortTerm,
                                0.4,
                                vec![
                                    "presence_log".to_string(),
                                    "behavior".to_string(),
                                    format!("from:{}", from_state),
                                    format!("to:{}", to_state),
                                ],
                                meta,
                            )
                            .await;
                    });
                }

                let _ = app.emit(
                    "presence:changed",
                    json!({
                        "character_id": &char_id,
                        "from": event.from,
                        "to": event.to,
                        "reason": event.reason,
                        "farewell_text": farewell_text,
                    }),
                );

                // 后端联动 桌宠 窗口可见性
                // 有告别语时跳过后端 hide（让前端先显示气泡再延迟隐藏）
                if farewell_text.is_none() {
                    if let Some(win) = app.get_webview_window(&char_id) {
                        let to_state = crate::presence::PresenceState::from_str(&event.to);
                        let from_state = crate::presence::PresenceState::from_str(&event.from);
                        if matches!(to_state, crate::presence::PresenceState::Offline) {
                            let _ = win.hide();
                            tracing::info!(
                                "[Presence:{}] 后端联动 hide 窗口（Offline）",
                                eid
                            );
                        } else if matches!(from_state, crate::presence::PresenceState::Offline) {
                            let _ = win.show();
                            let _ = win.set_focus();
                            tracing::info!(
                                "[Presence:{}] 后端联动 show 窗口（从 Offline 恢复）",
                                eid
                            );
                        }
                    }
                } else if let Some(win) = app.get_webview_window(&char_id) {
                    // 有告别语：仅处理从 Offline 恢复的 show，hide 交给前端延迟执行
                    let from_state = crate::presence::PresenceState::from_str(&event.from);
                    if matches!(from_state, crate::presence::PresenceState::Offline) {
                        let _ = win.show();
                        let _ = win.set_focus();
                    }
                }

                tracing::info!("[Presence:{}] 自动触发: {} → {}", eid, event.from, event.to);
            }
        }
    }

    // ── 行为日志事件：心情显著变化 / 长时间无互动 / 被忽略 ──
    // 这些是程序确定的事实（World Event），注册到统一事件账本，双角色各自感知。
    // 不再写入 MemoryManager —— Memory 层只保留 AI 主观认为值得记的事。
    // 每类事件按 char_id 节流，至少间隔 1 小时再写一次。
    {
        let now = chrono::Local::now().timestamp() as f64;
        let snap = brain.psychology.snapshot();
        let idle_secs = snap.secs_since_last_interaction();
        let ignored_count = brain.proactive.get_ignored_count();

        // 1. 心情显著变化：取 events 末尾两笔做对比
        if snap.events.len() >= 2 {
            let prev = &snap.events[snap.events.len() - 2].emotion_after;
            let curr = &snap.events[snap.events.len() - 1].emotion_after;
            let mood_shift_text: Option<String> = if prev.joy >= 0.6 && curr.joy <= 0.2 {
                Some(format!("心情事件：从开心变得低落（joy {:.2}→{:.2}）", prev.joy, curr.joy))
            } else if prev.sadness <= 0.3 && curr.sadness >= 0.7 {
                Some(format!("心情事件：突然感到难过（sadness {:.2}→{:.2}）", prev.sadness, curr.sadness))
            } else if prev.anger <= 0.3 && curr.anger >= 0.7 {
                Some(format!("心情事件：变得生气（anger {:.2}→{:.2}）", prev.anger, curr.anger))
            } else {
                None
            };
            if let Some(text) = mood_shift_text {
                if should_log_behavior(&char_id, "mood_event", now) {
                    crate::memory::unified_event_ledger::register_world_event(
                        "mood_shift",
                        &text,
                        vec!["behavior".to_string(), "mood_event".to_string()],
                        now,
                        Some(&char_id),
                    );
                }
            }
        }

        // 2. 长时间无互动：距上次互动 > 30 分钟
        if idle_secs >= 1800.0 && should_log_behavior(&char_id, "long_idle", now) {
            let minutes = (idle_secs / 60.0).round() as u32;
            let text = format!("独自等待：已经 {} 分钟没和用户说话了", minutes);
            crate::memory::unified_event_ledger::register_world_event(
                "idle_timeout",
                &text,
                vec!["behavior".to_string(), "long_idle".to_string(), format!("duration:{}", minutes)],
                now,
                Some(&char_id),
            );
        }

        // 3. 被忽略：连续主动搭话被忽略 >= 3 次
        if ignored_count >= 3 && should_log_behavior(&char_id, "quiet_mode", now) {
            let text = format!("被忽略了：连续 {} 次主动搭话都没得到回应", ignored_count);
            crate::memory::unified_event_ledger::register_world_event(
                "ignored_message",
                &text,
                vec!["behavior".to_string(), "quiet_mode".to_string(), "ignored".to_string(), format!("count:{}", ignored_count)],
                now,
                Some(&char_id),
            );
        }
    }

    // 休息/离线/忙碌状态：不主动发话
    // - Rest = 午睡不主动；Offline = 完全失联；Busy = 在场但不主动（在做知识采集等后台任务）
    // 但前面的自动触发检查与行为日志仍正常执行，状态不会被冻结。
    let current_presence = brain.presence.current();
    if matches!(
        current_presence,
        crate::presence::PresenceState::Rest
            | crate::presence::PresenceState::Offline
            | crate::presence::PresenceState::Busy
    ) {
        return Ok(json!({
            "produced": false,
            "messages": [],
            "presence": current_presence.as_str(),
        }));
    }

    if !brain.cognitive_tick.resident_active() {
        brain.proactive.update_companions_snapshot(online_companions(&state, &char_id, ctx.now));
    }

    // Leader 选举：只有持有发言权的角色才执行触发器评估与消息投递。
    // 非 leader 仍跑 brain.proactive_tick 做状态维护（homeostasis / 内心独白 / 世界事件），
    // 但 tick 内部跳过 evaluate_and_fire_triggers。
    let is_speaking_leader = {
        let is_online = *instance.online.read();
        let is_present = !matches!(
            brain.presence.current(),
            crate::presence::PresenceState::Rest
                | crate::presence::PresenceState::Offline
                | crate::presence::PresenceState::Busy
        );
        let is_active = *state.active_character_id.read() == char_id;
        if !is_present {
            state.leader_coordinator.resign(&char_id);
        }
        state.leader_coordinator.try_acquire_or_renew(
            &char_id,
            is_online,
            is_present,
            is_active,
        )
    };
    ctx.is_speaking_leader = is_speaking_leader;
    // A shared event has one nominated speaker. Otherwise a personal thought
    // may take this turn even if another window owns the regular heartbeat.
    let nomination = state.world_provider.environment.nominated_user_speaker(&state, ctx.now);
    if let Some(nominated) = &nomination {
        ctx.is_speaking_leader = nominated == &char_id && !ctx.user_contact_blocked;
    }
    let _thought_permit = if (nomination.is_none() || ctx.is_speaking_leader)
        && *instance.online.read() && brain.proactive.has_user_thought(&ctx)
    {
        let permit = claim_user_thought(&char_id, ctx.now);
        ctx.is_speaking_leader = permit.is_some();
        permit
    } else {
        None
    };
    let is_speaking_leader = ctx.is_speaking_leader;

    // Promises also belong to their authors. All speakers share collision arbitration.
    let promise_due = brain.proactive.has_due_promise(ctx.now);
    let nomination_active = brain.proactive.has_active_nomination(ctx.now);
    if !is_speaking_leader && !callback_due && !promise_due && !nomination_active {
        let _ = brain
            .proactive_tick(&ctx)
            .await
            .map_err(|e| e.to_string())?;
        let cross_messages = brain.proactive.drain_peer_messages();
        if !cross_messages.is_empty() {
            let app_clone = app.clone();
            let char_id_clone = char_id.clone();
            tokio::spawn(async move {
                deliver_cross_character_messages(&app_clone, &state_arc, &char_id_clone, cross_messages).await;
            });
        }
        return Ok(json!({
            "produced": false,
            "messages": [],
            "skipped": true,
            "reason": "not_leader",
        }));
    }

    // 策略 D 预占：在昂贵的 LLM tick 之前先声明发言意图，防止两角色并行 tick 同时通过仲裁。
    // 若对方已预占且优先级更高，本次直接跳过；否则写入自己的预占时间戳。
    {
        let now_ts = chrono::Local::now().timestamp() as f64;
        let my_behavior = crate::character_behavior::get_behavior(&char_id);
        let reservation = SPEECH_RESERVATION.read();
        let conflict = reservation.iter().find(|(other_id, &ts)| {
            *other_id != &char_id && (now_ts - ts) < SPEECH_COLLISION_WINDOW_SECS
        });
        if let Some((other_id, _)) = conflict {
            let other_behavior = crate::character_behavior::get_behavior(other_id);
            if other_behavior.arbitration.priority < my_behavior.arbitration.priority {
                tracing::debug!(
                    "[Proactive:{}] 预占冲突：{} 已声明发言意图且优先级更高，跳过",
                    char_id,
                    other_id
                );
                return Ok(json!({
                    "produced": false,
                    "messages": [],
                    "skipped": true,
                }));
            }
        }
        drop(reservation);
        SPEECH_RESERVATION.write().insert(char_id.clone(), now_ts);
    }

    let _proactive_guard = match state.session_coordinator.try_enter_proactive_turn(
        &char_id,
        &brain.memory,
        &brain.dialogue,
    ) {
        Some(g) => g,
        None => {
            SPEECH_RESERVATION.write().remove(&char_id);
            return Ok(json!({
                "produced": false,
                "messages": [],
                "skipped": true,
                "reason": "user_input_pending",
            }));
        }
    };

    let produced = if promise_due || (callback_due && brain.proactive.relay_work_notice(&ctx)) {
        true
    } else {
        brain.proactive_tick(&ctx).await.map_err(|e| e.to_string())?
    };

    // 工作侧素材转达（后台任务完成 / 卡在等用户拍板）。
    //
    // 只在角色这一轮本来没打算说话时才补一条——它已经在说别的事了，就别再插队。
    // 放在 tick **之后**而不是 tick 里面，是为了绕开角色侧那两层"少说话"的收敛：
    // lay_low 与安静模式都是角色被冷落后的自我退避，不该把用户自己要求的提醒
    // 一起退掉（安静模式尤其致命：用户埋头干活不搭理桌宠时它必然开着，
    // 而那正是最需要这条提醒的时候）。详见 ProactiveOrchestrator::relay_work_notice。
    //
    // 生成的消息与 tick 产出的消息同路：一起走下面的 drain → 仲裁 → 投递，
    // 因此跨角色碰撞仲裁、发言预占、TTS 播放边界照常生效。
    if !produced { brain.proactive.relay_work_notice(&ctx); }

    let all_messages = if is_speaking_leader {
        brain.drain_proactive_messages()
    } else {
        brain.proactive.drain_promises_and_peers()
    };
    // 分离跨角色消息（不发给用户，而是通过 CrossCharacterBus 发给室友）
    // 和普通主动消息（走原有路径：对话历史/记忆/LAST_SPOKEN）
    let trigger_name_cross = "cross_character_reply";
    let mut user_messages: Vec<crate::proactive::ProactiveAction> = Vec::new();
    let mut cross_messages: Vec<crate::proactive::ProactiveAction> = Vec::new();
    for msg in all_messages {
        if msg.trigger == trigger_name_cross {
            cross_messages.push(msg);
        } else {
            user_messages.push(msg);
        }
    }

    // 策略 D：优先级仲裁（后校验）—— 两角色在极短窗口内同时产出时，
    // 预占时间戳更晚且优先级更低的角色让位，并记录 yield 抑制。
    if !user_messages.is_empty() {
        let now_ts = chrono::Local::now().timestamp() as f64;
        let my_behavior = crate::character_behavior::get_behavior(&char_id);
        let reservation = SPEECH_RESERVATION.read();
        let collision = reservation.iter().find(|(other_id, &ts)| {
            *other_id != &char_id && (now_ts - ts) < SPEECH_COLLISION_WINDOW_SECS
        });
        if let Some((other_id, &other_ts)) = collision {
            let other_behavior = crate::character_behavior::get_behavior(other_id);
            // 对方优先级更高，或优先级相同但对方预占更早 → 本角色让位
            let should_yield = other_behavior.arbitration.priority < my_behavior.arbitration.priority
                || (other_behavior.arbitration.priority == my_behavior.arbitration.priority
                    && other_ts < now_ts);
            if should_yield {
                tracing::info!(
                    "[Proactive:{}] 策略D仲裁让位：{} 优先级更高或预占更早，抑制本次发言",
                    char_id,
                    other_id
                );
                brain.proactive.requeue_messages(std::mem::take(&mut user_messages));
                // 记录让步抑制时间戳，yield_delay_secs 内不再尝试
                if my_behavior.arbitration.yield_delay_secs > 0.0 {
                    YIELD_SUPPRESSION.write().insert(char_id.clone(), now_ts);
                }
            }
        }
        drop(reservation);
    }

    prepare_user_delivery(&state, &brain, &mut user_messages);
    if user_messages.is_empty() { SPEECH_RESERVATION.write().remove(&char_id); }
    let produced = !user_messages.is_empty() || !cross_messages.is_empty();

    // 投递：同渠道多条折叠为一条（合并投递），记账逐条。
    let spoken_at = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
    let room = super::chat::room_pets(&state);
    let (delivered_sessions, presented) = deliver_user_messages_merged(&app, &state, &brain, &user_messages, spoken_at, &room)?;
    drop(_proactive_guard);

    // 主动消息存入记忆系统（fire-and-forget，不阻塞 tick 返回）
    // 让记忆系统对主动对话有感知，后续 RAG 检索可召回
    if !user_messages.is_empty() {
        let memory = brain.memory.clone();
        let msgs_clone = user_messages.clone();
        let char_id_for_mem = char_id.clone();
        tokio::spawn(async move {
            for (action, session_id) in msgs_clone.iter().zip(&delivered_sessions) {
                // Share 类未达发送阈值：直接跳过（不再入待分享池）
                // 设计变更：知识采集时已直接通过微信面板发送分享类链接，
                // Spontaneous/MoodDriven 触发器产出的 Share 若未达阈值则丢弃，
                // 让 LLM 在下次触发器中自主决定是否再次尝试分享。
                if matches!(action.content_type, crate::proactive::ContentType::Share) {
                    let score = action.value_score.unwrap_or(0.0);
                    if score < crate::proactive::SHARE_VALUE_THRESHOLD {
                        tracing::info!(
                            "[Proactive:{}] Share 未达阈值，丢弃: score={:.2}",
                            char_id_for_mem,
                            score
                        );
                        continue;
                    }
                }

                let mut meta = proactive_speech_metadata(action, &char_id_for_mem, session_id, &room);
                meta["content_type"] = json!(format!("{:?}", action.content_type).to_lowercase());
                meta["conversation_id"] = json!(session_id);
                meta["spoken_at"] = json!(spoken_at);
                let clean_for_mem = crate::utils::strip_markdown_syntax(&action.content);
                let _ = memory
                    .add_memory_with_metadata(
                        &clean_for_mem,
                        crate::memory::types::MemoryType::CasualConversation,
                        action.importance as f64,
                        vec![
                            "assistant".to_string(),
                            "proactive".to_string(),
                            "dialogue_turn".to_string(),
                            action.trigger.clone(),
                        ],
                        meta,
                    )
                    .await;
            }
        });

        // 第三者旁观记忆：主动消息也应被在线室友旁观记录
        // 仅桌宠气泡（Bubble）渠道的主动消息被旁观——这是角色在桌面上公开发出的声音。
        // 微信窗口（ChatWindow）是角色私聊通道，其他角色不应旁观。
        let speaker_id = char_id.clone();
        let user_msgs_for_observer: Vec<_> = user_messages
            .iter()
            .filter(|m| m.delivery_channel == crate::proactive::DeliveryChannel::Bubble && !m.is_room_speech())
            .cloned()
            .collect();
        if !user_msgs_for_observer.is_empty() {
            let observers: Vec<_> = {
                let chars = state.characters.read();
                chars
                    .iter()
                    .filter(|(id, _)| *id != &speaker_id)
                    .map(|(id, inst)| {
                        (id.clone(), inst.online.clone(), inst.brain.memory.clone())
                    })
                    .collect()
            };
            tokio::spawn(async move {
                for (other_id, online_lock, observer_memory) in observers {
                    if !*online_lock.read() {
                        continue;
                    }
                    for msg in &user_msgs_for_observer {
                        let agent_prefix = build_speaker_prefix(&speaker_id, "user", &other_id);
                        let agent_observation = format!("{} {}", agent_prefix, msg.content);
                        crate::memory::observer::record(
                            &observer_memory,
                            &agent_observation,
                            crate::memory::observer::ObservedTurn {
                                channel: "proactive",
                                speaker: &speaker_id,
                                listener: "user",
                                observer_id: &other_id,
                                source: None,
                                importance: 0.28,
                                extra_tags: &["proactive"],
                                log_label: "主动消息",
                            },
                        )
                        .await;
                    }
                }
            });
        }
    }

    // 跨角色消息：通过 CrossCharacterBus 发送给第一个在线室友
    // 这些消息是 LLM 为室友量身生成的（"对她说的话"），不走对话历史/记忆/LAST_SPOKEN
    if !cross_messages.is_empty() {
        deliver_cross_character_messages(&app, &state_arc, &char_id, cross_messages).await;
    }

    // 计算推荐的下次 tick 间隔（毫秒）
    // adaptive_tick_enabled=true 时根据空闲时间动态调整；否则使用配置的固定间隔
    // 策略 A：传入 char_id 让每个角色获得独立的随机抖动因子，tick 相位自然漂移
    let recommended_next_interval_ms = if brain.config.proactive.adaptive_tick_enabled {
        crate::proactive::compute_adaptive_tick_ms(ctx.idle_seconds, &char_id)
    } else {
        (brain.config.proactive.tick_interval * 1000) as u64
    };

    // 策略 D：告知前端本角色的跨角色冷却时长（对方发言后本角色应等待的毫秒数）
    // 使用与仲裁逻辑一致的动态 reluctance
    let behavior = crate::character_behavior::get_behavior(&char_id);
    let speak_ratio = compute_speak_ratio(&char_id);
    let ratio_mult = 0.6 + (speak_ratio - 0.5).clamp(-0.5, 0.5) * 1.8;
    let effective_cross_cooldown_ms =
        (CROSS_ROLE_COOLDOWN_SECS * behavior.arbitration.reluctance * ratio_mult * 1000.0) as u64;

    Ok(json!({
        "produced": produced,
        "messages": presented,
        "recommended_next_interval_ms": recommended_next_interval_ms,
        "effective_cross_cooldown_ms": effective_cross_cooldown_ms,
    }))
}

/// 消费所有待发送的主动行为
#[tauri::command]
pub async fn drain_proactive_messages(
    character_id: Option<String>,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Value, String> {
    let brain = state.get_character(character_id.as_deref())?.brain;
    if crate::companion_quiet::active() {
        brain.proactive.discard_optional_messages();
        return Ok(json!({"messages":[],"produced":false,"reason":"do_not_disturb"}));
    }
    if crate::companion_runtime::chat_input_active() {
        return Ok(json!({"messages":[],"produced":false,"reason":"chat_input"}));
    }
    let (cross_messages, mut messages): (Vec<_>, Vec<_>) = brain.drain_proactive_messages()
        .into_iter().partition(|message| message.trigger == "cross_character_reply");
    deliver_cross_character_messages(&app, &state, &brain.char_id, cross_messages).await;
    prepare_user_delivery(&state, &brain, &mut messages);
    // Alternate drain must have exactly the same realtime/private-history delivery contract:
    // 投递：与 proactive_tick 同一份合并投递与记账契约。
    let spoken_at = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
    let room = super::chat::room_pets(&state);
    let (delivered_sessions, presented) = deliver_user_messages_merged(&app, &state, &brain, &messages, spoken_at, &room)?;

    // 主动消息存入记忆系统
    if !messages.is_empty() {
        let char_id_for_mem = brain.char_id.clone();
        for (action, session_id) in messages.iter().zip(&delivered_sessions) {
            let mut meta = proactive_speech_metadata(action, &char_id_for_mem, session_id, &room);
            meta["content_type"] = json!(format!("{:?}", action.content_type).to_lowercase());
            meta["conversation_id"] = json!(session_id);
            meta["spoken_at"] = json!(spoken_at);
            let clean_for_mem = crate::utils::strip_markdown_syntax(&action.content);
            let _ = brain
                .memory
                .add_memory_with_metadata(
                    &clean_for_mem,
                    crate::memory::types::MemoryType::CasualConversation,
                    action.importance as f64,
                    vec![
                        "assistant".to_string(),
                        "proactive".to_string(),
                        "dialogue_turn".to_string(),
                        action.trigger.clone(),
                    ],
                    meta,
                )
                .await;
        }
    }

    Ok(json!({ "messages": presented }))
}

/// 标记本次主动消息被忽略
#[tauri::command]
pub async fn mark_proactive_ignored(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let brain = state.get_character(character_id.as_deref())?.brain;
    brain
        .proactive
        .on_ignored()
        .map_err(|e| e.to_string())
}

/// 桌宠相遇/相撞的两两冷却：同一对角色在窗口内只处理一次。
///
/// 两个窗口会各自上报一次"我碰到它了"，必须由后端按角色对去重，
/// 否则一次相遇会生成两条破冰、发起两次靠近。
static PEER_PROXIMITY_AT: Lazy<parking_lot::Mutex<std::collections::HashMap<String, f64>>> =
    Lazy::new(|| parking_lot::Mutex::new(std::collections::HashMap::new()));

/// 桌宠相遇上报：把"刚刚碰上室友"变成一次可感知的真实事件。
///
/// 两种触点，来自前端两条不同的位移链路：
/// - `bump`：窗口真的撞在一起（重力模式的同伴接触冲量，或巡游路径重叠）。
///   只记账 + 影响关系/情绪 + 留下思考素材，由前端播一个踉跄，不主动开话题。
/// - `greet`：两只桌宠走到了彼此身边。冷却允许时由本角色说一句破冰话，
///   经跨角色总线投给室友；对方的心智会自然接话，不再由这里编排。
///
/// 生成放到后台任务里，命令立即返回——前端巡游正处在 `ambientMoveInFlight`，
/// 不能被一次模型调用卡住，否则对方靠近的走位会一直等不到窗口空闲。
#[tauri::command]
pub async fn peer_proximity_event(
    character_id: String,
    peer_id: String,
    kind: String,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Value, String> {
    let bump = kind == "bump";
    if character_id == peer_id || crate::companion_quiet::active() {
        return Ok(json!({"accepted": false}));
    }
    let me = state.get_character(Some(&character_id))?;
    let peer = state.get_character(Some(&peer_id))?;
    let online = |instance: &crate::state::CharacterInstance| {
        *instance.online.read()
            && instance.brain.presence.current() == crate::presence::PresenceState::Online
    };
    if !online(&me) || !online(&peer) {
        return Ok(json!({"accepted": false, "reason": "offline"}));
    }

    let pair = if character_id < peer_id {
        format!("{character_id}:{peer_id}")
    } else {
        format!("{peer_id}:{character_id}")
    };
    let now = chrono::Local::now().timestamp() as f64;
    {
        let mut seen = PEER_PROXIMITY_AT.lock();
        seen.retain(|_, at| now - *at < 3600.0);
        let cooldown = if bump { 120.0 } else { 900.0 };
        if seen.get(&pair).is_some_and(|at| now - *at < cooldown) {
            return Ok(json!({"accepted": false, "reason": "cooldown"}));
        }
    }

    // 共享事实：两边的世界账本各记一条，彼此的私有心智也各留一份素材。
    // 撞到/遇到室友是桌面上真实发生的事，值得被想起来，而不是一次无声的穿模。
    let my_name = me.name.clone();
    let peer_name = peer.name.clone();
    let (event_kind, mine, theirs) = if bump {
        (
            "peer_bump",
            format!("在桌面上和 {peer_name} 撞到了一起"),
            format!("在桌面上和 {my_name} 撞到了一起"),
        )
    } else {
        (
            "peer_nearby",
            format!("走到 {peer_name} 身边，两个人正好对上眼"),
            format!("{my_name} 走到你身边，两个人正好对上眼"),
        )
    };
    for (instance, id, text) in [(&me, character_id.as_str(), &mine), (&peer, peer_id.as_str(), &theirs)] {
        crate::memory::unified_event_ledger::register_world_event(
            event_kind,
            text,
            vec!["behavior".to_string(), "peer".to_string(), event_kind.to_string()],
            now,
            Some(id),
        );
        instance.brain.mind.push_working_memory(
            text.clone(),
            crate::mind::WorkingMemorySource::WorldEvent,
        );
        instance.brain.mind.request_thought_refresh();
    }
    let sentiment = if bump { 0.15 } else { 0.35 };
    // 桌宠之间偶遇/碰撞只更新跨角色社交关系与同伴互动内分泌，不得误改角色对用户的关系值
    let peer_delta = crate::psychology::social_state::deltas_from_cross_character_sentiment(sentiment);
    if let Err(err) = crate::psychology::social_state().apply_delta(&character_id, &peer_id, &peer_delta) {
        tracing::debug!("[peer_proximity] 更新同伴社交关系失败: {err}");
    }
    let peer_stimulus = crate::psychology::EndocrineStimulus::ConversationTurn {
        valence: sentiment,
        intensity: 0.2,
        is_peer: true,
    };
    me.brain.psychology.apply_endocrine_stimulus(peer_stimulus.clone());
    peer.brain.psychology.apply_endocrine_stimulus(peer_stimulus);

    if bump || !me.brain.proactive.autonomous_contact_allowed() {
        // 撞到只记这一次（去抖）；相遇但此刻不方便开口则不占用冷却，
        // 等角色状态恢复后还能真的打个招呼。
        if bump {
            PEER_PROXIMITY_AT.lock().insert(pair, now);
            return Ok(json!({"accepted": true, "spoken": false, "reason": "bump"}));
        }
        return Ok(json!({"accepted": false, "reason": "not_speaking"}));
    }
    PEER_PROXIMITY_AT.lock().insert(pair, now);
    crate::proactive::peer_social::record_pair_initiated(&character_id, &peer_id, now);

    let lang = me.brain.persona.get_language();
    let Some(prompt_step) = me.brain.chat_chain.as_ref().map(|chain| chain.prompt_step.clone()) else {
        return Ok(json!({"accepted": true, "spoken": false, "reason": "prompt_unavailable"}));
    };
    let router = Arc::clone(&me.brain.router);
    let source_id = character_id.clone();
    let target_id = peer_id.clone();
    let app_for_send = app.clone();
    let state_for_send = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        let Some(text) = crate::proactive::icebreaker::IcebreakerGenerator::generate_peer_greeting(
            &router,
            &prompt_step,
            &lang,
            &peer_name,
            &source_id,
        )
        .await
        else {
            tracing::debug!("[peer_proximity] 破冰生成失败，本次相遇保持安静");
            return;
        };
        let request = CrossCharacterRequest {
            source_id,
            target_id,
            message: text,
            source_message_id: None,
            stream_id: generate_cross_stream_id(),
        };
        if let Err(error) = CROSS_CHARACTER_BUS
            .send_autonomous(&app_for_send, &state_for_send, request)
            .await
        {
            tracing::warn!("[peer_proximity] 破冰投递失败: {error}");
        }
    });
    Ok(json!({"accepted": true}))
}

/// 即时更新主动对话运行时配置（设置面板保存后调用，无需 reinitialize）
///
/// 从当前 AppConfig 读取 proactive 段并注入 ProactiveOrchestrator，
/// 让 enabled / tick_interval / idle_threshold / min_trigger_interval /
/// proactivity / enable_idle_trigger / enable_window_change_trigger /
/// enable_away_reminder 8 个字段立即影响后续 tick。
#[tauri::command]
pub fn update_proactive_config(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let cfg = state.config.read().get_all().proactive.clone();
    if let Some(cid) = character_id {
        let brain = state.get_character(Some(&cid))?.brain;
        brain.proactive.set_config(cfg);
    } else {
        // 共享窗口（ConfigWindow）不指定角色时，更新所有角色的 proactive 配置
        let characters = state.characters.read();
        for instance in characters.values() {
            instance.brain.proactive.set_config(cfg.clone());
        }
    }
    Ok(())
}

/// 即时更新世界感知配置（设置面板保存后调用，无需 reinitialize）
///
/// 从当前 AppConfig 读取 world 段并注入 WorldStateProvider，
/// 让 enable / enable_weather / enable_inner_monologue /
/// latitude / longitude / sleep_start_hour / sleep_end_hour
/// 等字段立即生效。
/// 注意：`enable_memory_consolidation` 不在此列——它只在 Brain 构造时读取一次决定是否创建
/// MemoryConsolidator，实际靠 handleSave 中的 `reinitialize` 重建 Brain 生效。
/// - 关闭天气功能时同步清空天气缓存
/// - 总开关切换时启停活动日志后台线程
#[tauri::command]
pub fn update_world_config(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let cfg = state.config.read().get_all().world.clone();

    // 天气功能关闭时清空缓存，避免继续使用旧天气数据
    if !cfg.enable_weather {
        state.world_provider.clear_weather();
    }
    // 天气功能启用但还没注入天气源时（刚打开、或刚重启），自动注入
    if cfg.enable_weather && !state.world_provider.has_weather_source() {
        state.world_provider.set_weather_source(std::sync::Arc::new(crate::world::WeatherSource::new()));
    }
    // 更新全局共享的 WorldStateProvider 配置（跨角色只更新一次）
    state.world_provider.update_config(cfg.clone());

    // 各角色的 ActivityJournal 仍按角色独立启停（每角色独立的行为日志）
    // 同时：内心独白开关关闭时立即清空 current_thought 缓存（与当前想法共享同一滑块）
    let apply_journal = |brain: &crate::brain::brain::Brain| {
        let journal = brain.proactive.activity_journal().clone();
        if cfg.enable {
            journal.start();
        } else {
            journal.stop();
        }
        if !cfg.enable_inner_monologue {
            brain.mind.clear_current_thought();
        }
    };
    if let Some(cid) = character_id {
        let brain = state.get_character(Some(&cid))?.brain;
        apply_journal(&brain);
    } else {
        let characters = state.characters.read();
        for instance in characters.values() {
            apply_journal(&instance.brain);
        }
    }
    Ok(())
}

/// 自动检测设备地理位置（Windows 系统定位优先，IP 定位兜底）。
///
/// 检测成功后写入配置并更新 WorldStateProvider，返回 (纬度, 经度)。
/// 失败返回 None，用户可手动填写。
#[tauri::command]
pub async fn auto_detect_location(
    _character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Option<(f64, f64)>, String> {
    let location = crate::world::geolocation::detect_location().await;

    if let Some(ref info) = location {
        // 写入配置文件
        let cm = state.config.read();
        cm.set("world.latitude", json!(info.latitude))
            .map_err(|e| format!("保存纬度失败: {e}"))?;
        cm.set("world.longitude", json!(info.longitude))
            .map_err(|e| format!("保存经度失败: {e}"))?;
        cm.set("world.city", json!(info.city))
            .map_err(|e| format!("保存城市失败: {e}"))?;
        cm.set("world.region", json!(info.region))
            .map_err(|e| format!("保存地区失败: {e}"))?;
        cm.set("world.country", json!(info.country))
            .map_err(|e| format!("保存国家失败: {e}"))?;
        drop(cm);

        // 更新全局共享的 WorldStateProvider（地理位置为全局信息，跨角色只更新一次）
        let cfg = state.config.read().get_all().world.clone();
        state.world_provider.update_config(cfg);
        state.world_provider.set_location(crate::world::LocationSnapshot {
            latitude: info.latitude,
            longitude: info.longitude,
            city: info.city.clone(),
            region: info.region.clone(),
            country: info.country.clone(),
        });
    }

    Ok(location.map(|i| (i.latitude, i.longitude)))
}

/// Open Loop 检测的调用包装：从 brain 取出 router 后转发到 conversation 模块
async fn maybe_mark_open_loop(
    conv: &crate::conversation::Conversation,
    brain: &crate::brain::Brain,
) {
    crate::conversation::maybe_mark_open_loop(conv, &brain.memory, &brain.router).await;
}

/// 导出去向台账为 JSONL，作为离线评估集。
///
/// 每行包含角色、触发器、线程、来源、结果、原因码与折叠次数；
/// 不包含对话原文，可持续用真实运行数据回放「为什么说/为什么没说」。
#[tauri::command]
pub fn export_proactive_admission(
    character_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Value, String> {
    let ids: Vec<String> = match character_id {
        Some(id) => vec![id],
        None => state.characters.read().keys().cloned().collect(),
    };
    let dir = crate::utils::path::get_user_data_dir().join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建导出目录失败: {e}"))?;
    let path = dir.join(format!(
        "proactive_admission_{}.jsonl",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    ));
    let mut output = String::new();
    let mut count = 0usize;
    for id in &ids {
        for entry in crate::proactive::admission::dispositions(id) {
            let row = json!({
                "character_id": id,
                "id": entry.id,
                "at": entry.at,
                "trigger": entry.trigger,
                "thread": entry.thread,
                "origin": entry.origin,
                "outcome": entry.outcome,
                "reason": entry.reason,
                "detail": entry.detail,
                "count": entry.count,
            });
            output.push_str(&row.to_string());
            output.push('\n');
            count += 1;
        }
    }
    crate::utils::fs::write_atomic(&path, &output).map_err(|e| format!("写入导出文件失败: {e}"))?;
    Ok(json!({
        "path": path.to_string_lossy(),
        "characters": ids,
        "count": count,
    }))
}

#[cfg(test)]
mod topic_transport_tests {
    use super::*;
    use crate::proactive::{DeliveryChannel, ProactiveAction, ProactiveTrigger};

    #[test]
    fn concurrent_personal_openings_have_one_speaker_and_release_on_drop() {
        let now = chrono::Utc::now().timestamp() as f64 + 600.0;
        let permit = claim_user_thought("first", now).unwrap();
        assert!(claim_user_thought("second", now + 30.0).is_none());
        drop(permit);
        assert!(claim_user_thought("second", now + 31.0).is_some());
    }

    #[test]
    fn presentation_merges_duplicate_reminders_without_mixing_audiences() {
        let mut first = ProactiveAction::from_trigger(ProactiveTrigger::WorkNotice, "**报告好了**".into(), 10.0);
        first.work_notice_id = Some("report-a".into());
        first.expression = "happy".into();
        let mut second = first.clone();
        second.work_notice_id = Some("report-b".into());
        second.content = "报告好了".into();
        let mut reminder = ProactiveAction::from_trigger(ProactiveTrigger::Spontaneous, "还要取快递".into(), 12.0);
        reminder.wakeup_id = Some("pickup".into());
        let mut public = ProactiveAction::from_trigger(ProactiveTrigger::Spontaneous, "大家早".into(), 13.0);
        public.listener = Some("all".into());
        let mut private = ProactiveAction::from_trigger(ProactiveTrigger::WorkNotice, "私聊内容".into(), 14.0);
        private.delivery_channel = DeliveryChannel::ChatWindow;
        let actions = [first, public, second, reminder, private];
        let turns = presentation_turns(&actions, 20.0);
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[0].1, vec![0, 2, 3]);
        assert_eq!(turns[0].0.content, "报告好了\n\n还要取快递");
        assert_eq!(turns[0].0.expression, "happy");
        assert_eq!(turns[0].0.timestamp, 20.0);
        assert_eq!(turns[1].0.content, "大家早");
        assert!(turns[1].0.is_room_speech());
        assert_eq!(turns[2].0.content, "私聊内容");
        assert_eq!(turns[2].0.delivery_channel, DeliveryChannel::ChatWindow);
        assert_eq!(actions[0].timestamp, 10.0);
    }

    #[test]
    fn proactive_command_future_fits_ui_stack() {
        // Infer the returned future type without constructing application state
        // or executing a tick (which would touch user data and model APIs).
        fn future_size<F: std::future::Future>(
            _: impl FnOnce(Option<String>, State<'static, Arc<AppState>>, tauri::AppHandle, Value) -> F,
        ) -> usize {
            std::mem::size_of::<F>()
        }
        let command_bytes = future_size(proactive_tick);
        let tick_bytes = future_size(proactive_tick_inner);
        assert!(command_bytes < 4096, "UI command future grew to {command_bytes} bytes");
        assert!(command_bytes < tick_bytes, "tick state must stay outside the IPC future");
        println!("proactive_tick IPC future: {command_bytes} bytes; inner tick: {tick_bytes} bytes");
    }

    #[test]
    fn non_online_presence_reroutes_queued_bubbles() {
        for presence in [crate::presence::PresenceState::Busy, crate::presence::PresenceState::Rest, crate::presence::PresenceState::Offline] {
            let id = format!("presence-channel-{}", presence.as_str());
            let manager = &crate::conversation::CONVERSATION_MANAGER;
            manager.force_new_session("user", &id, "same topic");
            manager.set_user_channel(&id, "direct");
            let mut actions = vec![ProactiveAction::from_trigger(ProactiveTrigger::Spontaneous, "hello".into(), 0.0)];
            retain_topic_channel(&id, presence, &mut actions);
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].delivery_channel, DeliveryChannel::ChatWindow);
            assert_eq!(manager.user_channel(&id).as_deref(), Some("wechat"));
            manager.close_pair_with_reason("user", &id, crate::conversation::CloseReason::Natural);
        }
    }

    #[test]
    fn queued_text_cannot_switch_a_spoken_topic() {
        let id = "channel-queue-test";
        let manager = &crate::conversation::CONVERSATION_MANAGER;
        manager.force_new_session("user", id, "same topic");
        manager.set_user_channel(id, "direct");
        let spoken = ProactiveAction::from_trigger(ProactiveTrigger::Spontaneous, "spoken".into(), 0.0);
        let mut text = spoken.clone();
        text.delivery_channel = DeliveryChannel::ChatWindow;
        let mut actions = vec![text.clone(), spoken];
        retain_topic_channel(id, crate::presence::PresenceState::Online, &mut actions);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].delivery_channel, DeliveryChannel::Bubble);
        manager.close_pair_with_reason("user", id, crate::conversation::CloseReason::Natural);
        let mut new_topic = vec![text];
        retain_topic_channel(id, crate::presence::PresenceState::Online, &mut new_topic);
        assert_eq!(new_topic.len(), 1);
    }

    #[test]
    fn room_speech_stays_public_while_present_and_drops_if_the_pet_leaves() {
        use crate::presence::PresenceState;
        let id = "room-queue-test";
        let manager = &crate::conversation::CONVERSATION_MANAGER;
        manager.force_new_session("user", id, "same topic");
        manager.set_user_channel(id, "direct");
        let mut action = ProactiveAction::from_trigger(ProactiveTrigger::Spontaneous, "hello, everyone".into(), 0.0);
        action.listener = Some("all".into());
        let mut actions = vec![action];
        retain_topic_channel(id, PresenceState::Busy, &mut actions);
        assert!(actions[0].is_room_speech());
        let meta = proactive_speech_metadata(&actions[0], id, "session", &[id.into(), "peer".into()]);
        assert_eq!(meta["listener"], "all");
        assert_eq!(meta["channel"], "broadcast");
        assert_eq!(meta["audience"], json!(["user", id, "peer"]));
        retain_topic_channel(id, PresenceState::Rest, &mut actions);
        assert!(actions.is_empty());
        manager.close_pair_with_reason("user", id, crate::conversation::CloseReason::Natural);
    }
}
