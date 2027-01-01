//! Bounded, transcript-free stage timings. Samples never combine different stages.
use std::{collections::{HashMap, VecDeque}, sync::LazyLock, time::Instant};
use std::sync::{OnceLock, atomic::{AtomicU64, Ordering}};
use parking_lot::Mutex;
use serde::Serialize;

#[derive(Clone, Serialize)]
pub struct Sample { pub mode: String, pub stage: String, pub elapsed_ms: f64 }
#[derive(Default)]
pub struct Ledger { pending: HashMap<(String, String, String), u64>, samples: VecDeque<Sample> }
impl Ledger {
    pub fn begin(&mut self, mode: &str, key: &str, stage: &str, now: u64) {
        self.pending.retain(|_, start| now.saturating_sub(*start) < 300_000);
        let id = (mode.into(), key.into(), stage.into());
        if self.pending.len() >= 128 && !self.pending.contains_key(&id) {
            if let Some(oldest) = self.pending.iter().min_by_key(|(_, at)| *at).map(|(key, _)| key.clone()) {
                self.pending.remove(&oldest);
            }
        }
        self.pending.insert(id, now);
    }
    pub fn finish(&mut self, mode: &str, key: &str, stage: &str, now: u64) {
        let Some(start) = self.pending.remove(&(mode.into(), key.into(), stage.into())) else { return; };
        self.record(mode, stage, start, now);
    }
    fn record(&mut self, mode: &str, stage: &str, start: u64, now: u64) {
        if now < start || now - start > 300_000 { return; }
        self.samples.push_back(Sample { mode:mode.into(), stage:stage.into(), elapsed_ms:(now-start) as f64 });
        while self.samples.len() > 200 { self.samples.pop_front(); }
    }
    pub fn report(&self) -> serde_json::Value {
        let mut groups: HashMap<String, Vec<f64>> = HashMap::new();
        for sample in &self.samples { groups.entry(format!("{}:{}",sample.mode,sample.stage)).or_default().push(sample.elapsed_ms); }
        let groups: std::collections::BTreeMap<_,_> = groups.into_iter().map(|(key, mut values)| {
            values.sort_by(f64::total_cmp);
            let percentile = |p:f64| values[((values.len() as f64 * p).ceil() as usize).saturating_sub(1)];
            (key, serde_json::json!({"count":values.len(),"p50_ms":percentile(0.5),"p95_ms":percentile(0.95)}))
        }).collect();
        serde_json::json!({"samples":self.samples,"groups":groups})
    }
}
static CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);
static LEDGER: LazyLock<Mutex<Ledger>> = LazyLock::new(Default::default);
pub fn now_ms() -> u64 { CLOCK.elapsed().as_millis() as u64 + 1 }
pub fn begin(mode:&str, key:&str, stage:&str) { LEDGER.lock().begin(mode,key,stage,now_ms()); }
pub fn record(mode:&str, stage:&str, start:u64, end:u64) {
    if start == 0 || end == 0 { return; }
    LEDGER.lock().record(mode, stage, start, end);
}
pub fn finish(mode:&str, key:&str, stage:&str) { LEDGER.lock().finish(mode,key,stage,now_ms()); }
pub fn report() -> serde_json::Value { LEDGER.lock().report() }

/// Per-turn times stay with the emitter. A cancelled request drops its samples
/// without leaving a pending stream key. No text or character IDs are retained.
#[derive(Default)]
pub(crate) struct ReplyTiming {
    requested: u64,
    queued: OnceLock<u64>,
    first_model: OnceLock<u64>,
    first_text: OnceLock<u64>,
    last_text: AtomicU64,
}

impl ReplyTiming {
    pub(crate) fn new() -> Self {
        Self { requested: now_ms(), ..Self::default() }
    }

    pub(crate) fn queued(&self) {
        self.queued.get_or_init(now_ms);
    }

    pub(crate) fn model_chunk(&self) {
        self.first_model.get_or_init(|| {
            let at = now_ms();
            record("chat", "request_to_first_model_chunk", self.requested, at);
            mark_chat("first_reply_chunk");
            at
        });
    }

    // Only count nonblank chunks successfully submitted to the window event bus.
    pub(crate) fn text_emitted(&self) {
        self.observe_text(now_ms());
    }

    fn observe_text(&self, at: u64) {
        self.first_text.get_or_init(|| at);
        self.last_text.fetch_max(at, Ordering::Relaxed);
    }

    pub(crate) fn done(&self, has_final_text: bool) {
        self.record_delivery(&mut LEDGER.lock(), now_ms(), has_final_text);
    }

    fn record_delivery(&self, ledger: &mut Ledger, end: u64, has_final_text: bool) {
        let Some(&queue) = self.queued.get() else { return };
        if let Some(&first) = self.first_text.get() {
            ledger.record("chat", "queue_to_first_text", queue, first);
            ledger.record("chat", "last_text_to_done", self.last_text.load(Ordering::Relaxed), end);
        } else if has_final_text {
            // A final-only response has no separate last chunk or synthesis interval.
            ledger.record("chat", "queue_to_final_only_text", queue, end);
        }
    }
}

#[derive(Clone)]
pub struct ChatTiming { id: String, start: u64 }
tokio::task_local! { static CHAT_TIMING: ChatTiming; }
pub async fn scope_chat<F: std::future::Future>(id: String, work: F) -> F::Output {
    scope_chat_since(id, now_ms(), work).await
}
pub(crate) async fn scope_chat_since<F: std::future::Future>(id: String, start: u64, work: F) -> F::Output {
    CHAT_TIMING.scope(ChatTiming { id, start }, work).await
}
pub fn capture_chat() -> Option<ChatTiming> { CHAT_TIMING.try_with(Clone::clone).ok() }
pub fn mark_chat(stage: &str) { if let Some(timing) = capture_chat() { timing.mark(stage); } }
impl ChatTiming {
    pub fn mark(&self, stage: &str) {
        let end = now_ms();
        LEDGER.lock().record("chat", stage, self.start, end);
        tracing::info!(stream_id=%self.id, stage, elapsed_ms=end.saturating_sub(self.start), "Companion response timeline");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlapping_delivery_times_keep_first_last_silence_and_final_only_separate() {
        let mut ledger = Ledger::default();
        let a = ReplyTiming::default();
        let b = ReplyTiming::default();
        a.queued.set(10).unwrap();
        b.queued.set(80).unwrap();
        a.observe_text(40);
        b.observe_text(90);
        a.observe_text(140);
        b.record_delivery(&mut ledger, 120, true);
        a.record_delivery(&mut ledger, 400, true);
        let silent = ReplyTiming::default();
        silent.queued.set(50).unwrap();
        silent.record_delivery(&mut ledger, 100, false);
        assert_eq!(ledger.samples.len(), 4);
        let final_only = ReplyTiming::default();
        final_only.queued.set(25).unwrap();
        final_only.record_delivery(&mut ledger, 110, true);
        let groups = ledger.report()["groups"].clone();
        assert_eq!(groups["chat:queue_to_first_text"]["count"], 2);
        assert_eq!(groups["chat:queue_to_first_text"]["p95_ms"], 30.0);
        assert_eq!(groups["chat:last_text_to_done"]["p95_ms"], 260.0);
        assert_eq!(groups["chat:queue_to_final_only_text"]["p50_ms"], 85.0);
    }

    #[test]
    fn timing_capacity_only_evicts_the_oldest_pending_stage() {
        let mut ledger = Ledger::default();
        for index in 1..=129 { ledger.begin("tts", &index.to_string(), "pending", index); }
        assert_eq!(ledger.pending.len(), 128);
        ledger.finish("tts", "1", "pending", 140);
        ledger.finish("tts", "2", "pending", 140);
        ledger.finish("tts", "129", "pending", 140);
        assert_eq!(ledger.samples.len(), 2);
        assert_eq!(ledger.samples[0].elapsed_ms, 138.0);
    }

    #[test]
    fn isolation_dedup_timeout_and_stage_percentiles() {
        let mut ledger=Ledger::default();
        ledger.begin("chat","a","first_chunk",10); ledger.begin("chat","b","first_chunk",30);
        ledger.finish("chat","b","first_chunk",80); ledger.finish("chat","a","first_chunk",110);
        ledger.finish("chat","a","first_chunk",999);
        ledger.begin("tts","a","playback",100); ledger.finish("tts","a","playback",120);
        let report=ledger.report();
        assert_eq!(report["samples"].as_array().unwrap().len(),3);
        assert_eq!(report["groups"]["chat:first_chunk"]["p95_ms"],100.0);
        assert_eq!(report["groups"]["tts:playback"]["p50_ms"],20.0);
        ledger.begin("chat","stale","first_chunk",1); ledger.finish("chat","stale","first_chunk",400_000);
        assert_eq!(ledger.samples.len(),3);
        for index in 0..250 { ledger.begin("tts","bounded","playback",index); ledger.finish("tts","bounded","playback",index+1); }
        assert_eq!(ledger.samples.len(),200);
    }
}
