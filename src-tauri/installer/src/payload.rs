use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const MAGIC: &[u8; 16] = b"VIVIAN_SETUP_V1\0";
const TRAILER_SIZE: u64 = 8 + 8 + 16;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallerMetadata {
    pub version: String,
    pub product_name: String,
    pub characters: Vec<CharacterSpec>,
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
            characters: vec![
                CharacterSpec {
                    id: "vivian".into(),
                    name: "Vivian".into(),
                    switch_name: "VIVIAN".into(),
                    subtitle: "元气陪伴 · 默认桌宠".into(),
                    accent: "#45d8e8".into(),
                    filename: format!("Vivian-character-vivian-{}.zip", env!("CARGO_PKG_VERSION")),
                },
                CharacterSpec {
                    id: "nana".into(),
                    name: "Nana".into(),
                    switch_name: "NANA".into(),
                    subtitle: "温柔日常 · 贴心助手".into(),
                    accent: "#f48fb1".into(),
                    filename: format!("Vivian-character-nana-{}.zip", env!("CARGO_PKG_VERSION")),
                },
                CharacterSpec {
                    id: "chatgpt".into(),
                    name: "ChatGPT".into(),
                    switch_name: "CHATGPT".into(),
                    subtitle: "灵感搭档 · 思维火花".into(),
                    accent: "#4ade80".into(),
                    filename: "Vivian-character-chatgpt-1.3.0.zip".into(),
                },
                CharacterSpec {
                    id: "claude".into(),
                    name: "Claude".into(),
                    switch_name: "CLAUDE".into(),
                    subtitle: "书卷沉静 · 深度协作".into(),
                    accent: "#f59e6c".into(),
                    filename: "Vivian-character-claude-1.1.0.zip".into(),
                },
                CharacterSpec {
                    id: "deepseek".into(),
                    name: "DeepSeek".into(),
                    switch_name: "DEEPSEEK".into(),
                    subtitle: "极客探索 · 冷静推理".into(),
                    accent: "#60a5fa".into(),
                    filename: "Vivian-character-deepseek-1.1.0.zip".into(),
                },
            ],
            resources: vec![
                ResourceSpec {
                    id: "fonts".into(),
                    label: "手写字体包".into(),
                    description: "用于记忆手账与信笺的柔和手写字体".into(),
                    switch_name: "FONTS".into(),
                    filename: "Vivian-fonts-1.0.0.zip".into(),
                },
                ResourceSpec {
                    id: "stickers".into(),
                    label: "内置贴纸包".into(),
                    description: "桌宠聊天与互动表情贴纸合集".into(),
                    switch_name: "STICKERS".into(),
                    filename: "Vivian-stickers-1.3.0.zip".into(),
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

pub fn extract_nsis_payload<F>(payload: &EmbeddedPayload, mut on_progress: F) -> Result<ExtractedPayload, String>
where
    F: FnMut(f64),
{
    let exe_path = env::current_exe().map_err(|e| format!("无法定位当前安装程序：{e}"))?;
    let mut src = File::open(exe_path).map_err(|e| format!("无法读取安装包数据：{e}"))?;
    src.seek(SeekFrom::Start(payload.nsis_offset))
        .map_err(|e| format!("定位安装载荷失败：{e}"))?;

    let temp_dir = env::temp_dir().join(format!("vivian-setup-{}", std::process::id()));
    fs::create_dir_all(&temp_dir).map_err(|e| format!("无法创建临时目录：{e}"))?;
    let out_path = temp_dir.join("vivian-nsis-payload.exe");
    let mut dst = File::create(&out_path).map_err(|e| format!("无法写出临时安装程序：{e}"))?;

    let mut remaining = payload.nsis_len;
    let mut buf = vec![0u8; 256 * 1024];
    let mut copied = 0u64;
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let n = src
            .read(&mut buf[..to_read])
            .map_err(|e| format!("读取安装载荷失败：{e}"))?;
        if n == 0 {
            return Err("安装载荷不完整，请重新下载安装包。".into());
        }
        dst.write_all(&buf[..n])
            .map_err(|e| format!("写入临时目录失败（请检查磁盘空间）：{e}"))?;
        remaining -= n as u64;
        copied += n as u64;
        if payload.nsis_len > 0 {
            on_progress((copied as f64 / payload.nsis_len as f64).clamp(0.0, 1.0));
        }
    }
    dst.flush().map_err(|e| format!("刷新临时文件失败：{e}"))?;

    Ok(ExtractedPayload {
        temp_dir,
        exe_path: out_path,
    })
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

pub fn format_nsis_raw_args(
    install_dir: &str,
    selected_characters: &[(String, String)],
    resources: &[(String, Option<String>)],
) -> String {
    let mut parts: Vec<String> = vec!["/S".into()];
    for (switch_name, path) in selected_characters {
        parts.push(format!("/{}=\"{}\"", switch_name, path.replace('"', "")));
    }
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

    let extracted = match extract_nsis_payload(payload, |_| {}) {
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
            .map_err(|e| format!("启动安装引擎失败：{e}"))?;
        Ok(status.code().unwrap_or(1))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (nsis_exe, raw_args);
        Err("仅支持 Windows 平台安装".into())
    }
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
}
