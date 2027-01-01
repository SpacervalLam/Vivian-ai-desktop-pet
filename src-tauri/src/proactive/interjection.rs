//! Opportunity estimates are heuristic model scores, not calibrated probabilities.
//! Time is a bounded penalty; only delivered speech advances the speech timestamp.
use parking_lot::Mutex;
use std::{collections::VecDeque, sync::Arc};

#[derive(Debug, Clone, Copy)]
pub struct Opportunity {
    pub relevance: f64,
    pub novelty: f64,
    pub timing: f64,
}

impl Opportunity {
    pub fn parse(text: &str) -> Option<Self> {
        let start = text.find('{')?;
        let end = text.rfind('}')?;
        let value: serde_json::Value = serde_json::from_str(text.get(start..=end)?).ok()?;
        Self::new(
            value.get("relevance")?.as_f64()?,
            value.get("novelty")?.as_f64()?,
            value.get("timing")?.as_f64()?,
        )
    }

    pub fn new(relevance: f64, novelty: f64, timing: f64) -> Option<Self> {
        [relevance, novelty, timing]
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            .then_some(Self {
                relevance,
                novelty,
                timing,
            })
    }

    pub fn evaluate(self, now: f64, last_spoken: Option<f64>) -> Decision {
        self.evaluate_with_social_context(now, last_spoken, 0.75)
    }

    /// 融合社交电量的旁观插话评估：
    /// - 电量充沛（≥0.75）时保持原门槛（与旧版逐字等价）；
    /// - 电量偏低时增加轻微精力阻力（最多 +0.10），让刚连聊过的角色更懂得留白。
    pub fn evaluate_with_social_context(
        self,
        now: f64,
        last_spoken: Option<f64>,
        social_battery: f32,
    ) -> Decision {
        let confidence = 0.45 * self.relevance + 0.30 * self.novelty + 0.25 * self.timing;
        let time_penalty = last_spoken
            .map(|last| {
                let elapsed = (now - last).max(0.0);
                0.20 * (-elapsed / 60.0).exp()
            })
            .unwrap_or(0.0);
        let battery_penalty = if social_battery >= 0.65 {
            0.0
        } else {
            ((0.65 - social_battery.clamp(0.0, 1.0)) as f64 * 0.16).min(0.10)
        };
        let score = confidence - time_penalty - battery_penalty;
        Decision {
            confidence,
            time_penalty: time_penalty + battery_penalty,
            score,
            accepted: self.relevance >= 0.55
                && self.novelty >= 0.55
                && self.timing >= 0.55
                && score >= 0.65,
        }
    }
}

pub struct Decision {
    pub confidence: f64,
    pub time_penalty: f64,
    pub score: f64,
    pub accepted: bool,
}

#[derive(Default)]
pub struct OpportunityState {
    in_flight: bool,
    seen: VecDeque<(String, f64)>,
    pub last_spoken: Option<f64>,
    pub last_text: String,
}

pub struct OpportunityPermit {
    state: Arc<Mutex<OpportunityState>>,
}

impl OpportunityPermit {
    pub fn reserve(
        state: &Arc<Mutex<OpportunityState>>,
        exchange: String,
        now: f64,
    ) -> Option<Self> {
        let mut data = state.lock();
        data.seen.retain(|(_, time)| now - time < 30.0);
        if data.in_flight || data.seen.iter().any(|(old, _)| old == &exchange) {
            return None;
        }
        data.in_flight = true;
        data.seen.push_back((exchange, now));
        while data.seen.len() > 16 {
            data.seen.pop_front();
        }
        Some(Self {
            state: Arc::clone(state),
        })
    }
}

impl Drop for OpportunityPermit {
    fn drop(&mut self) {
        self.state.lock().in_flight = false;
    }
}

pub struct PendingInterjection {
    pub directive: String,
    /// The overheard user/roommate exchange. Persisted after delivery as a
    /// system observation (for direct-mode non-broadcast turns) so future turns
    /// have the conversation context that this character only witnessed.
    pub observed_exchange: String,
    /// Final evaluated score after time & social-battery penalties. Used to
    /// pick a single winner when multiple silent roommates want to chime in.
    pub score: f64,
    permit: OpportunityPermit,
}

impl PendingInterjection {
    pub fn new(directive: String, permit: OpportunityPermit) -> Self {
        Self {
            directive,
            observed_exchange: String::new(),
            score: 0.0,
            permit,
        }
    }
    pub fn with_observed_exchange(mut self, exchange: impl Into<String>) -> Self {
        self.observed_exchange = exchange.into();
        self
    }
    pub fn with_score(mut self, score: f64) -> Self {
        self.score = score;
        self
    }
    pub fn mark_spoken(&mut self, now: f64, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let mut state = self.permit.state.lock();
        state.last_spoken = Some(now);
        state.last_text = text.chars().take(500).collect();
    }
}

/// Select at most one highest-scoring bystander candidate for a single room turn,
/// dropping all losing permits immediately so only the chosen pet holds a slot.
pub fn select_winner<T>(candidates: Vec<(String, f64, T)>) -> Option<(String, f64, T)> {
    candidates
        .into_iter()
        .filter(|(_, score, _)| score.is_finite())
        .max_by(|(id_a, score_a, _), (id_b, score_b, _)| {
            score_a.total_cmp(score_b).then_with(|| id_b.cmp(id_a))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn high_opportunity_breaks_time_penalty_but_medium_waits() {
        let high = Opportunity::new(0.95, 0.95, 0.95).unwrap();
        assert!(high.evaluate(100.0, Some(100.0)).accepted);
        let medium = Opportunity::new(0.75, 0.75, 0.75).unwrap();
        assert!(!medium.evaluate(100.0, Some(100.0)).accepted);
        assert!(medium.evaluate(220.0, Some(100.0)).accepted);
        assert!(medium.evaluate(100.0, None).accepted);
    }
    #[test]
    fn time_cannot_make_irrelevant_or_repetitive_comments_speak() {
        for scores in [
            (0.3, 1.0, 1.0),
            (1.0, 0.3, 1.0),
            (1.0, 1.0, 0.3),
            (0.5, 0.5, 0.5),
        ] {
            assert!(
                !Opportunity::new(scores.0, scores.1, scores.2)
                    .unwrap()
                    .evaluate(10000.0, Some(0.0))
                    .accepted
            );
        }
    }
    #[test]
    fn skipped_or_failed_attempts_do_not_consume_speech_time() {
        let state = Arc::new(Mutex::new(OpportunityState::default()));
        let permit = OpportunityPermit::reserve(&state, "first".into(), 100.0).unwrap();
        assert!(OpportunityPermit::reserve(&state, "parallel".into(), 101.0).is_none());
        drop(permit); // rejection, failure or cancellation
        assert!(state.lock().last_spoken.is_none());
        assert!(OpportunityPermit::reserve(&state, "first".into(), 101.0).is_none());
        let permit =
            OpportunityPermit::reserve(&state, "new meaningful exchange".into(), 101.0).unwrap();
        let mut pending = PendingInterjection::new("directive".into(), permit);
        pending.mark_spoken(102.0, "");
        assert!(state.lock().last_spoken.is_none());
        pending.mark_spoken(103.0, "actual speech");
        assert_eq!(state.lock().last_spoken, Some(103.0));
        drop(pending);
        assert!(OpportunityPermit::reserve(&state, "another new exchange".into(), 104.0).is_some());
    }
    #[test]
    fn malformed_scores_are_silent_and_clock_rollback_is_bounded() {
        assert!(Opportunity::parse("{\"relevance\":1,\"novelty\":0.9,\"timing\":0.9}").is_some());
        for text in [
            "",
            "{\"should_interject\":true}",
            "{\"relevance\":2,\"novelty\":1,\"timing\":1}",
        ] {
            assert!(Opportunity::parse(text).is_none());
        }
        assert!(Opportunity::new(f64::NAN, 1.0, 1.0).is_none());
        assert_eq!(
            Opportunity::new(1.0, 1.0, 1.0)
                .unwrap()
                .evaluate(90.0, Some(100.0))
                .time_penalty,
            0.20
        );
    }

    #[test]
    fn social_battery_modulates_interjection_threshold() {
        let borderline = Opportunity::new(0.70, 0.68, 0.68).unwrap();
        let rested = borderline.evaluate_with_social_context(500.0, None, 0.85);
        let tired = borderline.evaluate_with_social_context(500.0, None, 0.15);
        assert!(rested.accepted, "high battery should accept solid interjection");
        assert!(!tired.accepted, "very low battery should stay quiet on borderline interjection");
        assert!(rested.score > tired.score);

        // Truly exceptional moment still breaks through even when tired
        let must_chime = Opportunity::new(0.98, 0.96, 0.96).unwrap();
        assert!(must_chime.evaluate_with_social_context(500.0, None, 0.15).accepted);
    }

    #[test]
    fn select_winner_picks_single_best_candidate_and_releases_losing_permits() {
        let state_b = Arc::new(Mutex::new(OpportunityState::default()));
        let state_c = Arc::new(Mutex::new(OpportunityState::default()));
        let permit_b = OpportunityPermit::reserve(&state_b, "turn-1".into(), 100.0).unwrap();
        let permit_c = OpportunityPermit::reserve(&state_c, "turn-1".into(), 100.0).unwrap();
        let pending_b = PendingInterjection::new("dir-b".into(), permit_b).with_score(0.72);
        let pending_c = PendingInterjection::new("dir-c".into(), permit_c).with_score(0.86);

        let (winner_id, winner_score, winner) =
            select_winner(vec![("b".into(), pending_b.score, pending_b), ("c".into(), pending_c.score, pending_c)])
                .unwrap();
        assert_eq!(winner_id, "c");
        assert!((winner_score - 0.86).abs() < 1e-9);
        assert_eq!(winner.directive, "dir-c");
        // Losing permit for B was immediately released and did not advance last_spoken.
        assert!(!state_b.lock().in_flight);
        assert!(state_b.lock().last_spoken.is_none());
        // Winning permit for C remains reserved while in flight.
        assert!(state_c.lock().in_flight);
        drop(winner);
        assert!(!state_c.lock().in_flight);
    }
}
