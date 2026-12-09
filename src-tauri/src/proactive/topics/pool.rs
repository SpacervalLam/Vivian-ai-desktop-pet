//! 话题冷却池：持久化记录主动话题的最近使用时间，避免重复提及。

use std::collections::HashMap;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::error::{VivianError, VivianResult};

/// 话题使用记录（持久化）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TopicUsageState {
    /// topic_key ("category/name") → 上次使用时间戳
    #[serde(default)]
    pub last_used: HashMap<String, f64>,
}

/// 话题冷却池
pub struct TopicPool {
    state: RwLock<TopicUsageState>,
    /// 默认冷却秒数（同话题 6 小时内不重复）
    cooldown_seconds: f64,
}

impl TopicPool {
    pub fn new() -> VivianResult<Self> {
        let dir = crate::utils::path::get_companion_shared_dir().join("proactive");
        Self::with_dir(dir)
    }

    /// 按角色隔离的话题冷却池：读取 `<char_dir>/proactive/topics.json`。
    pub fn for_character(char_id: &str) -> VivianResult<Self> {
        let dir = crate::utils::path::get_companion_data_dir(char_id).join("proactive");
        Self::with_dir(dir)
    }

    fn with_dir(dir: std::path::PathBuf) -> VivianResult<Self> {
        std::fs::create_dir_all(&dir)
            .map_err(|e| VivianError::Memory(format!("创建主动对话目录失败: {e}")))?;
        let path = dir.join("topics.json");
        let state =
            crate::utils::fs::load_json_or_backup::<TopicUsageState>(&path).unwrap_or_default();
        Ok(Self {
            state: RwLock::new(state),
            cooldown_seconds: 6.0 * 3600.0,
        })
    }

    /// 获取状态摘要
    pub fn status(&self) -> serde_json::Value {
        let state = self.state.read();
        serde_json::json!({
            "tracked_topics": state.last_used.len(),
            "cooldown_seconds": self.cooldown_seconds,
        })
    }
}

impl Default for TopicPool {
    fn default() -> Self {
        Self::new().unwrap_or_else(|e| {
            tracing::warn!("话题池初始化失败，使用内存模式: {e}");
            Self {
                state: RwLock::new(TopicUsageState::default()),
                cooldown_seconds: 6.0 * 3600.0,
            }
        })
    }
}
