//! Bounded private work. A plan, a source and a reviewed outcome are distinct.
//! Persist progress, never a provider request or a permission to contact anyone.
use super::conversation::PrivateReview;
use super::executive::{BrainIntentionKind as Intention, CommittedIntention};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Planned,
    Running,
    Reviewing,
    Paused,
    Completed,
    Failed,
    Abandoned,
}

impl Stage {
    pub fn open(self) -> bool {
        matches!(
            self,
            Self::Planned | Self::Running | Self::Reviewing | Self::Paused
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Activity {
    pub id: u64,
    pub kind: Intention,
    pub topic: String,
    pub block: Option<String>,
    pub stage: Stage,
    pub started: i64,
    pub expires: i64,
    pub next_at: i64,
    pub attempts: u8,
    pub interruption: Option<String>,
    #[serde(default)]
    pub resumed_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Episode {
    pub activity: Activity,
    pub at: i64,
    pub outcome: String,
    pub source: Option<String>,
    pub resolved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InteractionFeeling {
    pub cause: String,
    pub at: i64,
    pub strength: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Continuity {
    pub interaction: Option<InteractionFeeling>,
    seq: u64,
    pub work: Option<Activity>,
    pub history: Vec<Episode>,
    pub agenda_checks: std::collections::BTreeMap<String, i64>,
    pub last_private_wake: i64,
    pub last_return: i64,
    #[serde(skip)]
    pub away_since: Option<i64>,
}

/// Only this short-lived object contains the source text. Each attempt has its own key.
pub struct Material {
    pub key: String,
    pub source: String,
    pub text: String,
}

impl Activity {
    pub async fn material(
        &self,
        mind: &super::Mind,
        memory: &crate::memory::MemoryManager,
        now: i64,
    ) -> Option<Material> {
        let (source, text) = match self.kind {
            Intention::PrivateExplore => {
                let terms: Vec<String> = crate::memory::tokenize(&self.topic)
                    .into_iter()
                    .filter(|t| t.chars().count() >= if t.is_ascii() { 3 } else { 2 })
                    .filter(|t| {
                        !matches!(
                            t.as_str(),
                            "看看"
                                | "关于"
                                | "一下"
                                | "想想"
                                | "怎么"
                                | "the"
                                | "and"
                                | "that"
                                | "about"
                        )
                    })
                    .take(12)
                    .collect();
                if terms.is_empty() {
                    return None;
                }
                if let Some(found) = mind.own_life.reading_material(&terms, now) {
                    found
                } else {
                    let items = memory
                        .search_memories(
                            &self.topic,
                            crate::memory::types::RetrievalStrategy::Keyword,
                            8,
                        )
                        .await
                        .ok()?;
                    items
                        .into_iter()
                        .filter(|m| {
                            m.memory_type == "knowledge"
                                && crate::memory::kinds::recallable(m)
                                && !m.tags.iter().any(|t| {
                                    matches!(t.as_str(), "unverified" | "peer_report" | "private")
                                })
                        })
                        .find_map(|m| {
                            let text: String = m.content.chars().take(480).collect();
                            let lower = text.to_lowercase();
                            terms
                                .iter()
                                .any(|t| lower.contains(t))
                                .then(|| (format!("knowledge:{}", m.id), text))
                        })?
                }
            }
            Intention::ReflectAndJournal => {
                ("prior_personal_thought".to_owned(), self.topic.clone())
            }
            _ => return None,
        };
        Some(Material {
            key: self.key(),
            source,
            text: text.chars().take(480).collect(),
        })
    }

    pub fn key(&self) -> String {
        format!("{}-{}-{}", self.started, self.id, self.attempts)
    }

    pub fn accepts(&self, material: &Material, review: &PrivateReview, now: i64) -> bool {
        let quote = review.quote.trim();
        let note = review.note.trim();
        self.stage == Stage::Reviewing
            && now >= self.started
            && now < self.expires.min(self.next_at)
            && material.key == self.key()
            && review.key == material.key
            && (4..=120).contains(&quote.chars().count())
            && material.text.contains(quote)
            && (6..=180).contains(&note.chars().count())
            && note != self.topic
            && !material.text.contains(note)
            && !note.contains(['<', '>', '\n', '\r'])
            && quote.chars().filter(|c| c.is_alphanumeric()).count() >= 3
            && note.chars().filter(|c| c.is_alphanumeric()).count() >= 5
    }
}

impl Continuity {
    pub fn plan(&mut self, intent: &CommittedIntention, now: i64) {
        if !matches!(
            intent.kind,
            Intention::PrivateExplore | Intention::ReflectAndJournal
        ) {
            return;
        }
        let Some(topic) = intent
            .topic
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let topic: String = topic.chars().take(96).collect();
        if self
            .work
            .as_ref()
            .is_some_and(|w| w.kind == intent.kind && w.topic == topic)
        {
            return;
        }
        if self.history.iter().any(|e| {
            e.activity.kind == intent.kind && e.activity.topic == topic && now - e.at < 1800
        }) {
            return;
        }
        if self.work.is_some() {
            self.close(Stage::Abandoned, "superseded", None, now);
        }
        self.seq = self.seq.wrapping_add(1);
        self.work = Some(Activity {
            id: self.seq,
            kind: intent.kind,
            topic,
            block: intent.agenda_block_id.clone(),
            stage: Stage::Planned,
            started: now,
            expires: now + 6 * 3600,
            next_at: now,
            attempts: 0,
            interruption: None,
            resumed_at: None,
        });
    }

    pub fn close(&mut self, stage: Stage, outcome: &str, source: Option<String>, now: i64) {
        let Some(mut activity) = self.work.take() else {
            return;
        };
        activity.stage = stage;
        if stage == Stage::Completed {
            for old in &mut self.history {
                if old.activity.topic == activity.topic {
                    old.resolved = true;
                }
            }
        }
        self.history.insert(
            0,
            Episode {
                activity,
                at: now,
                outcome: outcome.to_owned(),
                source,
                resolved: false,
            },
        );
        self.history.truncate(12);
    }

    pub fn restore(&mut self, now: i64) {
        self.history
            .retain(|e| e.at <= now && now.saturating_sub(e.at) < 86400);
        self.history.truncate(12);
        if self.last_return > now {
            self.last_return = 0;
        }
        if self.last_private_wake > now {
            self.last_private_wake = 0;
        }
        self.agenda_checks
            .retain(|_, t| *t <= now && now.saturating_sub(*t) < 900);
        if let Some(w) = &mut self.work {
            if w.started > now || w.expires <= now || !w.stage.open() {
                self.work = None;
            } else {
                w.stage = Stage::Paused;
                w.interruption = Some("restart".into());
                w.next_at = now + 20;
            }
        }
    }

    /// A return is a reason to reassess unfinished work once, never a speech permit.
    pub fn observe_presence(&mut self, present: bool, now: i64) -> bool {
        if !present {
            self.away_since.get_or_insert(now);
            return false;
        }
        if self
            .away_since
            .take()
            .is_some_and(|t| now.saturating_sub(t) >= 300)
            && (self.last_return == 0 || now.saturating_sub(self.last_return) >= 900)
        {
            self.last_return = now;
            return true;
        }
        false
    }

    /// Called on the native heartbeat. A timeout consumes one of two bounded attempts.
    pub fn advance(&mut self, now: i64, interrupt: Option<&str>, available: bool) -> bool {
        if self
            .interaction
            .as_ref()
            .is_some_and(|a| now.saturating_sub(a.at) >= 1800 || a.at > now)
        {
            self.interaction = None;
        }
        self.history.retain(|e| now.saturating_sub(e.at) < 86400);
        let Some(w) = self.work.as_mut() else {
            return false;
        };
        if now >= w.expires || now < w.started {
            self.close(Stage::Abandoned, "expired", None, now);
            return false;
        }
        if let Some(reason) = interrupt {
            if w.stage != Stage::Paused {
                w.stage = Stage::Paused;
                w.interruption = Some(reason.into());
                w.next_at = now + 20;
            }
            return false;
        }
        if now < w.next_at {
            return false;
        }
        if w.attempts >= 2 {
            self.close(Stage::Failed, "no_verified_result", None, now);
            return false;
        }
        match w.stage {
            Stage::Planned | Stage::Paused => {
                if w.stage == Stage::Paused {
                    w.resumed_at = Some(now);
                }
                w.stage = Stage::Running;
                w.next_at = now + 30;
            }
            Stage::Running | Stage::Reviewing
                if available
                    && (self.last_private_wake == 0 || now - self.last_private_wake >= 120) =>
            {
                self.last_private_wake = now;
                w.stage = Stage::Reviewing;
                w.attempts += 1;
                w.next_at = now + 150;
                return true;
            }
            _ => {}
        }
        false
    }

    pub fn assess(
        &mut self,
        material: Option<&Material>,
        review: Option<&PrivateReview>,
        now: i64,
    ) -> Option<Episode> {
        let w = self.work.as_mut()?;
        if w.stage != Stage::Reviewing || now >= w.next_at || now >= w.expires {
            return None;
        }
        // A response for an obsolete lease may neither complete nor consume a new attempt.
        if material.is_some_and(|m| m.key != w.key()) {
            return None;
        }
        if let Some((m, r)) = material.zip(review).filter(|(m, r)| w.accepts(m, r, now)) {
            self.close(Stage::Completed, r.note.trim(), Some(m.source.clone()), now);
            return self.history.first().cloned();
        }
        if w.attempts >= 2 {
            self.close(Stage::Failed, "no_verified_result", None, now);
        } else {
            w.stage = Stage::Running;
            w.next_at = now + 120;
        }
        None
    }

    pub fn appraise(&mut self, a: &crate::psychology::appraisal::Appraisal, now: i64) {
        // These are tentative appraisals of an actual turn. Silence is not an event.
        let (cause, value) = if a.significance < 0.35 {
            return;
        } else if a.threat.max(a.rejection) >= 0.65 {
            ("difficult_exchange", a.threat.max(a.rejection))
        } else if a.novelty >= 0.68 {
            ("unexpected_detail", a.novelty)
        } else if a.control >= 0.65 && a.fairness >= 0.65 {
            ("constructive_exchange", a.control)
        } else {
            return;
        };
        self.interaction = Some(InteractionFeeling {
            cause: cause.into(),
            at: now,
            strength: (value.clamp(0., 1.) * 100.) as u8,
        });
    }

    pub fn feeling(&self, now: i64) -> Option<(&'static str, &str, f64)> {
        if let Some(event) = &self.interaction {
            let age = now.saturating_sub(event.at);
            if (0..1800).contains(&age) && self.history.first().is_none_or(|e| e.at <= event.at) {
                let mood = match event.cause.as_str() {
                    "difficult_exchange" => "uncertain",
                    "unexpected_detail" => "curious",
                    _ => "settled",
                };
                return Some((
                    mood,
                    &event.cause,
                    f64::from(event.strength) / 100.0 * (1.0 - age as f64 / 1800.0),
                ));
            }
        }
        let e = self.history.iter().find(|e| {
            !e.resolved && matches!(e.activity.stage, Stage::Completed | Stage::Failed)
        })?;
        let age = now.saturating_sub(e.at);
        if !(0..1800).contains(&age) {
            return None;
        }
        let label = match e.activity.stage {
            Stage::Failed => "uncertain",
            _ if e.activity.kind == Intention::PrivateExplore => "curious",
            _ => "settled",
        };
        Some((label, &e.activity.topic, 1.0 - age as f64 / 1800.0))
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Focus {
    #[default]
    Idle,
    Away,
    Rest,
    Busy,
    Listening,
    Reading,
    Reflecting,
    Considering,
    Returning,
    Curious,
    Uncertain,
    Settled,
    Tired,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ConsciousState {
    pub revision: u64,
    pub since: i64,
    pub focus: Focus,
    pub intention: Intention,
    pub subject: Option<String>,
    pub interruption: Option<String>,
    pub feeling: Option<String>,
    pub cause: Option<String>,
    pub user_present: bool,
}

pub struct Signals {
    pub resting: bool,
    pub busy: bool,
    pub chatting: bool,
    pub present: bool,
    pub thinking: bool,
    pub tired: bool,
    pub blocked: bool,
    pub enabled: bool,
}

impl Continuity {
    pub fn project(
        &self,
        previous: &ConsciousState,
        kind: Intention,
        s: &Signals,
        now: i64,
    ) -> ConsciousState {
        let work = self
            .work
            .as_ref()
            .filter(|w| matches!(w.stage, Stage::Running | Stage::Reviewing));
        let feeling = self.feeling(now);
        let focus = if s.resting || kind == Intention::RestAndRecover {
            Focus::Rest
        } else if s.chatting {
            Focus::Listening
        } else if s.busy {
            Focus::Busy
        } else if let Some(w) = work {
            if w.kind == Intention::PrivateExplore {
                Focus::Reading
            } else {
                Focus::Reflecting
            }
        } else if s.thinking {
            Focus::Reflecting
        } else if s.tired {
            Focus::Tired
        } else if s.present && self.last_return > 0 && (0..60).contains(&(now - self.last_return)) {
            Focus::Returning
        } else if kind.is_social() && s.present && !s.blocked {
            Focus::Considering
        } else if let Some((label, _, _)) = feeling.filter(|f| f.2 > 0.55) {
            match label {
                "uncertain" => Focus::Uncertain,
                "curious" => Focus::Curious,
                _ => Focus::Settled,
            }
        } else if !s.present {
            Focus::Away
        } else {
            Focus::Idle
        };
        let mut next = ConsciousState {
            revision: previous.revision,
            since: previous.since,
            focus,
            intention: kind,
            subject: work.map(|w| w.topic.clone()),
            interruption: self
                .work
                .as_ref()
                .filter(|w| w.stage == Stage::Paused)
                .and_then(|w| w.interruption.clone()),
            feeling: feeling.map(|f| f.0.into()),
            cause: feeling.map(|f| f.1.into()),
            user_present: s.present,
        };
        if &next != previous || previous.since == 0 {
            next.revision = previous.revision.wrapping_add(1);
            next.since = now;
        }
        next
    }
}
