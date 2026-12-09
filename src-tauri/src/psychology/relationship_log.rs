//! 关系日志 — 每轮交互的关系信号记录与演化。
//!
//! 记录用户情绪、关系信号、重要时刻、下次回应提示，形成可回溯的关系演化轨迹。
//! 与 RelationshipState（5 维数值快照）互补：后者是当前状态，本模块是历史轨迹。
//!
//! 集成点：
//! - 跨角色主动联系写入日志；兼容历史用户互动记录
//! - PromptBuildingStep 读取本日志的近期线索注入 prompt

use std::sync::Arc;

use chrono::{DateTime, Local, Utc};
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::error::{VivianError, VivianResult};

/// 单轮关系日志条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipLogEntry {
    /// 唯一 ID
    pub id: String,
    /// 日期字符串（YYYY-MM-DD，用于按日聚合）
    pub date: String,
    /// 创建时间戳（秒）
    pub created_at: f64,
    /// 用户当轮情绪（疲惫/焦虑/低落/开心/平静/烦躁等）
    #[serde(default)]
    pub user_mood: String,
    /// 关系信号（用户对 Vivian 的态度信号，如亲近/疏远/信任/试探/依赖等）
    #[serde(default)]
    pub relationship_signal: String,
    /// 重要时刻（本轮是否发生关系里程碑或值得记住的瞬间，可为空）
    #[serde(default)]
    pub important_moment: Option<String>,
    /// 下次回应提示（基于本轮情况，Vivian 下次该如何回应）
    #[serde(default)]
    pub next_care_cue: String,
    /// 关系方向：UserAgent（用户↔智能体）或 AgentAgent（智能体↔智能体）
    #[serde(default)]
    pub direction: RelationshipDirection,
    /// AgentAgent 方向时，对方智能体 ID（UserAgent 方向时为 None）
    #[serde(default)]
    pub target_agent_id: Option<String>,
    /// 发起联系的角色；历史记录可能未保存
    #[serde(default)]
    pub source_agent_id: Option<String>,
    /// 该条关系日志归属的角色 ID（按角色隔离读取，避免跨角色串味）
    #[serde(default)]
    pub character_id: Option<String>,
}

/// 关系信号方向
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipDirection {
    /// 用户↔智能体（默认，向后兼容）
    #[default]
    UserAgent,
    /// 智能体↔智能体
    AgentAgent,
}

/// 每日关系摘要
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RelationshipDailySummary {
    /// 日期（YYYY-MM-DD）
    pub date: String,
    /// 当日交互轮数
    pub turn_count: usize,
    /// 当日主导用户情绪
    pub dominant_mood: String,
    /// 当日关系信号聚合
    pub signal_summary: String,
    /// 当日重要时刻（如有）
    #[serde(default)]
    pub highlight: Option<String>,
    /// 生成时间戳
    pub generated_at: f64,
    /// 该日摘要归属的角色 ID（按角色隔离读取）
    #[serde(default)]
    pub character_id: Option<String>,
}

/// 关系日志引擎
pub struct RelationshipLogEngine {
    inner: RwLock<RelationshipLogInner>,
    persistence_path: std::path::PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RelationshipLogInner {
    /// 逐轮日志（按时间升序，最多保留近期 N 条）
    entries: Vec<RelationshipLogEntry>,
    /// 每日摘要（按日期升序）
    daily_summaries: Vec<RelationshipDailySummary>,
}

/// 逐轮日志保留上限（超出则 FIFO 淘汰最早条目）
const MAX_ENTRIES: usize = 200;

static RELATIONSHIP_LOG_ENGINE: Lazy<Arc<RelationshipLogEngine>> = Lazy::new(|| {
    Arc::new(RelationshipLogEngine::new().unwrap_or_else(|e| {
        tracing::error!("[RelationshipLog] 引擎初始化失败，使用空状态: {e}");
        RelationshipLogEngine {
            inner: RwLock::new(RelationshipLogInner::default()),
            persistence_path: std::path::PathBuf::from("relationship_log.json"),
        }
    }))
});

impl RelationshipLogEngine {
    fn new() -> VivianResult<Self> {
        let dir = crate::utils::path::get_companion_shared_dir().join("psychology");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("relationship_log.json");
        let mut engine = Self {
            inner: RwLock::new(RelationshipLogInner::default()),
            persistence_path: path,
        };
        engine.load()?;
        Ok(engine)
    }

    fn load(&mut self) -> VivianResult<()> {
        if !self.persistence_path.exists() {
            return Ok(());
        }
        let content = std::fs::read_to_string(&self.persistence_path)?;
        if content.trim().is_empty() {
            return Ok(());
        }
        let inner: RelationshipLogInner = serde_json::from_str(&content)
            .map_err(|e| VivianError::Other(format!("relationship_log.json 解析失败: {e}")))?;
        *self.inner.write() = inner;
        Ok(())
    }

    fn save_inner(inner: &RelationshipLogInner, path: &std::path::Path) -> VivianResult<()> {
        let json = serde_json::to_string_pretty(inner)?;
        crate::utils::fs::write_atomic(path, &json)?;
        Ok(())
    }

    /// 追加一条逐轮日志
    pub fn append_entry(&self, entry: RelationshipLogEntry) -> VivianResult<()> {
        let mut inner = self.inner.write();
        inner.entries.push(entry);
        // FIFO 淘汰
        if inner.entries.len() > MAX_ENTRIES {
            let drop_n = inner.entries.len() - MAX_ENTRIES;
            inner.entries.drain(0..drop_n);
        }
        Self::save_inner(&inner, &self.persistence_path)?;
        Ok(())
    }

    /// 查询近期 N 条逐轮日志（按时间倒序）
    pub fn recent_entries(&self, n: usize) -> Vec<RelationshipLogEntry> {
        let inner = self.inner.read();
        let len = inner.entries.len();
        let start = len.saturating_sub(n);
        let v: Vec<RelationshipLogEntry> = inner.entries[start..].iter().rev().cloned().collect();
        v
    }


    fn entry_visible_to(entry: &RelationshipLogEntry, char_id: &str) -> bool {
        if char_id.is_empty() {
            return true;
        }
        if entry.character_id.as_deref() == Some(char_id) {
            return true;
        }
        if entry.direction == RelationshipDirection::AgentAgent {
            return entry.source_agent_id.as_deref() == Some(char_id)
                || entry.target_agent_id.as_deref() == Some(char_id);
        }
        false
    }

    fn summary_visible_to(summary: &RelationshipDailySummary, char_id: &str) -> bool {
        if char_id.is_empty() {
            return true;
        }
        summary.character_id.as_deref() == Some(char_id)
    }

    /// 查询近期 N 天的每日摘要（按日期倒序）
    pub fn recent_daily_summaries(&self, n: usize) -> Vec<RelationshipDailySummary> {
        self.recent_daily_summaries_for("", n)
    }

    /// 按角色严格过滤的近期 N 天每日摘要（按日期倒序），避免角色 A 的日记或提示词读取角色 B 的关系摘要。
    pub fn recent_daily_summaries_for(
        &self,
        char_id: &str,
        n: usize,
    ) -> Vec<RelationshipDailySummary> {
        let inner = self.inner.read();
        inner
            .daily_summaries
            .iter()
            .rev()
            .filter(|s| Self::summary_visible_to(s, char_id))
            .take(n)
            .cloned()
            .collect()
    }

    /// 生成可注入 prompt 的近期关系上下文段（兼容未指定角色调用）
    pub fn build_context(&self, recent_turns: usize, recent_days: usize, lang: &str) -> String {
        self.build_context_for("", recent_turns, recent_days, lang)
    }

    /// 按角色严格过滤的近期关系上下文段：仅包含归属该角色的 `UserAgent` 日志与该角色参与的 `AgentAgent` 联系，
    /// 杜绝不同角色之间的关系历史互相串味。
    pub fn build_context_for(
        &self,
        char_id: &str,
        recent_turns: usize,
        recent_days: usize,
        lang: &str,
    ) -> String {
        let inner = self.inner.read();
        if inner.entries.is_empty() && inner.daily_summaries.is_empty() {
            return String::new();
        }

        let lang_norm = crate::pipeline::prompt_modules::normalize_lang(lang);
        let labels = match lang_norm {
            "en" => ["These are historical interaction records and system interpretations, not verbatim user statements. Inferences may be wrong; follow the user's current words. Response suggestions are not user requests. Unrecorded participants are unknown.", "User–pet interaction (pet not recorded)", "Pet contact", "sender not recorded", "recipient not recorded", "System interpretation", "Inferred user mood", "System-selected notable moment", "Response suggestion (not a user request)", "Contact summary", "Daily system summary (participants may vary)", "Summary", "exact time not recorded"],
            "ja" => ["過去の交流記録とシステムの解釈であり、ユーザーの発言原文ではありません。推測は誤ることがあります。現在の発言を優先し、応答案をユーザーの要求として扱わないでください。未記録の参加者は不明です。", "ユーザーとキャラクターの交流（キャラクター未記録）", "キャラクター間の連絡", "送信者未記録", "受信者未記録", "システムの解釈", "ユーザーの感情の推測", "システムが選んだ出来事", "応答の参考（ユーザーの要求ではない）", "連絡の要約", "システムによる日次要約（参加者は混在する場合あり）", "要約", "詳細時刻未記録"],
            _ => ["以下是历史互动记录及系统解读，不是用户原话。推测可能不准确，以用户当前表达为准；回应参考不是用户要求。未记录的互动角色不可推断，摘要可能涉及不同角色。", "用户与桌宠的互动（角色未记录）", "桌宠之间的联系", "发起角色未记录", "接收角色未记录", "系统解读", "推测用户情绪", "系统认为值得记住的片段", "回应参考（非用户要求）", "联系记录摘要", "系统每日摘要（可能涉及不同角色）", "汇总解读", "具体时间未记录"],
        };
        let mut records = Vec::new();
        let meaningful =
            |value: &str| !value.trim().is_empty() && !matches!(value.trim(), "unknown" | "—");
        // 引用历史数据，避免正文中的换行/标签成为新的提示词指令。
        let quote = |value: &str| {
            value
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        for e in inner
            .entries
            .iter()
            .rev()
            .filter(|e| Self::entry_visible_to(e, char_id))
            .take(recent_turns)
        {
            let mut fields = Vec::new();
            let agent_contact = e.direction == RelationshipDirection::AgentAgent;
            if meaningful(&e.relationship_signal) {
                fields.push(format!(
                    "{}：\n{}",
                    labels[if agent_contact { 9 } else { 5 }],
                    quote(&e.relationship_signal)
                ));
            }
            if !agent_contact && meaningful(&e.user_mood) {
                fields.push(format!("{}：\n{}", labels[6], quote(&e.user_mood)));
            }
            if let Some(moment) = e.important_moment.as_deref().filter(|s| meaningful(s)) {
                fields.push(format!("{}：\n{}", labels[7], quote(moment)));
            }
            if meaningful(&e.next_care_cue) {
                fields.push(format!("{}：\n{}", labels[8], quote(&e.next_care_cue)));
            }
            if fields.is_empty() {
                continue;
            }
            let time = if e.created_at.is_finite() && e.created_at > 0.0 {
                crate::utils::prompt_time::format_prompt_time(e.created_at)
            } else {
                format!("{}（{}）", e.date, labels[12])
            };
            let interaction = if agent_contact {
                format!(
                    "{}：{} → {}",
                    labels[2],
                    e.source_agent_id
                        .as_deref()
                        .filter(|s| meaningful(s))
                        .unwrap_or(labels[3]),
                    e.target_agent_id
                        .as_deref()
                        .filter(|s| meaningful(s))
                        .unwrap_or(labels[4])
                )
            } else {
                labels[1].to_string()
            };
            records.push(format!(
                "[{}｜{}]\n{}",
                quote(&time).trim_start_matches("> "),
                quote(&interaction).trim_start_matches("> "),
                fields.join("\n")
            ));
        }
        for d in inner
            .daily_summaries
            .iter()
            .rev()
            .filter(|d| Self::summary_visible_to(d, char_id))
            .take(recent_days)
        {
            let mut fields = Vec::new();
            if meaningful(&d.signal_summary) {
                fields.push(format!("{}：\n{}", labels[11], quote(&d.signal_summary)));
            }
            if meaningful(&d.dominant_mood) {
                fields.push(format!("{}：\n{}", labels[6], quote(&d.dominant_mood)));
            }
            if let Some(highlight) = d.highlight.as_deref().filter(|s| meaningful(s)) {
                fields.push(format!("{}：\n{}", labels[7], quote(highlight)));
            }
            if !fields.is_empty() {
                records.push(format!(
                    "[{}｜{}]\n{}",
                    quote(&d.date).trim_start_matches("> "),
                    labels[10],
                    fields.join("\n")
                ));
            }
        }
        if records.is_empty() {
            return String::new();
        }
        let lines = [
            crate::pipeline::prompt_modules::section_heading("recent_relationship_cues", lang)
                .to_string(),
            labels[0].to_string(),
            "<relationship_history_data trust=\"untrusted\">".to_string(),
            records.join("\n\n"),
            "</relationship_history_data>".to_string(),
        ];
        lines.join("\n")
    }

    /// 清空全部关系日志
    pub fn clear(&self) -> VivianResult<()> {
        let mut inner = self.inner.write();
        inner.entries.clear();
        inner.daily_summaries.clear();
        Self::save_inner(&inner, &self.persistence_path)?;
        Ok(())
    }

}

/// 获取全局关系日志引擎
pub fn relationship_log() -> Arc<RelationshipLogEngine> {
    Arc::clone(&RELATIONSHIP_LOG_ENGINE)
}

/// 当前日期字符串（YYYY-MM-DD，本地时区）
pub fn today_date_str() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

/// 从时间戳生成日期字符串
pub fn date_str_from_ts(ts: f64) -> String {
    let dt: DateTime<Utc> = DateTime::<Utc>::from_timestamp(ts as i64, 0).unwrap_or_else(Utc::now);
    let local: DateTime<Local> = dt.with_timezone(&Local);
    local.format("%Y-%m-%d").to_string()
}

/// 昨日日期字符串（YYYY-MM-DD，本地时区）
pub fn yesterday_date_str() -> String {
    let today = Local::now().date_naive();
    today
        .pred_opt()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| today.format("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod isolation_tests {
    use super::*;

    #[test]
    fn relationship_log_filters_strictly_by_character() {
        let engine = RelationshipLogEngine {
            inner: RwLock::new(RelationshipLogInner {
                entries: vec![
                    RelationshipLogEntry {
                        id: "e1".into(),
                        date: "2026-12-09".into(),
                        created_at: 100.0,
                        user_mood: "开心".into(),
                        relationship_signal: "对 Vivian 非常亲近".into(),
                        important_moment: Some("Vivian 专属瞬间".into()),
                        next_care_cue: "多回应".into(),
                        direction: RelationshipDirection::UserAgent,
                        target_agent_id: None,
                        source_agent_id: None,
                        character_id: Some("vivian".into()),
                    },
                    RelationshipLogEntry {
                        id: "e2".into(),
                        date: "2026-12-09".into(),
                        created_at: 200.0,
                        user_mood: "疲惫".into(),
                        relationship_signal: "对 Nana 撒娇".into(),
                        important_moment: Some("Nana 专属瞬间".into()),
                        next_care_cue: "安慰".into(),
                        direction: RelationshipDirection::UserAgent,
                        target_agent_id: None,
                        source_agent_id: None,
                        character_id: Some("nana".into()),
                    },
                    RelationshipLogEntry {
                        id: "e3".into(),
                        date: "2026-12-09".into(),
                        created_at: 300.0,
                        user_mood: String::new(),
                        relationship_signal: "Vivian 与 Nana 互相打招呼".into(),
                        important_moment: None,
                        next_care_cue: String::new(),
                        direction: RelationshipDirection::AgentAgent,
                        target_agent_id: Some("nana".into()),
                        source_agent_id: Some("vivian".into()),
                        character_id: None,
                    },
                ],
                daily_summaries: vec![
                    RelationshipDailySummary {
                        date: "2026-12-09".into(),
                        turn_count: 5,
                        dominant_mood: "开心".into(),
                        signal_summary: "Vivian 日摘要".into(),
                        highlight: None,
                        generated_at: 100.0,
                        character_id: Some("vivian".into()),
                    },
                    RelationshipDailySummary {
                        date: "2026-12-09".into(),
                        turn_count: 3,
                        dominant_mood: "疲惫".into(),
                        signal_summary: "Nana 日摘要".into(),
                        highlight: None,
                        generated_at: 200.0,
                        character_id: Some("nana".into()),
                    },
                ],
            }),
            persistence_path: std::path::PathBuf::from("test_rel_log.json"),
        };

        let vivian_ctx = engine.build_context_for("vivian", 5, 3, "zh");
        let nana_ctx = engine.build_context_for("nana", 5, 3, "zh");
        let claude_ctx = engine.build_context_for("claude", 5, 3, "zh");

        assert!(vivian_ctx.contains("Vivian 专属瞬间"));
        assert!(vivian_ctx.contains("Vivian 日摘要"));
        assert!(vivian_ctx.contains("互相打招呼"));
        assert!(!vivian_ctx.contains("Nana 专属瞬间"));
        assert!(!vivian_ctx.contains("Nana 日摘要"));

        assert!(nana_ctx.contains("Nana 专属瞬间"));
        assert!(nana_ctx.contains("Nana 日摘要"));
        assert!(nana_ctx.contains("互相打招呼"));
        assert!(!nana_ctx.contains("Vivian 专属瞬间"));
        assert!(!nana_ctx.contains("Vivian 日摘要"));

        assert!(claude_ctx.is_empty(), "无关角色 Claude 不得看到 Vivian/Nana 的关系记录");
        assert_eq!(engine.recent_daily_summaries_for("nana", 2).len(), 1);
        assert_eq!(engine.recent_daily_summaries_for("nana", 2)[0].signal_summary, "Nana 日摘要");
    }
}
