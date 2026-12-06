use crate::tools::types::ToolResult;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::LazyLock,
};

type ActiveKey = (PathBuf, String, String);
static ACTIVE: LazyLock<parking_lot::Mutex<HashSet<ActiveKey>>> = LazyLock::new(Default::default);

pub struct Dispatch(ActiveKey);

impl Drop for Dispatch {
    fn drop(&mut self) {
        ACTIVE.lock().remove(&self.0);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Prepared,
    Dispatched,
    Settled,
    Reconciled,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub id: String,
    pub call_id: String,
    pub agent_id: Option<String>,
    pub tool: String,
    pub target: String,
    pub phase: Phase,
    pub result: Option<ToolResult>,
    pub reconciliation: Option<String>,
    #[serde(default)]
    pub dispatch: Option<DispatchBinding>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DispatchBinding {
    pub input_sha256: String,
    pub tool_revision: u64,
    pub policy_epoch: u64,
    pub access_level: String,
}

#[derive(Clone)]
pub struct Call {
    db: PathBuf,
    session: String,
    id: String,
    call_id: String,
    agent_id: Option<String>,
}

fn database() -> PathBuf {
    crate::utils::path::get_user_data_dir().join("work_effects.sqlite3")
}

fn connect(path: &Path) -> Result<Connection, String> {
    let db = Connection::open(path).map_err(|e| e.to_string())?;
    db.busy_timeout(std::time::Duration::from_secs(1))
        .map_err(|e| e.to_string())?;
    db.execute_batch(
        "PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS work_effects (
            session TEXT NOT NULL, id TEXT NOT NULL, phase TEXT NOT NULL, receipt TEXT NOT NULL,
            PRIMARY KEY (session, id)
        );
        CREATE INDEX IF NOT EXISTS work_effect_state ON work_effects (session, phase);
        CREATE TABLE IF NOT EXISTS work_approval_waits (
            session TEXT NOT NULL, request_id INTEGER NOT NULL, tool TEXT NOT NULL, expires_at INTEGER NOT NULL,
            owner TEXT NOT NULL,
            PRIMARY KEY(session, request_id)
        );",
    )
    .map_err(|e| e.to_string())?;
    Ok(db)
}

static APPROVAL_OWNER: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| uuid::Uuid::new_v4().to_string());

pub struct ApprovalWait {
    session_id: String,
    request_id: u64,
}

impl ApprovalWait {
    pub fn record(session_id: &str, request_id: u64, tool: &str, timeout_secs: u64) -> Result<Self, String> {
        let now = chrono::Utc::now().timestamp();
        let expires_at = now.saturating_add(timeout_secs as i64);
        let db = connect(&database())?;
        db.execute("DELETE FROM work_approval_waits WHERE expires_at<=?1", [now]).map_err(|e| e.to_string())?;
        db.execute("INSERT INTO work_approval_waits(session,request_id,tool,expires_at,owner) VALUES (?1,?2,?3,?4,?5)",
            params![session_id, request_id, tool, expires_at, &*APPROVAL_OWNER]).map_err(|e| e.to_string())?;
        Ok(Self { session_id: session_id.into(), request_id })
    }
    pub fn settle(self) {
        if let Err(error) = connect(&database()).and_then(|db| db.execute(
            "DELETE FROM work_approval_waits WHERE session=?1 AND request_id=?2",
            params![self.session_id, self.request_id],
        ).map_err(|error| error.to_string())) {
            tracing::warn!("Work approval cleanup: {error}");
        }
    }
}

#[derive(Serialize)]
pub struct InterruptedApproval {
    pub session_id: String,
    pub request_id: u64,
    pub tool: String,
    pub expires_at: i64,
}

pub fn interrupted_approvals(session: Option<&str>) -> Result<Vec<InterruptedApproval>, String> {
    let path = database();
    if !path.exists() { return Ok(Vec::new()); }
    let db = connect(&path)?;
    read_interrupted_approvals(&db, session, chrono::Utc::now().timestamp(), &APPROVAL_OWNER)
}

fn read_interrupted_approvals(db: &Connection, session: Option<&str>, now: i64, owner: &str)
    -> Result<Vec<InterruptedApproval>, String> {
    let mut query = db.prepare("SELECT session,request_id,tool,expires_at FROM work_approval_waits
        WHERE (?1 IS NULL OR session=?1) AND expires_at>?2 AND owner<>?3 ORDER BY expires_at LIMIT 128").map_err(|e| e.to_string())?;
    let rows = query.query_map(params![session, now, owner], |row| Ok(InterruptedApproval {
        session_id: row.get(0)?, request_id: row.get(1)?, tool: row.get(2)?, expires_at: row.get(3)?,
    })).map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

#[cfg(test)]
#[test]
fn work_upgrade_interrupted_approvals_are_scoped_and_expire() {
    let temp = tempfile::tempdir().unwrap();
    let db = connect(&temp.path().join("effects.sqlite3")).unwrap();
    db.execute_batch("INSERT INTO work_approval_waits VALUES ('session',1,'run_command',100,'old-host');
        INSERT INTO work_approval_waits VALUES ('session',2,'write_file',100,'current-host');
        INSERT INTO work_approval_waits VALUES ('another',3,'write_file',100,'old-host');").unwrap();
    let pending = read_interrupted_approvals(&db, Some("session"), 99, "current-host").unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].request_id, 1);
    assert!(read_interrupted_approvals(&db, Some("session"), 100, "current-host").unwrap().is_empty());
}

pub fn clear_interrupted_approvals(session: &str) -> Result<(), String> {
    let path = database();
    if path.exists() {
        connect(&path)?.execute("DELETE FROM work_approval_waits WHERE session=?1 AND owner<>?2",
            params![session, &*APPROVAL_OWNER]).map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn cancel_approval_waits(session: &str) -> Result<(), String> {
    let path = database();
    if path.exists() {
        connect(&path)?.execute("DELETE FROM work_approval_waits WHERE session=?1", [session])
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn tracked(tool: &str, args: &Value) -> bool {
    matches!(tool, "run_command" | "write_file")
        || (tool == "edit_file" && args.get("action").and_then(Value::as_str) != Some("view"))
}

impl Call {
    pub fn current(session: &str, call_id: &str) -> Self {
        let context = super::coding_event_log::context(session);
        let turn = context
            .turn_id
            .or_else(|| context.agent_id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let id = format!(
            "{turn}/{}/{call_id}",
            context.agent_id.as_deref().unwrap_or("main")
        );
        Self {
            db: database(),
            session: session.into(),
            id,
            call_id: call_id.into(),
            agent_id: context.agent_id,
        }
    }

    pub fn prepare(&self, tool: &str, args: &Value, workspace: &str) -> Result<(), String> {
        let target = args
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or(workspace)
            .to_owned();
        let receipt = Receipt {
            id: self.id.clone(),
            call_id: self.call_id.clone(),
            agent_id: self.agent_id.clone(),
            tool: tool.into(),
            target,
            phase: Phase::Prepared,
            result: None,
            reconciliation: None,
            dispatch: None,
        };
        let count = connect(&self.db)?.execute(
            "INSERT OR IGNORE INTO work_effects (session, id, phase, receipt) VALUES (?1, ?2, 'prepared', ?3)",
            params![self.session, self.id, encode(&receipt)?],
        ).map_err(|e| e.to_string())?;
        if count == 0 {
            return Err("该工具调用编号已登记，请核查已有回执。".into());
        }
        Ok(())
    }

    pub fn dispatch(
        &self,
        args: &Value,
        ctx: &crate::tools::types::ToolUseContext,
        revision: u64,
        access_level: &str,
    ) -> Result<Dispatch, String> {
        let mut active = ACTIVE.lock();
        let mut db = connect(&self.db)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let pending = ids(&tx, &self.session)?;
        if pending
            .into_iter()
            .any(|id| !active.contains(&(self.db.clone(), self.session.clone(), id)))
        {
            return Err("工作会话中已有结果待核验的命令或写入。请先检查已有回执。".into());
        }
        let mut receipt = read(&tx, &self.session, &self.id)?.ok_or("缺少工具执行意图")?;
        if receipt.phase != Phase::Prepared {
            return Err("该工具调用已经派发或结算".into());
        }
        receipt.phase = Phase::Dispatched;
        receipt.dispatch = Some(DispatchBinding {
            input_sha256: format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(args).map_err(|error| error.to_string())?)
            ),
            tool_revision: revision,
            policy_epoch: ctx.policy_epoch,
            access_level: access_level.into(),
        });
        save(&tx, &self.session, "dispatched", &receipt)?;
        tx.commit().map_err(|e| e.to_string())?;
        let key = (self.db.clone(), self.session.clone(), self.id.clone());
        active.insert(key.clone());
        Ok(Dispatch(key))
    }

    pub fn settle(&self, result: &ToolResult) -> Result<(), String> {
        let mut db = connect(&self.db)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let mut receipt = read(&tx, &self.session, &self.id)?.ok_or("缺少工具执行意图")?;
        if receipt.phase != Phase::Dispatched {
            return Err("工具调用未处于派发状态".into());
        }
        receipt.phase = Phase::Settled;
        receipt.result = Some(durable_result(result));
        save(&tx, &self.session, "settled", &receipt)?;
        tx.commit().map_err(|e| e.to_string())
    }
}

fn durable_result(result: &ToolResult) -> ToolResult {
    let success = super::work_contract::execution_succeeded(result.success, result.data.as_ref());
    let exit = result
        .data
        .as_ref()
        .and_then(|data| data.get("data").unwrap_or(data).get("exit_code"))
        .and_then(Value::as_i64);
    let summary = match exit {
        Some(code) => format!("已保存命令退出回执（退出码 {code}）。"),
        None if success => "已保存工具成功回执。".into(),
        None => "已保存工具失败回执，请核对已有结果。".into(),
    };
    // Post-dispatch policy may suppress the tool body. Only persist execution
    // metadata here so restoring this receipt cannot expose that body.
    let data = exit.map(|code| serde_json::json!({"exit_code":code}));
    if success {
        ToolResult::standard_success(&summary, data)
    } else {
        ToolResult::standard_error(&summary, Some("WorkEffectFailed"), data)
    }
}

fn ids(db: &Connection, session: &str) -> Result<Vec<String>, String> {
    let mut statement = db
        .prepare("SELECT id FROM work_effects WHERE session=?1 AND phase='dispatched'")
        .map_err(|e| e.to_string())?;
    let rows = statement
        .query_map([session], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

pub fn is_active(session: &str, id: &str) -> bool {
    ACTIVE
        .lock()
        .contains(&(database(), session.into(), id.into()))
}

fn encode(receipt: &Receipt) -> Result<String, String> {
    serde_json::to_string(receipt).map_err(|e| e.to_string())
}

fn read(db: &Connection, session: &str, id: &str) -> Result<Option<Receipt>, String> {
    db.query_row(
        "SELECT receipt FROM work_effects WHERE session=?1 AND id=?2",
        params![session, id],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(|e| e.to_string())?
    .map(|json| serde_json::from_str(&json).map_err(|e| e.to_string()))
    .transpose()
}

fn save(db: &Connection, session: &str, phase: &str, receipt: &Receipt) -> Result<(), String> {
    db.execute(
        "UPDATE work_effects SET phase=?1, receipt=?2 WHERE session=?3 AND id=?4",
        params![phase, encode(receipt)?, session, receipt.id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn list(session: &str) -> Result<Vec<Receipt>, String> {
    load(session, false)
}

pub fn pending(session: &str) -> Result<Vec<Receipt>, String> {
    load(session, true)
}

fn load(session: &str, pending_only: bool) -> Result<Vec<Receipt>, String> {
    let path = database();
    if !path.exists() {
        return Ok(Vec::new());
    }
    let db = connect(&path)?;
    let mut statement = db.prepare("SELECT receipt FROM work_effects WHERE session=?1 AND (?2=0 OR phase IN ('dispatched','reconciled')) ORDER BY (phase='dispatched') DESC, rowid DESC LIMIT 512")
        .map_err(|e| e.to_string())?;
    let rows = statement
        .query_map(params![session, pending_only], |row| {
            row.get::<_, String>(0)
        })
        .map_err(|e| e.to_string())?;
    rows.map(|row| {
        serde_json::from_str(&row.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    })
    .collect()
}

pub fn reconcile(session: &str, id: &str, note: &str) -> Result<(), String> {
    let note = note.trim();
    if note.is_empty() || note.chars().count() > 1000 {
        return Err("请填写 1–1000 字的核验结果".into());
    }
    let path = database();
    let active = ACTIVE.lock();
    if active.contains(&(path.clone(), session.into(), id.into())) {
        return Err("工具仍在执行，请等待结果。".into());
    }
    let mut db = connect(&path)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let mut receipt = read(&tx, session, id)?.ok_or("找不到工具回执")?;
    if receipt.phase != Phase::Dispatched {
        return Err("该工具回执已经处理".into());
    }
    receipt.phase = Phase::Reconciled;
    receipt.reconciliation = Some(note.into());
    save(&tx, session, "reconciled", &receipt)?;
    tx.commit().map_err(|e| e.to_string())
}

pub fn remove_session(session: &str) -> Result<(), String> {
    let path = database();
    if path.exists() {
        let mut db = connect(&path)?;
        let tx = db.transaction().map_err(|error| error.to_string())?;
        tx.execute("DELETE FROM work_effects WHERE session=?1", [session]).map_err(|error| error.to_string())?;
        tx.execute("DELETE FROM work_approval_waits WHERE session=?1", [session]).map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
    }
    Ok(())
}
