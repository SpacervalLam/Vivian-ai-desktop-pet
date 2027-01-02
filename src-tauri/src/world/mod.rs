//! World —— 真实世界感知层。
//!
//! 让 Vivian 感知真实世界：时间、节气、节日、日出日落、天气、季节。
//! 即使用户未交互，Vivian 也"知道外面在下雨""今天是中秋""太阳快落山了"。
//!
//! 设计原则：
//! - 本地计算优先（时间/节气/节日/日出日落 纯本地，无需网络）
//! - 天气失败即"不知道"，不做时间推断兜底
//! - WorldSnapshot 是轻量可克隆快照，由 WorldStateProvider 缓存与产出

pub mod activity_classifier;
pub mod app_semantics;
pub mod attention;
pub mod desktop_state;
pub mod activity_corpus;
pub mod entity_state;
pub mod events;
pub mod environment_agent;
pub mod environment_input;
pub mod perception;
pub(crate) mod perception_runtime;
pub mod environment_policy;
pub mod interaction_guidance;
pub mod media_semantics;
pub mod topic_window;
pub mod foreground_window;
pub mod foreground_context;
pub mod game_input_policy;
mod game_input;
pub mod geolocation;
pub mod music;
pub mod network_status;
pub mod network_watch;
pub mod state;
pub(crate) mod resource_usage;
pub mod system_metrics;
pub mod time_perception;
pub mod user_behavior;
pub mod volume;
pub mod weather;
pub mod weather_data;

pub use entity_state::{
    ExpectationEngine, ExpectationSource, ExpectedReturn, ReturnClassification, ReturnEvent,
    UserActivity, UserEntitySnapshot, UserEntityState, UserPresence,
};
pub use state::WorldState;
pub use user_behavior::{
    BehaviorEndReason, SharedUserBehaviorLog, UserBehaviorEntry, UserBehaviorLog,
};

use std::sync::atomic::{AtomicBool, Ordering};
use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::config::WorldConfig;

pub use events::{WorldEvent, WorldEventDetector, WorldEventKind};
pub use foreground_context::ForegroundWindowSnapshot;
pub use media_semantics::{MediaKind, MediaVerdict};
pub use music::{MusicSnapshot, MusicSource, PlaybackAction, PlaybackStatus};
pub use network_status::{get_network_status, NetworkStatusSnapshot};
pub use network_watch::subscribe_network_events;
pub use system_metrics::{ProcessMemoryAgg, SystemMetrics, SystemMetricsCollector};
pub use time_perception::{Festival, Season, SolarTerm, TimePerception};
pub use volume::{get_volume, set_mute, set_volume, subscribe_volume_events, VolumeSnapshot};
pub use weather::{WeatherSnapshot, WeatherSource};

/// 世界快照 —— 某一时刻 Vivian 感知到的真实世界
///
/// 所有字段都可序列化，便于注入 prompt 与记忆系统。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldSnapshot {
    /// UTC 时间戳（秒）
    pub timestamp: i64,
    /// 本地时间人类可读串（"2026-07-08 周三 14:30"）
    pub local_time: String,
    /// 本地小时（0-23）
    pub hour: u32,
    /// 星期几（0=周一 ... 6=周日）
    pub weekday: u32,
    pub is_weekend: bool,
    pub season: Season,
    /// 当前节气（若当日处于某节气期间）
    pub solar_term: Option<SolarTerm>,
    /// 今日节日
    pub festival: Option<Festival>,
    /// 日出日落（若配置了经纬度）
    pub sunrise_sunset: Option<SunriseSunset>,
    /// 地理位置（城市/坐标，由定位服务检测或手动配置）
    pub location: Option<LocationSnapshot>,
    /// 天气快照（可能因未配置/获取失败而为 None）
    pub weather: Option<WeatherSnapshot>,
    /// 当前播放的音乐（可能因无播放/获取失败而为 None）
    pub music: Option<MusicSnapshot>,
    /// 系统硬件指标（CPU/内存/网速）
    pub system: Option<SystemMetrics>,
    /// 系统主音量与静音状态
    pub volume: Option<VolumeSnapshot>,
    /// 网络连接状态
    pub network_status: Option<NetworkStatusSnapshot>,
    /// 前台窗口（用户当前正在使用的应用）
    pub foreground_window: Option<ForegroundWindowSnapshot>,
    /// 用户实体在场状态（Present/Away）
    pub user_presence: Option<UserEntitySnapshot>,
    /// 距上次用户交互的秒数（None 表示未知）
    pub seconds_since_last_interaction: Option<f64>,
}

/// 地理位置快照
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocationSnapshot {
    pub latitude: f64,
    pub longitude: f64,
    pub city: Option<String>,
    pub region: Option<String>,
    pub country: Option<String>,
}

/// 日出日落
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SunriseSunset {
    /// 日出本地小时（如 5.7 表示 5:42）
    pub sunrise_hour: f64,
    /// 日落本地小时
    pub sunset_hour: f64,
    /// 当前是否为白天
    pub is_daytime: bool,
}

impl SunriseSunset {
    pub fn sunrise_str(&self) -> String {
        format_hhmm(self.sunrise_hour)
    }
    pub fn sunset_str(&self) -> String {
        format_hhmm(self.sunset_hour)
    }
}

/// 构建 SunriseSunset：优先使用天气 API 返回的日出日落小时，
/// 未配置经纬度或 API 未返回时回退到本地算法。
///
/// 昼夜判断按当前系统本地小时与日出日落小时实时比较：
/// API 的 `is_day` 是 fetch 时刻的快照，且随天气缓存（TTL 默认 1 小时）延迟更新，
/// 直接采用会导致昼夜转换发生在"缓存刷新时刻"而非真实日出/日落时刻，
/// 表现为日出日落提醒在不该出现的时间点触发。实时比较保证转换精确发生在
/// 日出/日落小时（tick 粒度内）。
fn build_sunrise_sunset(
    config: &WorldConfig,
    weather: Option<&WeatherSnapshot>,
    now: &chrono::DateTime<chrono::Local>,
) -> Option<SunriseSunset> {
    if let Some(w) = weather {
        if let (Some(sunrise_hour), Some(sunset_hour)) = (w.sunrise_hour, w.sunset_hour) {
            use chrono::Timelike;
            let hour_f = now.hour() as f64 + now.minute() as f64 / 60.0;
            let is_daytime = hour_f >= sunrise_hour && hour_f < sunset_hour;
            return Some(SunriseSunset {
                sunrise_hour,
                sunset_hour,
                is_daytime,
            });
        }
    }
    if config.latitude.is_some() && config.longitude.is_some() {
        let lat = config.latitude.unwrap();
        let lon = config.longitude.unwrap();
        return time_perception::compute_sunrise_sunset(lat, lon, now);
    }
    None
}

fn format_hhmm(hour: f64) -> String {
    let h = hour.floor() as u32;
    let m = ((hour - h as f64) * 60.0).round() as u32;
    format!("{:02}:{:02}", h, m)
}

/// 世界状态提供者 —— 组合时间感知 + 天气源，产出 WorldSnapshot
///
/// 内部缓存天气（TTL 由配置决定，默认 1 小时），时间感知纯本地实时计算。
pub struct WorldStateProvider {
    /// Shared non-character coordinator; survives individual Brain reinitialization.
    pub environment: Arc<environment_agent::EnvironmentAgent>,
    config: RwLock<WorldConfig>,
    weather_source: RwLock<Option<Arc<WeatherSource>>>,
    /// 缓存的世界快照（每次 snapshot() 时若过期则刷新天气）
    cached_weather: RwLock<Option<WeatherSnapshot>>,
    weather_refresh_lock: tokio::sync::Mutex<()>,
    /// 音乐数据源（SMTC 读取系统当前播放）
    music_source: RwLock<Option<Arc<MusicSource>>>,
    /// 缓存的音乐快照
    cached_music: RwLock<Option<MusicSnapshot>>,
    music_observed_at: std::sync::atomic::AtomicI64,
    /// 媒体语义判别（音乐/视频/语音/直播/游戏），带规则 + LLM + 缓存 + 迟滞
    media_semantics: Arc<media_semantics::MediaSemantics>,
    /// 音乐轮询循环是否已启动（幂等保护）
    music_polling_started: AtomicBool,
    /// 系统指标采集器（Mutex 保护可变 sysinfo 句柄）
    system_collector: parking_lot::Mutex<SystemMetricsCollector>,
    /// 缓存的系统指标快照
    cached_system: RwLock<Option<SystemMetrics>>,
    system_observed_at: std::sync::atomic::AtomicI64,
    /// 系统指标轮询循环是否已启动（幂等保护）
    system_polling_started: AtomicBool,
    /// 缓存的地理位置快照
    cached_location: RwLock<Option<LocationSnapshot>>,
    /// 缓存的音量快照
    cached_volume: RwLock<Option<VolumeSnapshot>>,
    /// 缓存的网络连接状态快照
    cached_network_status: RwLock<Option<NetworkStatusSnapshot>>,
    /// 前台窗口切换监听器（按角色 ID 唯一，由各角色 ActivityJournal 注入）
    ///
    /// 设置保存会重建 Brain。若这里只追加，旧 listener 的闭包会继续持有旧
    /// ActivityJournal / WorldState，导致每次 reinitialize 都永久保留一套角色状态。
    foreground_listeners: RwLock<HashMap<String, ForegroundListener>>,
    /// 用户注意力态势：前台驻留 + 输入节奏 → 桌宠巡游/倚靠线索（跨角色共享）
    attention: Arc<attention::AttentionTracker>,
    /// 注意力采样循环是否已启动（幂等保护）
    attention_started: AtomicBool,
    /// 缓存的用户在场状态快照
    cached_user_presence: RwLock<Option<UserEntitySnapshot>>,
}

/// 前台窗口切换监听器回调签名
pub type ForegroundListener = Arc<dyn Fn(&ForegroundWindowSnapshot) + Send + Sync>;

impl WorldStateProvider {
    pub fn new(config: WorldConfig) -> Self {
        let semantics = Arc::new(app_semantics::AppSemantics::new(
            crate::utils::path::get_user_data_dir()
                .join("world")
                .join("app_semantics.json"),
        ));
        Self {
            environment: Arc::new(environment_agent::EnvironmentAgent::default()),
            config: RwLock::new(config),
            weather_source: RwLock::new(None),
            cached_weather: RwLock::new(None),
            weather_refresh_lock: tokio::sync::Mutex::new(()),
            music_source: RwLock::new(None),
            cached_music: RwLock::new(None),
            music_observed_at: std::sync::atomic::AtomicI64::new(0),
            media_semantics: Arc::new(media_semantics::MediaSemantics::new(
                crate::utils::path::get_user_data_dir()
                    .join("world")
                    .join("media_semantics.json"),
            )),
            music_polling_started: AtomicBool::new(false),
            system_collector: parking_lot::Mutex::new(SystemMetricsCollector::new()),
            cached_system: RwLock::new(None),
            system_observed_at: std::sync::atomic::AtomicI64::new(0),
            system_polling_started: AtomicBool::new(false),
            cached_location: RwLock::new(None),
            cached_volume: RwLock::new(None),
            cached_network_status: RwLock::new(None),
            foreground_listeners: RwLock::new(HashMap::new()),
            attention: Arc::new(attention::AttentionTracker::new(semantics)),
            attention_started: AtomicBool::new(false),
            cached_user_presence: RwLock::new(None),
        }
    }

    /// 注入天气源（由 lib.rs 初始化时调用）
    pub fn set_weather_source(&self, source: Arc<WeatherSource>) {
        *self.weather_source.write() = Some(source);
    }

    /// 检查是否已注入天气源
    pub fn has_weather_source(&self) -> bool {
        self.weather_source.read().is_some()
    }

    /// 注入音乐源（由 lib.rs 初始化时调用）
    pub fn set_music_source(&self, source: Arc<MusicSource>) {
        *self.music_source.write() = Some(source);
    }

    /// 检查是否已注入音乐源
    pub fn has_music_source(&self) -> bool {
        self.music_source.read().is_some()
    }

    /// 设置前台窗口切换监听器（由各角色 Brain 初始化时调用）
    ///
    /// 全局共享的 WorldStateProvider 支持多个监听器，每个角色的 ActivityJournal
    /// 都会收到 title 变化事件，独立记录到各自的 user_behaviors.json。
    /// 回调应保持轻量（避免阻塞事件循环）。
    pub fn set_foreground_listener(
        &self,
        char_id: impl Into<String>,
        listener: ForegroundListener,
    ) {
        self.foreground_listeners
            .write()
            .insert(char_id.into(), listener);
    }

    /// 移除单个角色的前台窗口监听器（卸载角色包时释放其闭包捕获的状态）。
    pub fn remove_foreground_listener(&self, char_id: &str) {
        self.foreground_listeners.write().remove(char_id);
    }

    /// 移除配置中已不存在角色的监听器，释放其闭包捕获的角色状态。
    pub fn retain_foreground_listeners(
        &self,
        active_character_ids: &std::collections::HashSet<String>,
    ) {
        self.foreground_listeners
            .write()
            .retain(|char_id, _| active_character_ids.contains(char_id));
    }

    /// 更新配置（设置窗口保存后调用）
    pub fn update_config(&self, config: WorldConfig) {
        let mut previous = self.config.write();
        if previous.latitude != config.latitude || previous.longitude != config.longitude
            || previous.apple_weather != config.apple_weather || previous.enable_weather != config.enable_weather
        {
            *self.cached_weather.write() = None;
        }
        *previous = config;
    }

    /// 读取当前配置快照
    pub fn config(&self) -> WorldConfig {
        self.config.read().clone()
    }

    /// 同步产出快照（不刷新天气，使用缓存或 None）
    pub fn snapshot(&self, seconds_since_last_interaction: Option<f64>) -> WorldSnapshot {
        let now = chrono::Local::now();
        let config = self.config.read().clone();

        let tp = TimePerception::at(&now, &config);

        let weather = if config.enable_weather {
            self.cached_weather.read().clone()
        } else {
            None
        };

        // 日出日落：优先使用天气 API 返回的时间（更准确、随地理/季节自动更新），
        // 天气不可用或未返回时回退到本地算法计算。
        let sunrise_sunset = build_sunrise_sunset(&config, weather.as_ref(), &now);

        let music = self.cached_music.read().clone();
        let system = self.cached_system.read().clone();
        let location = self.cached_location.read().clone().or_else(|| {
            if config.latitude.is_some() && config.longitude.is_some() {
                Some(LocationSnapshot {
                    latitude: config.latitude.unwrap(),
                    longitude: config.longitude.unwrap(),
                    city: config.city.clone(),
                    region: config.region.clone(),
                    country: config.country.clone(),
                })
            } else {
                None
            }
        });
        let volume = self.cached_volume.read().clone();
        let network_status = self.cached_network_status.read().clone();
        let foreground_window = self.environment.external_foreground();
        let user_presence = self.cached_user_presence.read().clone();

        WorldSnapshot {
            timestamp: now.timestamp(),
            local_time: tp.local_time_str(),
            hour: tp.hour(),
            weekday: tp.weekday(),
            is_weekend: tp.is_weekend(),
            season: tp.season(),
            solar_term: tp.solar_term(),
            festival: tp.festival(),
            sunrise_sunset,
            location,
            weather,
            music,
            system,
            volume,
            network_status,
            foreground_window,
            user_presence,
            seconds_since_last_interaction,
        }
    }

    /// 异步刷新天气缓存（由后台定时调用）
    pub async fn refresh_weather(&self) {
        let _refresh_guard = self.weather_refresh_lock.lock().await;
        let config = self.config.read().clone();
        if !config.enable_weather {
            tracing::debug!("[WorldStateProvider] 天气功能未启用，跳过刷新");
            return;
        }
        let lat = match config.latitude {
            Some(v) => v,
            None => {
                tracing::warn!("[WorldStateProvider] 纬度未配置，跳过天气刷新");
                return;
            }
        };
        let lon = match config.longitude {
            Some(v) => v,
            None => {
                tracing::warn!("[WorldStateProvider] 经度未配置，跳过天气刷新");
                return;
            }
        };

        // 检查缓存是否仍在有效期内
        {
            let cached = self.cached_weather.read();
            if let Some(w) = cached.as_ref() {
                let age = chrono::Utc::now().timestamp() - w.cached_at;
                if age < config.weather_cache_ttl_secs as i64 {
                    tracing::debug!(
                        "[WorldStateProvider] 天气缓存仍有效（年龄 {}s < TTL {}s），跳过刷新",
                        age,
                        config.weather_cache_ttl_secs
                    );
                    return;
                }
            }
        }

        let source = self.weather_source.read().clone();
        if let Some(src) = source {
            tracing::info!(
                "[WorldStateProvider] 开始刷新天气缓存（经纬度: {}, {}）",
                lat,
                lon
            );
            match src.fetch_with_config(lat, lon, &config).await {
                Ok(w) => {
                    let latest = self.config.read();
                    if !latest.enable_weather || latest.latitude != config.latitude || latest.longitude != config.longitude
                        || latest.apple_weather != config.apple_weather { return; }
                    tracing::info!(
                        "[WorldStateProvider] 天气刷新成功: {} {}°C",
                        w.description,
                        w.temperature
                    );
                    *self.cached_weather.write() = Some(w);
                }
                Err(e) => {
                    tracing::warn!("天气获取失败，保持未知状态: {}", e);
                    // 失败即"不知道"，不更新缓存（保留旧数据或 None）
                    // 但若旧数据过旧，清空以免一直用过期数据
                    let stale = {
                        let cached = self.cached_weather.read();
                        cached.as_ref().map_or(false, |w| {
                            chrono::Utc::now().timestamp() - w.cached_at
                                > (config.weather_cache_ttl_secs as i64) * 3
                        })
                    };
                    if stale {
                        tracing::warn!("[WorldStateProvider] 旧天气缓存已过期 3 倍 TTL，清空");
                        *self.cached_weather.write() = None;
                    }
                }
            }
        } else {
            tracing::warn!("[WorldStateProvider] 天气源未注入，无法刷新天气");
        }
    }

    /// 强制清空天气缓存（用户关闭天气功能时调用）
    pub fn clear_weather(&self) {
        *self.cached_weather.write() = None;
    }

    /// 异步刷新音乐缓存（由后台定时调用，读取系统当前播放）
    ///
    /// 无播放或读取失败时缓存为 None（"不知道"）。
    pub async fn refresh_music(&self) {
        let source = self.music_source.read().clone();
        if let Some(src) = source {
            let (snapshot, failed) = match src.fetch().await {
                Ok(snap) => (snap, false),
                Err(e) => {
                    tracing::debug!("[WorldStateProvider] 音乐感知失败，保持未知: {}", e);
                    (None, true)
                }
            };
            *self.cached_music.write() = snapshot.clone();
            if failed {
                self.music_observed_at.store(0, Ordering::Release);
            } else {
                self.music_observed_at.store(chrono::Utc::now().timestamp(), Ordering::Release);
            }
            // 判断当前媒体到底是不是音乐（来源/标题规则 → LLM 仲裁 → 缓存 + 迟滞）。
            let allow_llm = self.config.read().allow_window_llm;
            let foreground = self.environment.external_foreground();
            let foreground_ref = foreground
                .as_ref()
                .map(|window| (window.process.as_str(), window.title.as_str()));
            self.media_semantics
                .observe(snapshot.as_ref(), foreground_ref, allow_llm);
        }
    }

    /// 启动后台音乐感知循环（事件驱动 + 30s 兜底）。
    ///
    /// 订阅 Windows SMTC 事件（会话切换/播放状态/媒体属性变化），
    /// 事件触发时立即刷新；无事件时 30s 兜底刷新一次。
    /// 事件订阅失败则退化为 10s 轮询。
    /// 由 `AtomicBool` 保证幂等：多次调用只启动一个循环。
    pub fn start_music_polling(self: &Arc<Self>, app: tauri::AppHandle) {
        if self
            .music_polling_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let source = self.music_source.read().clone();
        if source.is_none() {
            self.music_polling_started
                .store(false, Ordering::SeqCst);
            return;
        }

        // 媒体判别结果变化时通过 app.emit("media:classified", verdict) 通知前端律动门控。
        self.media_semantics.set_app(app);
        let provider = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            tracing::info!("[MusicWatch] 后台音乐事件监听已启动");
            provider.refresh_music().await;
            let cancel = crate::utils::cancel_token::cancel_token();
            loop {
                if cancel.is_cancelled() {
                    tracing::info!("[MusicWatch] 收到取消信号，退出");
                    return;
                }
                let notify = std::sync::Arc::new(tokio::sync::Notify::new());

                let guard = tokio::task::spawn_blocking({
                    let n = notify.clone();
                    move || crate::world::music::subscribe_smtc_events(n)
                })
                .await
                .unwrap_or(None);

                if guard.is_some() {
                    tokio::select! {
                        _ = notify.notified() => {
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        }
                        _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
                        _ = cancel.cancelled() => return,
                    }
                } else {
                    tokio::select! {
                        _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
                        _ = cancel.cancelled() => return,
                    }
                }

                provider.refresh_music().await;
            }
        });
    }

    /// 刷新系统指标缓存（同步，内部持锁采集）
    pub fn refresh_system(&self) {
        let metrics = self.system_collector.lock().refresh();
        *self.cached_system.write() = Some(metrics);
        self.system_observed_at.store(chrono::Utc::now().timestamp(), Ordering::Release);
    }

    pub(crate) fn observed_system(&self) -> (i64, Option<SystemMetrics>) {
        (self.system_observed_at.load(Ordering::Acquire), self.cached_system.read().clone())
    }

    /// 读取最近一次轮询的系统指标缓存（10s 轮询；缓存为空时同步采集一次）
    ///
    /// 供主动交互（内存压力提醒等）在 tick 中直接查询，无需构造完整 WorldSnapshot。
    pub fn system_metrics(&self) -> Option<SystemMetrics> {
        if let Some(m) = self.cached_system.read().clone() {
            return Some(m);
        }
        self.refresh_system();
        self.cached_system.read().clone()
    }

    /// Lightweight cached observations for the scheduler heartbeat; no collection or prompt context.
    pub fn companion_observation(&self) -> (String, Option<bool>, Option<SystemMetrics>) {
        let process = self.environment.external_foreground().as_ref()
            .map(|window| window.process.clone()).unwrap_or_default();
        let connected = self.cached_network_status.read().as_ref().map(|status| status.connected);
        (process, connected, self.cached_system.read().clone())
    }
    /// Weather UI is independent of the world-perception/prompt switch.
    pub fn weather_for_display(&self) -> Option<WeatherSnapshot> {
        if !self.config.read().enable_weather { return None; }
        self.cached_weather.read().clone()
    }

    pub fn companion_scene(&self) -> (Option<WeatherSnapshot>, Option<MusicSnapshot>) {
        let config = self.config.read();
        if !config.enable { return (None, None); }
        (if config.enable_weather { self.cached_weather.read().clone() } else { None },
            self.cached_music.read().clone())
    }

    /// 当前正在播放的媒体快照（供 chat window 灵动岛展示）。
    ///
    /// 只读缓存，不触发 SMTC 读取。与 [`Self::companion_scene`] 的区别是**不**受
    /// `world.enable` 开关影响：灵动岛是纯展示，不该因为用户关掉「世界感知」就整个黑掉。
    pub fn now_playing(&self) -> Option<MusicSnapshot> {
        self.cached_music.read().clone()
    }

    pub fn desktop_context_for(&self, query: &str, character: Option<&str>) -> Option<String> {
        let now = chrono::Utc::now().timestamp();
        let observed_at = self.music_observed_at.load(Ordering::Acquire);
        let media = if observed_at > 0 && (0..=45).contains(&(now - observed_at)) {
            serde_json::json!({"observed_at":observed_at, "source":"windows_smtc",
                "current":self.now_playing()})
        } else { serde_json::json!({"status":"unknown_or_stale", "observed_at":observed_at}) };
        let existing = desktop_state::relevant_context(query, &desktop_state::WALLPAPER.read(), Some(&media), now);
        let sensory = self.environment.perception.query_context(query, character, now);
        let parts: Vec<_> = existing.into_iter().chain(sensory).collect();
        (!parts.is_empty()).then(||parts.join("\n"))
    }

    /// 按需采集内存占用最高的前 `n` 组进程（按可执行名聚合，排除自身）。
    ///
    /// 内部全量枚举进程，成本约几十到几百毫秒，只允许在系统压力提醒等
    /// 低频、确需进程明细的时刻调用；常规轮询/会话 prompt 一律不走这里。
    pub fn top_memory_processes(&self, n: usize) -> Vec<ProcessMemoryAgg> {
        self.system_collector
            .lock()
            .top_memory_processes(n, std::process::id())
    }

    /// 设置地理位置缓存（由定位命令调用）
    pub fn set_location(&self, loc: LocationSnapshot) {
        *self.cached_location.write() = Some(loc);
    }

    /// 设置用户在场状态缓存（由 Brain 的 proactive tick 调用）
    pub fn set_user_presence(&self, presence: UserEntitySnapshot) {
        *self.cached_user_presence.write() = Some(presence);
    }

    /// 启动后台系统指标轮询循环（CPU/内存/网速，每 10 秒）。
    ///
    /// 感知层（音量/前台窗口/网络状态）由事件驱动，
    /// 分别由 start_volume_events / start_foreground_events / start_network_events 管理。
    /// 由 `AtomicBool` 保证幂等：多次调用只启动一个循环。
    pub fn start_system_polling(self: &Arc<Self>) {
        if self
            .system_polling_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let provider = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            tracing::info!("[SystemPolling] 后台系统指标轮询已启动（10s）");
            provider.refresh_system();
            let _ = tokio::task::spawn_blocking(crate::tools::builtin::wallpaper_tools::refresh_wallpaper_environment).await;
            let cancel = crate::utils::cancel_token::cancel_token();
            loop {
                if cancel.is_cancelled() {
                    tracing::info!("[SystemPolling] 收到取消信号，退出");
                    return;
                }
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
                    _ = cancel.cancelled() => return,
                }
                provider.refresh_system();
                let _ = tokio::task::spawn_blocking(crate::tools::builtin::wallpaper_tools::refresh_wallpaper_environment).await;
            }
        });
    }

    /// 启动音量事件监听循环（IAudioEndpointVolumeCallback + 30s 兜底）。
    pub fn start_volume_events(self: &Arc<Self>, app: tauri::AppHandle) {
        use tauri::Emitter;
        let provider = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            tracing::info!("[VolumeWatch] 音量事件监听已启动");
            // 初始刷新
            let vol = tokio::task::spawn_blocking(get_volume).await.unwrap_or_default();
            *provider.cached_volume.write() = Some(vol.clone());
            let _ = app.emit("system:volume-changed", &vol);

            let cancel = crate::utils::cancel_token::cancel_token();
            loop {
                if cancel.is_cancelled() {
                    tracing::info!("[VolumeWatch] 收到取消信号，退出");
                    return;
                }
                let notify = std::sync::Arc::new(tokio::sync::Notify::new());
                let guard = tokio::task::spawn_blocking({
                    let n = notify.clone();
                    move || subscribe_volume_events(n)
                })
                .await
                .unwrap_or(None);

                if guard.is_some() {
                    tokio::select! {
                        _ = notify.notified() => {
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        }
                        _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
                        _ = cancel.cancelled() => return,
                    }
                } else {
                    tokio::select! {
                        _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
                        _ = cancel.cancelled() => return,
                    }
                }

                let vol = tokio::task::spawn_blocking(get_volume).await.unwrap_or_default();
                *provider.cached_volume.write() = Some(vol.clone());
                let _ = app.emit("system:volume-changed", &vol);
            }
        });
    }

    /// The environment agent owns the shared foreground event stream and its application history.
    pub fn start_foreground_events(self: &Arc<Self>) {
        self.environment.start_foreground_events(Arc::downgrade(self));
        self.start_attention_sampler();
    }

    /// 注入模型路由：只用于「判不出来的应用/媒体」的一次性语义标注，不参与每次采样。
    pub fn set_attention_router(&self, router: crate::providers::ModelRouter) {
        self.media_semantics.set_router(router.clone());
        self.attention.set_router(router);
    }

    /// 当前媒体语义判别（音乐/视频/语音/直播/游戏/未知）。
    pub fn media_verdict(&self) -> MediaVerdict {
        self.media_semantics.verdict()
    }

    /// 媒体语义判别器访问入口（供对话/陪伴反馈按具体快照确认是否为音乐）。
    pub fn media_semantics(&self) -> &Arc<media_semantics::MediaSemantics> {
        &self.media_semantics
    }

    /// 当前用户注意力线索（桌宠巡游/倚靠的行为依据）。
    ///
    /// 世界感知总开关关闭时返回中性线索：桌宠退回原来的固定节拍，不擅自"安静"。
    pub fn pet_attention_cue(&self, now_ms: i64) -> attention::PetCue {
        if !self.config.read().enable {
            self.attention.reset(now_ms);
        }
        self.attention.cue(now_ms)
    }

    pub(crate) fn pet_contact_window(&self, away_threshold_seconds: u64) -> attention::ContactWindow {
        if !self.config.read().enable {
            return attention::ContactWindow::Open;
        }
        let away_threshold = away_threshold_seconds as f64;
        let window = self.attention.contact_window(chrono::Utc::now().timestamp_millis(), away_threshold);
        if window == attention::ContactWindow::FreshOnly
            && !crate::utils::get_system_idle_seconds().is_some_and(|seconds|
                (attention::CONTACT_PAUSE_SECS..=away_threshold).contains(&seconds))
        {
            return attention::ContactWindow::Quiet;
        }
        window
    }

    /// 2 秒一次的低成本输入采样：只读系统空闲秒数，不采集按键内容。
    fn start_attention_sampler(self: &Arc<Self>) {
        if self.attention_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let provider = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            let cancel = crate::utils::cancel_token::cancel_token();
            let mut last = None;
            let mut published = 0;
            loop {
                if cancel.is_cancelled() {
                    return;
                }
                let enabled = provider
                    .upgrade()
                    .is_some_and(|provider| provider.config.read().enable);
                if enabled {
                    let idle = tokio::task::spawn_blocking(crate::utils::get_system_idle_seconds)
                        .await
                        .unwrap_or(None);
                    if let Some(provider) = provider.upgrade() {
                        let now = chrono::Utc::now().timestamp_millis();
                        provider.attention.observe_input_idle(idle, now);
                        let cue = provider.attention.cue(now);
                        let current = (cue.posture, cue.meeting);
                        if last != Some(current) || now - published >= 20_000 {
                            provider.environment.publish_attention(Some(current));
                            published = now;
                            last = Some(current);
                        }
                    }
                } else if let Some(provider) = provider.upgrade() {
                    if last.take().is_some() {
                        provider.attention.reset(chrono::Utc::now().timestamp_millis());
                        provider.environment.publish_attention(None);
                    }
                } else {
                    return;
                }
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
                    _ = cancel.cancelled() => return,
                }
            }
        });
    }

    #[cfg(test)]
    fn update_foreground(&self, window: ForegroundWindowSnapshot) {
        self.update_foreground_at(window, chrono::Utc::now().timestamp_millis());
    }

    pub(crate) fn update_foreground_at(&self, window: ForegroundWindowSnapshot, at: i64) {
        let changed = self.environment.observe_foreground(window.clone(), at);
        let config = self.config.read();
        if config.enable {
            self.attention.observe_foreground(&window.process, &window.title, window.pid, at, config.allow_window_llm);
        }
        drop(config);
        if changed && window.pid != 0 && window.pid != std::process::id() {
            let listeners = self.foreground_listeners.read().clone();
            for listener in listeners.values() { listener(&window); }
        }
    }

    /// 启动网络状态事件监听循环（INetworkListManagerEvents + 60s 兜底）。
    pub fn start_network_events(self: &Arc<Self>) {
        let provider = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            tracing::info!("[NetworkWatch] 网络状态事件监听已启动");
            // 初始刷新
            let ns = tokio::task::spawn_blocking(get_network_status).await.unwrap_or_default();
            *provider.cached_network_status.write() = Some(ns);

            let cancel = crate::utils::cancel_token::cancel_token();
            loop {
                if cancel.is_cancelled() {
                    tracing::info!("[NetworkWatch] 收到取消信号，退出");
                    return;
                }
                let notify = std::sync::Arc::new(tokio::sync::Notify::new());
                let guard = tokio::task::spawn_blocking({
                    let n = notify.clone();
                    move || subscribe_network_events(n)
                })
                .await
                .unwrap_or(None);

                if guard.is_some() {
                    tokio::select! {
                        _ = notify.notified() => {
                            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                        }
                        _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
                        _ = cancel.cancelled() => return,
                    }
                } else {
                    tokio::select! {
                        _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
                        _ = cancel.cancelled() => return,
                    }
                }

                let ns = tokio::task::spawn_blocking(get_network_status).await.unwrap_or_default();
                *provider.cached_network_status.write() = Some(ns);
            }
        });
    }
}

impl Default for WorldStateProvider {
    fn default() -> Self {
        Self::new(WorldConfig::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn weather_display_ignores_perception_switch_but_respects_weather_switch() {
        let mut config = WorldConfig::default();
        config.enable = false;
        let provider = WorldStateProvider::new(config);
        *provider.cached_weather.write() = Some(serde_json::from_value(serde_json::json!({
            "temperature":20,"feels_like":19,"weather_code":3,"description":"cloudy","is_precipitating":false,
            "wind_speed":7,"humidity":60,"weather_source":"Open-Meteo","cached_at":1234
        })).unwrap());
        assert!(provider.companion_scene().0.is_none());
        assert!(provider.weather_for_display().is_some());
        provider.config.write().enable_weather = false;
        assert!(provider.weather_for_display().is_none());
    }

    #[test]
    fn weather_cache_is_invalidated_when_location_or_apple_credentials_change() {
        let provider = WorldStateProvider::default();
        let weather: WeatherSnapshot = serde_json::from_value(serde_json::json!({
            "temperature":20,"feels_like":19,"weather_code":3,"description":"阴","is_precipitating":false,
            "wind_speed":7,"humidity":60,"weather_source":"Open-Meteo","cached_at":1234,
        })).unwrap();
        *provider.cached_weather.write()=Some(weather.clone());
        provider.update_config(provider.config());
        assert!(provider.cached_weather.read().is_some());
        let mut config=provider.config();
        config.latitude=Some(31.2);
        provider.update_config(config);
        assert!(provider.cached_weather.read().is_none());
        *provider.cached_weather.write()=Some(weather);
        let mut config=provider.config();
        config.apple_weather.key_id="new-key".into();
        provider.update_config(config);
        assert!(provider.cached_weather.read().is_none());
    }

    #[test]
    fn foreground_listener_is_replaced_per_character_and_removed_when_inactive() {
        let provider = WorldStateProvider::default();
        let stale_calls = Arc::new(AtomicUsize::new(0));
        let current_calls = Arc::new(AtomicUsize::new(0));
        let removed_calls = Arc::new(AtomicUsize::new(0));

        let calls = Arc::clone(&stale_calls);
        provider.set_foreground_listener(
            "vivian",
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let calls = Arc::clone(&current_calls);
        provider.set_foreground_listener(
            "vivian",
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let calls = Arc::clone(&removed_calls);
        provider.set_foreground_listener(
            "nana",
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
            }),
        );

        let active = ["vivian".to_string()].into_iter().collect();
        provider.retain_foreground_listeners(&active);
        provider.update_foreground(ForegroundWindowSnapshot {
            title: "memory regression test".to_string(),
            process: "test".to_string(),
            pid: 1,
        });

        assert_eq!(stale_calls.load(Ordering::SeqCst), 0);
        assert_eq!(current_calls.load(Ordering::SeqCst), 1);
        assert_eq!(removed_calls.load(Ordering::SeqCst), 0);
    }
}
