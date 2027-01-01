//! 项目级桌宠操控权限（Project Companion ACL）。
//!
//! 规则：
//! - 权限按项目（规范化工作区路径键 `workspace_key`）管理，与会话创建者解耦；
//! - 隔离 worktree 会话自动归属到其主项目目录 `isolation.source`；
//! - 默认所有项目对所有桌宠 **只读可见**（`ReadOnly`），不做旧项目隐式继承；
//! - 每个项目可同时授予多个桌宠操控权（`Control`）；
//! - 桌宠通过 `delegate_to_work_agent` 新建项目目录时，宿主自动授予发起者操控权（`AutoDelegated`）；
//! - 用户可在工作台随时增删项目的桌宠操控权（`Manual`），撤销后立即生效。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use once_cell::sync::Lazy;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};

use crate::brain::coding_agent::{workspace_key, CodingSession};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectAccessLevel {
    ReadOnly,
    Control,
}

impl ProjectAccessLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Control => "control",
        }
    }

    pub fn can_control(self) -> bool {
        matches!(self, Self::Control)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantSource {
    AutoDelegated,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectGrant {
    pub char_id: String,
    pub source: GrantSource,
    pub granted_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectAclEntry {
    pub workspace_key: String,
    pub workspace_path: String,
    #[serde(default)]
    pub controllers: HashMap<String, ProjectGrant>,
    pub updated_at: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct ProjectAclSnapshot {
    projects: Vec<ProjectAclEntry>,
}

fn unix_now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 解析会话所属的主项目目录路径（隔离 worktree 回溯至主项目 `isolation.source`）。
pub fn project_path_for_session(session: &CodingSession) -> &str {
    session
        .isolation
        .as_ref()
        .map(|iso| iso.source.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(session.working_directory.as_str())
}

pub struct ProjectAclStore {
    path: Option<PathBuf>,
    save_lock: Mutex<()>,
    entries: RwLock<HashMap<String, ProjectAclEntry>>,
}

impl ProjectAclStore {
    pub fn new() -> Self {
        Self {
            path: None,
            save_lock: Mutex::new(()),
            entries: RwLock::new(HashMap::new()),
        }
    }

    pub fn persistent(path: PathBuf) -> Self {
        let snapshot: ProjectAclSnapshot =
            crate::utils::fs::load_json_or_backup(&path).unwrap_or_default();
        let mut store = Self::new();
        store.path = Some(path);
        let mut map = store.entries.write();
        for entry in snapshot.projects {
            let key = workspace_key(&entry.workspace_path);
            if !key.is_empty() {
                map.insert(
                    key.clone(),
                    ProjectAclEntry {
                        workspace_key: key,
                        ..entry
                    },
                );
            }
        }
        drop(map);
        store
    }

    fn persist(&self) {
        let Some(path) = &self.path else { return; };
        let _gate = self.save_lock.lock();
        let mut projects: Vec<ProjectAclEntry> = self.entries.read().values().cloned().collect();
        projects.sort_by(|a, b| a.workspace_key.cmp(&b.workspace_key));
        let snapshot = ProjectAclSnapshot { projects };
        if let Err(error) = serde_json::to_vec_pretty(&snapshot)
            .map_err(std::io::Error::other)
            .and_then(|raw| crate::utils::fs::atomic_write(path, &raw))
        {
            tracing::warn!("[ProjectAcl] 保存项目桌宠权限失败: {error}");
        }
    }

    /// 检查某桌宠是否对指定项目路径拥有操控权（未授权一律返回 false，即只读）。
    pub fn can_control(&self, workspace_path: &str, char_id: &str) -> bool {
        let key = workspace_key(workspace_path);
        let cid = char_id.trim();
        if key.is_empty() || cid.is_empty() {
            return false;
        }
        self.entries
            .read()
            .get(&key)
            .is_some_and(|entry| entry.controllers.contains_key(cid))
    }

    /// 返回某桌宠对指定项目路径的访问等级（`Control` 或 `ReadOnly`）。
    pub fn access_for_workspace(&self, workspace_path: &str, char_id: &str) -> ProjectAccessLevel {
        if self.can_control(workspace_path, char_id) {
            ProjectAccessLevel::Control
        } else {
            ProjectAccessLevel::ReadOnly
        }
    }

    /// 返回某桌宠对指定会话的访问等级（按会话所属主项目路径判定）。
    pub fn access_for_session(&self, session: &CodingSession, char_id: &str) -> ProjectAccessLevel {
        self.access_for_workspace(project_path_for_session(session), char_id)
    }

    /// 检查某桌宠是否可操控指定会话。
    pub fn can_control_session(&self, session: &CodingSession, char_id: &str) -> bool {
        self.access_for_session(session, char_id).can_control()
    }

    /// 授予某桌宠对指定项目的操控权（幂等；支持多个桌宠同时拥有权限）。
    pub fn grant(
        &self,
        workspace_path: &str,
        char_id: &str,
        source: GrantSource,
    ) -> Option<ProjectAclEntry> {
        let trimmed_path = workspace_path.trim();
        let key = workspace_key(trimmed_path);
        let cid = char_id.trim();
        if key.is_empty() || cid.is_empty() {
            return None;
        }
        let now = unix_now();
        let mut map = self.entries.write();
        let entry = map
            .entry(key.clone())
            .or_insert_with(|| ProjectAclEntry {
                workspace_key: key,
                workspace_path: trimmed_path.to_string(),
                controllers: HashMap::new(),
                updated_at: now,
            });
        entry.workspace_path = trimmed_path.to_string();
        entry.controllers.insert(
            cid.to_string(),
            ProjectGrant {
                char_id: cid.to_string(),
                source,
                granted_at: now,
            },
        );
        entry.updated_at = now;
        let cloned = entry.clone();
        drop(map);
        self.persist();
        Some(cloned)
    }

    /// 撤销某桌宠对指定项目的操控权（退回只读）。
    pub fn revoke(&self, workspace_path: &str, char_id: &str) -> bool {
        let key = workspace_key(workspace_path);
        let cid = char_id.trim();
        if key.is_empty() || cid.is_empty() {
            return false;
        }
        let mut map = self.entries.write();
        let changed = if let Some(entry) = map.get_mut(&key) {
            let removed = entry.controllers.remove(cid).is_some();
            if removed {
                entry.updated_at = unix_now();
            }
            if entry.controllers.is_empty() {
                map.remove(&key);
            }
            removed
        } else {
            false
        };
        drop(map);
        if changed {
            self.persist();
        }
        changed
    }

    /// 整体替换某项目的授权桌宠列表（空列表等价于清空所有操控权，恢复全员只读）。
    pub fn set_controllers(&self, workspace_path: &str, char_ids: Vec<String>) -> Option<ProjectAclEntry> {
        let trimmed_path = workspace_path.trim();
        let key = workspace_key(trimmed_path);
        if key.is_empty() {
            return None;
        }
        let now = unix_now();
        let cleaned: Vec<String> = char_ids
            .into_iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();
        let mut map = self.entries.write();
        if cleaned.is_empty() {
            let existed = map.remove(&key).is_some();
            drop(map);
            if existed {
                self.persist();
            }
            return Some(ProjectAclEntry {
                workspace_key: key,
                workspace_path: trimmed_path.to_string(),
                controllers: HashMap::new(),
                updated_at: now,
            });
        }
        let prev = map.get(&key).map(|e| e.controllers.clone()).unwrap_or_default();
        let mut next_controllers = HashMap::new();
        for cid in cleaned {
            let grant = prev.get(&cid).cloned().unwrap_or(ProjectGrant {
                char_id: cid.clone(),
                source: GrantSource::Manual,
                granted_at: now,
            });
            next_controllers.insert(cid, grant);
        }
        let entry = ProjectAclEntry {
            workspace_key: key.clone(),
            workspace_path: trimmed_path.to_string(),
            controllers: next_controllers,
            updated_at: now,
        };
        map.insert(key, entry.clone());
        drop(map);
        self.persist();
        Some(entry)
    }

    /// 列出某项目当前拥有操控权的桌宠 ID（按字典序稳定排序）。
    pub fn controllers_for(&self, workspace_path: &str) -> Vec<String> {
        let key = workspace_key(workspace_path);
        if key.is_empty() {
            return Vec::new();
        }
        let mut ids: Vec<String> = self
            .entries
            .read()
            .get(&key)
            .map(|e| e.controllers.keys().cloned().collect())
            .unwrap_or_default();
        ids.sort();
        ids
    }

    /// 列出所有已配置授权的项目条目（供前端展示）。
    pub fn list_all(&self) -> Vec<ProjectAclEntry> {
        let mut list: Vec<ProjectAclEntry> = self.entries.read().values().cloned().collect();
        list.sort_by(|a, b| a.workspace_key.cmp(&b.workspace_key));
        list
    }

    /// 删除工作区时清理其权限记录。
    pub fn remove_project(&self, workspace_path: &str) -> bool {
        let key = workspace_key(workspace_path);
        if key.is_empty() {
            return false;
        }
        let removed = self.entries.write().remove(&key).is_some();
        if removed {
            self.persist();
        }
        removed
    }
}

impl Default for ProjectAclStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(test))]
static PROJECT_ACL_STORE: Lazy<Arc<ProjectAclStore>> = Lazy::new(|| {
    Arc::new(ProjectAclStore::persistent(
        crate::utils::path::get_user_data_dir().join("project_permissions.json"),
    ))
});

#[cfg(test)]
static PROJECT_ACL_STORE: Lazy<Arc<ProjectAclStore>> = Lazy::new(|| Arc::new(ProjectAclStore::new()));

pub fn global() -> Arc<ProjectAclStore> {
    Arc::clone(&PROJECT_ACL_STORE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_read_only_and_multiple_companions_can_be_granted_and_revoked() {
        let store = ProjectAclStore::new();
        let ws = "G:/projects/demo-app";

        // Default: no legacy fallback; every companion is read-only.
        assert!(!store.can_control(ws, "vivian"));
        assert!(!store.can_control(ws, "nana"));
        assert_eq!(store.access_for_workspace(ws, "vivian"), ProjectAccessLevel::ReadOnly);

        // Auto-delegated grant for vivian + manual grant for nana.
        store.grant(ws, "vivian", GrantSource::AutoDelegated).unwrap();
        store.grant("G:\\projects\\demo-app\\", "nana", GrantSource::Manual).unwrap();
        assert!(store.can_control(ws, "vivian"));
        assert!(store.can_control(ws, "nana"));
        assert!(!store.can_control(ws, "other"));
        assert_eq!(store.controllers_for(ws), vec!["nana".to_string(), "vivian".to_string()]);

        // Revoking vivian keeps nana intact.
        assert!(store.revoke(ws, "vivian"));
        assert!(!store.can_control(ws, "vivian"));
        assert!(store.can_control(ws, "nana"));
        assert_eq!(store.controllers_for(ws), vec!["nana".to_string()]);

        // Clearing controllers returns project to full read-only.
        store.set_controllers(ws, vec![]).unwrap();
        assert!(!store.can_control(ws, "nana"));
        assert!(store.list_all().is_empty());
    }

    #[test]
    fn persistent_store_roundtrips_grants_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("project_permissions.json");
        {
            let store = ProjectAclStore::persistent(file.clone());
            store.grant("G:/work/alpha", "vivian", GrantSource::AutoDelegated);
            store.grant("G:/work/alpha", "nana", GrantSource::Manual);
        }
        let reloaded = ProjectAclStore::persistent(file);
        assert!(reloaded.can_control("G:/work/alpha", "vivian"));
        assert!(reloaded.can_control("G:/work/alpha", "nana"));
        assert!(!reloaded.can_control("G:/work/beta", "vivian"));
    }
}
