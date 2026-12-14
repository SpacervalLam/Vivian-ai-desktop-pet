use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

pub const MAGIC: &[u8; 16] = b"VIVIAN_SETUP_V1\0";
const TRAILER_SIZE: u64 = 8 + 8 + 16;

#[derive(Debug)]
pub enum ExtractError {
    Canceled,
    Failed(String),
}

impl ExtractError {
    /// Human readable detail; cancellation has no detail because it is a normal user action.
    pub fn detail(&self) -> Option<&str> {
        match self {
            ExtractError::Canceled => None,
            ExtractError::Failed(message) => Some(message),
        }
    }

    pub fn is_canceled(&self) -> bool {
        matches!(self, ExtractError::Canceled)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum NsisRun {
    Finished(i32),
    Canceled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterSpec {
    pub id: String,
    pub name: String,
    pub switch_name: String,
    pub subtitle: String,
    pub accent: String,
    pub filename: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSpec {
    pub id: String,
    pub label: String,
    pub description: String,
    pub switch_name: String,
    pub filename: String,
}

fn default_github_repo() -> String {
    crate::catalog::DEFAULT_GITHUB_REPO.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallerMetadata {
    pub version: String,
    pub product_name: String,
    #[serde(default = "default_github_repo")]
    pub github_repo: String,
    #[serde(default)]
    pub characters: Vec<CharacterSpec>,
    #[serde(default)]
    pub resources: Vec<ResourceSpec>,
}

#[derive(Debug, Clone)]
pub struct EmbeddedPayload {
    pub nsis_offset: u64,
    pub nsis_len: u64,
    pub metadata: InstallerMetadata,
}

pub struct ExtractedPayload {
    pub temp_dir: PathBuf,
    pub exe_path: PathBuf,
}

impl Drop for ExtractedPayload {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

impl InstallerMetadata {
    pub fn fallback() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_string(),
            product_name: "Vivian".to_string(),
            github_repo: default_github_repo(),
            characters: Vec::new(),
            resources: vec![
                ResourceSpec {
                    id: "fonts".into(),
                    label: "手写字体包".into(),
                    description: "Ma Shan Zheng".into(),
                    switch_name: "FONTS".into(),
                    filename: "Vivian-fonts-1.0.0.zip".into(),
                },
            ],
        }
    }
}

pub fn read_embedded_payload() -> Option<EmbeddedPayload> {
    let exe_path = env::current_exe().ok()?;
    let mut file = File::open(exe_path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < TRAILER_SIZE {
        return None;
    }

    file.seek(SeekFrom::End(-(TRAILER_SIZE as i64))).ok()?;
    let mut trailer = [0u8; TRAILER_SIZE as usize];
    file.read_exact(&mut trailer).ok()?;

    if &trailer[16..32] != MAGIC {
        return None;
    }

    let nsis_len = u64::from_le_bytes(trailer[0..8].try_into().ok()?);
    let meta_len = u64::from_le_bytes(trailer[8..16].try_into().ok()?);
    let total_payload = nsis_len.checked_add(meta_len)?.checked_add(TRAILER_SIZE)?;
    if total_payload > file_len || meta_len > 1024 * 1024 {
        return None;
    }

    let meta_offset = file_len - TRAILER_SIZE - meta_len;
    let nsis_offset = meta_offset - nsis_len;

    file.seek(SeekFrom::Start(meta_offset)).ok()?;
    let mut meta_buf = vec![0u8; meta_len as usize];
    file.read_exact(&mut meta_buf).ok()?;
    let metadata: InstallerMetadata = serde_json::from_slice(&meta_buf).ok()?;

    Some(EmbeddedPayload {
        nsis_offset,
        nsis_len,
        metadata,
    })
}

pub fn extract_nsis_payload<F>(
    payload: &EmbeddedPayload,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<ExtractedPayload, ExtractError>
where
    F: FnMut(f64),
{
    let exe_path = env::current_exe()
        .map_err(|e| ExtractError::Failed(format!("resolve setup executable: {e}")))?;
    let mut src = File::open(exe_path)
        .map_err(|e| ExtractError::Failed(format!("open setup payload: {e}")))?;
    src.seek(SeekFrom::Start(payload.nsis_offset))
        .map_err(|e| ExtractError::Failed(format!("seek installer payload: {e}")))?;

    let temp_dir = env::temp_dir().join(format!("vivian-setup-{}", std::process::id()));
    fs::create_dir_all(&temp_dir)
        .map_err(|e| ExtractError::Failed(format!("create temp directory: {e}")))?;
    let out_path = temp_dir.join("vivian-nsis-payload.exe");
    let mut dst = File::create(&out_path)
        .map_err(|e| ExtractError::Failed(format!("create temp installer: {e}")))?;

    let mut remaining = payload.nsis_len;
    let mut buf = vec![0u8; 256 * 1024];
    let mut copied = 0u64;
    while remaining > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExtractError::Canceled);
        }
        let to_read = (remaining as usize).min(buf.len());
        let n = src
            .read(&mut buf[..to_read])
            .map_err(|e| ExtractError::Failed(format!("read installer payload: {e}")))?;
        if n == 0 {
            return Err(ExtractError::Failed(
                "unexpected EOF while reading installer payload".into(),
            ));
        }
        dst.write_all(&buf[..n])
            .map_err(|e| ExtractError::Failed(format!("write temp installer: {e}")))?;
        remaining -= n as u64;
        copied += n as u64;
        if payload.nsis_len > 0 {
            on_progress((copied as f64 / payload.nsis_len as f64).clamp(0.0, 1.0));
        }
    }
    dst.flush()
        .map_err(|e| ExtractError::Failed(format!("flush temp installer: {e}")))?;

    Ok(ExtractedPayload {
        temp_dir,
        exe_path: out_path,
    })
}

/// Free bytes on the volume that backs `path`, walking up to an existing ancestor first.
#[cfg(target_os = "windows")]
pub fn available_bytes(path: &Path) -> Option<u64> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut probe = path.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            return None;
        }
    }
    let mut free = 0u64;
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(probe.to_string_lossy().to_string()),
            Some(&mut free),
            None,
            None,
        )
        .ok()?;
    }
    Some(free)
}

#[cfg(not(target_os = "windows"))]
pub fn available_bytes(_path: &Path) -> Option<u64> {
    None
}

pub fn file_len(path: &str) -> u64 {
    fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

/// Version-independent archive stem, e.g. `Vivian-character-nana-1.0.19.zip` -> `Vivian-character-nana-`.
pub fn archive_prefix(filename: &str) -> String {
    let stem = filename
        .strip_suffix(".zip")
        .or_else(|| filename.strip_suffix(".ZIP"))
        .unwrap_or(filename);
    match stem.rsplit_once('-') {
        Some((head, tail)) if tail.chars().next().is_some_and(|c| c.is_ascii_digit()) => {
            format!("{head}-")
        }
        _ => format!("{stem}-"),
    }
}

/// Accepts the exact archive name or the same archive with a different version suffix.
pub fn archive_matches(expected: &str, actual: &str) -> bool {
    if expected.eq_ignore_ascii_case(actual) {
        return true;
    }
    if !actual.to_ascii_lowercase().ends_with(".zip") {
        return false;
    }
    actual
        .to_ascii_lowercase()
        .starts_with(&archive_prefix(expected).to_ascii_lowercase())
}

pub fn current_exe_dir() -> PathBuf {
    env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

pub fn default_install_dir() -> String {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        if !local_app_data.trim().is_empty() {
            return Path::new(&local_app_data)
                .join("Vivian")
                .to_string_lossy()
                .to_string();
        }
    }
    r"C:\Users\Public\Vivian".to_string()
}

pub fn find_nearby_file(exe_dir: &Path, filename: &str) -> Option<String> {
    let direct = exe_dir.join(filename);
    if direct.is_file() {
        return Some(direct.to_string_lossy().to_string());
    }
    let in_chars = exe_dir.join("characters").join(filename);
    if in_chars.is_file() {
        return Some(in_chars.to_string_lossy().to_string());
    }
    None
}

pub fn format_nsis_external_starters_args(
    install_dir: &str,
    resources: &[(String, Option<String>)],
) -> String {
    let mut parts: Vec<String> = vec!["/S".into(), "/STARTERS_EXTERNAL".into()];
    for (switch_name, maybe_path) in resources {
        if let Some(path) = maybe_path {
            parts.push(format!("/{}=\"{}\"", switch_name, path.replace('"', "")));
        } else {
            parts.push(format!("/NO{}", switch_name));
        }
    }
    let trimmed_dir = install_dir.trim().trim_matches('"');
    if !trimmed_dir.is_empty() {
        // NSIS requires /D=... to be unquoted and the very last argument.
        parts.push(format!("/D={}", trimmed_dir));
    }
    parts.join(" ")
}

/// If the bootstrapper itself is launched with `/S`, forward directly to the embedded NSIS
/// payload without opening a GUI, resolving bare switches against the bootstrapper's folder.
pub fn try_run_silent_passthrough(payload: &EmbeddedPayload) -> Option<i32> {
    let raw_args: Vec<String> = env::args()
        .skip(1)
        .take_while(|arg| !arg.get(..3).is_some_and(|prefix| prefix.eq_ignore_ascii_case("/D=")))
        .collect();
    if !raw_args.iter().any(|a| a.eq_ignore_ascii_case("/S")) {
        return None;
    }

    let extracted = match extract_nsis_payload(payload, &AtomicBool::new(false), |_| {}) {
        Ok(e) => e,
        Err(_) => return Some(1),
    };
    let exe_dir = current_exe_dir();

    let mut forwarded: Vec<String> = Vec::new();

    for arg in raw_args {
        let (switch, explicit_path) = arg.split_once('=').unwrap_or((&arg, ""));
        let upper = switch.to_ascii_uppercase();
        if let Some(ch) = payload
            .metadata
            .characters
            .iter()
            .find(|c| upper == format!("/{}", c.switch_name))
        {
            let target = archive_argument(&exe_dir, &ch.filename, explicit_path);
            forwarded.push(format!("/{}=\"{}\"", ch.switch_name, target.replace('"', "")));
            continue;
        }
        if let Some(res) = payload
            .metadata
            .resources
            .iter()
            .find(|r| upper == format!("/{}", r.switch_name))
        {
            let target = archive_argument(&exe_dir, &res.filename, explicit_path);
            forwarded.push(format!("/{}=\"{}\"", res.switch_name, target.replace('"', "")));
            continue;
        }
        if arg.contains(' ') && !arg.contains('"') {
            forwarded.push(format!("\"{arg}\""));
        } else {
            forwarded.push(arg);
        }
    }
    if let Some(directory) = raw_install_directory() {
        forwarded.push(format!("/D={directory}"));
    }

    let raw_cmd = forwarded.join(" ");
    let status = run_nsis_command(&extracted.exe_path, &raw_cmd);
    match status {
        Ok(code) => Some(code),
        Err(_) => Some(1),
    }
}

fn archive_argument(exe_dir: &Path, filename: &str, explicit_path: &str) -> String {
    if explicit_path.is_empty() {
        find_nearby_file(exe_dir, filename)
            .unwrap_or_else(|| exe_dir.join(filename).to_string_lossy().into_owned())
    } else {
        explicit_path.to_owned()
    }
}

#[cfg(target_os = "windows")]
fn raw_install_directory() -> Option<String> {
    use windows::Win32::System::Environment::GetCommandLineW;
    let command_line = unsafe { GetCommandLineW().to_string().ok()? };
    nsis_install_directory(&command_line).map(str::to_owned)
}

#[cfg(not(target_os = "windows"))]
fn raw_install_directory() -> Option<String> {
    None
}

// /D= consumes the rest of the native command line. argv alone loses repeated spaces.
fn nsis_install_directory(command_line: &str) -> Option<&str> {
    let mut in_quotes = false;
    let mut backslashes = 0;
    let bytes = command_line.as_bytes();
    for (index, &byte) in bytes.iter().enumerate() {
        if !in_quotes && index > 0 && bytes[index - 1].is_ascii_whitespace()
            && bytes.get(index..index + 3).is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"/D="))
        {
            let value = &command_line[index + 3..];
            return Some(value.strip_prefix('"').and_then(|value| value.strip_suffix('"')).unwrap_or(value));
        }
        if byte == b'"' && backslashes % 2 == 0 {
            in_quotes = !in_quotes;
        }
        backslashes = if byte == b'\\' { backslashes + 1 } else { 0 };
    }
    None
}

pub fn run_nsis_command(nsis_exe: &Path, raw_args: &str) -> Result<i32, String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let status = std::process::Command::new(nsis_exe)
            .raw_arg(raw_args)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| format!("spawn NSIS engine: {e}"))?;
        Ok(status.code().unwrap_or(1))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (nsis_exe, raw_args);
        Err("Windows platform required".into())
    }
}

/// Runs the silent NSIS payload while polling the cancel flag so the wizard can abort.
#[cfg(target_os = "windows")]
pub fn run_nsis_command_cancellable(
    nsis_exe: &Path,
    raw_args: &str,
    cancel: &AtomicBool,
) -> Result<NsisRun, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut child = std::process::Command::new(nsis_exe)
        .raw_arg(raw_args)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("spawn NSIS engine: {e}"))?;

    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(NsisRun::Canceled);
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(NsisRun::Finished(status.code().unwrap_or(1))),
            Ok(None) => thread::sleep(Duration::from_millis(80)),
            Err(e) => return Err(format!("wait NSIS engine: {e}")),
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn run_nsis_command_cancellable(
    _nsis_exe: &Path,
    _raw_args: &str,
    _cancel: &AtomicBool,
) -> Result<NsisRun, String> {
    Err("Windows platform required".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_full_nsis_directory_and_ignores_option_text_inside_quotes() {
        let command = r#""G:\发布 文件\Setup.exe" /S /NANA="G:\素材 /D=ignored\Nana.zip" /d=G:\安装  目录\Vivian"#;
        assert_eq!(nsis_install_directory(command), Some(r"G:\安装  目录\Vivian"));
        assert_eq!(nsis_install_directory(r#"Setup.exe /S /D="G:\Some Folder""#), Some(r"G:\Some Folder"));
        assert_eq!(nsis_install_directory(r#"Setup.exe /S /NANA="G:\Some Folder\Nana.zip""#), None);
    }

    #[test]
    fn accepts_version_mismatched_archives_but_not_other_characters() {
        assert!(archive_matches(
            "Vivian-character-nana-1.0.19.zip",
            "Vivian-character-nana-1.0.20.zip"
        ));
        assert!(archive_matches(
            "Vivian-character-nana-1.0.19.zip",
            "VIVIAN-CHARACTER-NANA-1.0.19.ZIP"
        ));
        assert!(!archive_matches(
            "Vivian-character-nana-1.0.19.zip",
            "Vivian-character-vivian-1.0.19.zip"
        ));
        assert!(!archive_matches(
            "Vivian-fonts-1.0.0.zip",
            "Vivian-characters-1.3.0.zip"
        ));
        assert!(archive_matches("Vivian-fonts-1.0.0.zip", "Vivian-fonts-1.1.0.zip"));
        assert!(!archive_matches("Vivian-fonts-1.0.0.zip", "Vivian-fonts.zip.txt"));
    }

    #[test]
    fn derives_prefix_from_versioned_and_plain_names() {
        assert_eq!(archive_prefix("Vivian-character-nana-1.0.19.zip"), "Vivian-character-nana-");
        assert_eq!(archive_prefix("Vivian-fonts-1.0.0.zip"), "Vivian-fonts-");
        assert_eq!(archive_prefix("Nana.zip"), "Nana-");
    }
}
