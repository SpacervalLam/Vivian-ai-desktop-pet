//! 对话历史是原始发言的唯一来源；同一会话在 UI 与巩固中共用此投影。
use super::conversation_semantics::{assess_boundary, BoundaryCandidate, BoundaryDecision};
use crate::dialogue::HistoryEntry;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConversationTurn {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utterance_id: Option<String>,
    pub speaker: String,
    pub listener: String,
    pub text: String,
    pub timestamp: f64,
    pub channel: String,
    #[serde(default)] pub knowledge_source: String,
    #[serde(default)] pub observer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker: Option<serde_json::Value>,
    /// 图片消息在 `<user_data_dir>` 下的相对路径（如 `images/xxx.png`）。
    /// 与识图描述一起透出，让记忆页直接展示「这张图说了什么」并能回看原图，
    /// 而不是只有一行 `📷 [图片]` 占位。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_description: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationRecord {
    pub id: String,
    pub source_session_id: Option<String>,
    pub title: String,
    pub participants: Vec<String>,
    pub channels: Vec<String>,
    pub started_at: f64,
    pub ended_at: f64,
    pub turns: Vec<ConversationTurn>,
}

fn meta_str<'a>(entry: &'a HistoryEntry, key: &str) -> Option<&'a str> {
    entry
        .metadata
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|v| !v.trim().is_empty())
}

/// Legacy reverse deliveries saved one brain record and one bus mirror with
/// different UUIDs. Only collapse that adjacent, same-session provenance pair.
fn legacy_cross_mirror(previous: &HistoryEntry, entry: &HistoryEntry) -> bool {
    if meta_str(previous, "utterance_id").is_some() || meta_str(entry, "utterance_id").is_some() {
        return false;
    }
    let session = |e: &HistoryEntry| meta_str(e, "session_id").map(str::to_string)
        .or_else(|| e.session_id.clone());
    let origin = |e: &HistoryEntry| {
        if meta_str(e, "content_type") == Some("dialogue_turn")
            && meta_str(e, "conversation_id").is_some() { 1 }
        else if meta_str(e, "content_type").is_none()
            && meta_str(e, "knowledge_source") == Some("heard") { 2 }
        else { 0 }
    };
    let a = origin(previous);
    let b = origin(entry);
    a != 0 && b != 0 && a != b
        && meta_str(previous, "channel") == Some("cross_character")
        && meta_str(entry, "channel") == Some("cross_character")
        && session(previous).is_some() && session(previous) == session(entry)
        && previous.role == entry.role
        && meta_str(previous, "speaker").is_some()
        && meta_str(previous, "speaker") == meta_str(entry, "speaker")
        && meta_str(previous, "listener").is_some()
        && meta_str(previous, "listener") == meta_str(entry, "listener")
        && crate::cross_character::parse_any_speaker_prefix(&previous.content).0
            == crate::cross_character::parse_any_speaker_prefix(&entry.content).0
        && previous.metadata.get("sticker") == entry.metadata.get("sticker")
        && (0.0..=30.0).contains(&(entry.timestamp - previous.timestamp))
}

/// Runtime session IDs describe response scheduling, not human conversation episodes.
pub fn build_conversations(history: &[HistoryEntry], character: &str) -> Vec<ConversationRecord> {
    project_conversations(history, character, &HashMap::new()).0
}

pub fn project_conversations(
    history: &[HistoryEntry],
    character: &str,
    decisions: &HashMap<String, BoundaryDecision>,
) -> (Vec<ConversationRecord>, Vec<BoundaryCandidate>) {
    let mut entries: Vec<_> = history.iter().collect();
    entries.sort_by(|a, b| {
        a.timestamp
            .total_cmp(&b.timestamp)
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut seen = HashSet::new();
    let mut groups: Vec<ConversationRecord> = Vec::new();
    let mut active: HashMap<String, usize> = HashMap::new();
    let mut lanes: HashMap<String, Vec<ConversationTurn>> = HashMap::new();
    let mut candidates = Vec::new();
    let mut candidate_positions = Vec::new();
    let mut previous_entry = None;
    for entry in entries {
        if !matches!(entry.role.as_str(), "user" | "assistant")
            || !seen.insert(meta_str(entry, "utterance_id").unwrap_or(&entry.id).to_string())
            || matches!(
                meta_str(entry, "content_type"),
                Some("response_status" | "exchange_record" | "internal_directive")
            )
            || entry.metadata["memory_disabled"] == true
            || (entry.content.trim().is_empty() && entry.metadata.get("sticker").is_none())
        {
            continue;
        }
        if previous_entry.is_some_and(|previous| legacy_cross_mirror(previous, entry)) { continue; }
        previous_entry = Some(entry);
        let text = if meta_str(entry, "utterance_format") == Some("plain") { entry.content.clone() }
            else { crate::cross_character::parse_any_speaker_prefix(&entry.content).0 };
        let normalize_person = |person: &str| match person.to_lowercase().as_str() {
            "i" | "me" => character.to_string(),
            "everyone" => "all".into(),
            other => other.into(),
        };
        let speaker = normalize_person(meta_str(entry, "speaker").unwrap_or(
            if entry.role == "user" {
                "user"
            } else {
                character
            },
        ));
        let listener =
            normalize_person(meta_str(entry, "listener").unwrap_or(if speaker == "user" {
                character
            } else {
                "user"
            }));
        let mut participants = BTreeSet::from([speaker.clone()]);
        let audience = entry.metadata["audience"].as_array();
        if listener == "all" {
            if let Some(audience) = audience { participants.extend(audience.iter().filter_map(|v| v.as_str()).map(normalize_person)); }
        } else {
            participants.insert(listener.clone());
        }
        // Shared room history can be merged across pets, so keep private exchanges out of it.
        let in_room = listener == "all" && meta_str(entry, "channel") == Some("broadcast") && audience.is_some();
        let lane = if in_room {
            "room".to_string()
        } else if participants.contains("user") || listener == "all" {
            "user".to_string()
        } else {
            participants.iter().cloned().collect::<Vec<_>>().join(",")
        };
        let is_image = meta_str(entry, "kind") == Some("image");
        let turn = ConversationTurn {
            id: entry.id.clone(),
            utterance_id: meta_str(entry, "utterance_id").map(str::to_owned),
            speaker,
            listener,
            text,
            timestamp: entry.timestamp,
            channel: meta_str(entry, "channel").unwrap_or("direct").into(),
            sticker: entry.metadata.get("sticker").cloned(),
            image_path: is_image
                .then(|| meta_str(entry, "image_path").map(str::to_owned))
                .flatten(),
            visual_description: is_image
                .then(|| meta_str(entry, "visual_description").map(str::to_owned))
                .flatten(),
            knowledge_source: meta_str(entry, "knowledge_source").unwrap_or("unspecified").into(),
            observer_id: meta_str(entry, "observer_id").map(str::to_owned),
        };
        let context = lanes.entry(lane.clone()).or_default();
        let explicit_new = entry.metadata["conversation_boundary"] == "new";
        let mut split = explicit_new;
        if let Some(candidate) = assess_boundary(context, &turn) {
            let reviewed = decisions
                .get(&turn.id)
                .filter(|decision| decision.fingerprint == candidate.fingerprint);
            split |= reviewed
                .map(|decision| decision.starts_new)
                .unwrap_or(candidate.fallback_new);
            if reviewed.is_none_or(|decision| !decision.settled) && !explicit_new {
                candidate_positions.push((candidates.len(), lane.clone(), context.len()));
                candidates.push(candidate);
            }
        }
        let idx = match active.get(&lane).copied().filter(|_| !split) {
            Some(idx) => idx,
            None => {
                let idx = groups.len();
                groups.push(ConversationRecord {
                    id: format!("conversation:{character}:{}", entry.id),
                    source_session_id: meta_str(entry, "session_id")
                        .or(entry.session_id.as_deref())
                        .map(str::to_string),
                    title: String::new(),
                    participants: vec![],
                    channels: vec![],
                    started_at: entry.timestamp,
                    ended_at: entry.timestamp,
                    turns: vec![],
                });
                active.insert(lane, idx);
                idx
            }
        };
        let group = &mut groups[idx];
        group.ended_at = entry.timestamp;
        let mut combined: BTreeSet<String> = group.participants.iter().cloned().collect();
        combined.extend(participants);
        group.participants = combined.into_iter().collect();
        let names: Vec<String> = group
            .participants
            .iter()
            .filter(|p| p.as_str() != character)
            .map(|p| match p.as_str() {
                "user" => "你".to_string(),
                other => crate::cross_character::display_name(other),
            })
            .collect();
        group.title = if in_room {
            if group.participants.len() > 2 { "多人闲聊" } else { "房间闲聊" }.into()
        } else {
            format!("与{}的对话", names.join("、"))
        };
        if !group.channels.contains(&turn.channel) {
            group.channels.push(turn.channel.clone());
        }
        group.turns.push(turn.clone());
        context.push(turn);
    }
    // Right-side replies help resolve delayed answers and actual new openings. Only raw turns.
    for (candidate_idx, lane, position) in candidate_positions {
        if let Some(turns) = lanes.get(&lane) {
            candidates[candidate_idx].after = turns[position..].iter().take(3).cloned().collect();
        }
    }
    candidates.retain(|candidate| {
        decisions
            .get(&candidate.message_id)
            .filter(|decision| decision.fingerprint == candidate.fingerprint)
            .is_none_or(|decision| {
                !decision.settled && candidate.after.len() > decision.reviewed_after
            })
    });
    (groups, candidates)
}

/// Rebuild derived references from stable original message IDs after regrouping.
/// Returns true when an obsolete summary must leave the retrieval index.
pub fn refresh_derived_links(
    item: &mut super::types::MemoryItem,
    valid: &HashSet<&str>,
    owners: &HashMap<&str, &str>,
) -> bool {
    derived_link_changes(item, valid, owners).is_some_and(|changes| changes.apply(item))
}

/// An unchanged projection must not clone memory bodies while holding the write lock.
pub fn updated_derived_links(
    item: &super::types::MemoryItem,
    valid: &HashSet<&str>,
    owners: &HashMap<&str, &str>,
) -> Option<(super::types::MemoryItem, bool)> {
    let changes = derived_link_changes(item, valid, owners)?;
    let mut updated = item.clone();
    let retired = changes.apply(&mut updated);
    Some((updated, retired))
}

struct DerivedLinkChanges {
    retired: bool,
    conversation: Option<String>,
    evidence: Vec<(usize, String)>,
}

impl DerivedLinkChanges {
    fn apply(self, item: &mut super::types::MemoryItem) -> bool {
        if self.retired {
            item.consolidated = true;
            item.metadata["index_active"] = serde_json::json!(false);
            item.metadata["superseded_by_grouping"] = serde_json::json!(true);
        }
        if let Some(id) = self.conversation { item.metadata["conversation_id"] = serde_json::json!(id); }
        for (index, id) in self.evidence {
            item.metadata["evidence_sources"][index]["conversation_id"] = serde_json::json!(id);
        }
        self.retired
    }
}

fn derived_link_changes(
    item: &super::types::MemoryItem,
    valid: &HashSet<&str>,
    owners: &HashMap<&str, &str>,
) -> Option<DerivedLinkChanges> {
    let expected = item.metadata["conversation_id"].as_str().unwrap_or("");
    let moved = |ids: &serde_json::Value| ids.as_array().is_some_and(|ids| {
        ids.iter().filter_map(|id| id.as_str()).any(|id| owners.get(id).copied() != Some(expected))
    });
    let retired = item.metadata["source"] == "session_consolidation"
        && !item.consolidated
        && (!valid.contains(expected) || moved(&item.metadata["source_message_ids"])
            || item.metadata["summary_parts"].as_array().is_some_and(|parts| parts.iter()
                .filter_map(|p| p["slices"].as_array()).flatten()
                .filter_map(|s| s["message_id"].as_str()).any(|id| owners.get(id).copied() != Some(expected))));
    let mut changes = DerivedLinkChanges { retired, conversation: None, evidence: Vec::new() };
    if super::kinds::kind(item) == super::kinds::RecordKind::Fact {
        let locate = |meta: &serde_json::Value, key: &str| {
            meta[key].as_array().and_then(|ids| {
                ids.iter()
                    .find_map(|id| id.as_str().and_then(|id| owners.get(id).copied()))
            })
        };
        if let Some(id) = locate(&item.metadata, "source_message_ids") {
            if item.metadata["conversation_id"].as_str() != Some(id) { changes.conversation = Some(id.to_owned()); }
        }
        if let Some(sources) = item.metadata["evidence_sources"].as_array() {
            for (index, source) in sources.iter().enumerate() {
                if let Some(id) = locate(source, "message_ids") {
                    if source["conversation_id"].as_str() != Some(id) { changes.evidence.push((index, id.to_owned())); }
                }
            }
        }
    }
    (changes.retired || changes.conversation.is_some() || !changes.evidence.is_empty()).then_some(changes)
}

/// 证据定位只匹配原话及其说话者，绝不拿摘要或 OS 作事实来源。
pub fn locate_quote(
    groups: &[ConversationRecord],
    quote: &str,
    subject: &str,
    character: &str,
) -> Option<(String, String)> {
    if quote.trim().is_empty() {
        return None;
    }
    groups.iter().rev().find_map(|group| {
        group
            .turns
            .iter()
            .rev()
            .find(|turn| {
                turn.text.contains(quote)
                    && match subject {
                        "user" => turn.speaker == "user",
                        "self" => turn.speaker == character,
                        _ => true,
                    }
            })
            .map(|turn| (group.id.clone(), turn.id.clone()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn derived_projection_only_copies_changed_links_and_preserves_evidence() {
        let valid = ["new"].into_iter().collect();
        let owners = [("original", "new")].into_iter().collect();
        let mut fact = super::super::types::MemoryItem::new("用户原话".into(), super::super::types::Granularity::Summary, 0.8);
        fact.memory_type = "user".into();
        fact.metadata = serde_json::json!({"record_kind":"fact","source_message_ids":["original"],"conversation_id":"old",
            "evidence_sources":[{"message_ids":["original"],"conversation_id":"old","quote":"用户原话","speaker":"user"}]});
        let (updated, retired) = updated_derived_links(&fact, &valid, &owners).unwrap();
        assert!(!retired); assert!(!updated.consolidated);
        assert_eq!(updated.content, fact.content);
        assert_eq!(fact.metadata["conversation_id"], "old", "planning an update must leave the source untouched");
        assert_eq!(updated.metadata["conversation_id"], "new");
        assert_eq!(updated.metadata["evidence_sources"][0]["conversation_id"], "new");
        assert_eq!(updated.metadata["evidence_sources"][0]["quote"], "用户原话");
        assert_eq!(updated.metadata["evidence_sources"][0]["speaker"], "user");
        assert!(updated_derived_links(&updated, &valid, &owners).is_none());
    }

    fn entry(id: &str, time: f64, role: &str, meta: serde_json::Value) -> HistoryEntry {
        HistoryEntry {
            id: id.into(),
            timestamp: time,
            role: role.into(),
            content: "你好".into(),
            session_id: Some("same-session".into()),
            metadata: meta,
        }
    }
    #[test]
    fn plain_user_text_keeps_literal_prefix_and_observer_is_not_a_speaker() {
        let mut e = entry("original", 10.0, "user", serde_json::json!({
            "speaker":"user","listener":"nana","knowledge_source":"observed","observer_id":"vivian","utterance_format":"plain"}));
        e.content = "[Nana says to me] 这是用户原文".into();
        let groups = build_conversations(&[e], "vivian");
        assert_eq!(groups[0].turns[0].text, "[Nana says to me] 这是用户原文");
        assert_eq!(groups[0].turns[0].observer_id.as_deref(), Some("vivian"));
        assert!(!groups[0].participants.contains(&"vivian".to_string()));
        assert!(groups[0].participants.contains(&"nana".to_string()));
    }
    #[test]
    fn public_speech_does_not_invent_attendees() {
        let e = entry("broadcast", 10.0, "user", serde_json::json!({"speaker":"user","listener":"all","knowledge_source":"broadcast"}));
        let groups = build_conversations(&[e], "vivian");
        assert!(!groups[0].participants.contains(&"nana".to_string()));
        assert_eq!(groups[0].participants, vec!["user"]);
    }
    #[test]
    fn room_speech_uses_the_recorded_audience_and_excludes_private_turns() {
        let mut metadata = serde_json::json!({"channel":"broadcast", "speaker":"vivian", "listener":"all", "audience":["user","vivian"]});
        let first = entry("room-first", 10.0, "assistant", metadata.clone());
        let private = entry("private", 11.0, "assistant", serde_json::json!({"channel":"wechat"}));
        let groups = build_conversations(&[first.clone(), private.clone()], "vivian");
        assert_eq!(groups[0].title, "房间闲聊");
        metadata["audience"] = serde_json::json!(["user", "vivian", "nana"]);
        let reply = entry("room-second", 12.0, "assistant", metadata);
        let groups = build_conversations(&[first, private, reply], "vivian");
        assert_eq!(groups[0].title, "多人闲聊");
        assert_eq!(groups[0].participants, ["nana", "user", "vivian"]);
        assert_eq!(groups[0].turns.iter().map(|turn| turn.id.as_str()).collect::<Vec<_>>(), ["room-first", "room-second"]);
        assert_eq!(groups[1].turns[0].id, "private");
    }
    #[test]
    fn legacy_reverse_delivery_collapses_only_the_mirror_pair() {
        let brain = entry("brain", 10.0, "assistant", serde_json::json!({
            "channel":"cross_character","speaker":"nana","listener":"vivian","knowledge_source":"heard"}));
        let mirror = entry("mirror", 13.0, "assistant", serde_json::json!({
            "channel":"cross_character","speaker":"nana","listener":"vivian",
            "session_id":"same-session","conversation_id":"same-session","content_type":"dialogue_turn"}));
        let answer = entry("answer", 13.1, "user", serde_json::json!({
            "channel":"cross_character","speaker":"vivian","listener":"nana","content_type":"dialogue_turn"}));
        let groups = build_conversations(&[brain.clone(), mirror.clone(), answer.clone()], "nana");
        assert_eq!(groups[0].turns.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["brain", "answer"]);
        // An intervening reply or another session makes it a separate utterance.
        let mut repeated = brain.clone(); repeated.id = "repeat".into(); repeated.timestamp = 14.0;
        assert_eq!(build_conversations(&[brain.clone(), answer, repeated], "nana")[0].turns.len(), 3);
        let mut other_session = mirror.clone(); other_session.metadata["session_id"] = serde_json::json!("other");
        assert!(!legacy_cross_mirror(&brain, &other_session));
        let mut other_listener = mirror.clone(); other_listener.metadata["listener"] = serde_json::json!("user");
        assert!(!legacy_cross_mirror(&brain, &other_listener));
        // Explicit new identities never use legacy text/provenance matching.
        let mut original = brain; original.metadata["utterance_id"] = serde_json::json!("new-one");
        let mut distinct = mirror; distinct.metadata["utterance_id"] = serde_json::json!("new-two");
        assert_eq!(build_conversations(&[original.clone(), distinct.clone()], "nana")[0].turns.len(), 2);
        distinct.metadata["utterance_id"] = serde_json::json!("new-one");
        let merged = build_conversations(&[original, distinct], "nana");
        assert_eq!(merged[0].turns.len(), 1);
        assert_eq!(merged[0].turns[0].utterance_id.as_deref(), Some("new-one"));
        assert_eq!(merged[0].turns[0].id, "brain", "keep evidence message IDs unchanged");
    }

    #[test]
    fn independent_social_floors_do_not_mix() {
        let a = entry("a", 10.0, "user", serde_json::json!({"channel":"direct"}));
        let b = entry(
            "b",
            12.0,
            "assistant",
            serde_json::json!({"channel":"wechat"}),
        );
        let c = entry(
            "c",
            13.0,
            "user",
            serde_json::json!({"speaker":"nana", "listener":"vivian"}),
        );
        let d = entry("d", 4000.0, "assistant", serde_json::json!({}));
        let tool = entry("tool", 14.0, "tool", serde_json::json!({}));
        let status = entry(
            "status",
            14.0,
            "assistant",
            serde_json::json!({"content_type":"response_status"}),
        );
        let groups = build_conversations(&[a.clone(), a, b, c, d, tool, status], "vivian");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].turns.len(), 3);
        assert_eq!(groups[0].channels, vec!["direct", "wechat"]);
        assert_eq!(groups[1].turns[0].speaker, "nana");
        assert_ne!(groups[0].id, groups[1].id);
    }
    #[test]
    fn greeting_broadcast_and_direct_reply_share_a_stable_conversation() {
        let mut greeting = entry(
            "greeting",
            10.0,
            "assistant",
            serde_json::json!({"channel":"proactive", "session_id":"same-session"}),
        );
        greeting.session_id = None;
        let initial = build_conversations(&[greeting.clone()], "nana");
        let broadcast = entry(
            "broadcast",
            20.0,
            "user",
            serde_json::json!({"channel":"broadcast", "speaker":"user", "listener":"all"}),
        );
        let response = entry(
            "response",
            30.0,
            "assistant",
            serde_json::json!({"channel":"broadcast", "speaker":"nana", "listener":"all"}),
        );
        let direct = entry(
            "direct",
            40.0,
            "user",
            serde_json::json!({"channel":"direct"}),
        );
        let groups = build_conversations(&[greeting, broadcast, response, direct], "nana");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].id, initial[0].id);
        assert_eq!(groups[0].turns.len(), 4);
        assert_eq!(groups[0].participants, vec!["nana", "user"]);
        assert_eq!(groups[0].title, "与你的对话");
        assert_eq!(groups[0].turns[1].listener, "all");
    }
    #[test]
    fn regrouping_relinks_facts_and_retires_only_derived_summaries() {
        use crate::memory::types::{Granularity, MemoryItem};
        let valid = HashSet::from(["scene:new"]);
        let owners = HashMap::from([("original-user-message", "scene:new")]);
        let mut fact = MemoryItem::new("周五见".into(), Granularity::Summary, 0.7);
        fact.metadata = serde_json::json!({"record_kind":"fact", "source_message_ids":["original-user-message"],
            "conversation_id":"obsolete", "source_quote":"周五见", "evidence_sources":[{"quote":"周五见",
            "message_ids":["original-user-message"],"conversation_id":"obsolete"}]});
        assert!(!refresh_derived_links(&mut fact, &valid, &owners));
        assert_eq!(fact.metadata["conversation_id"], "scene:new");
        assert_eq!(
            fact.metadata["evidence_sources"][0]["conversation_id"],
            "scene:new"
        );
        assert_eq!(
            fact.metadata["source_message_ids"],
            serde_json::json!(["original-user-message"])
        );
        assert_eq!(fact.content, "周五见");
        assert!(!fact.consolidated);
        let mut summary = fact.clone();
        summary.metadata = serde_json::json!({"record_kind":"session_summary",
            "source":"session_consolidation","conversation_id":"obsolete"});
        assert!(refresh_derived_links(&mut summary, &valid, &owners));
        assert!(summary.consolidated);
        assert!(!crate::memory::kinds::recallable(&summary));
        assert_eq!(summary.content, "周五见");
        let mut mixed = fact.clone();
        mixed.metadata = serde_json::json!({"record_kind":"session_summary",
            "source":"session_consolidation", "conversation_id":"scene:new", "source_message_ids":[],
            "summary_parts":[{"slices":[{"message_id":"message-moved-to-other-scene"}]}]});
        assert!(refresh_derived_links(&mut mixed, &valid, &owners));
        assert!(mixed.consolidated);
    }
    #[test]
    fn identical_utterances_with_distinct_ids_are_preserved() {
        let groups = build_conversations(
            &[
                entry("a", 1.0, "user", serde_json::json!({})),
                entry("b", 2.0, "user", serde_json::json!({})),
            ],
            "nana",
        );
        assert_eq!(groups[0].turns.len(), 2);
        assert!(locate_quote(&groups, "你好", "self", "nana").is_none());
    }
}
