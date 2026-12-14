//! 证据驱动记忆可信度评分（只读衰减 + 状态派生 + sub_zero 归档倒计时）。

use super::types::MemoryItem;

/// reinforcement 半衰期（天）：30 天衰到一半
pub const REIN_HALF_LIFE_DAYS: f64 = 30.0;
/// disputation 半衰期（天）：180 天衰到一半
pub const DISP_HALF_LIFE_DAYS: f64 = 180.0;
/// score ≤ 此阈值 → archive_candidate
pub const ARCHIVE_THRESHOLD: f64 = -2.0;
/// score ≥ 此阈值 → confirmed
pub const CONFIRMED_THRESHOLD: f64 = 1.0;
/// score ≥ 此阈值 → promoted
pub const PROMOTED_THRESHOLD: f64 = 2.0;
/// sub_zero_days 累计达此天数 → 真正归档
pub const ARCHIVE_DAYS: u32 = 14;

const SECS_PER_DAY: f64 = 86400.0;

/// 记忆的派生可信度状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceStatus {
    /// score ≥ 2.0，已晋升为长期核心记忆
    Promoted,
    /// 1.0 ≤ score < 2.0，已确认
    Confirmed,
    /// -2.0 < score < 1.0，待定
    Pending,
    /// score ≤ -2.0，归档候选
    ArchiveCandidate,
}

fn age_days(last_signal_at: f64, now: f64) -> f64 {
    if last_signal_at <= 0.0 {
        return 0.0;
    }
    let delta = now - last_signal_at;
    if delta <= 0.0 {
        return 0.0;
    }
    delta / SECS_PER_DAY
}

/// 衰减后的正面证据有效值：`reinforcement * 0.5^(age_days / 30)`
pub fn effective_reinforcement(memory: &MemoryItem, now: f64) -> f64 {
    let age = age_days(memory.rein_last_signal_at, now);
    memory.reinforcement * 0.5_f64.powf(age / REIN_HALF_LIFE_DAYS)
}

/// 衰减后的负面证据有效值：`disputation * 0.5^(age_days / 180)`
pub fn effective_disputation(memory: &MemoryItem, now: f64) -> f64 {
    let age = age_days(memory.disp_last_signal_at, now);
    memory.disputation * 0.5_f64.powf(age / DISP_HALF_LIFE_DAYS)
}

/// 计算证据评分（`protected` 记忆返回 `+∞`，永不归档）。
pub fn evidence_score(memory: &MemoryItem, now: f64) -> f64 {
    if memory.protected {
        return f64::INFINITY;
    }
    effective_reinforcement(memory, now) - effective_disputation(memory, now)
}

/// 派生记忆的可信度状态。
pub fn derive_status(memory: &MemoryItem, now: f64) -> EvidenceStatus {
    let s = evidence_score(memory, now);
    if s >= PROMOTED_THRESHOLD {
        EvidenceStatus::Promoted
    } else if s >= CONFIRMED_THRESHOLD {
        EvidenceStatus::Confirmed
    } else if s <= ARCHIVE_THRESHOLD {
        EvidenceStatus::ArchiveCandidate
    } else {
        EvidenceStatus::Pending
    }
}

fn today_date_str() -> String {
    use chrono::Local;
    Local::now().format("%Y-%m-%d").to_string()
}

/// 检查并递增 sub_zero_days（按自然日防抖）。
///
/// 累计达 `ARCHIVE_DAYS`（14 天）时返回 `should_archive = true`。
pub fn maybe_mark_sub_zero(memory: &mut MemoryItem, now: f64) -> (u32, bool) {
    if memory.protected {
        return (memory.sub_zero_days, false);
    }

    let score = evidence_score(memory, now);
    if score > ARCHIVE_THRESHOLD && memory.rebuttal_grace_remaining == 0 {
        if memory.sub_zero_days > 0 {
            memory.sub_zero_days = 0;
        }
        return (0, false);
    }

    let today = today_date_str();
    if memory.sub_zero_last_increment_date == today {
        return (memory.sub_zero_days, memory.sub_zero_days >= ARCHIVE_DAYS);
    }

    memory.sub_zero_days = memory.sub_zero_days.saturating_add(1);
    memory.sub_zero_last_increment_date = today;
    (memory.sub_zero_days, memory.sub_zero_days >= ARCHIVE_DAYS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::types::Granularity;

    fn make_mem() -> MemoryItem {
        MemoryItem::new("test".to_string(), Granularity::Summary, 0.5)
    }

    #[test]
    fn test_evidence_score_and_decay() {
        let mut m = make_mem();
        m.reinforcement = 2.0;
        m.rein_last_signal_at = 1_000_000.0;
        assert!((evidence_score(&m, 1_000_000.0) - 2.0).abs() < 1e-9);
        assert_eq!(derive_status(&m, 1_000_000.0), EvidenceStatus::Promoted);
        let after_30d = 1_000_000.0 + 30.0 * 86400.0;
        assert!((effective_reinforcement(&m, after_30d) - 1.0).abs() < 1e-6);
        assert_eq!(derive_status(&m, after_30d), EvidenceStatus::Confirmed);
    }

    #[test]
    fn test_protected_memory_is_always_promoted() {
        let mut m = make_mem();
        m.protected = true;
        m.disputation = 100.0;
        assert!(evidence_score(&m, 1_000_000.0).is_infinite());
        assert_eq!(derive_status(&m, 1_000_000.0), EvidenceStatus::Promoted);
        assert_eq!(maybe_mark_sub_zero(&mut m, 1_000_000.0), (0, false));
    }

    #[test]
    fn test_sub_zero_archive_countdown() {
        let mut m = make_mem();
        m.disputation = 3.0;
        m.disp_last_signal_at = 1_000_000.0;
        let (days, archive) = maybe_mark_sub_zero(&mut m, 1_000_000.0);
        assert_eq!(days, 1);
        assert!(!archive);
        let (days2, archive2) = maybe_mark_sub_zero(&mut m, 1_000_000.0);
        assert_eq!(days2, 1);
        assert!(!archive2);
    }
}
