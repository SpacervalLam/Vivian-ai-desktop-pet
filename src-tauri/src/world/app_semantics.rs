//! 应用语义层 —— 把「用户正在用哪个应用」翻译成桌宠可用的投入度。
//!
//! 只看进程名是不够的：`Code` 明确指向写代码，但 `chrome` 可能是在查文档、跑 Jira
//! 看板，也可能是在刷 Bilibili。同一进程的窗口标题才是真正的语义来源。因此这里分三层：
//!
//! - **A 规则：进程名先验** —— 常见应用直接映射，零成本、离线可用；
//! - **B 规则：标题关键词** —— 对浏览器这类"容器型"应用，标题比进程名更具体；
//! - **C LLM 冷启动标注** —— 两层都判不出来时，用一次 `simple_judge` 小请求让模型
//!   在固定枚举里选一个。结果按「进程 + 标题签名」落盘缓存 7 天，命中后不再请求。
//!
//! 这是"轻度参与"的边界：LLM 只在遇到没见过的应用/页面时被问一次，不参与每次
//! 采样、不生成文本、不影响对话；模型不可用或调用失败时静默退回规则结果。
//!
//! 隐私边界与 `activity_journal` 一致：只读前台窗口的进程名与标题，不采集键位内容、
//! 不截图；输入节奏只以系统空闲秒数形式参与融合。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::LazyLock;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::providers::base::LLMRequest;
use crate::providers::ModelRouter;
use crate::types::response::ChatMessage;

/// 应用投入度：这一个窗口对用户意味着什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engagement {
    /// 生产性工作：编辑器、终端、文档、表格、设计工具。
    Work,
    /// 沟通：即时通讯、邮件。
    Communication,
    /// 会议：需要保持安静、不能打扰。
    Meeting,
    /// 休闲：游戏、购物、社区。
    Leisure,
    /// 音视频消费。
    Media,
    /// 文件管理、系统设置等中性操作。
    System,
    /// 判不出来，交给 LLM 或按中性处理。
    Unknown,
}

impl Engagement {

    /// 桌宠线索摘要里给人看的中文名。
    pub fn zh(self) -> &'static str {
        match self {
            Engagement::Work => "工作",
            Engagement::Communication => "沟通",
            Engagement::Meeting => "会议",
            Engagement::Leisure => "休闲",
            Engagement::Media => "影音",
            Engagement::System => "系统",
            Engagement::Unknown => "未知",
        }
    }

    /// LLM 输出的枚举 token → 投入度。
    fn from_token(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "work" | "code" | "coding" | "office" => Some(Engagement::Work),
            "communication" | "chat" | "social" => Some(Engagement::Communication),
            "meeting" | "call" => Some(Engagement::Meeting),
            "leisure" | "game" | "gaming" | "shopping" => Some(Engagement::Leisure),
            "media" | "video" | "music" => Some(Engagement::Media),
            "system" | "files" | "settings" => Some(Engagement::System),
            _ => None,
        }
    }
}

// ══════════════════════════════════════════════════════════════════════
// A: 进程名先验
// ══════════════════════════════════════════════════════════════════════

macro_rules! insert_many {
    ($map:expr, $label:expr, $($name:expr),+ $(,)?) => {
        $( $map.insert($name, $label); )+
    };
}

fn build_process_map() -> HashMap<&'static str, Engagement> {
    let mut m = HashMap::new();

    // 编辑器 / IDE / 终端 / 文档 / 设计 —— 生产性工作
    insert_many!(m, Engagement::Work,
        "code", "cursor", "windsurf", "idea", "idea64", "pycharm", "pycharm64",
        "rust-rover", "goland", "webstorm", "clion", "devenv", "vim", "gvim",
        "nvim", "neovim", "emacs", "sublime_text", "subl", "android-studio",
        "androidstudio", "xcode", "intellij", "zed", "fleet",
        "terminal", "windows-terminal", "wt", "powershell", "pwsh", "cmd",
        "git-bash", "bash", "zsh", "kitty", "alacritty", "wezterm",
        "winword", "word", "wps", "onenote", "libreoffice", "soffice",
        "excel", "et", "powerpnt", "powerpoint", "wpp", "keynote", "pages", "numbers",
        "obsidian", "marktext", "typora", "logseq", "notion", "joplin", "siyuan",
        "figma", "photoshop", "illustrator", "krita", "clipstudio", "blender",
        "premiere", "afterfx", "davinci-resolve", "axure", "sketch",
    );

    // 沟通
    insert_many!(m, Engagement::Communication,
        "wechat", "weixin", "qq", "tim", "telegram", "discord", "slack", "teams",
        "skype", "dingtalk", "feishu", "lark", "line", "whatsapp", "outlook",
        "foxmail", "thunderbird", "microsoft outlook",
    );

    // 会议
    insert_many!(m, Engagement::Meeting,
        "zoom", "zoom.us", "webex", "wemeet", "tencentmeeting", "voov", "gotomeeting",
    );

    // 游戏 / 社区 / 购物
    insert_many!(m, Engagement::Leisure,
        "steam", "steamwebhelper", "epicgameslauncher", "battle.net", "battlenet",
        "origin", "eaapp", "gog", "galaxyclient", "minecraft",
        "valorant", "league of legends", "riotclient", "genshinimpact",
        "starrail", "dota2", "cs2", "crossfire", "wegame",
    );

    // 影音
    insert_many!(m, Engagement::Media,
        "potplayer", "vlc", "mpv", "mpc-hc", "netflix", "bilibili", "iqiyi",
        "spotify", "foobar2000", "qqmusic", "cloudmusic", "netease cloud music",
        "obs", "audacity",
    );

    // 文件管理 / 系统
    insert_many!(m, Engagement::System,
        "explorer", "files", "everything", "taskmgr", "control", "regedit",
        "msconfig", "perfmon", "resmon", "settings", "systemsettings",
    );

    m
}

static PROCESS_MAP: LazyLock<HashMap<&'static str, Engagement>> =
    LazyLock::new(build_process_map);

fn process_base(process: &str) -> Engagement {
    let p = process.trim().to_lowercase();
    let stripped = p.strip_suffix(".exe").unwrap_or(p.as_str());
    PROCESS_MAP.get(stripped).copied().unwrap_or(Engagement::Unknown)
}

/// 容器型应用：进程名只说明"里面能装什么"，标题才说明"现在装的是什么"。
fn is_container(process: &str) -> bool {
    let p = process.trim().to_lowercase();
    let p = p.strip_suffix(".exe").unwrap_or(p.as_str());
    matches!(
        p,
        "chrome" | "google chrome" | "firefox" | "msedge" | "edge" | "safari" | "opera"
            | "brave" | "arc" | "vivaldi" | "chromium" | "thorium" | "360se" | "360chrome"
            | "qqbrowser" | "sogouexplorer" | "electron" | "java" | "javaw" | "python"
            | "python3" | "node" | "dotnet" | "wpscloudsvr"
    )
}

// ══════════════════════════════════════════════════════════════════════
// B: 标题关键词
// ══════════════════════════════════════════════════════════════════════

/// 标题里出现即倾向"工作"的信号（代码托管、工单、文档、调试）。
const WORK_HINTS: &[&str] = &[
    "github", "gitlab", "bitbucket", "gitee", "jira", "confluence", "linear.app",
    "stack overflow", "stackoverflow", "localhost", "127.0.0.1", "pull request",
    "merge request", "visual studio code", "intellij", "webstorm", "pycharm",
    "postman", "insomnia", "swagger", "docs.google", "notion.so", "confluence",
    "figma.com", "grafana", "kibana", "sentry", "datadog", "vercel", "netlify",
    "aws", "azure portal", "cloud console", "工作台", "文档", "接口", "调试",
];

/// 标题里出现即倾向"休闲/影音"的信号。
const LEISURE_HINTS: &[&str] = &[
    "bilibili", "youtube", "netflix", "twitch", "douyin", "抖音", "tiktok",
    "weibo", "微博", "xiaohongshu", "小红书", "reddit", "taobao", "淘宝",
    "jd.com", "京东", "steam", "epic games", "game", "游戏", "漫画", "小说",
    "网易云音乐", "qq音乐", "spotify", "podcast", "播客", "直播",
];

/// 标题里出现即倾向"会议"的信号。
const MEETING_HINTS: &[&str] = &[
    "zoom meeting", "google meet", "tencent meeting", "腾讯会议", "视频会议",
    "飞书会议", "meeting", "webinar", "会议中",
];

fn title_hint(title: &str) -> Option<Engagement> {
    let t = title.to_lowercase();
    if MEETING_HINTS.iter().any(|h| t.contains(h)) {
        return Some(Engagement::Meeting);
    }
    let work = WORK_HINTS.iter().any(|h| t.contains(h));
    let leisure = LEISURE_HINTS.iter().any(|h| t.contains(h));
    match (work, leisure) {
        // 两边都命中时无法从关键词裁决，留给上层与 LLM。
        (true, true) => None,
        (true, false) => Some(Engagement::Work),
        (false, true) => Some(Engagement::Leisure),
        (false, false) => None,
    }
}

// ══════════════════════════════════════════════════════════════════════
// 缓存（含 LLM 结果）
// ══════════════════════════════════════════════════════════════════════

/// LLM 结果的缓存有效期。应用语义变化很慢，没必要重复付 token。
const LLM_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// LLM 判不出来时的缓存有效期：短一些，留机会在下一个窗口标题上重新判断。
const LLM_UNKNOWN_TTL_MS: i64 = 6 * 60 * 60 * 1000;
/// 全局冷却：同一时间最多只让课堂外的一次标注在飞。
const LLM_COOLDOWN_MS: i64 = 20_000;
/// 缓存条目上限，避免长期运行无限增长。
const MAX_ENTRIES: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedEntry {
    engagement: Engagement,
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

/// 应用语义判别器：进程/标题 → 投入度，带 LLM 冷启动标注与落盘缓存。
pub struct AppSemantics {
    cache: RwLock<HashMap<String, CachedEntry>>,
    path: PathBuf,
    router: RwLock<Option<ModelRouter>>,
    in_flight: AtomicBool,
    last_llm_at: AtomicI64,
}

impl AppSemantics {
    pub fn new(path: PathBuf) -> Self {
        let cache = crate::utils::fs::load_json_or_backup::<CacheFile>(&path)
            .map(|file| file.entries)
            .unwrap_or_default();
        Self {
            cache: RwLock::new(cache),
            path,
            router: RwLock::new(None),
            in_flight: AtomicBool::new(false),
            last_llm_at: AtomicI64::new(0),
        }
    }

    pub fn set_router(&self, router: ModelRouter) {
        *self.router.write() = Some(router);
    }

    /// 判定一个窗口的投入度（同步、零网络）。
    ///
    /// 顺序：缓存 → 进程先验 → 标题关键词。容器型应用信任标题；其余应用信任进程。
    pub fn classify(&self, process: &str, title: &str) -> Engagement {
        let now = now_ms();
        let key = cache_key(process, title);
        if let Some(entry) = self.cache.read().get(&key).filter(|entry| entry.fresh(now)) {
            return entry.engagement;
        }

        let base = process_base(process);
        let hint = title_hint(title);
        match (base, hint) {
            (Engagement::Unknown, Some(hint)) => hint,
            (Engagement::Unknown, None) => Engagement::Unknown,
            // 浏览器/运行时里标题才是真正的上下文；非容器应用保持进程先验，
            // 避免把编辑器里打开的一个文件名当成"现在在娱乐"。
            (base, Some(hint)) if is_container(process) && base != hint => hint,
            (base, _) => base,
        }
    }

    /// 是否值得花一次 LLM 请求：判不出来、缓存没覆盖、且没有正在飞的请求。
    fn needs_llm(&self, process: &str, title: &str, classification: Engagement) -> bool {
        if classification != Engagement::Unknown || self.router.read().is_none() {
            return false;
        }
        let now = now_ms();
        if now.saturating_sub(self.last_llm_at.load(Ordering::Acquire)) < LLM_COOLDOWN_MS {
            return false;
        }
        let key = cache_key(process, title);
        !self.cache.read().get(&key).is_some_and(|entry| entry.fresh(now))
    }

    /// 为判不出来的窗口安排一次 LLM 冷启动标注（不阻塞调用方）。
    pub fn request_llm(self: &std::sync::Arc<Self>, process: String, title: String) {
        let classification = self.classify(&process, &title);
        if !self.needs_llm(&process, &title, classification) {
            return;
        }
        if self.in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        self.last_llm_at.store(now_ms(), Ordering::Release);
        let Some(router) = self.router.read().clone() else {
            self.in_flight.store(false, Ordering::Release);
            return;
        };
        let semantics = self.clone();
        tauri::async_runtime::spawn(async move {
            let result = classify_with_llm(&router, &process, &title).await;
            semantics.in_flight.store(false, Ordering::Release);
            let Some((engagement, confidence)) = result else { return };
            semantics.remember(process, title, engagement, confidence);
        });
    }

    fn remember(&self, process: String, title: String, engagement: Engagement, confidence: f32) {
        let key = cache_key(&process, &title);
        let entry = CachedEntry {
            engagement,
            confidence: confidence.clamp(0.0, 1.0),
            at_ms: now_ms(),
            ttl_ms: if engagement == Engagement::Unknown { LLM_UNKNOWN_TTL_MS } else { LLM_TTL_MS },
        };
        {
            let mut cache = self.cache.write();
            if cache.len() >= MAX_ENTRIES && !cache.contains_key(&key) {
                // 先清过期，再按时间淘汰最旧的一条。
                let now = now_ms();
                cache.retain(|_, entry| entry.fresh(now));
                if let Some(oldest) = cache.iter().min_by_key(|(_, entry)| entry.at_ms).map(|(k, _)| k.clone()) {
                    cache.remove(&oldest);
                }
            }
            cache.insert(key, entry);
            let snapshot = CacheFile { entries: cache.clone() };
            drop(cache);
            if let Ok(json) = serde_json::to_string_pretty(&snapshot) {
                let _ = crate::utils::fs::write_atomic(&self.path, &json);
            }
        }
        tracing::debug!(
            "[AppSemantics] LLM 标注完成：{} / {} → {:?}",
            process,
            title.chars().take(40).collect::<String>(),
            engagement
        );
    }

    #[cfg(test)]
    fn cached(&self, process: &str, title: &str) -> Option<Engagement> {
        self.cache.read().get(&cache_key(process, title)).map(|entry| entry.engagement)
    }
}

/// 缓存键：进程名 + 归一化标题签名。
///
/// 标题里的版本号、数字和标点会让同一个页面每次打开都变成新键；归一化后
/// "拉取请求 #1234 · GitHub" 与 "拉取请求 #1240 · GitHub" 命中同一条缓存。
fn cache_key(process: &str, title: &str) -> String {
    format!("{}|{}", process.trim().to_lowercase(), title_signature(title))
}

fn title_signature(title: &str) -> String {
    let mut out = String::with_capacity(64);
    let mut pending_space = false;
    for ch in title.to_lowercase().chars() {
        if ch.is_alphanumeric() {
            if ch.is_numeric() {
                // 数字通常是序号/版本/计数，不承载语义。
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
    out.trim().to_string()
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// ══════════════════════════════════════════════════════════════════════
// C: LLM 冷启动标注
// ══════════════════════════════════════════════════════════════════════

const SYSTEM_PROMPT: &str = "You label a desktop window so a companion app can decide how quiet to be.\n\
Return strict JSON: {\"class\":\"...\",\"confidence\":0.0-1.0}\n\
class must be one of: work, communication, meeting, leisure, media, system, unknown.\n\
Judge from the process name and the window title together. Browser and Electron titles describe the actual page or tool; a code editor, terminal, office document or design tool is work. Video, games, shopping and social feeds are leisure or media. If the title is empty, generic (e.g. \"New Tab\"), or contradicts the process, answer unknown. Never guess a person's identity, never explain.";

async fn classify_with_llm(
    router: &ModelRouter,
    process: &str,
    title: &str,
) -> Option<(Engagement, f32)> {
    let payload = serde_json::json!({
        "process": process.chars().take(80).collect::<String>(),
        "title": title.chars().take(200).collect::<String>(),
    });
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
    .with_usage_tag("app_semantics");

    let raw = match tokio::time::timeout(std::time::Duration::from_secs(8), router.generate(request)).await {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => {
            tracing::debug!("[AppSemantics] LLM 标注失败：{}", error);
            return None;
        }
        Err(_) => {
            tracing::debug!("[AppSemantics] LLM 标注超时");
            return None;
        }
    };
    parse_classification(&raw)
}

fn parse_classification(raw: &str) -> Option<(Engagement, f32)> {
    let trimmed = raw.trim();
    let json = trimmed
        .find('{')
        .and_then(|start| trimmed.rfind('}').map(|end| &trimmed[start..=end]))?;
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let token = value.get("class").and_then(|v| v.as_str())?;
    let engagement = Engagement::from_token(token)?;
    let confidence = value.get("confidence").and_then(|v| v.as_f64()).unwrap_or(0.6);
    Some((engagement, confidence as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn semantics(dir: &std::path::Path) -> std::sync::Arc<AppSemantics> {
        std::sync::Arc::new(AppSemantics::new(dir.join("app_semantics.json")))
    }

    #[test]
    fn process_prior_recognizes_work_and_leisure_apps() {
        assert_eq!(process_base("Code"), Engagement::Work);
        assert_eq!(process_base("Code.exe"), Engagement::Work);
        assert_eq!(process_base("WINWORD"), Engagement::Work);
        assert_eq!(process_base("Steam"), Engagement::Leisure);
        assert_eq!(process_base("zoom"), Engagement::Meeting);
        assert_eq!(process_base("SomeInternalTool"), Engagement::Unknown);
    }

    #[test]
    fn browser_title_beats_the_container_process() {
        let dir = tempfile::tempdir().unwrap();
        let s = semantics(dir.path());
        assert_eq!(
            s.classify("chrome", "拉取请求 #12 · GitHub - Google Chrome"),
            Engagement::Work
        );
        assert_eq!(
            s.classify("chrome", "哔哩哔哩 (゜-゜)つロ 干杯~-bilibili"),
            Engagement::Leisure
        );
        // 纯标题无信息时不该把浏览器误判成工作。
        assert_eq!(s.classify("chrome", "新标签页"), Engagement::Unknown);
    }

    #[test]
    fn non_container_apps_keep_their_process_prior() {
        let dir = tempfile::tempdir().unwrap();
        let s = semantics(dir.path());
        // 编辑器里打开一个名为 youtube 的文件不说明用户在看视频。
        assert_eq!(s.classify("Code", "youtube.ts — vivian"), Engagement::Work);
        assert_eq!(s.classify("Steam", "商店"), Engagement::Leisure);
    }

    #[test]
    fn title_signature_makes_noisy_titles_share_a_cache_key() {
        assert_eq!(
            title_signature("拉取请求 #1234 · GitHub - Google Chrome"),
            title_signature("拉取请求 #99 · GitHub - Google Chrome")
        );
        assert_ne!(
            title_signature("哔哩哔哩 视频"),
            title_signature("GitHub 拉取请求")
        );
    }

    #[test]
    fn llm_answer_is_cached_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let s = semantics(dir.path());
        assert_eq!(s.classify("mytool", "迭代看板 v3"), Engagement::Unknown);
        s.remember("mytool".into(), "迭代看板 v3".into(), Engagement::Work, 0.8);
        assert_eq!(s.cached("mytool", "迭代看板 v4"), Some(Engagement::Work));
        assert_eq!(s.classify("mytool", "迭代看板 v4"), Engagement::Work);
    }

    #[test]
    fn parsing_tolerates_fenced_json_and_unknown_labels() {
        let parsed = parse_classification("```json\n{\"class\":\"work\",\"confidence\":0.9}\n```").unwrap();
        assert_eq!(parsed.0, Engagement::Work);
        assert!((parsed.1 - 0.9).abs() < f32::EPSILON);
        assert!(parse_classification("{\"class\":\"nonsense\"}").is_none());
        assert!(parse_classification("no json here").is_none());
        assert!(Engagement::from_token("media").is_some());
    }
}
