//! 主动性的 per-trigger 偏好学习
//!
//! 追踪每种主动触发类型的用户响应率（responded vs ignored），
//! 动态调整该触发器未来的触发概率。
//!
//! 学习目标：
//! - 用户经常响应的触发类型 → 降低阈值，更积极地触发
//! - 用户经常忽略的触发类型 → 提高阈值，减少打扰
//!
//! 算法：指数加权移动平均（EWMA）
//! - success_rate = α * recent_outcome + (1-α) * success_rate
//! - α = 0.3（近期权重 30%，历史权重 70%）
//! - probability_multiplier = clamp(0.3, 2.0, success_rate / baseline)
//!
//! 集成点：
//! - `push_message` 时调用 `record_trigger_fired`
//! - `on_user_interacted` 时调用 `record_response(true)`
//! - `on_ignored` 时调用 `record_response(false)`
//! - 触发判断时调用 `get_probability_multiplier` 调整原始概率

use std::collections::HashMap;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use super::triggers::ProactiveTrigger;

/// 学习速率（EWMA 的 α 参数）
const LEARNING_RATE: f64 = 0.3;
/// 初始成功率假设（新触发器的先验）
const INITIAL_SUCCESS_RATE: f64 = 0.5;
/// 最小概率乘数（不会把概率降到 0，保留恢复机会）
const MIN_MULTIPLIER: f64 = 0.3;
/// 最大概率乘数（不会让概率无限增长）
const MAX_MULTIPLIER: f64 = 2.0;
/// 评估所需的最小样本数（低于此数不调整）
const MIN_SAMPLES: u32 = 3;

/// 单个触发器的学习统计
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerStats {
    /// EWMA 成功率（0.0-1.0）
    pub success_rate: f64,
    /// 总触发次数
    pub total_fired: u32,
    /// 总响应次数
    pub total_responded: u32,
    /// 总忽略次数
    pub total_ignored: u32,
}

impl Default for TriggerStats {
    fn default() -> Self {
        Self {
            success_rate: INITIAL_SUCCESS_RATE,
            total_fired: 0,
            total_responded: 0,
            total_ignored: 0,
        }
    }
}

/// 触发偏好学习器
pub struct TriggerPreferenceLearner {
    stats: RwLock<HashMap<String, TriggerStats>>,
    // Keep delivery context and time together. Never persist window titles.
    pending: parking_lot::Mutex<Option<(Vec<String>, f64)>>,
    /// 持久化路径
    persistence_path: std::path::PathBuf,
}

impl TriggerPreferenceLearner {
    pub fn new() -> Self {
        let proactive_dir = crate::utils::path::get_companion_shared_dir().join("proactive");
        Self::with_dir(proactive_dir)
    }

    /// 按角色隔离的触发偏好学习器：持久化到 `<char_dir>/proactive/trigger_preferences.json`，
    /// 保证用户对角色 A 的回应/忽略不会污染角色 B 的主动触发权重。
    pub fn for_character(char_id: &str) -> Self {
        let proactive_dir = crate::utils::path::get_companion_data_dir(char_id).join("proactive");
        Self::with_dir(proactive_dir)
    }

    fn with_dir(proactive_dir: std::path::PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&proactive_dir);
        let persistence_path = proactive_dir.join("trigger_preferences.json");
        let learner = Self {
            stats: RwLock::new(HashMap::new()),
            pending: parking_lot::Mutex::new(None),
            persistence_path,
        };
        learner.load_from_disk();
        learner
    }

    /// 记录触发器已实际投递（在 record_delivered 时调用）
    pub fn record_trigger_fired(&self, trigger: ProactiveTrigger) {
        self.delivered_in(trigger, "");
    }

    fn category_key(trigger: ProactiveTrigger, category: &str) -> Option<String> {
        match category {
            "coding" | "office" | "browser" | "chat" | "game" | "video" | "media" | "utility"
            | "other" => Some(format!("{}@{}", trigger.as_str(), category)),
            _ => None,
        }
    }

    pub fn delivered_in(&self, trigger: ProactiveTrigger, category: &str) {
        let mut keys = vec![trigger.as_str().to_string()];
        keys.extend(Self::category_key(trigger, category));
        {
            let mut pending = self.pending.lock();
            let mut stats = self.stats.write();
            for key in &keys {
                let entry = stats.entry(key.clone()).or_default();
                entry.total_fired = entry.total_fired.saturating_add(1);
            }
            *pending = Some((keys, current_timestamp()));
        }
        if let Err(e) = self.save_to_disk() {
            tracing::warn!("[PreferenceLearner] 持久化失败: {e}");
        }
    }

    pub fn cancel_pending(&self) {
        self.pending.lock().take();
    }

    pub fn record_response(&self, responded: bool) {
        let Some((keys, at)) = self.pending.lock().take() else {
            return;
        };
        if !(0.0..=300.0).contains(&(current_timestamp() - at)) {
            return;
        }
        {
            let mut stats = self.stats.write();
            for key in keys {
                let entry = stats.entry(key).or_default();
                let outcome = if responded { 1.0 } else { 0.0 };
                entry.success_rate =
                    LEARNING_RATE * outcome + (1.0 - LEARNING_RATE) * entry.success_rate;
                if responded {
                    entry.total_responded = entry.total_responded.saturating_add(1);
                } else {
                    entry.total_ignored = entry.total_ignored.saturating_add(1);
                }
            }
        }
        if let Err(e) = self.save_to_disk() {
            tracing::warn!("[PreferenceLearner] 持久化失败: {e}");
        }
    }

    pub fn get_probability_multiplier(&self, trigger: ProactiveTrigger) -> f64 {
        self.multiplier_in(trigger, "")
    }

    pub fn multiplier_in(&self, trigger: ProactiveTrigger, category: &str) -> f64 {
        let stats = self.stats.read();
        let learned = |key: &str| {
            stats
                .get(key)
                .filter(|s| s.total_responded.saturating_add(s.total_ignored) >= MIN_SAMPLES)
                .map(|s| {
                    (s.success_rate / INITIAL_SUCCESS_RATE).clamp(MIN_MULTIPLIER, MAX_MULTIPLIER)
                })
        };
        // Unseen contexts stay close to neutral. A global pattern is only a weak prior.
        let global = learned(trigger.as_str()).unwrap_or(1.0);
        match Self::category_key(trigger, category) {
            None => global,
            Some(key) => 0.2 * global + 0.8 * learned(&key).unwrap_or(1.0),
        }
    }

    /// 获取所有触发器的统计快照（供调试/状态面板使用）
    pub fn snapshot(&self) -> HashMap<String, TriggerStats> {
        self.stats.read().clone()
    }

    fn load_from_disk(&self) {
        if !self.persistence_path.exists() {
            return;
        }
        let Ok(content) = std::fs::read_to_string(&self.persistence_path) else {
            return;
        };
        if let Ok(loaded) = serde_json::from_str::<HashMap<String, TriggerStats>>(&content) {
            *self.stats.write() = loaded;
        }
    }

    fn save_to_disk(&self) -> Result<(), String> {
        let stats = self.stats.read();
        let json = serde_json::to_string_pretty(&*stats).map_err(|e| format!("序列化失败: {e}"))?;
        crate::utils::fs::write_atomic(&self.persistence_path, &json)
            .map_err(|e| format!("持久化失败: {e}"))?;
        Ok(())
    }
}

impl Default for TriggerPreferenceLearner {
    fn default() -> Self {
        Self::new()
    }
}

fn current_timestamp() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contextual_timing_tracks_only_observed_outcomes() {
        let dir = tempfile::tempdir().unwrap();
        let learner = TriggerPreferenceLearner::with_dir(dir.path().into());
        let trigger = ProactiveTrigger::Spontaneous;
        for _ in 0..4 {
            learner.delivered_in(trigger, "coding");
            learner.record_response(false);
            learner.record_response(true);
            learner.delivered_in(trigger, "chat");
            learner.record_response(true);
            learner.delivered_in(trigger, "office");
            learner.cancel_pending();
            learner.record_response(false);
        }
        learner.delivered_in(trigger, "secret window title");
        let restored = TriggerPreferenceLearner::with_dir(dir.path().into());
        assert!(restored.multiplier_in(trigger, "coding") < 0.75);
        assert!(restored.multiplier_in(trigger, "chat") > 1.25);
        assert_eq!(restored.snapshot()["spontaneous@office"].total_ignored, 0);
        assert!(!restored.snapshot().keys().any(|k| k.contains("secret")));
    }

    #[test]
    fn test_initial_multiplier() {
        let learner = TriggerPreferenceLearner::new();
        // 新触发器，样本不足，应返回 1.0
        let m = learner.get_probability_multiplier(ProactiveTrigger::Icebreaker);
        assert!((m - 1.0).abs() < 0.01);
    }

    #[test]
    fn test_learning_adjustment() {
        let learner = TriggerPreferenceLearner::new();
        // 触发 5 次都被忽略
        for _ in 0..5 {
            learner.record_trigger_fired(ProactiveTrigger::Spontaneous);
            learner.record_response(false);
        }
        let m = learner.get_probability_multiplier(ProactiveTrigger::Spontaneous);
        // 被忽略 5 次，success_rate 应很低，乘数应 < 1.0
        assert!(m < 1.0, "忽略后乘数应降低，实际: {}", m);
        assert!(m >= MIN_MULTIPLIER, "乘数不应低于最小值");
    }

    #[test]
    fn test_response_boost() {
        let learner = TriggerPreferenceLearner::new();
        // 触发 5 次都响应
        for _ in 0..5 {
            learner.record_trigger_fired(ProactiveTrigger::WelcomeBack);
            learner.record_response(true);
        }
        let m = learner.get_probability_multiplier(ProactiveTrigger::WelcomeBack);
        // 响应 5 次，success_rate 应很高，乘数应 > 1.0
        assert!(m > 1.0, "响应后乘数应升高，实际: {}", m);
        assert!(m <= MAX_MULTIPLIER, "乘数不应超过最大值");
    }

    #[test]
    fn test_character_learners_use_distinct_persistence_files() {
        let dir_a = std::env::temp_dir().join(format!("vivian_pref_a_{}", std::process::id()));
        let dir_b = std::env::temp_dir().join(format!("vivian_pref_b_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);

        let vivian = TriggerPreferenceLearner::with_dir(dir_a.clone());
        let nana = TriggerPreferenceLearner::with_dir(dir_b.clone());
        for _ in 0..5 {
            vivian.record_trigger_fired(ProactiveTrigger::Spontaneous);
            vivian.record_response(false);
        }
        assert!(vivian.get_probability_multiplier(ProactiveTrigger::Spontaneous) < 1.0);
        // 重新从磁盘加载 Nana，完全不受 Vivian 多次被忽略的影响
        let nana_reloaded = TriggerPreferenceLearner::with_dir(dir_b.clone());
        assert!(
            (nana.get_probability_multiplier(ProactiveTrigger::Spontaneous) - 1.0).abs() < 0.01
        );
        assert!(
            (nana_reloaded.get_probability_multiplier(ProactiveTrigger::Spontaneous) - 1.0).abs()
                < 0.01
        );

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }
}
