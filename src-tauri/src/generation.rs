//! Scope a stop request to the stream that actually owns the character turn.
//! Admission, stopping and settlement share a short synchronous critical section.
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::Notify;

#[derive(Default)]
struct Signal {
    cancelled: AtomicBool,
    wake: Notify,
}

impl Signal {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.wake.notify_one();
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[derive(Default)]
struct Lane {
    active: Option<String>,
    streams: HashMap<String, Arc<Signal>>,
    // Compatibility for non-streaming turns which still use a character flag.
    legacy: bool,
}

#[derive(Default)]
pub(crate) struct Generations(Mutex<HashMap<String, Lane>>);

pub(crate) struct Generation {
    registry: Arc<Generations>,
    character: String,
    stream: String,
    signal: Arc<Signal>,
    registered: bool,
}

impl Generations {
    pub fn queue(self: &Arc<Self>, character: &str, stream: &str) -> Result<Generation, String> {
        if stream.is_empty() {
            return Err("消息流 ID 不能为空".into());
        }
        let mut lanes = self.0.lock();
        let lane = lanes.entry(character.to_string()).or_default();
        if lane.streams.contains_key(stream) {
            return Err("消息流 ID 重复".into());
        }
        let signal = Arc::new(Signal::default());
        lane.streams.insert(stream.into(), signal.clone());
        Ok(Generation {
            registry: self.clone(), character: character.into(), stream: stream.into(),
            signal, registered: true,
        })
    }

    /// Interrupt only the matched active execution. A late scoped stop never
    /// falls through to the compatibility path or another stream.
    pub fn stop(&self, character: &str, stream: Option<&str>, interrupt: impl FnOnce()) -> bool {
        let mut lanes = self.0.lock();
        if let Some(stream) = stream {
            let Some(lane) = lanes.get(character) else { return false };
            let Some(signal) = lane.streams.get(stream) else { return false };
            if signal.cancelled() { return true; }
            signal.cancel();
            if lane.active.as_deref() != Some(stream) { return true; }
        } else {
            let lane = lanes.entry(character.into()).or_default();
            if let Some(active) = lane.active.as_ref().and_then(|id| lane.streams.get(id)) {
                active.cancel();
            } else {
                lane.legacy = true;
            }
        }
        // The revision must advance before finish() allows a successor in.
        interrupt();
        true
    }

    pub fn reset(&self, character: &str) {
        let mut lanes = self.0.lock();
        if let Some(lane) = lanes.get_mut(character) {
            lane.legacy = false;
            if lane.streams.is_empty() { lanes.remove(character); }
        }
    }

    pub fn cancelled(&self, character: &str) -> bool {
        self.0.lock().get(character).is_some_and(|lane| {
            lane.active.as_ref().and_then(|id| lane.streams.get(id))
                .map_or(lane.legacy, |signal| signal.cancelled())
        })
    }

    pub fn remove(&self, character: &str) {
        if let Some(lane) = self.0.lock().remove(character) {
            for signal in lane.streams.values() { signal.cancel(); }
        }
    }
}

tokio::task_local! { static CURRENT: Arc<Signal>; }

/// Check before committing model output. Do not drop a running tool future.
pub(crate) fn cancelled() -> bool {
    CURRENT.try_with(|signal| signal.cancelled()).unwrap_or(false)
}

impl Generation {
    pub async fn scope<F: std::future::Future>(&self, future: F) -> F::Output {
        CURRENT.scope(self.signal.clone(), future).await
    }

    pub fn cancelled_check(&self) -> impl Fn() -> bool + Send + Sync + 'static {
        let signal = self.signal.clone();
        move || signal.cancelled()
    }

    pub fn cancelled(&self) -> bool { self.signal.cancelled() }

    pub async fn wait_cancelled(&self) {
        if !self.cancelled() { self.signal.wake.notified().await; }
    }

    /// Call only after acquiring the character's serial turn lock. Bind the
    /// returned guard *after* that lock so early exits release it first.
    pub fn start(self) -> Option<Self> {
        {
            let mut lanes = self.registry.0.lock();
            let lane = lanes.get_mut(&self.character)?;
            if self.cancelled() || lane.active.is_some() { return None; }
            lane.legacy = false;
            lane.active = Some(self.stream.clone());
        }
        Some(self)
    }

    fn release(&mut self) {
        if !self.registered { return; }
        self.registered = false;
        let mut lanes = self.registry.0.lock();
        let Some(lane) = lanes.get_mut(&self.character) else { return };
        // A reinstall may already own the same character and stream names.
        if !lane.streams.get(&self.stream).is_some_and(|s| Arc::ptr_eq(s, &self.signal)) {
            return;
        }
        lane.streams.remove(&self.stream);
        if lane.active.as_ref() == Some(&self.stream) { lane.active = None; }
        if lane.streams.is_empty() && !lane.legacy { lanes.remove(&self.character); }
    }

    pub fn finish(mut self) -> bool {
        self.release();
        self.cancelled()
    }
}

impl Drop for Generation {
    fn drop(&mut self) { self.release(); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn queued_stop_wakes_only_its_waiter_and_cannot_cancel_the_next_turn() {
        let state = Arc::new(Generations::default());
        let a = state.queue("x", "a").unwrap().start().unwrap();
        let b = state.queue("x", "b").unwrap();
        assert!(state.queue("x", "a").is_err());
        assert!(state.stop("x", Some("b"), || panic!("interrupted a")));
        tokio::time::timeout(std::time::Duration::from_secs(1), b.wait_cancelled()).await.unwrap();
        assert!(b.start().is_none());
        assert!(!a.finish());
        let c = state.queue("x", "c").unwrap().start().unwrap();
        assert!(!state.stop("x", Some("a"), || panic!("interrupted c")));
        assert!(!c.finish());
        assert!(state.0.lock().is_empty());
    }

    #[test]
    fn legacy_stops_active_only_and_resets_cannot_uncancel_it() {
        let state = Arc::new(Generations::default());
        let a = state.queue("x", "a").unwrap().start().unwrap();
        let b = state.queue("x", "b").unwrap();
        let other = state.queue("y", "a").unwrap().start().unwrap();
        let mut interrupts = 0;
        state.stop("x", None, || interrupts += 1);
        state.reset("x");
        assert!(state.cancelled("x"));
        assert!(a.finish());
        assert_eq!(interrupts, 1);
        assert!(!other.finish());
        assert!(!b.start().unwrap().finish());
        state.stop("x", None, || {});
        assert!(state.cancelled("x"));
        state.reset("x");
        assert!(state.0.lock().is_empty());
    }

    #[test]
    fn reinstall_and_late_guard_drop_preserve_new_stream() {
        let state = Arc::new(Generations::default());
        let old = state.queue("x", "a").unwrap();
        state.remove("x");
        let new = state.queue("x", "a").unwrap().start().unwrap();
        assert!(old.start().is_none());
        let mut interrupts = 0;
        for _ in 0..2 { assert!(state.stop("x", Some("a"), || interrupts += 1)); }
        assert_eq!(interrupts, 1);
        assert!(new.finish());
        drop(state.queue("x", "timeout").unwrap());
        assert!(state.0.lock().is_empty());
    }
}
