use std::{sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use reqwest::{Client, StatusCode, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, State};
use tokio::{io::AsyncWriteExt, sync::Mutex, time::Instant};

use super::{
    app_update::{github_client, RELEASES},
    character_packages::{stage_and_activate, PackageBatchItem},
};
use crate::{
    character_packages::{self, CharacterPackage},
    state::AppState,
};

const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;
const RELEASES_API: &str =
    "https://api.github.com/repos/SpacervalLam/Vivian-ai-desktop-pet/releases";
static UPDATE_BATCH: Mutex<()> = Mutex::const_new(());

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Serialize)]
pub struct CharacterUpdate {
    id: String,
    name: String,
    current_version: String,
    version: Version,
}

#[derive(Deserialize)]
pub struct SelectedUpdate {
    id: String,
    version: Version,
}

struct Candidate<'a> {
    update: CharacterUpdate,
    tag: &'a str,
    asset: &'a GitHubAsset,
    sha256: &'a str,
}

fn candidates<'a>(
    releases: &'a [GitHubRelease],
    installed: &[CharacterPackage],
) -> Vec<Candidate<'a>> {
    let mut candidates = Vec::new();
    for package in installed {
        let Ok(current) = Version::parse(&package.version) else {
            continue;
        };
        let prefix = format!("Vivian-character-{}-", package.id);
        let newest = releases
            .iter()
            .flat_map(|release| {
                release
                    .assets
                    .iter()
                    .map(|asset| (release.tag_name.as_str(), asset))
            })
            .filter_map(|(tag, asset)| {
                let version =
                    Version::parse(asset.name.strip_prefix(&prefix)?.strip_suffix(".zip")?).ok()?;
                let sha256 = asset.digest.as_deref()?.strip_prefix("sha256:")?;
                (version > current
                    && version.pre.is_empty()
                    && version.build.is_empty()
                    && (1..=MAX_PACKAGE_BYTES).contains(&asset.size)
                    && sha256.len() == 64
                    && sha256.bytes().all(|b| b.is_ascii_hexdigit()))
                .then_some((version, tag, asset, sha256))
            })
            .reduce(|best, next| if next.0 > best.0 { next } else { best });
        if let Some((version, tag, asset, sha256)) = newest {
            candidates.push(Candidate {
                update: CharacterUpdate {
                    id: package.id.clone(),
                    name: package.name.clone(),
                    current_version: package.version.clone(),
                    version,
                },
                tag,
                asset,
                sha256,
            });
        }
    }
    candidates.sort_by(|a, b| a.update.id.cmp(&b.update.id));
    candidates
}

async fn published_releases(client: &Client) -> Result<Vec<GitHubRelease>> {
    let mut releases = Vec::new();
    // A release may ship only the characters that changed. Keep older stable assets in scope.
    for page in 1_u32.. {
        let response = client
            .get(RELEASES_API)
            .query(&[("per_page", 100), ("page", page)])
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .context("Could not reach GitHub Releases")?;
        if response.status() == StatusCode::NOT_FOUND && page == 1 {
            break;
        }
        let response = response.error_for_status()?;
        let more = response
            .headers()
            .get(reqwest::header::LINK)
            .and_then(|header| header.to_str().ok())
            .is_some_and(|links| links.contains("rel=\"next\""));
        let batch: Vec<GitHubRelease> = response.json().await?;
        releases.extend(
            batch
                .into_iter()
                .filter(|release| !release.draft && !release.prerelease),
        );
        if !more {
            break;
        }
    }
    Ok(releases)
}

async fn installed_targets() -> Result<Vec<CharacterPackage>> {
    Ok(tauri::async_runtime::spawn_blocking(character_packages::online_update_targets).await?)
}

#[tauri::command]
pub async fn check_character_package_updates() -> Result<Vec<CharacterUpdate>, String> {
    async fn check() -> Result<Vec<CharacterUpdate>> {
        let installed = installed_targets().await?;
        if installed.is_empty() {
            return Ok(Vec::new());
        }
        let releases = published_releases(&github_client()?).await?;
        Ok(candidates(&releases, &installed)
            .into_iter()
            .map(|candidate| candidate.update)
            .collect())
    }
    check().await.map_err(|error| format!("{error:#}"))
}

async fn download(client: &Client, candidate: &Candidate<'_>) -> Result<tempfile::TempPath> {
    let mut url = Url::parse(&format!("{RELEASES}/download"))?;
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid GitHub release URL"))?
        .push(candidate.tag)
        .push(&candidate.asset.name);
    let mut response = client
        .get(url)
        .timeout(Duration::from_secs(15 * 60))
        .send()
        .await?
        .error_for_status()?;
    let (file, path) = tempfile::NamedTempFile::new()?.into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut size = 0_u64;
    let mut hash = Sha256::new();
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len() as u64;
        ensure!(
            size <= candidate.asset.size,
            "Character package exceeds the published size"
        );
        hash.update(&chunk);
        file.write_all(&chunk).await?;
    }
    ensure!(
        size == candidate.asset.size
            && format!("{:x}", hash.finalize()).eq_ignore_ascii_case(candidate.sha256),
        "Character package failed the GitHub SHA-256 check"
    );
    file.flush().await?;
    Ok(path)
}

fn automatic_enabled(state: &AppState) -> bool {
    state
        .config
        .read()
        .get_all()
        .base
        .auto_update_character_packages
}

async fn apply_updates(
    app: &AppHandle,
    state: &Arc<AppState>,
    selection: Option<Vec<SelectedUpdate>>,
) -> Result<Vec<PackageBatchItem>> {
    let _batch = UPDATE_BATCH.lock().await;
    if selection.is_none() && !automatic_enabled(state) {
        return Ok(Vec::new());
    }
    let installed = installed_targets().await?;
    let client = github_client()?;
    let releases = if installed.is_empty() {
        Vec::new()
    } else {
        published_releases(&client).await?
    };
    let available = candidates(&releases, &installed);
    let automatic = selection.is_none();
    let selection = selection.unwrap_or_else(|| {
        available
            .iter()
            .map(|candidate| SelectedUpdate {
                id: candidate.update.id.clone(),
                version: candidate.update.version.clone(),
            })
            .collect()
    });
    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for selected in selection {
        if !seen.insert(selected.id.clone()) {
            continue;
        }
        if automatic && !automatic_enabled(state) {
            break;
        }
        let candidate = available.iter().find(|candidate| {
            candidate.update.id == selected.id && candidate.update.version == selected.version
        });
        let label = candidate.map_or_else(
            || selected.id.clone(),
            |candidate| candidate.update.name.clone(),
        );
        let result = async {
            let candidate =
                candidate.context("The update has changed or is already staged. Check again")?;
            let path = download(&client, candidate).await?;
            if automatic && !automatic_enabled(state) {
                return Ok(None);
            }
            let manifest = stage_and_activate(app, state, move || {
                character_packages::stage_online_update(&path, &selected.id, &selected.version)
            })
            .await
            .map_err(anyhow::Error::msg)?;
            Ok::<_, anyhow::Error>(Some(manifest))
        }
        .await;
        match result {
            Ok(None) => break,
            Ok(Some(manifest)) => results.push(PackageBatchItem::from_result(label, Ok(manifest))),
            Err(error) => results.push(PackageBatchItem::from_result(
                label,
                Err(format!("{error:#}")),
            )),
        }
    }
    Ok(results)
}

#[tauri::command]
pub async fn update_character_packages(
    updates: Vec<SelectedUpdate>,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<PackageBatchItem>, String> {
    apply_updates(&app, state.inner(), Some(updates))
        .await
        .map_err(|error| format!("{error:#}"))
}

pub fn start_automatic_updates(app: AppHandle, state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        let cancel = crate::utils::cancel_token::cancel_token();
        let mut next_check = None;
        loop {
            if !automatic_enabled(&state) {
                next_check = None;
            } else if next_check.is_none_or(|next| Instant::now() >= next) {
                let result = tokio::select! {
                    _ = cancel.cancelled() => return,
                    result = apply_updates(&app, &state, None) => result,
                };
                let retry = match result {
                    Ok(items) => {
                        let failed = items.iter().any(|item| item.error.is_some());
                        if !items.is_empty() {
                            let _ = app.emit("character-package:auto-update", &items);
                        }
                        failed
                    }
                    Err(error) => {
                        tracing::warn!("Automatic character package check failed: {error:#}");
                        true
                    }
                };
                next_check = Some(
                    Instant::now()
                        + if retry {
                            Duration::from_secs(15 * 60)
                        } else {
                            Duration::from_secs(24 * 60 * 60)
                        },
                );
            }
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(30)) => {},
            }
        }
    });
}
