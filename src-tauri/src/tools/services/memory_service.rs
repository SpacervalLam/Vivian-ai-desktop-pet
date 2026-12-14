//! 记忆服务 - MemoryManager 的业务方法封装
//!
//! 提供记忆读写、偏好管理、日记记录、互动查询、上下文总结等业务方法。
//! 所有方法接收 `&MemoryManager` 参数，由调用方按角色 ID 从 character_registry 获取，
//! 不再持有全局单例，确保多角色记忆隔离。

use serde_json::{json, Value};

use crate::memory::MemoryManager;

/// 记忆服务：无状态的业务方法集合
pub struct MemoryService;

impl MemoryService {
    /// 获取最近互动记录（granularity=turn 且在时间窗内）
    pub async fn get_recent_interactions(
        mgr: &MemoryManager,
        time_range_hours: u64,
        limit: usize,
    ) -> Result<Value, String> {
        let all = mgr.get_all_memories().await.map_err(|e| e.to_string())?;
        let now = current_timestamp();
        let window_start = now - (time_range_hours as f64) * 3600.0;

        let mut interactions: Vec<Value> = all
            .into_iter()
            .filter(|m| m.granularity == "turn" && m.timestamp >= window_start)
            .map(|m| {
                json!({
                    "id": m.id,
                    "content": m.content,
                    "timestamp": m.timestamp,
                    "importance": m.importance,
                    "tags": m.tags,
                })
            })
            .collect();

        let count = interactions.len();
        interactions.sort_by(|a, b| {
            let ta = a.get("timestamp").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let tb = b.get("timestamp").and_then(|v| v.as_f64()).unwrap_or(0.0);
            tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal)
        });
        interactions.truncate(limit);

        Ok(json!({
            "interactions": interactions,
            "count": count,
            "time_range_hours": time_range_hours,
        }))
    }

    /// 总结今日上下文（日期、偏好、今日记忆、桌宠状态）
    pub async fn summarize_today_context(mgr: &MemoryManager) -> Result<Value, String> {
        let all = mgr.get_all_memories().await.map_err(|e| e.to_string())?;

        let now = chrono::Local::now();
        let date = now.format("%Y-%m-%d").to_string();
        let weekday = now.format("%A").to_string();

        // 今日 0 点的时间戳
        let today_start = now
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp() as f64;

        let today_memories: Vec<Value> = all
            .iter()
            .filter(|m| m.timestamp >= today_start)
            .map(|m| {
                json!({
                    "id": m.id,
                    "content": m.content,
                    "timestamp": m.timestamp,
                    "importance": m.importance,
                })
            })
            .collect();

        let preferences: Vec<Value> = all
            .iter()
            .filter(|m| m.tags.iter().any(|t| t == "preference"))
            .map(|m| {
                json!({
                    "id": m.id,
                    "content": m.content,
                    "tags": m.tags,
                })
            })
            .collect();

        Ok(json!({
            "date": date,
            "weekday": weekday,
            "preferences": preferences,
            "today_memories": today_memories,
            "pet_state": {"mood": "idle"},
        }))
    }
}

fn current_timestamp() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}
