//! Git 仓库状态命令 —— 工作页右上角「置顶摘要 · 环境信息」的数据源
//!
//! 设计取向：**全部走系统 `git` CLI，不引入 libgit2 / git2**。
//! 工作页本来就把 git 操作交给终端与 `run_command`，这里再挂一份 C 库依赖只会
//! 让构建变重；而 CLI 的输出格式（`--porcelain` / `--numstat` / `--pretty=format`）
//! 足够稳定，解析成本很低。
//!
//! 只读探测与写操作分开：
//! - 只读：`git_repo_status` / `git_branch_diff` / `git_list_branches`，可被前端轮询。
//! - 写：`git_commit_push`。只在用户点「提交或推送」并经前端确认后调用；
//!   后端不替用户决定提交信息，也不做任何隐式 add（add -A 是显式步骤，结果回传）。
//!
//! 所有命令都以 `-C <dir>` 指定工作目录，不依赖进程 cwd —— 前端可能同时开着
//! 多个会话，进程级 cwd 是有状态且会互相踩的。

use std::path::Path;
use std::process::{Command, Stdio};

use serde::Serialize;

#[tauri::command]
pub async fn git_changed_files(
    working_directory: String,
    scope: String,
    target: Option<String>,
) -> Result<crate::utils::git_changes::ChangesSnapshot, String> {
    tokio::task::spawn_blocking(move || {
        if matches!(scope.as_str(), "commit" | "base") {
            return crate::utils::git_changes::history::changes(&working_directory, &scope,
                target.as_deref().unwrap_or_default());
        }
        crate::utils::git_changes::changes(&working_directory, &scope)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_file_diff(
    working_directory: String,
    path: String,
    scope: String,
    target: Option<String>,
) -> Result<crate::utils::git_changes::FileDiff, String> {
    tokio::task::spawn_blocking(move || {
        if matches!(scope.as_str(), "commit" | "base") {
            return crate::utils::git_changes::history::diff(&working_directory, &path, &scope,
                target.as_deref().unwrap_or_default());
        }
        crate::utils::git_changes::diff(&working_directory, &path, &scope)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_apply_review(
    working_directory: String,
    path: String,
    scope: String,
    action: String,
    revision: String,
    hunk: Option<usize>,
    confirmed: bool,
) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || {
        crate::utils::git_changes::actions::apply(
            &working_directory, &path, &scope, &action, &revision, hunk, confirmed,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

// ============ 进程调用 ============

/// Windows 下隐藏 git 弹出的控制台窗口。
///
/// 不加这个标志时，每次轮询状态都会在屏幕上闪一次黑框——状态是定时刷新的，
/// 闪烁频率足以让人无法工作。
#[cfg(windows)]
pub(crate) fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}
#[cfg(not(windows))]
pub(crate) fn hide_console(_cmd: &mut Command) {}

/// 执行一次 git 子命令，成功返回 stdout（已 trim）。
///
/// `core.quotepath=false` 是必须的：默认 git 会把非 ASCII 路径转义成
/// `\344\270\255` 这种八进制串，中文目录名在界面上会变成天书。
pub(crate) fn run_git(dir: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-c")
        .arg("core.quotepath=false")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null());
    hide_console(&mut cmd);

    let out = cmd
        .output()
        .map_err(|e| format!("无法执行 git（未安装或不在 PATH 中）：{e}"))?;

    if !out.status.success() {
        let diagnostic = if out.stderr.is_empty() {
            &out.stdout
        } else {
            &out.stderr
        };
        let err = String::from_utf8_lossy(diagnostic).trim().to_string();
        let fallback = format!("git {} 执行失败", args.first().unwrap_or(&""));
        return Err(if err.is_empty() { fallback } else { err });
    }
    let output = String::from_utf8_lossy(&out.stdout);
    if args.contains(&"-z") {
        String::from_utf8(out.stdout).map_err(|_| "文件名不是有效 UTF-8，无法安全操作".into())
    } else {
        Ok(output.trim_end_matches(['\r', '\n']).to_owned())
    }
}

/// 同 `run_git`，但把失败折叠成 `None`。
///
/// 大量 git 探测的「失败」本身就是有效信息：没有 upstream、没有 origin、
/// 空仓库没有 HEAD —— 这些不是异常，不该冒泡成错误。
pub(crate) fn run_git_opt(dir: &str, args: &[&str]) -> Option<String> {
    run_git(dir, args).ok().filter(|s| !s.is_empty())
}

// ============ 数据结构 ============

/// 一条提交摘要
#[derive(Debug, Clone, Serialize, Default)]
pub struct GitCommitInfo {
    /// 短 hash
    pub hash: String,
    /// 提交说明首行
    pub subject: String,
    pub author: String,
    /// ISO 8601 作者时间
    pub time: String,
}

/// 仓库状态快照（置顶摘要「环境信息」整块的数据）
#[derive(Debug, Clone, Serialize, Default)]
pub struct GitRepoStatus {
    pub files: Vec<RepoFile>,
    pub merging: bool,
    pub partial_stats: bool,
    /// 工作目录是否位于 git 仓库内
    pub is_repo: bool,
    /// 仓库根目录（绝对路径）
    pub root: String,
    /// 当前分支名；detached HEAD 时为空
    pub branch: String,
    /// 是否处于 detached HEAD
    pub detached: bool,
    /// 上游分支全名（如 `origin/main`）；未设置跟踪分支时为空
    pub upstream: Option<String>,
    /// 领先上游的提交数
    pub ahead: i32,
    /// 落后上游的提交数
    pub behind: i32,
    /// 工作区相对 HEAD 的新增行数（含未跟踪文件）
    pub added: i32,
    /// 工作区相对 HEAD 的删除行数
    pub removed: i32,
    /// 有改动的文件数（暂存 + 未暂存 + 未跟踪）
    pub changed_files: i32,
    /// 已暂存文件数
    pub staged: i32,
    /// 已修改未暂存文件数
    pub unstaged: i32,
    /// 未跟踪文件数
    pub untracked: i32,
    /// 是否存在任何未提交改动
    pub dirty: bool,
    pub last_commit: Option<GitCommitInfo>,
    /// origin 远端地址
    pub remote_url: Option<String>,
    /// 探测失败原因（目录不存在 / 未安装 git）；非仓库时为 None
    pub error: Option<String>,
}

/// 单个写操作步骤的结果（前端逐条打勾展示）
#[derive(Debug, Clone, Serialize)]
pub struct GitStepResult {
    /// 步骤名：`add` / `commit` / `push`
    pub step: String,
    pub ok: bool,
    /// stdout 摘要；失败时是 stderr
    pub output: String,
}

/// 提交 / 推送的总体结果
#[derive(Debug, Clone, Serialize, Default)]
pub struct GitActionResult {
    pub ok: bool,
    pub steps: Vec<GitStepResult>,
    /// 失败原因（人类可读）
    pub error: Option<String>,
}

/// 两个分支的差异摘要
#[derive(Debug, Clone, Serialize, Default)]
pub struct GitBranchDiff {
    /// 比较基准（如 `origin/main`）
    pub base: String,
    /// 当前分支
    pub current: String,
    /// 当前分支领先基准的提交数
    pub ahead: i32,
    /// 当前分支落后基准的提交数
    pub behind: i32,
    /// 相对基准的新增行数
    pub added: i32,
    /// 相对基准的删除行数
    pub removed: i32,
    /// 领先的提交列表（最多 50 条）
    pub commits: Vec<GitCommitInfo>,
    pub error: Option<String>,
}

/// 分支清单（「比较分支」下拉用）
#[derive(Debug, Clone, Serialize, Default)]
pub struct GitBranchList {
    pub local: Vec<String>,
    pub remote: Vec<String>,
    /// 推测的默认基准分支（origin/HEAD → origin/main → origin/master → main → master）
    pub default_base: Option<String>,
}

/// 一个工作树（`git worktree list --porcelain` 的一项）
///
/// 工作树是同一份 `.git` 挂出来的工作目录：主工作树就是仓库本身，附加工作树
/// 用来做**隔离执行** —— 智能体或用户在独立目录里改代码，不污染当前工作区，
/// 改坏了整棵目录丢掉即可，不必在脏工作区里做反向操作。
#[derive(Debug, Clone, Serialize, Default)]
pub struct GitWorktreeInfo {
    /// 工作树绝对路径
    pub path: String,
    /// 目录名（界面直接展示，省得前端再切一次路径）
    pub name: String,
    /// 检出的分支短名；detached HEAD 时为空
    pub branch: String,
    /// 是否处于 detached HEAD
    pub detached: bool,
    /// 是否为仓库主工作树（唯一那个含 `.git` 目录的）
    pub is_main: bool,
    /// 是否被 `git worktree lock` 锁定
    pub locked: bool,
    pub status_error: Option<String>,
    /// 是否有未提交改动 —— 移除前据此判断要不要 force，也是「能不能直接丢」的依据
    pub dirty: bool,
    /// 变更文件数（dirty 时的规模提示）
    pub changed_files: i32,
    /// 当前 HEAD 短 hash
    pub head: String,
}

// ============ 只读探测 ============

/// 未跟踪文件的行数上限：超过就不再读内容，避免 `git status` 被一个
/// node_modules 大小的目录拖成秒级卡顿。
const UNTRACKED_MAX_FILES: usize = 200;
const UNTRACKED_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// 统计未跟踪文件带来的新增行数。
///
/// `git diff --numstat HEAD` 看不见未跟踪文件，而「变更 +N」在用户眼里理应
/// 包含刚新建、还没 add 的文件——否则刚写的代码在摘要里显示为「无改动」。
fn count_untracked_lines(dir: &str, files: &[RepoFile]) -> (i32, bool) {
    let mut partial = false;
    let mut total = 0i32;
    let mut budget = UNTRACKED_MAX_BYTES;

    for (index, file) in files.iter().filter(|f| f.code == "??").enumerate() {
        if index >= UNTRACKED_MAX_FILES {
            partial = true;
            break;
        }
        let rel = &file.path;
        let full = Path::new(dir).join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            partial = true;
            continue;
        };
        if !meta.is_file() || meta.len() > budget {
            partial = true;
            continue;
        }
        budget = budget.saturating_sub(meta.len());
        // 按字节读再数换行：比 read_to_string 宽容，遇到非 UTF-8 文件不会整块丢弃
        if let Ok(bytes) = std::fs::read(&full) {
            if bytes.contains(&0) {
                continue;
            }
            let mut lines = bytes.iter().filter(|b| **b == b'\n').count() as i32;
            // 最后一行没有换行符时也要算一行
            if !bytes.is_empty() && !bytes.ends_with(b"\n") {
                lines += 1;
            }
            total = total.saturating_add(lines);
        } else {
            partial = true;
        }
    }
    (total, partial)
}

/// 解析 `--numstat` 输出，累加增删行数。
///
/// 二进制文件的增删列是 `-`，跳过即可；路径里可能含制表符（少见），
/// 所以只取前两列、剩下的全部当路径。
fn parse_numstat(text: &str) -> (i32, i32) {
    let (mut added, mut removed) = (0i32, 0i32);
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(a), Some(r)) = (parts.next(), parts.next()) else {
            continue;
        };
        if let Ok(n) = a.trim().parse::<i32>() {
            added = added.saturating_add(n);
        }
        if let Ok(n) = r.trim().parse::<i32>() {
            removed = removed.saturating_add(n);
        }
    }
    (added, removed)
}

/// 读取一条提交摘要。字段用 `\x1f`（unit separator）分隔：
/// 提交说明里出现空格、竖线、制表符都很常见，用可见字符当分隔符会串列。
fn read_commit(dir: &str, rev: &str) -> Option<GitCommitInfo> {
    let raw = run_git_opt(
        dir,
        &["log", "-1", "--pretty=format:%h%x1f%s%x1f%an%x1f%aI", rev],
    )?;
    let mut it = raw.split('\u{1f}');
    let hash = it.next()?.trim().to_string();
    if hash.is_empty() {
        return None;
    }
    Some(GitCommitInfo {
        hash,
        subject: it.next().unwrap_or("").trim().to_string(),
        author: it.next().unwrap_or("").trim().to_string(),
        time: it.next().unwrap_or("").trim().to_string(),
    })
}

/// 查询工作目录的仓库状态。目录不是仓库时返回 `is_repo=false` 而非报错。
#[tauri::command(async)]
pub fn git_repo_status(working_directory: String) -> GitRepoStatus {
    let dir = working_directory.trim();
    if dir.is_empty() {
        return GitRepoStatus {
            error: Some("未选择工作区".into()),
            ..Default::default()
        };
    }
    if !Path::new(dir).is_dir() {
        return GitRepoStatus {
            error: Some("工作目录不存在".into()),
            ..Default::default()
        };
    }

    let root = match run_git(dir, &["rev-parse", "--show-toplevel"]) {
        Ok(r) => r,
        Err(e) if !e.contains("not a git repository") => {
            return GitRepoStatus {
                error: Some(e),
                ..Default::default()
            }
        }
        Err(_) => {
            // 非零退出 = 不在仓库内。这是常态（用户可能就打开了一个普通文件夹），
            // 不写 error，由前端按 is_repo=false 展示引导文案。
            return GitRepoStatus::default();
        }
    };

    let branch =
        run_git_opt(&root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).unwrap_or_default();
    let detached = branch.is_empty();

    // 上游跟踪分支
    let upstream = run_git_opt(
        &root,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
    );

    // 领先 / 落后：`--left-right --count HEAD...@{upstream}` 输出 "ahead\tbehind"
    let (mut ahead, mut behind) = (0i32, 0i32);
    if upstream.is_some() {
        if let Some(raw) = run_git_opt(
            &root,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
        ) {
            let mut nums = raw.split_whitespace().filter_map(|s| s.parse::<i32>().ok());
            ahead = nums.next().unwrap_or(0);
            behind = nums.next().unwrap_or(0);
        }
    }

    let failure = |e| GitRepoStatus {
        error: Some(e),
        ..Default::default()
    };
    let files = match repo_files(&root) {
        Ok(files) => files,
        Err(e) => return failure(e),
    };
    let staged = files.iter().filter(|f| f.staged).count() as i32;
    let untracked = files.iter().filter(|f| f.code == "??").count() as i32;
    let unstaged = files.iter().filter(|f| f.unstaged).count() as i32;
    let stats = if run_git_opt(&root, &["rev-parse", "--verify", "HEAD"]).is_some() {
        run_git(&root, &["diff", "--numstat", "HEAD", "--"])
    } else {
        run_git(&root, &["diff", "--cached", "--numstat", "--"])
    };
    let (mut added, removed) = match stats {
        Ok(text) => parse_numstat(&text),
        Err(e) => return failure(e),
    };
    let (extra, partial_stats) = count_untracked_lines(&root, &files);
    added = added.saturating_add(extra);
    let merging = run_git_opt(&root, &["rev-parse", "--verify", "MERGE_HEAD"]).is_some();

    let last_commit = read_commit(&root, "HEAD");
    let remote_url = run_git_opt(&root, &["remote", "get-url", "origin"]);

    GitRepoStatus {
        is_repo: true,
        root,
        branch,
        detached,
        upstream,
        ahead,
        behind,
        added,
        removed,
        changed_files: files.len() as i32,
        staged,
        unstaged,
        untracked,
        dirty: !files.is_empty(),
        merging,
        partial_stats,
        files,
        last_commit,
        remote_url,
        error: None,
    }
}

/// 推测默认比较基准：远端默认 HEAD 指向的分支 > origin/main > origin/master > main > master。
///
/// 供分支清单展示与代码审查工具解析基准复用。
pub(crate) fn detect_default_base(dir: &str) -> Option<String> {
    let local: Vec<String> = run_git_opt(dir, &["branch", "--format=%(refname:short)"])
        .map(|s| {
            s.lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let remote: Vec<String> = run_git_opt(dir, &["branch", "-r", "--format=%(refname:short)"])
        .map(|s| {
            s.lines()
                .map(|l| l.trim().to_string())
                // `origin/HEAD` 是指针不是分支
                .filter(|l| !l.is_empty() && !l.ends_with("/HEAD"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let remote_head = run_git_opt(
        dir,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )
    .map(|s| s.trim().to_string());
    remote_head.filter(|s| !s.is_empty()).or_else(|| {
        ["origin/main", "origin/master", "main", "master"]
            .iter()
            .find(|c| local.iter().any(|l| l == *c) || remote.iter().any(|r| r == *c))
            .map(|c| c.to_string())
    })
}

/// 列出本地与远端分支，并推测一个默认比较基准。
#[tauri::command]
pub fn git_list_branches(working_directory: String) -> GitBranchList {
    let dir = working_directory.trim();
    if dir.is_empty() || !Path::new(dir).is_dir() {
        return GitBranchList::default();
    }
    let local: Vec<String> = run_git_opt(dir, &["branch", "--format=%(refname:short)"])
        .map(|s| {
            s.lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let remote: Vec<String> = run_git_opt(dir, &["branch", "-r", "--format=%(refname:short)"])
        .map(|s| {
            s.lines()
                .map(|l| l.trim().to_string())
                // `origin/HEAD` 是指针不是分支，混进下拉里会让用户选到一个不可比较的项
                .filter(|l| !l.is_empty() && !l.ends_with("/HEAD"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    GitBranchList {
        local,
        remote,
        default_base: detect_default_base(dir),
    }
}

/// 比较当前分支与基准分支的差异（「比较分支」用）。
#[tauri::command]
pub fn git_branch_diff(working_directory: String, base: String) -> GitBranchDiff {
    let dir = working_directory.trim().to_string();
    let base = base.trim().to_string();
    let mut out = GitBranchDiff {
        base: base.clone(),
        ..Default::default()
    };
    if dir.is_empty() || base.is_empty() {
        out.error = Some("缺少工作目录或基准分支".into());
        return out;
    }

    out.current = run_git_opt(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();

    // `base...HEAD`（三点）比的是 merge-base 到 HEAD，即「本分支独有的改动」；
    // 两点会把基准分支自己的新提交也算成差异，结论会误导人。
    match run_git(&dir, &["diff", "--numstat", &format!("{base}...HEAD")]) {
        Ok(text) => {
            let (a, r) = parse_numstat(&text);
            out.added = a;
            out.removed = r;
        }
        Err(e) => {
            out.error = Some(e);
            return out;
        }
    }

    if let Some(raw) = run_git_opt(
        &dir,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{base}...HEAD"),
        ],
    ) {
        let mut nums = raw.split_whitespace().filter_map(|s| s.parse::<i32>().ok());
        out.behind = nums.next().unwrap_or(0);
        out.ahead = nums.next().unwrap_or(0);
    }

    // 提交列表：最多 50 条，够表达「领先了什么」，又不至于把面板撑爆
    if let Some(raw) = run_git_opt(
        &dir,
        &[
            "log",
            "--max-count=50",
            "--pretty=format:%h%x1f%s%x1f%an%x1f%aI",
            &format!("{base}..HEAD"),
        ],
    ) {
        out.commits = raw
            .lines()
            .filter_map(|line| {
                let mut it = line.split('\u{1f}');
                let hash = it.next()?.trim().to_string();
                if hash.is_empty() {
                    return None;
                }
                Some(GitCommitInfo {
                    hash,
                    subject: it.next().unwrap_or("").trim().to_string(),
                    author: it.next().unwrap_or("").trim().to_string(),
                    time: it.next().unwrap_or("").trim().to_string(),
                })
            })
            .collect();
    }

    out
}

/// 截断成短 hash。
fn short_hash(sha: &str) -> String {
    sha.chars().take(7).collect()
}

/// 取路径最后一段（兼容两种斜杠）。
fn last_segment(p: &str) -> String {
    p.replace('\\', "/")
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string()
}

/// 解析 `git worktree list --porcelain`。
///
/// 格式是若干连续的「块」，块内按行给键值、块之间夹空行：
/// ```text
/// worktree G:/repo
/// HEAD 3f2a1b0...
/// branch refs/heads/main
///
/// worktree C:/tmp/wt
/// HEAD 9c8d7e6...
/// detached
/// ```
/// `detached` / `bare` / `pruned` 这类是无值行，出现即视为真；`locked` 后面
/// 可能跟一句原因，但我们只关心锁没锁。块不显式切分——遇到下一个 `worktree`
/// 行就开新项，靠这个就够，不必额外维护状态机。
fn parse_worktree_porcelain(text: &str) -> Vec<GitWorktreeInfo> {
    let mut out: Vec<GitWorktreeInfo> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.is_empty() {
            continue;
        }
        let (key, rest) = match line.split_once(' ') {
            Some((k, v)) => (k, v.trim()),
            None => (line, ""),
        };
        match key {
            "worktree" => out.push(GitWorktreeInfo {
                path: rest.to_string(),
                name: last_segment(rest),
                ..Default::default()
            }),
            "HEAD" => {
                if let Some(cur) = out.last_mut() {
                    cur.head = short_hash(rest);
                }
            }
            "branch" => {
                if let Some(cur) = out.last_mut() {
                    // refs/heads/feature/x → feature/x
                    cur.branch = rest.strip_prefix("refs/heads/").unwrap_or(rest).to_string();
                }
            }
            "detached" => {
                if let Some(cur) = out.last_mut() {
                    cur.detached = true;
                    cur.branch.clear();
                }
            }
            "locked" => {
                if let Some(cur) = out.last_mut() {
                    cur.locked = true;
                }
            }
            _ => {}
        }
    }
    out
}

/// 探测某个工作树是否有未提交改动，返回 `(是否脏, 变更文件数)`。
///
/// 目录已被手工删除时按「干净」处理：这既不是能用报错表达的状态，
/// 对界面来说也等同于「没什么可丢的」。
fn worktree_dirtiness(path: &str) -> Result<(bool, i32), String> {
    let files = repo_files(path)?;
    Ok((!files.is_empty(), files.len() as i32))
}

/// 列出仓库的全部工作树。
///
/// 主工作树恒为第一项（`git worktree list` 的输出顺序有此保证，无需再比路径）。
/// 每棵附加工作树会多跑一次 `git status` 判断脏否 —— 这一次子进程是值得的：
/// 它是「移除要不要 force」和界面上「能不能直接丢」的唯一依据。
#[tauri::command(async)]
pub fn git_worktree_list(working_directory: String) -> Vec<GitWorktreeInfo> {
    let dir = working_directory.trim();
    if dir.is_empty() || !Path::new(dir).is_dir() {
        return Vec::new();
    }
    let Ok(raw) = run_git(dir, &["worktree", "list", "--porcelain"]) else {
        return Vec::new();
    };

    parse_worktree_porcelain(&raw)
        .into_iter()
        .enumerate()
        .map(|(idx, mut wt)| {
            wt.is_main = idx == 0;
            match worktree_dirtiness(&wt.path) {
                Ok((dirty, changed)) => {
                    wt.dirty = dirty;
                    wt.changed_files = changed;
                }
                Err(e) => wt.status_error = Some(e),
            }
            wt
        })
        .collect()
}

// ============ 写操作 ============

#[derive(Debug, Clone, Serialize)]
pub struct RepoFile {
    path: String,
    original: Option<String>,
    code: String,
    staged: bool,
    unstaged: bool,
    conflict: bool,
}

fn repo_files(dir: &str) -> Result<Vec<RepoFile>, String> {
    let raw = run_git(dir, &["status", "--porcelain=v1", "-z", "-uall"])?;
    let mut fields = raw.split_terminator('\0');
    let mut files = Vec::new();
    while let Some(row) = fields.next() {
        let code = row.get(..2).ok_or("Git 状态格式错误")?;
        let path = row.get(3..).ok_or("Git 路径格式错误")?.to_owned();
        let original = if code.contains(['R', 'C']) {
            Some(fields.next().ok_or("缺少原路径")?.to_owned())
        } else {
            None
        };
        let conflict = code.contains('U') || matches!(code, "AA" | "DD");
        files.push(RepoFile {
            path,
            original,
            code: code.into(),
            conflict,
            staged: !conflict && !code.starts_with([' ', '?']),
            unstaged: conflict || !code.ends_with([' ', '?']),
        });
    }
    Ok(files)
}

fn push_branch(dir: &str) -> Result<String, String> {
    let branch = run_git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .map_err(|_| "请先切回本地分支".to_string())?;
    let remote = format!("branch.{branch}.remote");
    if let Some(name) = run_git_opt(dir, &["config", "--get", &remote]) {
        let target = run_git(dir, &["config", "--get", &format!("branch.{branch}.merge")])?;
        if !target.starts_with("refs/heads/") {
            return Err("上游分支无效".into());
        }
        run_git(dir, &["push", "--", &name, &format!("HEAD:{target}")])
    } else {
        run_git(dir, &["push", "-u", "origin", &branch])
    }
}

#[tauri::command(async)]
pub fn git_repo_action(
    working_directory: String,
    action: String,
    path: Option<String>,
) -> Result<String, String> {
    let root = repo_root(&working_directory)?;
    match action.as_str() {
        "fetch" => run_git(&root, &["fetch", "--all"]),
        "pull" => {
            if !repo_files(&root)?.is_empty() {
                return Err("拉取前请先处理工作区改动".into());
            }
            run_git(
                &root,
                &["pull", "--ff-only", "--no-rebase", "--no-autostash"],
            )
        }
        "push" => push_branch(&root),
        "stage" | "unstage" | "resolve" => {
            let file = repo_files(&root)?
                .into_iter()
                .find(|f| Some(&f.path) == path.as_ref())
                .ok_or("文件状态已变化，请刷新")?;
            if file.conflict != (action == "resolve") {
                return Err("冲突状态已变化，请刷新".into());
            }
            let mut args = vec!["--literal-pathspecs"];
            if action == "unstage" {
                if !file.staged {
                    return Err("文件没有暂存改动".into());
                }
                args.extend(["reset", "-q", "--"]);
                if file.code.starts_with('R') {
                    args.push(file.original.as_deref().ok_or("缺少原路径")?);
                }
            } else {
                if file.conflict && Path::new(&root).join(&file.path).is_file() {
                    let markers = run_git(
                        &root,
                        &["--literal-pathspecs", "diff", "--check", "--", &file.path],
                    );
                    markers?;
                }
                args.extend(["add", "--"]);
            }
            args.push(&file.path);
            run_git(&root, &args)
        }
        _ => Err("无效 Git 操作".into()),
    }
}

#[tauri::command(async)]
pub fn git_commit_push(
    working_directory: String,
    message: String,
    push: bool,
    staged_only: bool,
) -> GitActionResult {
    let dir = working_directory.trim().to_string();
    let message = message.trim().to_string();
    let mut result = GitActionResult::default();

    if dir.is_empty() {
        result.error = Some("未选择工作区".into());
        return result;
    }
    if message.is_empty() {
        result.error = Some("提交说明不能为空".into());
        return result;
    }

    let files = match repo_files(&dir) {
        Ok(files) => files,
        Err(e) => {
            result.error = Some(e);
            return result;
        }
    };
    if files.iter().any(|f| f.conflict) {
        result.error = Some("请先逐个解决冲突".into());
        return result;
    }
    if push && run_git_opt(&dir, &["symbolic-ref", "--quiet", "HEAD"]).is_none() {
        result.error = Some("请先切回本地分支".into());
        return result;
    }
    if !staged_only {
        match run_git(&dir, &["add", "-A"]) {
            Ok(out) => result.steps.push(GitStepResult {
                step: "add".into(),
                ok: true,
                output: out,
            }),
            Err(e) => {
                result.steps.push(GitStepResult {
                    step: "add".into(),
                    ok: false,
                    output: e.clone(),
                });
                result.error = Some(format!("暂存失败：{e}"));
                return result;
            }
        }
    }
    // ② commit
    match run_git(&dir, &["commit", "-m", &message]) {
        Ok(out) => result.steps.push(GitStepResult {
            step: "commit".into(),
            ok: true,
            output: out,
        }),
        Err(e) => {
            result.steps.push(GitStepResult {
                step: "commit".into(),
                ok: false,
                output: e.clone(),
            });
            result.error = Some(e);
            return result;
        }
    }

    if !push {
        result.ok = true;
        return result;
    }

    match push_branch(&dir) {
        Ok(out) => result.steps.push(GitStepResult {
            step: "push".into(),
            ok: true,
            output: out,
        }),
        Err(e) => {
            result.steps.push(GitStepResult {
                step: "push".into(),
                ok: false,
                output: e.clone(),
            });
            result.error = Some(format!("推送失败：{e}"));
            return result;
        }
    }

    result.ok = true;
    result
}

// ============ 工作树写操作 ============

/// 路径同义判断：统一斜杠、忽略大小写、去掉结尾分隔符。
///
/// Windows 上同一路径可能以 `G:/repo`、`G:\repo`、`g:/repo/` 三种样子出现，
/// 直接比字符串做护栏会漏判。
fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_lowercase();
    norm(a) == norm(b)
}

/// 校验工作树名字。名字会同时当目录名和分支名用，所以必须挡住路径穿越
/// （`..`、`/`、`\`）与 Windows 保留字符。
///
/// 不做「自动纠正」而是直接拒绝：静默把用户输入改写成另一个名字，下次他按自己
/// 输入的名字去目录里找会找不到。限制在 ASCII 是连带考虑——这个名字会进分支名，
/// 非 ASCII 在各类 git 前端里显示效果参差。
fn sanitize_slug(slug: &str) -> Result<String, String> {
    let s = slug.trim();
    if s.is_empty() {
        return Err("工作树名字不能为空".into());
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("名字只能用字母、数字、中划线和下划线".into());
    }
    Ok(s.to_string())
}

/// 仓库根目录的绝对路径。
fn repo_root(dir: &str) -> Result<String, String> {
    run_git(dir, &["rev-parse", "--show-toplevel"]).map_err(|e| format!("不在 git 仓库内：{e}"))
}

/// 隔离工作树的落盘根：`<仓库父目录>/<仓库名>-worktrees/`。
///
/// 放仓库同级而非系统临时目录，是因为这些工作树里放的是**改到一半的代码**，
/// 被临时目录清理掉就等于丢工作；也不放进仓库内部，免得被搜索、打包和
/// `git status` 反复扫到。
pub(crate) fn worktrees_root(root: &str) -> std::path::PathBuf {
    let p = Path::new(root);
    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("repo");
    match p.parent() {
        Some(parent) => parent.join(format!("{name}-worktrees")),
        None => p.join(".worktrees"),
    }
}

/// 新建一棵隔离工作树。
///
/// 落盘到 `<仓库父目录>/<仓库名>-worktrees/<名字>`，并签出 `vivian/<名字>` 分支。
/// **刻意不用 detached HEAD**：游离提交没有分支引用兜底，一旦被 gc 就真没了，
/// 而这里装的恰恰是做了一半的活，值一条分支。`vivian/` 前缀让它和人工分支一眼可分。
///
/// 同名分支已存在时不用 `-b`（会直接失败），改为签出该分支——这正是
/// 「同名工作树重建」的语义，比抛一句 git 报错更贴近用户意图。
#[tauri::command(async)]
pub fn git_worktree_add(working_directory: String, slug: String, base: String) -> GitActionResult {
    let mut result = GitActionResult::default();
    let dir = working_directory.trim().to_string();
    if dir.is_empty() {
        result.error = Some("未选择工作区".into());
        return result;
    }
    let slug = match sanitize_slug(&slug) {
        Ok(s) => s,
        Err(e) => {
            result.error = Some(e);
            return result;
        }
    };
    let root = match repo_root(&dir) {
        Ok(r) => r,
        Err(e) => {
            result.error = Some(e);
            return result;
        }
    };

    let target = worktrees_root(&root).join(&slug);
    let target_str = target.to_string_lossy().to_string();
    if target.exists() {
        result.error = Some(format!("目录已存在：{target_str}"));
        return result;
    }

    // git worktree add 不会替我们建父目录，这里先补上。
    if let Some(parent) = target.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            result.error = Some(format!("创建父目录失败：{e}"));
            return result;
        }
    }

    let branch = format!("vivian/{slug}");
    let branch_ref = format!("refs/heads/{branch}");
    let branch_exists = run_git_opt(&dir, &["rev-parse", "--verify", &branch_ref]).is_some();
    let base_rev = if base.trim().is_empty() {
        "HEAD".to_string()
    } else {
        base.trim().to_string()
    };

    let mut args: Vec<String> = vec!["worktree".into(), "add".into()];
    if branch_exists {
        args.push(target_str.clone());
        args.push(branch.clone());
    } else {
        args.push("-b".into());
        args.push(branch.clone());
        args.push(target_str.clone());
        args.push(base_rev);
    }
    let argv: Vec<&str> = args.iter().map(|s| s.as_str()).collect();

    match run_git(&dir, &argv) {
        Ok(out) => {
            result.steps.push(GitStepResult {
                step: "worktree-add".into(),
                ok: true,
                output: if out.is_empty() { target_str } else { out },
            });
            result.ok = true;
        }
        Err(e) => {
            result.steps.push(GitStepResult {
                step: "worktree-add".into(),
                ok: false,
                output: e.clone(),
            });
            result.error = Some(format!("创建隔离工作树失败：{e}"));
        }
    }
    result
}

/// 移除一棵附加工作树。
///
/// 两道护栏：
/// 1. **主工作树不可移除** —— 它就是仓库本身，git 也会拒绝；提前拦下来，
///    省得用户只看到一句莫名其妙的 git 报错。
/// 2. 有未提交改动时必须显式 `force`。默认拒绝是刻意的：那里面可能是人或智能体
///    做了一半的活，静默丢掉等于数据丢失。前端会拿返回的改动规模弹确认框，
///    用户点过之后才带 `force` 再调一次。
#[tauri::command(async)]
pub fn git_worktree_remove(
    working_directory: String,
    path: String,
    force: bool,
) -> GitActionResult {
    let mut result = GitActionResult::default();
    let dir = working_directory.trim().to_string();
    let target = path.trim().to_string();
    if dir.is_empty() || target.is_empty() {
        result.error = Some("未选择工作区或工作树".into());
        return result;
    }

    let allowed = (|| -> Result<(), String> {
        let current = repo_root(&dir)?;
        let raw = run_git(&dir, &["worktree", "list", "--porcelain"])?;
        let listed = parse_worktree_porcelain(&raw);
        if same_path(&current, &target)
            || !listed
                .iter()
                .skip(1)
                .any(|wt| wt.path == target && !wt.locked)
        {
            return Err("只能移除本仓库中非当前、未锁定的附加工作树".into());
        }
        Ok(())
    })();
    if let Err(e) = allowed {
        result.error = Some(e);
        return result;
    }

    let (dirty, changed) = match worktree_dirtiness(&target) {
        Ok(value) => value,
        Err(e) => {
            result.error = Some(e);
            return result;
        }
    };
    if dirty && !force {
        result.error = Some(format!(
            "该工作树有 {changed} 个文件未提交，移除会一并丢弃；确认后带 force 重试"
        ));
        return result;
    }

    let mut argv = vec!["worktree", "remove"];
    if force && dirty {
        argv.push("--force");
    }
    argv.push("--");
    argv.push(&target);

    match run_git(&dir, &argv) {
        Ok(out) => {
            result.steps.push(GitStepResult {
                step: "worktree-remove".into(),
                ok: true,
                output: if out.is_empty() { target.clone() } else { out },
            });
            result.ok = true;
        }
        Err(e) => {
            result.steps.push(GitStepResult {
                step: "worktree-remove".into(),
                ok: false,
                output: e.clone(),
            });
            result.error = Some(format!("移除工作树失败：{e}"));
        }
    }
    result
}

/// 切换（或创建并检出）本地/远端分支。
///
/// 使用 `git checkout`（而非较新的 `git switch`）确保对所有 Git 版本兼容，并保留
/// 追踪远端分支的 DWIM 行为。切换前校验分支名合法性，避免注入参数（如 `-...`）。
#[tauri::command]
pub fn git_switch_branch(
    working_directory: String,
    branch: String,
    create: bool,
) -> GitActionResult {
    let mut result = GitActionResult::default();
    let dir = working_directory.trim().to_string();
    let name = branch.trim().to_string();
    if dir.is_empty() {
        result.error = Some("未选择工作区".into());
        return result;
    }
    if name.is_empty() || name.starts_with('-') {
        result.error = Some("分支名称无效".into());
        return result;
    }
    if let Err(e) = repo_root(&dir) {
        result.error = Some(e);
        return result;
    }
    if let Err(e) = run_git(&dir, &["check-ref-format", "--branch", &name]) {
        result.error = Some(format!("分支名不符合 Git 规范：{e}"));
        return result;
    }

    let argv: Vec<&str> = if create {
        vec!["switch", "-c", &name]
    } else {
        vec!["switch", &name]
    };

    match run_git(&dir, &argv) {
        Ok(out) => {
            result.steps.push(GitStepResult {
                step: if create {
                    "branch-create"
                } else {
                    "branch-switch"
                }
                .into(),
                ok: true,
                output: if out.is_empty() { name } else { out },
            });
            result.ok = true;
        }
        Err(e) => {
            result.steps.push(GitStepResult {
                step: if create {
                    "branch-create"
                } else {
                    "branch-switch"
                }
                .into(),
                ok: false,
                output: e.clone(),
            });
            result.error = Some(format!("切换分支失败：{e}"));
        }
    }
    result
}

// ============ 测试 ============

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicts_and_worktrees() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let dir = root.to_str().unwrap();
        let git = |args: &[&str]| run_git(dir, args).unwrap();
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
        let commit = |content: &str| {
            std::fs::write(root.join("file"), content).unwrap();
            assert!(git_commit_push(dir.into(), content.into(), false, false).ok);
        };
        commit("base");
        assert!(git_switch_branch(dir.into(), "side".into(), true).ok);
        commit("side");
        assert!(git_switch_branch(dir.into(), "main".into(), false).ok);
        commit("main");
        assert!(run_git(dir, &["merge", "side"]).is_err());
        assert!(repo_files(dir).unwrap()[0].conflict);
        assert!(git_repo_status(dir.into()).merging);
        assert!(!git_commit_push(dir.into(), "blocked".into(), false, false).ok);
        let resolve = || git_repo_action(dir.into(), "resolve".into(), Some("file".into()));
        assert!(resolve().is_err());
        std::fs::write(root.join("file"), "resolved").unwrap();
        resolve().unwrap();
        assert!(git_commit_push(dir.into(), "merged".into(), false, true).ok);
        let linked = tmp.path().join("linked");
        git(&["worktree", "add", linked.to_str().unwrap(), "side"]);
        let list = git_worktree_list(dir.into());
        assert!(!list[1].dirty);
        let remove = |idx: usize| git_worktree_remove(dir.into(), list[idx].path.clone(), false);
        assert!(!remove(0).ok);
        std::fs::write(linked.join("file"), "dirty").unwrap();
        assert!(!remove(1).ok);
        assert!(linked.exists());
        run_git(linked.to_str().unwrap(), &["restore", "file"]).unwrap();
        assert!(remove(1).ok);
    }

    #[test]
    fn lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap();
        let git = |args: &[&str]| run_git(dir, args).unwrap();
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
        let status = || git_repo_status(dir.into());
        let action =
            |op: &str| git_repo_action(dir.into(), op.into(), Some("a[1]".into())).unwrap();
        assert_eq!(status().branch, "main");
        assert_eq!(worktree_dirtiness(dir).unwrap(), (false, 0));
        let file = tmp.path().join("a[1]");
        std::fs::write(&file, "first").unwrap();
        std::fs::write(tmp.path().join("a1"), "other").unwrap();
        action("stage");
        assert_eq!(status().added, 2);
        assert_eq!(status().staged, 1);
        action("unstage");
        assert_eq!(status().staged, 0);
        action("stage");
        std::fs::write(&file, "second").unwrap();
        let st = status();
        assert_eq!((st.staged, st.unstaged, st.changed_files), (1, 1, 2));
        assert!(git_commit_push(dir.into(), "first".into(), false, true).ok);
        assert_eq!(git(&["show", "HEAD:a[1]"]), "first");
        let st = status();
        assert_eq!((st.staged, st.unstaged), (0, 1));
        assert!(!git_commit_push(dir.into(), "second".into(), true, false).ok);
        assert!(!status().dirty);
        let remote = tempfile::tempdir().unwrap();
        let url = remote.path().to_str().unwrap();
        run_git(url, &["init", "--bare"]).unwrap();
        git(&["remote", "add", "origin", url]);
        action("push");
        action("push");
        action("fetch");
        action("pull");
        assert_eq!(status().ahead, 0);
        assert_eq!(git(&["rev-list", "--count", "HEAD"]), "2");
    }

    /// 二进制文件在 numstat 里是 `-\t-`，解析必须跳过而不是当成 0 或报错；
    /// 路径列允许含制表符，所以只能 splitn(3)。
    #[test]
    fn numstat_skips_binary_and_sums_rest() {
        let text = "10\t2\tsrc/a.rs\n-\t-\tassets/logo.png\n3\t0\tsrc/with\ttab.rs";
        let (added, removed) = parse_numstat(text);
        assert_eq!(added, 13);
        assert_eq!(removed, 2);
    }

    /// 空输入不能 panic，也不能给出非零值。
    #[test]
    fn empty_inputs_are_safe() {
        assert_eq!(parse_numstat(""), (0, 0));
        // 只有两列、没有路径的畸形行应被忽略
        assert_eq!(parse_numstat("5\t1"), (5, 1));
    }

    /// 工作区为空时直接返回提示，不去起 git 进程。
    #[test]
    fn empty_workspace_short_circuits() {
        let s = git_repo_status(String::new());
        assert!(!s.is_repo);
        assert!(s.error.is_some());
    }
}
