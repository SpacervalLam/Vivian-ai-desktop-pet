use super::{Feature, Features, Profile, Source, Support, Target};
use crate::utils::{fs, path::get_user_data_dir};
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_TARGETS: usize = 512;
const TTL: i64 = 7 * 24 * 3600;

#[derive(Clone, Serialize, Deserialize)]
struct Observation {
    support: Support,
    source: Source,
    expires: i64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Entry {
    observed: BTreeMap<Feature, Observation>,
    overrides: Features,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Store(BTreeMap<String, Entry>);

fn path() -> PathBuf {
    get_user_data_dir()
        .join("config")
        .join("model-compatibility.json")
}

pub(super) static LOCAL: Lazy<RwLock<Store>> = Lazy::new(|| {
    RwLock::new(if cfg!(test) {
        Store::default()
    } else {
        Store::load(&path())
    })
});

impl Store {
    fn load(path: &Path) -> Self {
        fs::load_json_or_backup(path).unwrap_or_default()
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|err| err.to_string())?;
        fs::atomic_write(path, &bytes).map_err(|err| err.to_string())
    }

    pub(super) fn overlay(&self, key: &str, profile: &mut Profile, now: i64) {
        let Some(entry) = self.0.get(key) else { return };
        for (&feature, obs) in &entry.observed {
            if obs.expires > now && matches!(obs.source, Source::Learned | Source::Probe) {
                profile.set(feature, obs.support, obs.source);
                profile.expires_at.insert(feature, obs.expires);
            }
        }
        for (&feature, &support) in &entry.overrides {
            profile.set(feature, support, Source::User);
        }
    }

    fn prune(&mut self, now: i64) -> Result<(), String> {
        self.0.retain(|_, entry| {
            entry.observed.retain(|_, obs| obs.expires > now);
            !entry.observed.is_empty() || !entry.overrides.is_empty()
        });
        while self.0.len() > MAX_TARGETS {
            let oldest = self
                .0
                .iter()
                .filter(|(_, e)| e.overrides.is_empty())
                .min_by_key(|(_, e)| e.observed.values().map(|o| o.expires).max())
                .map(|(key, _)| key.clone())
                .ok_or("Too many manual compatibility overrides")?;
            self.0.remove(&oldest);
        }
        Ok(())
    }
}

fn update(key: &str, change: impl FnOnce(&mut Entry, i64)) -> Result<(), String> {
    let mut local = LOCAL.write();
    let now = chrono::Utc::now().timestamp();
    let mut next = local.clone();
    change(next.0.entry(key.to_string()).or_default(), now);
    next.prune(now)?;
    if !cfg!(test) {
        next.save(&path())?;
    }
    *local = next;
    Ok(())
}

pub(super) fn record(key: &str, features: Features, source: Source) -> Result<(), String> {
    update(key, |entry, now| {
        for (feature, support) in features {
            if support != Support::Unknown {
                entry.observed.insert(
                    feature,
                    Observation {
                        support,
                        source,
                        expires: now + TTL,
                    },
                );
            }
        }
    })
}

pub(crate) fn forget(target: &Target) -> Result<(), String> {
    update(&target.key, |e, _| e.observed.clear())
}

pub(crate) fn set_overrides(target: &Target, features: Features) -> Result<(), String> {
    update(&target.key, |e, _| e.overrides = features)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_expiry_user_precedence_and_no_plaintext_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("observations.json");
        let target = Target::new(
            "gemini",
            "https://private.invalid/api?token=secret",
            "some-private-model",
        );
        let mut store = Store::default();
        let e = store.0.entry(target.key.clone()).or_default();
        e.observed.insert(
            Feature::Tools,
            Observation {
                support: Support::Unsupported,
                source: Source::Probe,
                expires: 20,
            },
        );
        e.overrides.insert(Feature::Tools, Support::Supported);
        store.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("private") && !text.contains("secret"));
        let mut store = Store::load(&path);
        let mut profile = Profile::default();
        store.overlay(&target.key, &mut profile, 10);
        assert!(profile.pinned(Feature::Tools) && profile.allows(Feature::Tools));
        store.0.get_mut(&target.key).unwrap().overrides.clear();
        store.overlay(&target.key, &mut profile, 10);
        assert!(!profile.allows(Feature::Tools));
        store.prune(20).unwrap();
        assert!(store.0.is_empty());
    }
}
