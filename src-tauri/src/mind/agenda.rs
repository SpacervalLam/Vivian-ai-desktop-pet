//! Personal Agenda —— 桌宠自己的类人自我日程与短期打算（BDI Self-Planning Store）。
//!
//! 区别于用户的 `UserGoalLedger`（用户的人生阶段目标）和系统 `Scheduler`（用户设定的闹钟提醒），
//! `PersonalAgenda` 是角色**大脑自己为自己安排的个人打算**，例如：
//! - 困了打算先安静歇 25 分钟再说
//! - 刚才聊到某个有意思的概念，稍后自己翻一翻查点资料
//! - 晚上静下来时理一理今天的思绪
//! - 趁用户正在专心干活，先安安静静陪着听歌不打扰
//!
//! 设计红线：
//! - 有界（最多 6 条活跃项），过期自动清理，绝不堆积或演变成强迫式闹钟。
//! - 锚定在真实的数字/桌面存在（绝不编造线下出门吃饭、散步等物理行为）。
//! - 计划只是意图候选，随外部刺激与内分泌状态可随时修订、推迟或放弃（BDI 意图重审）。

use std::path::Path;

use serde::{Deserialize, Serialize};

/// 个人计划类别（严格限定在桌面数字生命可真实执行的范畴）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgendaKind {
    /// 安静陪伴/共处（不打扰，只是待在旁边）
    #[default]
    QuietCoexist,
    /// 小憩/放松回血（清除腺苷与皮质醇）
    Rest,
    /// 自主私下探索/查资料/看感兴趣的话题
    Explore,
    /// 私下沉思/整理心情/写日记素材
    Reflect,
    /// 稍后合适时机再回看或惦记的一件具体事（不自动构成发言许可）
    FollowUpLater,
}

impl AgendaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::QuietCoexist => "quiet_coexist",
            Self::Rest => "rest",
            Self::Explore => "explore",
            Self::Reflect => "reflect",
            Self::FollowUpLater => "follow_up_later",
        }
    }

    pub fn display(self, lang: &str) -> &'static str {
        match crate::pipeline::prompt_modules::normalize_lang(lang) {
            "en" => match self {
                Self::QuietCoexist => "quiet coexistence",
                Self::Rest => "rest & recharge",
                Self::Explore => "private reading/exploring",
                Self::Reflect => "quiet reflection",
                Self::FollowUpLater => "revisit later",
            },
            "ja" => match self {
                Self::QuietCoexist => "静かにそばにいる",
                Self::Rest => "ひと休み",
                Self::Explore => "気になることを調べる",
                Self::Reflect => "考えを整理する",
                Self::FollowUpLater => "あとで見返す",
            },
            _ => match self {
                Self::QuietCoexist => "安静陪着",
                Self::Rest => "歇一会儿回血",
                Self::Explore => "私下看看感兴趣的内容",
                Self::Reflect => "静下来整理思绪",
                Self::FollowUpLater => "稍后惦记一下",
            },
        }
    }
}

/// 计划条目状态
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgendaStatus {
    #[default]
    Planned,
    Active,
    Completed,
    Deferred,
    Abandoned,
}

impl AgendaStatus {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Planned | Self::Active | Self::Deferred)
    }
}

/// 单条个人自我安排
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgendaBlock {
    pub id: String,
    pub kind: AgendaKind,
    pub title: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub topic: Option<String>,
    pub created_at: i64,
    pub earliest_at: i64,
    pub expires_at: i64,
    #[serde(default = "default_duration_mins")]
    pub duration_mins: u32,
    #[serde(default)]
    pub status: AgendaStatus,
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub completed_at: Option<i64>,
}

fn default_duration_mins() -> u32 {
    20
}

/// LLM 在 System 2 思考中可提交的日程变更操作
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgendaAction {
    Add,
    Activate,
    Complete,
    Defer,
    Abandon,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AgendaUpdate {
    pub action: AgendaAction,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: Option<AgendaKind>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub delay_mins: Option<u32>,
    #[serde(default)]
    pub duration_mins: Option<u32>,
}

/// 最多同时保留的开放计划数
const MAX_OPEN_BLOCKS: usize = 6;
/// 最近已完结记录上限（供反思上下文避免重复排同样的事）
const MAX_HISTORY_BLOCKS: usize = 10;

/// 角色持久化个人日程账本
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersonalAgenda {
    #[serde(default)]
    pub blocks: Vec<AgendaBlock>,
    #[serde(default)]
    seq: u64,
}

impl PersonalAgenda {
    pub fn load(path: &Path) -> Self {
        crate::utils::fs::load_json_or_backup(path).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::utils::fs::write_atomic(path, &json)
    }

    /// 清理过期计划并将过长历史裁切在有界范围内；返回是否发生变更
    pub fn prune(&mut self, now: i64) -> bool {
        let mut changed = false;
        for block in &mut self.blocks {
            if block.status.is_open() && now >= block.expires_at {
                block.status = if block.status == AgendaStatus::Active && matches!(block.kind, AgendaKind::Rest | AgendaKind::QuietCoexist) {
                    AgendaStatus::Completed
                } else {
                    AgendaStatus::Abandoned
                };
                block.completed_at = Some(now);
                changed = true;
            }
        }
        // 只保留最近 24 小时内的已完结记录 + 所有开放项
        let cutoff = now - 24 * 3600;
        let before_len = self.blocks.len();
        self.blocks.retain(|b| b.status.is_open() || b.completed_at.unwrap_or(b.created_at) >= cutoff);
        if self.blocks.len() != before_len {
            changed = true;
        }
        // 控制已完结条目数量
        let closed_count = self.blocks.iter().filter(|b| !b.status.is_open()).count();
        if closed_count > MAX_HISTORY_BLOCKS {
            let mut to_drop = closed_count - MAX_HISTORY_BLOCKS;
            self.blocks.retain(|b| {
                if !b.status.is_open() && to_drop > 0 {
                    to_drop -= 1;
                    false
                } else {
                    true
                }
            });
            changed = true;
        }
        changed
    }

    /// 当前所有开放（未完成/未放弃）的计划
    pub fn open_blocks(&self) -> Vec<&AgendaBlock> {
        self.blocks.iter().filter(|b| b.status.is_open()).collect()
    }

    /// 当前正在执行中的计划（最多取最新一条）
    pub fn active_block(&self) -> Option<&AgendaBlock> {
        self.blocks
            .iter()
            .rev()
            .find(|b| b.status == AgendaStatus::Active)
    }

    /// 返回一条已到达计划开始时间且尚未过期的待执行计划
    pub fn due_block(&self, now: i64) -> Option<&AgendaBlock> {
        self.blocks.iter().find(|b| {
            matches!(b.status, AgendaStatus::Planned | AgendaStatus::Deferred)
                && b.earliest_at <= now
                && now < b.expires_at
        })
    }

    /// 添加一条经过清洗与去重的自我计划（供 System 1 生物触发或 System 2 规划调用）
    pub fn add_block(
        &mut self,
        kind: AgendaKind,
        title: &str,
        rationale: &str,
        topic: Option<String>,
        now: i64,
        delay_mins: u32,
        duration_mins: u32,
        activate_immediately: bool,
    ) -> Option<String> {
        let clean_title: String = title.trim().chars().take(80).collect();
        if clean_title.is_empty() {
            return None;
        }
        let clean_rationale: String = rationale.trim().chars().take(120).collect();
        let clean_topic = topic
            .map(|t| t.trim().chars().take(80).collect::<String>())
            .filter(|t| !t.is_empty());

        let norm_title = normalize_key(&clean_title);
        // 去重：同类同标题且仍开放时不重复追加
        if let Some(existing) = self.blocks.iter_mut().find(|b| {
            b.status.is_open() && b.kind == kind && normalize_key(&b.title) == norm_title
        }) {
            if activate_immediately {
                existing.status = AgendaStatus::Active;
                existing.started_at.get_or_insert(now);
            }
            return Some(existing.id.clone());
        }

        // 若开放槽位已满，淘汰最旧的非 Active 计划
        while self.blocks.iter().filter(|b| b.status.is_open()).count() >= MAX_OPEN_BLOCKS {
            if let Some(idx) = self
                .blocks
                .iter()
                .position(|b| matches!(b.status, AgendaStatus::Planned | AgendaStatus::Deferred))
            {
                self.blocks[idx].status = AgendaStatus::Abandoned;
                self.blocks[idx].completed_at = Some(now);
            } else {
                return None;
            }
        }

        self.seq = self.seq.wrapping_add(1);
        let id = format!("ag_{}", self.seq);
        let delay_secs = (delay_mins.min(360) as i64) * 60;
        let dur_mins = duration_mins.clamp(5, 120);
        let earliest_at = now + delay_secs;
        // 自然有效期：计划开始后预留 2 倍时长窗口（至少 90 分钟，最多 8 小时）
        let window_secs = ((dur_mins as i64) * 120).clamp(5400, 8 * 3600);
        let expires_at = earliest_at + window_secs;

        if activate_immediately {
            for b in &mut self.blocks {
                if b.status == AgendaStatus::Active {
                    b.status = AgendaStatus::Deferred;
                    b.earliest_at = now + 300;
                }
            }
        }

        self.blocks.push(AgendaBlock {
            id: id.clone(),
            kind,
            title: clean_title,
            rationale: clean_rationale,
            topic: clean_topic,
            created_at: now,
            earliest_at,
            expires_at,
            duration_mins: dur_mins,
            status: if activate_immediately {
                AgendaStatus::Active
            } else {
                AgendaStatus::Planned
            },
            started_at: activate_immediately.then_some(now),
            completed_at: None,
        });
        Some(id)
    }

    /// 批量应用来自 System 2 LLM 思考的日程更新（有界容错，非法项静默忽略）
    pub fn apply_updates(&mut self, updates: &[AgendaUpdate], now: i64) -> bool {
        let mut changed = self.prune(now);
        for upd in updates.iter().take(3) {
            match upd.action {
                AgendaAction::Add => {
                    let kind = upd.kind.unwrap_or(AgendaKind::QuietCoexist);
                    let delay = upd.delay_mins.unwrap_or(0);
                    let dur = upd.duration_mins.unwrap_or(20);
                    if self
                        .add_block(
                            kind,
                            &upd.title,
                            &upd.rationale,
                            upd.topic.clone(),
                            now,
                            delay,
                            dur,
                            delay == 0 && !matches!(kind, AgendaKind::Explore | AgendaKind::Reflect),
                        )
                        .is_some()
                    {
                        changed = true;
                    }
                }
                AgendaAction::Activate => {
                    if let Some(id) = self.find_open_id(&upd.id) {
                        for b in &mut self.blocks {
                            if b.id == id {
                                b.status = AgendaStatus::Active;
                                b.earliest_at = now;
                                b.started_at.get_or_insert(now);
                                changed = true;
                            } else if b.status == AgendaStatus::Active {
                                b.status = AgendaStatus::Deferred;
                            }
                        }
                    }
                }
                AgendaAction::Complete => {
                    if let Some(id) = self.find_open_id(&upd.id) {
                        if let Some(b) = self.blocks.iter_mut().find(|b| b.id == id) {
                            b.status = AgendaStatus::Completed;
                            b.completed_at = Some(now);
                            changed = true;
                        }
                    }
                }
                AgendaAction::Defer => {
                    if let Some(id) = self.find_open_id(&upd.id) {
                        let extra_secs = (upd.delay_mins.unwrap_or(20).clamp(5, 240) as i64) * 60;
                        if let Some(b) = self.blocks.iter_mut().find(|b| b.id == id) {
                            b.status = AgendaStatus::Deferred;
                            b.earliest_at = now + extra_secs;
                            b.expires_at = b.expires_at.max(b.earliest_at + 3600);
                            changed = true;
                        }
                    }
                }
                AgendaAction::Abandon => {
                    if let Some(id) = self.find_open_id(&upd.id) {
                        if let Some(b) = self.blocks.iter_mut().find(|b| b.id == id) {
                            b.status = AgendaStatus::Abandoned;
                            b.completed_at = Some(now);
                            changed = true;
                        }
                    }
                }
            }
        }
        changed
    }

    fn find_open_id(&self, id: &str) -> Option<String> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.blocks
            .iter()
            .find(|b| b.status.is_open() && b.id == trimmed)
            .map(|b| b.id.clone())
    }

    /// 渲染给 System 2 LLM 思考上下文的紧凑自然语言摘要
    pub fn render_for_thought(&self, now: i64, lang: &str) -> String {
        let open: Vec<&AgendaBlock> = self.open_blocks();
        let lang = crate::pipeline::prompt_modules::normalize_lang(lang);
        if open.is_empty() {
            return match lang {
                "en" => "Personal agenda: (no pending self-plans; free to rest, explore, reflect, or stay quiet)".to_string(),
                "ja" => "自分の予定：（今は特になし。休む・調べる・考える・静かにいる、どれも自由）".to_string(),
                _ => "自己的小打算：（目前没有挂起的安排，可以随意歇着、私下翻点东西看、发呆或安静待着）".to_string(),
            };
        }
        let mut lines = Vec::with_capacity(open.len() + 1);
        lines.push(match lang {
            "en" => "Personal agenda (your own flexible self-plans, never obligations to message the user):".to_string(),
            "ja" => "自分の予定（自分だけの柔軟な計画。ユーザーに話しかける義務ではない）：".to_string(),
            _ => "自己的小打算（你给自己排的弹性想法，不是必须向用户汇报的打卡任务）：".to_string(),
        });
        for b in open.iter().take(MAX_OPEN_BLOCKS) {
            let timing = if b.status == AgendaStatus::Active {
                match lang {
                    "en" => "in progress".to_string(),
                    "ja" => "進行中".to_string(),
                    _ => "进行中".to_string(),
                }
            } else if b.earliest_at <= now {
                match lang {
                    "en" => "ready now".to_string(),
                    "ja" => "そろそろ頃合い".to_string(),
                    _ => "已到想做的时候".to_string(),
                }
            } else {
                let mins = ((b.earliest_at - now) / 60).max(1);
                match lang {
                    "en" => format!("in ~{mins}m"),
                    "ja" => format!("約{mins}分後"),
                    _ => format!("约{mins}分钟后"),
                }
            };
            lines.push(format!(
                "- [{}] ({}, {}) {}{}",
                b.id,
                b.kind.display(lang),
                timing,
                b.title,
                if b.rationale.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", b.rationale)
                }
            ));
        }
        lines.join("\n")
    }
}

fn normalize_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 供 `thought_output_schema()` 嵌入的 `agenda_updates` JSON Schema
pub fn update_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "array",
        "maxItems": 2,
        "description": "Optional self-directed personal agenda edits (rest, private exploration, reflection, quiet coexistence, revisit later). Stay strictly grounded in desktop/digital life; leave empty if no plan change is needed.",
        "items": {
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["add", "activate", "complete", "defer", "abandon"] },
                "id": { "type": "string", "description": "Existing agenda id for activate/complete/defer/abandon; empty string for add" },
                "kind": { "type": "string", "enum": ["quiet_coexist", "rest", "explore", "reflect", "follow_up_later"] },
                "title": { "type": "string", "description": "Short personal intention grounded in digital life" },
                "rationale": { "type": "string", "description": "Brief internal motive" },
                "topic": { "type": "string", "description": "Optional topic for explore/reflect, or empty string" },
                "delay_mins": { "type": "integer", "minimum": 0, "maximum": 360 },
                "duration_mins": { "type": "integer", "minimum": 5, "maximum": 120 }
            },
            "required": ["action", "id", "kind", "title", "rationale"],
            "additionalProperties": false
        }
    })
}

/// 容错解析 LLM 返回的 `agenda_updates`（单条格式异常绝不丢弃整轮思考）
pub fn parse_updates<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<AgendaUpdate>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_array()
        .into_iter()
        .flatten()
        .take(3)
        .filter_map(|item| serde_json::from_value(item.clone()).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agenda_add_dedup_due_and_complete_lifecycle() {
        let mut agenda = PersonalAgenda::default();
        let now = 1_700_000_000;
        let id1 = agenda
            .add_block(
                AgendaKind::Explore,
                "查一下刚才提到的合成器音色",
                "有点好奇",
                Some("合成器音色".into()),
                now,
                15,
                20,
                false,
            )
            .unwrap();
        // 相同标题去重
        let dup = agenda
            .add_block(
                AgendaKind::Explore,
                "查一下刚才提到的合成器音色",
                "重复",
                None,
                now + 10,
                15,
                20,
                false,
            )
            .unwrap();
        assert_eq!(id1, dup);
        assert_eq!(agenda.open_blocks().len(), 1);
        assert!(agenda.due_block(now + 60).is_none());
        assert_eq!(agenda.due_block(now + 16 * 60).unwrap().id, id1);

        let updates = vec![AgendaUpdate {
            action: AgendaAction::Complete,
            id: id1.clone(),
            kind: None,
            title: String::new(),
            rationale: String::new(),
            topic: None,
            delay_mins: None,
            duration_mins: None,
        }];
        assert!(agenda.apply_updates(&updates, now + 20 * 60));
        assert!(agenda.open_blocks().is_empty());
    }

    #[test]
    fn agenda_is_bounded_and_prunes_expired_blocks() {
        let mut agenda = PersonalAgenda::default();
        let now = 1_700_000_000;
        for i in 0..10 {
            agenda.add_block(
                AgendaKind::Reflect,
                &format!("思考片段 {i}"),
                "自省",
                None,
                now,
                0,
                15,
                false,
            );
        }
        assert!(agenda.open_blocks().len() <= MAX_OPEN_BLOCKS);
        assert!(agenda.prune(now + 10 * 3600));
        assert!(agenda.open_blocks().is_empty());
    }
}
