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

/// 持久提醒涵盖的外部服务错误类型：余额/额度耗尽、密钥失效、权限被拒、模型不存在与地区受限。
pub fn is_quota_error(kind: &LlmErrorKind) -> bool {
    matches!(
        kind,
        LlmErrorKind::InsufficientBalance
            | LlmErrorKind::QuotaExceeded
            | LlmErrorKind::InvalidApiKey
            | LlmErrorKind::PermissionDenied
            | LlmErrorKind::ModelNotFound
            | LlmErrorKind::RegionNotSupported
    )
}

/// 仅对远端外部服务上报持久告警，忽略 localhost / 回环地址上的自建服务。
pub fn is_local_endpoint(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    if let Ok(url) = reqwest::Url::parse(trimmed) {
        if let Some(host) = url.host_str() {
            let h = host.trim_matches(['[', ']']).to_ascii_lowercase();
            return h == "localhost" || h == "127.0.0.1" || h == "::1" || h == "0.0.0.0";
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.contains("localhost") || lower.contains("127.0.0.1") || lower.contains("[::1]")
}

/// 识别 HTTP 状态码与响应体中的可持久提醒错误（额度/余额/401/403/404/地区限制）。
pub fn classify_service_http_error(route: &str, status: u16, body: &str) -> Option<LlmErrorKind> {
    let classified = crate::resilience::classify_llm_error_from_str(&format!(
        "{route} 请求失败 ({status}): {body}"
    ));
    // A generic 403 must not mask a more specific provider response below.
    if is_quota_error(&classified) && !(status == 403 && matches!(classified, LlmErrorKind::PermissionDenied)) {
        return Some(classified);
    }
    let value = serde_json::from_str::<serde_json::Value>(body).unwrap_or_default();
    let error = value.get("error").unwrap_or(&value);
    let code = error.get("code").map(|v| v.to_string()).unwrap_or_default();
    let kind = error.get("type").and_then(|v| v.as_str()).unwrap_or_default();
    let lower = body.to_ascii_lowercase();
    if code.trim_matches('"') == "1113"
        || body.contains("余额不足")
        || body.contains("账户已欠费")
        || lower.contains("insufficient balance")
        || lower.contains("insufficient_balance")
    {
        return Some(LlmErrorKind::InsufficientBalance);
    }
    if code.contains("insufficient_quota")
        || kind == "insufficient_quota"
        || lower.contains("insufficient_quota")
        || lower.contains("quota exceeded")
    {
        return Some(LlmErrorKind::QuotaExceeded);
    }
    match status {
        401 => Some(LlmErrorKind::InvalidApiKey),
        402 => Some(LlmErrorKind::InsufficientBalance),
        403 if lower.contains("country") || lower.contains("region") || lower.contains("territory") => {
            Some(LlmErrorKind::RegionNotSupported)
        }
        403 => Some(LlmErrorKind::PermissionDenied),
        404 => Some(LlmErrorKind::ModelNotFound),
        _ => None,
    }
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

    /// 请求成功时自动清除对应告警；若当前告警是模型级的 `ModelNotFound`
    /// 且共享同一 endpoint 的不同模型成功，则保留该模型的告警避免误清。
    pub fn clear_endpoint_for_model(
        &mut self,
        endpoint: &str,
        model: &str,
    ) -> Option<Vec<ApiQuotaAlert>> {
        let id = normalize_endpoint(endpoint);
        if id.is_empty() {
            return None;
        }
        let model_clean = model.trim();
        let should_remove = match self.alerts.get(&id) {
            Some(existing)
                if existing.error_kind == LlmErrorKind::ModelNotFound
                    && !model_clean.is_empty()
                    && !existing.model.is_empty()
                    && existing.model != model_clean =>
            {
                false
            }
            Some(_) => true,
            None => false,
        };
        if !should_remove {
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
        // TTS 配置按角色独立存放，不在 AppConfig 中；LLM 热重载时保留含 tts 路由的告警，
        // 避免误删尚未恢复的语音服务提醒（恢复或用户忽略时仍会正常清除）。
        self.alerts.retain(|id, alert| {
            normalized.contains(id) || alert.routes.iter().any(|r| r == "tts")
        });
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
static GLOBAL_APP_HANDLE: Lazy<Mutex<Option<AppHandle>>> = Lazy::new(|| Mutex::new(None));

/// 注册全局 AppHandle，供没有直接持有 handle 的后台服务（如嵌入服务）推送告警事件。
pub fn set_app_handle(handle: AppHandle) {
    *GLOBAL_APP_HANDLE.lock() = Some(handle);
}

fn global_app_handle() -> Option<AppHandle> {
    GLOBAL_APP_HANDLE.lock().clone()
}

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

/// 当某个 endpoint + model 调用或连通测试成功时，自动清除对应告警（保留同域名下其它模型的 `ModelNotFound`）。
pub fn clear_quota_alert_for_endpoint_model(
    app: Option<&AppHandle>,
    endpoint: &str,
    model: &str,
) {
    if let Some(snapshot) = with_store(|store| store.clear_endpoint_for_model(endpoint, model)) {
        emit_changed(app, &snapshot);
    }
}

/// 供后台服务（如嵌入服务）记录额度/余额告警并经全局 AppHandle 推送变更。
pub fn record_quota_failure_global(
    endpoint: &str,
    model: &str,
    route: &str,
    error_kind: &LlmErrorKind,
) {
    let handle = global_app_handle();
    record_quota_failure(handle.as_ref(), endpoint, model, route, error_kind);
}

/// 供后台服务（如嵌入服务）在请求恢复成功后自动清除对应 endpoint 告警。
pub fn clear_quota_alert_for_endpoint_global(endpoint: &str) {
    let handle = global_app_handle();
    clear_quota_alert_for_endpoint(handle.as_ref(), endpoint);
}

/// 供外部服务（图片生成 / 搜索 / TTS / ASR / 实时语音 / 向量服务等）在 HTTP 失败时统一分类并上报持久告警。
pub fn record_service_http_error_global(
    endpoint: &str,
    model: &str,
    route: &str,
    status: u16,
    body: &str,
) -> Option<LlmErrorKind> {
    if is_local_endpoint(endpoint) {
        return None;
    }
    let kind = classify_service_http_error(route, status, body)?;
    record_quota_failure_global(endpoint, model, route, &kind);
    Some(kind)
}

/// 供外部服务在请求成功时清除对应 endpoint/model 的持久告警（避免同域名下其它模型误清 `ModelNotFound`）。
pub fn clear_service_alert_global(endpoint: &str, model: &str) {
    if is_local_endpoint(endpoint) {
        return;
    }
    if let Some(snapshot) = with_store(|store| store.clear_endpoint_for_model(endpoint, model)) {
        let handle = global_app_handle();
        emit_changed(handle.as_ref(), &snapshot);
    }
}

/// 供 WebSocket 或非 HTTP 外部服务（如 MiniMax TTS、实时语音）按错误文本上报持久告警。
pub fn record_service_error_text_global(
    endpoint: &str,
    model: &str,
    route: &str,
    error_text: &str,
) -> Option<LlmErrorKind> {
    if is_local_endpoint(endpoint) {
        return None;
    }
    let kind = classify_service_http_error(route, 0, error_text)?;
    record_quota_failure_global(endpoint, model, route, &kind);
    Some(kind)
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

    #[test]
    fn supports_auth_permission_model_region_and_preserves_other_model_not_found() {
        let dir = TempDir::new().unwrap();
        let mut store = QuotaAlertStore::load_from(dir.path().join("alerts.json"));
        let now = Utc::now().timestamp();

        assert!(is_quota_error(&LlmErrorKind::InvalidApiKey));
        assert!(is_quota_error(&LlmErrorKind::PermissionDenied));
        assert!(is_quota_error(&LlmErrorKind::ModelNotFound));
        assert!(is_quota_error(&LlmErrorKind::RegionNotSupported));

        store
            .record_failure(
                "https://api.openai.com/v1",
                "missing-model",
                "image_gen",
                &LlmErrorKind::ModelNotFound,
                now,
            )
            .unwrap();
        // A different model succeeding on the same endpoint must NOT wipe missing-model's alert.
        assert!(store
            .clear_endpoint_for_model("https://api.openai.com/v1", "gpt-5")
            .is_none());
        assert_eq!(store.snapshot().len(), 1);

        // The same model succeeding clears the alert.
        let cleared = store
            .clear_endpoint_for_model("https://api.openai.com/v1", "missing-model")
            .unwrap();
        assert!(cleared.is_empty());

        // Non-ModelNotFound endpoint errors (e.g. 401) clear when any model succeeds on that endpoint.
        store
            .record_failure(
                "https://api.openai.com/v1",
                "gpt-5",
                "main",
                &LlmErrorKind::InvalidApiKey,
                now + 10,
            )
            .unwrap();
        assert!(store
            .clear_endpoint_for_model("https://api.openai.com/v1", "other-model")
            .is_some());
    }

    #[test]
    fn classifies_service_http_errors_and_local_endpoints() {
        assert_eq!(
            classify_service_http_error("image_gen", 401, "invalid api key"),
            Some(LlmErrorKind::InvalidApiKey)
        );
        assert_eq!(
            classify_service_http_error("web_search", 402, "payment required"),
            Some(LlmErrorKind::InsufficientBalance)
        );
        assert_eq!(
            classify_service_http_error("tts", 403, "forbidden"),
            Some(LlmErrorKind::PermissionDenied)
        );
        assert_eq!(
            classify_service_http_error("asr", 403, "country or region not supported"),
            Some(LlmErrorKind::RegionNotSupported)
        );
        assert_eq!(
            classify_service_http_error("tts", 404, "model not found"),
            Some(LlmErrorKind::ModelNotFound)
        );
        assert_eq!(
            classify_service_http_error("embedding", 429, r#"{"error":{"code":"1113","message":"余额不足"}}"#),
            Some(LlmErrorKind::InsufficientBalance)
        );
        assert_eq!(
            classify_service_http_error("embedding", 429, r#"{"error":{"type":"insufficient_quota"}}"#),
            Some(LlmErrorKind::QuotaExceeded)
        );
        assert_eq!(
            classify_service_http_error("web_search", 429, "rate limit exceeded, retry later"),
            None
        );

        assert!(is_local_endpoint("http://localhost:6333"));
        assert!(is_local_endpoint("http://127.0.0.1:9880"));
        assert!(is_local_endpoint("http://[::1]:8080"));
        assert!(is_local_endpoint(""));
        assert!(!is_local_endpoint("https://api.tavily.com/search"));
    }

    #[test]
    fn prune_preserves_tts_alerts_outside_app_config() {
        let dir = TempDir::new().unwrap();
        let mut store = QuotaAlertStore::load_from(dir.path().join("alerts.json"));
        let now = Utc::now().timestamp();
        store.record_failure(
            "https://api.minimaxi.com/ws/v1/t2a_v2",
            "speech-02-hd",
            "tts",
            &LlmErrorKind::InvalidApiKey,
            now,
        );
        store.record_failure(
            "https://stale.example.com/v1",
            "gpt-old",
            "main",
            &LlmErrorKind::QuotaExceeded,
            now + 5,
        );

        let configured = HashSet::from(["https://api.deepseek.com/v1".to_string()]);
        let after = store.prune_unconfigured(&configured).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, "https://api.minimaxi.com/ws/v1/t2a_v2");
    }
}
