//! Mind Inspector 命令 —— 为「心智观察器」前端提供认知调试数据。
//!
//! - [`get_recent_reasoning_traces`]：最近的推理轨迹列表（按角色索引）
//! - [`get_last_prompt_breakdown`]：最近一次 Prompt 组装分区分解（实际对话后缓存）
//! - [`get_sessions`]：会话列表（含状态/能量/新颖度）

use std::sync::Arc;

use tauri::State;

use crate::conversation::CONVERSATION_MANAGER;
use crate::mind::reasoning_trace::{PromptBreakdown, ReasoningTrace, SessionView};
use crate::state::AppState;

#[derive(serde::Serialize)]
pub struct UsagePromptSnapshot {
    character_id: String,
    character_name: String,
    timestamp: f64,
    total_tokens: usize,
    total_chars: usize,
    sections: usize,
}

/// Latest observed assembly metadata only. Prompt bodies are loaded on demand
/// through get_last_prompt_breakdown, never reconstructed from current templates.
#[tauri::command]
pub fn get_usage_prompt_snapshots(state: State<'_, Arc<AppState>>) -> Vec<UsagePromptSnapshot> {
    let characters: Vec<_> = state
        .characters
        .read()
        .values()
        .map(|character| (character.id.clone(), character.name.clone()))
        .collect();
    let traces = state.reasoning_traces.read();
    let mut snapshots: Vec<_> = characters
        .into_iter()
        .filter_map(|(id, name)| {
            traces
                .get_last_prompt(&id)
                .map(|prompt| UsagePromptSnapshot {
                    character_id: id,
                    character_name: name,
                    timestamp: prompt.timestamp,
                    total_tokens: prompt.total_tokens,
                    total_chars: prompt.total_chars,
                    sections: prompt
                        .sections
                        .iter()
                        .filter(|section| section.present || section.char_count > 0)
                        .count(),
                })
        })
        .collect();
    snapshots.sort_by(|a, b| {
        b.timestamp
            .total_cmp(&a.timestamp)
            .then(a.character_id.cmp(&b.character_id))
    });
    snapshots
}

/// 获取最近的推理轨迹列表
///
/// - `character_id`：角色 ID
/// - `limit`：最多返回条数，默认 20，上限 50
#[tauri::command]
pub fn get_recent_reasoning_traces(
    state: State<'_, Arc<AppState>>,
    character_id: String,
    limit: Option<usize>,
) -> Result<Vec<ReasoningTrace>, String> {
    let limit = limit.unwrap_or(20).min(50);
    Ok(state
        .reasoning_traces
        .read()
        .get_recent_traces(&character_id, limit))
}

/// 获取最近一次 Prompt 组装分解
#[tauri::command]
pub fn get_last_prompt_breakdown(
    state: State<'_, Arc<AppState>>,
    character_id: String,
) -> Result<Option<PromptBreakdown>, String> {
    Ok(state
        .reasoning_traces
        .read()
        .get_last_prompt(&character_id)
        .cloned())
}

/// 获取会话列表
///
/// - `character_id`：可选角色 ID 过滤（None = 所有角色的会话）
/// - `limit`：最多返回条数，默认 50
///
/// 按 `last_active_at` 倒序排列。
#[tauri::command]
pub fn get_sessions(
    character_id: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<SessionView>, String> {
    let limit = limit.unwrap_or(50);
    let mut views: Vec<SessionView> = CONVERSATION_MANAGER
        .list_all()
        .into_iter()
        .filter(|conv| {
            // character_id 为 None 时返回所有；否则只返回该角色参与的会话
            match &character_id {
                None => true,
                Some(cid) => conv.participants.iter().any(|p| p == cid),
            }
        })
        .map(|conv| SessionView {
            id: conv.id,
            participants: conv.participants,
            started_at: conv.created_at,
            ended_at: conv.closed_at,
            rounds: conv.rounds as usize,
            energy: conv.energy as f32,
            novelty: conv.novelty as f32,
            status: conv.state.as_str().to_string(),
            close_reason: conv.close_reason.map(|r| r.as_str().to_string()),
            last_active_at: conv.last_active_at,
        })
        .collect();

    // 按 last_active_at 倒序
    views.sort_by(|a, b| b.last_active_at.partial_cmp(&a.last_active_at).unwrap_or(std::cmp::Ordering::Equal));
    views.truncate(limit);
    Ok(views)
}
