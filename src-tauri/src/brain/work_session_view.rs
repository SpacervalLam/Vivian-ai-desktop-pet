use super::coding_agent::{CodingMessage, CodingSession};
use crate::tools::confirmation::ToolConfirmationRegistry;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::LazyLock,
};

static STREAM_ID: LazyLock<uuid::Uuid> = LazyLock::new(uuid::Uuid::new_v4);

#[derive(Serialize)]
pub(crate) struct Update<M> {
    #[serde(flatten)]
    pub state: Value,
    pub messages: Vec<M>,
    pub cursor: String,
    pub last_seq: usize,
    pub reset: bool,
}

fn cursor(session: &str, position: usize, tail: Option<&CodingMessage>) -> String {
    let mut hash = DefaultHasher::new();
    STREAM_ID.hash(&mut hash);
    session.hash(&mut hash);
    if let Some(tail) = tail {
        tail.timestamp.hash(&mut hash);
        tail.content.hash(&mut hash);
        tail.tool_call_id.hash(&mut hash);
    }
    format!("{position}.{:016x}", hash.finish())
}

pub(super) fn project<M>(
    session: &CodingSession,
    input_cursor: Option<&str>,
    recent: Option<usize>,
    map_message: impl Fn(&CodingMessage) -> M,
) -> Update<M> {
    let n = session.messages.len();
    let saved = input_cursor.and_then(|value| {
        let (position, _) = value.split_once('.')?;
        let position = position
            .parse::<usize>()
            .ok()
            .filter(|position| *position <= n)?;
        let tail = position
            .checked_sub(1)
            .and_then(|index| session.messages.get(index));
        (cursor(&session.session_id, position, tail) == value).then_some(position)
    });
    let start = saved.unwrap_or_else(|| n.saturating_sub(recent.unwrap_or(n)));
    Update {
        state: json!({"session_id":session.session_id,"char_id":session.char_id,"title":session.title,
            "mode":session.mode,"status":session.status,"working_directory":session.working_directory,
            "updated_at":session.updated_at,"resume_available":session.resume_available,"stats":session.stats,
            "deliverables":session.deliverables,"work_todos":session.work_todos,
            "next_step_suggestion":session.next_step_suggestion}),
        messages: session.messages[start..].iter().map(map_message).collect(),
        cursor: cursor(&session.session_id, n, session.messages.last()),
        last_seq: n,
        reset: saved.is_none(),
    }
}

impl<M> Update<M> {
    pub(super) fn read_side_state(
        &mut self,
        session: &str,
        confirmations: &ToolConfirmationRegistry,
    ) -> Result<(), String> {
        let approvals: Vec<_> = confirmations.list_for_session(Some(session)).into_iter()
            .map(|item| json!({"request_id":item.request_id,"tool":item.tool,"risk_level":item.risk_level})).collect();
        let pending_effects: Vec<_> = super::work_effects::pending(session)?.into_iter()
            .filter(|receipt| receipt.phase == super::work_effects::Phase::Dispatched)
            .map(|receipt| json!({"active":super::work_effects::is_active(session,&receipt.id),
                "id":receipt.id,"call_id":receipt.call_id,"tool":receipt.tool,"target":receipt.target})).collect();
        let task = super::work_jobs::global_work_job_registry().foreground(session);
        self.state["artifacts"] = json!(super::work_artifacts::list(session)?);
        self.state["deliveries"] = json!(super::work_artifacts::list_deliveries(session)?);
        self.state["jobs"] = json!(super::work_jobs::global_work_job_registry().list_for(session)
            .iter().map(|job| job.summary()).collect::<Vec<_>>());
        self.state["pending_approvals"] = json!(approvals);
        self.state["interrupted_approvals"] = json!(super::work_effects::interrupted_approvals(Some(session))?);
        self.state["pending_effects"] = json!(pending_effects);
        self.state["pending_question"] =
            json!(super::work_question::global_work_question_registry().pending_for(session));
        self.state["task_result"] = json!(task.and_then(|task| task.result).map(|result|
            json!({"status":result.status,"summary":result.summary,"remaining_work":result.remaining_work,
                "contract_validated":result.contract_validated})));
        Ok(())
    }
}
