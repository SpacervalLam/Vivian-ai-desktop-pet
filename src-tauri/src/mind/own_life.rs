//! OwnLifeEngine —— 角色真实数字/桌面生活脉搏与社交电量状态机。
//!
//! 把分散在各子系统的真实后台生活（自主阅读、热梗浏览、个人思绪、室友互动、
//! 日记沉淀、工作侧跟进）收敛为一份轻量、有界、可持久化的「此刻自己的生活」快照。
//!
//! 设计红线：
//! - 只记录真实发生过的桌面/数字活动，绝不编造线下物理经历。
//! - 提示词渲染保持精炼（≤6 行），给对话与主动分享提供自然素材，不抢占用户当轮话题。
//! - 社交电量（social_battery）与好奇心能量（curiosity_energy）驱动更拟人的主动与多宠社交节律。

use std::path::PathBuf;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

const MAX_RECENT_ACTIVITIES: usize = 12;
const MAX_DISCOVERIES: usize = 4;
const DISCOVERY_TTL_SECS: i64 = 24 * 3600;
/// 新鲜发现只在发现后的这个窗口内注入对话/思考提示词；过期后仍留在记忆里，但不再被反复提起。
const DISCOVERY_PROMPT_WINDOW_SECS: i64 = 2 * 3600;
/// 同一话题（发现/梗/文章）被提起后的冷却时间，避免同一件事轮流讲给每个室友和用户。
const TOPIC_COOLDOWN_SECS: i64 = 6 * 3600;
const MAX_TOPIC_COOLDOWNS: usize = 32;
const ACTIVITY_DEDUP_WINDOW_SECS: i64 = 600;

/// 角色当前的数字生活焦点类型（严格限定为真实桌面/数字活动）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifeFocusKind {
    #[default]
    Lounging,
    BrowsingTrends,
    ReadingTopic,
    Ruminating,
    ChattingWithPeer,
    TrackingWork,
    WritingDiary,
    Resting,
}

impl LifeFocusKind {
    pub fn label(self, lang: &str) -> &'static str {
        match (lang, self) {
            ("en", Self::Lounging) => "hanging out on the desktop",
            ("en", Self::BrowsingTrends) => "browsing internet trends",
            ("en", Self::ReadingTopic) => "reading up on a topic",
            ("en", Self::Ruminating) => "mulling over a thought",
            ("en", Self::ChattingWithPeer) => "chatting with a housemate",
            ("en", Self::TrackingWork) => "keeping an eye on a background task",
            ("en", Self::WritingDiary) => "jotting down diary reflections",
            ("en", Self::Resting) => "taking a quiet rest",
            ("ja", Self::Lounging) => "デスクトップでのんびり中",
            ("ja", Self::BrowsingTrends) => "ネットの話題をチェック中",
            ("ja", Self::ReadingTopic) => "気になる記事を読み中",
            ("ja", Self::Ruminating) => "自分の考えを転がし中",
            ("ja", Self::ChattingWithPeer) => "同居人とおしゃべり中",
            ("ja", Self::TrackingWork) => "バックグラウンド作業を見守り中",
            ("ja", Self::WritingDiary) => "日記をまとめ中",
            ("ja", Self::Resting) => "静かに休憩中",
            (_, Self::Lounging) => "在桌面上轻松待着",
            (_, Self::BrowsingTrends) => "在刷近期热点和新鲜梗",
            (_, Self::ReadingTopic) => "在翻自己感兴趣的内容",
            (_, Self::Ruminating) => "在琢磨自己的一个小念头",
            (_, Self::ChattingWithPeer) => "刚在和同住伙伴聊天",
            (_, Self::TrackingWork) => "在盯着手头的后台任务",
            (_, Self::WritingDiary) => "在整理今天的日记想法",
            (_, Self::Resting) => "在安静歇着充电",
        }
    }
}

/// 真实生活事件类别
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifeEventKind {
    Reading,
    Trend,
    PeerChat,
    ThoughtSpark,
    WorkRelay,
    Diary,
}

impl LifeEventKind {
    pub fn to_focus(self) -> LifeFocusKind {
        match self {
            Self::Reading => LifeFocusKind::ReadingTopic,
            Self::Trend => LifeFocusKind::BrowsingTrends,
            Self::PeerChat => LifeFocusKind::ChattingWithPeer,
            Self::ThoughtSpark => LifeFocusKind::Ruminating,
            Self::WorkRelay => LifeFocusKind::TrackingWork,
            Self::Diary => LifeFocusKind::WritingDiary,
        }
    }
}

/// 当前焦点状态
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LifeFocus {
    pub kind: LifeFocusKind,
    #[serde(default)]
    pub detail: String,
    pub started_at: i64,
    pub expires_at: i64,
}

impl Default for LifeFocus {
    fn default() -> Self {
        Self {
            kind: LifeFocusKind::Lounging,
            detail: String::new(),
            started_at: 0,
            expires_at: 0,
        }
    }
}

/// 单条真实生活活动记录
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LifeActivity {
    pub kind: LifeEventKind,
    pub topic: String,
    pub summary: String,
    pub timestamp: i64,
}

/// 真实获取的新鲜发现（可供一次自然分享，防重复刷屏）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreshDiscovery {
    pub id: String,
    pub kind: LifeEventKind,
    pub title: String,
    pub takeaway: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub discovered_at: i64,
    #[serde(default)]
    pub shared_with_user: bool,
    /// 已投入用户侧思考素材池（避免重复入队，但不提前对室友触发话题冷却）
    #[serde(default)]
    pub queued_for_user_thought: bool,
    #[serde(default)]
    pub shared_with_peers: Vec<String>,
}

/// 话题级冷却：同一发现主题在冷却期内不再被主动提起或注入提示词。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopicCooldown {
    pub key: String,
    pub until: i64,
}

/// 持久化状态
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OwnLifeState {
    pub current_focus: LifeFocus,
    pub recent_activities: Vec<LifeActivity>,
    pub discoveries: Vec<FreshDiscovery>,
    pub social_battery: f32,
    pub curiosity_energy: f32,
    pub last_tick_at: i64,
    pub last_peer_chat_at: i64,
    pub peer_chats_today: u32,
    pub peer_chat_day: String,
    #[serde(default)]
    pub topic_cooldowns: Vec<TopicCooldown>,
}

impl Default for OwnLifeState {
    fn default() -> Self {
        Self {
            current_focus: LifeFocus::default(),
            recent_activities: Vec::new(),
            discoveries: Vec::new(),
            social_battery: 0.78,
            curiosity_energy: 0.60,
            last_tick_at: 0,
            last_peer_chat_at: 0,
            peer_chats_today: 0,
            peer_chat_day: String::new(),
            topic_cooldowns: Vec::new(),
        }
    }
}

/// 供调度器与社交引擎读取的只读快照
#[derive(Debug, Clone)]
pub struct OwnLifeSnapshot {
    pub focus: LifeFocus,
    pub social_battery: f32,
    pub curiosity_energy: f32,
    pub has_unshared_user_discovery: bool,
    pub has_unshared_peer_discovery: bool,
    pub recent_activity_count: usize,
    pub last_peer_chat_at: i64,
    pub peer_chats_today: u32,
}

use crate::character_behavior::TemperamentRhythm;

fn temperament_for(char_id: &str) -> TemperamentRhythm {
    crate::character_behavior::get_behavior(char_id).temperament
}

fn clip(text: &str, max_chars: usize) -> String {
    text.replace("[OWN_LIFE_PULSE]", "［OWN_LIFE_PULSE]")
        .replace("[/OWN_LIFE_PULSE]", "［/OWN_LIFE_PULSE]")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}

fn today_key() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// 去掉 `1. ` / `1、` / `1) ` 这类有序列表前缀（只按 ASCII 数字切片，避免多字节越界）。
fn strip_ordered_marker(text: &str) -> &str {
    let trimmed = text.trim_start();
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &trimmed[digits..];
        if let Some(stripped) = rest
            .strip_prefix('.')
            .or_else(|| rest.strip_prefix('、'))
            .or_else(|| rest.strip_prefix(')'))
            .or_else(|| rest.strip_prefix('）'))
        {
            return stripped.trim_start();
        }
    }
    trimmed
}

fn strip_leading_scaffold(mut text: &str) -> &str {
    loop {
        let next = text
            .trim()
            .trim_start_matches(|c: char| matches!(c, '#' | '>' | '-' | '*' | '•' | '·' | '，' | ',' | '；' | ';'))
            .trim();
        let next = strip_ordered_marker(next).trim();
        if next.len() == text.trim().len() {
            return next;
        }
        text = next;
    }
}

/// 清洗搜索/抓取摘要里的报告脚手架，留下可以当个人见闻说出口的要点。
///
/// 素材从 LLM 总结链路进来时常带「说明：以下仅依据搜索结果节选……置信度未验证……
/// partial=true」与 markdown 标题/列表。这些内部审计语汇一旦进入提示词或分享，就会被
/// 角色原样转述成资讯播报；在写入与渲染两处都清掉。
fn sanitize_discovery_text(raw: &str) -> String {
    let mut pieces: Vec<String> = Vec::new();
    for line in raw.lines() {
        let mut segment = String::new();
        for ch in line.chars() {
            if matches!(ch, '。' | '；' | ';') {
                segment.push(ch);
                pieces.push(std::mem::take(&mut segment));
            } else {
                segment.push(ch);
            }
        }
        if !segment.trim().is_empty() {
            pieces.push(segment);
        }
    }
    let mut kept: Vec<String> = Vec::new();
    let mut used_chars = 0usize;
    for piece in pieces {
        let scrubbed = piece
            .replace(" - 来源/背景：搜索结果称，", "：")
            .replace(" - 来源/背景：", "：")
            .replace(" - 来源：", "：")
            .replace(" - 用法与语气：", "，")
            .replace(" - 用法：", "，")
            .replace("来源/背景：搜索结果称，", "")
            .replace("搜索结果称，", "")
            .replace("搜索结果称:", "");
        let text = strip_leading_scaffold(&scrubbed).trim().to_string();
        if text.is_empty() {
            continue;
        }
        let lower = text.to_lowercase();
        if text.starts_with("说明")
            || text.starts_with("注：")
            || text.starts_with("注:")
            || text.starts_with("备注")
            || lower.starts_with("note:")
            || lower.starts_with("disclaimer")
            || lower.contains("partial=true")
            || lower.contains("partial = true")
            || text.contains("置信度")
            || text.contains("不代表已读全文")
            || text.contains("仅依据本次搜索")
            || text.contains("相关页面标注时间")
            || text.contains("有结果支持的内容")
            || text.starts_with("来源：")
            || text.starts_with("来源:")
            || text.starts_with("来源/背景")
            || text.starts_with("用法与语气")
            || text.starts_with("用法：")
            || text.starts_with("用法:")
        {
            continue;
        }
        let mut text = text;
        for prefix in [
            "来源/背景：", "来源/背景:", "来源：", "来源:", "背景：", "背景:",
            "搜索结果称，", "搜索结果称:", "搜索结果：", "搜索结果:",
        ] {
            if let Some(rest) = text.strip_prefix(prefix) {
                text = rest.trim().to_string();
            }
        }
        let chars = text.chars().count();
        if chars < 4 {
            continue;
        }
        used_chars += chars;
        kept.push(text);
        if used_chars >= 120 {
            break;
        }
    }
    let cleaned = kept.join(" ");
    clip(&cleaned, 120)
}

/// 把「weibo热梗速览（2026年12月15日）」这类报告式标题收敛成自然的个人关注点。
fn clean_discovery_title(raw: &str) -> String {
    let title = clip(raw, 64);
    if title.contains("速览") || title.contains("热梗笔记") || title.contains("速记") || title.contains("摘录") || title.contains("笔记") {
        let lower = title.to_lowercase();
        for (latin, zh) in [
            ("weibo", "微博"), ("bilibili", "哔哩哔哩"), ("xiaohongshu", "小红书"),
            ("douyin", "抖音"), ("zhihu", "知乎"), ("reddit", "Reddit"), ("v2ex", "V2EX"),
        ] {
            if lower.contains(latin) {
                return format!("{zh}上最近的热梗");
            }
        }
        return "网上最近的热梗".to_string();
    }
    title
}

fn normalize_topic_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn push_topic_key(keys: &mut Vec<String>, candidate: &str) {
    let key = normalize_topic_key(candidate);
    let len = key.chars().count();
    if (2..=40).contains(&len) && !keys.contains(&key) {
        keys.push(key);
    }
}

/// 从发现标题与要点里抽出话题键：引号内短语 + 去掉日期/平台/报告词后的标题。
fn extract_topic_keys(title: &str, takeaway: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for (open, close) in [('「', '」'), ('《', '》'), ('“', '”'), ('"', '"')] {
        for segment in takeaway.split(open).skip(1) {
            if let Some(end) = segment.find(close) {
                push_topic_key(&mut keys, &segment[..end]);
            }
            if keys.len() >= 3 {
                break;
            }
        }
        if keys.len() >= 3 {
            break;
        }
    }
    let mut title_base = title.trim().to_string();
    if let Some(index) = title_base.find(|c: char| c == '（' || c == '(') {
        title_base.truncate(index);
    }
    for decor in ["热梗速览", "热梗速记", "热梗笔记", "速览", "速记", "摘录", "笔记", "近期", "最新"] {
        title_base = title_base.replace(decor, "");
    }
    for platform in [
        "weibo", "微博", "bilibili", "哔哩哔哩", "b站", "xiaohongshu", "小红书",
        "douyin", "抖音", "zhihu", "知乎", "reddit", "v2ex",
    ] {
        title_base = title_base.replace(platform, "");
    }
    if title_base.chars().count() >= 2 {
        push_topic_key(&mut keys, &title_base);
    }
    keys.truncate(4);
    keys
}

fn topic_on_cooldown(state: &OwnLifeState, now: i64, keys: &[String]) -> bool {
    state
        .topic_cooldowns
        .iter()
        .any(|cooldown| cooldown.until > now && keys.iter().any(|key| key == &cooldown.key))
}

fn cool_down_topics(state: &mut OwnLifeState, keys: &[String], now: i64) {
    for key in keys {
        if let Some(existing) = state.topic_cooldowns.iter_mut().find(|entry| &entry.key == key) {
            existing.until = existing.until.max(now + TOPIC_COOLDOWN_SECS);
        } else {
            state
                .topic_cooldowns
                .push(TopicCooldown { key: key.clone(), until: now + TOPIC_COOLDOWN_SECS });
        }
    }
    state.topic_cooldowns.retain(|entry| entry.until > now);
    if state.topic_cooldowns.len() > MAX_TOPIC_COOLDOWNS {
        state.topic_cooldowns.sort_by_key(|entry| entry.until);
        let overflow = state.topic_cooldowns.len() - MAX_TOPIC_COOLDOWNS;
        state.topic_cooldowns.drain(..overflow);
    }
}

/// 线程安全、原子持久化的角色自主数字生活引擎
pub struct OwnLifeEngine {
    char_id: String,
    path: Option<PathBuf>,
    state: RwLock<OwnLifeState>,
}

impl OwnLifeEngine {
    pub fn load_or_init(char_id: &str, path: PathBuf) -> Self {
        let mut state: OwnLifeState = if path.exists() {
            crate::utils::fs::load_json_or_backup(&path).unwrap_or_default()
        } else {
            OwnLifeState::default()
        };
        let now = chrono::Utc::now().timestamp();
        Self::prune_state(&mut state, now);
        // 旧版本落盘的发现/动态带着搜索结果报告体，加载时一并清洗，避免继续被转述成资讯播报。
        for discovery in &mut state.discoveries {
            discovery.title = clean_discovery_title(&discovery.title);
            discovery.takeaway = sanitize_discovery_text(&discovery.takeaway);
        }
        for activity in &mut state.recent_activities {
            activity.summary = sanitize_discovery_text(&activity.summary);
        }
        Self {
            char_id: char_id.to_string(),
            path: Some(path),
            state: RwLock::new(state),
        }
    }

    pub fn in_memory(char_id: &str) -> Self {
        Self {
            char_id: char_id.to_string(),
            path: None,
            state: RwLock::new(OwnLifeState::default()),
        }
    }

    fn prune_state(state: &mut OwnLifeState, now: i64) {
        state.social_battery = state.social_battery.clamp(0.0, 1.0);
        state.curiosity_energy = state.curiosity_energy.clamp(0.0, 1.0);
        if state.current_focus.kind != LifeFocusKind::Lounging
            && state.current_focus.expires_at > 0
            && now > state.current_focus.expires_at
        {
            state.current_focus = LifeFocus {
                kind: LifeFocusKind::Lounging,
                detail: String::new(),
                started_at: now,
                expires_at: 0,
            };
        }
        state.discoveries.retain(|d| now.saturating_sub(d.discovered_at) <= DISCOVERY_TTL_SECS);
        if state.discoveries.len() > MAX_DISCOVERIES {
            state.discoveries.truncate(MAX_DISCOVERIES);
        }
        if state.recent_activities.len() > MAX_RECENT_ACTIVITIES {
            state.recent_activities.truncate(MAX_RECENT_ACTIVITIES);
        }
        state.topic_cooldowns.retain(|cooldown| cooldown.until > now);
    }

    fn persist_snapshot(&self, state: &OwnLifeState) {
        let Some(path) = &self.path else { return; };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(state) {
            let _ = crate::utils::fs::write_atomic(path, &json);
        }
    }

    pub fn persist(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else { return Ok(()); };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let state = self.state.read().clone();
        let json = serde_json::to_string(&state)?;
        crate::utils::fs::write_atomic(path, &json)
    }

    /// 认知心跳推进：自然恢复社交电量、累积好奇心、让过期焦点自然回到轻松待机。
    pub fn tick_rhythm(&self, now: i64, is_resting: bool, is_user_chatting: bool) {
        let rhythm = temperament_for(&self.char_id);
        let mut state = self.state.write();
        if state.last_tick_at <= 0 || now <= state.last_tick_at {
            state.last_tick_at = now;
            Self::prune_state(&mut state, now);
            return;
        }
        let dt_mins = ((now - state.last_tick_at) as f32 / 60.0).min(120.0);
        state.last_tick_at = now;

        if is_resting {
            state.social_battery = (state.social_battery + dt_mins * rhythm.rest_recharge_per_min).min(1.0);
            if state.current_focus.kind != LifeFocusKind::Resting {
                state.current_focus = LifeFocus {
                    kind: LifeFocusKind::Resting,
                    detail: String::new(),
                    started_at: now,
                    expires_at: now + 3600,
                };
            }
        } else if !is_user_chatting {
            state.social_battery = (state.social_battery + dt_mins * rhythm.recharge_per_min).min(1.0);
            state.curiosity_energy = (state.curiosity_energy + dt_mins * rhythm.curiosity_per_min).min(1.0);
        }

        let today = today_key();
        if state.peer_chat_day != today {
            state.peer_chat_day = today;
            state.peer_chats_today = 0;
        }

        Self::prune_state(&mut state, now);
    }

    /// 记录一项真实发生的桌面/数字活动，并同步刷新当前焦点。
    pub fn record_activity(&self, kind: LifeEventKind, topic: &str, summary: &str, now: i64) {
        self.record(kind,topic,summary,now,true);
    }

    pub fn record_finished(&self,kind:LifeEventKind,topic:&str,summary:&str,now:i64){
        self.record(kind,topic,summary,now,false);
    }

    pub fn reading_material(&self,terms:&[String],now:i64)->Option<(String,String)>{
        self.state.read().discoveries.iter()
            .filter(|d|(0..DISCOVERY_TTL_SECS).contains(&now.saturating_sub(d.discovered_at)))
            .find(|d|{let text=format!("{} {}",d.title,d.takeaway).to_lowercase();terms.iter().any(|t|text.contains(t))})
            .map(|d|(format!("discovery:{}",d.id),format!("{} — {}",d.title,d.takeaway)))
    }

    fn record(&self,kind:LifeEventKind,topic:&str,summary:&str,now:i64,ongoing:bool){
        let topic = clip(topic, 48);
        let summary = clip(summary, 140);
        if summary.is_empty() {
            return;
        }
        let mut state = self.state.write();
        let duplicate = state.recent_activities.first().is_some_and(|prev| {
            prev.kind == kind
                && prev.summary == summary
                && now.saturating_sub(prev.timestamp) < ACTIVITY_DEDUP_WINDOW_SECS
        });
        if !duplicate {
            state.recent_activities.insert(
                0,
                LifeActivity {
                    kind,
                    topic: topic.clone(),
                    summary: summary.clone(),
                    timestamp: now,
                },
            );
            state.recent_activities.truncate(MAX_RECENT_ACTIVITIES);
        }
        let focus_ttl = match kind {
            LifeEventKind::Reading | LifeEventKind::Trend => 45 * 60,
            LifeEventKind::PeerChat => 20 * 60,
            LifeEventKind::ThoughtSpark => 30 * 60,
            LifeEventKind::WorkRelay => 30 * 60,
            LifeEventKind::Diary => 40 * 60,
        };
        if ongoing {state.current_focus = LifeFocus {
            kind: kind.to_focus(),
            detail: if topic.is_empty() { summary } else { topic },
            started_at: now,
            expires_at: now + focus_ttl,
        };}
        if kind == LifeEventKind::PeerChat {
            let today = today_key();
            if state.peer_chat_day != today {
                state.peer_chat_day = today;
                state.peer_chats_today = 0;
            }
            state.last_peer_chat_at = now;
            state.peer_chats_today = state.peer_chats_today.saturating_add(1);
        }
        Self::prune_state(&mut state, now);
        let snap = state.clone();
        drop(state);
        self.persist_snapshot(&snap);
    }

    /// 记录一条真实获取的新鲜发现（文章/热梗/个人洞察），供自然分享与室友交流。
    pub fn record_discovery(
        &self,
        kind: LifeEventKind,
        title: &str,
        takeaway: &str,
        tags: Vec<String>,
        now: i64,
    ) {
        let title = clean_discovery_title(title);
        let takeaway = sanitize_discovery_text(takeaway);
        if title.is_empty() || takeaway.is_empty() {
            return;
        }
        let topic_keys = extract_topic_keys(&title, &takeaway);
        let id = format!("disc:{}:{:x}", now, crate::utils::fnv1a_64(&format!("{title}|{takeaway}")));
        let mut state = self.state.write();
        if topic_on_cooldown(&state, now, &topic_keys) {
            return;
        }
        if state.discoveries.iter().any(|d| {
            d.title == title
                || (!topic_keys.is_empty()
                    && extract_topic_keys(&d.title, &d.takeaway)
                        .iter()
                        .any(|key| topic_keys.contains(key)))
        }) {
            return;
        }
        state.discoveries.insert(
            0,
            FreshDiscovery {
                id,
                kind,
                title: title.clone(),
                takeaway: takeaway.clone(),
                tags: tags.into_iter().take(6).collect(),
                discovered_at: now,
                shared_with_user: false,
                queued_for_user_thought: false,
                shared_with_peers: Vec::new(),
            },
        );
        state.discoveries.truncate(MAX_DISCOVERIES);
        state.curiosity_energy = (state.curiosity_energy + 0.18).min(1.0);
        state.recent_activities.insert(
            0,
            LifeActivity {
                kind,
                topic: title.clone(),
                summary: format!("{}：{}", title, takeaway),
                timestamp: now,
            },
        );
        state.recent_activities.truncate(MAX_RECENT_ACTIVITIES);
        state.current_focus = LifeFocus {
            kind: kind.to_focus(),
            detail: title,
            started_at: now,
            expires_at: now + 45 * 60,
        };
        Self::prune_state(&mut state, now);
        let snap = state.clone();
        drop(state);
        self.persist_snapshot(&snap);
    }

    /// 消耗社交电量（发言/主动搭话/室友互动后调用）
    pub fn consume_social_battery(&self, base_amount: f32, now: i64) {
        let mult = temperament_for(&self.char_id).chat_drain_mult;
        let mut state = self.state.write();
        state.social_battery = (state.social_battery - base_amount * mult).clamp(0.0, 1.0);
        state.last_tick_at = state.last_tick_at.max(now);
    }

    /// 取出一条尚未向指定同伴分享过、且话题不在冷却期内的新鲜发现
    pub fn unshared_discovery_for_peer(&self, peer_id: &str, now: i64) -> Option<FreshDiscovery> {
        let state = self.state.read();
        state
            .discoveries
            .iter()
            .find(|d| {
                now.saturating_sub(d.discovered_at) <= DISCOVERY_TTL_SECS
                    && !d.shared_with_peers.iter().any(|p| p == peer_id)
                    && !topic_on_cooldown(&state, now, &extract_topic_keys(&d.title, &d.takeaway))
            })
            .cloned()
    }

    pub fn mark_discovery_shared_with_peer(&self, discovery_id: &str, peer_id: &str, now: i64) {
        let mut state = self.state.write();
        let Some(shared) = state.discoveries.iter().find(|d| d.id == discovery_id).cloned() else {
            return;
        };
        if let Some(d) = state.discoveries.iter_mut().find(|d| d.id == discovery_id) {
            if !d.shared_with_peers.iter().any(|p| p == peer_id) {
                d.shared_with_peers.push(peer_id.to_string());
            }
        }
        // 话题级冷却：同一条发现/同一个梗在冷却期内不再讲给其他室友或用户。
        cool_down_topics(&mut state, &extract_topic_keys(&shared.title, &shared.takeaway), now);
        let snap = state.clone();
        drop(state);
        self.persist_snapshot(&snap);
    }

    /// 取出一条尚未向用户分享或送入思考池、且话题不在冷却期内的新鲜发现
    pub fn unshared_discovery_for_user(&self, now: i64) -> Option<FreshDiscovery> {
        let state = self.state.read();
        state
            .discoveries
            .iter()
            .find(|d| {
                now.saturating_sub(d.discovered_at) <= DISCOVERY_TTL_SECS
                    && !d.shared_with_user
                    && !d.queued_for_user_thought
                    && !topic_on_cooldown(&state, now, &extract_topic_keys(&d.title, &d.takeaway))
            })
            .cloned()
    }

    /// 标记新鲜发现已送入用户侧思考素材池，避免重复入队，但尚未实际说出口，
    /// 不提前触发跨室友的话题冷却（让 PeerSocialOrchestrator 仍可分享给室友）。
    pub fn mark_discovery_queued_for_user(&self, discovery_id: &str) {
        let mut state = self.state.write();
        if let Some(d) = state.discoveries.iter_mut().find(|d| d.id == discovery_id) {
            if d.queued_for_user_thought {
                return;
            }
            d.queued_for_user_thought = true;
        } else {
            return;
        }
        let snap = state.clone();
        drop(state);
        self.persist_snapshot(&snap);
    }

    pub fn mark_discovery_shared_with_user(&self, discovery_id: &str, now: i64) {
        let mut state = self.state.write();
        let Some(shared) = state.discoveries.iter().find(|d| d.id == discovery_id).cloned() else {
            return;
        };
        if let Some(d) = state.discoveries.iter_mut().find(|d| d.id == discovery_id) {
            d.shared_with_user = true;
            d.queued_for_user_thought = true;
        }
        cool_down_topics(&mut state, &extract_topic_keys(&shared.title, &shared.takeaway), now);
        let snap = state.clone();
        drop(state);
        self.persist_snapshot(&snap);
    }

    pub fn social_battery(&self) -> f32 {
        self.state.read().social_battery
    }

    pub fn curiosity_energy(&self) -> f32 {
        self.state.read().curiosity_energy
    }

    pub fn snapshot(&self, now: i64) -> OwnLifeSnapshot {
        let state = self.state.read();
        let has_unshared_user_discovery = state
            .discoveries
            .iter()
            .any(|d| {
                now.saturating_sub(d.discovered_at) <= DISCOVERY_TTL_SECS
                    && !d.shared_with_user
                    && !topic_on_cooldown(&state, now, &extract_topic_keys(&d.title, &d.takeaway))
            });
        let has_unshared_peer_discovery = state
            .discoveries
            .iter()
            .any(|d| {
                now.saturating_sub(d.discovered_at) <= DISCOVERY_TTL_SECS
                    && d.shared_with_peers.is_empty()
                    && !topic_on_cooldown(&state, now, &extract_topic_keys(&d.title, &d.takeaway))
            });
        OwnLifeSnapshot {
            focus: state.current_focus.clone(),
            social_battery: state.social_battery,
            curiosity_energy: state.curiosity_energy,
            has_unshared_user_discovery,
            has_unshared_peer_discovery,
            recent_activity_count: state.recent_activities.len(),
            last_peer_chat_at: state.last_peer_chat_at,
            peer_chats_today: state.peer_chats_today,
        }
    }

    pub fn reset(&self) {
        let mut state = self.state.write();
        *state = OwnLifeState::default();
        let snap = state.clone();
        drop(state);
        self.persist_snapshot(&snap);
    }

    /// 渲染紧凑的 `[OWN_LIFE_PULSE]` 段落，用于注入主对话与主动生成的上下文层。
    ///
    /// 只输出真实发生过的焦点、近期动态与新鲜发现；没有任何真实动态且处于默认待机时返回 None，
    /// 避免在空白冷启动时往 prompt 里塞空话。
    pub fn format_for_prompt(&self, lang: &str, now: i64) -> Option<String> {
        self.format_with_state(lang,now,None)
    }

    pub fn format_with_state(&self,lang:&str,now:i64,view:Option<&super::continuity::ConsciousState>)->Option<String>{
        let state = self.state.read();
        let lang_norm = crate::pipeline::prompt_modules::normalize_lang(lang);

        let has_active_focus = state.current_focus.kind != LifeFocusKind::Lounging
            && (state.current_focus.expires_at == 0 || now <= state.current_focus.expires_at);
        let recent: Vec<&LifeActivity> = state
            .recent_activities
            .iter()
            .filter(|a| {
                let age = now.saturating_sub(a.timestamp);
                age <= 12 * 3600
                    && (!matches!(a.kind, LifeEventKind::Trend | LifeEventKind::Reading)
                        || age <= DISCOVERY_PROMPT_WINDOW_SECS)
            })
            .filter(|a| {
                !topic_on_cooldown(&state, now, &extract_topic_keys(&a.topic, &a.summary))
            })
            .take(3)
            .collect();
        let fresh_disc: Option<&FreshDiscovery> = state
            .discoveries
            .iter()
            .find(|d| {
                now.saturating_sub(d.discovered_at) <= DISCOVERY_PROMPT_WINDOW_SECS
                    && !d.shared_with_user
                    && !topic_on_cooldown(&state, now, &extract_topic_keys(&d.title, &d.takeaway))
            });

        use super::continuity::Focus;
        let current=view.filter(|v|v.revision>0);
        if !has_active_focus && recent.is_empty() && fresh_disc.is_none() && current.is_none_or(|v|v.focus==Focus::Idle && v.feeling.is_none()) {
            return None;
        }

        let mut lines: Vec<String> = Vec::new();
        let heading = match lang_norm {
            "en" => "[OWN_LIFE_PULSE]",
            "ja" => "[OWN_LIFE_PULSE]",
            _ => "[OWN_LIFE_PULSE]",
        };
        lines.push(heading.to_string());

        // 当前焦点
        let focus_label = state.current_focus.kind.label(lang_norm);
        let focus_detail = clean_discovery_title(&state.current_focus.detail);
        let focus_line = if focus_detail.is_empty() {
            match lang_norm {
                "en" => format!("- Right now: {focus_label}"),
                "ja" => format!("- 今：{focus_label}"),
                _ => format!("- 此刻状态：{focus_label}"),
            }
        } else {
            match lang_norm {
                "en" => format!("- Right now: {focus_label} ({focus_detail})"),
                "ja" => format!("- 今：{focus_label}（{focus_detail}）"),
                _ => format!("- 此刻状态：{focus_label}（{focus_detail}）"),
            }
        };
        if let Some(v)=current {
            let label=match lang_norm {
                "en"=>"Current focus and subjective reaction. Pending work is unfinished. Never infer the user's motives.",
                "ja"=>"今の関心と主観的な反応。進行中のことは未完了。ユーザーの意図を決めつけない。",
                _=>"当前关注与主观感受。进行中的事还未完成，勿据此推断用户动机。"
            };
            lines.push(format!("- {label} {}",serde_json::json!({
                "focus":v.focus,"topic":v.subject,"feeling":v.feeling,"cause":v.cause,
                "interrupted_by":v.interruption
            })));
        } else if has_active_focus {lines.push(focus_line);}

        // 近期真实动态（最多 3 条）
        for item in recent {
            let age = crate::utils::prompt_time::format_duration(now.saturating_sub(item.timestamp) as f64, lang_norm);
            let summary = sanitize_discovery_text(&item.summary);
            if summary.is_empty() {
                continue;
            }
            let line = match lang_norm {
                "en" => format!("- Recent ({age} ago): {summary}"),
                "ja" => format!("- 最近（{age}前）：{summary}"),
                _ => format!("- 刚才/近期（{age}前）：{summary}"),
            };
            lines.push(line);
        }

        // 新鲜发现（最多 1 条；只给发现后短窗口内、未分享且不在话题冷却期内的）
        if let Some(disc) = fresh_disc {
            let title = clean_discovery_title(&disc.title);
            let takeaway = sanitize_discovery_text(&disc.takeaway);
            if !takeaway.is_empty() {
                let line = match lang_norm {
                    "en" => format!("- Something you just came across yourself (your own impression, not a news brief to recite; mention it only if it naturally fits): {title} — {takeaway}"),
                    "ja" => format!("- さっき自分で見かけたこと（自分の実感。読み上げるニュースではなく、自然に話題に乗った時だけ）：{title}——{takeaway}"),
                    _ => format!("- 你刚才自己看到的一点（这是你自己的见闻，不是要念的资讯；想起才顺口提）：{title}——{takeaway}"),
                };
                lines.push(line);
            }
        }

        // 社交能量感性描述（不暴露裸小数，防模型复述数值）
        let vibe = match (lang_norm, state.social_battery) {
            ("en", b) if b >= 0.72 => "good energy, up for chatting",
            ("en", b) if b >= 0.38 => "steady, relaxed energy",
            ("en", _) => "a bit low-key and mellow right now",
            ("ja", b) if b >= 0.72 => "元気で話しやすい気分",
            ("ja", b) if b >= 0.38 => "ほどよく落ち着いた気分",
            ("ja", _) => "少しのんびり静かにしたい気分",
            (_, b) if b >= 0.72 => "状态不错、聊兴在线",
            (_, b) if b >= 0.38 => "节奏平稳松弛",
            (_, _) => "略微想慢一点、不太想刷屏",
        };
        let note = match lang_norm {
            "en" => format!("- Social energy: {vibe}\n(Real desktop/digital life context: draw on it naturally if asked what you're up to or when it genuinely fits; never report it unasked and never invent offline physical acts.)"),
            "ja" => format!("- 社交エネルギー：{vibe}\n（実際のデスクトップ／デジタル生活の文脈：近況を聞かれた時や話題に合う時だけ自然に使い、求められずに報告したりオフライン行動を捏造しない。）"),
            _ => format!("- 社交精力：{vibe}\n（以上是你真实发生过的桌面/数字生活动态：被问近况或正好贴合话题时可以顺口聊起；没被问到不必逐条汇报，也不要编造未列出的线下物理经历。）"),
        };
        lines.push(note);
        lines.push("[/OWN_LIFE_PULSE]".to_string());

        Some(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_lounging_state_renders_nothing_until_real_activity_occurs() {
        let engine = OwnLifeEngine::in_memory("vivian");
        let now = 1_700_000_000;
        assert!(engine.format_for_prompt("zh", now).is_none());

        engine.record_discovery(
            LifeEventKind::Trend,
            "独立游戏机制热帖",
            "有人用物理弹反做出了节奏音游手感",
            vec!["game".into()],
            now,
        );
        let rendered = engine.format_for_prompt("zh", now + 60).unwrap();
        assert!(rendered.contains("[OWN_LIFE_PULSE]"));
        assert!(rendered.contains("独立游戏机制热帖"));
        assert!(rendered.contains("在刷近期热点和新鲜梗"));
    }

    #[test]
    fn social_battery_drains_and_recharges_on_rhythm_ticks() {
        let engine = OwnLifeEngine::in_memory("nana");
        let t0 = 1_700_000_000;
        engine.tick_rhythm(t0, false, false);
        let initial = engine.social_battery();
        engine.consume_social_battery(0.30, t0);
        let drained = engine.social_battery();
        assert!(drained < initial - 0.25);

        engine.tick_rhythm(t0 + 600, true, false); // 10 min rest
        let recharged = engine.social_battery();
        assert!(recharged > drained + 0.30);
    }

    #[test]
    fn discovery_sharing_is_tracked_per_peer_with_a_topic_cooldown() {
        let engine = OwnLifeEngine::in_memory("vivian");
        let now = 1_700_000_000;
        engine.record_discovery(
            LifeEventKind::Reading,
            "像素风着色器小技巧",
            "抖动矩阵比直接降色深自然得多",
            vec!["shader".into()],
            now,
        );
        let d_nana = engine.unshared_discovery_for_peer("nana", now + 10).unwrap();
        assert!(engine.unshared_discovery_for_user(now + 10).is_some());

        engine.mark_discovery_shared_with_peer(&d_nana.id, "nana", now + 10);
        assert!(engine.unshared_discovery_for_peer("nana", now + 20).is_none());
        // 话题级冷却：同一条发现/同一个梗在冷却期内不再讲给其他室友或用户。
        assert!(engine.unshared_discovery_for_peer("claude", now + 20).is_none());
        assert!(engine.unshared_discovery_for_user(now + 20).is_none());

        // 冷却过期后，同一话题可以再讲给还没听过的室友。
        let later = now + 10 + TOPIC_COOLDOWN_SECS + 60;
        assert!(engine.unshared_discovery_for_peer("claude", later).is_some());
        assert!(engine.unshared_discovery_for_user(later).is_some());

        engine.mark_discovery_shared_with_user(&d_nana.id, later);
        assert!(engine.unshared_discovery_for_user(later + 1).is_none());
    }

    #[test]
    fn queuing_discovery_for_user_thought_does_not_block_peer_sharing() {
        let engine = OwnLifeEngine::in_memory("vivian");
        let now = 1_700_000_000;
        engine.record_discovery(
            LifeEventKind::Reading,
            "合成器音色小笔记",
            "加一点微弱合唱效果特别温柔",
            vec!["music".into()],
            now,
        );
        let disc = engine.unshared_discovery_for_user(now + 10).unwrap();
        engine.mark_discovery_queued_for_user(&disc.id);
        // 不会重复送入用户思考池，但室友侧仍可拿到这条新鲜发现
        assert!(engine.unshared_discovery_for_user(now + 20).is_none());
        assert!(engine.unshared_discovery_for_peer("nana", now + 20).is_some());
    }

    #[test]
    fn discovery_text_drops_search_report_scaffolding_and_stays_fresh_only_briefly() {
        let engine = OwnLifeEngine::in_memory("chatgpt");
        let now = 1_700_000_000;
        engine.record_discovery(
            LifeEventKind::Trend,
            "weibo热梗速览（2026年12月15日）",
            "说明：以下仅依据本次搜索结果节选整理；来源均为微博页面，置信度未验证，且 partial=true，不代表已读全文。 1. 「田曦薇你这样我还怎么嫁人」 - 来源/背景：搜索结果称，该说法源于田曦薇穿翡翠绿拖尾旗袍造型出圈，网友以“恨嫁”式表白表达惊艳；相关页面标注时间为2026年9月21日，属于较早的近期材料，不是12月新梗。 - 用法与语气：粉丝向、夸张",
            vec!["weibo".into()],
            now,
        );
        let rendered = engine.format_for_prompt("zh", now + 60).unwrap();
        for noise in ["说明：", "partial=true", "置信度", "仅依据", "##", "weibo热梗速览", "用法与语气", "相关页面标注时间"] {
            assert!(!rendered.contains(noise), "report scaffolding leaked: {noise}\n{rendered}");
        }
        assert!(rendered.contains("微博上最近的热梗"));
        assert!(rendered.contains("田曦薇"));
        assert!(rendered.contains("恨嫁"));

        // 发现只在短新鲜窗口内注入提示词；过期后不再反复出现在对话/思考上下文里。
        assert!(engine.format_for_prompt("zh", now + 60).is_some());
        assert!(engine.format_for_prompt("zh", now + DISCOVERY_PROMPT_WINDOW_SECS + 60).is_none());
    }

    #[test]
    fn expired_focus_returns_to_lounging_and_persists_cleanly() {
        let dir = std::env::temp_dir().join(format!("vivian-own-life-test-{}", rand::random::<u32>()));
        let path = dir.join("own_life.json");
        let now = 1_700_000_000;
        {
            let engine = OwnLifeEngine::load_or_init("vivian", path.clone());
            engine.record_activity(LifeEventKind::PeerChat, "Nana", "和 Nana 聊了刚听到的歌", now);
            assert_eq!(engine.snapshot(now).focus.kind, LifeFocusKind::ChattingWithPeer);
        }
        {
            let reloaded = OwnLifeEngine::load_or_init("vivian", path.clone());
            reloaded.tick_rhythm(now + 7200, false, false);
            assert_eq!(reloaded.snapshot(now + 7200).focus.kind, LifeFocusKind::Lounging);
            assert_eq!(reloaded.snapshot(now + 7200).recent_activity_count, 1);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
