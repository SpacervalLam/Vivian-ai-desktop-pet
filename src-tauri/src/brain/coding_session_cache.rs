//! Lightweight catalog with stable references to histories hydrated on demand.
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, OnceLock,
    },
};

const DEFAULT_MAX_CLEAN_LOADED: usize = 16;

struct Slot<T> {
    head: T,
    value: OnceLock<Option<T>>,
    touched: AtomicU64,
}
pub struct Catalog<T> {
    slots: BTreeMap<String, Slot<T>>,
    removed: std::collections::BTreeSet<String>,
    dirty: BTreeMap<String, u64>,
    revision: u64,
    clock: AtomicU64,
    load: Arc<dyn Fn(&str) -> Option<T> + Send + Sync>,
    summarize: Arc<dyn Fn(&T) -> T + Send + Sync>,
}

impl<T: Clone> Catalog<T> {
    pub fn new(
        heads: Vec<(String, T)>,
        load: impl Fn(&str) -> Option<T> + Send + Sync + 'static,
        summarize: impl Fn(&T) -> T + Send + Sync + 'static,
    ) -> Self {
        Self {
            slots: heads
                .into_iter()
                .map(|(id, head)| {
                    (
                        id,
                        Slot {
                            head,
                            value: OnceLock::new(),
                            touched: AtomicU64::new(0),
                        },
                    )
                })
                .collect(),
            removed: Default::default(),
            dirty: Default::default(),
            revision: 0,
            clock: AtomicU64::new(1),
            load: Arc::new(load),
            summarize: Arc::new(summarize),
        }
    }
    fn touch(&self, slot: &Slot<T>) {
        let tick = self.clock.fetch_add(1, Ordering::Relaxed);
        slot.touched.store(tick, Ordering::Relaxed);
    }
    pub fn insert(&mut self, id: String, value: T) -> Option<T> {
        self.removed.remove(&id);
        self.revision += 1;
        self.dirty.insert(id.clone(), self.revision);
        let head = (self.summarize)(&value);
        let cell = OnceLock::new();
        cell.set(Some(value)).ok();
        let tick = self.clock.fetch_add(1, Ordering::Relaxed);
        self.slots
            .insert(
                id,
                Slot {
                    head,
                    value: cell,
                    touched: AtomicU64::new(tick),
                },
            )
            .map(|old| old.value.into_inner().flatten().unwrap_or(old.head))
    }
    pub fn get(&self, id: &str) -> Option<&T> {
        let slot = self.slots.get(id)?;
        let out = slot.value.get_or_init(|| (self.load)(id)).as_ref();
        if out.is_some() {
            self.touch(slot);
        }
        out
    }
    pub fn retry_failed(&mut self, id: &str) {
        if let Some(slot) = self.slots.get_mut(id) {
            if slot.value.get().is_some_and(Option::is_none) {
                slot.value.take();
            }
        }
    }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut T> {
        self.retry_failed(id);
        let tick = self.clock.fetch_add(1, Ordering::Relaxed);
        let slot = self.slots.get_mut(id)?;
        slot.value.get_or_init(|| (self.load)(id));
        slot.touched.store(tick, Ordering::Relaxed);
        let value = slot.value.get_mut()?.as_mut()?;
        self.revision += 1;
        self.dirty.insert(id.into(), self.revision);
        Some(value)
    }
    pub fn remove(&mut self, id: &str) -> Option<T> {
        if self.slots.contains_key(id) {
            self.removed.insert(id.to_string());
            self.revision += 1;
            self.dirty.insert(id.into(), self.revision);
        }
        self.slots
            .remove(id)
            .map(|slot| slot.value.into_inner().flatten().unwrap_or(slot.head))
    }
    pub fn contains_key(&self, id: &str) -> bool {
        self.slots.contains_key(id)
    }
    /// Update metadata on all cached heads and already-loaded values without hydrating
    /// cold sessions from disk. Only loaded sessions whose value changed are marked dirty.
    pub fn update_all(&mut self, mut f: impl FnMut(&mut T) -> bool) -> usize {
        let mut changed = 0usize;
        for (id, slot) in &mut self.slots {
            let mut slot_changed = false;
            if let Some(Some(value)) = slot.value.get_mut() {
                if f(value) {
                    slot.head = (self.summarize)(value);
                    self.revision += 1;
                    self.dirty.insert(id.clone(), self.revision);
                    slot_changed = true;
                }
            } else if f(&mut slot.head) {
                slot_changed = true;
            }
            if slot_changed {
                changed += 1;
            }
        }
        changed
    }
    pub fn removed(&self) -> Vec<String> {
        self.removed.iter().cloned().collect()
    }
    /// Iterating never hydrates old histories.
    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.slots.values().map(|slot| {
            slot.value
                .get()
                .and_then(Option::as_ref)
                .unwrap_or(&slot.head)
        })
    }
    pub fn heads(&self) -> Vec<(String, T)> {
        self.slots
            .iter()
            .map(|(id, slot)| {
                (
                    id.clone(),
                    slot.value
                        .get()
                        .and_then(Option::as_ref)
                        .map(|value| (self.summarize)(value))
                        .unwrap_or_else(|| slot.head.clone()),
                )
            })
            .collect()
    }
    pub fn loaded(&self) -> Vec<(String, T)> {
        self.slots
            .iter()
            .filter_map(|(id, slot)| {
                slot.value
                    .get()
                    .and_then(Option::as_ref)
                    .map(|value| (id.clone(), value.clone()))
            })
            .collect()
    }

    /// Copy only changed sessions. Acknowledgement cannot erase a later edit.
    pub fn pending(&self) -> Pending<T> {
        let mut pending = Pending { loaded: Vec::new(), heads: Vec::new(), deleted: Vec::new(), revisions: Vec::new() };
        for (id, revision) in &self.dirty {
            pending.revisions.push((id.clone(), *revision));
            if let Some(slot) = self.slots.get(id) {
                if let Some(value) = slot.value.get().and_then(Option::as_ref) {
                    pending.loaded.push((id.clone(), value.clone()));
                    pending.heads.push((id.clone(), (self.summarize)(value)));
                }
            } else if self.removed.contains(id) { pending.deleted.push(id.clone()); }
        }
        pending
    }
    pub fn has_pending(&self) -> bool { !self.dirty.is_empty() }
    pub fn acknowledge(&mut self, revisions: &[(String, u64)]) {
        for (id, revision) in revisions {
            if self.dirty.get(id) == Some(revision) {
                self.dirty.remove(id);
                if !self.slots.contains_key(id) { self.removed.remove(id); }
            }
        }
        self.evict_clean_oldest(DEFAULT_MAX_CLEAN_LOADED);
    }

    /// Release full histories for least-recently-used clean sessions beyond `max_loaded`,
    /// keeping their summarized `head` intact so list views remain instant without pinning
    /// every opened session in RAM for the lifetime of the process.
    pub fn evict_clean_oldest(&mut self, max_loaded: usize) {
        let mut clean_loaded: Vec<(u64, String)> = self
            .slots
            .iter()
            .filter(|(id, slot)| {
                !self.dirty.contains_key(*id)
                    && slot.value.get().is_some_and(Option::is_some)
            })
            .map(|(id, slot)| (slot.touched.load(Ordering::Relaxed), id.clone()))
            .collect();
        if clean_loaded.len() <= max_loaded {
            return;
        }
        clean_loaded.sort_unstable_by_key(|(tick, _)| *tick);
        let to_evict = clean_loaded.len() - max_loaded;
        for (_, id) in clean_loaded.into_iter().take(to_evict) {
            if let Some(slot) = self.slots.get_mut(&id) {
                if let Some(Some(value)) = slot.value.take() {
                    slot.head = (self.summarize)(&value);
                }
            }
        }
    }
}

pub struct Pending<T> {
    pub loaded: Vec<(String, T)>,
    pub heads: Vec<(String, T)>,
    pub deleted: Vec<String>,
    pub revisions: Vec<(String, u64)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[test]
    fn saving_one_session_does_not_clone_unrelated_histories_or_clear_new_edits() {
        let mut catalog = Catalog::new(vec![("old".into(), 0)], |_| Some(1), |_| 0);
        catalog.get("old");
        assert!(catalog.pending().loaded.is_empty());
        catalog.insert("new".into(), 7);
        let first = catalog.pending();
        assert_eq!(first.loaded, [("new".into(), 7)]);
        *catalog.get_mut("new").unwrap() = 8;
        catalog.acknowledge(&first.revisions);
        assert_eq!(catalog.pending().loaded, [("new".into(), 8)]);
        let latest = catalog.pending(); catalog.acknowledge(&latest.revisions);
        assert!(catalog.pending().revisions.is_empty());
        catalog.remove("new"); let deleted = catalog.pending();
        assert_eq!(deleted.deleted, ["new"]);
        catalog.insert("new".into(), 9); catalog.acknowledge(&deleted.revisions);
        assert_eq!(catalog.pending().loaded, [("new".into(), 9)]);
    }
    #[test]
    fn recent_window_and_page_iteration_do_not_read_old_histories() {
        let reads = Arc::new(AtomicUsize::new(0));
        let count = reads.clone();
        let catalog = Catalog::new(
            (0..75)
                .map(|i| (format!("{i:02}"), String::new()))
                .collect(),
            move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                Some("x".repeat(16_384))
            },
            |_| String::new(),
        );
        for i in 45..75 {
            catalog.get(&format!("{i:02}"));
        }
        assert_eq!(reads.load(Ordering::SeqCst), 30);
        assert_eq!(catalog.values().count(), 75);
        assert!(catalog.heads().iter().all(|(_, head)| head.is_empty()));
        assert_eq!(reads.load(Ordering::SeqCst), 30);
        assert_eq!(
            catalog
                .loaded()
                .iter()
                .map(|(_, value)| value.len())
                .sum::<usize>(),
            30 * 16_384
        );
        assert_eq!(catalog.get("00").unwrap().len(), 16_384);
        catalog.get("00");
        assert_eq!(reads.load(Ordering::SeqCst), 31);
        eprintln!("75 histories: eager=75 reads/1228800 payload bytes; lazy startup=30 reads/491520 payload bytes; page=0 additional reads");
    }
    #[test]
    fn concurrent_opens_hydrate_once_and_deletion_never_hydrates() {
        let reads = Arc::new(AtomicUsize::new(0));
        let count = reads.clone();
        let mut catalog = Catalog::new(
            vec![("old".into(), 0), ("delete".into(), 0)],
            move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                Some(42)
            },
            |_| 0,
        );
        std::thread::scope(|scope| {
            for _ in 0..12 {
                let catalog = &catalog;
                scope.spawn(move || assert_eq!(catalog.get("old"), Some(&42)));
            }
        });
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert!(catalog.remove("delete").is_some());
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        *catalog.get_mut("old").unwrap() = 99;
        assert_eq!(catalog.loaded()[0].1, 99);
    }
    #[test]
    fn update_all_refreshes_heads_and_loaded_values_without_hydrating_cold_entries() {
        let loads = Arc::new(AtomicUsize::new(0));
        let loads_ref = Arc::clone(&loads);
        let mut catalog = Catalog::new(
            vec![("cold".into(), 131_072u64), ("hot".into(), 131_072u64)],
            move |_| {
                loads_ref.fetch_add(1, Ordering::SeqCst);
                Some(131_072)
            },
            |v| *v,
        );
        assert_eq!(catalog.get("hot"), Some(&131_072));
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        let changed = catalog.update_all(|v| {
            if *v != 1_048_576 {
                *v = 1_048_576;
                true
            } else {
                false
            }
        });
        assert_eq!(changed, 2);
        assert_eq!(loads.load(Ordering::SeqCst), 1, "cold entry must not be hydrated from disk");
        assert_eq!(catalog.heads(), vec![("cold".into(), 1_048_576), ("hot".into(), 1_048_576)]);
        assert_eq!(catalog.pending().loaded, vec![("hot".into(), 1_048_576)]);
    }
}
