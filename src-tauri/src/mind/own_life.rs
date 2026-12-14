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
    #[serde(default)]
    pub shared_with_peers: Vec<String>,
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
        let title = clip(title, 64);
        let takeaway = clip(takeaway, 180);
        if title.is_empty() || takeaway.is_empty() {
            return;
        }
        let id = format!("disc:{}:{:x}", now, crate::utils::fnv1a_64(&format!("{title}|{takeaway}")));
        let mut state = self.state.write();
        if state.discoveries.iter().any(|d| d.title == title) {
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
                summary: format!("{}：{}", title, clip(&takeaway, 80)),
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

    /// 取出一条尚未向指定同伴分享过的新鲜发现
    pub fn unshared_discovery_for_peer(&self, peer_id: &str, now: i64) -> Option<FreshDiscovery> {
        let state = self.state.read();
        state
            .discoveries
            .iter()
            .find(|d| {
                now.saturating_sub(d.discovered_at) <= DISCOVERY_TTL_SECS
                    && !d.shared_with_peers.iter().any(|p| p == peer_id)
            })
            .cloned()
    }

    pub fn mark_discovery_shared_with_peer(&self, discovery_id: &str, peer_id: &str) {
        let mut state = self.state.write();
        if let Some(d) = state.discoveries.iter_mut().find(|d| d.id == discovery_id) {
            if !d.shared_with_peers.iter().any(|p| p == peer_id) {
                d.shared_with_peers.push(peer_id.to_string());
            }
            let snap = state.clone();
            drop(state);
            self.persist_snapshot(&snap);
        }
    }

    /// 取出一条尚未向用户分享过的新鲜发现
    pub fn unshared_discovery_for_user(&self, now: i64) -> Option<FreshDiscovery> {
        let state = self.state.read();
        state
            .discoveries
            .iter()
            .find(|d| now.saturating_sub(d.discovered_at) <= DISCOVERY_TTL_SECS && !d.shared_with_user)
            .cloned()
    }

    pub fn mark_discovery_shared_with_user(&self, discovery_id: &str) {
        let mut state = self.state.write();
        if let Some(d) = state.discoveries.iter_mut().find(|d| d.id == discovery_id) {
            d.shared_with_user = true;
            let snap = state.clone();
            drop(state);
            self.persist_snapshot(&snap);
        }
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
            .any(|d| now.saturating_sub(d.discovered_at) <= DISCOVERY_TTL_SECS && !d.shared_with_user);
        let has_unshared_peer_discovery = state
            .discoveries
            .iter()
            .any(|d| now.saturating_sub(d.discovered_at) <= DISCOVERY_TTL_SECS && d.shared_with_peers.is_empty());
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
            .filter(|a| now.saturating_sub(a.timestamp) <= 12 * 3600)
            .take(3)
            .collect();
        let fresh_disc: Option<&FreshDiscovery> = state
            .discoveries
            .iter()
            .find(|d| now.saturating_sub(d.discovered_at) <= DISCOVERY_TTL_SECS);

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
        let focus_line = if state.current_focus.detail.is_empty() {
            match lang_norm {
                "en" => format!("- Right now: {focus_label}"),
                "ja" => format!("- 今：{focus_label}"),
                _ => format!("- 此刻状态：{focus_label}"),
            }
        } else {
            match lang_norm {
                "en" => format!("- Right now: {focus_label} ({})", state.current_focus.detail),
                "ja" => format!("- 今：{focus_label}（{}）", state.current_focus.detail),
                _ => format!("- 此刻状态：{focus_label}（{}）", state.current_focus.detail),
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
            let line = match lang_norm {
                "en" => format!("- Recent ({age} ago): {}", item.summary),
                "ja" => format!("- 最近（{age}前）：{}", item.summary),
                _ => format!("- 刚才/近期（{age}前）：{}", item.summary),
            };
            lines.push(line);
        }

        // 新鲜发现（最多 1 条）
        if let Some(disc) = fresh_disc {
            let line = match lang_norm {
                "en" => format!("- Fresh thing you read/spotted: {} — {}", disc.title, disc.takeaway),
                "ja" => format!("- 最近見つけたこと：{}——{}", disc.title, disc.takeaway),
                _ => format!("- 最近真实看到的新鲜事：{}——{}", disc.title, disc.takeaway),
            };
            lines.push(line);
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
    fn discovery_sharing_tracks_user_and_peers_independently() {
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

        engine.mark_discovery_shared_with_peer(&d_nana.id, "nana");
        assert!(engine.unshared_discovery_for_peer("nana", now + 20).is_none());
        assert!(engine.unshared_discovery_for_peer("claude", now + 20).is_some());
        assert!(engine.unshared_discovery_for_user(now + 20).is_some());

        engine.mark_discovery_shared_with_user(&d_nana.id);
        assert!(engine.unshared_discovery_for_user(now + 30).is_none());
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
