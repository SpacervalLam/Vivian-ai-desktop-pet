//! Durable FIFO batches: even fewer than three turns survive restart and expire into work.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, VecDeque},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceTurn {
    pub id: String,
    pub role: String,
    pub content: String,
    pub timestamp: f64,
    pub session_id: Option<String>,
    pub metadata: Value,
}
/// Semantic projection for memory only; the original spoken text stays unchanged.
pub fn content_with_sticker(content: &str, metadata: &Value) -> String {
    let Some(sticker) = metadata.get("sticker").filter(|s| s.is_object()) else {
        return content.to_owned();
    };
    let mut semantic = serde_json::Map::new();
    for key in ["id", "character_id", "version", "label", "meaning"] {
        if let Some(value) = sticker.get(key).and_then(Value::as_str) {
            semantic.insert(key.into(), Value::String(value.into()));
        }
    }
    if semantic.get("id").and_then(Value::as_str).is_none_or(str::is_empty) {
        return content.to_owned();
    }
    let annotation = format!("[发送贴纸：{}]", Value::Object(semantic));
    if content.trim().is_empty() { annotation } else { format!("{content}\n{annotation}") }
}
impl SourceTurn {
    /// 抽取层读到的证据文本。
    ///
    /// 面对面发图时，图不在文本里，而是这句话的视觉附件 —— 同一个动作的两半。
    /// 这里把附件就地并进这一行：「说了什么」与「同时给对方看了什么」合起来才算
    /// 一件完整的事；分成两条记录，回忆里就会出现两个互不相关的事件。
    pub fn evidence_text(&self) -> String {
        let text = content_with_sticker(&self.content, &self.metadata);
        let Some(count) = self.metadata.get("attached_images").and_then(Value::as_u64) else {
            return text;
        };
        if count == 0 {
            return text;
        }
        let face_to_face = self
            .metadata
            .get("venue")
            .and_then(Value::as_str)
            .is_some_and(|venue| matches!(venue, "direct" | "broadcast"));
        let seen = match (face_to_face, count) {
            // 当面：图是递给对方看的，不是"发送"
            (true, 1) => "说话时把一张图片递给对方看了".to_string(),
            (true, n) => format!("说话时给对面看了 {n} 张图片"),
            (false, 1) => "同时发了一张图片".to_string(),
            (false, n) => format!("同时发了 {n} 张图片"),
        };
        format!("{text}（{seen}）")
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Batch {
    pub id: String,
    pub sources: Vec<SourceTurn>,
    pub attempts: u32,
    pub retry_at: f64,
    #[serde(default)]
    pub analysis: Option<Value>,
    #[serde(default)]
    pub completed: BTreeSet<usize>,
    #[serde(default)]
    pub targets: std::collections::BTreeMap<usize, Vec<String>>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct State {
    pending: VecDeque<Batch>,
    partial: Vec<SourceTurn>,
    first_at: Option<f64>,
}
pub struct Queue {
    path: PathBuf,
    state: parking_lot::Mutex<State>,
    pub execution: std::sync::Arc<tokio::sync::Mutex<()>>,
}
impl Queue {
    pub fn shared(path: impl AsRef<Path>) -> std::sync::Arc<Self> {
        static REGISTRY: once_cell::sync::Lazy<
            parking_lot::Mutex<std::collections::HashMap<PathBuf, std::sync::Weak<Queue>>>,
        > = once_cell::sync::Lazy::new(Default::default);
        let path = path.as_ref().to_path_buf();
        let mut registry = REGISTRY.lock();
        if let Some(queue) = registry.get(&path).and_then(std::sync::Weak::upgrade) {
            return queue;
        }
        let queue = std::sync::Arc::new(Self::new(&path));
        registry.insert(path, std::sync::Arc::downgrade(&queue));
        queue
    }
    pub fn new(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let state = crate::utils::fs::load_json_or_backup(&path)
            .or_else(|| {
                crate::utils::fs::load_json_or_backup(&path.with_extension("previous.json"))
            })
            .unwrap_or_default();
        Self {
            path,
            state: parking_lot::Mutex::new(state),
            execution: std::sync::Arc::new(tokio::sync::Mutex::new(())),
        }
    }
    fn change<R>(&self, mutate: impl FnOnce(&mut State) -> R) -> Result<R, String> {
        let mut state = self.state.lock();
        let mut next = state.clone();
        let result = mutate(&mut next);
        let text = serde_json::to_string(&next).map_err(|e| e.to_string())?;
        let previous = serde_json::to_string(&*state).map_err(|e| e.to_string())?;
        crate::utils::fs::write_atomic(&self.path.with_extension("previous.json"), &previous)
            .map_err(|e| e.to_string())?;
        crate::utils::fs::write_atomic(&self.path, &text).map_err(|e| e.to_string())?;
        *state = next;
        Ok(result)
    }
    pub fn sources(&self) -> Vec<SourceTurn> {
        let state = self.state.lock();
        state
            .pending
            .iter()
            .flat_map(|b| b.sources.iter())
            .chain(state.partial.iter())
            .cloned()
            .collect()
    }
    pub fn clear(&self) -> Result<(), String> {
        let mut state = self.state.lock();
        let next = State::default();
        let text = serde_json::to_string(&next).map_err(|e| e.to_string())?;
        // Clear both checkpoints before reset can proceed; the worker holds execution.
        crate::utils::fs::write_atomic(&self.path.with_extension("previous.json"), &text)
            .map_err(|e| e.to_string())?;
        crate::utils::fs::write_atomic(&self.path, &text).map_err(|e| e.to_string())?;
        *state = next;
        Ok(())
    }
    pub fn enqueue(&self, sources: Vec<SourceTurn>, now: f64) -> Result<(), String> {
        self.change(|state| {
            for source in sources {
                if state.partial.iter().any(|s| s.id == source.id)
                    || state
                        .pending
                        .iter()
                        .any(|b| b.sources.iter().any(|s| s.id == source.id))
                {
                    continue;
                }
                state.first_at.get_or_insert(now);
                state.partial.push(source);
            }
            Self::flush(state, now, false);
        })
    }
    fn flush(state: &mut State, now: f64, aged: bool) {
        if state.partial.is_empty() {
            return;
        }
        if state.partial.len() < 6 && !(aged && state.first_at.is_some_and(|t| now - t >= 60.0)) {
            return;
        }
        let sources = std::mem::take(&mut state.partial);
        state.first_at = None;
        // Identity comes from immutable host message IDs, not generated memory text.
        let id = sources
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>()
            .join("/");
        state.pending.push_back(Batch {
            id,
            sources,
            attempts: 0,
            retry_at: now,
            analysis: None,
            completed: BTreeSet::new(),
            targets: Default::default(),
        });
    }
    pub fn ready(&self, now: f64) -> Result<Option<Batch>, String> {
        if self.state.lock().first_at.is_some_and(|t| now - t >= 60.0) {
            self.change(|s| Self::flush(s, now, true))?;
        }
        Ok(self
            .state
            .lock()
            .pending
            .front()
            .filter(|b| b.retry_at <= now)
            .cloned())
    }
    pub fn analysis(&self, id: &str, value: Value) -> Result<(), String> {
        self.change(|s| {
            if let Some(b) = s.pending.front_mut().filter(|b| b.id == id) {
                b.analysis = Some(value);
            }
        })
    }
    pub fn targets(&self, id: &str, index: usize, targets: Vec<String>) -> Result<(), String> {
        self.change(|s| {
            if let Some(b) = s.pending.front_mut().filter(|b| b.id == id) {
                b.targets.entry(index).or_insert(targets);
            }
        })
    }
    pub fn complete_operation(&self, id: &str, index: usize) -> Result<(), String> {
        self.change(|s| {
            if let Some(b) = s.pending.front_mut().filter(|b| b.id == id) {
                b.completed.insert(index);
            }
        })
    }
    pub fn finish(&self, id: &str) -> Result<(), String> {
        self.change(|s| {
            if s.pending.front().is_some_and(|b| b.id == id) {
                s.pending.pop_front();
            }
        })
    }
    pub fn retry(&self, id: &str, now: f64) -> Result<(), String> {
        const MAX_BATCH_ATTEMPTS: u32 = 5;
        self.change(|s| {
            let dead_letter = if let Some(b) = s.pending.front_mut().filter(|b| b.id == id) {
                b.attempts = b.attempts.saturating_add(1);
                if b.attempts >= MAX_BATCH_ATTEMPTS {
                    tracing::error!(
                        batch_id = %b.id,
                        attempts = b.attempts,
                        turns = b.sources.len(),
                        "[ExtractionQueue] 毒丸批次达到最大重试次数，移出队列以防止永久队头死锁"
                    );
                    true
                } else {
                    b.retry_at = now + (2f64.powi(b.attempts.min(8) as i32)).min(300.0);
                    false
                }
            } else {
                false
            };
            if dead_letter {
                s.pending.pop_front();
            }
        })
    }
}

/// A candidate can refer only to the current batch's actual speaker and original quote.
pub fn source_for_quote<'a>(
    sources: &'a [SourceTurn],
    subject: &str,
    quote: &str,
    char_id: &str,
) -> Option<&'a SourceTurn> {
    if quote.trim().is_empty() {
        return None;
    }
    sources.iter().rev().find(|s| {
        let speaker = s.metadata["speaker"]
            .as_str()
            .unwrap_or(if s.role == "user" { "user" } else { char_id });
        let permitted = match subject {
            "user" => speaker == "user" && s.role == "user",
            "self" => speaker == char_id && s.role == "assistant",
            "general" => {
                (speaker == "user" && s.role == "user")
                    || (speaker == char_id && s.role == "assistant")
            }
            _ => false,
        };
        permitted && (s.content.contains(quote) || s.evidence_text().contains(quote))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sticker_evidence_survives_restart_and_is_not_user_testimony() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stickers.json");
        let mut turn = source("sticker-turn");
        turn.role = "assistant".into();
        turn.content.clear();
        turn.metadata = serde_json::json!({"speaker":"vivian","sticker":{
            "id":"vivian_thanks_01","character_id":"vivian","version":"2",
            "label":"谢谢","meaning":"感谢对方的用心","filename":"unused.webp"}});
        let queue = Queue::new(&path);
        queue.enqueue(vec![turn], 0.0).unwrap();
        drop(queue);
        let batch = Queue::new(&path).ready(60.0).unwrap().unwrap();
        let evidence = batch.sources[0].evidence_text();
        assert!(evidence.contains("发送贴纸"));
        assert!(evidence.contains("vivian_thanks_01"));
        assert!(evidence.contains("感谢对方的用心"));
        assert!(!evidence.contains("filename"));
        assert!(batch.sources[0].content.is_empty());
        assert!(source_for_quote(&batch.sources,"self","感谢对方的用心","vivian").is_some());
        assert!(source_for_quote(&batch.sources,"user","感谢对方的用心","vivian").is_none());
        assert_eq!(content_with_sticker("原话", &serde_json::json!({"sticker":null})), "原话");
        assert_eq!(content_with_sticker("原话", &serde_json::json!({"sticker":{}})), "原话");
    }
    fn source(id: &str) -> SourceTurn {
        SourceTurn {
            id: id.into(),
            role: "user".into(),
            content: "相同的偏好".into(),
            timestamp: 1.0,
            session_id: Some("session".into()),
            metadata: serde_json::json!({"speaker":"user","channel":"direct"}),
        }
    }
    #[test]
    fn partial_turns_restart_retry_and_receipts_are_durable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let queue = Queue::new(&path);
        queue.enqueue(vec![source("first")], 0.0).unwrap();
        assert!(queue.ready(59.0).unwrap().is_none());
        drop(queue);
        let queue = Queue::new(&path);
        let job = queue.ready(60.0).unwrap().unwrap();
        queue
            .analysis(&job.id, serde_json::json!({"operations":[]}))
            .unwrap();
        queue
            .targets(&job.id, 0, vec!["original target".into()])
            .unwrap();
        queue.complete_operation(&job.id, 0).unwrap();
        queue.retry(&job.id, 60.0).unwrap();
        assert!(queue.ready(61.0).unwrap().is_none());
        drop(queue);
        let queue = Queue::new(&path);
        let job = queue.ready(62.0).unwrap().unwrap();
        assert_eq!(job.attempts, 1);
        assert!(job.completed.contains(&0));
        assert!(job.analysis.is_some());
        assert_eq!(job.targets[&0], vec!["original target"]);
        queue.finish("stale").unwrap();
        assert!(queue.ready(62.0).unwrap().is_some());
        queue.finish(&job.id).unwrap();
        assert!(queue.ready(100.0).unwrap().is_none());
    }
    #[test]
    fn corrupted_queue_uses_backup_and_clear_cannot_resurrect_old_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let queue = Queue::new(&path);
        queue.enqueue(vec![source("first")], 0.0).unwrap();
        let job = queue.ready(60.0).unwrap().unwrap();
        queue.retry(&job.id, 60.0).unwrap();
        drop(queue);
        std::fs::write(&path, "broken").unwrap();
        let queue = Queue::new(&path);
        assert!(queue.ready(100.0).unwrap().is_some());
        queue.clear().unwrap();
        drop(queue);
        std::fs::write(&path, "broken again").unwrap();
        let queue = Queue::new(&path);
        assert!(queue.sources().is_empty());
    }
    #[test]
    fn quotation_is_scoped_to_batch_and_actual_speaker() {
        let mut a = source("older");
        let mut b = source("actual");
        b.timestamp = 2.0;
        let sources = vec![a.clone(), b];
        assert_eq!(
            source_for_quote(&sources, "user", "偏好", "vivian")
                .unwrap()
                .id,
            "actual"
        );
        a.metadata["speaker"] = Value::String("nana".into());
        assert!(source_for_quote(&[a], "user", "偏好", "vivian").is_none());
        assert!(source_for_quote(&sources, "self", "偏好", "vivian").is_none());
    }
    #[test]
    fn failed_persistence_does_not_acknowledge_or_clear_work() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let queue = Queue::new(&path);
        queue.enqueue(vec![source("first")], 0.0).unwrap();
        let batch = queue.ready(60.0).unwrap().unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(queue.finish(&batch.id).is_err());
        assert!(queue.ready(60.0).unwrap().is_some());
    }
}
