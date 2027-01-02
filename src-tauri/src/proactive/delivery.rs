//! Pure delivery decisions for queued messages. No clocks, I/O or global state.
use serde::{Deserialize, Serialize};

/// 主动行为投递渠道
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryChannel {
    /// 桌宠气泡（原有路径，写入 dialogue 标记 channel="proactive"）
    Bubble,
    /// 聊天窗口（"微信"渠道标签，写入 dialogue 标记 channel="wechat"）
    ChatWindow,
    // 阶段4扩展：SystemNotify / DesktopAction
}

impl Default for DeliveryChannel {
    fn default() -> Self {
        Self::Bubble
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    Deliver,
    Defer,
    Retire,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Availability {
    pub user_turn: bool,
    pub typing: bool,
    pub do_not_disturb: bool,
    pub playing: bool,
    pub unavailable_for_openers: bool,
    /// Optional override for non-intrusive private chat (LINE) openers.
    /// When `None`, falls back to `unavailable_for_openers`.
    pub unavailable_for_chat_openers: Option<bool>,
}

impl Availability {
    pub fn decide(
        self,
        channel: DeliveryChannel,
        unprompted: bool,
        valid: bool,
        eligible: impl FnOnce() -> bool,
    ) -> Decision {
        let opener_unavailable = match channel {
            DeliveryChannel::ChatWindow => self
                .unavailable_for_chat_openers
                .unwrap_or(self.unavailable_for_openers),
            DeliveryChannel::Bubble => self.unavailable_for_openers,
        };
        if !valid || (unprompted && (opener_unavailable || !eligible())) {
            Decision::Retire
        } else if self.user_turn
            || self.typing
            || self.do_not_disturb
            || (self.playing && channel == DeliveryChannel::Bubble)
        {
            Decision::Defer
        } else {
            Decision::Deliver
        }
    }
}

/// Apply a single presence and topic snapshot to one claimed batch. A private
/// delivery is never converted to public speech by a subsequent channel change.
pub(crate) struct TopicRoute {
    pub force_private: bool,
    in_presence: bool,
    channel: Option<DeliveryChannel>,
}

impl TopicRoute {
    pub fn new(
        online: bool,
        in_presence: bool,
        has_room_speech: bool,
        topic_channel: Option<&str>,
    ) -> Self {
        let force_private = !online && !(in_presence && has_room_speech);
        let channel = if force_private {
            Some(DeliveryChannel::ChatWindow)
        } else {
            topic_channel.map(|channel| match channel {
                "wechat" => DeliveryChannel::ChatWindow,
                _ => DeliveryChannel::Bubble,
            })
        };
        Self {
            force_private,
            in_presence,
            channel,
        }
    }

    pub fn accept(&mut self, channel: DeliveryChannel, room_speech: bool) -> bool {
        if room_speech && (!self.in_presence || self.channel == Some(DeliveryChannel::ChatWindow)) {
            return false;
        }
        *self.channel.get_or_insert(channel) == channel
    }
}

pub(super) fn help_is_timely(
    generated_at: f64,
    now: f64,
    latest_turn: Option<f64>,
    running_work: bool,
    max_age: f64,
) -> bool {
    !running_work
        && latest_turn.is_some_and(|at| at <= generated_at && (0.0..=max_age).contains(&(now - at)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Decision::*;
    use DeliveryChannel::*;

    #[test]
    fn obligations_are_deferred_while_optional_openers_can_expire() {
        let quiet = Availability {
            do_not_disturb: true,
            unavailable_for_openers: true,
            ..Default::default()
        };
        assert_eq!(quiet.decide(Bubble, false, true, || unreachable!()), Defer);
        assert_eq!(quiet.decide(Bubble, true, true, || unreachable!()), Retire);
        assert_eq!(
            quiet.decide(ChatWindow, false, false, || unreachable!()),
            Retire
        );
        let busy = Availability {
            playing: true,
            ..Default::default()
        };
        assert_eq!(busy.decide(Bubble, true, true, || true), Defer);
        assert_eq!(busy.decide(ChatWindow, true, true, || true), Deliver);
        assert_eq!(busy.decide(ChatWindow, true, true, || false), Retire);
        // Away/working retires desktop bubble openers, while still delivering quiet LINE messages.
        let away_or_working = Availability {
            unavailable_for_openers: true,
            unavailable_for_chat_openers: Some(false),
            ..Default::default()
        };
        assert_eq!(away_or_working.decide(Bubble, true, true, || true), Retire);
        assert_eq!(away_or_working.decide(ChatWindow, true, true, || true), Deliver);
        for state in [
            Availability {
                user_turn: true,
                ..Default::default()
            },
            Availability {
                typing: true,
                ..Default::default()
            },
        ] {
            assert_eq!(
                state.decide(ChatWindow, false, true, || unreachable!()),
                Defer
            );
        }
    }

    #[test]
    fn route_replays_respect_presence_and_the_first_admitted_channel() {
        let mut route = TopicRoute::new(false, false, true, Some("direct"));
        assert!(route.force_private);
        assert!(!route.accept(Bubble, true));
        assert!(route.accept(ChatWindow, false));
        let mut route = TopicRoute::new(true, true, false, None);
        assert!(route.accept(ChatWindow, false));
        assert!(!route.accept(Bubble, true));
        assert!(!route.accept(Bubble, false));
        let mut route = TopicRoute::new(false, true, true, Some("direct"));
        assert!(!route.force_private);
        assert!(route.accept(Bubble, true));
        assert!(!route.accept(ChatWindow, false));
    }

    #[test]
    fn help_offer_expires_on_a_new_turn_started_work_or_elapsed_deadline() {
        let allowed = |now, latest, working| help_is_timely(105., now, latest, working, 30.);
        assert!(allowed(130., Some(100.), false));
        assert!(!allowed(130.01, Some(100.), false));
        assert!(!allowed(120., Some(106.), false));
        assert!(!allowed(120., Some(100.), true));
        assert!(!allowed(120., None, false));
        assert!(!allowed(99., Some(100.), false));
    }
}
