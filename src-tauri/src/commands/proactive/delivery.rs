//! Both manual drains and background ticks use the same delivery and acknowledgement path.
use crate::proactive::arbitration::{mark_spoken_frequency, persist_arbitration_state, LAST_SPOKEN, LAST_SPOKEN_TEXT};
use crate::chat_delivery::deliver_chat_message;
use crate::messages::MessageMeta;
use crate::proactive::delivery::{Availability, Decision, TopicRoute};
use crate::proactive::{DeliveryChannel, ProactiveAction};
use crate::state::AppState;
use crate::types::response::ChatMessage;
use serde_json::{json, Value};
use tauri::Emitter;

pub(super) fn retain_topic_channel(
    char_id: &str,
    presence: crate::presence::PresenceState,
    messages: &mut Vec<ProactiveAction>,
) {
    if messages.is_empty() {
        return;
    }
    let brain = crate::character_registry::get_brain(char_id);
    let manager = &crate::conversation::CONVERSATION_MANAGER;
    let mut route = TopicRoute::new(
        presence == crate::presence::PresenceState::Online,
        presence.is_in_presence(),
        messages.iter().any(ProactiveAction::is_room_speech),
        manager.user_channel(char_id).as_deref(),
    );
    if route.force_private {
        for action in messages.iter_mut().filter(|a| {
            a.listener
                .as_deref()
                .is_none_or(|listener| listener == "user")
        }) {
            action.delivery_channel = DeliveryChannel::ChatWindow;
        }
        manager.set_user_channel(char_id, "wechat");
    }
    let now = chrono::Utc::now().timestamp() as f64;
    messages.retain(|a| {
        let invalid = brain
            .as_ref()
            .is_some_and(|brain| !brain.mind.personal.contact_allowed(&a.content))
            || a.wakeup_id.as_deref().is_some_and(|id| {
                !crate::proactive::wakeup::get_scheduler(char_id).is_due(id, now)
            });
        // Never move a private message into the room after a channel switch.
        if invalid || !route.accept(a.delivery_channel, a.is_room_speech()) {
            if let Some(brain) = &brain {
                brain.proactive.ack_outbox(a);
            }
            return false;
        }
        true
    });
}

pub(super) fn proactive_speech_metadata(
    action: &ProactiveAction,
    speaker: &str,
    session_id: &str,
    room: &[String],
) -> Value {
    let (channel, listener, source) = if action.is_room_speech() {
        ("broadcast", "all", "broadcast")
    } else if action.delivery_channel == DeliveryChannel::ChatWindow {
        ("wechat", "user", "direct")
    } else {
        ("proactive", "user", "direct")
    };
    let mut metadata = json!({
        "channel": channel, "speaker": speaker, "listener": listener, "perspective": "speaker",
        "knowledge_source": source, "session_id": session_id,
    });
    if action.is_room_speech() {
        crate::spoken_turn::set_room_audience(&mut metadata, room);
    }
    metadata
}

fn begin_spoken_session(char_id: &str, action: &ProactiveAction) -> String {
    let manager = &crate::conversation::CONVERSATION_MANAGER;
    let session = manager
        .start_or_continue("user", char_id, &action.content)
        .unwrap_or_else(|| manager.force_new_session("user", char_id, &action.content));
    manager.set_user_channel(char_id, "direct");
    session.id
}

fn deliverable_proactive_action(action: &ProactiveAction) -> bool {
    if action.trigger == "system_pressure" || action.trigger == "pressure" {
        return false;
    }
    if action
        .work_notice_id
        .as_deref()
        .is_some_and(|id| !crate::brain::work_notices::global().has_alert(id))
    {
        return false;
    }

    !action.content.trim().is_empty()
        && (!matches!(action.content_type, crate::proactive::ContentType::Share)
            || action.value_score.unwrap_or(0.0) >= crate::proactive::SHARE_VALUE_THRESHOLD)
}

/// One decision for both tick and manual drain. Claimed entries must either
/// reach the user, return to pending, or be explicitly retired.
pub(super) fn prepare_user_delivery(
    state: &AppState,
    brain: &crate::brain::Brain,
    messages: &mut Vec<ProactiveAction>,
) {
    if messages.is_empty() {
        return;
    }
    let now = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
    let quiet = crate::companion_runtime::quiet_reason(state);
    let user_turn = state.session_coordinator.any_user_turn_active();
    let typing = crate::companion_runtime::chat_input_active();
    let playing = state.playback_gate.is_playing();
    let unavailable = quiet.is_some()
        || user_turn
        || brain.self_state.snapshot().should_lay_low()
        || state.world_provider.environment.contact_suppressed(now)
        || crate::utils::get_system_idle_seconds()
            .is_some_and(|idle| idle > brain.proactive.away_threshold_seconds() as f64)
        || !crate::conversation::CONVERSATION_MANAGER.allows_new_user_topic(&brain.char_id);
    let availability = Availability {
        user_turn,
        typing,
        do_not_disturb: quiet == Some("do_not_disturb"),
        playing,
        unavailable_for_openers: unavailable,
    };
    let mut deferred = Vec::new();
    messages.retain(|action| {
        let valid = deliverable_proactive_action(action)
            && !crate::utils::strip_markdown_syntax(&action.content)
                .trim()
                .is_empty();
        match availability.decide(
            action.delivery_channel,
            action.is_unprompted(),
            valid,
            || brain.proactive.optional_delivery_allowed(action, now),
        ) {
            Decision::Deliver => return true,
            Decision::Defer => deferred.push(action.clone()),
            Decision::Retire => brain.proactive.ack_outbox(action),
        }
        false
    });
    // Don't bundle a casual opener with an expected result or another opener.
    let mut occupied = messages
        .iter()
        .chain(&deferred)
        .any(|action| !action.is_unprompted());
    messages.retain(|action| {
        if !action.is_unprompted() {
            return true;
        }
        if occupied {
            brain.proactive.ack_outbox(action);
            return false;
        }
        occupied = true;
        true
    });
    brain.proactive.requeue_messages(deferred);
    retain_topic_channel(&brain.char_id, brain.presence.current(), messages);
}

/// One presentation per channel and audience. Keep the original indices so
/// two distinct promises with identical wording still get separate receipts.
pub(super) fn presentation_turns(
    actions: &[ProactiveAction],
    spoken_at: f64,
) -> Vec<(ProactiveAction, Vec<usize>)> {
    let mut groups: Vec<((DeliveryChannel, bool), Vec<usize>)> = Vec::new();
    for (i, action) in actions.iter().enumerate() {
        let scope = (action.delivery_channel, action.is_room_speech());
        match groups.iter_mut().find(|(key, _)| *key == scope) {
            Some((_, idxs)) => idxs.push(i),
            None => groups.push((scope, vec![i])),
        }
    }
    groups
        .into_iter()
        .filter_map(|(_, indices)| {
            let mut parts: Vec<String> = Vec::new();
            for &i in &indices {
                let clean = crate::utils::strip_markdown_syntax(&actions[i].content);
                let clean = clean.trim().to_string();
                if !clean.is_empty() && !parts.contains(&clean) {
                    parts.push(clean);
                }
            }
            if parts.is_empty() {
                return None;
            }
            let mut turn = actions[indices[0]].clone();
            turn.content = parts.join("\n\n");
            turn.timestamp = spoken_at;
            Some((turn, indices))
        })
        .collect()
}

/// History, bubbles and TTS must use exactly the same visible turns. Session
/// IDs still correspond one-to-one to the original actions used for memory.
pub(super) fn deliver_user_messages_merged(
    app: &tauri::AppHandle,
    state: &AppState,
    brain: &crate::brain::Brain,
    actions: &[ProactiveAction],
    spoken_at: f64,
    room: &[String],
) -> Result<(Vec<String>, Vec<ProactiveAction>), String> {
    let char_id = brain.char_id.as_str();
    let mut sessions = vec![String::new(); actions.len()];
    let mut visible = vec![false; actions.len()];
    let mut presented = Vec::new();
    for (turn, indices) in presentation_turns(actions, spoken_at) {
        visible[indices[0]] = true;
        let session_id = if turn.delivery_channel == DeliveryChannel::ChatWindow {
            match deliver_chat_message(app, char_id, &turn.content) {
                Ok(session) => session,
                Err(error) => {
                    brain.proactive.requeue_messages(actions.to_vec());
                    return Err(error);
                }
            }
        } else {
            let session_id = begin_spoken_session(char_id, &turn);
            let mut m = ChatMessage::assistant(&turn.content);
            m.timestamp =
                chrono::DateTime::from_timestamp_millis((spoken_at * 1000.0).round() as i64)
                    .map(|time| time.with_timezone(&chrono::Local));
            m.meta = Some(
                MessageMeta::assistant().with_channel(if turn.is_room_speech() {
                    "broadcast"
                } else {
                    "proactive"
                }),
            );
            let mut metadata = proactive_speech_metadata(&turn, char_id, &session_id, room);
            metadata["utterance_id"] = json!(uuid::Uuid::new_v4().to_string());
            brain
                .dialogue
                .record_in_session(m.clone(), metadata.clone(), Some(session_id.clone()));
            if turn.is_room_speech() {
                metadata["perspective"] = json!("observer");
                for id in room.iter().filter(|id| id.as_str() != char_id) {
                    if let Ok(peer) = state.get_character(Some(id)) {
                        peer.brain
                            .dialogue
                            .add_message_with_metadata(m.clone(), metadata.clone());
                    }
                }
            } else {
                crate::spoken_turn::record_desktop_speech(
                    char_id,
                    (spoken_at * 1000.0).round() as i64,
                    &turn.content,
                );
            }
            session_id
        };
        for i in indices {
            sessions[i] = session_id.clone();
        }
        presented.push(turn);
    }
    acknowledge_delivery(app, brain, actions, &presented, &visible, spoken_at);
    Ok((sessions, presented))
}

// Only acknowledge obligations once their presentation succeeded. Different
// promises with identical wording still need independent outbox receipts.
fn acknowledge_delivery(
    app: &tauri::AppHandle,
    brain: &crate::brain::Brain,
    actions: &[ProactiveAction],
    presented: &[ProactiveAction],
    visible: &[bool],
    spoken_at: f64,
) {
    let char_id = brain.char_id.as_str();
    for (i, action) in actions.iter().enumerate() {
        brain
            .proactive
            .record_delivered(action, spoken_at, visible[i]);
        if visible[i] && action.is_unprompted() {
            use crate::proactive::admission::{self, Outcome, Reason, TriggerEvent};
            if let Some(trigger) = crate::proactive::ProactiveTrigger::all()
                .into_iter()
                .find(|trigger| trigger.as_str() == action.trigger)
            {
                admission::record(
                    char_id,
                    &TriggerEvent::new(trigger, action.timestamp),
                    Outcome::Delivered,
                    Reason::Ok,
                    trigger.as_str(),
                    spoken_at,
                );
            }
        }
        if action.trigger == "spontaneous" && !action.is_solicited() {
            brain
                .mind
                .record_opportunity_delivered(&action.content, spoken_at);
        }
        if let Some(notice_id) = &action.work_notice_id {
            crate::brain::work_notices::global().acknowledge_alert(notice_id);
        }
        if let Some(wakeup_id) = &action.wakeup_id {
            crate::proactive::wakeup::get_scheduler(char_id).acknowledge(wakeup_id);
        }
    }
    if !actions.is_empty() {
        LAST_SPOKEN.write().insert(char_id.to_owned(), spoken_at);
        let text = presented
            .iter()
            .map(|turn| turn.content.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        LAST_SPOKEN_TEXT
            .write()
            .insert(char_id.to_owned(), text.chars().take(80).collect());
        if actions.iter().any(|action| action.is_unprompted()) {
            mark_spoken_frequency(char_id);
            brain.self_state.record_proactive_initiative();
            if let Err(e) = brain.self_state.persist() {
                tracing::warn!("[SelfState:{}] 持久化失败: {}", char_id, e);
            }
        }
        let _ = app.emit(
            "proactive:spoken",
            json!({ "character_id": char_id, "timestamp": spoken_at }),
        );
        persist_arbitration_state();
    }
}
