//! The room assignment policy is independent of the concurrent context gatherer.
use std::sync::Arc;
use serde_json::json;
use crate::pipeline::{state::PipelineState, task_continuity::{ResolvedTurn, TaskTrackers}};
use super::context_gather::CompanionContextGather;

impl CompanionContextGather {
    pub(crate) fn with_task_tracking(self, character: String, tracker: Arc<TaskTrackers>) -> Self {
        self.with_tracking(move |state| {
            let role = if state.current_channel == "broadcast" { crate::spoken_turn::role() } else { None };
            track_turn(state, &character, &tracker, role);
        })
    }
}

/// Bind explicit room assignments and ground local selections. An ordinary
/// utterance stays undecided until the companion replies or requests a tool.
fn track_turn(state: &mut PipelineState, character: &str, trackers: &TaskTrackers, role: Option<crate::spoken_turn::Role>) {
    use crate::spoken_turn::Role;
    let mut resolved = ResolvedTurn { action: false, continues_task: false, needs_clarification: false,
        task: String::new(), execution_actor: Some(character.into()) };
    let assigned = match role {
        Some(Role::Clarify { continues_task }) => {
            resolved.needs_clarification = true;
            resolved.continues_task = continues_task;
            true
        }
        Some(Role::FollowUp) => { resolved.continues_task = true; true }
        Some(Role::Guide { task, continues_task } | Role::Execute { task, continues_task, .. }) => {
            resolved.action = true;
            resolved.task = task;
            resolved.continues_task = continues_task;
            true
        }
        Some(Role::Discussion | Role::Conversation) | None => false,
    };
    if assigned {
        if let Some(id) = crate::spoken_turn::assignment_id() {
            state.metadata["spoken_assignment_id"] = json!(id);
        }
        state.metadata["contextual_intent"] = json!(resolved);
    } else {
        state.metadata["dialogue_turn"] = json!(true);
    }
    let now = crate::memory::types::current_timestamp();
    let mut tracker = trackers.for_channel(&state.current_channel).lock();
    let input = state.metadata["api_turn_text"].as_str().unwrap_or(&state.user_input);
    let input = crate::pipeline::request_intent::human_clause(input, &state.metadata["communication_context"]);
    let (revision, continuation) = tracker.begin_resolved(input, resolved.action,
        !state.messages.iter().any(|m| matches!(m.role.as_str(), "user" | "assistant")),
        now, assigned.then_some(&resolved));
    state.metadata["task_turn_revision"] = json!(revision);
    if let Some(context) = continuation {
        // The tracker grounds references and prevents replays. A candidate
        // match by itself does not authorize the executor, even in a follow-up.
        state.metadata["task_continuation"] = json!(context);
    } else if !assigned {
        if let Some(summary) = tracker.routing_summary(now) {
            state.metadata["recent_task"] = summary;
        }
    }
    crate::voice_diagnostics::mark_chat("intent_resolved");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_turn_needs_no_router_and_only_assignments_preselect_execution() {
        use super::super::generation::AIResponseGenerationRunnable as Gen;
        let trackers = TaskTrackers::default();
        let mut state = PipelineState { user_input: "帮我制作指定文档".into(), current_channel:"direct".into(), ..Default::default() };
        track_turn(&mut state, "test", &trackers, None);
        assert_eq!(state.metadata["task_turn_revision"], 1);
        assert!(state.metadata.get("contextual_intent").is_none());
        assert!(Gen::uses_dialogue_pass(&state));
        assert!(Gen::dialogue_tools_allowed(&state));
        assert!(!Gen::requests_execution(&state));
        trackers.for_channel("direct").lock().begin("整理草稿", true, true, crate::memory::types::current_timestamp());
        state.messages.push(crate::types::response::ChatMessage::assistant("已找到两份草稿。"));
        state.user_input = "继续执行".into();
        track_turn(&mut state, "test", &trackers, None);
        assert_eq!(state.metadata["task_continuation"]["task"]["goal"], "整理草稿");
        assert!(Gen::uses_dialogue_pass(&state));
        assert!(Gen::dialogue_tools_allowed(&state));
        assert!(!Gen::requests_execution(&state));
        state.current_channel = "broadcast".into();
        state.metadata = json!({});
        track_turn(&mut state, "test", &trackers, Some(crate::spoken_turn::Role::Execute {
            task: "制作指定文档".into(), continues_task: false, repeat_launches: false,
        }));
        assert_eq!(state.metadata["contextual_intent"]["task"], "制作指定文档");
        assert!(Gen::requests_execution(&state));
        assert!(!Gen::uses_dialogue_pass(&state));
    }
}
