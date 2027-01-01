//! Shared workspace selection for office sessions and companion delegation.
use std::path::{Component, Path, PathBuf};

/// Maximum character length for a generated delegated workspace folder name.
/// Kept aligned with `SESSION_TITLE_MAX_CHARS` so workspace and project/session names match.
pub const MAX_DELEGATED_WORKSPACE_NAME_CHARS: usize = 30;

pub fn default_workspace(configured: Option<&str>) -> Result<PathBuf, String> {
    if let Some(path) = configured.map(str::trim).filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    #[cfg(test)]
    if let Some(root) = std::env::var_os("VIVIAN_TEST_DATA_DIR") {
        return Ok(PathBuf::from(root).join("Documents").join("Vivian"));
    }
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{SHGetKnownFolderPath, FOLDERID_Documents, KF_FLAG_DEFAULT};
        use windows::Win32::System::Com::CoTaskMemFree;
        // Resolve the real Documents known folder, including OneDrive or user redirection.
        let pointer = unsafe { SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None) }
            .map_err(|error| format!("无法获取系统文档目录：{error}"))?;
        let directory = unsafe { pointer.to_string() };
        unsafe { CoTaskMemFree(Some(pointer.0.cast())); }
        return directory.map(|path| PathBuf::from(path).join("Vivian"))
            .map_err(|error| format!("无法读取系统文档目录：{error}"));
    }
    #[cfg(not(windows))]
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Documents").join("Vivian"))
        .ok_or_else(|| "无法获取用户文档目录".into())
}

pub fn resolve_workspace(explicit: &str, configured: Option<&str>) -> Result<String, String> {
    let explicit = explicit.trim();
    let is_default = explicit.is_empty();
    let path = if is_default { default_workspace(configured)? } else { PathBuf::from(explicit) };
    prepare_workspace(&path, is_default)
}

/// Sanitize an agent-chosen project name into a single safe directory name.
/// Returns `None` if nothing usable remains or if it matches a Windows reserved device name.
pub fn sanitize_workspace_name(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    let mut pending_hyphen = false;

    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() && !pending_hyphen {
                pending_space = true;
            }
            continue;
        }
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '-') {
            if !out.is_empty() {
                pending_hyphen = true;
                pending_space = false;
            }
            continue;
        }
        if pending_hyphen {
            out.push('-');
            pending_hyphen = false;
            pending_space = false;
        } else if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }

    let trimmed = out.trim_matches(|c: char| c.is_whitespace() || c == '.' || c == '-');
    let truncated: String = trimmed.chars().take(MAX_DELEGATED_WORKSPACE_NAME_CHARS).collect();
    let final_name = truncated.trim_matches(|c: char| c.is_whitespace() || c == '.' || c == '-');
    if final_name.is_empty() || is_windows_reserved_name(final_name) {
        return None;
    }
    let mut components = Path::new(final_name).components();
    if !matches!((components.next(), components.next()), (Some(Component::Normal(_)), None)) {
        return None;
    }
    Some(final_name.to_string())
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "COM¹"
            | "COM²"
            | "COM³"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "LPT¹"
            | "LPT²"
            | "LPT³"
    )
}

fn suffixed_workspace_name(base: &str, suffix: &str) -> String {
    let base_limit = MAX_DELEGATED_WORKSPACE_NAME_CHARS.saturating_sub(suffix.chars().count());
    let truncated: String = base.chars().take(base_limit).collect();
    let prefix = truncated.trim_end_matches(|c: char| c.is_whitespace() || c == '.' || c == '-');
    let prefix = if prefix.is_empty() { "task" } else { prefix };
    format!("{prefix}{suffix}")
}

/// New delegated tasks get an independent workspace under the configured default.
/// When `project_name` sanitizes to a valid folder name, that name is used (with `-2`, `-3`, ... on collision);
/// otherwise falls back to a timestamp + UUID directory name.
/// An explicitly selected existing workspace is used as-is; continuations bypass this helper.
pub fn resolve_delegated_workspace(
    explicit: &str,
    configured: Option<&str>,
    project_name: Option<&str>,
) -> Result<String, String> {
    if !explicit.trim().is_empty() {
        return resolve_workspace(explicit, configured);
    }
    let root = resolve_workspace("", configured)?;
    let root_path = Path::new(&root);

    if let Some(base) = project_name.and_then(sanitize_workspace_name) {
        let first = root_path.join(&base);
        // Create atomically: never reuse or overwrite another task's workspace.
        match std::fs::create_dir(&first) {
            Ok(()) => return Ok(first.to_string_lossy().into_owned()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("无法创建委托任务工作区 {}：{error}", first.display())),
        }
        for index in 2..=99u32 {
            let candidate = root_path.join(suffixed_workspace_name(&base, &format!("-{index}")));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Ok(candidate.to_string_lossy().into_owned()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(format!("无法创建委托任务工作区 {}：{error}", candidate.display())),
            }
        }
        let short_id = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let candidate = root_path.join(suffixed_workspace_name(&base, &format!("-{short_id}")));
        std::fs::create_dir(&candidate)
            .map_err(|error| format!("无法创建委托任务工作区 {}：{error}", candidate.display()))?;
        return Ok(candidate.to_string_lossy().into_owned());
    }

    let directory = root_path.join(format!(
        "task-{}-{}",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        uuid::Uuid::new_v4().simple(),
    ));
    // Create atomically: never reuse or overwrite another task's workspace.
    std::fs::create_dir(&directory)
        .map_err(|error| format!("无法创建委托任务工作区 {}：{error}", directory.display()))?;
    Ok(directory.to_string_lossy().into_owned())
}

fn prepare_workspace(path: &Path, create: bool) -> Result<String, String> {
    if !path.is_absolute() { return Err(format!("工作目录必须是绝对路径：{}", path.display())); }
    if create {
        std::fs::create_dir_all(path).map_err(|error| format!("无法创建默认工作区 {}：{error}", path.display()))?;
    }
    if !path.is_dir() { return Err(format!("工作目录不存在：{}", path.display())); }
    Ok(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_default_is_created_and_explicit_directory_wins() {
        let root = std::env::temp_dir().join(format!("vivian-workspace-{}", uuid::Uuid::new_v4()));
        let custom = root.join("custom");
        let actual = resolve_workspace("  ", Some(custom.to_str().unwrap())).unwrap();
        assert_eq!(PathBuf::from(actual), custom);
        assert!(custom.is_dir());
        let explicit = root.join("explicit");
        std::fs::create_dir_all(&explicit).unwrap();
        assert_eq!(PathBuf::from(resolve_workspace(explicit.to_str().unwrap(), Some(custom.to_str().unwrap())).unwrap()), explicit);
        assert!(resolve_workspace(root.join("missing").to_str().unwrap(), None).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn default_cannot_overwrite_a_file() {
        let file = std::env::temp_dir().join(format!("vivian-workspace-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, "keep").unwrap();
        assert!(resolve_workspace("", Some(file.to_str().unwrap())).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");
        std::fs::remove_file(file).unwrap();
    }
    #[test]
    fn delegated_tasks_get_distinct_roots_under_the_default_workspace() {
        let root = tempfile::tempdir().unwrap();
        let default = root.path().join("默认工作区 with spaces");
        let first = PathBuf::from(resolve_delegated_workspace("", default.to_str(), None).unwrap());
        std::fs::write(first.join("report.txt"), "first task").unwrap();
        let second = PathBuf::from(resolve_delegated_workspace("  ", default.to_str(), None).unwrap());
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(default.as_path()));
        assert_eq!(second.parent(), Some(default.as_path()));
        assert!(first.is_dir() && second.is_dir());
        assert_eq!(std::fs::read_to_string(first.join("report.txt")).unwrap(), "first task");
        assert_eq!(std::fs::read_dir(second).unwrap().count(), 0);
    }

    #[test]
    fn delegated_tasks_use_project_name_and_disambiguate_collisions_atomically() {
        let root = tempfile::tempdir().unwrap();
        let default = root.path().join("默认工作区");
        let first = PathBuf::from(
            resolve_delegated_workspace("", default.to_str(), Some("今日AI新闻PPT")).unwrap(),
        );
        assert_eq!(first.parent(), Some(default.as_path()));
        assert_eq!(first.file_name().unwrap(), "今日AI新闻PPT");
        std::fs::write(first.join("slides.pptx"), "v1").unwrap();

        let second = PathBuf::from(
            resolve_delegated_workspace("", default.to_str(), Some("今日AI新闻PPT")).unwrap(),
        );
        assert_eq!(second.parent(), Some(default.as_path()));
        assert_eq!(second.file_name().unwrap(), "今日AI新闻PPT-2");
        assert_eq!(std::fs::read_to_string(first.join("slides.pptx")).unwrap(), "v1");
        assert_eq!(std::fs::read_dir(&second).unwrap().count(), 0);

        // An existing file with the same name is never overwritten.
        let blocking_file = default.join("今日AI新闻PPT-3");
        std::fs::write(&blocking_file, "keep-file").unwrap();
        let third = PathBuf::from(
            resolve_delegated_workspace("", default.to_str(), Some("今日AI新闻PPT")).unwrap(),
        );
        assert_eq!(third.file_name().unwrap(), "今日AI新闻PPT-4");
        assert_eq!(std::fs::read_to_string(&blocking_file).unwrap(), "keep-file");
    }

    #[test]
    fn sanitize_workspace_name_handles_paths_punctuation_length_and_reserved_names() {
        assert_eq!(sanitize_workspace_name("  今日新闻PPT  ").as_deref(), Some("今日新闻PPT"));
        assert_eq!(sanitize_workspace_name("AI / ML: 2026 趋势报告?").as_deref(), Some("AI-ML-2026 趋势报告"));
        assert_eq!(sanitize_workspace_name("../secret/path").as_deref(), Some("secret-path"));
        assert_eq!(sanitize_workspace_name("...report...").as_deref(), Some("report"));
        assert_eq!(sanitize_workspace_name("a---b   c").as_deref(), Some("a-b c"));
        assert_eq!(sanitize_workspace_name("   ...---///   "), None);
        assert_eq!(sanitize_workspace_name(".."), None);
        assert_eq!(sanitize_workspace_name("CON"), None);
        assert_eq!(sanitize_workspace_name("nul.pptx"), None);
        assert_eq!(sanitize_workspace_name("Com1"), None);
        assert_eq!(sanitize_workspace_name("LPT9.report"), None);
        assert_eq!(sanitize_workspace_name("console-app").as_deref(), Some("console-app"));

        let long = "超长项目名称测试".repeat(6);
        let sanitized = sanitize_workspace_name(&long).unwrap();
        assert_eq!(sanitized.chars().count(), MAX_DELEGATED_WORKSPACE_NAME_CHARS);

        let root = tempfile::tempdir().unwrap();
        let default = root.path().join("default");
        let first = PathBuf::from(resolve_delegated_workspace("", default.to_str(), Some(&long)).unwrap());
        let second = PathBuf::from(resolve_delegated_workspace("", default.to_str(), Some(&long)).unwrap());
        assert!(first.file_name().unwrap().to_string_lossy().chars().count() <= MAX_DELEGATED_WORKSPACE_NAME_CHARS);
        assert!(second.file_name().unwrap().to_string_lossy().chars().count() <= MAX_DELEGATED_WORKSPACE_NAME_CHARS);
        assert!(second.file_name().unwrap().to_string_lossy().ends_with("-2"));
    }

    #[test]
    fn explicit_delegated_workspace_is_reused_without_creating_default_directories() {
        let root = tempfile::tempdir().unwrap();
        let explicit = root.path().join("existing-project");
        let default = root.path().join("unused-default");
        std::fs::create_dir(&explicit).unwrap();
        let actual = resolve_delegated_workspace(
            explicit.to_str().unwrap(),
            default.to_str(),
            Some("ignored-for-explicit"),
        )
        .unwrap();
        assert_eq!(PathBuf::from(actual), explicit);
        assert!(!default.exists());
        assert_eq!(std::fs::read_dir(&explicit).unwrap().count(), 0);
        assert!(
            resolve_delegated_workspace(
                root.path().join("missing").to_str().unwrap(),
                default.to_str(),
                Some("missing-project"),
            )
            .is_err()
        );
        assert!(!default.exists());
    }

    #[test]
    fn delegated_workspace_creation_reports_invalid_defaults_without_overwriting() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("not-a-directory");
        std::fs::write(&file, "keep").unwrap();
        assert!(resolve_delegated_workspace("", file.to_str(), Some("my-project")).is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), "keep");
        assert!(resolve_delegated_workspace("", Some("relative/default"), Some("my-project")).is_err());
    }

    #[test]
    fn blank_setting_uses_documents_vivian() {
        let default = default_workspace(None).unwrap();
        assert_eq!(default_workspace(Some(" ")).unwrap(), default);
        assert_eq!(default.file_name().unwrap(), "Vivian");
        assert!(default.is_absolute());
    }
}
