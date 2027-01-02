//! Conversation opportunities belong to meanings and observed changes, not clock slots.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConversationIntent { #[default] Silent, Greet, FollowUp, OfferHelp, Share, AskUser, AskPeer, SharePeer }
impl ConversationIntent {
    pub fn is_peer(self) -> bool { matches!(self, Self::AskPeer | Self::SharePeer) }

    /// Greetings, personal questions and immediate help wait for the user.
    pub(crate) fn can_leave_message(self) -> bool {
        matches!(self, Self::Share | Self::FollowUp)
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConversationSource { #[default] None, UserMessage, WorldObservation, SceneEvent, ThoughtThread }

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PrivateReview { pub key:String, pub quote:String, pub note:String }

fn parse_review<'de,D:serde::Deserializer<'de>>(d:D)->Result<Option<PrivateReview>,D::Error>{
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).ok())
}

#[derive(Debug, Clone, Deserialize)]
pub struct ThoughtSynthesisOutput {
    #[serde(default,deserialize_with="parse_review")]
    pub private_review: Option<PrivateReview>,
    pub thought: String,
    #[serde(default = "default_social_urge")] pub social_urge: f32,
    #[serde(default)] pub conversation_intent: ConversationIntent,
    #[serde(default)] pub conversation_source: ConversationSource,
    #[serde(default)] pub conversation_topic: String,
    #[serde(default)] pub conversation_evidence: String,
    /// Short communicative purpose, not private reasoning or a script to read aloud.
    #[serde(default)] pub conversation_reason: String,
    /// Stable name for the actual point; rewording the same point keeps the same key.
    #[serde(default)] pub conversation_key: String,
    #[serde(default)] pub conversation_event_id: String,
    #[serde(default, deserialize_with = "parse_thread_updates")]
    pub thread_updates: Vec<super::thought_threads::ThreadUpdate>,
    #[serde(default, deserialize_with = "super::scratchpad::parse_updates")]
    pub scratchpad_updates: Vec<super::scratchpad::ScratchUpdate>,
    #[serde(default, deserialize_with = "super::peer_learning::parse_updates")]
    pub learning_updates: Vec<super::peer_learning::LearningUpdate>,
    #[serde(default, deserialize_with = "super::continuation::parse_request")]
    pub next_thought: Option<super::continuation::ContinuationRequest>,
    /// 大脑统一主意图（安静共处 / 休息 / 私下探索 / 反思日记 / 与用户交流 / 与同伴交流）
    #[serde(default)]
    pub primary_intention: Option<super::executive::BrainIntentionKind>,
    /// 角色自我规划的个人日程更新（有界容错）
    #[serde(default, deserialize_with = "super::agenda::parse_updates")]
    pub agenda_updates: Vec<super::agenda::AgendaUpdate>,
    /// 自主情绪/精力自我调节（如深呼吸平复、进入休息）
    #[serde(default)]
    pub self_regulation: Option<super::executive::SelfRegulationIntent>,
}
pub fn default_social_urge() -> f32 { 0.5 }

// An invalid optional state update must not discard a valid thought or authorize speech.
fn parse_thread_updates<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<super::thought_threads::ThreadUpdate>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_array().into_iter().flatten().take(2)
        .filter_map(|item| serde_json::from_value(item.clone()).ok()).collect())
}

/// Prevent overlapping thought calls; cancellation releases admission too.
pub struct ThoughtRefreshPermit(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl ThoughtRefreshPermit {
    pub fn acquire(flag: &std::sync::Arc<std::sync::atomic::AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false,true,std::sync::atomic::Ordering::SeqCst,std::sync::atomic::Ordering::SeqCst)
            .ok().map(|_| Self(flag.clone()))
    }
}
impl Drop for ThoughtRefreshPermit {
    fn drop(&mut self) { self.0.store(false,std::sync::atomic::Ordering::SeqCst); }
}

#[derive(Debug, Clone)]
pub struct ConversationOpportunity {
    pub intent: ConversationIntent,
    pub source: ConversationSource,
    pub topic: String,
    pub evidence: String,
    pub reason: String,
    pub meaning_key: String,
    pub event_id: String,
    pub generated_at: f64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationEvent { pub id: String, pub kind: String, pub fact: String, pub at: f64 }

/// A change of scene is an opening only while it still makes sense to react to
/// it. A saved question, a personal interest or a work receipt has its own
/// lifecycle and must not expire just because the user stayed busy.
pub(crate) const RETURN_WINDOW_SECS: f64 = 120.0;
pub(crate) const APP_CHANGE_SECS: f64 = 60.0;
pub(crate) const OBSERVATION_SECS: f64 = 120.0;
pub(crate) const HELP_CONTEXT_SECS: f64 = 1800.0;
pub(crate) const HELP_DRAFT_SECS: f64 = 300.0;

impl ConversationEvent {
    pub(crate) fn is_current(&self, now: f64) -> bool {
        let age = now - self.at;
        let limit = match self.kind.as_str() {
            "user_returned" => RETURN_WINDOW_SECS,
            "window_changed" => APP_CHANGE_SECS,
            "music_changed" | "environment_stimulus" => OBSERVATION_SECS,
            "sunrise_sunset" => 300.0,
            _ => f64::INFINITY,
        };
        age.is_finite() && (0.0..=limit).contains(&age)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConversationScene {
    pub user_present: bool,
    pub music: Option<String>,
    pub window: Option<String>,
    /// Full date + festival. A calendar day alone creates no obligation.
    pub festival: Option<String>,
}

impl ThoughtSynthesisOutput {
    pub fn validated_opportunity(&self, user_quotes: &[(&str, i64)], world_observations: &[&str],
        events: &[ConversationEvent], user_present: bool, now: f64) -> Option<ConversationOpportunity> {
        // 用户不在屏幕前时，禁止实时问候/现场求助，但允许有证据锚定的异步留言（通过 LINE 聊天窗投递）
        if (!user_present && !self.conversation_intent.is_peer() && !self.conversation_intent.can_leave_message())
            || !now.is_finite() || self.conversation_intent == ConversationIntent::Silent
            || self.conversation_topic.trim().is_empty() || self.conversation_reason.trim().is_empty()
            || normalize(&self.conversation_key).is_empty() { return None; }
        let event = events.iter().find(|event| event.id == self.conversation_event_id && event.is_current(now));
        if !self.conversation_event_id.is_empty() && event.is_none() { return None; }
        let evidence = self.conversation_evidence.trim();
        if self.conversation_intent == ConversationIntent::OfferHelp {
            // Only a recent, specific user statement can ground an offer. A
            // newer turn can correct the problem, decline help or close it.
            let &(latest, at) = user_quotes.iter().max_by_key(|(_, at)| *at)?;
            if self.conversation_source != ConversationSource::UserMessage
                || !self.conversation_event_id.is_empty()
                || normalize(evidence).chars().count() < 4
                || !(0.0..=HELP_CONTEXT_SECS).contains(&(now - at as f64))
                || !latest.contains(evidence)
            {
                return None;
            }
        }
        if self.conversation_intent == ConversationIntent::AskUser && self.conversation_source != ConversationSource::ThoughtThread { return None; }
        if self.conversation_intent.is_peer() && self.conversation_source != ConversationSource::ThoughtThread { return None; }
        let grounded = match self.conversation_source {
            ConversationSource::None => self.conversation_intent == ConversationIntent::Greet && evidence.is_empty(),
            // Provided context and corrections decide relevance, not a ten-minute cutoff.
            ConversationSource::UserMessage => evidence.chars().count() >= 3
                && user_quotes.iter().any(|(text, at)| *at as f64 <= now && text.contains(evidence)),
            ConversationSource::WorldObservation => matches!(self.conversation_intent, ConversationIntent::Share | ConversationIntent::Greet)
                && evidence.chars().count() >= 3 && world_observations.iter().any(|text| text.contains(evidence)),
            ConversationSource::SceneEvent => evidence.chars().count() >= 3
                && event.is_some_and(|event| event.kind != "personal_thought" && event.fact.contains(evidence)),
            ConversationSource::ThoughtThread => matches!(self.conversation_intent, ConversationIntent::Share | ConversationIntent::AskUser | ConversationIntent::AskPeer | ConversationIntent::SharePeer)
                && evidence.chars().count() >= 3
                && event.is_some_and(|event| event.kind == "personal_thought" && event.fact.contains(evidence)),
        };
        grounded.then(|| ConversationOpportunity {
            intent: self.conversation_intent, source: self.conversation_source,
            topic: self.conversation_topic.trim().chars().take(80).collect(),
            evidence: evidence.chars().take(160).collect(),
            reason: self.conversation_reason.trim().chars().take(160).collect(),
            meaning_key: self.conversation_key.trim().chars().take(100).collect(),
            event_id: self.conversation_event_id.clone(), generated_at: now,
        })
    }
}
fn normalize(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}
fn same_meaning(a: &ConversationOpportunity, b: &ConversationOpportunity) -> bool {
    if a.intent.is_peer() != b.intent.is_peer() || a.event_id != b.event_id {
        return false;
    }
    // One physical change gets one reaction, even if the next synthesis uses
    // another name or quotes a different part of the same observation.
    if matches!(a.event_id.split_once(':').map(|(kind, _)| kind),
        Some("user_returned" | "music_changed" | "window_changed" | "festival" | "sunrise_sunset"))
    {
        return true;
    }
    if a.source != b.source { return false; }
    if a.source == ConversationSource::None && a.intent == ConversationIntent::Greet
        && b.intent == ConversationIntent::Greet {
        return true;
    }
    let left = normalize(&a.evidence);
    let right = normalize(&b.evidence);
    let same_quote = a.source == ConversationSource::UserMessage
        && left.chars().count().min(right.chars().count()) >= 4
        && (left.contains(&right) || right.contains(&left));
    if same_quote && (a.intent == ConversationIntent::OfferHelp || b.intent == ConversationIntent::OfferHelp) {
        return true;
    }
    normalize(&a.meaning_key) == normalize(&b.meaning_key) && (left == right || same_quote)
}
#[derive(Debug, Default)]
pub struct ConversationOpportunities {
    pub threads: super::thought_threads::ThoughtThreads,
    pending: Option<ConversationOpportunity>,
    prepared: Vec<(ConversationOpportunity, String)>,
    spoken: Vec<ConversationOpportunity>,
    attempted: Vec<ConversationOpportunity>,
    scene: Option<ConversationScene>,
    events: Vec<ConversationEvent>,
    event_sequence: u64,
    pause_armed: bool,
    last_pause_turn: Option<f64>,
}
impl ConversationOpportunities {
    pub fn apply_synthesis(&mut self, output: &ThoughtSynthesisOutput,
        grounding: &super::thought_threads::ThoughtGrounding<'_>, user_present: bool, now: f64) -> bool {
        let mut proposal = output.validated_opportunity(grounding.user_quotes, grounding.world, grounding.scene, user_present, now);
        let changed = self.threads.apply(&output.thread_updates, grounding, now as i64);
        if proposal.as_ref().is_some_and(|candidate| candidate.source == ConversationSource::ThoughtThread
            && !self.threads.permits(&candidate.event_id, candidate.intent, now as i64)) { proposal = None; }
        self.replace(proposal);
        changed
    }
    pub fn replace(&mut self, proposal: Option<ConversationOpportunity>) { self.pending = proposal; }
    /// A real activity → pause edge can invite one review of a recent user turn.
    /// It contributes no new evidence and never authorizes a greeting by itself.
    pub(crate) fn review_after_pause(&mut self, idle: f64, threshold: f64,
        latest_turn: Option<f64>, now: f64) -> bool {
        if !idle.is_finite() || idle < 0.0 || threshold <= 0.0 {
            self.pause_armed = false;
            return false;
        }
        if idle < threshold {
            self.pause_armed = true;
            return false;
        }
        if !std::mem::take(&mut self.pause_armed) { return false; }
        let Some(turn) = latest_turn else { return false; };
        if !(0.0..=HELP_CONTEXT_SECS).contains(&(now - turn))
            || self.last_pause_turn.is_some_and(|previous| turn <= previous)
        {
            return false;
        }
        self.last_pause_turn = Some(turn);
        self.fresh(now).is_none() && !self.threads.continuation.has_pending()
    }

    /// Polling an unchanged scene does nothing. Edges request thought synthesis once.
    pub(crate) fn needs_immediate_review(&self, scene: &ConversationScene) -> bool {
        self.scene.as_ref().is_none_or(|prev| prev.user_present != scene.user_present
            || prev.festival != scene.festival || prev.music != scene.music)
    }

    pub fn observe_scene(&mut self, scene: ConversationScene, now: f64) -> bool {
        if !now.is_finite() { return false; }
        let previous = self.scene.replace(scene.clone());
        let Some(previous) = previous else {
            if let Some(fact) = scene.festival { self.observe("festival", fact, now); return true; }
            return false;
        };
        let mut changed = false;
        if previous.user_present != scene.user_present {
            self.events.retain(|event| event.kind != "user_returned");
            if scene.user_present { self.observe("user_returned", "用户刚从离开状态回到桌面。".into(), now); }
            changed = true;
        }
        for (kind, before, after) in [
            ("music_changed", previous.music, scene.music),
            ("window_changed", previous.window, scene.window),
            ("festival", previous.festival, scene.festival),
        ] {
            if before == after { continue; }
            self.events.retain(|event| event.kind != kind);
            if let Some(fact) = after { self.observe(kind, fact, now); }
            changed = true;
        }
        changed
    }
    fn observe(&mut self, kind: &str, fact: String, now: f64) {
        self.event_sequence = self.event_sequence.wrapping_add(1);
        self.events.push(ConversationEvent {id:format!("{kind}:{}",self.event_sequence),kind:kind.into(),fact,at:now});
        if self.events.len() > 8 { self.events.remove(0); }
    }
    /// Completed reading/work material is an actual stimulus; a private inference is not.
    pub fn observe_material(&mut self, kind: &str, fact: String, now: f64) -> bool {
        let fact: String = fact.chars().take(1200).collect();
        if fact.trim().is_empty() || !now.is_finite()
            || self.events.iter().any(|event| event.kind == kind && event.fact == fact) { return false; }
        self.events.retain(|event| event.kind != kind);
        self.observe(kind, fact, now);
        true
    }
    pub fn events(&self) -> &[ConversationEvent] { &self.events }
    pub(crate) fn event_is_current(&self, id: &str, drafted_at: f64, now: f64) -> bool {
        self.events.iter().any(|event| event.id == id && event.at <= drafted_at && event.is_current(now))
    }
    /// Stable host receipts share the existing opportunity lifecycle. Pausing withdraws them.
    pub fn replace_committed_event(&mut self, kind: &str, event: Option<ConversationEvent>) -> bool {
        if self.events.iter().any(|old|old.kind==kind && event.as_ref().is_some_and(|new|new.id==old.id)) { return false; }
        let previous: Vec<_> = self.events.iter().filter(|old|old.kind==kind).map(|old|old.id.clone()).collect();
        self.events.retain(|old|old.kind!=kind);
        if self.pending.as_ref().is_some_and(|pending|previous.contains(&pending.event_id)) { self.pending=None; }
        let changed = !previous.is_empty() || event.is_some();
        if let Some(event)=event { self.events.push(event); if self.events.len()>8 { self.events.remove(0); } }
        changed
    }
    pub fn record_peer_event(&mut self, event: ConversationEvent) {
        if self.events.iter().any(|previous| previous.id == event.id) { return; }
        self.events.push(event);
        if self.events.len() > 8 { self.events.remove(0); }
    }
    /// Deferral keeps durable proposals. Recheck transient observations against
    /// their original time, even if synthesis or playback was delayed.
    pub fn fresh(&self, now: f64) -> Option<ConversationOpportunity> {
        let proposal = self.pending.as_ref()?;
        if !now.is_finite() || now < proposal.generated_at || normalize(&proposal.meaning_key).is_empty()
            || (proposal.intent == ConversationIntent::OfferHelp && now - proposal.generated_at > HELP_DRAFT_SECS)
            || (proposal.source == ConversationSource::ThoughtThread && !self.threads.permits(&proposal.event_id, proposal.intent, now as i64))
            || (proposal.source != ConversationSource::ThoughtThread && !proposal.event_id.is_empty()
                && !self.event_is_current(&proposal.event_id, proposal.generated_at, now))
            || self.spoken.iter().chain(&self.attempted).any(|previous| same_meaning(previous, proposal))
            || self.prepared.iter().any(|(previous, _)| same_meaning(previous, proposal)) { return None; }
        Some(proposal.clone())
    }
    pub fn take(&mut self, now: f64) -> Option<ConversationOpportunity> {
        let proposal = self.fresh(now);
        self.pending = None;
        if let Some(proposal) = &proposal {
            if proposal.source == ConversationSource::ThoughtThread { self.threads.attempt(&proposal.event_id, proposal.intent); }
            self.attempted.push(proposal.clone());
            if self.attempted.len() > 32 { self.attempted.remove(0); }
        }
        proposal
    }
    pub fn take_for(&mut self, peer: bool, now: f64) -> Option<ConversationOpportunity> {
        if self.fresh(now)?.intent.is_peer() != peer { return None; }
        self.take(now)
    }
    pub fn restore_after_failure(&mut self, proposal: ConversationOpportunity) {
        if proposal.source == ConversationSource::ThoughtThread { self.threads.restore(&proposal.event_id, proposal.intent); }
        self.attempted.retain(|previous| !same_meaning(previous, &proposal));
        if self.pending.is_none() { self.pending=Some(proposal); }
    }
    pub fn record_prepared(&mut self, proposal: ConversationOpportunity, text: &str, _now: f64) {
        self.prepared.retain(|(_, content)| content != text);
        self.prepared.push((proposal,text.to_owned()));
        if self.prepared.len() > 16 { self.prepared.remove(0); }
    }
    pub fn prepared_topic_event(&self, text: &str) -> Option<String> {
        self.prepared.iter().find(|(proposal, content)| content == text && proposal.event_id.starts_with("topic:"))
            .map(|(proposal, _)| proposal.event_id.clone())
    }
    pub fn prepared_personal_event(&self, text: &str) -> Option<String> {
        self.prepared.iter().find(|(proposal, content)| content == text && proposal.source == ConversationSource::ThoughtThread)
            .map(|(proposal, _)| proposal.event_id.clone())
    }
    pub fn prepared_peer_message_id(&self, character: &str, text: &str) -> Option<String> {
        self.prepared.iter().find(|(proposal, content)| proposal.intent.is_peer() && content == text)
            .map(|(proposal, _)| format!("peer:{character}:{}:{}:{}", proposal.event_id, proposal.meaning_key, proposal.generated_at))
    }
    pub fn peer_draft_is_current(&self, text: &str, now: i64) -> bool {
        self.prepared.iter().any(|(proposal, content)| content == text && proposal.intent.is_peer()
            && self.threads.snapshot(now, 6).iter().any(|thread| thread.event_id() == proposal.event_id
                && thread.status == super::thought_threads::ThreadStatus::Active))
    }
    pub fn cancel_peer_drafts(&mut self) {
        self.prepared.retain(|(proposal, _)| !proposal.intent.is_peer());
    }
    pub fn record_delivered(&mut self, text: &str, now: f64) {
        if let Some(index)=self.prepared.iter().position(|(_,content)|content==text) {
            let (proposal,_)=self.prepared.remove(index);
            if proposal.source == ConversationSource::ThoughtThread { self.threads.delivered(&proposal.event_id, proposal.intent, now as i64); }
            self.spoken.push(proposal);
            if self.spoken.len()>32 {self.spoken.remove(0);}
        }
    }
    pub fn recent_topics(&self, _now:f64)->Vec<&str> {self.spoken.iter().map(|p|p.topic.as_str()).collect()}
    pub fn evaluated_meanings(&self) -> Vec<serde_json::Value> {
        self.spoken.iter().rev().chain(self.attempted.iter().rev()).take(12).map(|proposal| serde_json::json!({
            "meaning_key":proposal.meaning_key,"topic":proposal.topic,"evidence":proposal.evidence,
            "event_id":proposal.event_id,
        })).collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn output(intent:&str,source:&str,evidence:&str)->ThoughtSynthesisOutput {
        serde_json::from_value(serde_json::json!({"thought":"陪你待着","social_urge":0.9,
            "conversation_intent":intent,"conversation_source":source,"conversation_topic":"问候",
            "conversation_reason":"想轻轻确认这次相遇","conversation_key":"acknowledge_encounter",
            "conversation_evidence":evidence})).unwrap()
    }
    fn scene(present:bool,music:Option<&str>)->ConversationScene {
        ConversationScene{user_present:present,music:music.map(str::to_owned),window:None,festival:None}
    }
    fn greeting()->ConversationOpportunity {output("greet","none","").validated_opportunity(&[],&[],&[],true,1000.0).unwrap()}
    #[test] fn score_and_missing_purpose_cannot_authorize_speech() {
        assert!(output("silent","none","").validated_opportunity(&[],&[],&[],true,1000.0).is_none());
        let old:ThoughtSynthesisOutput=serde_json::from_str(r#"{"thought":"想聊聊","social_urge":1.0,"conversation_intent":"greet"}"#).unwrap();
        assert!(old.validated_opportunity(&[],&[],&[],true,1000.0).is_none());
        assert!(output("greet","none","").validated_opportunity(&[],&[],&[],false,1000.0).is_none());
    }
    #[test] fn unresolved_quotes_do_not_expire_but_claims_still_need_actual_evidence() {
        let follow=output("follow_up","user_message","明天考试");
        assert!(follow.validated_opportunity(&[("我明天考试",100)],&[],&[],true,3600.0).is_some());
        assert!(follow.validated_opportunity(&[],&["我明天考试"],&[],true,3600.0).is_none());
        assert!(follow.validated_opportunity(&[("我明天考试",3601)],&[],&[],true,3600.0).is_none());
    }
    #[test] fn busy_deferral_preserves_the_opportunity_until_context_cancels_it() {
        let mut state=ConversationOpportunities::default();state.replace(Some(greeting()));
        assert!(state.fresh(999.0).is_none());assert!(state.fresh(1800.0).is_some());
        state.replace(None);assert!(state.fresh(1801.0).is_none());
    }
    #[test] fn time_alone_never_rearms_a_spoken_or_declined_meaning() {
        let mut state=ConversationOpportunities::default();state.replace(Some(greeting()));
        let proposal=state.take(1001.0).unwrap();state.replace(Some(proposal.clone()));
        assert!(state.fresh(1002.0).is_none());assert!(state.fresh(100000.0).is_none());
        state.replace(Some(ConversationOpportunity { meaning_key: "say_hi_another_way".into(), ..proposal.clone() }));
        assert!(state.fresh(100001.0).is_none());
        state.record_prepared(proposal,"嗨",1002.0);state.record_delivered("嗨",1003.0);
        assert_eq!(state.recent_topics(100000.0),vec!["问候"]);
    }
    #[test] fn a_new_point_or_material_change_can_follow_immediately() {
        let mut state=ConversationOpportunities::default();state.replace(Some(greeting()));
        let mut proposal=state.take(1001.0).unwrap();proposal.meaning_key="new_song_observation".into();
        proposal.intent=ConversationIntent::Share;proposal.source=ConversationSource::WorldObservation;
        proposal.evidence="Song A".into();state.replace(Some(proposal.clone()));
        assert!(state.take(1002.0).is_some());proposal.evidence="Song B".into();state.replace(Some(proposal));
        assert!(state.fresh(1003.0).is_some());
    }
    #[test] fn observed_edges_are_unique_and_stale_event_ids_are_rejected() {
        let mut state=ConversationOpportunities::default();assert!(!state.observe_scene(scene(true,None),1000.0));
        assert!(!state.observe_scene(scene(true,None),1001.0));assert!(state.observe_scene(scene(false,None),1002.0));
        assert!(state.observe_scene(scene(true,None),1003.0));let events=state.events().to_vec();
        let mut reply=output("greet","scene_event","用户刚从离开状态回到桌面");reply.conversation_event_id=events[0].id.clone();
        state.replace(reply.validated_opportunity(&[],&[],&events,true,1004.0));assert!(state.fresh(1004.0).is_some());
        state.observe_scene(scene(false,None),1005.0);assert!(state.fresh(1006.0).is_none());
        reply.conversation_event_id="invented".into();assert!(reply.validated_opportunity(&[],&[],&events,true,1007.0).is_none());
    }
    #[test] fn unchanged_polling_and_new_days_alone_never_create_a_reason_to_speak() {
        let mut state=ConversationOpportunities::default();state.observe_scene(scene(true,Some("Song A")),1000.0);
        assert!(!state.observe_scene(scene(true,Some("Song A")),100000.0));assert!(state.events().is_empty());
        assert!(state.observe_scene(scene(true,Some("Song B")),100001.0));assert_eq!(state.events().len(),1);
        assert!(!state.observe_scene(scene(true,Some("Song B")),100002.0));
    }
    #[test]
    fn a_delayed_return_cannot_be_revived_by_synthesis_or_renaming() {
        let mut state = ConversationOpportunities::default();
        state.observe_scene(scene(false, None), 1000.0);
        state.observe_scene(scene(true, None), 1001.0);
        let mut reply = output("greet", "scene_event", "回到桌面");
        reply.conversation_event_id = state.events()[0].id.clone();
        let proposal = reply.validated_opportunity(&[], &[], state.events(), true, 1005.0).unwrap();
        state.replace(Some(proposal.clone()));
        let claimed = state.take(1010.0).unwrap();
        state.replace(Some(ConversationOpportunity {
            meaning_key: "welcome_home_again".into(),
            evidence: "用户刚从离开状态".into(),
            ..proposal
        }));
        assert!(state.fresh(1012.0).is_none());
        state.restore_after_failure(claimed);
        assert!(state.fresh(1013.0).is_some());
        assert!(state.fresh(1121.0).is_some());
        assert!(state.fresh(1122.0).is_none());
        assert!(reply.validated_opportunity(&[], &[], state.events(), true, 1122.0).is_none());
    }

    #[test]
    fn a_new_track_replaces_the_old_opening_even_during_generation() {
        let mut state = ConversationOpportunities::default();
        state.observe_scene(scene(true, None), 500.0);
        state.observe_scene(scene(true, Some("Song A")), 510.0);
        let first = state.events()[0].id.clone();
        assert!(state.event_is_current(&first, 511.0, 520.0));
        state.observe_scene(scene(true, Some("Song B")), 525.0);
        assert!(!state.event_is_current(&first, 511.0, 526.0));
        let second = &state.events()[0].id;
        assert!(!state.event_is_current(second, 511.0, 526.0));
        assert!(state.event_is_current(second, 525.0, 526.0));
        assert!(!state.event_is_current(second, 525.0, 650.0));
    }

    #[test]
    fn quoting_more_of_the_same_unresolved_sentence_is_not_a_new_question() {
        let mut state = ConversationOpportunities::default();
        let topic = output("follow_up", "user_message", "明天面试")
            .validated_opportunity(&[("我明天面试", 300)], &[], &[], true, 400.0).unwrap();
        state.replace(Some(topic.clone()));
        state.take(401.0).unwrap();
        state.replace(Some(ConversationOpportunity { evidence: "我明天面试".into(), ..topic.clone() }));
        assert!(state.fresh(402.0).is_none());
        state.replace(Some(ConversationOpportunity { evidence: "面试改到周五".into(), ..topic }));
        assert!(state.fresh(403.0).is_some());
    }
    #[test]
    fn pause_review_requires_real_activity_and_only_happens_once_per_user_turn() {
        let mut state = ConversationOpportunities::default();
        assert!(!state.review_after_pause(305.0, 300.0, Some(1000.0), 1400.0));
        for at in [1410.0, 1800.0] {
            assert!(!state.review_after_pause(1.0, 300.0, None, at));
            assert_eq!(state.review_after_pause(300.0, 300.0, Some(1000.0), at + 300.0), at == 1410.0);
            assert!(!state.review_after_pause(310.0, 300.0, Some(1000.0), at + 310.0));
        }
        assert!(!state.review_after_pause(1.0, 300.0, None, 2200.0));
        assert!(state.review_after_pause(305.0, 300.0, Some(2200.0), 2510.0));
        assert!(state.events().is_empty());
        assert!(state.fresh(2510.0).is_none());
    }

    #[test]
    fn offers_require_a_current_user_quote_and_do_not_repeat_after_renaming() {
        let user = "导出表格一直报错";
        let proposal = output("offer_help", "user_message", "表格一直报错");
        let original = [(user, 1000)];
        let current = proposal.validated_opportunity(&original, &[], &[], true, 1120.0).unwrap();
        assert!(proposal.validated_opportunity(&original, &[], &[], false, 1120.0).is_none());
        assert!(proposal.validated_opportunity(&original, &[], &[], true, 2801.0).is_none());
        assert!(proposal.validated_opportunity(&[(user, 1000), ("已经好了", 1010)], &[], &[], true, 1120.0).is_none());
        assert!(output("offer_help", "world_observation", user)
            .validated_opportunity(&[], &[user], &[], true, 1120.0).is_none());
        let mut state = ConversationOpportunities::default();
        state.replace(Some(current.clone()));
        assert!(state.take(1121.0).is_some());
        state.replace(Some(ConversationOpportunity { evidence: user.into(),
            meaning_key: "retry_as_a_new_offer".into(), ..current }));
        assert!(state.fresh(1122.0).is_none());
    }

    #[test] fn only_receipts_record_a_topic_as_spoken() {
        let mut state=ConversationOpportunities::default();state.record_prepared(greeting(),"嗨",1000.0);
        state.record_delivered("other",1001.0);assert!(state.recent_topics(1002.0).is_empty());
        state.record_delivered("嗨",1003.0);assert_eq!(state.recent_topics(1004.0),vec!["问候"]);
    }
    #[test] fn thought_admission_is_exclusive_and_drop_releases_it() {
        let flag=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let permit=ThoughtRefreshPermit::acquire(&flag).unwrap();
        assert!(ThoughtRefreshPermit::acquire(&flag).is_none());drop(permit);
        assert!(ThoughtRefreshPermit::acquire(&flag).is_some());
    }
    #[test] fn a_technical_failure_can_retry_but_does_not_overwrite_a_newer_proposal() {
        let mut state=ConversationOpportunities::default();state.replace(Some(greeting()));
        let failed=state.take(1001.0).unwrap();state.restore_after_failure(failed.clone());
        assert!(state.fresh(1002.0).is_some());
        let mut newer=failed.clone();newer.meaning_key="new_material_point".into();
        state.replace(Some(newer));state.restore_after_failure(failed);
        assert_eq!(state.fresh(1003.0).unwrap().meaning_key,"new_material_point");
    }
    #[test] fn agreement_committed_receipts_are_stable_and_pause_withdraws_a_pending_share() {
        let mut state=ConversationOpportunities::default();
        let event=ConversationEvent{id:"agreement:a:2".into(),kind:"agreement:a".into(),fact:"已更新番单".into(),at:1000.0};
        assert!(state.replace_committed_event("agreement:a",Some(event.clone())));
        assert!(!state.replace_committed_event("agreement:a",Some(event.clone())));
        let mut proposal=output("share","scene_event","已更新番单");proposal.conversation_event_id=event.id;
        state.replace(proposal.validated_opportunity(&[],&[],state.events(),true,1001.0));
        assert!(state.fresh(1002.0).is_some());
        assert!(state.replace_committed_event("agreement:a",None));
        assert!(state.fresh(1003.0).is_none());assert!(state.events().is_empty());
    }
    #[test] fn grounded_shares_and_world_greetings_work_for_async_chat_and_present_context() {
        // 用户不在屏幕前时，有证据的 Share/FollowUp 允许通过（路由到 LINE 聊天窗留言），而空寒暄 Greet 仍拒绝
        let share = output("share", "world_observation", "小雨 18℃");
        assert!(share.validated_opportunity(&[], &["小雨 18℃"], &[], false, 1000.0).is_some());
        let follow = output("follow_up", "user_message", "明天考试");
        assert!(follow.validated_opportunity(&[("我明天考试", 100)], &[], &[], false, 1000.0).is_some());
        // 用户在场时，基于真实世界观察（时间/天气）的 Greet 允许通过
        let world_greet = output("greet", "world_observation", "小雨 18℃");
        assert!(world_greet.validated_opportunity(&[], &["小雨 18℃"], &[], true, 1000.0).is_some());
        assert!(world_greet.validated_opportunity(&[], &["小雨 18℃"], &[], false, 1000.0).is_none());
    }
}
