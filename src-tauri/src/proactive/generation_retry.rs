//! Generation attempts are separate from delivered speech and user silence.
use parking_lot::Mutex;
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};

/// 主动生成的附加上下文。思维提案与专注间隙的观察共用这一条通道，
/// 解析集中在这里，调用方不再各自拆 JSON。
#[derive(Debug, Default, Deserialize)]
pub struct Hint {
    #[serde(default)]
    pub intent: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub trigger_kind: Option<String>,
    #[serde(default)]
    pub meaning_key: Option<String>,
    #[serde(default)]
    pub evidence: Option<String>,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub listener_id: Option<String>,
    #[serde(default)]
    pub attention_pause: bool,
}

pub fn parse(hint: Option<&str>) -> Option<Hint> {
    hint.and_then(|raw| serde_json::from_str(raw).ok())
}

/// 专注中的短暂停顿：只带一条新鲜观察，不要回执式的进度汇报。
pub fn attention_hint(event_id: &str, evidence: &str) -> String {
    serde_json::json!({
        "attention_pause": true,
        "event_id": event_id,
        "listener_id": "user",
        "evidence": crate::utils::truncate_chars(evidence, 400),
    })
    .to_string()
}

pub fn attention_pause(hint: Option<&str>) -> bool {
    parse(hint).is_some_and(|hint| hint.attention_pause)
}

pub fn listener_id(hint: Option<&str>) -> Option<String> {
    parse(hint).and_then(|hint| hint.listener_id)
}

#[derive(Default)]
pub struct RetryGate {
    entries: HashMap<String, Entry>,
}
#[derive(Default)]
struct Entry {
    busy: bool,
    failures: u32,
    next_attempt: f64,
}
pub fn scope_key(trigger: &str, hint: Option<&str>) -> String {
    if matches!(trigger, "spontaneous" | "cross_character_reply") {
        if let Some(proposal) = parse(hint) {
            return format!("{trigger}:{}", serde_json::json!({"meaning_key":proposal.meaning_key,
                "evidence":proposal.evidence,"event_id":proposal.event_id,"listener_id":proposal.listener_id}));
        }
    }
    trigger.to_owned()
}
pub fn conversation_hint(trigger: &str, hint: Option<&str>) -> Option<String> {
    if matches!(trigger, "spontaneous" | "cross_character_reply") { hint.map(str::to_owned) }
    else { None }
}
impl RetryGate {
    pub fn retry_pending(&self, key: &str) -> bool { self.entries.contains_key(key) }
}
pub struct Attempt {
    gate: Arc<Mutex<RetryGate>>,
    key: String,
    now: f64,
    started: std::time::Instant,
    succeeded: bool,
}
impl Attempt {
    pub fn reserve(gate: &Arc<Mutex<RetryGate>>, key: &str, now: f64) -> Option<Self> {
        let mut state = gate.lock();
        state.entries.retain(|_, entry| entry.busy || entry.next_attempt >= now - 3600.0);
        let entry = state.entries.entry(key.into()).or_default();
        if entry.busy || now < entry.next_attempt {
            return None;
        }
        entry.busy = true;
        Some(Self {
            gate: gate.clone(),
            key: key.into(),
            now,
            started: std::time::Instant::now(),
            succeeded: false,
        })
    }
    pub fn succeeded(&mut self) {
        self.succeeded = true;
    }
}
impl Drop for Attempt {
    fn drop(&mut self) {
        let mut state = self.gate.lock();
        if self.succeeded {
            state.entries.remove(&self.key);
            return;
        }
        let entry = state.entries.entry(self.key.clone()).or_default();
        entry.busy = false;
        entry.failures = entry.failures.saturating_add(1);
        let delay = (30.0 * 2f64.powi(entry.failures.saturating_sub(1).min(4) as i32)).min(300.0);
        entry.next_attempt = self.now + self.started.elapsed().as_secs_f64() + delay;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_peer_purpose_reaches_generation_intact_and_retries_belong_to_its_actual_recipient() {
        let first = serde_json::json!({"intent":"AskPeer","meaning_key":"understand_choice","event_id":"thought:choice:3",
            "evidence":"先观察再选择","listener_id":"nana","personal_thought":{"open_question":"先观察怎样帮助选择？"}}).to_string();
        assert_eq!(conversation_hint("cross_character_reply",Some(&first)).as_deref(),Some(first.as_str()));
        assert!(conversation_hint("cross_character_reply",None).is_none());
        assert!(conversation_hint("work_notice",Some(&first)).is_none());
        let second = first.replace("nana","vivian");
        assert_ne!(scope_key("cross_character_reply",Some(&first)),scope_key("cross_character_reply",Some(&second)));
    }
    #[test]
    fn attention_pause_hints_carry_only_a_fresh_observation() {
        let hint = attention_hint("event:weather:3", "外面开始下雨了");
        assert!(attention_pause(Some(&hint)));
        assert_eq!(listener_id(Some(&hint)).as_deref(), Some("user"));
        assert!(!attention_pause(None));
        assert!(!attention_pause(Some("not json")));
    }
    #[test]
    fn failures_back_off_and_success_resets_without_recording_speech() {
        let gate = Arc::new(Mutex::new(RetryGate::default()));
        let attempt = Attempt::reserve(&gate, "idle", 100.0).unwrap();
        assert!(Attempt::reserve(&gate, "idle", 101.0).is_none());
        drop(attempt);
        assert!(Attempt::reserve(&gate, "idle", 129.0).is_none());
        drop(Attempt::reserve(&gate, "idle", 131.0).unwrap());
        assert!(Attempt::reserve(&gate, "idle", 189.0).is_none());
        let mut successful = Attempt::reserve(&gate, "idle", 192.0).unwrap();
        successful.succeeded();
        drop(successful);
        assert!(Attempt::reserve(&gate, "idle", 193.0).is_some());
        assert!(Attempt::reserve(&gate, "welcome_back", 191.0).is_some());
    }
    #[test]
    fn failure_of_one_meaning_does_not_delay_a_different_meaning() {
        let gate = Arc::new(Mutex::new(RetryGate::default()));
        drop(Attempt::reserve(&gate, "spontaneous:point_a", 100.0).unwrap());
        assert!(Attempt::reserve(&gate, "spontaneous:point_a", 101.0).is_none());
        assert!(Attempt::reserve(&gate, "spontaneous:point_b", 101.0).is_some());
    }
    #[test]
    fn semantic_retry_identity_ignores_elapsed_time_and_reworded_topic() {
        let first=r#"{"meaning_key":"exam_card","evidence":"明天考试","event_id":"","seconds_since_proposal":0,"topic":"准考证"}"#;
        let later=r#"{"meaning_key":"exam_card","evidence":"明天考试","event_id":"","seconds_since_proposal":60,"topic":"带好准考证"}"#;
        assert_eq!(scope_key("spontaneous",Some(first)),scope_key("spontaneous",Some(later)));
        assert_ne!(scope_key("spontaneous",Some(first)),scope_key("spontaneous",Some(&later.replace("exam_card","exam_route"))));
    }
}
