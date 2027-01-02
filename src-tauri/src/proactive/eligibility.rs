//! Recheck generated candidates just before delivery, with one timestamp for expiry,
//! recent activity, topic receipts and opening cooldowns.
use super::{ProactiveAction, ProactiveConfig, ProactiveOrchestrator};

impl ProactiveAction {
    pub(super) fn source_enabled(&self, cfg: &ProactiveConfig) -> bool {
        if self.thought_intent.is_some() && !cfg.enable_social_urge_gating {
            return false;
        }
        let source = self
            .scene_event_id
            .as_deref()
            .and_then(|id| id.split_once(':'))
            .map_or(self.trigger.as_str(), |(kind, _)| kind);
        match source {
            "window_trigger" | "window_changed" => cfg.enable_window_change_trigger,
            "welcome_back" | "user_returned" => cfg.enable_away_reminder,
            "screen_peek" => cfg.enable_screen_peek_trigger,
            "app_duration" => cfg.enable_app_duration_trigger,
            "late_night" => cfg.enable_late_night_trigger,
            "music_changed" => cfg.enable_music_trigger,
            "idle_greeting" | "icebreaker" | "personal_interest" => cfg.enable_idle_trigger,
            "spontaneous"
                if self.thought_intent
                    == Some(crate::mind::conversation::ConversationIntent::Greet) =>
            {
                cfg.enable_idle_trigger
            }
            _ => true,
        }
    }

    pub(super) fn offer_still_timely(
        &self,
        now: f64,
        latest_turn: Option<f64>,
        running_work: bool,
    ) -> bool {
        super::delivery::help_is_timely(
            self.timestamp,
            now,
            latest_turn,
            running_work,
            crate::mind::conversation::HELP_CONTEXT_SECS,
        )
    }
}

impl ProactiveOrchestrator {
    pub(super) fn topic_allows(&self, action: &ProactiveAction) -> bool {
        self.topic_allows_at(
            action,
            chrono::Utc::now().timestamp_millis() as f64 / 1000.0,
        )
    }

    fn topic_allows_at(&self, action: &ProactiveAction, now: f64) -> bool {
        if action.expires_at.is_some_and(|expiry| now > expiry) {
            return false;
        }
        if let Some(event) = &action.scene_event_id {
            if !self.agreement_receipt_current_at(event, now)
                || !self.mind.read().as_ref().is_some_and(|mind| {
                    mind.conversation_opportunities.read().event_is_current(
                        event,
                        action.timestamp,
                        now,
                    )
                })
            {
                return false;
            }
        }
        if let Some(event) = &action.topic_event_id {
            if !self.topic_event_current_at(event, now) {
                return false;
            }
        }
        !action.is_unprompted()
            || !self
                .memory
                .read()
                .as_ref()
                .is_some_and(|m| m.topics.blocked(&action.content, now as i64))
    }

    /// Eligibility can change while the model is writing or playback is busy.
    /// Caller has already acquired this item, so ignore the queue itself here.
    pub(crate) fn optional_delivery_allowed(&self, action: &ProactiveAction, now: f64) -> bool {
        if !self.autonomous_contact_allowed()
            || self.in_meeting()
            || !action.allows_contact(self.contact_window(), now)
            || !self.topic_allows_at(action, now)
            || !self.attention_budget_available()
        {
            return false;
        }
        let cfg = self.config.read().clone();
        if !action.source_enabled(&cfg) {
            return false;
        }
        if action.thought_intent == Some(crate::mind::conversation::ConversationIntent::OfferHelp) {
            let latest = self
                .dialogue
                .read()
                .as_ref()
                .and_then(|d| d.last_user_utterance_timestamp());
            let working =
                crate::brain::coding_agent::CODING_AGENT.has_running_work_for(&self.char_id);
            if !action.offer_still_timely(now, latest, working) {
                return false;
            }
        }
        let age = self.seconds_since_own_utterance(now);
        let state = self.state.read();
        action.timestamp >= state.last_interaction_time
            && action.timestamp >= state.last_proactive_speech_time
            && action.opening().ready(now, &state, age, &cfg)
    }

    fn topic_event_current_at(&self, event: &str, now: f64) -> bool {
        self.memory
            .read()
            .as_ref()
            .and_then(|m| m.topics.due(now as i64))
            .is_some_and(|t| t.event_id() == event)
    }

    pub(super) fn agreement_receipt_current(&self, event_id: &str) -> bool {
        self.agreement_receipt_current_at(
            event_id,
            chrono::Utc::now().timestamp_millis() as f64 / 1000.0,
        )
    }

    fn agreement_receipt_current_at(&self, event_id: &str, now: f64) -> bool {
        if event_id.starts_with("topic:") {
            return self.topic_event_current_at(event_id, now);
        }
        let Some(rest) = event_id.strip_prefix("agreement:") else {
            return true;
        };
        let Some((id, _)) = rest.rsplit_once(':') else {
            return false;
        };
        self.memory
            .read()
            .as_ref()
            .and_then(|memory| memory.get_memories_by_ids(&[id.to_string()]).pop())
            .is_some_and(|item| crate::memory::ongoing_tasks::current_receipt(&item, event_id))
    }
}
