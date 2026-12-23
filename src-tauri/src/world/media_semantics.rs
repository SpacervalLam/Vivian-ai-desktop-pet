//! 媒体语义判别 —— 判断系统正在播放的是音乐，还是视频/语音/直播/游戏。
//!
//! Windows SMTC 只告诉我们"有媒体在播放"，但桌宠随音乐律动只应该对**音乐**生效：
//! B 站视频、网课、播客、会议、直播回放同样会注册到 SMTC，不能一律当歌听。本模块分三层：
//!
//! - **规则快速通道** —— 常见音乐/视频/会议/直播/游戏应用与标题线索直接判定，零成本；
//! - **L1 LLM 仲裁** —— 浏览器里的网页标题、来源不明的播放器等规则判不出来时，复用最轻的
//!   `simple_judge` 路由，把来源、标题、艺人、专辑、前台窗口一起交给模型在固定枚举里选一个；
//! - **缓存 + 节流 + 防抖 + 迟滞** —— LLM 结果按「来源 + 标题/艺人/专辑签名」落盘缓存 12 小时，
//!   媒体变化先防抖 1.2 秒再判别，全局冷却 15 秒且同一时刻只允许一个请求在飞；稳定结论带迟滞：
//!   升级为音乐要持续 2.4 秒，降级离开音乐约 1 秒，避免切歌/广告/弹窗瞬间来回抖动。
//!
//! 隐私边界与 `app_semantics` 一致：只读 SMTC 元数据与前台窗口标题/进程名；LLM 调用受
//! `world.allow_window_llm` 开关控制，关闭时只走本地规则，判不出来就保守地当作"未知"
//! （交由前端仅做轻律动或不做动作）。模型不可用或调用失败时静默退回规则结果。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::providers::base::LLMRequest;
use crate::providers::ModelRouter;
use crate::types::response::ChatMessage;
use crate::world::music::{MusicSnapshot, PlaybackStatus};

/// 媒体类型：只区分桌宠需要区分的几类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    /// 歌曲、纯音乐、电台音乐。
    Music,
    /// 电影、剧集、视频站点、视频播放器。
    Video,
    /// 播客、有声书、会议/通话语音。
    Speech,
    /// 直播。
    Live,
    /// 游戏内媒体。
    Game,
    /// 判不出来。
    Unknown,
}

impl MediaKind {
    pub fn is_music(self) -> bool {
        matches!(self, Self::Music)
    }

    pub fn zh(self) -> &'static str {
        match self {
            MediaKind::Music => "音乐",
            MediaKind::Video => "视频",
            MediaKind::Speech => "语音",
            MediaKind::Live => "直播",
            MediaKind::Game => "游戏",
            MediaKind::Unknown => "未知",
        }
    }

    fn from_token(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "music" | "song" | "audio" | "instrumental" => Some(MediaKind::Music),
            "video" | "movie" | "tv" | "episode" => Some(MediaKind::Video),
            "speech" | "podcast" | "audiobook" | "voice" | "meeting" => Some(MediaKind::Speech),
            "live" | "stream" | "livestream" => Some(MediaKind::Live),
            "game" | "gaming" => Some(MediaKind::Game),
            "unknown" | "other" | "none" => Some(MediaKind::Unknown),
            _ => None,
        }
    }
}

/// 判别结果来自哪一层（用于调试面板与日志）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionSource {
    /// 当前没有活跃媒体或尚未判别。
    None,
    Rule,
    Llm,
    Cache,
}

/// 对外暴露的稳定判别结果（Tauri 事件 / 前端门控消费）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaVerdict {
    pub kind: MediaKind,
    pub is_music: bool,
    pub confidence: f32,
    pub decided_by: DecisionSource,
    /// 判别时间（Unix 毫秒）。
    pub updated_at: i64,
}

impl MediaVerdict {
    fn idle(now_ms: i64) -> Self {
        Self {
            kind: MediaKind::Unknown,
            is_music: false,
            confidence: 0.0,
            decided_by: DecisionSource::None,
            updated_at: now_ms,
        }
    }

    fn new(kind: MediaKind, confidence: f32, decided_by: DecisionSource, now_ms: i64) -> Self {
        Self {
            kind,
            is_music: kind.is_music(),
            confidence: confidence.clamp(0.0, 1.0),
            decided_by,
            updated_at: now_ms,
        }
    }
}

// ══════════════════════════════════════════════════════════════════════
// 规则快速通道
// ══════════════════════════════════════════════════════════════════════

/// 明确只放音乐的应用/服务（AUMID 或进程名里的子串）。
const MUSIC_APP_HINTS: &[&str] = &[
    "music", "音乐", "spotify", "cloudmusic", "netease", "网易云", "qqmusic",
    "kugou", "酷狗", "kuwo", "酷我", "foobar", "aimp", "musicbee", "winamp",
    "itunes", "applemusic", "apple music", "soundcloud", "deezer", "tidal",
    "qobuz", "pandora", "sirius", "汽水", "lx-music", "listen1",
];

/// 可能既放歌又放视频的系统播放器：不靠来源硬猜，交给标题线索或 LLM。
const AMBIGUOUS_PLAYER_HINTS: &[&str] = &[
    "zunemusic", "wmplayer", "windows media player", "mediaplayer", "media player",
];

/// 视频/剧集/视频站点应用。
const VIDEO_APP_HINTS: &[&str] = &[
    "potplayer", "vlc", "mpc-hc", "mpc-be", "mpv", "kmplayer", "zunevideo",
    "netflix", "disney", "primevideo", "prime video", "hulu", "hbo max", "peacock",
    "bilibili", "哔哩哔哩", "youtube", "iqiyi", "爱奇艺", "youku", "优酷",
    "tencentvideo", "腾讯视频", "mgtv", "芒果", "douyin", "抖音", "tiktok",
    "kuaishou", "快手", "weibo", "微博", "xiaohongshu", "小红书", "plex",
    "jellyfin", "emby", "kodi", "infuse", "nplayer", "dandanplay", "弹弹play",
    "films & tv", "filmsandtv", "niconico",
];

/// 会议/通话/有声内容应用。
const SPEECH_APP_HINTS: &[&str] = &[
    "zoom", "wemeet", "tencentmeeting", "voov", "webex", "gotomeeting", "teams",
    "microsoft teams", "meet.google", "google meet", "feishu", "lark", "dingtalk",
    "skype", "discord", "audible", "ximalaya", "喜马拉雅", "himalaya", "lazy",
    "懒人听书", "lrt", "podcast", "pocketcasts", "castbox", "overcast",
    "apple podcasts", "蜻蜓fm", "qingting", "荔枝", "lizhi", "得到", "dedao",
    "听书", "有声",
];

/// 直播应用。
const LIVE_APP_HINTS: &[&str] = &[
    "twitch", "douyu", "斗鱼", "huya", "虎牙", "yy语音", "yy live", "afreecatv",
    "抖音直播", "快手直播",
];

/// 游戏平台/游戏内媒体。
const GAME_APP_HINTS: &[&str] = &[
    "steam", "epicgames", "epic games", "battle.net", "battlenet", "wegame",
    "riotclient", "valorant", "league of legends", "genshin", "原神", "starrail",
    "minecraft", "dota2", "cs2", "crossfire",
];

/// 标题里直接出现站点/产品名：几乎可以直接定性。
const MUSIC_TITLE_HINTS: &[&str] = &[
    "网易云音乐", "qq音乐", "酷狗音乐", "酷我音乐", "spotify", "apple music",
    "youtube music", "汽水音乐", "soundcloud", "bandcamp", "deezer", "tidal",
    "qobuz", "music.163.com", "music.youtube.com", "listen1", "lx-music",
];

const VIDEO_SITE_HINTS: &[&str] = &[
    "bilibili", "哔哩哔哩", "youtube", "netflix", "爱奇艺", "iqiyi", "优酷",
    "youku", "腾讯视频", "mgtv", "芒果tv", "抖音", "douyin", "tiktok", "twitch",
    "disney+", "prime video", "hbo", "快手", "kuaishou", "小红书", "xiaohongshu",
    "niconico", "vimeo",
];

const VIDEO_GENERIC_HINTS: &[&str] = &[
    "完整版", "预告", "纪录片", "电影", "电视剧", "番剧", "动漫", "综艺",
    "公开课", "教程", "录播", "直播回放", "解说", "实况", "vlog", "花絮",
    "幕后", "reaction", "gameplay", "walkthrough", "full movie",
    "official video", "music video", "1080p", "720p", "4k",
];

const SPEECH_TITLE_HINTS: &[&str] = &[
    "播客", "podcast", "有声书", "有声小说", "评书", "相声", "听书",
    "讲座", "课程", "会议", "webinar", "ted talk", "庭审", "audible",
];

const LIVE_TITLE_HINTS: &[&str] = &[
    "直播", "live stream", "livestream", "twitch", "斗鱼", "虎牙", "youtube live",
];

fn normalize_source(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    lower.strip_suffix(".exe").unwrap_or(lower.as_str()).to_string()
}

fn is_ambiguous_player(src: &str) -> bool {
    AMBIGUOUS_PLAYER_HINTS.iter().any(|h| src.contains(h))
}

fn kind_from_source(src: &str) -> Option<MediaKind> {
    if src.is_empty() || is_ambiguous_player(src) {
        return None;
    }
    if MUSIC_APP_HINTS.iter().any(|h| src.contains(h)) {
        return Some(MediaKind::Music);
    }
    if SPEECH_APP_HINTS.iter().any(|h| src.contains(h)) {
        return Some(MediaKind::Speech);
    }
    if LIVE_APP_HINTS.iter().any(|h| src.contains(h)) {
        return Some(MediaKind::Live);
    }
    if VIDEO_APP_HINTS.iter().any(|h| src.contains(h)) {
        return Some(MediaKind::Video);
    }
    if GAME_APP_HINTS.iter().any(|h| src.contains(h)) {
        return Some(MediaKind::Game);
    }
    None
}

/// 浏览器 / 通用运行时：进程名只说明"里面能装什么"，标题才说明"现在在放什么"。
fn is_container_source(src: &str) -> bool {
    if src.trim().is_empty() {
        return true;
    }
    let s = src.trim().strip_suffix(".exe").unwrap_or(src.trim());
    matches!(
        s,
        "chrome" | "google chrome" | "firefox" | "msedge" | "edge" | "brave" | "arc"
            | "opera" | "vivaldi" | "chromium" | "360se" | "360chrome" | "qqbrowser"
            | "sogouexplorer" | "electron" | "java" | "javaw" | "python" | "python3"
            | "node" | "dotnet"
    ) || s.contains("chrome")
        || s.contains("msedge")
        || s.contains("firefox")
        || s.contains("brave")
        || s.contains("vivaldi")
        || s.contains("electron")
        || s.contains("webview")
}

fn has_any(title: &str, hints: &[&str]) -> bool {
    hints.iter().any(|hint| title.contains(hint))
}

fn has_music_title_hint(title: &str) -> bool {
    has_any(title, MUSIC_TITLE_HINTS)
}

fn has_live_hint(title: &str) -> bool {
    has_any(title, LIVE_TITLE_HINTS)
}

fn has_speech_hint(title: &str) -> bool {
    has_any(title, SPEECH_TITLE_HINTS)
}

fn has_strong_video_hint(title: &str) -> bool {
    has_any(title, VIDEO_SITE_HINTS)
}

fn has_generic_video_hint(title: &str) -> bool {
    has_any(title, VIDEO_GENERIC_HINTS) || has_episode_marker(title)
}

/// 标题里出现"第 12 集/话/期"、"S01E02"、"EP3"、"Episode 4" 这类分集信号。
fn has_episode_marker(title: &str) -> bool {
    // 中文：必须"第 + 数字/中文数字 + 集/话/期"，避免把"第一次的期待"之类歌名误判成分集。
    if let Some(pos) = title.find('第') {
        let mut saw_number = false;
        for (steps, ch) in title[pos + '第'.len_utf8()..].chars().enumerate() {
            if steps >= 8 {
                break;
            }
            if ch.is_whitespace() {
                continue;
            }
            if ch.is_ascii_digit()
                || matches!(
                    ch,
                    '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九' | '十'
                        | '百' | '千' | '零' | '〇' | '两'
                )
            {
                saw_number = true;
                continue;
            }
            if saw_number && matches!(ch, '集' | '话' | '期') {
                return true;
            }
            break;
        }
    }
    // 英文：s01e02 / ep.3 / episode 4
    let chars: Vec<char> = title.chars().collect();
    for i in 0..chars.len() {
        if chars[i] == 's'
            && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())
            && chars.get(i + 2).is_some_and(|c| c.is_ascii_digit())
            && chars.get(i + 3) == Some(&'e')
            && chars.get(i + 4).is_some_and(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    for pattern in ["episode ", "ep.", "ep "] {
        if let Some(pos) = title.find(pattern) {
            let after: String = title[pos + pattern.len()..].chars().take(4).collect();
            if after.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

/// 纯规则判定。返回 `None` 表示规则无法定性，需要 LLM 或保守地当"未知"。
fn rule_verdict(
    snapshot: &MusicSnapshot,
    foreground: Option<(&str, &str)>,
) -> Option<(MediaKind, f32)> {
    let src = normalize_source(&snapshot.source_app);
    let raw_title = snapshot.title.trim().to_lowercase();
    // 媒体元数据标题为空时，前台窗口标题（如浏览器标签）可补充语境。
    let title = if raw_title.is_empty() {
        foreground
            .map(|(_, fg_title)| fg_title.trim().to_lowercase())
            .unwrap_or_default()
    } else {
        raw_title
    };
    let has_artist = !snapshot.artist.trim().is_empty();

    if let Some(kind) = kind_from_source(&src) {
        return match kind {
            MediaKind::Music => {
                // 音乐应用里也会播播客/有声书（"第 12 期"之类分集标题），不能一律当歌。
                if has_speech_hint(&title) || has_episode_marker(&title) {
                    return Some((MediaKind::Speech, 0.82));
                }
                // 音乐应用里放分集/视频时（如带视频的播客页），交给视频或 LLM。
                if !has_artist && (has_generic_video_hint(&title) || has_strong_video_hint(&title)) {
                    return Some((MediaKind::Video, 0.78));
                }
                if title.is_empty() && !has_artist {
                    return None;
                }
                Some((MediaKind::Music, if has_artist { 0.92 } else { 0.72 }))
            }
            other => Some((other, 0.9)),
        };
    }

    // 来源不明确（浏览器 / 新播放器 / 未知应用）：看标题与元数据
    let container = is_container_source(&src);
    if has_music_title_hint(&title) {
        return Some((MediaKind::Music, if has_artist { 0.9 } else { 0.84 }));
    }
    if has_live_hint(&title) {
        return Some((MediaKind::Live, 0.84));
    }
    if has_speech_hint(&title) {
        return Some((MediaKind::Speech, 0.84));
    }
    if has_strong_video_hint(&title) {
        return Some((MediaKind::Video, 0.84));
    }
    if (container || !has_artist) && has_generic_video_hint(&title) {
        return Some((MediaKind::Video, 0.8));
    }
    // 有艺人/专辑信息但来源未知：不硬猜，交给 LLM。
    None
}

// ══════════════════════════════════════════════════════════════════════
// 迟滞（hysteresis）：稳定结论才切换，避免切歌瞬间来回抖动
// ══════════════════════════════════════════════════════════════════════

/// 升级为音乐需要持续这么久。
const MUSIC_ENABLE_STABLE_MS: i64 = 2_400;
/// 从音乐降级到其他类型约 1 秒即可生效。
const MUSIC_DISABLE_STABLE_MS: i64 = 1_000;
/// 非音乐类型之间的切换（如 视频↔语音）也保持短迟滞。
const OTHER_STABLE_MS: i64 = 1_000;

#[derive(Debug, Clone)]
struct Candidate {
    kind: MediaKind,
    confidence: f32,
    source: DecisionSource,
    since_ms: i64,
}

/// 决策稳定器：把每次候选判别过滤成带迟滞的稳定结论。
#[derive(Debug, Clone)]
struct VerdictTracker {
    stable: MediaVerdict,
    candidate: Option<Candidate>,
}

impl VerdictTracker {
    fn new(now_ms: i64) -> Self {
        Self {
            stable: MediaVerdict::idle(now_ms),
            candidate: None,
        }
    }

    fn reset(&mut self, now_ms: i64) {
        self.stable = MediaVerdict::idle(now_ms);
        self.candidate = None;
    }

    fn clear_candidate(&mut self) {
        self.candidate = None;
    }

    fn threshold_for(&self, target: MediaKind) -> i64 {
        if target == MediaKind::Music {
            MUSIC_ENABLE_STABLE_MS
        } else if self.stable.kind == MediaKind::Music {
            MUSIC_DISABLE_STABLE_MS
        } else {
            OTHER_STABLE_MS
        }
    }

    /// 喂入一个候选判别。
    ///
    /// 返回 `(当前稳定判决, 稳定类型是否发生切换, 距离可结算还需等待的毫秒数)`。
    fn feed(
        &mut self,
        kind: MediaKind,
        confidence: f32,
        source: DecisionSource,
        since_ms: i64,
        now_ms: i64,
    ) -> (MediaVerdict, bool, Option<i64>) {
        let confidence = confidence.clamp(0.0, 1.0);
        if kind == self.stable.kind {
            if kind != MediaKind::Unknown {
                self.stable.confidence = confidence;
                self.stable.decided_by = source;
                self.stable.updated_at = now_ms;
            }
            self.candidate = None;
            return (self.stable.clone(), false, None);
        }

        match &mut self.candidate {
            Some(candidate) if candidate.kind == kind => {
                candidate.confidence = confidence;
                candidate.source = source;
                candidate.since_ms = candidate.since_ms.min(since_ms);
            }
            _ => {
                self.candidate = Some(Candidate {
                    kind,
                    confidence,
                    source,
                    since_ms,
                });
            }
        }

        let threshold = self.threshold_for(kind);
        let candidate = self.candidate.as_ref().expect("candidate exists");
        let elapsed = now_ms.saturating_sub(candidate.since_ms);
        if elapsed >= threshold {
            let candidate = self.candidate.take().expect("candidate exists");
            self.stable = MediaVerdict::new(candidate.kind, candidate.confidence, candidate.source, now_ms);
            (self.stable.clone(), true, None)
        } else {
            (self.stable.clone(), false, Some(threshold - elapsed))
        }
    }

    /// 定时器到点后尝试提升当前候选；未到时间则返回剩余等待。
    fn settle(&mut self, now_ms: i64) -> (MediaVerdict, bool, Option<i64>) {
        let Some(candidate) = self.candidate.clone() else {
            return (self.stable.clone(), false, None);
        };
        let threshold = self.threshold_for(candidate.kind);
        let elapsed = now_ms.saturating_sub(candidate.since_ms);
        if elapsed >= threshold {
            self.candidate = None;
            self.stable = MediaVerdict::new(candidate.kind, candidate.confidence, candidate.source, now_ms);
            (self.stable.clone(), true, None)
        } else {
            (self.stable.clone(), false, Some(threshold - elapsed))
        }
    }
}

// ══════════════════════════════════════════════════════════════════════
// 缓存（含 LLM 结果）
// ══════════════════════════════════════════════════════════════════════

/// 已定性的缓存有效期 12 小时：同一首歌/同一部剧今天再播不用重复问模型。
const KNOWN_TTL_MS: i64 = 12 * 60 * 60 * 1000;
/// 判不出来时缓存短一些，留机会下次重新判断。
const UNKNOWN_TTL_MS: i64 = 2 * 60 * 60 * 1000;
/// 全局冷却：两次 LLM 判别之间至少间隔 15 秒。
const LLM_COOLDOWN_MS: i64 = 15_000;
/// 媒体变化后的防抖时间：先等元数据稳定，再进入判别。
const DEBOUNCE_MS: u64 = 1_200;
/// 缓存条目上限。
const MAX_ENTRIES: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedEntry {
    kind: MediaKind,
    confidence: f32,
    at_ms: i64,
    ttl_ms: i64,
}

impl CachedEntry {
    fn fresh(&self, now_ms: i64) -> bool {
        now_ms.saturating_sub(self.at_ms) <= self.ttl_ms
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheFile {
    entries: HashMap<String, CachedEntry>,
}

struct RuntimeState {
    /// 当前正在评估的媒体身份（缓存键）；无播放时为 None。
    identity: Option<String>,
    /// 当前媒体身份首次被观测到的时间（用作稳定时长起点）。
    pending_since_ms: i64,
    tracker: VerdictTracker,
}

/// 媒体语义判别器：SMTC 快照 + 前台窗口 → 音乐/视频/语音/直播/游戏/未知。
pub struct MediaSemantics {
    cache: RwLock<HashMap<String, CachedEntry>>,
    path: PathBuf,
    router: RwLock<Option<ModelRouter>>,
    app: RwLock<Option<tauri::AppHandle>>,
    in_flight: AtomicBool,
    last_llm_at: AtomicI64,
    runtime: RwLock<RuntimeState>,
}

impl MediaSemantics {
    pub fn new(path: PathBuf) -> Self {
        let cache = crate::utils::fs::load_json_or_backup::<CacheFile>(&path)
            .map(|file| file.entries)
            .unwrap_or_default();
        Self {
            cache: RwLock::new(cache),
            path,
            router: RwLock::new(None),
            app: RwLock::new(None),
            in_flight: AtomicBool::new(false),
            last_llm_at: AtomicI64::new(0),
            runtime: RwLock::new(RuntimeState {
                identity: None,
                pending_since_ms: 0,
                tracker: VerdictTracker::new(now_ms()),
            }),
        }
    }

    pub fn set_router(&self, router: ModelRouter) {
        *self.router.write() = Some(router);
    }

    pub fn set_app(&self, app: tauri::AppHandle) {
        *self.app.write() = Some(app);
    }

    /// 当前稳定判别（不触发采集/请求）。
    pub fn verdict(&self) -> MediaVerdict {
        self.runtime.read().tracker.stable.clone()
    }

    /// 如果快照恰好是当前已判别的媒体，返回其稳定类型；用于把判决与具体快照绑定，
    /// 避免媒体已切换但新判别还没完成时沿用上一条的结论。
    pub fn verdict_for(&self, snapshot: &MusicSnapshot) -> Option<MediaKind> {
        let identity = cache_key(snapshot);
        let runtime = self.runtime.read();
        (runtime.identity.as_deref() == Some(identity.as_str()))
            .then(|| runtime.tracker.stable.kind)
    }

    /// 该快照是否已被确认为音乐。
    pub fn confirms_music(&self, snapshot: &MusicSnapshot) -> bool {
        self.verdict_for(snapshot) == Some(MediaKind::Music)
    }

    /// 观测一次当前媒体快照（由 `refresh_music` 调用）。
    ///
    /// 媒体身份变化时先防抖，再走「缓存 → 规则 → LLM」；返回当前稳定判别。
    pub fn observe(
        self: &Arc<Self>,
        snapshot: Option<&MusicSnapshot>,
        foreground: Option<(&str, &str)>,
        allow_llm: bool,
    ) -> MediaVerdict {
        let now = now_ms();
        let active = snapshot.filter(|s| s.status == PlaybackStatus::Playing && !is_empty_media(s));
        let Some(snapshot) = active else {
            let changed = {
                let mut runtime = self.runtime.write();
                let previous = runtime.tracker.stable.kind;
                runtime.identity = None;
                runtime.pending_since_ms = 0;
                runtime.tracker.reset(now);
                previous != MediaKind::Unknown
            };
            let verdict = self.verdict();
            if changed {
                self.emit(&verdict);
            }
            return verdict;
        };

        let identity = cache_key(snapshot);
        let changed_identity = {
            let mut runtime = self.runtime.write();
            if runtime.identity.as_deref() == Some(identity.as_str()) {
                false
            } else {
                runtime.identity = Some(identity.clone());
                runtime.pending_since_ms = now;
                runtime.tracker.clear_candidate();
                true
            }
        };
        if !changed_identity {
            return self.verdict();
        }

        let foreground = foreground.map(|(process, title)| (process.to_string(), title.to_string()));
        let this = Arc::clone(self);
        let snapshot = snapshot.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(DEBOUNCE_MS)).await;
            this.evaluate(&identity, &snapshot, foreground.as_ref(), allow_llm, true);
        });
        self.verdict()
    }

    /// 防抖结束后的正式判别：缓存 → 规则 → LLM。
    fn evaluate(
        self: &Arc<Self>,
        identity: &str,
        snapshot: &MusicSnapshot,
        foreground: Option<&(String, String)>,
        allow_llm: bool,
        allow_retry: bool,
    ) {
        let (still_current, since_ms) = {
            let runtime = self.runtime.read();
            (
                runtime.identity.as_deref() == Some(identity),
                runtime.pending_since_ms,
            )
        };
        if !still_current {
            return;
        }
        let now = now_ms();

        if let Some(entry) = self
            .cache
            .read()
            .get(identity)
            .filter(|entry| entry.fresh(now))
            .cloned()
        {
            self.apply(identity, entry.kind, entry.confidence, DecisionSource::Cache, since_ms, now);
            return;
        }

        let fg_ref = foreground.map(|(process, title)| (process.as_str(), title.as_str()));
        if let Some((kind, confidence)) = rule_verdict(snapshot, fg_ref) {
            self.apply(identity, kind, confidence, DecisionSource::Rule, since_ms, now);
            return;
        }

        if !allow_llm || self.router.read().is_none() {
            self.apply(identity, MediaKind::Unknown, 0.0, DecisionSource::None, since_ms, now);
            return;
        }

        if self.in_flight.swap(true, Ordering::AcqRel) {
            self.apply(identity, MediaKind::Unknown, 0.0, DecisionSource::None, since_ms, now);
            if allow_retry {
                self.schedule_retry(identity, snapshot, foreground, now);
            }
            return;
        }
        let last_llm_at = self.last_llm_at.load(Ordering::Acquire);
        if now.saturating_sub(last_llm_at) < LLM_COOLDOWN_MS {
            self.in_flight.store(false, Ordering::Release);
            self.apply(identity, MediaKind::Unknown, 0.0, DecisionSource::None, since_ms, now);
            if allow_retry {
                self.schedule_retry(identity, snapshot, foreground, now);
            }
            return;
        }
        let Some(router) = self.router.read().clone() else {
            self.in_flight.store(false, Ordering::Release);
            self.apply(identity, MediaKind::Unknown, 0.0, DecisionSource::None, since_ms, now);
            return;
        };
        self.last_llm_at.store(now, Ordering::Release);

        // LLM 返回前先保守当作未知，避免把视频/语音误当音乐。
        self.apply(identity, MediaKind::Unknown, 0.0, DecisionSource::None, since_ms, now);

        let this = Arc::clone(self);
        let identity_owned = identity.to_string();
        let snapshot_owned = snapshot.clone();
        let foreground_owned = foreground.cloned();
        tauri::async_runtime::spawn(async move {
            let result = classify_with_llm(&router, &snapshot_owned, foreground_owned.as_ref()).await;
            this.in_flight.store(false, Ordering::Release);
            let Some((kind, confidence)) = result else { return; };
            this.remember(&identity_owned, kind, confidence);
            this.finish_llm(&identity_owned, kind, confidence);
        });
    }

    fn schedule_retry(
        self: &Arc<Self>,
        identity: &str,
        snapshot: &MusicSnapshot,
        foreground: Option<&(String, String)>,
        now_ms: i64,
    ) {
        let elapsed = now_ms.saturating_sub(self.last_llm_at.load(Ordering::Acquire));
        let wait = (LLM_COOLDOWN_MS - elapsed).clamp(1_000, LLM_COOLDOWN_MS) as u64;
        let this = Arc::clone(self);
        let identity = identity.to_string();
        let snapshot = snapshot.clone();
        let foreground = foreground.cloned();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            this.evaluate(&identity, &snapshot, foreground.as_ref(), true, false);
        });
    }

    fn finish_llm(self: &Arc<Self>, identity: &str, kind: MediaKind, confidence: f32) {
        let (still_current, since_ms) = {
            let runtime = self.runtime.read();
            (
                runtime.identity.as_deref() == Some(identity),
                runtime.pending_since_ms,
            )
        };
        if !still_current {
            return;
        }
        self.apply_verdict(identity, kind, confidence, DecisionSource::Llm, since_ms, now_ms());
    }

    fn apply(
        self: &Arc<Self>,
        identity: &str,
        kind: MediaKind,
        confidence: f32,
        source: DecisionSource,
        since_ms: i64,
        now_ms: i64,
    ) {
        self.apply_verdict(identity, kind, confidence, source, since_ms, now_ms);
    }

    fn apply_verdict(
        self: &Arc<Self>,
        identity: &str,
        kind: MediaKind,
        confidence: f32,
        source: DecisionSource,
        since_ms: i64,
        now_ms: i64,
    ) {
        let (verdict, changed, wake) = {
            let mut runtime = self.runtime.write();
            if runtime.identity.as_deref() != Some(identity) {
                return;
            }
            runtime.tracker.feed(kind, confidence, source, since_ms, now_ms)
        };
        if changed {
            self.emit(&verdict);
        }
        if let Some(delay) = wake {
            let delay = delay.clamp(50, 5_000) as u64;
            let this = Arc::clone(self);
            let identity = identity.to_string();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                this.settle(&identity);
            });
        }
    }

    fn settle(self: &Arc<Self>, identity: &str) {
        let now = now_ms();
        let (verdict, changed, wake) = {
            let mut runtime = self.runtime.write();
            if runtime.identity.as_deref() != Some(identity) {
                return;
            }
            runtime.tracker.settle(now)
        };
        if changed {
            self.emit(&verdict);
        }
        if let Some(delay) = wake {
            let delay = delay.clamp(50, 5_000) as u64;
            let this = Arc::clone(self);
            let identity = identity.to_string();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                this.settle(&identity);
            });
        }
    }

    fn emit(&self, verdict: &MediaVerdict) {
        use tauri::Emitter;
        tracing::debug!(
            "[MediaSemantics] 媒体判别 → {}（{:.2}，{:?}）",
            verdict.kind.zh(),
            verdict.confidence,
            verdict.decided_by
        );
        let app = self.app.read().clone();
        if let Some(app) = app {
            let _ = app.emit("media:classified", verdict);
        }
    }

    fn remember(&self, identity: &str, kind: MediaKind, confidence: f32) {
        let entry = CachedEntry {
            kind,
            confidence: confidence.clamp(0.0, 1.0),
            at_ms: now_ms(),
            ttl_ms: if kind == MediaKind::Unknown { UNKNOWN_TTL_MS } else { KNOWN_TTL_MS },
        };
        let mut cache = self.cache.write();
        if cache.len() >= MAX_ENTRIES && !cache.contains_key(identity) {
            let now = now_ms();
            cache.retain(|_, entry| entry.fresh(now));
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, entry)| entry.at_ms)
                .map(|(key, _)| key.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(identity.to_string(), entry);
        let snapshot = CacheFile {
            entries: cache.clone(),
        };
        drop(cache);
        if let Ok(json) = serde_json::to_string_pretty(&snapshot) {
            let _ = crate::utils::fs::write_atomic(&self.path, &json);
        }
    }

    #[cfg(test)]
    fn cached(&self, identity: &str) -> Option<MediaKind> {
        self.cache.read().get(identity).map(|entry| entry.kind)
    }
}

fn is_empty_media(snapshot: &MusicSnapshot) -> bool {
    snapshot.title.trim().is_empty()
        && snapshot.artist.trim().is_empty()
        && snapshot.source_app.trim().is_empty()
}

/// 缓存键：来源 + 归一化标题/艺人/专辑签名。
fn cache_key(snapshot: &MusicSnapshot) -> String {
    format!(
        "{}|{}|{}|{}",
        normalize_source(&snapshot.source_app),
        title_signature(&snapshot.title),
        title_signature(&snapshot.artist),
        title_signature(&snapshot.album),
    )
}

/// 归一化标题：小写字母/汉字保留，数字与标点去掉，避免"第 12 集 / 第 13 集"各占一条缓存。
fn title_signature(title: &str) -> String {
    let mut out = String::with_capacity(64);
    let mut pending_space = false;
    for ch in title.to_lowercase().chars() {
        if ch.is_alphanumeric() {
            if ch.is_numeric() {
                continue;
            }
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
            if out.chars().count() >= 64 {
                break;
            }
        } else {
            pending_space = true;
        }
    }
    let normalized = out.trim().to_string();
    if normalized.is_empty() {
        // 纯数字/符号标题（如曲目 "1"）保留原文，避免互相撞键。
        title.trim().to_lowercase().chars().take(64).collect()
    } else {
        normalized
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// ══════════════════════════════════════════════════════════════════════
// L1: LLM 仲裁（复用 simple_judge 最轻路由）
// ══════════════════════════════════════════════════════════════════════

const SYSTEM_PROMPT: &str = "You decide whether the media currently playing on a user's computer is music, so a desktop companion can decide whether to dance to it.\n\
Return strict JSON: {\"kind\":\"...\",\"confidence\":0.0-1.0}\n\
kind must be one of: music, video, speech, live, game, unknown.\n\
Judge from the source app, media title, artist, album, and foreground window together.\n\
Video sites and video players, TV episodes, movies, tutorials, vlogs and livestreams are NOT music even when an uploader or artist name is present. Podcasts, audiobooks, readings, voice calls and meetings are speech. Only songs, instrumental tracks, DJ mixes and radio music count as music. If the evidence is vague (generic title, no artist, unknown app), answer unknown. Never guess a person's identity and never explain.";

async fn classify_with_llm(
    router: &ModelRouter,
    snapshot: &MusicSnapshot,
    foreground: Option<&(String, String)>,
) -> Option<(MediaKind, f32)> {
    let mut payload = serde_json::json!({
        "source_app": snapshot.source_app.chars().take(160).collect::<String>(),
        "title": snapshot.title.chars().take(160).collect::<String>(),
        "artist": snapshot.artist.chars().take(120).collect::<String>(),
        "album": snapshot.album.chars().take(120).collect::<String>(),
        "status": snapshot.status.as_str(),
    });
    if let Some((process, title)) = foreground {
        payload["foreground_process"] = serde_json::json!(process.chars().take(80).collect::<String>());
        payload["foreground_title"] = serde_json::json!(title.chars().take(160).collect::<String>());
    }
    let request = LLMRequest::new(
        "simple_judge",
        vec![
            ChatMessage::system(SYSTEM_PROMPT),
            ChatMessage::user(payload.to_string()),
        ],
    )
    .without_framework_instructions()
    .with_temperature(0.0)
    .with_max_tokens(120)
    .with_reasoning(false)
    .with_usage_tag("media_semantics");

    let raw = match tokio::time::timeout(Duration::from_secs(8), router.generate(request)).await {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => {
            tracing::debug!("[MediaSemantics] LLM 判别失败：{}", error);
            return None;
        }
        Err(_) => {
            tracing::debug!("[MediaSemantics] LLM 判别超时");
            return None;
        }
    };
    parse_classification(&raw)
}

fn parse_classification(raw: &str) -> Option<(MediaKind, f32)> {
    let trimmed = raw.trim();
    let json = trimmed
        .find('{')
        .and_then(|start| trimmed.rfind('}').map(|end| &trimmed[start..=end]))?;
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let token = value
        .get("kind")
        .or_else(|| value.get("class"))
        .and_then(|v| v.as_str())?;
    let kind = MediaKind::from_token(token)?;
    let confidence = value.get("confidence").and_then(|v| v.as_f64()).unwrap_or(0.6);
    Some((kind, confidence as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(source_app: &str, title: &str, artist: &str, album: &str) -> MusicSnapshot {
        MusicSnapshot {
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            status: PlaybackStatus::Playing,
            source_app: source_app.to_string(),
            artwork_data_url: None,
        }
    }

    #[test]
    fn music_apps_with_artist_are_music() {
        let spotify = snapshot(
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
            "晴天",
            "周杰伦",
            "叶惠美",
        );
        assert_eq!(rule_verdict(&spotify, None), Some((MediaKind::Music, 0.92)));
        let netease = snapshot("cloudmusic.exe", "夜曲", "周杰伦", "");
        assert_eq!(rule_verdict(&netease, None), Some((MediaKind::Music, 0.92)));

        // 音乐应用里的分集内容（播客）不当歌；歌名里的"第一次的期待"不能被误判成分集。
        let podcast = snapshot("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "第12期 聊聊新专辑", "", "");
        assert_eq!(rule_verdict(&podcast, None), Some((MediaKind::Speech, 0.82)));
        let song_named_di = snapshot("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "第一次的期待", "某人", "");
        assert_eq!(rule_verdict(&song_named_di, None), Some((MediaKind::Music, 0.92)));
    }

    #[test]
    fn video_meeting_and_game_sources_are_not_music() {
        assert_eq!(
            rule_verdict(&snapshot("PotPlayerMini64.exe", "三体 第12集", "", ""), None),
            Some((MediaKind::Video, 0.9))
        );
        assert_eq!(
            rule_verdict(&snapshot("wemeetapp.exe", "周会", "", ""), None),
            Some((MediaKind::Speech, 0.9))
        );
        assert_eq!(
            rule_verdict(&snapshot("steamwebhelper.exe", "商店", "", ""), None),
            Some((MediaKind::Game, 0.9))
        );
    }

    #[test]
    fn browser_title_clues_decide_or_defer_to_llm() {
        let music_tab = snapshot(
            "chrome.exe",
            "晴天 - 周杰伦 - 网易云音乐",
            "周杰伦",
            "",
        );
        assert_eq!(rule_verdict(&music_tab, None), Some((MediaKind::Music, 0.9)));

        let bilibili = snapshot(
            "msedge.exe",
            "【4K】某人剪辑教程 第3集_哔哩哔哩_bilibili",
            "up主",
            "",
        );
        assert_eq!(rule_verdict(&bilibili, None), Some((MediaKind::Video, 0.84)));

        // 网页标题没有信息时不该硬猜。
        let blank = snapshot("chrome.exe", "新标签页", "", "");
        assert_eq!(rule_verdict(&blank, None), None);

        // 元数据标题为空时用前台窗口标题补充判断。
        let empty = snapshot("chrome.exe", "", "", "");
        assert_eq!(
            rule_verdict(&empty, Some(("chrome.exe", "哔哩哔哩 番剧 第2集"))),
            Some((MediaKind::Video, 0.84))
        );
    }

    #[test]
    fn ambiguous_system_players_are_not_forced_to_music() {
        let zune = snapshot("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic", "某部电影", "", "");
        assert_eq!(rule_verdict(&zune, None), Some((MediaKind::Video, 0.8)));
        let vague = snapshot("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic", "Track 01", "", "");
        assert_eq!(rule_verdict(&vague, None), None);
    }

    #[test]
    fn cache_key_normalizes_episodes_and_keeps_numeric_titles_distinct() {
        let a = snapshot("PotPlayer", "三体 第12集", "", "");
        let b = snapshot("potplayer.exe", "三体 第13集", "", "");
        assert_eq!(cache_key(&a), cache_key(&b));
        assert_ne!(
            cache_key(&snapshot("app", "1", "", "")),
            cache_key(&snapshot("app", "2", "", ""))
        );
    }

    #[test]
    fn llm_answer_is_cached_and_tolerates_fenced_json() {
        let dir = tempfile::tempdir().unwrap();
        let semantics = MediaSemantics::new(dir.path().join("media_semantics.json"));
        let key = cache_key(&snapshot("mystery", "未知播放器里的东西", "", ""));
        assert_eq!(semantics.cached(&key), None);
        semantics.remember(&key, MediaKind::Speech, 0.8);
        assert_eq!(semantics.cached(&key), Some(MediaKind::Speech));
        let reloaded = MediaSemantics::new(dir.path().join("media_semantics.json"));
        assert_eq!(reloaded.cached(&key), Some(MediaKind::Speech));

        let parsed = parse_classification("```json\n{\"kind\":\"video\",\"confidence\":0.91}\n```").unwrap();
        assert_eq!(parsed.0, MediaKind::Video);
        assert!((parsed.1 - 0.91).abs() < f32::EPSILON);
        assert!(parse_classification("{\"kind\":\"nonsense\"}").is_none());
        assert!(parse_classification("no json").is_none());
    }

    #[test]
    fn tracker_requires_stable_evidence_before_switching() {
        let mut tracker = VerdictTracker::new(0);
        // t=0: 新歌身份出现；t=1200 防抖结束后喂入候选，仍不应立刻生效
        let (verdict, changed, wake) =
            tracker.feed(MediaKind::Music, 0.9, DecisionSource::Rule, 0, 1_200);
        assert!(!changed);
        assert_eq!(verdict.kind, MediaKind::Unknown);
        assert_eq!(wake, Some(MUSIC_ENABLE_STABLE_MS - 1_200));

        // 未到 2.4s：仍保持未知
        let (verdict, changed, _) = tracker.settle(2_000);
        assert!(!changed);
        assert_eq!(verdict.kind, MediaKind::Unknown);

        // 到点后提升为音乐
        let (verdict, changed, wake) = tracker.settle(MUSIC_ENABLE_STABLE_MS);
        assert!(changed);
        assert!(verdict.is_music);
        assert_eq!(wake, None);

        // 切到视频：媒体变化后防抖 1.2s 已超过约 1s 的降级阈值，判别出来即降级
        let (verdict, changed, wake) =
            tracker.feed(MediaKind::Video, 0.9, DecisionSource::Rule, 3_000, 4_200);
        assert!(changed);
        assert_eq!(verdict.kind, MediaKind::Video);
        assert!(!verdict.is_music);
        assert_eq!(wake, None);

        // 视频切回音乐：仍需 2.4s 稳定才能重新开启律动
        let (verdict, changed, wake) =
            tracker.feed(MediaKind::Music, 0.9, DecisionSource::Rule, 5_000, 6_200);
        assert!(!changed);
        assert_eq!(verdict.kind, MediaKind::Video);
        assert_eq!(wake, Some(MUSIC_ENABLE_STABLE_MS - 1_200));
        let (verdict, changed, _) = tracker.settle(7_400);
        assert!(changed);
        assert_eq!(verdict.kind, MediaKind::Music);

        // 重置回到未知
        tracker.reset(10_000);
        assert_eq!(tracker.stable.kind, MediaKind::Unknown);
    }

    #[test]
    fn same_kind_feed_updates_metadata_without_waiting() {
        let mut tracker = VerdictTracker::new(0);
        let (_, changed, _) =
            tracker.feed(MediaKind::Music, 0.9, DecisionSource::Rule, 0, 5_000);
        assert!(changed);
        let (verdict, changed, wake) =
            tracker.feed(MediaKind::Music, 0.95, DecisionSource::Llm, 0, 5_100);
        assert!(!changed);
        assert_eq!(wake, None);
        assert_eq!(verdict.decided_by, DecisionSource::Llm);
    }
}
