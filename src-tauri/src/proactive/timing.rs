//! 打扰时机评分器
//!
//! 聚合多维度时间信号 → 适合打扰分数 0.0~1.0。
//! 维度：空闲时长 / 作息模型 / 时间段 / 冷却 / 频率。

use super::{
    ProactiveConfig, ProactiveState, ProactiveTrigger, TickContext, GREETING_SUPPRESSION_AFTER_INTERACTION_SECS,
    GREETING_SUPPRESSION_AFTER_SELF_SPEECH_SECS, NORMAL_REPLY_SETTLE_SECS,
    OPTIONAL_PROACTIVE_SPEECH_GAP_SECS, TOPIC_EXTENSION_SELF_SPEECH_GAP_SECS,
};
use crate::mind::conversation::{ConversationIntent, RETURN_WINDOW_SECS};

/// The thought path uses one transport trigger for several very different
/// openings. Apply the same breathing room as the equivalent rule-based turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Opening {
    Greeting,
    FollowUp,
    Share,
}

impl Opening {
    pub(super) fn for_trigger(trigger: ProactiveTrigger) -> Self {
        use ProactiveTrigger::*;
        match trigger {
            WelcomeBack | HourlyGreeting | IdleGreeting | Icebreaker => Self::Greeting,
            TopicExtension | MemoryRecall => Self::FollowUp,
            _ => Self::Share,
        }
    }

    pub(super) fn for_intent(intent: ConversationIntent) -> Self {
        match intent {
            ConversationIntent::Greet => Self::Greeting,
            ConversationIntent::FollowUp | ConversationIntent::OfferHelp | ConversationIntent::AskUser => {
                Self::FollowUp
            }
            _ => Self::Share,
        }
    }

    pub(super) fn ready(
        self,
        now: f64,
        state: &ProactiveState,
        last_reply_age: Option<f64>,
        config: &ProactiveConfig,
    ) -> bool {
        // Never pile a new opener onto an unanswered one. The normal timeout
        // handler settles the pending receipt, including absence and quiet mode.
        if !now.is_finite() || state.pending_proactive_at > 0.0 {
            return false;
        }
        let last_initiative = state.last_proactive_speech_time;
        let answered = state.last_interaction_time > last_initiative;
        let min_interval = config.min_trigger_interval as f64;
        let gap = if answered && self != Self::Greeting {
            min_interval
        } else {
            // Silence only slows future initiations. Measure from the actual
            // delivery, so timeout detection and repeated ticks add no penalty.
            let misses = state.ignored_count.min(config.backoff_max_level);
            let factor = config.backoff_multiplier.max(1.0).powf(misses as f64);
            OPTIONAL_PROACTIVE_SPEECH_GAP_SECS.max(min_interval) * factor
        };
        if last_initiative > 0.0 && now - last_initiative < gap {
            return false;
        }
        let user_gap = if self == Self::Greeting {
            GREETING_SUPPRESSION_AFTER_INTERACTION_SECS
        } else {
            NORMAL_REPLY_SETTLE_SECS
        };
        if state.last_interaction_time > 0.0 && now - state.last_interaction_time < user_gap {
            return false;
        }
        let reply_gap = match self {
            Self::Greeting => GREETING_SUPPRESSION_AFTER_SELF_SPEECH_SECS,
            // Only shorten the pause for a conversation the user has joined.
            // The configured gap between initiations still applies above.
            Self::FollowUp if answered => {
                let extra = (config.proactivity.clamp(0.5, 1.0) - 0.5) * 30.0;
                TOPIC_EXTENSION_SELF_SPEECH_GAP_SECS - extra
            }
            Self::FollowUp => TOPIC_EXTENSION_SELF_SPEECH_GAP_SECS,
            Self::Share => NORMAL_REPLY_SETTLE_SECS,
        };
        last_reply_age.is_none_or(|age| age >= reply_gap)
    }
}

/// A pause in keyboard input is not a departure. Freeze the duration on the
/// first return sample so a missed greeting cannot grow eligible hours later.
#[derive(Debug, Default, Clone, Copy)]
pub(super) enum ReturnWindow {
    #[default]
    Present,
    Away { since: f64 },
    Returned { at: f64, duration: f64 },
}

impl ReturnWindow {
    pub(super) fn observe(&mut self, ctx: &TickContext) {
        if !ctx.now.is_finite() || !ctx.idle_seconds.is_finite() || ctx.idle_seconds < 0.0 {
            *self = Self::Present;
            return;
        }
        let input_at = ctx.now - ctx.idle_seconds;
        *self = match *self {
            Self::Away { since } if !ctx.user_present => Self::Away { since },
            _ if !ctx.user_present => Self::Away { since: input_at },
            Self::Away { since } if input_at > since && ctx.idle_seconds <= RETURN_WINDOW_SECS => {
                Self::Returned { at: input_at, duration: input_at - since }
            }
            Self::Returned { at, .. } if (0.0..=RETURN_WINDOW_SECS).contains(&(ctx.now - at)) => *self,
            _ => Self::Present,
        };
    }

    pub(super) fn duration(&self, now: f64) -> Option<f64> {
        match *self {
            Self::Returned { at, duration } if (0.0..=RETURN_WINDOW_SECS).contains(&(now - at)) => {
                Some(duration)
            }
            _ => None,
        }
    }
}

/// 时间段分数（24h 每小时）
const TIME_SCORE_MAP: [f64; 24] = [
    0.1, 0.1, 0.1, 0.1, 0.2, 0.3, // 0~5: 深夜(低)
    0.4, 0.5, 0.6, 0.7, 0.8, 0.9, // 6~11: 上午(渐升)
    0.6, 0.4, 0.5, 0.6, 0.7, 0.8, // 12~17: 下午(午休降)
    0.9, 1.0, 1.0, 0.9, 0.8, 0.6, // 18~23: 晚(最高)
];

/// 冷却基准（秒）
const COOLDOWN_BASE: f64 = 300.0;
/// 每小时最大打扰次数
const MAX_INTERRUPTIONS_PER_HOUR: u32 = 6;

/// 打扰时机评分器
pub struct TimingJudger;

impl TimingJudger {
    /// 综合打扰分数（使用角色专属权重，策略 B）
    ///
    /// 不同角色对同一信号的敏感度不同：
    /// Vivian 偏重 idle（用户一空闲就忍不住），Nana 偏重 time-of-day（按作息规律关心人）。
    pub fn score_with_weights(
        ctx: &TickContext,
        last_interruption_time: f64,
        interruption_count_hour: u32,
        hour: u32,
        weights: &crate::character_behavior::TimingWeights,
    ) -> f64 {
        let s = weights.idle * Self::idle_ratio(ctx)
            + weights.schedule * Self::schedule_score()
            + weights.time * Self::time_score(hour)
            + weights.cooldown * Self::cooldown_score(ctx.now, last_interruption_time)
            + weights.frequency * Self::frequency_score(interruption_count_hour);
        s.clamp(0.0, 1.0)
    }

    /// 空闲时长评分：太活跃→低分，有适当空闲→高分
    fn idle_ratio(ctx: &TickContext) -> f64 {
        // 用 idle_seconds 推断活动等级
        let secs = ctx.idle_seconds;
        if secs < 60.0 {
            // very_active
            0.1
        } else if secs < 300.0 {
            // active
            0.3
        } else if secs < 600.0 {
            // normal
            0.7
        } else if secs < 1800.0 {
            // idle
            0.9
        } else {
            // very_idle
            0.6
        }
    }

    /// 作息模型评分：Rust 版无作息模型，返回中性 0.7（不盲目压分）
    fn schedule_score() -> f64 {
        0.7
    }

    /// 时间段评分
    fn time_score(hour: u32) -> f64 {
        TIME_SCORE_MAP[(hour as usize) % 24]
    }

    /// 冷却评分：刚打扰过→低分
    fn cooldown_score(now: f64, last_interruption_time: f64) -> f64 {
        let elapsed = (now - last_interruption_time).max(0.0);
        if elapsed >= COOLDOWN_BASE {
            1.0
        } else {
            elapsed / COOLDOWN_BASE
        }
    }

    /// 频率评分：近 1 小时打扰太多→压分
    fn frequency_score(interruption_count_hour: u32) -> f64 {
        if interruption_count_hour >= MAX_INTERRUPTIONS_PER_HOUR {
            0.0
        } else {
            1.0 - (interruption_count_hour as f64 / MAX_INTERRUPTIONS_PER_HOUR as f64) * 0.8
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_idle_minute_is_not_a_departure_and_a_return_does_not_grow_with_time() {
        let mut window = ReturnWindow::default();
        let mut ctx = TickContext { now: 1000.0, idle_seconds: 90.0, user_present: true, ..Default::default() };
        window.observe(&ctx);
        ctx.now = 1010.0;
        ctx.idle_seconds = 0.0;
        window.observe(&ctx);
        assert_eq!(window.duration(ctx.now), None);
        ctx.now = 1700.0;
        ctx.idle_seconds = 690.0;
        ctx.user_present = false;
        window.observe(&ctx);
        ctx.now = 2820.0;
        ctx.idle_seconds = 5.0;
        ctx.user_present = true;
        window.observe(&ctx);
        assert_eq!(window.duration(ctx.now), Some(1805.0));
        ctx.now += 100.0;
        ctx.idle_seconds = 0.0;
        window.observe(&ctx);
        assert_eq!(window.duration(ctx.now), Some(1805.0));
        assert_eq!(window.duration(2936.0), None);
        window.observe(&TickContext { now: 3000.0, idle_seconds: f64::NAN, ..ctx });
        assert_eq!(window.duration(3000.0), None);
    }

    #[test]
    fn answered_turns_allow_a_new_point_before_another_greeting() {
        let cfg = ProactiveConfig { min_trigger_interval: 90, ..Default::default() };
        let state = ProactiveState {
            last_proactive_speech_time: 1000.0, last_interaction_time: 1020.0, ..Default::default()
        };
        assert!(!Opening::Share.ready(1089.0, &state, Some(60.0), &cfg));
        assert!(Opening::Share.ready(1090.0, &state, Some(40.0), &cfg));
        assert!(!Opening::FollowUp.ready(1090.0, &state, Some(40.0), &cfg));
        assert!(Opening::for_intent(ConversationIntent::OfferHelp).ready(1120.0, &state, Some(65.0), &cfg));
        assert!(!Opening::Greeting.ready(1200.0, &state, Some(150.0), &cfg));
        assert!(Opening::Greeting.ready(1300.0, &state, Some(250.0), &cfg));

        let eager = ProactiveConfig { proactivity: 1.0, ..cfg };
        assert!(!Opening::FollowUp.ready(1089.0, &state, Some(55.0), &eager));
        assert!(Opening::FollowUp.ready(1090.0, &state, Some(45.0), &eager));
        assert!(!Opening::Greeting.ready(1200.0, &state, Some(150.0), &eager));
    }

    #[test]
    fn unanswered_turns_wait_for_a_receipt_then_back_off_from_delivery() {
        let cfg = ProactiveConfig { min_trigger_interval: 90, backoff_multiplier: 2.0, backoff_max_level: 2, ..Default::default() };
        let mut state = ProactiveState {
            last_proactive_speech_time: 1000.0, pending_proactive_at: 1000.0, ..Default::default()
        };
        assert!(!Opening::Share.ready(2000.0, &state, None, &cfg));
        state.pending_proactive_at = 0.0;
        state.ignored_count = 1;
        assert!(!Opening::Share.ready(1599.0, &state, None, &cfg));
        assert!(Opening::Share.ready(1600.0, &state, None, &cfg));
        state.ignored_count = 5;
        assert!(!Opening::Share.ready(2199.0, &state, None, &cfg));
        assert!(Opening::Share.ready(2200.0, &state, None, &cfg));
    }
}
