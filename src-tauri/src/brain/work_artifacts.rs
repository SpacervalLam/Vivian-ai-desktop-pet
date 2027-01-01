use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub const MAX_BYTES: usize = 32 * 1024 * 1024;
const SESSION_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Artifact {
    pub id: String,
    pub name: String,
    pub source: String,
    pub note: String,
    pub size: usize,
    pub sha256: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    #[serde(default)]
    pub task_id: String,
    #[serde(default)]
    pub revision: u32,
    pub artifact_ids: Vec<String>,
    pub result: super::work_contract::TaskResult,
    #[serde(default)]
    pub changes: Vec<DeliveryChange>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeliveryChange {
    pub path: String,
    pub diff: String,
}

fn database() -> PathBuf {
    crate::utils::path::get_user_data_dir().join("work_artifacts.sqlite3")
}

fn connect(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let db = Connection::open(path).map_err(|e| e.to_string())?;
    db.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(|e| e.to_string())?;
    db.execute_batch(
        "PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS work_artifacts (
            session TEXT NOT NULL, id TEXT NOT NULL, source TEXT NOT NULL, sha256 TEXT NOT NULL,
            metadata TEXT NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY (session, id),
            UNIQUE (session, source, sha256)
        );
        CREATE TABLE IF NOT EXISTS work_delivery_files (
            session TEXT NOT NULL, task TEXT NOT NULL, artifact TEXT NOT NULL,
            PRIMARY KEY (session, task, artifact)
        );
        CREATE TABLE IF NOT EXISTS work_deliveries (
            session TEXT NOT NULL, task TEXT NOT NULL, id TEXT NOT NULL, metadata TEXT NOT NULL,
            PRIMARY KEY (session, id)
        );",
    )
    .map_err(|e| e.to_string())?;
    Ok(db)
}

pub fn link_delivery_file(session: &str, task: &str, artifact: &str) -> Result<(), String> {
    connect(&database())?.execute(
        "INSERT OR REPLACE INTO work_delivery_files(session,task,artifact) VALUES (?1,?2,?3)",
        params![session, task, artifact],
    ).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn record_delivery(session: &str, task: &str, revision: u32, result: &super::work_contract::TaskResult,
    changes: Vec<DeliveryChange>) -> Result<(), String> {
    record_at(&database(), session, task, revision, result, changes)
}

fn record_at(path: &Path, session: &str, task: &str, revision: u32, result: &super::work_contract::TaskResult,
    changes: Vec<DeliveryChange>) -> Result<(), String> {
    let mut db = connect(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
    let artifact_ids = {
        let mut query = tx.prepare("SELECT f.artifact FROM work_delivery_files f
            JOIN work_artifacts a ON a.session=f.session AND a.id=f.artifact
            WHERE f.session=?1 AND f.task=?2 AND f.rowid=(
              SELECT max(v.rowid) FROM work_delivery_files v JOIN work_artifacts b ON b.session=v.session AND b.id=v.artifact
              WHERE v.session=f.session AND v.task=f.task AND b.source=a.source
            ) ORDER BY f.rowid").map_err(|e| e.to_string())?;
        let rows = query.query_map(params![session, task], |row| row.get(0)).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<String>, _>>().map_err(|e| e.to_string())?
    };
    let payload = serde_json::to_vec(&(task, revision, &artifact_ids, result, &changes)).map_err(|e| e.to_string())?;
    let id = format!("{:x}", Sha256::digest(&payload));
    let delivery = Delivery { id, task_id: task.into(), revision, artifact_ids, result: result.clone(), changes };
    let metadata = serde_json::to_string(&delivery).map_err(|e| e.to_string())?;
    tx.execute("INSERT OR IGNORE INTO work_deliveries(session,task,id,metadata) VALUES (?1,?2,?3,?4)",
        params![session, task, delivery.id, metadata]).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

pub fn list_deliveries(session: &str) -> Result<Vec<Delivery>, String> {
    let path = database();
    if !path.exists() { return Ok(Vec::new()); }
    let db = connect(&path)?;
    let mut query = db.prepare("SELECT metadata FROM work_deliveries WHERE session=?1 ORDER BY rowid DESC LIMIT 32")
        .map_err(|e| e.to_string())?;
    let rows = query.query_map([session], |row| row.get::<_, String>(0)).map_err(|e| e.to_string())?;
    rows.map(|row| serde_json::from_str(&row.map_err(|e| e.to_string())?).map_err(|e| e.to_string())).collect()
}

pub fn capture(
    session: &str,
    roots: &[String],
    source: &Path,
    note: &str,
    remaining: usize,
) -> Result<Artifact, String> {
    let original = source.to_string_lossy().into_owned();
    let source = std::fs::canonicalize(source).map_err(|e| e.to_string())?;
    let roots: Vec<_> = roots
        .iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .collect();
    if !roots.iter().any(|root| source.starts_with(root)) {
        return Err("交付快照只能读取工作区中的文件。".into());
    }
    let file = std::fs::File::open(&source).map_err(|e| e.to_string())?;
    let opened = opened_path(&file, &source)?;
    if !roots.iter().any(|root| opened.starts_with(root)) {
        return Err("文件在打开时移出了工作区。".into());
    }
    let meta = file.metadata().map_err(|e| e.to_string())?;
    let max = remaining.min(MAX_BYTES);
    if !meta.is_file() || meta.len() > max as u64 {
        return Err("文件不是普通文件或超出本次交付的 32 MiB 上限。".into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > max {
        return Err("文件在读取时超出本次交付的 32 MiB 上限。".into());
    }
    let artifact = Artifact {
        id: uuid::Uuid::new_v4().to_string(),
        name: source
            .file_name()
            .ok_or("缺少文件名")?
            .to_string_lossy()
            .into_owned(),
        source: original,
        note: note.chars().take(500).collect(),
        size: bytes.len(),
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        created_at: chrono::Utc::now().timestamp_millis(),
    };
    store(&database(), session, artifact, bytes)
}

#[cfg(windows)]
fn opened_path(file: &std::fs::File, _: &Path) -> Result<PathBuf, String> {
    use std::{
        ffi::OsString,
        os::windows::{ffi::OsStringExt, io::AsRawHandle},
    };
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED},
    };
    let mut path = vec![0; 32_768];
    let length = unsafe {
        GetFinalPathNameByHandleW(
            HANDLE(file.as_raw_handle()),
            &mut path,
            FILE_NAME_NORMALIZED,
        )
    } as usize;
    if length == 0 || length >= path.len() {
        return Err("无法确认交付文件的最终路径。".into());
    }
    Ok(PathBuf::from(OsString::from_wide(&path[..length])))
}

#[cfg(unix)]
fn opened_path(file: &std::fs::File, path: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::MetadataExt;
    let resolved = std::fs::canonicalize(path).map_err(|error| error.to_string())?;
    let actual = file.metadata().map_err(|error| error.to_string())?;
    let expected = std::fs::metadata(&resolved).map_err(|error| error.to_string())?;
    if (actual.dev(), actual.ino()) != (expected.dev(), expected.ino()) {
        return Err("文件在打开时被替换。".into());
    }
    Ok(resolved)
}

fn store(
    path: &Path,
    session: &str,
    artifact: Artifact,
    bytes: Vec<u8>,
) -> Result<Artifact, String> {
    let mut db = connect(path)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT metadata FROM work_artifacts WHERE session=?1 AND source=?2 AND sha256=?3",
            params![session, artifact.source, artifact.sha256],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(existing) = existing {
        return decode(&existing);
    }
    let occupied: usize = tx
        .query_row(
            "SELECT COALESCE(SUM(length(bytes)),0) FROM work_artifacts WHERE session=?1",
            [session],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if occupied.saturating_add(bytes.len()) > SESSION_BYTES {
        return Err("此会话的交付物已达到 256 MiB 上限。".into());
    }
    tx.execute("INSERT INTO work_artifacts (session, id, source, sha256, metadata, bytes) VALUES (?1,?2,?3,?4,?5,?6)",
        params![session, artifact.id, artifact.source, artifact.sha256, serde_json::to_string(&artifact).map_err(|e| e.to_string())?, bytes])
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(artifact)
}

fn decode(json: &str) -> Result<Artifact, String> {
    serde_json::from_str(json).map_err(|e| e.to_string())
}

pub fn list(session: &str) -> Result<Vec<Artifact>, String> {
    let path = database();
    if !path.exists() {
        return Ok(Vec::new());
    }
    let db = connect(&path)?;
    let mut statement = db
        .prepare(
            "SELECT metadata FROM work_artifacts WHERE session=?1 ORDER BY rowid DESC LIMIT 256",
        )
        .map_err(|e| e.to_string())?;
    let rows = statement
        .query_map([session], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    rows.map(|row| decode(&row.map_err(|e| e.to_string())?))
        .collect()
}

pub fn read(session: &str, id: &str) -> Result<Option<(Artifact, Vec<u8>)>, String> {
    let path = database();
    if !path.exists() {
        return Ok(None);
    }
    connect(&path)?
        .query_row(
            "SELECT metadata, bytes FROM work_artifacts WHERE session=?1 AND id=?2",
            params![session, id],
            |row| Ok((row.get::<_, String>(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .map(|(json, bytes)| Ok((decode(&json)?, bytes)))
        .transpose()
}

pub fn remove_session(session: &str) -> Result<(), String> {
    let path = database();
    if path.exists() {
        let mut db = connect(&path)?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM work_artifacts WHERE session=?1", [session]).map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM work_delivery_files WHERE session=?1", [session]).map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM work_deliveries WHERE session=?1", [session]).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(())
}

// Remote access has a device-level network boundary. Downloads also need a
// session-specific grant because session IDs appear in the work list.
static SHARE_KEY: LazyLock<[u8; 32]> = LazyLock::new(rand::random);

fn share_mac(session: &str) -> hmac::Hmac<Sha256> {
    use hmac::Mac;
    let mut mac = hmac::Hmac::<Sha256>::new_from_slice(&*SHARE_KEY).expect("valid HMAC key");
    mac.update(session.as_bytes());
    mac
}

pub fn share_code(session: &str) -> String {
    use base64::Engine;
    use hmac::Mac;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(share_mac(session).finalize().into_bytes())
}

pub fn valid_share_code(session: &str, code: &str) -> bool {
    use base64::Engine;
    use hmac::Mac;
    code.len() == 43
        && base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(code)
            .is_ok_and(|bytes| share_mac(session).verify_slice(&bytes).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_upgrade_delivery_keeps_verification_bound_to_each_artifact_version() {
        use super::super::work_contract::{unvalidated_return, Evidence, TaskStatus};
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("deliveries.sqlite3");
        let db = connect(&path).unwrap();
        for version in 1..=2 {
            let artifact = Artifact {
                id: format!("version-{version}"), name: "report.txt".into(), source: "report.txt".into(),
                note: String::new(), size: 1, sha256: version.to_string(), created_at: version,
            };
            let artifact = store(&path, "session", artifact, vec![version as u8]).unwrap();
            db.execute("INSERT INTO work_delivery_files(session,task,artifact) VALUES ('session','job',?1)", [&artifact.id]).unwrap();
            let mut result = unvalidated_return("review".into(), TaskStatus::Completed, vec![], vec![]);
            result.verification.push(Evidence { tool_call_id: format!("test-{version}"), tool: "run_command".into(), success: true });
            record_at(&path, "session", "job", version as u32, &result, Vec::new()).unwrap();
        }
        let mut query = db.prepare("SELECT metadata FROM work_deliveries ORDER BY rowid").unwrap();
        let deliveries = query.query_map([], |row| row.get::<_, String>(0)).unwrap()
            .map(|row| serde_json::from_str::<Delivery>(&row.unwrap()).unwrap()).collect::<Vec<_>>();
        assert_eq!(deliveries.len(), 2);
        for (index, delivery) in deliveries.iter().enumerate() {
            let version = index + 1;
            assert_eq!(delivery.artifact_ids, [format!("version-{version}")]);
            assert_eq!(delivery.result.verification[0].tool_call_id, format!("test-{version}"));
        }
    }

    #[test]
    fn work_harness_deliverables_keep_old_bytes_and_are_scoped_to_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let allowed = dir.path().join("workspace");
        std::fs::create_dir(&allowed).unwrap();
        let root = vec![allowed.to_string_lossy().into_owned()];
        let file = allowed.join("报告.txt");
        let sid = uuid::Uuid::new_v4().to_string();
        let foreign = uuid::Uuid::new_v4().to_string();
        std::fs::write(&file, b"draft v1").unwrap();
        let first = capture(&sid, &root, &file, "first delivery", MAX_BYTES).unwrap();
        assert_eq!(
            first.id,
            capture(&sid, &root, &file, "first delivery", MAX_BYTES)
                .unwrap()
                .id
        );
        std::fs::write(&file, b"draft v2").unwrap();
        let second = capture(&sid, &root, &file, "second delivery", MAX_BYTES).unwrap();
        assert_ne!(first.id, second.id);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read(&sid, &first.id).unwrap().unwrap().1, b"draft v1");
        assert_eq!(read(&sid, &second.id).unwrap().unwrap().1, b"draft v2");
        assert!(read(&foreign, &first.id).unwrap().is_none());
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, "private").unwrap();
        assert!(capture(&sid, &root, &outside, "", MAX_BYTES).is_err());
        let share = share_code(&sid);
        assert!(valid_share_code(&sid, &share));
        assert!(!valid_share_code(&foreign, &share));
        remove_session(&sid).unwrap();
        assert!(read(&sid, &first.id).unwrap().is_none());
    }
}
