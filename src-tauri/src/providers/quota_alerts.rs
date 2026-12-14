//! API 额度/余额告警持久化存储。
//!
//! 当某个 LLM/决策 API 返回 `InsufficientBalance` 或 `QuotaExceeded` 时，除了弹出一次性 toast，
//! 还会按规范化后的 endpoint 持久记录告警，直到：
//! - 该 endpoint 的后续请求成功（或连接测试成功），自动清除；
//! - 配置热重载后该 endpoint 不再被任何路由使用，自动清理；
//! - 用户手动忽略/清空。
//!
//! 存储位置：`<用户数据目录>/api_quota_alerts.json`

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::Utc;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::resilience::{error_kind_to_message_key, LlmErrorKind};
use crate::utils::path::get_user_data_dir;

/// 事件名：活跃 API 额度告警列表变更。
pub const EVENT_API_QUOTA_ALERTS_CHANGED: &str = "api:quota-alerts-changed";

/// 自动过期窗口（14 天），避免非常久远的旧告警永久残留。
const MAX_ALERT_AGE_SECS: i64 = 14 * 24 * 3600;
/// 单个 endpoint 最多记录的受影响路由数量。
const MAX_ROUTES_PER_ALERT: usize = 8;

/// 单条活跃的 API 额度/余额告警。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiQuotaAlert {
    /// 稳定标识（由规范化 endpoint 推导，去除了 query/fragment/userinfo）。
    pub id: String,
    /// 供展示和反查厂商预设的脱敏 endpoint URL。
    pub endpoint: String,
    /// 最近一次触发该告警时的模型名。
    #[serde(default)]
    pub model: String,
    /// 错误类型：`insufficient_balance` 或 `quota_exceeded`。
    pub error_kind: LlmErrorKind,
    /// i18n 文案键（与 `llm:error` 一致，带 `toast.` 前缀）。
    pub message_key: String,
    /// 受影响的路由/任务名称列表（如 `main`、`memory`、`simple_judge`）。
    #[serde(default)]
    pub routes: Vec<String>,
    /// 首次触发时间（Unix 秒）。
    pub first_seen_at: i64,
    /// 最近一次触发时间（Unix 秒）。
    pub last_seen_at: i64,
    /// 累计触发次数。
    pub occurrences: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct QuotaAlertsFile {
    #[serde(default)]
    alerts: Vec<ApiQuotaAlert>,
}

/// 仅额度与余额耗尽类错误进入持久提醒。
pub fn is_quota_error(kind: &LlmErrorKind) -> bool {
    matches!(
        kind,
        LlmErrorKind::InsufficientBalance | LlmErrorKind::QuotaExceeded
    )
}

/// 规范化并脱敏 endpoint，用作稳定键和持久化展示 URL。
///
/// - 去除首尾空白与末尾斜杠；
/// - 解析 URL 后剥离 query、fragment、用户名与密码（防止 key 泄漏到磁盘/UI）；
/// - scheme 与 host 统一小写。
pub fn normalize_endpoint(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(mut url) = reqwest::Url::parse(trimmed) {
        url.set_query(None);
        url.set_fragment(None);
        let _ = url.set_username("");
        let _ = url.set_password(None);
        let serialized = url.to_string();
        return serialized.trim_end_matches('/').to_string();
    }
    trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

/// 可独立实例化的告警存储，便于单元测试隔离磁盘路径。
#[derive(Debug, Default)]
pub struct QuotaAlertStore {
    alerts: HashMap<String, ApiQuotaAlert>,
    path: Option<PathBuf>,
}

impl QuotaAlertStore {
    pub fn load_from(path: PathBuf) -> Self {
        let now = Utc::now().timestamp();
        let mut store = Self {
            alerts: HashMap::new(),
            path: Some(path.clone()),
        };
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(file) = serde_json::from_str::<QuotaAlertsFile>(&raw) {
                for mut alert in file.alerts {
                    if !is_quota_error(&alert.error_kind) {
                        continue;
                    }
                    if now.saturating_sub(alert.last_seen_at) > MAX_ALERT_AGE_SECS {
                        continue;
                    }
                    let id = normalize_endpoint(&alert.endpoint);
                    if id.is_empty() {
                        continue;
                    }
                    alert.id = id.clone();
                    alert.endpoint = id.clone();
                    store.alerts.insert(id, alert);
                }
            }
        }
        store
    }

    pub fn snapshot(&self) -> Vec<ApiQuotaAlert> {
        let mut items: Vec<ApiQuotaAlert> = self.alerts.values().cloned().collect();
        items.sort_by(|a, b| {
            b.last_seen_at
                .cmp(&a.last_seen_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        items
    }

    fn persist(&self) {
        let Some(path) = self.path.as_ref() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = QuotaAlertsFile {
            alerts: self.snapshot(),
        };
        let Ok(json) = serde_json::to_string_pretty(&payload) else {
            return;
        };
        write_atomic(path, json.as_bytes());
    }

    pub fn record_failure(
        &mut self,
        endpoint: &str,
        model: &str,
        route: &str,
        error_kind: &LlmErrorKind,
        now: i64,
    ) -> Option<Vec<ApiQuotaAlert>> {
        if !is_quota_error(error_kind) {
            return None;
        }
        let id = normalize_endpoint(endpoint);
        if id.is_empty() {
            return None;
        }
        let message_key = error_kind_to_message_key(error_kind).to_string();
        let route_clean = route.trim();
        let model_clean = model.trim();

        let entry = self.alerts.entry(id.clone()).or_insert_with(|| ApiQuotaAlert {
            id: id.clone(),
            endpoint: id.clone(),
            model: model_clean.to_string(),
            error_kind: error_kind.clone(),
            message_key: message_key.clone(),
            routes: Vec::new(),
            first_seen_at: now,
            last_seen_at: now,
            occurrences: 0,
        });

        entry.error_kind = error_kind.clone();
        entry.message_key = message_key;
        if !model_clean.is_empty() {
            entry.model = model_clean.to_string();
        }
        entry.last_seen_at = now;
        entry.occurrences = entry.occurrences.saturating_add(1);
        if !route_clean.is_empty()
            && !entry.routes.iter().any(|existing| existing == route_clean)
            && entry.routes.len() < MAX_ROUTES_PER_ALERT
        {
            entry.routes.push(route_clean.to_string());
        }

        self.persist();
        Some(self.snapshot())
    }

    pub fn clear_endpoint(&mut self, endpoint: &str) -> Option<Vec<ApiQuotaAlert>> {
        let id = normalize_endpoint(endpoint);
        if id.is_empty() {
            return None;
        }
        self.alerts.remove(&id)?;
        self.persist();
        Some(self.snapshot())
    }

    pub fn dismiss(&mut self, id: &str) -> Option<Vec<ApiQuotaAlert>> {
        let key = id.trim();
        if key.is_empty() {
            return None;
        }
        let removed = self.alerts.remove(key).is_some()
            || self.alerts.remove(&normalize_endpoint(key)).is_some();
        if !removed {
            return None;
        }
        self.persist();
        Some(self.snapshot())
    }

    pub fn clear_all(&mut self) -> Option<Vec<ApiQuotaAlert>> {
        if self.alerts.is_empty() {
            return None;
        }
        self.alerts.clear();
        self.persist();
        Some(Vec::new())
    }

    pub fn prune_unconfigured(
        &mut self,
        configured_endpoints: &HashSet<String>,
    ) -> Option<Vec<ApiQuotaAlert>> {
        if self.alerts.is_empty() || configured_endpoints.is_empty() {
            return None;
        }
        let normalized: HashSet<String> = configured_endpoints
            .iter()
            .map(|ep| normalize_endpoint(ep))
            .filter(|ep| !ep.is_empty())
            .collect();
        if normalized.is_empty() {
            return None;
        }
        let before = self.alerts.len();
        self.alerts.retain(|id, _| normalized.contains(id));
        if self.alerts.len() == before {
            return None;
        }
        self.persist();
        Some(self.snapshot())
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) {
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_ok() {
        return;
    }
    let _ = std::fs::write(path, bytes);
    let _ = std::fs::remove_file(&tmp);
}

static STORE: Lazy<Mutex<Option<QuotaAlertStore>>> = Lazy::new(|| Mutex::new(None));

fn with_store<R>(f: impl FnOnce(&mut QuotaAlertStore) -> R) -> R {
    let mut guard = STORE.lock();
    let store = guard.get_or_insert_with(|| {
        QuotaAlertStore::load_from(get_user_data_dir().join("api_quota_alerts.json"))
    });
    f(store)
}

fn emit_changed(app: Option<&AppHandle>, alerts: &[ApiQuotaAlert]) {
    if let Some(handle) = app {
        let _ = handle.emit(EVENT_API_QUOTA_ALERTS_CHANGED, alerts);
    }
}

/// 查询当前所有活跃的 API 额度/余额告警（按最近触发时间倒序）。
pub fn list_quota_alerts() -> Vec<ApiQuotaAlert> {
    with_store(|store| store.snapshot())
}

/// 记录一次 API 额度/余额错误；若非额度/余额类错误则忽略。
pub fn record_quota_failure(
    app: Option<&AppHandle>,
    endpoint: &str,
    model: &str,
    route: &str,
    error_kind: &LlmErrorKind,
) {
    if !is_quota_error(error_kind) {
        return;
    }
    let now = Utc::now().timestamp();
    if let Some(snapshot) = with_store(|store| {
        store.record_failure(endpoint, model, route, error_kind, now)
    }) {
        emit_changed(app, &snapshot);
    }
}

/// 当某个 endpoint 调用或连通测试成功时，自动清除对应告警。
pub fn clear_quota_alert_for_endpoint(app: Option<&AppHandle>, endpoint: &str) {
    if let Some(snapshot) = with_store(|store| store.clear_endpoint(endpoint)) {
        emit_changed(app, &snapshot);
    }
}

/// 热重载配置后，清理不再被任何路由引用的过期 endpoint 告警。
pub fn prune_quota_alerts_not_in(app: Option<&AppHandle>, configured_endpoints: &HashSet<String>) {
    if let Some(snapshot) = with_store(|store| store.prune_unconfigured(configured_endpoints)) {
        emit_changed(app, &snapshot);
    }
}

/// 手动忽略单条告警并返回最新快照。
pub fn dismiss_quota_alert(app: Option<&AppHandle>, id: &str) -> Vec<ApiQuotaAlert> {
    let (changed, snapshot) = with_store(|store| match store.dismiss(id) {
        Some(next) => (true, next),
        None => (false, store.snapshot()),
    });
    if changed {
        emit_changed(app, &snapshot);
    }
    snapshot
}

/// 手动清空全部告警。
pub fn clear_all_quota_alerts(app: Option<&AppHandle>) -> Vec<ApiQuotaAlert> {
    let changed = with_store(|store| store.clear_all().is_some());
    let empty = Vec::new();
    if changed {
        emit_changed(app, &empty);
    }
    empty
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn normalize_endpoint_strips_credentials_query_and_trailing_slash() {
        assert_eq!(
            normalize_endpoint("  https://API.DeepSeek.com/v1/?api_key=secret#frag "),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            normalize_endpoint("https://user:pass@api.openai.com/v1/"),
            "https://api.openai.com/v1"
        );
    }

    #[test]
    fn records_deduplicates_persists_and_clears_on_success() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("api_quota_alerts.json");
        let mut store = QuotaAlertStore::load_from(path.clone());
        let now = Utc::now().timestamp();

        // Non-quota errors are ignored.
        assert!(store
            .record_failure(
                "https://api.deepseek.com/v1",
                "deepseek-chat",
                "main",
                &LlmErrorKind::RateLimited,
                now,
            )
            .is_none());

        let first = store
            .record_failure(
                "https://api.deepseek.com/v1/",
                "deepseek-chat",
                "memory",
                &LlmErrorKind::InsufficientBalance,
                now,
            )
            .unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].id, "https://api.deepseek.com/v1");
        assert_eq!(first[0].occurrences, 1);
        assert_eq!(first[0].routes, vec!["memory"]);

        // Second failure on same endpoint merges routes & increments occurrences.
        let second = store
            .record_failure(
                "https://api.deepseek.com/v1",
                "deepseek-reasoner",
                "reasoning",
                &LlmErrorKind::QuotaExceeded,
                now + 50,
            )
            .unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].occurrences, 2);
        assert_eq!(second[0].model, "deepseek-reasoner");
        assert_eq!(second[0].error_kind, LlmErrorKind::QuotaExceeded);
        assert_eq!(second[0].routes, vec!["memory", "reasoning"]);

        // An ancient alert older than MAX_ALERT_AGE_SECS is dropped on reload.
        store.record_failure(
            "https://stale.example.com/v1",
            "old-model",
            "diary",
            &LlmErrorKind::QuotaExceeded,
            now - MAX_ALERT_AGE_SECS - 60,
        );

        // Reloading from disk preserves active alert and drops stale alert.
        let mut reloaded = QuotaAlertStore::load_from(path);
        assert_eq!(reloaded.snapshot().len(), 1);
        assert_eq!(reloaded.snapshot()[0].id, "https://api.deepseek.com/v1");
        assert_eq!(reloaded.snapshot()[0].occurrences, 2);

        // Success on the endpoint auto-clears the alert.
        let cleared = reloaded
            .clear_endpoint("https://api.deepseek.com/v1/")
            .unwrap();
        assert!(cleared.is_empty());
        assert!(reloaded.snapshot().is_empty());
    }

    #[test]
    fn prunes_only_unconfigured_endpoints() {
        let dir = TempDir::new().unwrap();
        let mut store = QuotaAlertStore::load_from(dir.path().join("alerts.json"));
        let now = Utc::now().timestamp();
        store.record_failure(
            "https://api.deepseek.com/v1",
            "deepseek-chat",
            "main",
            &LlmErrorKind::InsufficientBalance,
            now,
        );
        store.record_failure(
            "https://api.openai.com/v1",
            "gpt-4o",
            "vision",
            &LlmErrorKind::QuotaExceeded,
            now + 10,
        );

        let configured = HashSet::from(["https://api.deepseek.com/v1/".to_string()]);
        let after = store.prune_unconfigured(&configured).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, "https://api.deepseek.com/v1");
    }
}
