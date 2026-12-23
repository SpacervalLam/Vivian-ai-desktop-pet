use std::{
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use reqwest::{Client, StatusCode};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{ipc::Channel, AppHandle, Manager, WebviewWindow};
use tempfile::TempPath;
use tokio::{io::AsyncWriteExt, sync::Mutex};

pub(super) const RELEASES: &str = "https://github.com/SpacervalLam/Vivian-ai-desktop-pet/releases";
const GITHUB_LATEST_RELEASE: &str =
    "https://api.github.com/repos/SpacervalLam/Vivian-ai-desktop-pet/releases/latest";
const MANIFEST_NAME: &str = "vivian-update.json";
const MAX_MANIFEST_BYTES: usize = 16 * 1024;
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
const UPDATE_PUBLIC_KEY: Option<&str> = option_env!("VIVIAN_UPDATE_PUBLIC_KEY");
const INSTALLER_PREFIX: &str = "vivian-update-";
static STAGED_UPDATE: Mutex<Option<StagedUpdate>> = Mutex::const_new(None);

#[derive(Deserialize)]
struct SignedManifest {
    manifest: String,
    signature: String,
}

#[derive(Deserialize)]
struct Release {
    version: Version,
    windows_x64: Installer,
}

#[derive(Deserialize)]
struct Installer {
    bytes: u64,
    sha256: String,
}

struct StagedUpdate {
    release: Release,
    installer: TempPath,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AppUpdateStatus {
    Unpublished,
    Current,
    Available {
        version: String,
    },
    ManualAvailable {
        version: String,
        reason: ManualUpdateReason,
    },
    Ready {
        version: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ManualUpdateReason {
    MissingPublicKey,
    UnregisteredInstall,
    MissingUpdatePackage,
}

pub(super) fn require_settings(window: &WebviewWindow) -> Result<(), String> {
    (window.label() == "config")
        .then_some(())
        .ok_or_else(|| "App updates are available in Settings".to_owned())
}

pub(super) fn configured_key() -> Option<&'static str> {
    UPDATE_PUBLIC_KEY
        .map(str::trim)
        .filter(|key| !key.is_empty())
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn installed_app(current_version: &Version) -> bool {
    use winreg::{
        enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WOW64_64KEY},
        RegKey,
    };

    let result = (|| -> Result<bool> {
        let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Vivian",
            KEY_READ | KEY_WOW64_64KEY,
        )?;
        let location: String = key.get_value("InstallLocation")?;
        let registered_version: String = key.get_value("DisplayVersion")?;
        let registered = Path::new(location.trim_matches('"')).join("vivian.exe");
        Ok(Version::parse(&registered_version)? == *current_version
            && registered.canonicalize()? == std::env::current_exe()?.canonicalize()?)
    })();
    result.unwrap_or(false)
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn installed_app(_current_version: &Version) -> bool {
    false
}

pub(super) fn github_client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("Vivian/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let trusted_host = matches!(
                attempt.url().host_str(),
                Some(
                    "github.com"
                        | "api.github.com"
                        | "release-assets.githubusercontent.com"
                        | "objects.githubusercontent.com"
                )
            );
            if trusted_host && attempt.url().scheme() == "https" && attempt.previous().len() < 5 {
                attempt.follow()
            } else {
                attempt.error("Unexpected GitHub update redirect")
            }
        }))
        .build()?)
}

pub(super) fn verified_manifest(bytes: &[u8], key: &str) -> Result<String> {
    let envelope: SignedManifest =
        serde_json::from_slice(bytes).context("Invalid update manifest")?;
    let key = PublicKey::decode(&String::from_utf8(STANDARD.decode(key)?)?)?;
    let signature = Signature::decode(&String::from_utf8(STANDARD.decode(envelope.signature)?)?)?;
    key.verify(envelope.manifest.as_bytes(), &signature, false)
        .context("Update manifest signature verification failed")?;
    Ok(envelope.manifest)
}

fn verified_release(bytes: &[u8], key: &str) -> Result<Release> {
    let release: Release = serde_json::from_str(&verified_manifest(bytes, key)?)?;
    ensure!(
        release.version.pre.is_empty() && release.version.build.is_empty(),
        "Invalid stable update version"
    );
    ensure!(
        (1..=MAX_INSTALLER_BYTES).contains(&release.windows_x64.bytes),
        "Invalid update size"
    );
    ensure!(
        release.windows_x64.sha256.len() == 64
            && release
                .windows_x64
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()),
        "Invalid update checksum"
    );
    Ok(release)
}

async fn latest_release(client: &Client, key: &str) -> Result<Option<Release>> {
    let mut response = client
        .get(format!("{RELEASES}/latest/download/{MANIFEST_NAME}"))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("Could not reach GitHub Releases")?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    response = response.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= MAX_MANIFEST_BYTES - bytes.len(),
            "Update manifest is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    verified_release(&bytes, key).map(Some)
}

// GitHub's public release metadata is only used to display a version and send users to Releases.
async fn check_public_release(
    client: &Client,
    current: &Version,
    reason: ManualUpdateReason,
) -> Result<AppUpdateStatus> {
    #[derive(Deserialize)]
    struct PublicRelease {
        tag_name: String,
    }

    let response = client
        .get(GITHUB_LATEST_RELEASE)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .context("Could not reach GitHub Releases")?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(AppUpdateStatus::Unpublished);
    }
    let release: PublicRelease = response.error_for_status()?.json().await?;
    let tag = release.tag_name.trim();
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag))
        .context("GitHub's latest release has an invalid version tag")?;
    Ok(if version > *current {
        AppUpdateStatus::ManualAvailable {
            version: version.to_string(),
            reason,
        }
    } else {
        AppUpdateStatus::Current
    })
}

fn update_cache(app: &AppHandle) -> Result<PathBuf> {
    Ok(app.path().app_cache_dir()?.join("app-updates"))
}

// The installer runs after exit. The next app process can discard unused staging files.
pub fn clean_app_update_cache(app: &AppHandle) {
    let Ok(cache) = update_cache(app) else { return };
    let Ok(files) = std::fs::read_dir(cache) else {
        return;
    };
    for entry in files.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(INSTALLER_PREFIX)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

async fn download_installer(
    client: &Client,
    cache: &Path,
    release: &Release,
    progress: Channel<u8>,
) -> Result<TempPath> {
    tokio::fs::create_dir_all(cache).await?;
    let temporary = tempfile::Builder::new()
        .prefix(INSTALLER_PREFIX)
        .suffix(".exe")
        .tempfile_in(cache)?;
    let (file, path) = temporary.into_parts();
    let version = &release.version;
    let mut response = client
        .get(format!(
            "{RELEASES}/download/v{version}/Vivian_{version}_x64-update.exe"
        ))
        .timeout(Duration::from_secs(30 * 60))
        .send()
        .await
        .context("Could not download the update from GitHub")?
        .error_for_status()?;

    let mut file = tokio::fs::File::from_std(file);
    let expected = &release.windows_x64;
    let mut received = 0_u64;
    let mut hasher = Sha256::new();
    let mut last_percent = 0;
    while let Some(chunk) = response.chunk().await? {
        received += chunk.len() as u64;
        ensure!(
            received <= expected.bytes,
            "Update download has an unexpected size"
        );
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        let percent = (received * 100 / expected.bytes) as u8;
        if percent > last_percent {
            last_percent = percent;
            let _ = progress.send(percent);
        }
    }
    ensure!(received == expected.bytes, "Update download is incomplete");
    ensure!(
        format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(&expected.sha256),
        "Update checksum verification failed"
    );
    file.sync_all().await?;
    Ok(path)
}

#[tauri::command]
pub async fn check_app_update(
    window: WebviewWindow,
    app: AppHandle,
) -> Result<AppUpdateStatus, String> {
    require_settings(&window)?;
    check(&app).await.map_err(|err| format!("{err:#}"))
}

async fn check(app: &AppHandle) -> Result<AppUpdateStatus> {
    let current = &app.package_info().version;
    let staged = STAGED_UPDATE
        .try_lock()
        .context("An update is already in progress")?;
    if let Some(staged) = staged.as_ref() {
        return Ok(AppUpdateStatus::Ready {
            version: staged.release.version.to_string(),
        });
    }
    let client = github_client()?;
    let Some(key) = configured_key() else {
        return check_public_release(&client, current, ManualUpdateReason::MissingPublicKey).await;
    };
    if !installed_app(current) {
        return check_public_release(&client, current, ManualUpdateReason::UnregisteredInstall)
            .await;
    }
    match latest_release(&client, key).await? {
        Some(release) if release.version > *current => Ok(AppUpdateStatus::Available {
            version: release.version.to_string(),
        }),
        Some(_) => Ok(AppUpdateStatus::Current),
        None => {
            check_public_release(&client, current, ManualUpdateReason::MissingUpdatePackage).await
        }
    }
}

#[tauri::command]
pub async fn download_app_update(
    window: WebviewWindow,
    app: AppHandle,
    version: String,
    progress: Channel<u8>,
) -> Result<(), String> {
    require_settings(&window)?;
    download(&app, &version, progress)
        .await
        .map_err(|err| format!("{err:#}"))
}

async fn download(app: &AppHandle, version: &str, progress: Channel<u8>) -> Result<()> {
    let current = &app.package_info().version;
    let key = configured_key()
        .filter(|_| installed_app(current))
        .context("This installation does not support app updates")?;
    let mut staged = STAGED_UPDATE
        .try_lock()
        .context("An update is already in progress")?;
    if let Some(update) = staged.as_ref() {
        ensure!(
            update.release.version.to_string() == version,
            "An update is already ready to install"
        );
        return Ok(());
    }
    clean_app_update_cache(app);
    let client = github_client()?;
    let release = latest_release(&client, key)
        .await?
        .context("The update has been removed from GitHub")?;
    ensure!(
        release.version > *current && release.version.to_string() == version,
        "The available version changed. Check for updates again"
    );
    let installer = download_installer(&client, &update_cache(app)?, &release, progress).await?;
    *staged = Some(StagedUpdate { release, installer });
    Ok(())
}

#[tauri::command]
pub async fn install_app_update(window: WebviewWindow, app: AppHandle) -> Result<(), String> {
    require_settings(&window)?;
    install(&app).await.map_err(|err| format!("{err:#}"))
}

async fn install(app: &AppHandle) -> Result<()> {
    ensure!(
        installed_app(&app.package_info().version),
        "This installation does not support app updates"
    );
    let mut staged = STAGED_UPDATE
        .try_lock()
        .context("An update is already in progress")?;
    let update = staged
        .take()
        .context("Download the update before installing it")?;
    let expected = &update.release.windows_x64;
    let expected_bytes = expected.bytes;
    let path = update.installer.to_path_buf();
    let verified = tokio::task::spawn_blocking(move || -> Result<(u64, String)> {
        let mut file = std::fs::File::open(path)?.take(expected_bytes + 1);
        let mut hash = Sha256::new();
        let bytes = std::io::copy(&mut file, &mut hash)?;
        Ok((bytes, format!("{:x}", hash.finalize())))
    })
    .await??;
    if verified.0 != expected.bytes || !verified.1.eq_ignore_ascii_case(&expected.sha256) {
        bail!("The staged installer changed. Download the update again");
    }
    // Keep the installer accessible until it and the app have both exited.
    let installer = update.installer.keep()?;
    let process = std::process::Command::new(&installer)
        .args(["/P", "/UPDATE", "/R"])
        .arg(format!("/VIVIANUPDATEPID={}", std::process::id()))
        .spawn();
    if let Err(err) = process {
        let _ = std::fs::remove_file(installer);
        return Err(err).context("Could not start the update installer");
    }
    app.exit(0);
    Ok(())
}
