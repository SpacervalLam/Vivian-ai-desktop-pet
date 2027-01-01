//! Delivery to other characters, including duplicate suppression and bounded follow-ups.
use crate::cross_character::{
    generate_cross_stream_id, CrossCharacterRequest, CROSS_CHARACTER_BUS,
};
use crate::state::AppState;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use std::sync::Arc;

/// 跨角色对向互发去重窗口（秒）：一方刚向室友发起跨角色交流后，对方在此窗口内
/// 不再反向发起，避免两个角色的 tick 并行时互相说同一件事。
const CROSS_MUTUAL_DEDUP_SECS: f64 = 180.0;

/// 最近投递的跨角色发起：key = (发起方, 接收方)，value = 投递时间戳。
static RECENT_CROSS_INITIATION: Lazy<RwLock<std::collections::HashMap<(String, String), f64>>> =
    Lazy::new(|| RwLock::new(std::collections::HashMap::new()));

/// 投递跨角色消息给第一个在线室友
///
/// 从 `proactive_tick` 的 leader 和非 leader 路径抽取的公共逻辑。
/// 跨角色消息通过 `CROSS_CHARACTER_BUS` 发送，不写入对话历史/记忆/LAST_SPOKEN。
pub(crate) async fn deliver_cross_character_messages(
    app: &tauri::AppHandle,
    state: &Arc<AppState>,
    char_id: &str,
    cross_messages: Vec<crate::proactive::ProactiveAction>,
) {
    if cross_messages.is_empty() {
        return;
    }
    let mut deferred = Vec::new();
    for msg in &cross_messages {
        if crate::companion_runtime::quiet_reason(state).is_some() {
            break;
        }
        let Ok(source) = state.get_character(Some(char_id)) else {
            break;
        };
        if !msg.peer_social_spark
            && !source
                .brain
                .mind
                .peer_draft_is_current(&msg.content, chrono::Utc::now().timestamp())
        {
            continue;
        }
        let source_allowed = state.characters.read().get(char_id).is_some_and(|source| {
            *source.online.read()
                && source.brain.proactive.autonomous_contact_allowed()
                && source.brain.presence.current() == crate::presence::PresenceState::Online
        });
        if !source_allowed {
            break;
        }
        let target = {
            // Never redirect a composed message to another character if the original leaves.
            // 指定了 listener 就只投给它；未指定时选关系最近的在线同伴，而不是随机第一个。
            let characters = state.characters.read();
            let eligible = |id: &str, inst: &crate::state::CharacterInstance| {
                id != char_id
                    && *inst.online.read()
                    && inst.brain.presence.current() == crate::presence::PresenceState::Online
            };
            let selected = if let Some(listener) = msg.listener.as_deref() {
                characters
                    .iter()
                    .find(|(id, inst)| eligible(id, inst) && id.as_str() == listener)
                    .map(|(id, inst)| (id.clone(), inst.name.clone()))
            } else {
                let social = crate::psychology::social_state::social_state();
                characters
                    .iter()
                    .filter(|(id, inst)| eligible(id, inst))
                    .max_by(|(a, _), (b, _)| {
                        let ia = social.get_pair(char_id, a).intimacy;
                        let ib = social.get_pair(char_id, b).intimacy;
                        ia.partial_cmp(&ib).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(id, inst)| (id.clone(), inst.name.clone()))
            };
            drop(characters);
            selected
        };
        if let Some((target_id, _)) = target {
            if state.is_factory_reset_in_progress() || state.is_rebuild_in_progress() {
                deferred.push(msg.clone());
                continue;
            }
            if msg.content.trim().is_empty() {
                tracing::info!(
                    "[Proactive:{}] 跨角色空文本消息，跳过发送: trigger={}",
                    char_id,
                    msg.trigger
                );
                continue;
            }
            // 对向互发去重：室友刚向本角色发起过跨角色交流时，本角色不再反向发起，
            // 否则两边的 tick 会各自把同一件事当成新鲜事对着说一遍。
            let claim_ts = chrono::Utc::now().timestamp() as f64;
            let reverse_initiated = {
                let mut recent = RECENT_CROSS_INITIATION.write();
                recent.retain(|_, ts| claim_ts - *ts < CROSS_MUTUAL_DEDUP_SECS);
                let reverse = recent
                    .get(&(target_id.clone(), char_id.to_string()))
                    .is_some();
                if !reverse {
                    recent.insert((char_id.to_string(), target_id.clone()), claim_ts);
                }
                reverse
            };
            if reverse_initiated {
                source.brain.proactive.ack_outbox(msg);
                tracing::info!(
                    "[Proactive:{}] 跳过对向互发：{} 刚向本角色发起过跨角色交流",
                    char_id,
                    target_id
                );
                continue;
            }
            let stream_id = generate_cross_stream_id();
            let req = CrossCharacterRequest {
                source_id: char_id.to_string(),
                target_id: target_id.clone(),
                message: msg.content.clone(),
                source_message_id: None,
                stream_id,
            };
            match CROSS_CHARACTER_BUS.send_autonomous(app, state, req).await {
                Ok(reply) => {
                    if reply.message_id.is_some() {
                        if let Ok(source) = state.get_character(Some(char_id)) {
                            source.brain.mind.record_opportunity_delivered(
                                &msg.content,
                                chrono::Utc::now().timestamp() as f64,
                            );
                            source.brain.proactive.ack_outbox(msg);
                        }
                    }
                    tracing::info!(
                        "[Proactive:{}] 跨角色对话 → {}: {:?} | 回复: {:?}",
                        char_id,
                        target_id,
                        msg.content,
                        reply
                    );
                    // Path B 续聊：由 PeerExchangePacer 控制有界多轮微对话（最多 2-3 拍）与拟人停顿。
                    // 任何一拍前若用户切回聊天、进入安静模式或下一位社交电量不足，立即自然收束。
                    let init_next_battery = state
                        .get_character(Some(char_id))
                        .map(|inst| inst.brain.mind.own_life.social_battery())
                        .unwrap_or(0.75);
                    let init_user_present = state
                        .get_character(Some(char_id))
                        .map(|inst| inst.brain.proactive.is_user_present_cached())
                        .unwrap_or(true);
                    if crate::proactive::PeerExchangePacer::should_continue_hop(
                        1,
                        reply.should_continue,
                        &reply.response_mode,
                        &reply.reply,
                        init_next_battery,
                        init_user_present,
                    ) {
                        let app_clone = app.clone();
                        let state_clone = state.clone();
                        let mut cur_source = target_id.clone();
                        let mut cur_target = char_id.to_string();
                        let mut cur_reply = reply;
                        tokio::spawn(async move {
                            let mut hop: u8 = 1;
                            loop {
                                let delay_ms = crate::proactive::PeerExchangePacer::pacing_delay_ms(
                                    hop,
                                    cur_reply.reply.chars().count(),
                                );
                                tokio::time::sleep(std::time::Duration::from_millis(delay_ms))
                                    .await;
                                if crate::companion_runtime::quiet_reason(&state_clone).is_some()
                                    || crate::companion_runtime::chat_input_active()
                                    || !crate::world::environment_agent::allows_peer_contact(
                                        &state_clone,
                                        &cur_source,
                                        &cur_target,
                                    )
                                {
                                    break;
                                }
                                let followup_req = CrossCharacterRequest {
                                    source_id: cur_source.clone(),
                                    target_id: cur_target.clone(),
                                    message: cur_reply.reply.clone(),
                                    source_message_id: cur_reply.message_id.clone(),
                                    stream_id: generate_cross_stream_id(),
                                };
                                match CROSS_CHARACTER_BUS
                                    .send_autonomous(&app_clone, &state_clone, followup_req)
                                    .await
                                {
                                    Ok(next_reply) => {
                                        hop = hop.saturating_add(1);
                                        std::mem::swap(&mut cur_source, &mut cur_target);
                                        let next_battery = state_clone
                                            .get_character(Some(&cur_target))
                                            .map(|inst| inst.brain.mind.own_life.social_battery())
                                            .unwrap_or(0.5);
                                        let user_present = state_clone
                                            .get_character(Some(&cur_target))
                                            .map(|inst| {
                                                inst.brain.proactive.is_user_present_cached()
                                            })
                                            .unwrap_or(true);
                                        if !crate::proactive::PeerExchangePacer::should_continue_hop(
                                            hop,
                                            next_reply.should_continue,
                                            &next_reply.response_mode,
                                            &next_reply.reply,
                                            next_battery,
                                            user_present,
                                        ) {
                                            break;
                                        }
                                        cur_reply = next_reply;
                                    }
                                    Err(_) => break,
                                }
                            }
                        });
                    }
                }
                Err(e) => {
                    // Autonomous send now only accepts into durable mail. An error
                    // means it was not accepted; keep the same draft and identity.
                    // 同时撤销互发占位：本次未送达，不该压制对方的反向发起。
                    let mut recent = RECENT_CROSS_INITIATION.write();
                    if recent
                        .get(&(char_id.to_string(), target_id.clone()))
                        .is_some_and(|ts| (*ts - claim_ts).abs() < f64::EPSILON)
                    {
                        recent.remove(&(char_id.to_string(), target_id.clone()));
                    }
                    drop(recent);
                    deferred.push(msg.clone());
                    tracing::warn!(
                        "[Proactive:{}] 跨角色对话失败 → {}: {}",
                        char_id,
                        target_id,
                        e
                    );
                }
            }
        } else {
            deferred.push(msg.clone());
            tracing::debug!(character = char_id, listener = ?msg.listener,
                "跨角色消息原定对象不在线，暂缓并保留原对象");
        }
    }
    if !deferred.is_empty() {
        if let Ok(source) = state.get_character(Some(char_id)) {
            source.brain.proactive.requeue_messages(deferred);
        }
    }
}
