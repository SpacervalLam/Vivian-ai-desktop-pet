use crate::payload::ExtractError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

pub const DEFAULT_GITHUB_REPO: &str = "SpacervalLam/Vivian-ai-desktop-pet";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalCharacterPack {
    pub id: String,
    pub name: String,
    pub version: String,
    pub accent: Option<String>,
    pub avatar_data_url: Option<String>,
    pub filename: String,
    pub path: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteCharacterPack {
    pub id: String,
    pub name: String,
    pub version: String,
    pub filename: String,
    pub size_bytes: u64,
    pub download_url: String,
    pub sha256: Option<String>,
    pub release_tag: String,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    size: u64,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

pub fn is_valid_character_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !matches!(id, "user" | "system" | "all" | "i" | "me")
}

pub fn parse_semver_triple(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Parses `Vivian-character-<id>-<major.minor.patch>.zip` -> `(id, version, semver)`.
pub fn parse_character_asset_name(name: &str) -> Option<(String, String, (u64, u64, u64))> {
    let lower = name.to_ascii_lowercase();
    let rest = lower.strip_prefix("vivian-character-")?;
    let stem = rest.strip_suffix(".zip")?;
    let (id, version) = stem.rsplit_once('-')?;
    if !is_valid_character_id(id) {
        return None;
    }
    let semver = parse_semver_triple(version)?;
    Some((id.to_string(), version.to_string(), semver))
}

pub fn display_name_from_id(id: &str) -> String {
    match id {
        "chatgpt" => "ChatGPT".into(),
        "deepseek" => "DeepSeek".into(),
        _ => id
            .split('-')
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub fn is_trusted_github_download_url(url: &str) -> bool {
    url.starts_with("https://github.com/")
        || url.starts_with("https://objects.githubusercontent.com/")
        || url.starts_with("https://release-assets.githubusercontent.com/")
}

pub fn parse_github_releases_json(json_str: &str) -> Result<Vec<RemoteCharacterPack>, String> {
    let releases: Vec<GitHubRelease> =
        serde_json::from_str(json_str).map_err(|e| format!("parse GitHub releases: {e}"))?;
    let mut best: BTreeMap<String, ((u64, u64, u64), RemoteCharacterPack)> = BTreeMap::new();

    for release in releases {
        if release.draft || release.prerelease {
            continue;
        }
        for asset in release.assets {
            if asset.size == 0 || !is_trusted_github_download_url(&asset.browser_download_url) {
                continue;
            }
            let Some((id, version, semver)) = parse_character_asset_name(&asset.name) else {
                continue;
            };
            let sha256 = asset
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
                .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(str::to_string);

            let replace = best
                .get(&id)
                .map(|(cur, _)| semver > *cur)
                .unwrap_or(true);
            if replace {
                best.insert(
                    id.clone(),
                    (
                        semver,
                        RemoteCharacterPack {
                            name: display_name_from_id(&id),
                            id,
                            version,
                            filename: asset.name,
                            size_bytes: asset.size,
                            download_url: asset.browser_download_url,
                            sha256,
                            release_tag: release.tag_name.clone(),
                        },
                    ),
                );
            }
        }
    }

    Ok(best.into_values().map(|(_, pack)| pack).collect())
}

pub fn parse_windows_proxy_server(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.contains('=') {
        if trimmed.contains("://") {
            return Some(trimmed.to_string());
        }
        return Some(format!("http://{trimmed}"));
    }
    let mut https_proxy = None;
    let mut http_proxy = None;
    let mut socks_proxy = None;
    for part in trimmed.split(';') {
        let Some((scheme, addr)) = part.trim().split_once('=') else {
            continue;
        };
        let addr = addr.trim();
        if addr.is_empty() {
            continue;
        }
        match scheme.trim().to_ascii_lowercase().as_str() {
            "https" => https_proxy = Some(addr.to_string()),
            "http" => http_proxy = Some(addr.to_string()),
            "socks" | "socks5" => socks_proxy = Some(addr.to_string()),
            _ => {}
        }
    }
    if let Some(addr) = https_proxy.or(http_proxy) {
        return Some(if addr.contains("://") {
            addr
        } else {
            format!("http://{addr}")
        });
    }
    socks_proxy.map(|addr| {
        if addr.contains("://") {
            addr
        } else {
            format!("socks5h://{addr}")
        }
    })
}

#[cfg(target_os = "windows")]
fn has_env_proxy() -> bool {
    [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .iter()
    .any(|k| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty()))
}

/// Reads the Windows user-level system proxy (`ProxyEnable` + `ProxyServer`) because
/// `curl.exe` ignores WinINET settings when launched from Explorer without `HTTPS_PROXY`.
#[cfg(target_os = "windows")]
fn detect_windows_system_proxy() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if has_env_proxy() {
        return None;
    }
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let enable_out = Command::new("reg.exe")
        .args(["query", key, "/v", "ProxyEnable"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let enable_text = String::from_utf8_lossy(&enable_out.stdout);
    if !enable_text.contains("0x1") {
        return None;
    }
    let server_out = Command::new("reg.exe")
        .args(["query", key, "/v", "ProxyServer"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let server_text = String::from_utf8_lossy(&server_out.stdout);
    for line in server_text.lines() {
        if let Some((_, rest)) = line.split_once("REG_SZ") {
            if let Some(proxy) = parse_windows_proxy_server(rest) {
                return Some(proxy);
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn fetch_url_via_powershell(url: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.SecurityProtocolType]::Tls13
$headers = @{ 'Accept' = 'application/vnd.github+json'; 'User-Agent' = 'Vivian-Setup' }
$resp = Invoke-WebRequest -UseBasicParsing -Uri $args[0] -Headers $headers -TimeoutSec 20
[Console]::Out.Write($resp.Content)
"#;
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script, url])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("powershell unavailable: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("powershell HTTP failed (exit {})", output.status.code().unwrap_or(1))
        } else {
            err
        })
    }
}

#[cfg(target_os = "windows")]
pub fn fetch_github_characters(repo: &str) -> Result<Vec<RemoteCharacterPack>, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let repo = if repo.trim().is_empty() {
        DEFAULT_GITHUB_REPO
    } else {
        repo.trim()
    };
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=30");

    let mut args: Vec<String> = vec![
        "-sSLf".into(),
        "--ssl-no-revoke".into(),
        "--connect-timeout".into(),
        "10".into(),
        "--max-time".into(),
        "20".into(),
        "-H".into(),
        "Accept: application/vnd.github+json".into(),
        "-H".into(),
        "User-Agent: Vivian-Setup".into(),
    ];
    if let Some(proxy) = detect_windows_system_proxy() {
        args.push("-x".into());
        args.push(proxy);
    }
    args.push(url.clone());

    let output = Command::new("curl.exe")
        .args(&args)
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let body = match output {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        Ok(out) => {
            let curl_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            // Fall back to .NET/WinINET (handles PAC AutoConfigURL and system proxy rules).
            match fetch_url_via_powershell(&url) {
                Ok(ps_body) => ps_body,
                Err(ps_err) => {
                    return Err(if curl_err.is_empty() {
                        ps_err
                    } else {
                        format!("{curl_err}; {ps_err}")
                    });
                }
            }
        }
        Err(_) => fetch_url_via_powershell(&url)?,
    };

    parse_github_releases_json(&body)
}

#[cfg(not(target_os = "windows"))]
pub fn fetch_github_characters(_repo: &str) -> Result<Vec<RemoteCharacterPack>, String> {
    Err("GitHub scanning is only supported on Windows".into())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInspectItem {
    path: String,
    ok: bool,
    id: Option<String>,
    name: Option<String>,
    version: Option<String>,
    accent: Option<String>,
    avatar_data_url: Option<String>,
    size_bytes: Option<u64>,
    error: Option<String>,
}

/// Inspects one or more local `.zip` files via a single PowerShell ZipFile batch
/// and returns `(valid_packs, invalid_filenames)`.
#[cfg(target_os = "windows")]
pub fn inspect_local_character_zips(paths: &[PathBuf]) -> (Vec<LocalCharacterPack>, Vec<String>) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if paths.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let path_strings: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    let input_json = match serde_json::to_string(&path_strings) {
        Ok(s) => s,
        Err(_) => return (Vec::new(), Vec::new()),
    };

    // Inspect character.json and optional avatar icon inside each ZIP without extracting to disk.
    let ps_script = r#"
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.IO.Compression.FileSystem
$raw = [Console]::In.ReadToEnd()
$paths = @($raw | ConvertFrom-Json)
$results = @()
foreach ($p in $paths) {
  $item = [ordered]@{ path = $p; ok = $false; id = $null; name = $null; version = $null; accent = $null; avatarDataUrl = $null; sizeBytes = 0; error = $null }
  try {
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { throw 'not found' }
    $fi = Get-Item -LiteralPath $p
    $item.sizeBytes = [int64]$fi.Length
    $zip = [System.IO.Compression.ZipFile]::OpenRead($p)
    try {
      $entry = $zip.GetEntry('character.json')
      if ($null -eq $entry) { throw 'missing character.json' }
      $sr = New-Object System.IO.StreamReader($entry.Open(), [System.Text.Encoding]::UTF8)
      try { $m = $sr.ReadToEnd() | ConvertFrom-Json } finally { $sr.Dispose() }
      $fmt = [int]$m.format
      $id = [string]$m.id
      $name = [string]$m.name
      $ver = [string]$m.version
      if (($fmt -lt 1 -or $fmt -gt 2) -or -not ($id -match '^[a-z0-9-]{1,48}$') -or @('user','system','all','i','me') -contains $id) {
        throw 'invalid id or format'
      }
      if ([string]::IsNullOrWhiteSpace($name) -or [string]::IsNullOrWhiteSpace($ver) -or $null -eq $m.files) {
        throw 'incomplete manifest'
      }
      $fileProps = @($m.files.PSObject.Properties.Name)
      if (-not ($fileProps -contains 'prompts/identity.md') -or -not ($fileProps -contains 'prompts/personality.md')) {
        throw 'missing required prompts'
      }
      $item.ok = $true
      $item.id = $id
      $item.name = $name.Trim()
      $item.version = $ver.Trim()
      if ($null -ne $m.presentation -and $null -ne $m.presentation.accent) {
        $item.accent = [string]$m.presentation.accent
      }
      foreach ($cand in @("assets/icons/$id.webp", "assets/icons/$id.png")) {
        $iconEntry = $zip.GetEntry($cand)
        if ($null -ne $iconEntry -and $iconEntry.Length -gt 0 -and $iconEntry.Length -le 524288) {
          $ms = New-Object System.IO.MemoryStream
          $es = $iconEntry.Open()
          try { $es.CopyTo($ms) } finally { $es.Dispose() }
          $mime = if ($cand.EndsWith('.png')) { 'image/png' } else { 'image/webp' }
          $item.avatarDataUrl = "data:$mime;base64," + [Convert]::ToBase64String($ms.ToArray())
          $ms.Dispose()
          break
        }
      }
    } finally { $zip.Dispose() }
  } catch {
    $item.error = $_.Exception.Message
  }
  $results += [pscustomobject]$item
}
ConvertTo-Json -InputObject @($results) -Compress -Depth 4
"#;

    let mut child = match Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps_script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(c) => c,
        Err(_) => {
            return (
                Vec::new(),
                paths
                    .iter()
                    .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
                    .collect(),
            );
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input_json.as_bytes());
    }

    let Ok(output) = child.wait_with_output() else {
        return (Vec::new(), Vec::new());
    };
    if !output.status.success() {
        return (
            Vec::new(),
            paths
                .iter()
                .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
                .collect(),
        );
    }

    let raw_items: Vec<RawInspectItem> =
        serde_json::from_slice(&output.stdout).unwrap_or_default();

    let mut valid = Vec::new();
    let mut invalid = Vec::new();
    for item in raw_items {
        let fname = Path::new(&item.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&item.path)
            .to_string();
        if item.ok {
            if let (Some(id), Some(name), Some(version)) = (item.id, item.name, item.version) {
                if is_valid_character_id(&id) {
                    valid.push(LocalCharacterPack {
                        id,
                        name,
                        version,
                        accent: item.accent,
                        avatar_data_url: item.avatar_data_url,
                        filename: fname,
                        path: item.path,
                        size_bytes: item.size_bytes.unwrap_or(0),
                    });
                    continue;
                }
            }
        }
        let _ = item.error;
        invalid.push(fname);
    }

    (valid, invalid)
}

#[cfg(not(target_os = "windows"))]
pub fn inspect_local_character_zips(paths: &[PathBuf]) -> (Vec<LocalCharacterPack>, Vec<String>) {
    (
        Vec::new(),
        paths
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
            .collect(),
    )
}

pub fn scan_nearby_local_characters(
    exe_dir: &Path,
    resource_filenames: &[String],
) -> Vec<LocalCharacterPack> {
    let mut candidates = Vec::new();
    for dir in [exe_dir.to_path_buf(), exe_dir.join("characters")] {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !fname.to_ascii_lowercase().ends_with(".zip") {
                continue;
            }
            if resource_filenames
                .iter()
                .any(|rf| crate::payload::archive_matches(rf, fname))
            {
                continue;
            }
            candidates.push(path);
        }
    }
    candidates.sort();
    let (mut packs, _) = inspect_local_character_zips(&candidates);
    // Deduplicate by id (preferring newer version if multiple local ZIPs exist for the same character).
    let mut by_id: BTreeMap<String, LocalCharacterPack> = BTreeMap::new();
    for pack in packs.drain(..) {
        let replace = by_id
            .get(&pack.id)
            .map(|cur| {
                parse_semver_triple(&pack.version) > parse_semver_triple(&cur.version)
            })
            .unwrap_or(true);
        if replace {
            by_id.insert(pack.id.clone(), pack);
        }
    }
    by_id.into_values().collect()
}

#[cfg(target_os = "windows")]
pub fn download_character_pack<F>(
    url: &str,
    dest: &Path,
    expected_size: u64,
    expected_sha256: Option<&str>,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<(), ExtractError>
where
    F: FnMut(u64, u64),
{
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if !is_trusted_github_download_url(url) {
        return Err(ExtractError::Failed(format!("untrusted download url: {url}")));
    }

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| ExtractError::Failed(format!("create download dir: {e}")))?;
    }

    let mut args: Vec<String> = vec![
        "-sSLf".into(),
        "--ssl-no-revoke".into(),
        "--connect-timeout".into(),
        "15".into(),
        "--max-time".into(),
        "600".into(),
        "-H".into(),
        "User-Agent: Vivian-Setup".into(),
    ];
    if let Some(proxy) = detect_windows_system_proxy() {
        args.push("-x".into());
        args.push(proxy);
    }
    args.push("-o".into());
    args.push(dest.to_string_lossy().into_owned());
    args.push(url.to_string());

    let mut child = Command::new("curl.exe")
        .args(&args)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| ExtractError::Failed(format!("spawn curl download: {e}")))?;

    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(dest);
            return Err(ExtractError::Canceled);
        }
        let downloaded = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
        on_progress(downloaded, expected_size);
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(status)) => {
                let _ = fs::remove_file(dest);
                return Err(ExtractError::Failed(format!(
                    "download failed (exit {}): {url}",
                    status.code().unwrap_or(1)
                )));
            }
            Ok(None) => thread::sleep(Duration::from_millis(120)),
            Err(e) => {
                let _ = fs::remove_file(dest);
                return Err(ExtractError::Failed(format!("wait curl download: {e}")));
            }
        }
    }

    if let Some(expected) = expected_sha256 {
        let hash_out = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-FileHash -Algorithm SHA256 -LiteralPath $args[0]).Hash.ToLowerInvariant()",
                &dest.to_string_lossy(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| ExtractError::Failed(format!("verify sha256: {e}")))?;
        let actual = String::from_utf8_lossy(&hash_out.stdout).trim().to_string();
        if !actual.eq_ignore_ascii_case(expected) {
            let _ = fs::remove_file(dest);
            return Err(ExtractError::Failed(format!(
                "sha256 mismatch: expected {expected}, got {actual}"
            )));
        }
    }

    let (valid, _) = inspect_local_character_zips(&[dest.to_path_buf()]);
    if valid.is_empty() {
        let _ = fs::remove_file(dest);
        return Err(ExtractError::Failed(format!(
            "downloaded file is not a valid Vivian character pack: {}",
            dest.display()
        )));
    }

    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn download_character_pack<F>(
    _url: &str,
    _dest: &Path,
    _expected_size: u64,
    _expected_sha256: Option<&str>,
    _cancel: &AtomicBool,
    _on_progress: F,
) -> Result<(), ExtractError>
where
    F: FnMut(u64, u64),
{
    Err(ExtractError::Failed("Windows platform required".into()))
}

pub fn stage_starter_characters(
    install_dir: &Path,
    staged_zips: &[(String, PathBuf)],
) -> Result<(), String> {
    let starter_dir = install_dir.join("starter-characters");
    fs::create_dir_all(&starter_dir)
        .map_err(|e| format!("create starter-characters dir: {e}"))?;

    if let Ok(entries) = fs::read_dir(&starter_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
            {
                let _ = fs::remove_file(path);
            }
        }
    }

    for (id, src) in staged_zips {
        if !is_valid_character_id(id) {
            return Err(format!("invalid character id: {id}"));
        }
        let dst = starter_dir.join(format!("{id}.zip"));
        fs::copy(src, &dst).map_err(|e| format!("copy starter character {id}: {e}"))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_character_asset_names_and_picks_newest_version() {
        assert_eq!(
            parse_character_asset_name("Vivian-character-vivian-1.0.19.zip"),
            Some(("vivian".into(), "1.0.19".into(), (1, 0, 19)))
        );
        assert_eq!(
            parse_character_asset_name("Vivian-character-my-custom-pet-2.3.4.zip"),
            Some(("my-custom-pet".into(), "2.3.4".into(), (2, 3, 4)))
        );
        assert_eq!(parse_character_asset_name("Vivian-fonts-1.0.0.zip"), None);
        assert_eq!(
            parse_character_asset_name("Vivian-character-user-1.0.0.zip"),
            None
        );

        let sample = r#"[
          {
            "tag_name": "v1.0.18",
            "draft": false,
            "prerelease": false,
            "assets": [
              {
                "name": "Vivian-character-vivian-1.0.18.zip",
                "size": 1000,
                "browser_download_url": "https://github.com/SpacervalLam/Vivian-ai-desktop-pet/releases/download/v1.0.18/Vivian-character-vivian-1.0.18.zip"
              },
              {
                "name": "Vivian-character-my-cat-0.9.0.zip",
                "size": 2000,
                "browser_download_url": "https://github.com/SpacervalLam/Vivian-ai-desktop-pet/releases/download/v1.0.18/Vivian-character-my-cat-0.9.0.zip"
              }
            ]
          },
          {
            "tag_name": "v1.0.19",
            "draft": false,
            "prerelease": false,
            "assets": [
              {
                "name": "Vivian-character-vivian-1.0.19.zip",
                "size": 1500,
                "browser_download_url": "https://github.com/SpacervalLam/Vivian-ai-desktop-pet/releases/download/v1.0.19/Vivian-character-vivian-1.0.19.zip",
                "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
              }
            ]
          }
        ]"#;

        let packs = parse_github_releases_json(sample).unwrap();
        assert_eq!(packs.len(), 2);
        assert_eq!(packs[0].id, "my-cat");
        assert_eq!(packs[0].name, "My Cat");
        assert_eq!(packs[1].id, "vivian");
        assert_eq!(packs[1].version, "1.0.19");
        assert!(packs[1].sha256.is_some());
    }

    #[test]
    fn validates_trusted_download_urls() {
        assert!(is_trusted_github_download_url(
            "https://github.com/SpacervalLam/Vivian-ai-desktop-pet/releases/download/v1.0.19/Vivian-character-vivian-1.0.19.zip"
        ));
        assert!(!is_trusted_github_download_url(
            "http://github.com/evil/file.zip"
        ));
        assert!(!is_trusted_github_download_url(
            "https://evil.example.com/file.zip"
        ));
    }

    #[test]
    fn parses_windows_system_proxy_formats() {
        assert_eq!(
            parse_windows_proxy_server("127.0.0.1:7897"),
            Some("http://127.0.0.1:7897".into())
        );
        assert_eq!(
            parse_windows_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7897"),
            Some("http://127.0.0.1:7897".into())
        );
        assert_eq!(
            parse_windows_proxy_server("socks=127.0.0.1:7898"),
            Some("socks5h://127.0.0.1:7898".into())
        );
        assert_eq!(parse_windows_proxy_server("  "), None);
    }
}
