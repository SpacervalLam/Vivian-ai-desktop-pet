//! Token 用量持久化存储。
//!
//! 存储位置：`<用户数据目录>/token_usage.json`
//! 数据结构：按天（ISO 日期）聚合 + 按模型细分，含缓存命中 / 写入统计。
//!
//! 写入策略：`record_usage` 立即更新内存缓存，1 秒防抖落盘
//! （临时文件 + rename 原子写，避免高频流式回调写穿磁盘）。
//! 读取策略：首次访问时从磁盘加载到内存，后续直接读缓存。

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};

use crate::utils::path::get_user_data_dir;

/// 落盘防抖间隔。
const FLUSH_DEBOUNCE: Duration = Duration::from_secs(1);

/// 单个模型（或"未归类"）的用量累计。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelUsage {
    pub input: u64,
    pub output: u64,
    /// 厂商明确上报的缓存读取 token。
    pub hit: u64,
    /// 已上报缓存明细的输入中，未命中缓存的部分。
    pub miss: u64,
    /// 厂商明确上报的缓存创建 token。
    pub cache_creation: u64,
    /// 厂商实际返回 usage 的请求数。
    pub requests: u64,
}

/// 一天的用量汇总（含按模型细分）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DayUsage {
    /// Legacy persisted field retained for backward-compatible deserialization.
    #[serde(default)]
    ambient_reserved: u64,
    /// Completed autonomous calls whose provider omitted token usage telemetry.
    #[serde(default)]
    ambient_unreported: u64,
    /// Concurrent in-flight autonomous reservations (released on completion or failure).
    #[serde(skip)]
    in_flight_reserved: u64,
    #[serde(default)]
    ambient_calls: Vec<i64>,
    pub input: u64,
    pub output: u64,
    pub hit: u64,
    pub miss: u64,
    pub cache_creation: u64,
    pub requests: u64,
    #[serde(default)]
    pub models: HashMap<String, ModelUsage>,
    /// Actual provider-reported usage attributed to the request's purpose.
    #[serde(default)]
    pub tasks: HashMap<String, ModelUsage>,
    /// Actual route → actual model. Historical files have no route attribution.
    #[serde(default)]
    pub route_models: HashMap<String, HashMap<String, ModelUsage>>,
    /// Per-character token attribution so each independent brain's usage is observable.
    #[serde(default)]
    pub characters: HashMap<String, ModelUsage>,
}

tokio::task_local! { static CURRENT_TASK: String; }
tokio::task_local! { static CURRENT_ROUTE: String; }
tokio::task_local! { static CURRENT_CHARACTER: String; }

pub async fn with_context<T>(task: &str, route: &str, future: impl Future<Output = T>) -> T {
    CURRENT_ROUTE.scope(route.to_string(), with_task(task, future)).await
}

pub async fn with_context_for_character<T>(
    task: &str,
    route: &str,
    character_id: &str,
    future: impl Future<Output = T>,
) -> T {
    CURRENT_CHARACTER
        .scope(character_id.to_string(), with_context(task, route, future))
        .await
}

/// A stream can report cumulative usage more than once. Count one call and retain
/// the largest provider-reported count for each category, never sum snapshots.
#[derive(Default)]
pub struct StreamUsageAccumulator { tokens: [u64; 4] }

impl StreamUsageAccumulator {
    pub fn observe(&mut self, input: u64, output: u64, read: u64, write: u64) {
        for (stored, reported) in self.tokens.iter_mut().zip([input, output, read, write]) {
            *stored = (*stored).max(reported);
        }
    }

    pub fn record(self, task: Option<&str>, route: Option<&str>, model: &str) {
        let [input, output, read, write] = self.tokens;
        record_usage_for_context(task, route, model, input, output, read, write);
    }

    pub fn record_with_character(
        self,
        task: Option<&str>,
        route: Option<&str>,
        character: Option<&str>,
        model: &str,
    ) {
        let [input, output, read, write] = self.tokens;
        record_usage_for_context_with_character(
            task, route, character, model, input, output, read, write,
        );
    }

    pub fn record_current(self, model: &str) {
        let [input, output, read, write] = self.tokens;
        record_usage(model, input, output, read, write);
    }
}

pub async fn with_task<T>(tag: &str, future: impl Future<Output = T>) -> T {
    CURRENT_TASK.scope(tag.to_string(), future).await
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct UsageStore {
    #[serde(default)]
    days: HashMap<String, DayUsage>,
}

struct StoreState {
    cache: UsageStore,
    loaded: bool,
    read_error: Option<String>,
}

static STATE: Lazy<Mutex<StoreState>> = Lazy::new(|| {
    Mutex::new(StoreState {
        cache: UsageStore::default(),
        loaded: false,
        read_error: None,
    })
});

/// 防抖落盘调度标记。
static FLUSH_SCHEDULED: AtomicBool = AtomicBool::new(false);

fn store_path() -> PathBuf {
    get_user_data_dir().join("token_usage.json")
}

/// 今日的 ISO 日期键（本地时区）。
fn today_key() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// 距今 n 天的 ISO 日期键（本地时区）。
fn day_key_offset(offset: u64) -> String {
    chrono::Local::now()
        .checked_sub_signed(chrono::Duration::days(offset as i64))
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

fn load_from_disk() -> Result<UsageStore, String> {
    match std::fs::read_to_string(store_path()) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|_| "Local usage file is invalid".to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(UsageStore::default()),
        Err(_) => Err("Local usage file could not be read".to_string()),
    }
}

fn ensure_loaded(state: &mut StoreState) {
    if !state.loaded {
        match load_from_disk() {
            Ok(store) => { state.cache = store; state.read_error = None; state.loaded = true; }
            Err(error) => { state.read_error = Some(error); }
        }
    }
}

/// 原子落盘：先写 .tmp 再 rename，避免半写文件。
fn flush_locked_result(state: &StoreState) -> Result<(), String> {
    if let Some(error) = &state.read_error { return Err(error.clone()); }
    if !state.loaded { return Ok(()); }
    let json=serde_json::to_string_pretty(&state.cache).map_err(|e|e.to_string())?;
    crate::utils::fs::write_atomic(&store_path(),&json).map_err(|e|e.to_string())
}
fn flush_locked(state: &StoreState) {
    if let Err(error)=flush_locked_result(state) { tracing::error!("[usage_store] 用量落盘失败: {error}"); }
}

pub fn try_flush() -> Result<(),String> {
    let state=STATE.lock().map_err(|_| "用量存储锁不可用")?;
    flush_locked_result(&state)
}

/// 防抖落盘：已有待执行的落盘任务时不重复调度。
fn schedule_flush() {
    if FLUSH_SCHEDULED.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(FLUSH_DEBOUNCE);
        FLUSH_SCHEDULED.store(false, Ordering::Relaxed);
        if let Ok(state) = STATE.lock() {
            flush_locked(&state);
        }
    });
}

// Only autonomous purposes participate. User chat shares the companion route.
pub(super) fn ambient_output_limit(tag: &str) -> Option<u32> {
    match tag {
        "proactive_message" | "ambient_share" | "peer_icebreaker" => Some(384),
        "inner_monologue" | "ambient_reading" => Some(512),
        "current_thought" => Some(1800),
        "quiet_transition" => Some(250),
        "bystander_judge" => Some(192),
        "environment_judge" => Some(1100),
        "app_semantics" => Some(120),
        "media_semantics" => Some(120),
        _ => None,
    }
}

impl DayUsage {
    fn ambient_reported_cost(&self) -> u64 {
        self.tasks.iter()
            .filter(|(tag, _)| ambient_output_limit(tag).is_some())
            .fold(0u64, |sum, (_, usage)| {
                // `usage.input` is already uncached input; cache reads (`usage.hit`) are
                // discounted so prompt-cached prefixes don't artificially exhaust the daily cap.
                sum.saturating_add(usage.input)
                    .saturating_add(usage.output)
                    .saturating_add(usage.cache_creation)
                    .saturating_add(usage.hit / 10)
            })
    }

    fn ambient_spent(&self) -> u64 {
        self.ambient_reported_cost()
            .saturating_add(self.ambient_unreported)
            .saturating_add(self.in_flight_reserved)
    }

    fn next_ambient_total(&self, now: i64, cost: u64, limit: u64, hourly_cap: u32) -> Option<u64> {
        if hourly_cap == 0 {
            return None;
        }
        let recent = self.ambient_calls.iter().filter(|at| now.saturating_sub(**at) < 3600).count();
        let spent = self.ambient_spent();
        if recent >= hourly_cap as usize || cost > limit.saturating_sub(spent) { return None; }
        Some(spent + cost)
    }

    fn reserve_in_flight(&mut self, now: i64, cost: u64, limit: u64, hourly_cap: u32) -> bool {
        if self.next_ambient_total(now, cost, limit, hourly_cap).is_none() {
            return false;
        }
        self.ambient_calls.retain(|at| now.saturating_sub(*at) < 3600);
        self.in_flight_reserved = self.in_flight_reserved.saturating_add(cost);
        self.ambient_calls.push(now);
        true
    }

    fn complete_reservation(&mut self, cost: u64, reported_usage: bool) {
        self.in_flight_reserved = self.in_flight_reserved.saturating_sub(cost);
        if !reported_usage {
            self.ambient_unreported = self.ambient_unreported.saturating_add(cost);
        }
    }

    fn release_failed_reservation(&mut self, call_ts: i64, cost: u64) {
        self.in_flight_reserved = self.in_flight_reserved.saturating_sub(cost);
        if let Some(pos) = self.ambient_calls.iter().rposition(|at| *at == call_ts) {
            self.ambient_calls.remove(pos);
        }
    }

    #[cfg(test)]
    fn admit_ambient(&mut self, now: i64, cost: u64, limit: u64, hourly_cap: u32) -> bool {
        if !self.reserve_in_flight(now, cost, limit, hourly_cap) {
            return false;
        }
        self.complete_reservation(cost, false);
        true
    }
}

/// RAII reservation guard for autonomous (ambient) LLM calls.
/// Releases the in-flight estimate on completion (relying on actual reported usage when present)
/// and refunds both tokens and the hourly call slot on failure/cancellation.
pub(super) struct AmbientReservation {
    day_key: String,
    tag: String,
    call_ts: i64,
    cost: u64,
    initial_requests: u64,
    settled: bool,
}

impl AmbientReservation {
    pub(super) fn complete(mut self) {
        self.settled = true;
        if let Ok(mut state) = STATE.lock() {
            if let Some(day) = state.cache.days.get_mut(&self.day_key) {
                let current_requests = day.tasks.get(&self.tag).map_or(0, |u| u.requests);
                let reported = current_requests > self.initial_requests;
                day.complete_reservation(self.cost, reported);
                schedule_flush();
            }
        }
    }
}

impl Drop for AmbientReservation {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        self.settled = true;
        if let Ok(mut state) = STATE.lock() {
            if let Some(day) = state.cache.days.get_mut(&self.day_key) {
                day.release_failed_reservation(self.call_ts, self.cost);
                schedule_flush();
            }
        }
    }
}

// Cheap preflight before retrieval or capture. The router still reserves the full request atomically.
pub(super) fn ambient_available(limit: u64, hourly_cap: u32) -> bool {
    let Ok(mut state) = STATE.lock() else { return false };
    ensure_loaded(&mut state);
    limit >= 384 && hourly_cap > 0 && state.read_error.is_none() && state.cache.days.get(&today_key())
        .is_none_or(|day| day.next_ambient_total(chrono::Local::now().timestamp(), 384, limit, hourly_cap).is_some())
}

pub(super) fn reserve_ambient(tag: &str, cost: u64, limit: u64, hourly_cap: u32) -> Option<AmbientReservation> {
    let Ok(mut state) = STATE.lock() else { return None };
    ensure_loaded(&mut state);
    if state.read_error.is_some() { return None; }
    let day_key = today_key();
    let now = chrono::Local::now().timestamp();
    let day = state.cache.days.entry(day_key.clone()).or_default();
    if !day.reserve_in_flight(now, cost, limit, hourly_cap) { return None; }
    let initial_requests = day.tasks.get(tag).map_or(0, |u| u.requests);
    schedule_flush();
    Some(AmbientReservation {
        day_key,
        tag: tag.to_string(),
        call_ts: now,
        cost,
        initial_requests,
        settled: false,
    })
}

#[test]
fn ambient_budget_survives_reload_and_excludes_chat() {
    let mut day = DayUsage::default();
    day.tasks.insert("dialogue".into(), ModelUsage { input: 9000, ..Default::default() });
    assert!(day.admit_ambient(1, 100, 500, 3));
    assert!(day.admit_ambient(2, 100, 500, 3));
    assert!(day.admit_ambient(3, 100, 500, 3));
    let mut day: DayUsage = serde_json::from_str(&serde_json::to_string(&day).unwrap()).unwrap();
    assert!(!day.admit_ambient(4, 1, 500, 3));
    assert!(!day.admit_ambient(3601, 201, 500, 3));
    assert!(day.admit_ambient(3601, 200, 500, 3));
    assert!(!day.admit_ambient(7202, 1, 500, 3));
    assert!(!DayUsage::default().admit_ambient(1, 1, 0, 3));
    assert!(!DayUsage::default().admit_ambient(1, 1, 500, 0));
    let concurrent = std::sync::Arc::new(Mutex::new(DayUsage::default()));
    let threads: Vec<_> = (0..10).map(|_| {
        let ledger = concurrent.clone();
        std::thread::spawn(move || ledger.lock().unwrap().reserve_in_flight(1, 200, 500, 30))
    }).collect();
    assert_eq!(threads.into_iter().map(|t| t.join().unwrap()).filter(|ok| *ok).count(), 2);
    assert!(ambient_output_limit("work_callback").is_none());
    assert!(ambient_output_limit("dialogue").is_none());
}

#[test]
fn ambient_reservation_refunds_on_failure_and_settles_to_reported_cost() {
    let mut day = DayUsage::default();
    // Stale legacy ambient_reserved does not lock out new calls after upgrade.
    day.ambient_reserved = 999_999;
    assert!(day.reserve_in_flight(100, 5_000, 10_000, 30));
    assert_eq!(day.ambient_spent(), 5_000);
    // Failed request refunds both token reservation and hourly call slot.
    day.release_failed_reservation(100, 5_000);
    assert_eq!(day.ambient_spent(), 0);
    assert!(day.ambient_calls.is_empty());

    // Successful request with provider-reported usage settles to real discounted cost.
    assert!(day.reserve_in_flight(200, 6_000, 10_000, 30));
    apply_usage(&mut day, "m", Some("current_thought"), Some("inner_monologue"), Some("vivian"), 300, 150, 4_000, 0);
    day.complete_reservation(6_000, true);
    // Real cost = 300 input + 150 output + 4000/10 cache hit = 850 (not 6000 or 4450).
    assert_eq!(day.ambient_spent(), 850);
    assert_eq!(day.ambient_unreported, 0);
}

/// 把一次模型调用的用量累加到指定日期与模型条目。
fn apply_usage(
    day: &mut DayUsage,
    model: &str,
    task: Option<&str>,
    route: Option<&str>,
    character: Option<&str>,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
) {
    // Provider parsing already removes cached input from `input` when needed.
    let miss = input;

    day.input += input;
    day.output += output;
    day.hit += cache_read;
    day.miss += miss;
    day.cache_creation += cache_write;
    day.requests += 1;

    let entry = day.models.entry(model.to_string()).or_default();
    entry.input += input;
    entry.output += output;
    entry.hit += cache_read;
    entry.miss += miss;
    entry.cache_creation += cache_write;
    entry.requests += 1;
    let task = task.filter(|t| !t.trim().is_empty()).unwrap_or("unattributed");
    let entry = day.tasks.entry(task.to_string()).or_default();
    entry.input += input;
    entry.output += output;
    entry.hit += cache_read;
    entry.miss += miss;
    entry.cache_creation += cache_write;
    entry.requests += 1;
    let route = route.filter(|r| !r.trim().is_empty()).unwrap_or("unattributed");
    let entry = day.route_models.entry(route.to_string()).or_default().entry(model.to_string()).or_default();
    entry.input += input;
    entry.output += output;
    entry.hit += cache_read;
    entry.miss += miss;
    entry.cache_creation += cache_write;
    entry.requests += 1;
    if let Some(char_id) = character.map(str::trim).filter(|c| !c.is_empty()) {
        let entry = day.characters.entry(char_id.to_string()).or_default();
        entry.input += input;
        entry.output += output;
        entry.hit += cache_read;
        entry.miss += miss;
        entry.cache_creation += cache_write;
        entry.requests += 1;
    }
}

/// 记录一次模型调用的 token 用量（异步防抖落盘）。
///
/// `input_tokens` 语义与 `StreamEvent::Usage` 一致：未命中缓存的输入，
/// 缓存读取 / 写入单独计。
pub fn record_usage(
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) {
    let tag = CURRENT_TASK.try_with(Clone::clone).ok();
    record_usage_for_task(tag.as_deref(), model, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens);
}

/// Stream forwarding runs in a spawned task, so it passes the tag explicitly.
pub fn record_usage_for_task(
    task: Option<&str>,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) {
    let route = CURRENT_ROUTE.try_with(Clone::clone).ok();
    record_usage_for_context(task, route.as_deref(), model, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens);
}

/// Spawned stream forwarding passes both attribution dimensions explicitly.
pub fn record_usage_for_context(
    task: Option<&str>, route: Option<&str>, model: &str,
    input_tokens: u64, output_tokens: u64, cache_read_tokens: u64, cache_write_tokens: u64,
) {
    let character = CURRENT_CHARACTER.try_with(Clone::clone).ok();
    record_usage_for_context_with_character(
        task,
        route,
        character.as_deref(),
        model,
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
    );
}

pub fn record_usage_for_context_with_character(
    task: Option<&str>,
    route: Option<&str>,
    character: Option<&str>,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) {
    if input_tokens == 0 && output_tokens == 0 && cache_read_tokens == 0 && cache_write_tokens == 0 {
        return;
    }
    let model = if model.trim().is_empty() { "未归类" } else { model.trim() };
    let key = today_key();
    if let Ok(mut state) = STATE.lock() {
        ensure_loaded(&mut state);
        if state.read_error.is_some() { return; }
        let day = state.cache.days.entry(key).or_default();
        apply_usage(
            day,
            model,
            task,
            route,
            character,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
        );
        schedule_flush();
    }
}

/// 立即落盘（应用退出时调用）。
pub fn flush() {
    if let Ok(state) = STATE.lock() {
        flush_locked(&state);
    }
}

/// 清空所有本地用量记录。
pub fn clear() {
    if let Ok(mut state) = STATE.lock() {
        state.cache = UsageStore::default();
        state.loaded = true;
        state.read_error = None;
        flush_locked(&state);
    }
}

/// 模型用量报表条目。
#[derive(Debug, Clone, Serialize)]
pub struct ModelUsageReport {
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub hit: u64,
    pub miss: u64,
    pub cache_creation: u64,
    pub requests: u64,
}

/// 日用量报表条目。
#[derive(Debug, Clone, Serialize)]
pub struct DayUsageReport {
    pub date: String,
    pub models: Vec<ModelUsageReport>,
    pub tasks: Vec<TaskUsageReport>,
    pub routes: Vec<RouteUsageReport>,
    pub input: u64,
    pub output: u64,
    pub hit: u64,
    pub miss: u64,
    pub cache_creation: u64,
    pub requests: u64,
}

/// 用量报表（近 N 天日汇总 + 模型占比）。
#[derive(Debug, Clone, Serialize)]
pub struct UsageReport {
    pub days: Vec<DayUsageReport>,
    pub models: Vec<ModelUsageReport>,
    pub tasks: Vec<TaskUsageReport>,
    pub routes: Vec<RouteUsageReport>,
    pub read_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskUsageReport {
    pub task: String,
    pub input: u64,
    pub output: u64,
    pub hit: u64,
    pub cache_creation: u64,
    pub requests: u64,
}

/// Route usage includes the actually observed model breakdown, including fallbacks.
#[derive(Debug, Clone, Serialize)]
pub struct RouteUsageReport {
    pub route: String,
    #[serde(flatten)]
    pub usage: ModelUsage,
    pub models: Vec<ModelUsageReport>,
}

fn add_usage(target: &mut ModelUsage, source: &ModelUsage) {
    target.input += source.input;
    target.output += source.output;
    target.hit += source.hit;
    target.miss += source.input;
    target.cache_creation += source.cache_creation;
    target.requests += source.requests;
}

fn model_reports(models: &HashMap<String, ModelUsage>) -> Vec<ModelUsageReport> {
    let mut rows: Vec<_> = models.iter().map(|(model, u)| ModelUsageReport {
        model: model.clone(), input: u.input, output: u.output, hit: u.hit,
        miss: u.input, cache_creation: u.cache_creation, requests: u.requests,
    }).collect();
    rows.sort_by_key(|row| (std::cmp::Reverse(row.input + row.output + row.hit + row.cache_creation), row.model.clone()));
    rows
}

fn task_reports(tasks: &HashMap<String, ModelUsage>) -> Vec<TaskUsageReport> {
    let mut rows: Vec<_> = tasks.iter().map(|(task, u)| TaskUsageReport {
        task: task.clone(), input: u.input, output: u.output, hit: u.hit,
        cache_creation: u.cache_creation, requests: u.requests,
    }).collect();
    rows.sort_by_key(|row| (std::cmp::Reverse(row.input + row.output + row.hit + row.cache_creation), row.task.clone()));
    rows
}

fn route_reports(routes: &HashMap<String, HashMap<String, ModelUsage>>) -> Vec<RouteUsageReport> {
    let mut rows: Vec<_> = routes.iter().map(|(route, models)| {
        let mut usage = ModelUsage::default();
        for model in models.values() { add_usage(&mut usage, model); }
        RouteUsageReport { route: route.clone(), usage, models: model_reports(models) }
    }).collect();
    rows.sort_by_key(|row| (std::cmp::Reverse(row.usage.input + row.usage.output + row.usage.hit + row.usage.cache_creation), row.route.clone()));
    rows
}

fn build_report(store: &UsageStore, keys: Vec<String>, read_error: Option<String>) -> UsageReport {
    let mut day_reports = Vec::with_capacity(keys.len());
    let mut by_model: HashMap<String, ModelUsage> = HashMap::new();
    let mut by_task: HashMap<String, ModelUsage> = HashMap::new();
    let mut by_route: HashMap<String, HashMap<String, ModelUsage>> = HashMap::new();
    for date in keys {
        let empty = DayUsage::default();
        let day = store.days.get(&date).unwrap_or(&empty);
        day_reports.push(DayUsageReport {
            date, input: day.input, output: day.output, hit: day.hit, miss: day.input,
            cache_creation: day.cache_creation, requests: day.requests,
            models: model_reports(&day.models), tasks: task_reports(&day.tasks), routes: route_reports(&day.route_models),
        });
        for (name, usage) in &day.models { add_usage(by_model.entry(name.clone()).or_default(), usage); }
        for (name, usage) in &day.tasks { add_usage(by_task.entry(name.clone()).or_default(), usage); }
        for (route, models) in &day.route_models {
            for (model, usage) in models {
                add_usage(by_route.entry(route.clone()).or_default().entry(model.clone()).or_default(), usage);
            }
        }
    }
    UsageReport { days: day_reports, models: model_reports(&by_model), tasks: task_reports(&by_task), routes: route_reports(&by_route), read_error }
}

/// Query local provider-reported usage; missing dates are unrecorded, not verified zero usage.
pub fn get_usage_report(days: u32) -> UsageReport {
    let keys = (0..days.clamp(1, 365)).rev().map(|i| day_key_offset(i as u64)).collect();
    let Ok(mut state) = STATE.lock() else {
        return build_report(&UsageStore::default(), keys, Some("Local usage store is unavailable".to_string()));
    };
    ensure_loaded(&mut state);
    build_report(&state.cache, keys, state.read_error.clone())
}

#[cfg(test)]
mod attribution_tests {
    use super::*;

    #[test]
    fn cache_and_task_usage_are_counted_once() {
        let mut day = DayUsage::default();
        apply_usage(&mut day, "model", Some("proactive_channel"), Some("simple_judge"), Some("vivian"), 80, 12, 40, 0);
        assert_eq!(day.input, 80);
        assert_eq!(day.hit, 40);
        assert_eq!(day.miss, 80);
        assert_eq!(day.tasks["proactive_channel"].requests, 1);
        assert_eq!(day.tasks["proactive_channel"].input, 80);
        assert_eq!(day.models["model"].requests, 1);
        assert_eq!(day.route_models["simple_judge"]["model"].input, 80);
        assert_eq!(day.characters["vivian"].input, 80);
        assert!(!day.route_models.contains_key("proactive_channel"));
    }

    #[test]
    fn old_usage_files_deserialize_without_task_breakdown() {
        let old = r#"{"days":{"2026-09-29":{"input":5,"output":1,"hit":0,"miss":5,"cache_creation":0,"requests":1,"models":{}}}}"#;
        let usage: UsageStore = serde_json::from_str(old).unwrap();
        assert!(usage.days["2026-09-29"].tasks.is_empty());
        assert!(usage.days["2026-09-29"].route_models.is_empty());
        assert!(usage.days["2026-09-29"].characters.is_empty());
        let report = build_report(&usage, vec!["2026-09-29".into(), "2026-09-30".into()], None);
        assert_eq!(report.days[0].input, 5);
        assert_eq!(report.days[1].requests, 0);
        assert!(report.routes.is_empty(), "Do not infer historical routes");
    }

    #[test]
    fn route_reports_preserve_models_cache_and_daily_totals() {
        let mut store = UsageStore::default();
        let day = store.days.entry("2026-09-30".into()).or_default();
        apply_usage(day, "primary", Some("proactive_message"), Some("chat"), Some("vivian"), 10, 2, 30, 5);
        apply_usage(day, "fallback", Some("proactive_message"), Some("chat"), Some("nana"), 20, 3, 40, 6);
        apply_usage(day, "primary", Some("reflection"), Some("reflection"), Some("vivian"), 50, 4, 0, 0);
        let report = build_report(&store, vec!["2026-09-30".into()], None);
        assert_eq!(report.days[0].requests, 3);
        assert_eq!(report.days[0].cache_creation, 11);
        assert_eq!(store.days["2026-09-30"].characters["vivian"].input, 60);
        assert_eq!(store.days["2026-09-30"].characters["nana"].input, 20);
        let chat = report.routes.iter().find(|row| row.route == "chat").unwrap();
        assert_eq!(chat.usage.requests, 2);
        assert_eq!(chat.usage.input, 30);
        assert_eq!(chat.usage.hit, 70);
        assert_eq!(chat.models.len(), 2);
        assert_eq!(report.days[0].routes.len(), 2);
        let json = serde_json::to_value(chat).unwrap();
        assert_eq!(json["input"], 30);
        assert_eq!(json["cache_creation"], 11);
        assert!(json.get("usage").is_none(), "Keep the frontend report contract flat");
    }

    #[test]
    fn cumulative_usage_snapshots_do_not_multiply_tokens_or_calls() {
        let mut usage = StreamUsageAccumulator::default();
        usage.observe(100, 5, 30, 0);
        usage.observe(100, 10, 30, 0);
        usage.observe(0, 10, 0, 0);
        assert_eq!(usage.tokens, [100, 10, 30, 0]);
        let mut day = DayUsage::default();
        let [input, output, read, write] = usage.tokens;
        apply_usage(&mut day, "model", Some("chat"), Some("chat"), Some("vivian"), input, output, read, write);
        assert_eq!(day.requests, 1);
        assert_eq!(day.input, 100);
        assert_eq!(day.output, 10);
    }

    #[tokio::test]
    async fn route_and_purpose_contexts_are_distinct_and_do_not_leak() {
        with_context("proactive_message", "chat", async {
            assert_eq!(CURRENT_TASK.with(Clone::clone), "proactive_message");
            assert_eq!(CURRENT_ROUTE.with(Clone::clone), "chat");
            with_context("reflection", "reflection", async {
                assert_eq!(CURRENT_ROUTE.with(Clone::clone), "reflection");
            }).await;
            assert_eq!(CURRENT_ROUTE.with(Clone::clone), "chat");
        }).await;
        assert!(CURRENT_ROUTE.try_with(Clone::clone).is_err());
    }
}
