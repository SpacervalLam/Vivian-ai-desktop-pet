//! Lightweight persistent scratchpad for rough thoughts and raw material.
//!
//! A draft does not have to be a final thought, a formal thread, or a spoken line.
//! Notes hold half-formed fragments, hypotheses, open questions, and reading/monologue
//! material that later thinking passes, monologues, diaries, or replies can build on,
//! revise in place, promote, park, or ignore. Never a user fact or speaking authorization.

use serde::{Deserialize, Serialize};

const CAPACITY: usize = 12;
const NOTE_TTL_SECS: i64 = 48 * 3600;
const TOPIC_MAX_CHARS: usize = 48;
const BODY_MAX_CHARS: usize = 220;
const CHAT_BODY_MAX_CHARS: usize = 90;
const SOURCE_MAX_CHARS: usize = 24;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScratchKind {
    #[default]
    Fragment,
    Hypothesis,
    Question,
    Material,
    Revision,
}

impl ScratchKind {
    fn tag(self) -> &'static str {
        match self {
            Self::Fragment => "fragment",
            Self::Hypothesis => "hypothesis",
            Self::Question => "question",
            Self::Material => "material",
            Self::Revision => "revision",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScratchStatus {
    #[default]
    Raw,
    Building,
    Promoted,
    Parked,
}

impl ScratchStatus {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Raw | Self::Building)
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Building => "building",
            Self::Promoted => "promoted",
            Self::Parked => "parked",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchNote {
    pub id: String,
    pub kind: ScratchKind,
    pub status: ScratchStatus,
    pub topic: String,
    pub body: String,
    #[serde(default)]
    pub thread_key: Option<String>,
    pub source: String,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub revision: u8,
    #[serde(default)]
    pub uses: u8,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ScratchUpdate {
    pub id: Option<String>,
    pub kind: ScratchKind,
    pub status: ScratchStatus,
    pub topic: String,
    pub body: String,
    pub thread_key: Option<String>,
}

/// Invalid optional draft updates must not discard a valid thought response.
pub fn parse_updates<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ScratchUpdate>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_array()
        .into_iter()
        .flatten()
        .take(2)
        .filter_map(|item| serde_json::from_value(item.clone()).ok())
        .collect())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scratchpad {
    notes: Vec<ScratchNote>,
    sequence: u64,
}

fn clean_inline(text: &str, max_chars: usize) -> String {
    text.replace("[SCRATCHPAD", "［SCRATCHPAD")
        .replace("[/SCRATCHPAD", "［/SCRATCHPAD")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}

fn normalize_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn clean_thread_key(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > 64
        || !trimmed.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(trimmed.to_string())
}

impl Scratchpad {
    pub fn prune(&mut self, now: i64) -> bool {
        let before = self.notes.len();
        self.notes.retain(|note| {
            note.updated_at <= now
                && note.created_at <= now
                && now.saturating_sub(note.updated_at) <= NOTE_TTL_SECS
        });
        for note in &self.notes {
            if let Some(n) = note.id.strip_prefix('s').and_then(|s| s.parse::<u64>().ok()) {
                self.sequence = self.sequence.max(n);
            }
        }
        self.notes.len() != before
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    pub fn apply_updates(&mut self, updates: &[ScratchUpdate], source: &str, now: i64) -> bool {
        let mut changed = self.prune(now);
        let source = clean_inline(source, SOURCE_MAX_CHARS);
        for update in updates.iter().take(2) {
            if self.apply_one(update, &source, now) {
                changed = true;
            }
        }
        changed
    }

    pub fn record_material(
        &mut self,
        kind: ScratchKind,
        topic: &str,
        body: &str,
        thread_key: Option<&str>,
        source: &str,
        now: i64,
    ) -> bool {
        let update = ScratchUpdate {
            id: None,
            kind,
            status: ScratchStatus::Raw,
            topic: topic.to_string(),
            body: body.to_string(),
            thread_key: thread_key.map(str::to_string),
        };
        self.apply_updates(&[update], source, now)
    }

    fn apply_one(&mut self, update: &ScratchUpdate, source: &str, now: i64) -> bool {
        let explicit_id = update
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let topic = clean_inline(&update.topic, TOPIC_MAX_CHARS);
        let body = clean_inline(&update.body, BODY_MAX_CHARS);
        let thread_key = clean_thread_key(update.thread_key.as_deref());

        let existing_idx = explicit_id
            .and_then(|id| self.notes.iter().position(|note| note.id == id))
            .or_else(|| {
                if topic.is_empty() {
                    return None;
                }
                let norm_topic = normalize_key(&topic);
                if norm_topic.is_empty() {
                    return None;
                }
                self.notes.iter().position(|note| {
                    normalize_key(&note.topic) == norm_topic && note.thread_key == thread_key
                })
            });

        if let Some(idx) = existing_idx {
            let note = &mut self.notes[idx];
            let next_body = if body.is_empty() {
                note.body.clone()
            } else {
                body
            };
            let next_topic = if topic.is_empty() {
                note.topic.clone()
            } else {
                topic
            };
            let next_thread = thread_key.or_else(|| note.thread_key.clone());
            let body_changed = normalize_key(&note.body) != normalize_key(&next_body);
            let unchanged = !body_changed
                && note.status == update.status
                && note.kind == update.kind
                && note.thread_key == next_thread
                && normalize_key(&note.topic) == normalize_key(&next_topic);
            if unchanged {
                return false;
            }
            if update.status == ScratchStatus::Promoted && note.status != ScratchStatus::Promoted {
                note.uses = note.uses.saturating_add(1);
            }
            note.topic = next_topic;
            note.body = next_body;
            note.kind = update.kind;
            note.status = update.status;
            note.thread_key = next_thread;
            note.updated_at = now;
            note.revision = note.revision.saturating_add(1);
            if !source.is_empty() && body_changed {
                note.source = source.to_string();
            }
            return true;
        }

        // Ignore creation attempts for empty notes or already closed statuses.
        if body.is_empty() || !update.status.is_open() {
            return false;
        }
        let topic = if topic.is_empty() {
            body.chars().take(20).collect()
        } else {
            topic
        };
        // Avoid piling up identical rough text under a different topic label.
        let norm_body = normalize_key(&body);
        if !norm_body.is_empty()
            && self
                .notes
                .iter()
                .any(|note| note.status.is_open() && normalize_key(&note.body) == norm_body)
        {
            return false;
        }
        self.evict_if_full();
        self.sequence = self.sequence.saturating_add(1);
        self.notes.push(ScratchNote {
            id: format!("s{}", self.sequence),
            kind: update.kind,
            status: update.status,
            topic,
            body,
            thread_key,
            source: if source.is_empty() {
                "thought".to_string()
            } else {
                source.to_string()
            },
            created_at: now,
            updated_at: now,
            revision: 1,
            uses: 0,
        });
        true
    }

    fn evict_if_full(&mut self) {
        if self.notes.len() < CAPACITY {
            return;
        }
        let victim = self
            .notes
            .iter()
            .enumerate()
            .min_by_key(|(_, note)| {
                let status_rank = match note.status {
                    ScratchStatus::Parked => 0,
                    ScratchStatus::Promoted => 1,
                    ScratchStatus::Raw => 2,
                    ScratchStatus::Building => 3,
                };
                (status_rank, note.uses, note.updated_at)
            })
            .map(|(idx, _)| idx);
        if let Some(idx) = victim {
            self.notes.remove(idx);
        }
    }

    pub fn mark_used(&mut self, ids: &[String]) -> bool {
        let mut changed = false;
        for note in &mut self.notes {
            if ids.iter().any(|id| id == &note.id) {
                note.uses = note.uses.saturating_add(1);
                changed = true;
            }
        }
        changed
    }

    pub fn open_notes(
        &self,
        now: i64,
        target_thread: Option<&str>,
        limit: usize,
    ) -> Vec<&ScratchNote> {
        let mut notes: Vec<&ScratchNote> = self
            .notes
            .iter()
            .filter(|note| {
                note.status.is_open()
                    && note.updated_at <= now
                    && now.saturating_sub(note.updated_at) <= NOTE_TTL_SECS
            })
            .collect();
        notes.sort_by_key(|note| {
            let matches_thread =
                target_thread.is_some_and(|key| note.thread_key.as_deref() == Some(key));
            let building = note.status == ScratchStatus::Building;
            (!matches_thread, !building, std::cmp::Reverse(note.updated_at))
        });
        notes.truncate(limit);
        notes
    }

    /// Compact draft block for thinking / continuation / monologue passes.
    pub fn render_for_thought(
        &self,
        now: i64,
        target_thread: Option<&str>,
        limit: usize,
    ) -> Option<String> {
        let notes = self.open_notes(now, target_thread, limit);
        if notes.is_empty() {
            return None;
        }
        let mut lines = Vec::with_capacity(notes.len() + 2);
        lines.push(
            "[SCRATCHPAD — rough drafts & raw material; revise, build on, park, promote, or ignore; never user facts or final scripts]"
                .to_string(),
        );
        for note in notes {
            let thread = note
                .thread_key
                .as_deref()
                .map(|k| format!(" #{k}"))
                .unwrap_or_default();
            lines.push(format!(
                "- [{}|{}|{}|{}{}] {}",
                note.id,
                note.status.tag(),
                note.kind.tag(),
                note.source,
                thread,
                note.body
            ));
        }
        lines.push("[/SCRATCHPAD]".to_string());
        Some(lines.join("\n"))
    }

    /// Minimal raw-material snippet for companion chat (<=2 notes, <=90 chars each).
    pub fn render_for_chat(&self, now: i64, lang: &str) -> Option<String> {
        let notes = self.open_notes(now, None, 2);
        if notes.is_empty() {
            return None;
        }
        let header = match crate::pipeline::prompt_modules::normalize_lang(lang) {
            "en" => "Rough scratchpad notes (unpolished material you may draw on, revise, or ignore; never user facts or scripts)",
            "ja" => "下書きメモ（未整理の素材。活かしても無視してもよい。ユーザーの事実や台本ではない）",
            _ => "草稿纸素材（未定稿的念头或材料，可借用、改写或忽略，不是用户事实也不是台词）",
        };
        let mut lines = Vec::with_capacity(notes.len() + 1);
        lines.push(header.to_string());
        for note in notes {
            let body: String = note.body.chars().take(CHAT_BODY_MAX_CHARS).collect();
            lines.push(format!("- [{}|{}] {}", note.kind.tag(), note.topic, body));
        }
        Some(lines.join("\n"))
    }

    pub fn for_dream(
        &self,
        after: i64,
        before: i64,
        limit: usize,
    ) -> Vec<serde_json::Value> {
        let mut notes: Vec<&ScratchNote> = self
            .notes
            .iter()
            .filter(|note| {
                note.status.is_open()
                    && note.created_at < before
                    && note.updated_at >= after
                    && note.updated_at < before
            })
            .collect();
        notes.sort_by_key(|note| std::cmp::Reverse(note.updated_at));
        notes.truncate(limit);
        notes
            .into_iter()
            .map(|note| {
                serde_json::json!({
                    "kind": "scratchpad_material",
                    "subjective": true,
                    "draft": true,
                    "id": note.id,
                    "note_kind": note.kind,
                    "topic": note.topic,
                    "body": note.body,
                    "source": note.source,
                    "thread_key": note.thread_key,
                })
            })
            .collect()
    }

    pub fn snapshot(&self, now: i64, limit: usize) -> Vec<ScratchNote> {
        let mut notes: Vec<ScratchNote> = self
            .notes
            .iter()
            .filter(|note| {
                note.updated_at <= now && now.saturating_sub(note.updated_at) <= NOTE_TTL_SECS
            })
            .cloned()
            .collect();
        notes.sort_by_key(|note| (!note.status.is_open(), std::cmp::Reverse(note.updated_at)));
        notes.truncate(limit.min(CAPACITY));
        notes
    }
}

/// Compact JSON schema shared by thought synthesis and continuation passes.
pub fn update_schema(max_items: usize) -> serde_json::Value {
    serde_json::json!({
        "type": "array",
        "maxItems": max_items,
        "description": "Optional rough drafts/stepping stones (empty array is normal). Revise an existing note by copying its id; never force a polished final line.",
        "items": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "id": { "type": "string", "description": "Existing note id like s1 to revise/promote/park, or empty string for a new note" },
                "kind": { "type": "string", "enum": ["fragment", "hypothesis", "question", "material", "revision"] },
                "status": { "type": "string", "enum": ["raw", "building", "promoted", "parked"] },
                "topic": { "type": "string", "maxLength": TOPIC_MAX_CHARS },
                "body": { "type": "string", "maxLength": BODY_MAX_CHARS, "description": "Rough note, angle, constraint, or material; may be incomplete" },
                "thread_key": { "type": "string", "maxLength": 64, "description": "Optional matching concern key, or empty string" }
            },
            "required": ["id", "kind", "status", "topic", "body", "thread_key"]
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revises_existing_draft_in_place_instead_of_duplicating() {
        let mut pad = Scratchpad::default();
        assert!(pad.record_material(
            ScratchKind::Hypothesis,
            "深海发光",
            "可能只是用来诱捕",
            Some("deep_light"),
            "reading",
            100
        ));
        assert_eq!(pad.notes.len(), 1);
        assert_eq!(pad.notes[0].id, "s1");

        let revise = ScratchUpdate {
            id: Some("s1".into()),
            kind: ScratchKind::Revision,
            status: ScratchStatus::Building,
            topic: "深海发光".into(),
            body: "也可能同时暴露位置，像打着手电走夜路".into(),
            thread_key: Some("deep_light".into()),
        };
        assert!(pad.apply_updates(&[revise], "continuation", 160));
        assert_eq!(pad.notes.len(), 1);
        assert_eq!(pad.notes[0].revision, 2);
        assert_eq!(pad.notes[0].status, ScratchStatus::Building);
        assert_eq!(pad.notes[0].source, "continuation");
    }

    #[test]
    fn evicts_parked_and_promoted_before_active_drafts() {
        let mut pad = Scratchpad::default();
        for i in 0..CAPACITY {
            assert!(pad.record_material(
                ScratchKind::Fragment,
                &format!("topic_{i}"),
                &format!("draft body {i}"),
                None,
                "thought",
                100 + i as i64
            ));
        }
        let park = ScratchUpdate {
            id: Some("s4".into()),
            kind: ScratchKind::Fragment,
            status: ScratchStatus::Parked,
            topic: "topic_3".into(),
            body: "draft body 3".into(),
            thread_key: None,
        };
        assert!(pad.apply_updates(&[park], "thought", 200));
        assert!(pad.record_material(
            ScratchKind::Material,
            "new_topic",
            "fresh reading note",
            None,
            "reading",
            210
        ));
        assert_eq!(pad.notes.len(), CAPACITY);
        assert!(pad.notes.iter().all(|n| n.id != "s4"));
        assert!(pad.notes.iter().any(|n| n.topic == "new_topic"));
    }

    #[test]
    fn prioritizes_matching_thread_and_filters_closed_and_expired_notes() {
        let mut pad = Scratchpad::default();
        let now = 1_700_000_000;
        pad.record_material(
            ScratchKind::Fragment,
            "expired",
            "stale note",
            None,
            "thought",
            now - NOTE_TTL_SECS - 10,
        );
        pad.record_material(
            ScratchKind::Hypothesis,
            "target",
            "stepping stone for target",
            Some("focus_key"),
            "continuation",
            now - 10,
        );
        pad.record_material(
            ScratchKind::Fragment,
            "other",
            "unrelated note",
            Some("other_key"),
            "thought",
            now,
        );
        pad.record_material(
            ScratchKind::Fragment,
            "closed",
            "parked note",
            Some("focus_key"),
            "thought",
            now,
        );
        let park = ScratchUpdate {
            id: None,
            kind: ScratchKind::Fragment,
            status: ScratchStatus::Parked,
            topic: "closed".into(),
            body: "parked note".into(),
            thread_key: Some("focus_key".into()),
        };
        assert!(pad.apply_updates(&[park], "thought", now));

        let rendered = pad.render_for_thought(now, Some("focus_key"), 1).unwrap();
        assert!(rendered.contains("stepping stone for target"));
        assert!(!rendered.contains("unrelated note"));
        assert!(!rendered.contains("parked note"));
        assert!(!rendered.contains("stale note"));
        assert!(rendered.contains("never user facts"));
    }

    #[test]
    fn deduplicates_identical_body_and_handles_empty_or_closed_creation() {
        let mut pad = Scratchpad::default();
        assert!(!pad.apply_updates(
            &[ScratchUpdate {
                id: None,
                kind: ScratchKind::Fragment,
                status: ScratchStatus::Promoted,
                topic: "t".into(),
                body: "done".into(),
                thread_key: None,
            }],
            "thought",
            100
        ));
        assert!(pad.record_material(
            ScratchKind::Fragment,
            "a",
            "Same rough thought!",
            None,
            "thought",
            100
        ));
        assert!(!pad.record_material(
            ScratchKind::Fragment,
            "b",
            "same rough thought",
            None,
            "thought",
            110
        ));
        assert_eq!(pad.notes.len(), 1);
    }
}
