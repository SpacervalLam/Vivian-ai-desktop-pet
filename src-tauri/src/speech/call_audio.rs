//! Per-call audio routing. Odd epochs are muted, and crossing either edge
//! invalidates previously queued audio even if unmute happens immediately.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

pub struct CallAudio {
    start: Instant,
    earliest: AtomicU64,
    epoch: AtomicU64,
    pub speaker: AtomicBool,
}

impl Default for CallAudio {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            earliest: AtomicU64::new(0),
            epoch: AtomicU64::new(0),
            speaker: AtomicBool::new(true),
        }
    }
}

impl CallAudio {
    pub fn muted(&self) -> bool {
        self.epoch.load(Ordering::Acquire) % 2 != 0
    }

    // Changes are serialized by the call manager.
    pub fn mute(&self, muted: bool) {
        if self.muted() != muted {
            self.earliest.store(self.start.elapsed().as_nanos() as u64, Ordering::Release);
            self.epoch.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn stamp(&self, captured: Instant) -> Option<u64> {
        let epoch = self.epoch.load(Ordering::Acquire);
        (epoch % 2 == 0 && captured.saturating_duration_since(self.start).as_nanos()
            >= self.earliest.load(Ordering::Acquire) as u128).then_some(epoch)
    }

    pub fn accepts(&self, stamp: u64) -> bool {
        stamp % 2 == 0 && self.epoch.load(Ordering::Acquire) == stamp
    }
}

#[derive(Clone, Copy)]
pub(super) struct QueuedAudio {
    epoch: u64,
    queued: Instant,
}

/// Per-call counters. Never log from the capture callback, or wait for space
/// in the audio queue. Control and receipt messages have no audio stamp.
#[derive(Default)]
pub(super) struct AudioQueue {
    accepted: AtomicU64,
    full: AtomicU64,
    closed: AtomicU64,
    stale: AtomicU64,
    dequeued: AtomicU64,
    total_wait_us: AtomicU64,
    max_wait_us: AtomicU64,
}

impl AudioQueue {
    pub(super) fn enqueue<T>(
        &self, tx: &tokio::sync::mpsc::Sender<(Option<QueuedAudio>, T)>, epoch: u64, frame: T,
    ) {
        use tokio::sync::mpsc::error::TrySendError;
        let stamp = QueuedAudio { epoch, queued: Instant::now() };
        let counter = match tx.try_send((Some(stamp), frame)) {
            Ok(()) => &self.accepted,
            Err(TrySendError::Full(_)) => &self.full,
            Err(TrySendError::Closed(_)) => &self.closed,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn accept(&self, gate: &CallAudio, stamp: QueuedAudio) -> bool {
        let wait = stamp.queued.elapsed().as_micros() as u64;
        self.dequeued.fetch_add(1, Ordering::Relaxed);
        self.total_wait_us.fetch_add(wait, Ordering::Relaxed);
        self.max_wait_us.fetch_max(wait, Ordering::Relaxed);
        if gate.accepts(stamp.epoch) { return true; }
        self.stale.fetch_add(1, Ordering::Relaxed);
        false
    }
}

impl Drop for AudioQueue {
    fn drop(&mut self) {
        let dequeued = self.dequeued.load(Ordering::Relaxed);
        let accepted = self.accepted.load(Ordering::Relaxed);
        tracing::info!(
            accepted, dequeued,
            abandoned = accepted.saturating_sub(dequeued),
            full = self.full.load(Ordering::Relaxed),
            closed = self.closed.load(Ordering::Relaxed),
            stale = self.stale.load(Ordering::Relaxed),
            mean_wait_us = self.total_wait_us.load(Ordering::Relaxed) / dequeued.max(1),
            max_wait_us = self.max_wait_us.load(Ordering::Relaxed),
            "Realtime audio queue closed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backpressure_disconnects_and_invalidated_audio_are_counted_separately() {
        let stats = AudioQueue::default();
        let gate = CallAudio::default();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let stamp = gate.stamp(Instant::now()).unwrap();
        stats.enqueue(&tx, stamp, 1);
        stats.enqueue(&tx, stamp, 2);
        let (queued, frame) = rx.try_recv().unwrap();
        assert_eq!(frame, 1);
        gate.mute(true);
        gate.mute(false);
        let mut stale = queued.unwrap();
        stale.queued -= std::time::Duration::from_millis(10);
        assert!(!stats.accept(&gate, stale));
        let stamp = gate.stamp(Instant::now()).unwrap();
        stats.enqueue(&tx, stamp, 3);
        assert!(stats.accept(&gate, rx.try_recv().unwrap().0.unwrap()));
        drop(rx);
        stats.enqueue(&tx, stamp, 4);
        assert_eq!(stats.accepted.load(Ordering::Relaxed), 2);
        assert_eq!(stats.dequeued.load(Ordering::Relaxed), 2);
        assert_eq!(stats.stale.load(Ordering::Relaxed), 1);
        assert_eq!(stats.full.load(Ordering::Relaxed), 1);
        assert_eq!(stats.closed.load(Ordering::Relaxed), 1);
        assert!(stats.max_wait_us.load(Ordering::Relaxed) >= 10_000);
    }

    #[test]
    fn muting_discards_delayed_capture_and_queued_audio_across_unmute() {
        let gate = CallAudio::default();
        let before = Instant::now();
        let stamp = gate.stamp(before).unwrap();
        gate.mute(true);
        gate.mute(true);
        assert!(gate.muted());
        assert!(!gate.accepts(stamp));
        assert_eq!(gate.stamp(Instant::now()), None);
        gate.mute(false);
        assert!(!gate.accepts(stamp));
        assert_eq!(gate.stamp(before - std::time::Duration::from_millis(1)), None);
        assert!(gate.accepts(gate.stamp(Instant::now()).unwrap()));
        assert!(gate.speaker.load(Ordering::Acquire));
    }
}
