//! Git IPC adapter. The workbench, tools and workspace service share the same
//! CLI implementation and worktree rules.
use crate::utils::git_repository::{
    self, GitActionResult, GitBranchDiff, GitBranchList, GitRepoStatus, GitWorktreeInfo,
};

#[tauri::command]
pub async fn git_changed_files(
    working_directory: String,
    scope: String,
    target: Option<String>,
) -> Result<crate::utils::git_changes::ChangesSnapshot, String> {
    tokio::task::spawn_blocking(move || {
        if matches!(scope.as_str(), "commit" | "base") {
            return crate::utils::git_changes::history::changes(
                &working_directory,
                &scope,
                target.as_deref().unwrap_or_default(),
            );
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
            return crate::utils::git_changes::history::diff(
                &working_directory,
                &path,
                &scope,
                target.as_deref().unwrap_or_default(),
            );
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
            &working_directory,
            &path,
            &scope,
            &action,
            &revision,
            hunk,
            confirmed,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
pub fn git_repo_status(working_directory: String) -> GitRepoStatus {
    git_repository::git_repo_status(working_directory)
}

#[tauri::command]
pub fn git_list_branches(working_directory: String) -> GitBranchList {
    git_repository::git_list_branches(working_directory)
}

#[tauri::command]
pub fn git_branch_diff(working_directory: String, base: String) -> GitBranchDiff {
    git_repository::git_branch_diff(working_directory, base)
}

#[tauri::command(async)]
pub fn git_worktree_list(working_directory: String) -> Vec<GitWorktreeInfo> {
    git_repository::git_worktree_list(working_directory)
}

#[tauri::command(async)]
pub fn git_repo_action(
    working_directory: String,
    action: String,
    path: Option<String>,
) -> Result<String, String> {
    git_repository::git_repo_action(working_directory, action, path)
}

#[tauri::command(async)]
pub fn git_commit_push(
    working_directory: String,
    message: String,
    push: bool,
    staged_only: bool,
) -> GitActionResult {
    git_repository::git_commit_push(working_directory, message, push, staged_only)
}

#[tauri::command(async)]
pub fn git_worktree_add(working_directory: String, slug: String, base: String) -> GitActionResult {
    git_repository::git_worktree_add(working_directory, slug, base)
}

#[tauri::command(async)]
pub fn git_worktree_remove(
    working_directory: String,
    path: String,
    force: bool,
) -> GitActionResult {
    git_repository::git_worktree_remove(working_directory, path, force)
}

#[tauri::command]
pub fn git_switch_branch(
    working_directory: String,
    branch: String,
    create: bool,
) -> GitActionResult {
    git_repository::git_switch_branch(working_directory, branch, create)
}
