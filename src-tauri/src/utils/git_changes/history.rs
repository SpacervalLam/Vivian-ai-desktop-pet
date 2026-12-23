//! Read-only commit and merge-base comparisons. Only resolved object IDs reach diff.
use super::*;

struct Range {
    from: Option<String>,
    to: String,
}

fn read_id(root: &str, args: &[&str]) -> Result<String, String> {
    let output = checked(git(root, args, 256)?)?;
    let id = String::from_utf8(output.bytes).map_err(|e| e.to_string())?;
    let id = id.trim();
    if output.truncated
        || !matches!(id.len(), 40 | 64)
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Git 未返回有效的提交编号".into());
    }
    Ok(id.to_string())
}

fn resolve(root: &str, name: &str) -> Result<String, String> {
    read_id(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{name}^{{commit}}"),
        ],
    )
}

impl Range {
    fn new(root: &str, scope: &str, target: &str) -> Result<Self, String> {
        let target = target.trim();
        match scope {
            "commit" => {
                if target != "HEAD"
                    && (!(4..=64).contains(&target.len())
                        || !target.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    return Err("请输入提交哈希或 HEAD".into());
                }
                let to = resolve(root, target)?;
                let parents = checked(git(
                    root,
                    &["rev-list", "--parents", "-n", "1", &to],
                    32768,
                )?)?;
                // Merge commits use the first parent. An initial commit compares to the empty tree.
                let from = String::from_utf8(parents.bytes)
                    .map_err(|e| e.to_string())?
                    .split_whitespace()
                    .nth(1)
                    .map(str::to_owned);
                Ok(Self { from, to })
            }
            "base" => {
                if target.is_empty() || target.starts_with('-') || target.len() > 1024 {
                    return Err("请选择基准分支".into());
                }
                let local = format!("refs/heads/{target}");
                checked(git(root, &["check-ref-format", &local], 256)?)
                    .map_err(|_| "基准分支名称无效")?;
                let base = resolve(root, &local)
                    .or_else(|_| resolve(root, &format!("refs/remotes/{target}")))?;
                let to = resolve(root, "HEAD")?;
                let from = Some(read_id(root, &["merge-base", &base, &to])?);
                Ok(Self { from, to })
            }
            _ => Err("Invalid historical scope".into()),
        }
    }

    fn run(&self, root: &str, paths: Option<&ChangedFile>) -> Result<GitOutput, String> {
        let mut args = vec![
            "diff-tree",
            "-r",
            "--root",
            "--no-commit-id",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-relative",
            "--find-renames",
        ];
        let limit = if paths.is_some() {
            args.extend([
                "--patch",
                "--unified=3",
                "--src-prefix=a/",
                "--dst-prefix=b/",
            ]);
            MAX_PATCH_BYTES
        } else {
            args.extend(["--name-status", "-z"]);
            2 * 1024 * 1024
        };
        if let Some(from) = &self.from {
            args.push(from);
        }
        args.extend([self.to.as_str(), "--"]);
        if let Some(file) = paths {
            args.push(&file.path);
            if let Some(source) = &file.original_path {
                args.push(source);
            }
        }
        checked(git(root, &args, limit)?)
    }

    fn files(&self, root: &str) -> Result<Vec<ChangedFile>, String> {
        let output = self.run(root, None)?;
        if output.truncated {
            return Err("Git 变更列表超过 2 MiB".into());
        }
        let text = String::from_utf8(output.bytes).map_err(|e| e.to_string())?;
        let mut fields = text.split_terminator('\0');
        let mut files = Vec::new();
        while let Some(status) = fields.next() {
            let kind = status.chars().next().ok_or("Missing change status")?;
            let original_path = if matches!(kind, 'R' | 'C') {
                Some(fields.next().ok_or("Missing rename source")?.to_owned())
            } else {
                None
            };
            let path = fields.next().ok_or("Missing file name")?.to_owned();
            files.push(ChangedFile {
                path,
                original_path,
                index_status: kind,
                worktree_status: ' ',
                untracked: false,
                conflict: false,
            });
        }
        Ok(files)
    }
}

pub fn changes(dir: &str, scope: &str, target: &str) -> Result<ChangesSnapshot, String> {
    let root = repository(dir)?.ok_or("当前目录不是 Git 仓库")?;
    let mut files = Range::new(&root, scope, target)?.files(&root)?;
    let truncated = files.len() > MAX_FILES;
    files.truncate(MAX_FILES);
    Ok(ChangesSnapshot {
        is_repo: true,
        root,
        files,
        truncated,
    })
}

pub fn diff(dir: &str, path: &str, scope: &str, target: &str) -> Result<FileDiff, String> {
    let root = repository(dir)?.ok_or("当前目录不是 Git 仓库")?;
    let range = Range::new(&root, scope, target)?;
    let file = range
        .files(&root)?
        .into_iter()
        .find(|file| file.path == path)
        .ok_or("所选文件不在此比较范围内")?;
    let output = range.run(&root, Some(&file))?;
    render_diff(output.bytes, output.truncated)
}
