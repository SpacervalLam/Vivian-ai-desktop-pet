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
[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$u = [Console]::In.ReadToEnd().Trim()
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.SecurityProtocolType]::Tls13
$headers = @{ 'Accept' = 'application/vnd.github+json'; 'User-Agent' = 'Vivian-Setup' }
$resp = Invoke-WebRequest -UseBasicParsing -Uri $u -Headers $headers -TimeoutSec 20
[Console]::Out.Write($resp.Content)
"#;
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("powershell unavailable: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(url.as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("powershell wait failed: {e}"))?;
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

/// Zero-dependency FIPS 180-4 streaming SHA-256 so file verification never depends on
/// PowerShell modules or external binaries.
fn compute_file_sha256(path: &Path) -> Result<String, String> {
    use std::io::Read;

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    let mut file = fs::File::open(path).map_err(|e| format!("open for sha256: {e}"))?;
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut pending = [0u8; 64];
    let mut pending_len = 0usize;
    let mut total_bytes: u64 = 0;
    let mut buf = vec![0u8; 256 * 1024];

    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("read for sha256: {e}"))?;
        if n == 0 {
            break;
        }
        total_bytes += n as u64;
        let mut slice = &buf[..n];
        if pending_len > 0 {
            let take = (64 - pending_len).min(slice.len());
            pending[pending_len..pending_len + take].copy_from_slice(&slice[..take]);
            pending_len += take;
            slice = &slice[take..];
            if pending_len == 64 {
                compress(&mut state, &pending);
                pending_len = 0;
            }
        }
        while slice.len() >= 64 {
            let block: &[u8; 64] = slice[..64].try_into().unwrap();
            compress(&mut state, block);
            slice = &slice[64..];
        }
        if !slice.is_empty() {
            pending[..slice.len()].copy_from_slice(slice);
            pending_len = slice.len();
        }
    }

    pending[pending_len] = 0x80;
    pending_len += 1;
    if pending_len > 56 {
        pending[pending_len..64].fill(0);
        compress(&mut state, &pending);
        pending.fill(0);
    } else {
        pending[pending_len..56].fill(0);
    }
    let bit_len = total_bytes.wrapping_mul(8);
    pending[56..64].copy_from_slice(&bit_len.to_be_bytes());
    compress(&mut state, &pending);

    let mut hex = String::with_capacity(64);
    for word in state {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{word:08x}");
    }
    Ok(hex)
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

    let input_lines = paths
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("\n");

    // Pass one path per line (avoids PowerShell 5.1 ConvertFrom-Json single-element array nesting).
    let ps_script = r#"
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.IO.Compression.FileSystem
$raw = [Console]::In.ReadToEnd()
$paths = $raw -split "`r?`n" | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
$results = New-Object System.Collections.ArrayList
foreach ($entryPath in $paths) {
  $p = [string]$entryPath.Trim()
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
  [void]$results.Add([pscustomobject]$item)
}
ConvertTo-Json -InputObject @($results.ToArray()) -Compress -Depth 4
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
        let _ = stdin.write_all(input_lines.as_bytes());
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
fn live_file_len(path: &Path) -> u64 {
    // Opening a handle queries the live NTFS FCB size (GetFileInformationByHandle),
    // whereas `fs::metadata` (GetFileAttributesEx) can stay stale at 0 while curl is writing.
    fs::File::open(path)
        .and_then(|f| f.metadata())
        .map(|m| m.len())
        .or_else(|_| fs::metadata(path).map(|m| m.len()))
        .unwrap_or(0)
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
    if !is_trusted_github_download_url(url) {
        return Err(ExtractError::Failed(format!(
            "untrusted download url: {url}"
        )));
    }

    let proxy = detect_windows_system_proxy();
    download_with_retry(
        dest,
        expected_size,
        expected_sha256,
        cancel,
        &mut on_progress,
        |path, system, resume| {
            if system {
                system_download_command(url, path)
            } else {
                curl_download_command(url, path, proxy.as_deref(), resume)
            }
        },
    )
}

#[cfg(target_os = "windows")]
fn curl_download_command(url: &str, dest: &Path, proxy: Option<&str>, can_resume: bool) -> Command {
    let mut args: Vec<String> = vec![
        "-sSLf".into(),
        "--ssl-no-revoke".into(),
        "--connect-timeout".into(),
        "15".into(),
        "--speed-limit".into(),
        "1024".into(),
        "--speed-time".into(),
        "25".into(),
        "--max-time".into(),
        "600".into(),
        "-H".into(),
        "User-Agent: Vivian-Setup".into(),
    ];
    if can_resume {
        args.push("-C".into());
        args.push("-".into());
    }
    if let Some(p) = proxy {
        args.push("-x".into());
        args.push(p.to_owned());
    }
    let mut cmd = Command::new("curl.exe");
    cmd.args(args).arg("-o").arg(dest).arg(url);
    cmd
}

#[cfg(target_os = "windows")]
fn system_download_command(url: &str, dest: &Path) -> Command {
    // Like the catalog request, let Windows PowerShell resolve the system proxy (including PAC).
    let script = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.SecurityProtocolType]::Tls13
Invoke-WebRequest -UseBasicParsing -Uri $env:VIVIAN_PACK_URL -UserAgent 'Vivian-Setup' -OutFile $env:VIVIAN_PACK_PATH -TimeoutSec 600
"#;
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("VIVIAN_PACK_URL", url)
        .env("VIVIAN_PACK_PATH", dest);
    cmd
}

#[cfg(target_os = "windows")]
fn download_with_retry(
    dest: &Path,
    expected_size: u64,
    expected_sha256: Option<&str>,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(u64, u64),
    mut command: impl FnMut(&Path, bool, bool) -> Command,
) -> Result<(), ExtractError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| ExtractError::Failed(format!("create download dir: {e}")))?;
    }
    let part = dest.with_extension("zip.part");
    let clear = || match fs::remove_file(&part) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ExtractError::Failed(format!("clear partial download: {e}"))),
    };
    let mut resume = false;
    let mut errors = Vec::new();
    for attempt in 0..3 {
        if !resume {
            clear()?;
        }
        if cancel.load(Ordering::Relaxed) {
            clear()?;
            return Err(ExtractError::Canceled);
        }
        // Allow one curl resume for interrupted transfers. Always try Windows on failure.
        let system = attempt > 0 && !resume;
        let label = if system { "PowerShell" } else { "curl" };
        let mut cmd = command(&part, system, resume);
        resume = false;
        let result = (|| -> Result<(), String> {
            let mut child = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("spawn download: {e}"))?;
            let start = std::time::Instant::now();
            loop {
                on_progress(live_file_len(&part), expected_size);
                let error = if cancel.load(Ordering::Relaxed) {
                    "canceled".to_string()
                } else if start.elapsed() > Duration::from_secs(610) {
                    "download timed out".to_string()
                } else {
                    match child.try_wait() {
                        Ok(Some(_)) => break,
                        Ok(None) => {
                            thread::sleep(Duration::from_millis(150));
                            continue;
                        }
                        Err(e) => format!("wait download: {e}"),
                    }
                };
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            let output = child.wait_with_output().map_err(|e| e.to_string())?;
            let len = live_file_len(&part);
            if !output.status.success() {
                resume = attempt == 0
                    && matches!(output.status.code(), Some(18 | 28 | 56))
                    && len > 0
                    && (expected_size == 0 || len < expected_size);
                return Err(format!(
                    "{}: {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            on_progress(len, expected_size.max(len));
            if expected_size != 0 && len != expected_size {
                return Err(format!(
                    "size mismatch: expected {expected_size}, got {len}"
                ));
            }
            if let Some(expected) = expected_sha256 {
                let actual =
                    compute_file_sha256(&part).map_err(|e| format!("verify sha256: {e}"))?;
                if !actual.eq_ignore_ascii_case(expected) {
                    return Err(format!(
                        "sha256 mismatch: expected {expected}, got {actual}"
                    ));
                }
            }
            if inspect_local_character_zips(std::slice::from_ref(&part))
                .0
                .is_empty()
            {
                return Err("downloaded file is not a valid Vivian character pack".into());
            }
            Ok(())
        })();
        if cancel.load(Ordering::Relaxed) {
            clear()?;
            return Err(ExtractError::Canceled);
        }
        match result {
            Ok(()) => {
                if let Err(e) = fs::rename(&part, dest) {
                    clear()?;
                    return Err(ExtractError::Failed(format!("save verified download: {e}")));
                }
                return Ok(());
            }
            Err(e) => errors.push(format!("{label}: {e}")),
        }
    }
    clear()?;
    Err(ExtractError::Failed(errors.join("; ")))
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipIconEntry {
    pub compression_method: u16,
    pub compressed_size: u32,
    pub uncompressed_size: u32,
    pub name_len: u16,
    pub local_header_offset: u32,
    pub mime: &'static str,
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(buf.get(off..off + 2)?.try_into().ok()?))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(off..off + 4)?.try_into().ok()?))
}

/// Finds End of Central Directory (EOCD) in a ZIP tail buffer, returning `(cd_offset, cd_size)`.
pub fn find_zip_eocd(tail: &[u8]) -> Option<(u64, u64)> {
    if tail.len() < 22 {
        return None;
    }
    for pos in (0..=tail.len() - 22).rev() {
        if tail.get(pos..pos + 4) == Some(b"PK\x05\x06") {
            let comment_len = read_u16_le(tail, pos + 20)? as usize;
            if pos + 22 + comment_len == tail.len() {
                let cd_size = read_u32_le(tail, pos + 12)? as u64;
                let cd_offset = read_u32_le(tail, pos + 16)? as u64;
                return Some((cd_offset, cd_size));
            }
        }
    }
    None
}

/// Scans a ZIP Central Directory buffer for `assets/icons/<id>.webp` (or `.png`).
pub fn find_icon_in_central_directory(cd: &[u8], character_id: &str) -> Option<ZipIconEntry> {
    const MAX_ICON_BYTES: u32 = 512 * 1024;
    let exact_webp = format!("assets/icons/{}.webp", character_id.to_ascii_lowercase());
    let exact_png = format!("assets/icons/{}.png", character_id.to_ascii_lowercase());

    let mut pos = 0usize;
    let mut fallback: Option<ZipIconEntry> = None;

    while pos + 46 <= cd.len() {
        if cd.get(pos..pos + 4) != Some(b"PK\x01\x02") {
            break;
        }
        let method = read_u16_le(cd, pos + 10)?;
        let comp_size = read_u32_le(cd, pos + 20)?;
        let uncomp_size = read_u32_le(cd, pos + 24)?;
        let name_len = read_u16_le(cd, pos + 28)?;
        let extra_len = read_u16_le(cd, pos + 30)?;
        let comment_len = read_u16_le(cd, pos + 32)?;
        let local_off = read_u32_le(cd, pos + 42)?;

        let name_end = pos + 46 + name_len as usize;
        let next = name_end + extra_len as usize + comment_len as usize;
        if next > cd.len() {
            break;
        }

        if matches!(method, 0 | 8)
            && comp_size > 0
            && comp_size <= MAX_ICON_BYTES
            && uncomp_size <= MAX_ICON_BYTES
        {
            if let Ok(name) = std::str::from_utf8(&cd[pos + 46..name_end]) {
                let lower = name.to_ascii_lowercase();
                let entry = ZipIconEntry {
                    compression_method: method,
                    compressed_size: comp_size,
                    uncompressed_size: uncomp_size,
                    name_len,
                    local_header_offset: local_off,
                    mime: if lower.ends_with(".png") {
                        "image/png"
                    } else {
                        "image/webp"
                    },
                };
                if lower == exact_webp {
                    return Some(entry);
                }
                if lower == exact_png {
                    fallback = Some(entry);
                } else if fallback.is_none()
                    && lower.starts_with("assets/icons/")
                    && (lower.ends_with(".webp") || lower.ends_with(".png"))
                {
                    fallback = Some(entry);
                }
            }
        }
        pos = next;
    }

    fallback
}

/// Extracts the compressed (or stored) payload slice from a ZIP Local File Header chunk.
pub fn extract_local_entry_payload<'a>(
    lh_chunk: &'a [u8],
    entry: &ZipIconEntry,
) -> Option<&'a [u8]> {
    if lh_chunk.len() < 30 || lh_chunk.get(0..4) != Some(b"PK\x03\x04") {
        return None;
    }
    let lh_name_len = read_u16_le(lh_chunk, 26)? as usize;
    let lh_extra_len = read_u16_le(lh_chunk, 28)? as usize;
    let data_start = 30 + lh_name_len + lh_extra_len;
    let data_end = data_start + entry.compressed_size as usize;
    lh_chunk.get(data_start..data_end)
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(target_os = "windows")]
fn inflate_raw_deflate_to_base64(compressed: &[u8]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let encoded = base64_encode(compressed);
    let script = r#"
$ErrorActionPreference = 'Stop'
$raw = [Console]::In.ReadToEnd().Trim()
$inBytes = [Convert]::FromBase64String($raw)
$inMs = New-Object System.IO.MemoryStream(,$inBytes)
$ds = New-Object System.IO.Compression.DeflateStream($inMs, [System.IO.Compression.CompressionMode]::Decompress)
$outMs = New-Object System.IO.MemoryStream
try { $ds.CopyTo($outMs) } finally { $ds.Dispose(); $inMs.Dispose() }
[Console]::Out.Write([Convert]::ToBase64String($outMs.ToArray()))
$outMs.Dispose()
"#;
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(encoded.as_bytes());
    }
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    let b64 = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!b64.is_empty()).then_some(b64)
}

#[cfg(not(target_os = "windows"))]
fn inflate_raw_deflate_to_base64(_compressed: &[u8]) -> Option<String> {
    None
}

pub fn decode_zip_icon_data_url(payload: &[u8], entry: &ZipIconEntry) -> Option<String> {
    let b64 = match entry.compression_method {
        0 => base64_encode(payload),
        8 => inflate_raw_deflate_to_base64(payload)?,
        _ => return None,
    };
    Some(format!("data:{};base64,{b64}", entry.mime))
}

#[cfg(target_os = "windows")]
fn fetch_http_range(url: &str, start: u64, end: u64, proxy: Option<&str>) -> Option<Vec<u8>> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if start > end || !is_trusted_github_download_url(url) {
        return None;
    }
    let range = format!("{start}-{end}");
    let mut args: Vec<String> = vec![
        "-sSLf".into(),
        "--ssl-no-revoke".into(),
        "--connect-timeout".into(),
        "10".into(),
        "--max-time".into(),
        "15".into(),
        "-H".into(),
        "User-Agent: Vivian-Setup".into(),
        "-r".into(),
        range,
    ];
    if let Some(p) = proxy {
        args.push("-x".into());
        args.push(p.to_string());
    }
    args.push(url.to_string());

    let out = Command::new("curl.exe")
        .args(&args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    Some(out.stdout)
}

/// Fetches only the ZIP Central Directory + `assets/icons/<id>.webp` from a remote
/// GitHub Release `.zip` using HTTP Range requests (typically ~30-60 KB total).
#[cfg(target_os = "windows")]
pub fn fetch_remote_character_icon(pack: &RemoteCharacterPack) -> Option<String> {
    if pack.size_bytes < 64 || !is_trusted_github_download_url(&pack.download_url) {
        return None;
    }
    let proxy = detect_windows_system_proxy();
    let tail_len = pack.size_bytes.min(65_536);
    let tail_start = pack.size_bytes - tail_len;
    let tail = fetch_http_range(
        &pack.download_url,
        tail_start,
        pack.size_bytes - 1,
        proxy.as_deref(),
    )?;

    let (cd_offset, cd_size) = find_zip_eocd(&tail)?;
    if cd_size == 0 || cd_size > 2 * 1024 * 1024 || cd_offset + cd_size > pack.size_bytes {
        return None;
    }

    let cd_owned: Vec<u8>;
    let cd_slice: &[u8] = if cd_offset >= tail_start
        && (cd_offset - tail_start + cd_size) as usize <= tail.len()
    {
        let start = (cd_offset - tail_start) as usize;
        &tail[start..start + cd_size as usize]
    } else {
        cd_owned = fetch_http_range(
            &pack.download_url,
            cd_offset,
            cd_offset + cd_size - 1,
            proxy.as_deref(),
        )?;
        &cd_owned
    };

    let entry = find_icon_in_central_directory(cd_slice, &pack.id)?;
    let lh_start = entry.local_header_offset as u64;
    let lh_end = (lh_start + 30 + entry.name_len as u64 + 256 + entry.compressed_size as u64 - 1)
        .min(pack.size_bytes - 1);
    let lh_chunk = fetch_http_range(&pack.download_url, lh_start, lh_end, proxy.as_deref())?;
    let payload = extract_local_entry_payload(&lh_chunk, &entry)?;
    decode_zip_icon_data_url(payload, &entry)
}

#[cfg(not(target_os = "windows"))]
pub fn fetch_remote_character_icon(_pack: &RemoteCharacterPack) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn retries_bad_digest_via_windows_and_publishes_verified_zip() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        let dir = std::env::temp_dir().join(format!("vivian pack '{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let fixture = dir.join("fixture.zip");
        let dest = dir.join("download.zip");
        let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::Open($env:FIXTURE, 'Create')
$writer = [IO.StreamWriter]::new($zip.CreateEntry('character.json').Open())
$writer.Write('{"format":1,"id":"sample","name":"Sample","version":"1.0.0","files":{"prompts/identity.md":"a","prompts/personality.md":"b"}}')
$writer.Dispose()
$zip.Dispose()
"#;
        assert!(Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", script])
            .env("FIXTURE", &fixture)
            .status()
            .unwrap()
            .success());
        let digest = compute_file_sha256(&fixture).unwrap();
        let bytes = fs::read(&fixture).unwrap();
        fs::remove_file(&fixture).unwrap();
        let size = bytes.len() as u64;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/pack.zip", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for body in [vec![0; size as usize], bytes] {
                let (mut stream, _) = listener.accept().unwrap();
                for line in BufReader::new(&stream).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        let mut progress = (0, 0);
        let mut attempts = Vec::new();
        download_with_retry(
            &dest,
            size,
            Some(&digest),
            &AtomicBool::new(false),
            &mut |n, total| progress = (n, total),
            |path, system, resume| {
                assert!(!path.exists() && !dest.exists() && !resume);
                attempts.push(system);
                if system {
                    system_download_command(&url, path)
                } else {
                    let mut cmd = curl_download_command(&url, path, None, false);
                    cmd.env("NO_PROXY", "*");
                    cmd
                }
            },
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(attempts, [false, true]);
        assert_eq!(progress, (size, size));
        assert_eq!(compute_file_sha256(&dest).unwrap(), digest);
        fs::remove_file(dest).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn invalid_pack_and_cancellation_leave_no_partial_download() {
        let dest = std::env::temp_dir().join(format!("vivian-invalid-{}.zip", std::process::id()));
        let cancel = AtomicBool::new(false);
        let mut attempts = 0;
        let mut invalid = |path: &Path, _, resume: bool| {
            assert!(!resume && !path.exists());
            attempts += 1;
            fs::write(path, b"invalid").unwrap();
            {
                let mut cmd = Command::new("cmd.exe");
                cmd.args(["/d", "/c", "exit 0"]);
                cmd
            }
        };
        let result = download_with_retry(&dest, 0, None, &cancel, &mut |_, _| {}, &mut invalid);
        assert!(matches!(result, Err(ExtractError::Failed(e)) if e.contains("not a valid")));
        assert!(!dest.exists() && !dest.with_extension("zip.part").exists());
        let result = download_with_retry(
            &dest,
            0,
            None,
            &cancel,
            &mut |_, _| cancel.store(true, Ordering::Relaxed),
            &mut invalid,
        );
        assert!(matches!(result, Err(ExtractError::Canceled)));
        assert_eq!(attempts, 4);
        assert!(!dest.exists() && !dest.with_extension("zip.part").exists());
    }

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

    #[test]
    fn extracts_icon_via_zip_range_parsing_from_real_package() {
        use std::io::{Read, Seek, SeekFrom};
        let zip_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../release/characters/Vivian-character-deepseek-1.16.2.zip");
        if !zip_path.is_file() {
            return;
        }
        let mut file = fs::File::open(&zip_path).unwrap();
        let total = file.metadata().unwrap().len();
        let tail_len = total.min(65_536);
        let tail_start = total - tail_len;
        file.seek(SeekFrom::Start(tail_start)).unwrap();
        let mut tail = vec![0u8; tail_len as usize];
        file.read_exact(&mut tail).unwrap();

        let (cd_off, cd_size) = find_zip_eocd(&tail).expect("eocd");
        assert!(cd_off >= tail_start);
        let cd = &tail[(cd_off - tail_start) as usize..(cd_off - tail_start + cd_size) as usize];
        let entry = find_icon_in_central_directory(cd, "deepseek").expect("deepseek icon entry");
        assert_eq!(entry.mime, "image/webp");

        let lh_start = entry.local_header_offset as u64;
        let lh_len = (30 + entry.name_len as u64 + 256 + entry.compressed_size as u64)
            .min(total - lh_start) as usize;
        file.seek(SeekFrom::Start(lh_start)).unwrap();
        let mut lh = vec![0u8; lh_len];
        file.read_exact(&mut lh).unwrap();

        let payload = extract_local_entry_payload(&lh, &entry).expect("local payload");
        let data_url = decode_zip_icon_data_url(payload, &entry).expect("decoded icon data url");
        assert!(data_url.starts_with("data:image/webp;base64,UklGR")); // "RIFF" in base64
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn computes_file_sha256_accurately() {
        let tmp = std::env::temp_dir().join(format!("vivian sha256 test {}.txt", std::process::id()));
        fs::write(&tmp, b"abc").unwrap();
        let digest = compute_file_sha256(&tmp);
        let _ = fs::remove_file(&tmp);
        assert_eq!(
            digest.unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn inspects_single_local_character_zip_cleanly() {
        let zip_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../release/characters/Vivian-character-chatgpt-1.3.0.zip");
        if !zip_path.is_file() {
            return;
        }
        let (valid, invalid) = inspect_local_character_zips(&[zip_path]);
        assert!(invalid.is_empty(), "unexpected invalid: {invalid:?}");
        assert_eq!(valid.len(), 1);
        assert_eq!(valid[0].id, "chatgpt");
        assert_eq!(valid[0].version, "1.3.0");
        assert!(valid[0].avatar_data_url.as_deref().is_some_and(|u| u.starts_with("data:image/webp;base64,")));
    }
}
