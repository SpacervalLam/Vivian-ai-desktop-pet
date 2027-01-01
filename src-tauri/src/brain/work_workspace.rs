use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::utils::git_repository::{git_worktree_add, hide_console, run_git};

const MAX_PATCH_BYTES: usize = 32 * 1024 * 1024;
const MAX_PREVIEW_CHARS: usize = 120_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Isolation {
    pub source: String,
    pub directory: String,
    pub base: Option<String>,
    git_source_root: Option<String>,
    git_worktree_root: Option<String>,
    #[serde(default)]
    git_subdirectory: Option<String>,
}

#[derive(Serialize)]
pub struct Preview {
    pub revision: String,
    pub diff: Option<String>,
    pub truncated: bool,
    pub files: Vec<OutputFile>,
}

#[derive(Serialize)]
pub struct OutputFile {
    path: String,
    revision: String,
}

impl Isolation {
    pub fn overlaps_source(&self, path: &str) -> bool {
        let contains = crate::tools::types::is_path_within;
        contains(path, &self.source) || contains(&self.source, path)
    }

    pub fn create(directory: &str) -> Result<Self, String> {
        Self::create_from(directory, None)
    }

    pub fn create_from(directory: &str, branch: Option<&str>) -> Result<Self, String> {
        let source = fs::canonicalize(directory).map_err(|e| e.to_string())?;
        let slug = format!("office-{}", uuid::Uuid::new_v4().simple());
        let (working, base, git_source_root, git_worktree_root, git_subdirectory) =
            if let Ok(root) = run_git(directory, &["rev-parse", "--show-toplevel"]) {
                let root = fs::canonicalize(&root).map_err(|e| e.to_string())?;
                let relative = source.strip_prefix(&root).map_err(|e| e.to_string())?;
                let subdirectory = (!relative.as_os_str().is_empty())
                    .then(|| relative.to_string_lossy().replace('\\', "/"));
                let start = match branch {
                    Some(name) => {
                        run_git(directory, &["check-ref-format", "--branch", name])?;
                        format!("refs/heads/{name}^{{commit}}")
                    }
                    None => "HEAD^{commit}".to_string(),
                };
                let base = run_git(directory, &["rev-parse", "--verify", &start])?;
                let result = git_worktree_add(directory.into(), slug.clone(), base.clone());
                if !result.ok {
                    return Err(result.error.unwrap_or_else(|| "无法创建隔离工作树".into()));
                }
                let worktree =
                    crate::utils::git_repository::worktrees_root(root.to_string_lossy().as_ref())
                        .join(slug);
                let working = worktree.join(relative);
                // A selected subdirectory may exist only in the user's uncommitted changes.
                fs::create_dir_all(&working).map_err(|e| e.to_string())?;
                (
                    working,
                    Some(base),
                    Some(root),
                    Some(worktree),
                    subdirectory,
                )
            } else {
                if branch.is_some() { return Err("所选起始分支不属于可用 Git 仓库".into()); }
                let working = crate::utils::path::get_user_data_dir()
                    .join("workspaces")
                    .join(slug);
                fs::create_dir_all(&working).map_err(|e| e.to_string())?;
                (working, None, None, None, None)
            };
        Ok(Self {
            source: source.to_string_lossy().into_owned(),
            directory: working.to_string_lossy().into_owned(),
            base,
            git_source_root: git_source_root.map(|path| path.to_string_lossy().into_owned()),
            git_worktree_root: git_worktree_root.map(|path| path.to_string_lossy().into_owned()),
            git_subdirectory,
        })
    }

    /// 将当前 Git 工作区（连同未提交的暂存/未暂存/未跟踪改动）迁移到一个新的隔离工作树，
    /// 并将原主工作区恢复干净。若迁移应用失败，则回滚 stash 并清理新建的工作树，绝不丢改动。
    pub fn move_from_directory(directory: &str, custom_slug: Option<&str>) -> Result<Self, String> {
        let source = fs::canonicalize(directory).map_err(|e| e.to_string())?;
        let root = run_git(directory, &["rev-parse", "--show-toplevel"])
            .map_err(|_| "当前目录不是 Git 仓库，无法移动到工作树".to_string())?;
        let root = fs::canonicalize(&root).map_err(|e| e.to_string())?;
        let root_str = root.to_string_lossy().into_owned();
        let relative = source.strip_prefix(&root).map_err(|e| e.to_string())?;
        let subdirectory = (!relative.as_os_str().is_empty())
            .then(|| relative.to_string_lossy().replace('\\', "/"));
        let base = run_git(&root_str, &["rev-parse", "--verify", "HEAD^{commit}"])?;

        let slug = match custom_slug.map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => name.to_string(),
            None => format!("move-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
        };

        let result = git_worktree_add(root_str.clone(), slug.clone(), base.clone());
        if !result.ok {
            return Err(result.error.unwrap_or_else(|| "无法创建隔离工作树".into()));
        }
        let worktree = crate::utils::git_repository::worktrees_root(&root_str).join(&slug);
        let worktree_str = worktree.to_string_lossy().into_owned();
        let working = worktree.join(relative);
        if let Err(e) = fs::create_dir_all(&working) {
            let _ = crate::utils::git_repository::git_worktree_remove(root_str, worktree_str, true);
            return Err(e.to_string());
        }

        // 若原工作区有未提交改动，通过 stash -u 原子迁移到新工作树。
        let status = run_git(&root_str, &["status", "--porcelain"]).unwrap_or_default();
        if !status.trim().is_empty() {
            let stash_msg = format!("vivian-move-to-worktree-{slug}");
            let stash_out = run_git(&root_str, &["stash", "push", "-u", "-m", &stash_msg]);
            match stash_out {
                Ok(out) if !out.contains("No local changes to save") => {
                    let applied = run_git(&worktree_str, &["stash", "apply", "--index", "stash@{0}"])
                        .or_else(|_| run_git(&worktree_str, &["stash", "apply", "stash@{0}"]));
                    match applied {
                        Ok(_) => {
                            let _ = run_git(&root_str, &["stash", "drop", "stash@{0}"]);
                        }
                        Err(e) => {
                            // 失败回滚：恢复原工作区改动并清理空工作树
                            let _ = run_git(&root_str, &["stash", "pop", "--index"])
                                .or_else(|_| run_git(&root_str, &["stash", "pop"]));
                            let _ = crate::utils::git_repository::git_worktree_remove(
                                root_str,
                                worktree_str,
                                true,
                            );
                            return Err(format!("迁移未提交改动到工作树失败（已回滚恢复原目录）：{e}"));
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = crate::utils::git_repository::git_worktree_remove(root_str, worktree_str, true);
                    return Err(format!("暂存当前未提交改动失败：{e}"));
                }
            }
        }

        Ok(Self {
            source: source.to_string_lossy().into_owned(),
            directory: working.to_string_lossy().into_owned(),
            base: Some(base),
            git_source_root: Some(root_str),
            git_worktree_root: Some(worktree_str),
            git_subdirectory: subdirectory,
        })
    }

    pub fn preview(&self) -> Result<Preview, String> {
        if self.base.is_some() {
            let patch = self.patch()?;
            let diff = String::from_utf8_lossy(&patch);
            let shown: String = diff.chars().take(MAX_PREVIEW_CHARS).collect();
            return Ok(Preview {
                revision: digest(&patch),
                truncated: diff.len() > shown.len(),
                diff: Some(shown),
                files: Vec::new(),
            });
        }
        let root = fs::canonicalize(&self.directory).map_err(|e| e.to_string())?;
        let mut files = Vec::new();
        let mut folders = vec![root.clone()];
        let mut visited = 0;
        let mut truncated = false;
        while let Some(folder) = folders.pop() {
            for item in fs::read_dir(folder).map_err(|e| e.to_string())? {
                visited += 1;
                if visited > 1024 {
                    truncated = true;
                    break;
                }
                let item = item.map_err(|e| e.to_string())?;
                let kind = item.file_type().map_err(|e| e.to_string())?;
                if kind.is_dir() {
                    let path = fs::canonicalize(item.path()).map_err(|e| e.to_string())?;
                    if path.starts_with(&root) {
                        folders.push(path);
                    }
                } else if kind.is_file() {
                    let path = item.path();
                    if let Ok(bytes) = read_output(&root, &path) {
                        let relative = path.strip_prefix(&root).map_err(|e| e.to_string())?;
                        files.push(OutputFile {
                            path: relative.to_string_lossy().into_owned(),
                            revision: digest(&bytes),
                        });
                    }
                }
            }
            if truncated {
                break;
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Preview {
            revision: String::new(),
            diff: None,
            truncated,
            files,
        })
    }

    pub fn apply(&self, revision: &str, file: Option<&str>) -> Result<(), String> {
        if let Some(source) = &self.git_source_root {
            if file.is_some() {
                return Err("Git 交付按整份差异应用".into());
            }
            let patch = self.patch()?;
            if patch.is_empty() {
                return Err("隔离工作区没有待应用的改动".into());
            }
            if digest(&patch) != revision {
                return Err("隔离工作区已变化，请重新预览".into());
            }
            let common = |path: &str| {
                run_git(
                    path,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                )
                .and_then(|path| fs::canonicalize(path).map_err(|error| error.to_string()))
            };
            let worktree = self.git_worktree_root.as_deref().ok_or("缺少隔离工作树")?;
            if common(source)? != common(worktree)? {
                return Err("原工作区已不是此任务所属的仓库".into());
            }
            let mut input = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
            input.write_all(&patch).map_err(|e| e.to_string())?;
            let path = input.path().to_str().ok_or("差异临时路径无效")?;
            if run_git(source, &["apply", "--reverse", "--check", "--", path]).is_ok() {
                return Ok(());
            }
            run_git(source, &["apply", "--check", "--", path])
                .map_err(|e| format!("原工作区存在冲突：{e}"))?;
            run_git(source, &["apply", "--", path])?;
            return Ok(());
        }
        let file = Path::new(file.ok_or("请选择要复制的文件")?);
        if !file
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err("文件路径无效".into());
        }
        let root = fs::canonicalize(&self.directory).map_err(|e| e.to_string())?;
        let bytes = read_output(&root, &root.join(file))?;
        if digest(&bytes) != revision {
            return Err("文件已变化，请重新预览".into());
        }
        let destination = fs::canonicalize(&self.source).map_err(|e| e.to_string())?;
        let mut target = destination.clone();
        for part in file.parent().into_iter().flat_map(Path::components) {
            target.push(part.as_os_str());
            match fs::create_dir(&target) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.to_string()),
            }
            if fs::canonicalize(&target).map_err(|e| e.to_string())? != target || !target.is_dir() {
                return Err("原目录的子路径已变化".into());
            }
        }
        target.push(file.file_name().ok_or("缺少文件名")?);
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|e| format!("无法复制到原目录：{e}"))?;
        if let Err(error) = output.write_all(&bytes).and_then(|()| output.sync_all()) {
            drop(output);
            let _ = fs::remove_file(&target);
            return Err(error.to_string());
        }
        Ok(())
    }

    fn patch(&self) -> Result<Vec<u8>, String> {
        let base = self.base.as_deref().ok_or("缺少 Git 基线")?;
        let root = self.git_worktree_root.as_deref().ok_or("缺少隔离工作树")?;
        let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
        let index = scratch.path().join("index");
        let git = |args: &[&str]| -> Result<Vec<u8>, String> {
            let mut command = Command::new("git");
            command
                .arg("--literal-pathspecs")
                .arg("-C")
                .arg(root)
                .env("GIT_INDEX_FILE", &index)
                .args(args)
                .stdin(Stdio::null());
            hide_console(&mut command);
            let output = command.output().map_err(|e| e.to_string())?;
            if !output.status.success() {
                return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
            }
            if output.stdout.len() > MAX_PATCH_BYTES {
                return Err("差异超出 32 MiB 上限".into());
            }
            Ok(output.stdout)
        };
        // Use a temporary index so committed, staged and untracked changes are compared together.
        git(&["read-tree", base])?;
        git(&[
            "add",
            "-A",
            "--",
            self.git_subdirectory.as_deref().unwrap_or("."),
        ])?;
        git(&[
            "-c",
            "core.quotePath=false",
            "diff",
            "--cached",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            base,
            "--",
        ])
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn read_output(root: &Path, path: &Path) -> Result<Vec<u8>, String> {
    let canonical: PathBuf = fs::canonicalize(path).map_err(|e| e.to_string())?;
    if !canonical.starts_with(root)
        || !fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_PATCH_BYTES as u64)
    {
        return Err("文件不在隔离目录中或超出 32 MiB 上限".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(canonical)
        .and_then(|file| {
            file.take(MAX_PATCH_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_PATCH_BYTES {
        return Err("文件超出 32 MiB 上限".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_upgrade_isolation_checks_versions_and_preserves_original_files() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let output = temp.path().join("output");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&output).unwrap();
        let original = source.to_string_lossy().into_owned();
        let isolation = Isolation {
            source: original,
            directory: output.to_string_lossy().into_owned(),
            base: None,
            git_source_root: None,
            git_worktree_root: None,
            git_subdirectory: None,
        };
        let rendered = output.join("report.txt");
        fs::write(&rendered, "version 1").unwrap();
        let old = isolation.preview().unwrap().files.remove(0);
        fs::write(&rendered, "version 2").unwrap();
        assert!(isolation.apply(&old.revision, Some(&old.path)).is_err());
        let current = isolation.preview().unwrap().files.remove(0);
        isolation
            .apply(&current.revision, Some(&current.path))
            .unwrap();
        assert!(isolation
            .apply(&current.revision, Some(&current.path))
            .is_err());
        assert_eq!(
            fs::read_to_string(source.join("report.txt")).unwrap(),
            "version 2"
        );
    }

    #[test]
    fn isolation_uses_selected_start_without_changing_the_local_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("source");
        fs::create_dir(&repo).unwrap();
        let root = repo.to_str().unwrap();
        let git = |args: &[&str]| run_git(root, args).unwrap();
        git(&["init", "-b", "main"]);
        git(&["config", "core.autocrlf", "false"]);
        git(&["config", "user.name", "Fixture"]);
        git(&["config", "user.email", "fixture@example.invalid"]);
        for value in ["topic", "main"] {
            fs::write(repo.join("file"), value).unwrap();
            git(&["add", "file"]);
            git(&["commit", "--no-gpg-sign", "-m", value]);
            if value == "topic" { git(&["branch", "topic"]); }
        }
        fs::write(repo.join("file"), "local draft").unwrap();
        let status = git(&["status", "--porcelain"]);
        assert!(Isolation::create_from(root, Some("missing")).is_err());
        let worktree = Isolation::create_from(root, Some("topic")).unwrap();
        assert_eq!(worktree.base.unwrap(), git(&["rev-parse", "topic"]));
        assert_eq!(fs::read_to_string(Path::new(&worktree.directory).join("file")).unwrap(), "topic");
        assert_eq!(git(&["branch", "--show-current"]), "main");
        assert_eq!(git(&["status", "--porcelain"]), status);
        assert_eq!(fs::read_to_string(repo.join("file")).unwrap(), "local draft");
    }

    #[test]
    fn work_upgrade_git_isolation_transfers_new_files_and_rejects_conflicts() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(repo.join("project")).unwrap();
        let root = repo.to_str().unwrap();
        run_git(root, &["init"]).unwrap();
        run_git(root, &["config", "core.autocrlf", "false"]).unwrap();
        fs::write(repo.join("project/report.txt"), "original\n").unwrap();
        run_git(root, &["add", "."]).unwrap();
        run_git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.com",
                "commit",
                "--no-gpg-sign",
                "-m",
                "baseline",
            ],
        )
        .unwrap();
        let isolation = Isolation::create(repo.join("project").to_str().unwrap()).unwrap();
        let isolated = Path::new(&isolation.directory);
        fs::write(isolated.join("report.txt"), "prepared\n").unwrap();
        fs::write(isolated.join("new.txt"), "new\n").unwrap();
        fs::write(isolated.parent().unwrap().join("outside.txt"), "outside\n").unwrap();
        let preview = isolation.preview().unwrap();
        assert!(!preview.diff.as_ref().unwrap().contains("outside.txt"));
        fs::write(repo.join("project/report.txt"), "independent edit\n").unwrap();
        assert!(isolation.apply(&preview.revision, None).is_err());
        assert!(!repo.join("project/new.txt").exists());
        fs::write(repo.join("project/report.txt"), "original\n").unwrap();
        isolation.apply(&preview.revision, None).unwrap();
        assert_eq!(
            fs::read_to_string(repo.join("project/new.txt")).unwrap(),
            "new\n"
        );
        assert_eq!(
            fs::read_to_string(repo.join("project/report.txt")).unwrap(),
            "prepared\n"
        );
        assert!(!repo.join("outside.txt").exists());
    }
}
