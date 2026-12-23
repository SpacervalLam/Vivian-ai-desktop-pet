//! A caller selects an already reviewed file/hunk by number. Never execute patch
//! text from the webview. Recompute the patch and reject a stale selection.
use super::*;
use std::{collections::VecDeque, fs, sync::Mutex};

const STALE: &str = "文件或暂存区已有变化，请刷新差异并重新确认";
const MAX_BACKUP: u64 = 8 * 1024 * 1024;
// Undo can grow a near-limit file by a full hunk plus checkout CRLFs.
const MAX_AFTER: u64 = MAX_BACKUP + 2 * MAX_PATCH_BYTES as u64;
static OPERATIONS: Mutex<VecDeque<Backup>> = Mutex::new(VecDeque::new());

struct Backup {
    root: String,
    path: String,
    token: String,
    original: Vec<u8>,
    after: [u8; 32],
}

fn regular_file(root: &str, path: &str, limit: u64) -> Result<Vec<u8>, String> {
    let base = Path::new(root).canonicalize().map_err(|e| e.to_string())?;
    let file = base.join(path);
    let meta = fs::symlink_metadata(&file).map_err(|_| STALE)?;
    if !meta.is_file()
        || meta.permissions().readonly()
        || meta.len() > limit
        || !file.canonicalize().map_err(|_| STALE)?.starts_with(&base)
    {
        return Err("仅可撤销不超过 8 MiB 的可写普通文本文件".into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    fs::File::open(file)
        .map_err(|e| e.to_string())?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(STALE.into());
    }
    Ok(bytes)
}

fn after_digest(root: &str, path: &str) -> Result<[u8; 32], String> {
    Ok(Sha256::digest(regular_file(root, path, MAX_AFTER)?).into())
}

fn selected_patch(patch: &str, hunk: Option<usize>) -> Result<String, String> {
    if patch
        .lines()
        .filter(|l| l.starts_with("diff --git "))
        .count()
        != 1
        || patch.lines().any(|l| {
            l.starts_with("old mode ")
                || l.starts_with("new mode ")
                || (l.starts_with("index ")
                    || l.starts_with("new file mode ")
                    || l.starts_with("deleted file mode "))
                    && (l.ends_with(" 160000") || l.ends_with(" 120000"))
        })
    {
        return Err("仅支持单个普通文件的文本变更".into());
    }
    let Some(index) = hunk else {
        return Ok(patch.to_owned());
    };
    let starts: Vec<_> = patch.match_indices("\n@@ -").map(|(i, _)| i + 1).collect();
    let start = *starts.get(index).ok_or("该改动块已不存在")?;
    let end = starts.get(index + 1).copied().unwrap_or(patch.len());
    let header = &patch[..starts[0]];
    if header.contains("\nnew file mode ") || header.contains("\ndeleted file mode ") {
        return Err("新建或删除的文件请按整文件处理".into());
    }
    Ok(format!("{}{}", header, &patch[start..end]))
}

fn apply_patch(root: &str, action: &str, patch: &str, check: bool) -> Result<(), String> {
    let mut args = vec!["apply", "--whitespace=nowarn"];
    if check {
        args.push("--check");
    }
    if action != "discard" {
        args.push("--cached");
    }
    if action != "stage" {
        args.push("--reverse");
    }
    args.push("-");
    checked(git_input(
        root,
        &args,
        4096,
        Some(patch.as_bytes().to_owned()),
    )?)?;
    Ok(())
}

fn restore(
    queue: &mut VecDeque<Backup>,
    root: &str,
    path: &str,
    token: &str,
) -> Result<(), String> {
    let index = queue
        .iter()
        .position(|entry| entry.root == root && entry.path == path && entry.token == token)
        .ok_or("此撤销记录已过期")?;
    let backup = &queue[index];
    let target = Path::new(root).join(path);
    if after_digest(root, path)? != backup.after {
        return Err(STALE.into());
    }
    let mut temp = tempfile::NamedTempFile::new_in(target.parent().ok_or(STALE)?)
        .map_err(|e| e.to_string())?;
    temp.write_all(&backup.original)
        .map_err(|e| e.to_string())?;
    let permissions = fs::metadata(&target).map_err(|_| STALE)?.permissions();
    temp.as_file()
        .set_permissions(permissions)
        .map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    if after_digest(root, path)? != backup.after {
        return Err(STALE.into());
    }
    temp.persist(&target).map_err(|e| e.error.to_string())?;
    queue.remove(index);
    Ok(())
}

/// Only a confirmed discard returns a restore receipt. Staging never modifies the worktree.
pub fn apply(
    dir: &str,
    path: &str,
    scope: &str,
    action: &str,
    revision: &str,
    hunk: Option<usize>,
    confirmed: bool,
) -> Result<Option<String>, String> {
    let mut queue = OPERATIONS.lock().map_err(|_| "Git 操作不可用")?;
    if action == "restore" && scope == "unstaged" && hunk.is_none() {
        let root = repository(dir)?.ok_or(STALE)?;
        restore(&mut queue, &root, path, revision)?;
        return Ok(None);
    }
    if !matches!(
        (scope, action),
        ("unstaged", "stage" | "discard") | ("staged", "unstage")
    ) {
        return Err("此审查范围不支持该操作".into());
    }
    let snapshot = changes(dir, scope)?;
    let file = snapshot
        .files
        .iter()
        .find(|f| f.path == path)
        .ok_or(STALE)?;
    if file.conflict || file.original_path.is_some() {
        return Err("请先在 Git 中处理冲突或重命名".into());
    }
    let root = &snapshot.root;
    let backup = if action == "discard" {
        if !confirmed || file.worktree_status != 'M' || file.untracked {
            return Err("撤销仅适用于已确认的未暂存文本修改".into());
        }
        Some(regular_file(root, path, MAX_BACKUP)?)
    } else {
        None
    };
    let current = diff(root, path, scope).map_err(|_| STALE)?;
    if current.revision != revision {
        return Err(STALE.into());
    }
    if current.truncated || current.binary || current.patch.is_empty() {
        return Err("缺少可安全应用的完整文本差异".into());
    }
    let patch = selected_patch(&current.patch, hunk)?;
    if file.untracked {
        if action != "stage" || hunk.is_some() {
            return Err("未跟踪文件仅可整文件暂存".into());
        }
        // Let Git respect autocrlf, filters and the executable bit for new files.
        if diff(root, path, scope).map_err(|_| STALE)?.revision != revision {
            return Err(STALE.into());
        }
        checked(git(root, &["add", "--", path], 4096)?)?;
        return Ok(None);
    }
    apply_patch(root, action, &patch, true)?;
    if diff(root, path, scope).map_err(|_| STALE)?.revision != revision {
        return Err(STALE.into());
    }
    if let Some(original) = &backup {
        if regular_file(root, path, MAX_BACKUP)? != *original {
            return Err(STALE.into());
        }
    }
    apply_patch(root, action, &patch, false)?;
    if let Some(original) = backup {
        let after = after_digest(root, path)?;
        let token = uuid::Uuid::new_v4().to_string();
        if queue.len() >= 4 {
            queue.pop_front();
        }
        queue.push_back(Backup {
            root: root.clone(),
            path: path.to_string(),
            token: token.clone(),
            original,
            after,
        });
        return Ok(Some(token));
    }
    Ok(None)
}
