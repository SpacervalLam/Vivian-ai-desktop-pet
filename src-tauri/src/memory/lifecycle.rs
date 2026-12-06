//! 记忆健康度评分：综合证据强度、衰减后重要性、创建时间时效与访问时效。

use super::evidence::evidence_score;
use super::retention::QuadraticDecay;
use super::types::MemoryItem;

const EVIDENCE_WEIGHT: f64 = 0.40;
const IMPORTANCE_WEIGHT: f64 = 0.30;
const RECENCY_WEIGHT: f64 = 0.20;
const USAGE_WEIGHT: f64 = 0.10;
const RECENCY_HALFLIFE_HOURS: f64 = 24.0;
const USAGE_HALFLIFE_HOURS: f64 = 72.0;

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

/// 计算单条记忆的健康度 `[0, 1]`（`protected` 条目恒返回 `1.0`）。
pub fn health_score(memory: &MemoryItem, now: f64) -> f64 {
    if memory.protected {
        return 1.0;
    }

    let evidence_term = sigmoid(evidence_score(memory, now));
    let importance_term = QuadraticDecay::decayed_importance(memory, now);
    let age_hours = ((now - memory.timestamp).max(0.0)) / 3600.0;
    let recency_term = (-age_hours / RECENCY_HALFLIFE_HOURS).exp();
    let usage_term = if memory.last_visit_at <= 0.0 {
        0.5
    } else {
        let since_hours = ((now - memory.last_visit_at).max(0.0)) / 3600.0;
        (-since_hours / USAGE_HALFLIFE_HOURS).exp()
    };

    (EVIDENCE_WEIGHT * evidence_term
        + IMPORTANCE_WEIGHT * importance_term
        + RECENCY_WEIGHT * recency_term
        + USAGE_WEIGHT * usage_term)
        .clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::types::Granularity;

    #[test]
    fn health_score_reflects_protection_evidence_and_recency() {
        let now = 1_700_000_000.0;
        let mut protected = MemoryItem::new("core".into(), Granularity::Summary, 0.5);
        protected.protected = true;
        assert_eq!(health_score(&protected, now), 1.0);

        let mut reinforced = MemoryItem::new("ok".into(), Granularity::Summary, 0.6);
        reinforced.timestamp = now;
        reinforced.reinforcement = 3.0;
        reinforced.rein_last_signal_at = now;
        let mut rebutted = reinforced.clone();
        rebutted.reinforcement = 0.0;
        rebutted.disputation = 3.0;
        rebutted.disp_last_signal_at = now;
        assert!(health_score(&reinforced, now) > health_score(&rebutted, now));

        let mut old = reinforced.clone();
        old.timestamp = now - 72.0 * 3600.0;
        assert!(health_score(&reinforced, now) > health_score(&old, now));
    }
}
