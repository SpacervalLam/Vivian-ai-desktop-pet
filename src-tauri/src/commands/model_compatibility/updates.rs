//! A dedicated GitHub release can be refreshed independently of the application.
//! Persist the signed envelopes (including patches), and reverify on every startup.
use super::app_update::{configured_key, github_client, verified_manifest, RELEASES};
use crate::providers::compatibility::{replace_updates, validate_rules, Rule};
use crate::utils::{fs, path::get_user_data_dir};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, time::Duration};
use tokio::sync::Mutex;

const LIMIT: usize = 256 * 1024;
const MAX_CHAIN: usize = 8;
const FEED: &str = "model-compatibility";
static LOCK: Mutex<()> = Mutex::const_new(());

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Package {
    format: String,
    version: u32,
    #[serde(default)]
    base_version: Option<u32>,
    #[serde(default)]
    remove: Vec<String>,
    rules: Vec<Rule>,
}

#[derive(Default)]
struct Snapshot {
    version: u32,
    rules: Vec<Rule>,
}

impl Snapshot {
    fn apply(mut self, package: Package) -> Result<Self> {
        ensure!(
            package.format == "vivian.model-compatibility.v1",
            "Unknown rule format"
        );
        ensure!(package.version > self.version, "Obsolete rule package");
        ensure!(
            package.base_version == (self.version != 0).then_some(self.version),
            "Wrong patch base"
        );
        validate_rules(&package.rules).map_err(anyhow::Error::msg)?;
        for id in package.remove {
            let at = self
                .rules
                .iter()
                .position(|r| r.id == id)
                .context("Unknown rule removal")?;
            self.rules.remove(at);
        }
        for rule in package.rules {
            if let Some(entry) = self.rules.iter_mut().find(|r| r.id == rule.id) {
                *entry = rule;
            } else {
                self.rules.push(rule);
            }
        }
        validate_rules(&self.rules).map_err(anyhow::Error::msg)?;
        self.version = package.version;
        Ok(self)
    }

    fn verified(chain: &[String], key: &str) -> Result<Self> {
        ensure!(chain.len() <= MAX_CHAIN, "Patch chain too long");
        let mut snapshot = Self::default();
        for envelope in chain {
            ensure!(envelope.len() <= LIMIT, "Oversized update");
            let data = verified_manifest(envelope.as_bytes(), key)?;
            snapshot = snapshot.apply(serde_json::from_str(&data)?)?;
        }
        Ok(snapshot)
    }
}

#[derive(Default, Serialize, Deserialize, Clone)]
struct Cache {
    active: Vec<String>,
    previous: Option<Vec<String>>,
    highest: u32,
    paused: bool,
}

fn path() -> PathBuf {
    get_user_data_dir()
        .join("config")
        .join("model-compatibility-updates.json")
}

impl Cache {
    fn load(key: &str) -> Result<(Self, Snapshot)> {
        let file = path();
        if file.try_exists()? {
            ensure!(
                std::fs::metadata(&file)?.len() <= (LIMIT * MAX_CHAIN * 4 + 1024) as u64,
                "Oversized cache"
            );
        }
        let mut cache: Cache = fs::load_json_or_backup(&file).unwrap_or_default();
        let snapshot = match Snapshot::verified(&cache.active, key) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::warn!(%error, "Failed to verify cached model rules; restoring previous snapshot");
                cache.active = cache.previous.take().unwrap_or_default();
                Snapshot::verified(&cache.active, key).unwrap_or_else(|_| {
                    cache.active.clear();
                    Snapshot::default()
                })
            }
        };
        cache.highest = cache.highest.max(snapshot.version);
        Ok((cache, snapshot))
    }

    fn install(&mut self, envelope: String, delta: bool, key: &str) -> Result<Option<Snapshot>> {
        let mut chain = if delta {
            self.active.clone()
        } else {
            Vec::new()
        };
        chain.push(envelope);
        let snapshot = Snapshot::verified(&chain, key)?;
        // A rolled-back release remains blocked, including on subsequent startups.
        if snapshot.version <= self.highest {
            return Ok(None);
        }
        self.highest = snapshot.version;
        self.previous = Some(std::mem::replace(&mut self.active, chain));
        Ok(Some(snapshot))
    }

    fn rollback(&mut self, key: &str) -> Result<Snapshot> {
        let previous = self.previous.as_ref().context("No previous snapshot")?;
        let snapshot = Snapshot::verified(previous, key)?;
        self.active = self.previous.take().unwrap_or_default();
        Ok(snapshot)
    }

    fn commit(&self, snapshot: Snapshot) -> Result<()> {
        fs::atomic_write(&path(), &serde_json::to_vec(self)?)?;
        replace_updates(snapshot.rules).map_err(anyhow::Error::msg)
    }
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Status,
    Check,
    Rollback,
    Pause,
    Resume,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    available: bool,
    version: u32,
    can_rollback: bool,
    automatic: bool,
    outcome: &'static str,
}

async fn fetch(client: &reqwest::Client, base: Option<u32>) -> Result<Option<String>> {
    let suffix = base.map(|v| format!("-from-{v}")).unwrap_or_default();
    let url = format!("{RELEASES}/download/{FEED}/vivian-compatibility{suffix}.json");
    let mut response = client
        .get(url)
        .timeout(Duration::from_secs(18))
        .send()
        .await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    response = response.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= LIMIT - bytes.len(),
            "Oversized compatibility update"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(String::from_utf8(bytes)?))
}

pub(super) async fn run(action: Action) -> Result<Status> {
    let Some(key) = configured_key() else {
        return Ok(Status {
            available: false,
            version: 0,
            can_rollback: false,
            automatic: false,
            outcome: "missingKey",
        });
    };
    let _lock = LOCK.lock().await;
    let (mut cache, mut snapshot) = Cache::load(key)?;
    let mut outcome = "current";
    let mut changed = false;
    match action {
        Action::Status => {}
        Action::Pause | Action::Resume => {
            cache.paused = action == Action::Pause;
            changed = true;
        }
        Action::Rollback => {
            snapshot = cache.rollback(key)?;
            changed = true;
            outcome = "rolledBack";
        }
        Action::Check => {
            let client = github_client()?;
            // A patch is only valid on its exact base. Periodically compact the
            // verification chain via the complete signed catalog.
            let delta = if snapshot.version != 0
                && snapshot.version == cache.highest
                && cache.active.len() < MAX_CHAIN
            {
                fetch(&client, Some(snapshot.version)).await?
            } else {
                None
            };
            let is_patch = delta.is_some();
            let envelope = match delta {
                Some(data) => Some(data),
                None => fetch(&client, None).await?,
            };
            if let Some(envelope) = envelope {
                if let Some(next) = cache.install(envelope, is_patch, key)? {
                    snapshot = next;
                    changed = true;
                    outcome = "updated";
                }
            } else {
                outcome = "unpublished";
            }
        }
    }
    let version = snapshot.version;
    if changed {
        cache.commit(snapshot)?;
    }
    Ok(Status {
        available: true,
        version,
        can_rollback: cache.previous.is_some(),
        automatic: !cache.paused,
        outcome,
    })
}

pub(super) fn start() {
    let Some(key) = configured_key() else { return };
    match Cache::load(key) {
        Ok((cache, snapshot)) => {
            if let Err(error) = replace_updates(snapshot.rules) {
                tracing::warn!(%error, "Using built-in model rules");
            }
            if !cache.paused {
                tauri::async_runtime::spawn(async {
                    if let Err(error) = run(Action::Check).await {
                        tracing::warn!(%error, "Using offline compatibility rules");
                    }
                });
            }
        }
        Err(error) => tracing::warn!(%error, "Using built-in model rules"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    // Generated with tests/compatibility-packages.test.mjs --emit-public-fixtures.
    // Only a throwaway public key and the three signed envelopes are retained.
    #[test]
    fn signed_incremental_and_complete_updates_agree_and_rollback_prevents_replay() {
        let signatures: Value = serde_json::from_str(include_str!("test_signatures.json")).unwrap();
        let key = signatures["key"].as_str().unwrap();
        let first = signatures["first"].to_string();
        let patch = signatures["delta"].to_string();
        let full = signatures["full"].to_string();
        let mut cache = Cache::default();
        assert!(cache.install(patch.clone(), true, key).is_err());
        assert_eq!(
            cache
                .install(first.clone(), false, key)
                .unwrap()
                .unwrap()
                .version,
            1
        );
        let mut invalid = signatures["delta"].clone();
        invalid["manifest"] = json!(format!("{} ", invalid["manifest"].as_str().unwrap()));
        assert!(cache.install(invalid.to_string(), true, key).is_err());
        assert_eq!(cache.highest, 1);
        let installed = cache.install(patch, true, key).unwrap().unwrap();
        let complete = Snapshot::verified(std::slice::from_ref(&full), key).unwrap();
        assert_eq!(json!(installed.rules), json!(complete.rules));
        assert_eq!(installed.version, 2);
        let mut restored: Cache =
            serde_json::from_slice(&serde_json::to_vec(&cache).unwrap()).unwrap();
        assert_eq!(
            Snapshot::verified(&restored.active, key).unwrap().version,
            2
        );
        assert_eq!(restored.rollback(key).unwrap().version, 1);
        assert!(restored.install(full, false, key).unwrap().is_none());
        assert!(restored.install(first, false, key).unwrap().is_none());
        assert!(restored.rollback(key).is_err());
    }

    #[test]
    fn accepts_only_the_data_only_rule_format() {
        let mut package = json!({"format":"vivian.model-compatibility.v1","version":1,
            "rules":[{"id":"one","protocol":"gemini","features":{"tools":"unsupported"}}]});
        for (field, value) in [
            ("endpoint", json!("https://invalid")),
            ("code", json!("x")),
            ("headers", json!({})),
            ("features", json!({"apiKey":"supported"})),
        ] {
            let mut invalid = package.clone();
            invalid["rules"][0][field] = value;
            assert!(serde_json::from_value::<Package>(invalid).is_err());
        }
        package["format"] = json!("another-product");
        assert!(Snapshot::default()
            .apply(serde_json::from_value(package).unwrap())
            .is_err());
    }
}
