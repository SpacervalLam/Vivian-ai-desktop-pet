//! Guard against unsolicited interruptions while another character is replying.
//! Each acquisition has its own lifetime, including overlapping turns of one character.
use parking_lot::Mutex;
use std::sync::{Arc, LazyLock, Weak};
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(15);
pub(crate) static FOCUS: LazyLock<FocusLeases> = LazyLock::new(FocusLeases::default);

#[derive(Default)]
pub(crate) struct FocusLeases {
    active: Mutex<Vec<Weak<FocusLease>>>,
}

#[must_use = "keep the lease alive through generation"]
pub(crate) struct FocusLease {
    character: String,
    until: Instant,
}

impl FocusLeases {
    pub(crate) fn acquire(&self, character: &str) -> Arc<FocusLease> {
        self.acquire_at(character, Instant::now())
    }

    fn acquire_at(&self, character: &str, now: Instant) -> Arc<FocusLease> {
        let lease = Arc::new(FocusLease {
            character: character.to_owned(),
            until: now + TTL,
        });
        let mut active = self.active.lock();
        active.retain(|item| item.upgrade().is_some_and(|other| other.until > now));
        active.push(Arc::downgrade(&lease));
        lease
    }

    pub(crate) fn blocked_by_other(&self, character: &str) -> Option<String> {
        self.blocked_at(character, Instant::now())
    }

    fn blocked_at(&self, character: &str, now: Instant) -> Option<String> {
        self.active
            .lock()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|other| other.character != character && other.until > now)
            .map(|other| other.character.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_completion_cannot_release_the_next_turn_of_the_same_character() {
        let leases = FocusLeases::default();
        let a = leases.acquire("one");
        let b = leases.acquire("one");
        drop(a);
        assert_eq!(leases.blocked_by_other("one"), None);
        assert_eq!(leases.blocked_by_other("two").as_deref(), Some("one"));
        drop(b);
        assert_eq!(leases.blocked_by_other("two"), None);
    }

    #[test]
    fn a_finished_or_expired_turn_cannot_hold_others_indefinitely() {
        let leases = FocusLeases::default();
        let start = Instant::now();
        let still_running = leases.acquire_at("one", start);
        assert!(leases
            .blocked_at("two", start + TTL - Duration::from_millis(1))
            .is_some());
        assert!(leases.blocked_at("two", start + TTL).is_none());
        let other = leases.acquire_at("three", start + TTL);
        assert_eq!(leases.active.lock().len(), 1);
        drop(still_running);
        assert_eq!(
            leases.blocked_at("one", start + TTL).as_deref(),
            Some("three")
        );
        drop(other);
        assert!(leases.blocked_at("one", start + TTL).is_none());
    }
}
