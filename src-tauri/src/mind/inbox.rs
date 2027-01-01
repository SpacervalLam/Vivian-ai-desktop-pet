//! Durable receipt and processing are separate: a busy brain can still receive.
//!
//! 边界约定：
//! - 本收件箱只承载「需要驱动一轮工作」的事件（用户/同伴/工作结果/审批/定时器）；
//! - 已发生事实写入 `memory::unified_event_ledger`，不反向驱动运行；
//! - 用户可见输出走 proactive 发件箱，本模块不负责节流与送达。
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock, Weak},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    User,
    PeerRequest,
    PeerReply,
    WorkResult,
    /// 用户对挂起工具调用的审批结果（批准/拒绝/超时）。
    Approval,
    /// 到期的定时器（自主唤醒 / 工作值守），由 timer_bridge 统一投递。
    Timer,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageState {
    Queued,
    Processing,
    Completed,
    Interrupted,
}
// Keep the original IDs and UTF-8 byte ranges even after the combined turn
// has completed. A retry must match its own payload, not the combined text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PeerPart {
    id: String,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxMessage {
    pub id: String,
    pub sender: String,
    pub recipient: String,
    pub channel: String,
    pub thread_id: String,
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub concern_id: Option<String>,
    pub kind: MessageKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    peer_parts: Vec<PeerPart>,
    pub received_at: i64,
    pub state: MessageState,
    pub attempts: u8,
    pub not_before: i64,
    pub error: Option<String>,
}
impl InboxMessage {
    fn same_route(&self, other: &Self) -> bool {
        self.sender == other.sender
            && self.recipient == other.recipient
            && self.channel == other.channel
            && self.thread_id == other.thread_id
            && self.kind == other.kind
            && self.in_reply_to == other.in_reply_to
            && self.concern_id == other.concern_id
    }

    fn original_text(&self, id: &str) -> Result<Option<&str>, String> {
        if self.peer_parts.is_empty() {
            return Ok((self.id == id).then_some(self.text.as_str()));
        }
        let Some(part) = self.peer_parts.iter().find(|part| part.id == id) else {
            return Ok(None);
        };
        self.text.get(part.start..part.end).map(Some)
            .ok_or_else(|| "合并消息的原文范围无效".to_string())
    }

    fn append_peer(&mut self, next: &Self) {
        if self.peer_parts.is_empty() {
            self.peer_parts.push(PeerPart { id: self.id.clone(), start: 0, end: self.text.len() });
        }
        self.text.push_str("\n\n");
        let start = self.text.len();
        self.text.push_str(&next.text);
        self.peer_parts.push(PeerPart { id: next.id.clone(), start, end: self.text.len() });
    }

    pub fn new(
        id: String,
        sender: String,
        recipient: String,
        channel: String,
        thread_id: String,
        kind: MessageKind,
        text: String,
        now: i64,
    ) -> Self {
        Self {
            id,
            sender,
            recipient,
            channel,
            thread_id,
            kind,
            text,
            peer_parts: Vec::new(),
            received_at: now,
            in_reply_to: None,
            concern_id: None,
            state: MessageState::Queued,
            attempts: 0,
            not_before: now,
            error: None,
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Snapshot {
    messages: Vec<InboxMessage>,
}
pub struct Inbox {
    path: PathBuf,
    state: Mutex<Snapshot>,
}
impl Inbox {
    /// Brain rebuilds share the same file owner while old requests are settling.
    /// Weak entries do not retain a character after shutdown.
    pub fn shared(path: PathBuf) -> Arc<Self> {
        static OWNERS: OnceLock<Mutex<HashMap<PathBuf, Weak<Inbox>>>> = OnceLock::new();
        let mut owners = OWNERS.get_or_init(Default::default).lock();
        owners.retain(|_, owner| owner.strong_count() != 0);
        if let Some(existing) = owners.get(&path).and_then(Weak::upgrade) {
            return existing;
        }
        let inbox = Arc::new(Self::load(path.clone()));
        owners.insert(path, Arc::downgrade(&inbox));
        inbox
    }
    pub fn load(path: PathBuf) -> Self {
        let mut state: Snapshot = crate::utils::fs::load_json_or_backup(&path).unwrap_or_default();
        // There is no caller left for a queued user IPC after restart. Retain the
        // input and expose interruption; never silently replay tools or old requests.
        for message in &mut state.messages {
            if message.state == MessageState::Processing
                || (message.kind == MessageKind::User && message.state == MessageState::Queued)
            {
                message.state = MessageState::Interrupted;
                message.error =
                    Some("host restarted before completion; explicit retry required".into());
            }
        }
        Self {
            path,
            state: Mutex::new(state),
        }
    }
    fn update<T>(
        &self,
        edit: impl FnOnce(&mut Snapshot) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut state = self.state.lock();
        let mut next = state.clone();
        let result = edit(&mut next)?;
        if next == *state {
            return Ok(result);
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        crate::utils::fs::write_atomic(
            &self.path,
            &serde_json::to_string(&next).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        *state = next;
        Ok(result)
    }
    /// Idempotent by identity and envelope: a retry cannot change an accepted input.
    pub fn receive(&self, message: InboxMessage) -> Result<bool, String> {
        self.receive_inner(message, false).map(|(_, inserted)| inserted)
    }

    /// Returns the canonical turn ID and whether a new queued turn was created.
    /// A replay and a distinct follow-up in the same burst both reuse the turn.
    pub(crate) fn receive_peer_request(&self, message: InboxMessage) -> Result<(String, bool), String> {
        if message.kind != MessageKind::PeerRequest {
            return Err("仅同伴请求可以合并".into());
        }
        self.receive_inner(message, true)
    }

    fn receive_inner(&self, message: InboxMessage, merge_peer: bool) -> Result<(String, bool), String> {
        if message.id.is_empty() || message.recipient.is_empty() || message.text.trim().is_empty() {
            return Err("无效的收件消息".into());
        }
        self.update(|state| {
            // Identity must be checked under the same lock, before any merge.
            for old in &state.messages {
                if let Some(original) = old.original_text(&message.id)? {
                    if !old.same_route(&message) || original != message.text {
                        return Err("消息 ID 已用于另一份内容".into());
                    }
                    return Ok((old.id.clone(), false));
                }
            }
            if merge_peer && !message.thread_id.is_empty() {
                if let Some(target) = state.messages.iter_mut().rev().find(|old| {
                    old.same_route(&message) && old.state == MessageState::Queued
                        && old.attempts == 0 && old.error.is_none()
                        && (0..=1).contains(&message.received_at.saturating_sub(old.received_at))
                }) {
                    if target.peer_parts.len() < 64
                        && target.text.chars().count() + 2 + message.text.chars().count() <= 4000
                    {
                        target.append_peer(&message);
                        return Ok((target.id.clone(), false));
                    }
                }
            }
            if state
                .messages
                .iter()
                .filter(|message| {
                    matches!(
                        message.state,
                        MessageState::Queued | MessageState::Processing
                    )
                })
                .count()
                >= 64
            {
                return Err("收件箱待处理消息已满，请稍后重试".into());
            }
            // Keep pending and interrupted inputs; compact only completed receipts.
            while state.messages.len() >= 256 {
                let Some(index) = state
                    .messages
                    .iter()
                    .position(|message| message.state == MessageState::Completed)
                else {
                    return Err("收件箱保留记录已满，需要处理未完成消息".into());
                };
                state.messages.remove(index);
            }
            let id = message.id.clone();
            state.messages.push(message);
            Ok((id, true))
        })
    }

    pub fn get(&self, id: &str) -> Option<InboxMessage> {
        self.state
            .lock()
            .messages
            .iter()
            .find(|message| message.id == id)
            .cloned()
    }
    pub fn pending(&self, kind: MessageKind) -> Vec<InboxMessage> {
        self.state
            .lock()
            .messages
            .iter()
            .filter(|message| message.kind == kind && message.state == MessageState::Queued)
            .cloned()
            .collect()
    }
    pub fn claim(&self, id: &str, now: i64) -> Result<bool, String> {
        self.claim_message(id, now).map(|claimed| claimed.is_some())
    }

    /// A peer may have appended a sentence since pending() returned its snapshot.
    pub(crate) fn claim_message(&self, id: &str, now: i64) -> Result<Option<InboxMessage>, String> {
        self.update(|state| {
            let Some(message) = state.messages.iter_mut().find(|message| message.id == id) else {
                return Ok(None);
            };
            if message.state != MessageState::Queued || message.not_before > now {
                return Ok(None);
            }
            message.state = MessageState::Processing;
            message.attempts = message.attempts.saturating_add(1);
            Ok(Some(message.clone()))
        })
    }
    pub fn settle(
        &self,
        id: &str,
        outcome: MessageState,
        error: Option<String>,
    ) -> Result<(), String> {
        self.update(|state| {
            if let Some(message) = state.messages.iter_mut().find(|message| message.id == id) {
                if message.state == MessageState::Completed {
                    return Ok(());
                }
                message.state = outcome;
                message.error = error;
            }
            Ok(())
        })
    }
    pub fn defer(&self, id: &str, now: i64, retry: bool, error: &str) -> Result<(), String> {
        self.update(|state| {
            if let Some(message) = state
                .messages
                .iter_mut()
                .find(|message| message.id == id && message.state == MessageState::Processing)
            {
                if !retry {
                    message.attempts = message.attempts.saturating_sub(1);
                }
                message.state = if message.attempts >= 3 {
                    MessageState::Interrupted
                } else {
                    MessageState::Queued
                };
                message.not_before = now.saturating_add(if retry {
                    30 * i64::from(message.attempts)
                } else {
                    5
                });
                message.error = Some(error.into());
            }
            Ok(())
        })
    }
    /// 重新武装一条已中断的消息（定时器在重试额度耗尽后重新到期）。
    pub fn rearm(&self, id: &str, now: i64) -> Result<bool, String> {
        self.update(|state| {
            let Some(message) = state.messages.iter_mut().find(|message| message.id == id) else {
                return Ok(false);
            };
            if !matches!(message.state, MessageState::Interrupted | MessageState::Completed) {
                return Ok(false);
            }
            message.state = MessageState::Queued;
            message.attempts = 0;
            message.not_before = now;
            message.error = None;
            Ok(true)
        })
    }

    pub fn clear(&self) -> Result<(), String> {
        self.update(|state| {
            state.messages.clear();
            Ok(())
        })
    }
    pub fn retry_interrupted_peer(&self, id: &str, now: i64) -> Result<bool, String> {
        self.update(|state| {
            let Some(message) = state.messages.iter_mut().find(|message| {
                message.id == id
                    && message.kind == MessageKind::PeerRequest
                    && message.state == MessageState::Interrupted
            }) else {
                return Ok(false);
            };
            message.state = MessageState::Queued;
            message.not_before = now;
            message.attempts = 0;
            message.error = None;
            Ok(true)
        })
    }
    pub fn interrupt_peer_processing(&self) -> Result<(), String> {
        self.update(|state| {
            for message in &mut state.messages {
                if message.kind == MessageKind::PeerRequest
                    && message.state == MessageState::Processing
                {
                    message.state = MessageState::Interrupted;
                    message.error = Some("peer worker restarted; explicit retry required".into());
                }
            }
            Ok(())
        })
    }
    pub fn status(&self) -> serde_json::Value {
        let state = self.state.lock();
        serde_json::json!({"queued":state.messages.iter().filter(|m| m.state == MessageState::Queued).count(),
            "processing":state.messages.iter().filter(|m| m.state == MessageState::Processing).count(),
            "interrupted":state.messages.iter().filter(|m| m.state == MessageState::Interrupted).count(),
            "recent":state.messages.iter().rev().take(12).map(|m| serde_json::json!({
                "id":m.id,"sender":m.sender,"recipient":m.recipient,"channel":m.channel,"thread_id":m.thread_id,
                "in_reply_to":m.in_reply_to,"kind":m.kind,"state":m.state,"received_at":m.received_at,"attempts":m.attempts,"error":m.error,
            })).collect::<Vec<_>>()})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rebuilds_share_one_writer_and_clearing_cannot_be_undone_by_an_old_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.json");
        let first = Inbox::shared(path.clone());
        let rebuilt = Inbox::shared(path.clone());
        assert!(Arc::ptr_eq(&first, &rebuilt));
        first
            .receive(message("old", MessageKind::PeerRequest))
            .unwrap();
        rebuilt.clear().unwrap();
        first.settle("old", MessageState::Completed, None).unwrap();
        assert!(Inbox::load(path).get("old").is_none());
    }
    #[test]
    fn only_an_explicit_retry_rearms_interrupted_peer_processing() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = Inbox::load(dir.path().join("inbox.json"));
        inbox
            .receive(message("peer", MessageKind::PeerRequest))
            .unwrap();
        inbox.claim("peer", 100).unwrap();
        inbox.interrupt_peer_processing().unwrap();
        assert!(!inbox.claim("peer", 200).unwrap());
        assert!(inbox.retry_interrupted_peer("peer", 200).unwrap());
        assert!(inbox.claim("peer", 200).unwrap());
        inbox.receive(message("user", MessageKind::User)).unwrap();
        inbox
            .settle("user", MessageState::Interrupted, None)
            .unwrap();
        assert!(!inbox.retry_interrupted_peer("user", 200).unwrap());
        inbox.settle("peer", MessageState::Completed, None).unwrap();
        assert!(!inbox.retry_interrupted_peer("peer", 300).unwrap());
    }
    fn message(id: &str, kind: MessageKind) -> InboxMessage {
        InboxMessage::new(
            id.into(),
            "nana".into(),
            "vivian".into(),
            "cross_character".into(),
            "peer:vivian:nana".into(),
            kind,
            "有一个真实的问题".into(),
            100,
        )
    }
    #[test]
    fn bursts_merge_only_into_the_same_senders_queued_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.json");
        let inbox = Inbox::load(path.clone());
        let mut first = message("burst", MessageKind::PeerRequest);
        first.text = "第一句".into();
        let mut second = message("follow-up", MessageKind::PeerRequest);
        second.text = "第二句".into();
        second.received_at += 1;
        assert_eq!(inbox.receive_peer_request(first.clone()).unwrap(), ("burst".into(), true));
        let candidate = inbox.pending(MessageKind::PeerRequest).remove(0);
        assert_eq!(inbox.receive_peer_request(second.clone()).unwrap(), ("burst".into(), false));
        let mut other = message("other", MessageKind::PeerRequest);
        other.sender = "other".into();
        assert!(inbox.receive_peer_request(other).unwrap().1);
        let claimed = inbox.claim_message(&candidate.id, 101).unwrap().unwrap();
        assert_eq!(claimed.text, "第一句\n\n第二句");
        assert!(inbox.receive_peer_request(message("third", MessageKind::PeerRequest)).unwrap().1);
        inbox.settle("burst", MessageState::Completed, None).unwrap();
        drop(inbox);

        let restored = Inbox::load(path);
        for original in [first, second] {
            assert_eq!(restored.receive_peer_request(original.clone()).unwrap(), ("burst".into(), false));
            let mut conflict = original;
            conflict.text += "变更";
            assert!(restored.receive_peer_request(conflict).is_err());
        }
        assert_eq!(restored.get("burst").unwrap().text, claimed.text);
        assert_eq!(restored.pending(MessageKind::PeerRequest).len(), 2);
    }

    #[test]
    fn concurrent_retries_deduplicate_by_id_even_when_distinct_messages_have_identical_text() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = Inbox::load(dir.path().join("inbox.json"));
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for id in ["a", "b", "a", "b"] {
                let (inbox, barrier) = (&inbox, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    inbox.receive_peer_request(message(id, MessageKind::PeerRequest)).unwrap();
                });
            }
        });
        let pending = inbox.pending(MessageKind::PeerRequest);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].text, "有一个真实的问题\n\n有一个真实的问题");
    }

    #[test]
    fn receiving_while_another_lane_is_processing_is_durable_and_does_not_change_its_route() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.json");
        let inbox = Inbox::load(path.clone());
        inbox.receive(message("user", MessageKind::User)).unwrap();
        assert!(inbox.claim("user", 100).unwrap());
        inbox
            .receive(message("peer", MessageKind::PeerRequest))
            .unwrap();
        inbox
            .receive(message("work", MessageKind::WorkResult))
            .unwrap();
        let restored = Inbox::load(path);
        assert_eq!(
            restored.get("user").unwrap().state,
            MessageState::Interrupted
        );
        assert_eq!(restored.get("peer").unwrap().state, MessageState::Queued);
        assert_eq!(restored.get("work").unwrap().state, MessageState::Queued);
        assert_eq!(restored.get("peer").unwrap().thread_id, "peer:vivian:nana");
    }
    #[test]
    fn receipts_are_idempotent_and_duplicate_ids_cannot_replace_message_contents() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = Inbox::load(dir.path().join("inbox.json"));
        assert!(inbox
            .receive(message("a", MessageKind::PeerRequest))
            .unwrap());
        assert!(!inbox
            .receive(message("a", MessageKind::PeerRequest))
            .unwrap());
        let mut changed = message("a", MessageKind::PeerRequest);
        changed.recipient = "nana".into();
        assert!(inbox.receive(changed).is_err());
        assert!(inbox.claim("a", 100).unwrap());
        assert!(!inbox.claim("a", 101).unwrap());
        inbox.settle("a", MessageState::Completed, None).unwrap();
        inbox.settle("a", MessageState::Interrupted, None).unwrap();
        assert_eq!(inbox.get("a").unwrap().state, MessageState::Completed);
    }
    #[test]
    fn save_failure_does_not_acknowledge_or_claim_and_interrupted_execution_is_not_replayed() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, "file").unwrap();
        let inbox = Inbox::load(blocked.join("inbox.json"));
        assert!(inbox
            .receive(message("a", MessageKind::PeerRequest))
            .is_err());
        assert!(inbox.get("a").is_none());
        let path = dir.path().join("inbox.json");
        let inbox = Inbox::load(path.clone());
        inbox
            .receive(message("a", MessageKind::PeerRequest))
            .unwrap();
        inbox.claim("a", 100).unwrap();
        assert_eq!(
            Inbox::load(path).get("a").unwrap().state,
            MessageState::Interrupted
        );
    }
    #[test]
    fn busy_deferrals_do_not_consume_model_retries_but_provider_failures_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = Inbox::load(dir.path().join("inbox.json"));
        inbox
            .receive(message("a", MessageKind::PeerRequest))
            .unwrap();
        inbox.claim("a", 100).unwrap();
        inbox.defer("a", 100, false, "busy").unwrap();
        assert_eq!(inbox.get("a").unwrap().attempts, 0);
        assert!(!inbox.claim("a", 104).unwrap());
        for now in [110, 210, 310] {
            assert!(inbox.claim("a", now).unwrap());
            inbox.defer("a", now, true, "provider failed").unwrap();
        }
        assert_eq!(inbox.get("a").unwrap().state, MessageState::Interrupted);
    }
}
