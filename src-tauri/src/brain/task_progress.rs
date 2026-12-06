//! 长任务的结构化进度文档：索引常驻上下文，明细按需拉取。
//!
//! 跨多轮、多次值守唤醒的编码会话需要一份可随时恢复的紧凑任务状态：
//! - **索引**（目标 / 状态 / 已完成要点 / 下一步 / 阻塞）每轮注入上下文，
//!   模型不必回放全量历史就知道"上次跑到哪了"；
//! - **明细**（长记录、验证过程、决策依据）不常驻，由 `task_progress`
//!   工具按需读取，与延迟加载工具同一套预算纪律。
//!
//! 存储：`characters/<char_id>/work/progress/<session_id>.json`，按角色隔离，
//! 原子写（tmp + rename）。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::utils::path::get_character_data_dir;

/// 索引行数上限：再多就不是索引，是第二份历史。
const MAX_INDEX_LINES: usize = 16;
/// 单行索引长度上限。
const MAX_INDEX_LINE_CHARS: usize = 200;
/// 目标长度上限。
const MAX_GOAL_CHARS: usize = 500;
/// 明细长度上限（超限截断保留最新尾部）。
const MAX_DETAILS_CHARS: usize = 20_000;
/// 索引注入上下文的总字符预算。
const INDEX_RESIDENT_CHARS: usize = 1_500;

/// 合法的进度状态值。
pub const STATUSES: &[&str] = &["pending", "in_progress", "blocked", "done"];

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaskProgress {
    /// 任务目标（一句话终态）。
    #[serde(default)]
    pub goal: String,
    /// pending / in_progress / blocked / done
    #[serde(default)]
    pub status: String,
    /// 索引行：每条一行（已完成要点、下一步、阻塞、关键决定）。
    #[serde(default)]
    pub index: Vec<String>,
    /// 明细：长记录，不常驻上下文，按需读取。
    #[serde(default)]
    pub details: String,
    /// 最近更新时间（Unix 秒）。
    #[serde(default)]
    pub updated_at: i64,
}

fn progress_path(char_id: &str, session_id: &str) -> Option<PathBuf> {
    // 会话 ID 直接进文件名：拒绝路径分隔符与相对片段，防止越目录写入。
    if session_id.is_empty()
        || session_id.contains("..")
        || session_id.contains('/')
        || session_id.contains('\\')
    {
        return None;
    }
    Some(
        get_character_data_dir(char_id)
            .join("work")
            .join("progress")
            .join(format!("{session_id}.json")),
    )
}

pub fn load(char_id: &str, session_id: &str) -> Option<TaskProgress> {
    let path = progress_path(char_id, session_id)?;
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

pub fn save(char_id: &str, session_id: &str, progress: &TaskProgress) -> Result<(), String> {
    let path = progress_path(char_id, session_id).ok_or("非法会话 ID")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(progress).map_err(|e| e.to_string())?;
    crate::utils::fs::write_atomic(&path, &json).map_err(|e| e.to_string())
}

/// 明细的两种更新方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailsMode {
    Replace,
    Append,
}

/// 更新进度文档：给出的字段覆盖，未给出的保留原值。
pub fn write(
    char_id: &str,
    session_id: &str,
    goal: Option<&str>,
    status: Option<&str>,
    index: Option<Vec<String>>,
    details: Option<&str>,
    details_mode: DetailsMode,
) -> Result<TaskProgress, String> {
    if let Some(status) = status {
        if !STATUSES.contains(&status) {
            return Err(format!("status 必须是 {:?} 之一", STATUSES));
        }
    }
    let mut progress = load(char_id, session_id).unwrap_or_default();
    if let Some(goal) = goal {
        progress.goal = goal.trim().chars().take(MAX_GOAL_CHARS).collect();
    }
    if let Some(status) = status {
        progress.status = status.to_string();
    }
    if let Some(index) = index {
        let cleaned: Vec<String> = index
            .into_iter()
            .map(|line| line.trim().chars().take(MAX_INDEX_LINE_CHARS).collect::<String>())
            .filter(|line| !line.is_empty())
            .take(MAX_INDEX_LINES)
            .collect();
        progress.index = cleaned;
    }
    if let Some(details) = details {
        progress.details = match details_mode {
            DetailsMode::Replace => details.chars().take(MAX_DETAILS_CHARS).collect(),
            DetailsMode::Append => {
                let merged = if progress.details.is_empty() {
                    details.to_string()
                } else {
                    format!("{}\n{}", progress.details, details)
                };
                // 追加超限保留最新尾部：明细按时间顺序书写，尾部信息价值最高。
                let mut chars: Vec<char> = merged.chars().collect();
                if chars.len() > MAX_DETAILS_CHARS {
                    chars.drain(..chars.len() - MAX_DETAILS_CHARS);
                }
                chars.into_iter().collect()
            }
        };
    }
    if progress.status.is_empty() {
        progress.status = "in_progress".to_string();
    }
    progress.updated_at = chrono::Utc::now().timestamp();
    save(char_id, session_id, &progress)?;
    Ok(progress)
}

/// 渲染常驻索引块（目标/状态/索引行 + 明细获取指引）。
/// 空文档（没有索引也没有目标）返回空串，跳过注入。
pub fn render_index(progress: &TaskProgress) -> String {
    if progress.goal.trim().is_empty() && progress.index.is_empty() {
        return String::new();
    }
    let mut lines = Vec::new();
    if !progress.goal.trim().is_empty() {
        lines.push(format!("目标：{}", progress.goal.trim()));
    }
    let updated = chrono::DateTime::<chrono::Utc>::from_timestamp(progress.updated_at, 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    lines.push(format!(
        "状态：{}（更新 {}）",
        if progress.status.is_empty() { "in_progress" } else { &progress.status },
        updated
    ));
    for line in &progress.index {
        lines.push(format!("- {line}"));
    }
    let mut text = crate::utils::truncate_chars_with_ellipsis(&lines.join("\n"), INDEX_RESIDENT_CHARS);
    if !progress.details.is_empty() {
        text.push_str("\n（明细未常驻：用 task_progress 工具 action=read 获取）");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 落盘用例依赖隔离 runner 预先设置的 VIVIAN_TEST_DATA_DIR；
    /// 每个用例用唯一角色 ID，避免并行测试互相覆盖。
    fn isolated_char(tag: &str) -> String {
        assert!(
            std::env::var_os("VIVIAN_TEST_DATA_DIR").is_some(),
            "Run via the isolated Rust test runner"
        );
        format!("task_progress_{tag}")
    }

    #[test]
    fn rejects_unsafe_session_ids() {
        assert!(progress_path("c", "").is_none());
        assert!(progress_path("c", "../evil").is_none());
        assert!(progress_path("c", "a/b").is_none());
        assert!(progress_path("c", "a\\b").is_none());
        assert!(progress_path("c", "cs_123").is_some());
    }

    #[test]
    fn caps_index_and_status_validation() {
        let char_id = isolated_char("caps");
        assert!(write(&char_id, "s1", Some("g"), Some("weird"), None, None, DetailsMode::Replace).is_err());
        let big: Vec<String> = (0..40).map(|i| format!("line {i}")).collect();
        let progress = write(&char_id, "s1", Some("g"), Some("in_progress"), Some(big), None, DetailsMode::Replace).unwrap();
        assert_eq!(progress.index.len(), MAX_INDEX_LINES);
        assert_eq!(progress.status, "in_progress");
        let reread = load(&char_id, "s1").unwrap();
        assert_eq!(reread.index.len(), MAX_INDEX_LINES);
        assert_eq!(reread.goal, "g");
    }

    #[test]
    fn append_keeps_latest_tail_within_cap() {
        let char_id = isolated_char("append");
        let filler = "x".repeat(MAX_DETAILS_CHARS);
        write(&char_id, "s1", None, None, None, Some(&filler), DetailsMode::Replace).unwrap();
        let progress = write(&char_id, "s1", None, None, None, Some("NEWEST"), DetailsMode::Append).unwrap();
        assert!(progress.details.ends_with("NEWEST"));
        assert!(progress.details.chars().count() <= MAX_DETAILS_CHARS);
    }

    #[test]
    fn render_index_skips_empty_and_points_to_details() {
        let empty = TaskProgress::default();
        assert!(render_index(&empty).is_empty());
        let with_details = TaskProgress {
            goal: "做一个 PPT".into(),
            status: "blocked".into(),
            index: vec!["大纲已确认".into(), "等待素材".into()],
            details: "很长的记录".into(),
            updated_at: 1_700_000_000,
        };
        let text = render_index(&with_details);
        assert!(text.contains("做一个 PPT"));
        assert!(text.contains("blocked"));
        assert!(text.contains("等待素材"));
        assert!(text.contains("action=read"));
    }
}
