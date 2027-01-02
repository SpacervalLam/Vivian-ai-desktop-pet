//! Per-character topic index. Dialogue and facts remain in their canonical stores.
//! Joins use immutable utterance IDs, never the session's first-message title.
use super::tokenize::tokenize;
use crate::world::topic_window::{TopicAssessment, TopicRelation};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension, Result};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

const FOLLOW_UP_DELAY: i64 = 24 * 3600;
const TOPIC_SCHEMA_VERSION: i64 = 1;
pub const MAX_BATCH_EXCHANGES: usize = 16;
pub const CONTEXT_EXCHANGES: usize = 6;
pub const MAX_EXISTING_TOPICS: usize = 20;
pub const BATCH_IMMEDIATE_THRESHOLD: usize = 4;
pub const BATCH_IDLE_SECS: i64 = 20;

pub struct TopicManager {
    db: Mutex<Connection>,
    epoch: AtomicU64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Topic {
    pub id: String,
    pub subject: String,
    pub status: String,
    pub question: Option<String>,
    pub updated: i64,
    pub session: String,
    pub turns: i64,
    pub muted: bool,
    pub last_contact: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TopicWithSources {
    #[serde(flatten)]
    pub topic: Topic,
    pub exchanges: Vec<TopicExchangeIds>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TopicExchangeIds {
    pub input_id: String,
    pub reply_id: String,
    pub memory_id: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ExchangeRecord {
    pub seq: i64,
    pub topic_id: String,
    pub topic_subject: String,
    pub user_id: String,
    pub assistant_id: String,
    pub session: String,
    pub at: i64,
    pub decision: String,
    pub input: String,
    pub reply: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OrganizationBatch {
    pub epoch: u64,
    pub context: Vec<ExchangeRecord>,
    pub pending: Vec<ExchangeRecord>,
    pub existing_topics: Vec<Topic>,
}

#[derive(Debug, Clone)]
pub struct TopicAssignment {
    pub existing_topic_id: Option<String>,
    pub subject: String,
    pub status: String,
    pub open_question: Option<String>,
    pub exchange_seqs: Vec<i64>,
}

impl Topic {
    pub fn event_id(&self) -> String {
        format!("topic:{}:{}:{}", self.id, self.updated, self.turns)
    }
    fn due(&self, now: i64) -> bool {
        !self.muted
            && self.status == "waiting"
            && self.question.is_some()
            && now - self.updated >= FOLLOW_UP_DELAY
            && self.last_contact < self.updated
    }
    fn restricted(&self, now: i64) -> bool {
        // 仅对用户显式静音、24 小时内刚结束、或尚未到期追问的 waiting 话题限流；
        // 自然切题自动置为 paused 的历史话题不再永久拉黑主动发言与旁观插话。
        self.muted
            || (self.status == "closed" && now.saturating_sub(self.updated) < 24 * 3600)
            || (self.status == "waiting" && !self.due(now))
    }
}

fn contains(text: &str, cues: &[&str]) -> bool {
    cues.iter().any(|s| text.contains(s))
}

fn bounded_text(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(limit).collect();
    if chars.next().is_none() {
        return head;
    }
    let head: String = head.chars().take(limit * 2 / 3).collect();
    let tail: String = trimmed
        .chars()
        .rev()
        .take(limit.saturating_sub(head.chars().count()).saturating_sub(1))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{head}…{tail}")
}

fn provisional_title(user: &str) -> String {
    let collapsed = user.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(60).collect()
}

fn terms(text: &str) -> Vec<String> {
    let mut words = tokenize(text);
    words.retain(|s| {
        s.chars().count() >= 2
            && !matches!(
                s.as_str(),
                "这个"
                    | "那个"
                    | "我们"
                    | "你们"
                    | "他们"
                    | "她们"
                    | "自己"
                    | "大家"
                    | "别人"
                    | "什么"
                    | "今天"
                    | "昨天"
                    | "明天"
                    | "最近"
                    | "之前"
                    | "以后"
                    | "刚才"
                    | "刚刚"
                    | "时候"
                    | "再说"
                    | "继续"
                    | "已经"
                    | "正在"
                    | "还是"
                    | "现在"
                    | "可以"
                    | "能够"
                    | "需要"
                    | "希望"
                    | "结果"
                    | "怎么"
                    | "怎么样"
                    | "为什么"
                    | "是不是"
                    | "有没有"
                    | "想要"
                    | "不要"
                    | "没有"
                    | "不是"
                    | "就是"
                    | "但是"
                    | "不过"
                    | "因为"
                    | "所以"
                    | "其实"
                    | "应该"
                    | "可能"
                    | "一下"
                    | "一点"
                    | "一起"
                    | "上次"
                    | "事情"
                    | "东西"
                    | "地方"
                    | "问题"
                    | "话题"
                    | "喜欢"
                    | "好看"
                    | "看看"
                    | "真的"
                    | "觉得"
                    | "感觉"
                    | "知道"
                    | "看到"
                    | "帮我"
                    | "这里"
                    | "那里"
                    | "这样"
                    | "那样"
                    | "这么"
                    | "那么"
                    | "然后"
                    | "或者"
                    | "如果"
                    | "虽然"
                    | "而且"
                    | "还有"
                    | "不错"
                    | "非常"
                    | "特别"
                    | "比较"
                    | "有点"
                    | "好像"
                    | "肯定"
                    | "一定"
                    | "确实"
                    | "原来"
                    | "居然"
                    | "竟然"
                    | "the"
                    | "and"
                    | "that"
                    | "you"
                    | "this"
                    | "my"
                    | "is"
                    | "to"
                    | "it"
                    | "hello"
                    | "thanks"
                    | "please"
                    | "about"
                    | "with"
                    | "from"
                    | "have"
                    | "will"
                    | "what"
                    | "when"
                    | "where"
                    | "there"
                    | "here"
                    | "they"
                    | "them"
                    | "your"
                    | "just"
                    | "like"
                    | "good"
                    | "nice"
                    | "very"
                    | "really"
            )
    });
    words.sort();
    words.dedup();
    words
}

fn best<'a>(rows: &'a [Topic], text: &str) -> Option<&'a Topic> {
    let words = terms(text);
    rows.iter()
        .rev()
        .filter_map(|row| {
            let keys = terms(&row.subject);
            let overlap = keys.iter().filter(|s| words.contains(s)).count();
            let exact = row.subject == text;
            (exact || overlap > 0 && (overlap >= 2 || keys.len() <= 3 || words.len() <= 2))
                .then_some(((exact, overlap), row))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, row)| row)
}

fn best_excluding<'a>(rows: &'a [Topic], exclude_id: Option<&str>, text: &str) -> Option<&'a Topic> {
    let words = terms(text);
    rows.iter()
        .rev()
        .filter(|row| exclude_id != Some(row.id.as_str()))
        .filter_map(|row| {
            let keys = terms(&row.subject);
            let overlap = keys.iter().filter(|s| words.contains(s)).count();
            let exact = row.subject == text;
            (exact || overlap > 0 && (overlap >= 2 || keys.len() <= 3 || words.len() <= 2))
                .then_some(((exact, overlap), row))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, row)| row)
}

/// High-confidence match used while a live topic is active so incidental 1-word
/// overlap does not hijack an ongoing conversation into an unrelated old topic.
fn strong_match_excluding<'a>(
    rows: &'a [Topic],
    exclude_id: Option<&str>,
    text: &str,
) -> Option<&'a Topic> {
    let words = terms(text);
    rows.iter()
        .rev()
        .filter(|row| exclude_id != Some(row.id.as_str()))
        .filter_map(|row| {
            let keys = terms(&row.subject);
            let overlap = keys.iter().filter(|s| words.contains(s)).count();
            let exact = row.subject == text;
            (exact || overlap >= 2).then_some(((exact, overlap), row))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, row)| row)
}

fn read_topic(r: &rusqlite::Row<'_>) -> Result<Topic> {
    Ok(Topic {
        id: r.get(0)?,
        subject: r.get(1)?,
        status: r.get(2)?,
        question: r.get(3)?,
        updated: r.get(4)?,
        session: r.get(5)?,
        turns: r.get(6)?,
        muted: r.get(7)?,
        last_contact: r.get(8)?,
    })
}

fn read_exchange(r: &rusqlite::Row<'_>) -> Result<ExchangeRecord> {
    Ok(ExchangeRecord {
        seq: r.get(0)?,
        topic_id: r.get(1)?,
        topic_subject: r.get(2)?,
        user_id: r.get(3)?,
        assistant_id: r.get(4)?,
        session: r.get(5)?,
        at: r.get(6)?,
        decision: r.get(7)?,
        input: r.get(8)?,
        reply: r.get(9)?,
    })
}

fn rows(db: &Connection) -> Result<Vec<Topic>> {
    let mut stmt = db.prepare(
        "SELECT id,subject,status,question,updated,session,turns,muted,last_contact FROM topics ORDER BY seq DESC",
    )?;
    let iter = stmt.query_map([], read_topic)?;
    iter.collect()
}

fn has_column(db: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = db.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt.query_map([], |r| r.get::<_, String>(1))?;
    for name in names {
        if name? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

impl TopicManager {
    pub fn open(path: &std::path::Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
 CREATE TABLE IF NOT EXISTS topics(id TEXT PRIMARY KEY,subject TEXT NOT NULL,status TEXT NOT NULL,question TEXT,updated INTEGER NOT NULL,session TEXT NOT NULL,turns INTEGER NOT NULL,muted INTEGER NOT NULL DEFAULT 0,last_contact INTEGER NOT NULL DEFAULT 0,seq INTEGER NOT NULL);
 CREATE INDEX IF NOT EXISTS by_state ON topics(status,muted,seq);
 CREATE TABLE IF NOT EXISTS exchanges(seq INTEGER PRIMARY KEY AUTOINCREMENT,topic TEXT NOT NULL REFERENCES topics(id) ON DELETE CASCADE, user_id TEXT UNIQUE,assistant_id TEXT UNIQUE,memory_id TEXT,session TEXT,at INTEGER,decision TEXT,prior TEXT,input TEXT,reply TEXT);
 CREATE INDEX IF NOT EXISTS by_topic ON exchanges(topic,seq);
 CREATE INDEX IF NOT EXISTS by_memory ON exchanges(memory_id);
 CREATE TABLE IF NOT EXISTS facts(source TEXT,memory TEXT,PRIMARY KEY(source,memory));
 CREATE INDEX IF NOT EXISTS by_fact ON facts(memory);",
        )?;
        if !has_column(&db, "exchanges", "reply")? {
            db.execute("ALTER TABLE exchanges ADD COLUMN reply TEXT", [])?;
        }
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < TOPIC_SCHEMA_VERSION {
            let has_legacy: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM exchanges)",
                [],
                |r| r.get(0),
            )?;
            if has_legacy {
                // Re-queue pre-organizer non-explicit exchanges once so legacy fragmented
                // raw-sentence topics are cleanly re-grouped by the semantic organizer.
                db.execute(
                    "UPDATE exchanges SET decision='pending' WHERE decision <> 'explicit'",
                    [],
                )?;
            }
            db.pragma_update(None, "user_version", TOPIC_SCHEMA_VERSION)?;
        }
        Ok(Self {
            db: Mutex::new(db),
            epoch: AtomicU64::new(0),
        })
    }

    pub fn list(&self) -> Result<Vec<Topic>> {
        rows(&self.db.lock())
    }

    /// Only the memory page needs cross-character joins. Keep the extra read
    /// out of recall and take one snapshot while the organizer may be running.
    pub fn list_with_sources(&self) -> Result<Vec<TopicWithSources>> {
        let db = self.db.lock();
        let mut sources = HashMap::<String, Vec<TopicExchangeIds>>::new();
        let mut stmt = db.prepare(
            "SELECT topic, COALESCE(user_id,''), COALESCE(assistant_id,''), memory_id
             FROM exchanges ORDER BY seq",
        )?;
        let mut exchanges = stmt.query([])?;
        while let Some(row) = exchanges.next()? {
            sources.entry(row.get(0)?).or_default().push(TopicExchangeIds {
                input_id: row.get(1)?,
                reply_id: row.get(2)?,
                memory_id: row.get(3)?,
            });
        }
        Ok(rows(&db)?
            .into_iter()
            .map(|topic| TopicWithSources {
                exchanges: sources.remove(&topic.id).unwrap_or_default(),
                topic,
            })
            .collect())
    }

    pub fn has_pending(&self) -> bool {
        self.db
            .lock()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM exchanges WHERE decision='pending')",
                [],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
    }

    pub fn set_muted(&self, id: &str, muted: bool) -> Result<bool> {
        Ok(self.db.lock().execute(
            "UPDATE topics SET muted=?1 WHERE id=?2",
            params![muted, id],
        )? == 1)
    }

    pub fn clear(&self) -> Result<()> {
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM topics", [])?;
        tx.execute("DELETE FROM facts", [])?;
        tx.commit()?;
        self.epoch.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    pub fn record(
        &self,
        session: &str,
        user: &str,
        uid: &str,
        aid: &str,
        mid: Option<&str>,
        now: i64,
    ) -> Result<()> {
        self.record_exchange(session, user, "", uid, aid, mid, now)
    }

    pub fn record_exchange(
        &self,
        session: &str,
        user: &str,
        assistant: &str,
        uid: &str,
        aid: &str,
        mid: Option<&str>,
        now: i64,
    ) -> Result<()> {
        let user = user.trim();
        if user.is_empty() || uid.is_empty() || aid.is_empty() {
            return Ok(());
        }
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM exchanges WHERE user_id=?1)",
            [uid],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        let all = rows(&tx)?;
        let current = all
            .first()
            .filter(|t| !session.is_empty() && t.session == session && now - t.updated < 1800);
        let mute = contains(
            user,
            &[
                "以后别再提",
                "以后不要再提",
                "别再提了",
                "再也不要提",
                "永远别提",
                "never bring this up",
            ],
        );
        let allow = contains(user, &["可以再提了", "可以再聊这个", "允许你再提"]);
        let pause = contains(
            user,
            &[
                "晚点再说",
                "以后再说",
                "先不聊",
                "不想聊",
                "改天再聊",
                "先放一放",
            ],
        );
        let close = contains(
            user,
            &[
                "就这么决定",
                "已经解决",
                "搞定了",
                "聊到这",
                "不用再问",
                "结束这个话题",
            ],
        );
        let switch = contains(
            user,
            &[
                "换个话题",
                "换一个话题",
                "换话题",
                "对了，",
                "对了,",
                "说点别的",
                "聊点别的",
                "另外，",
                "另外,",
                "change the topic",
                "by the way,",
            ],
        );
        let control = mute || allow || pause || close;
        let current_or_latest = current.or_else(|| if control { all.first() } else { None });
        // Provisional grouping defaults to continuing an active same-session thread
        // rather than shattering every reply into a 1-turn topic; the semantic
        // organizer then refines boundaries and synthesizes concise titles.
        let chosen = if control {
            best(&all, user).or(current_or_latest)
        } else if switch {
            best_excluding(&all, current.map(|t| t.id.as_str()), user)
        } else if let Some(live) =
            current.filter(|t| matches!(t.status.as_str(), "active" | "waiting"))
        {
            strong_match_excluding(&all, Some(live.id.as_str()), user).or(Some(live))
        } else {
            best(&all, user)
        };
        let id = chosen
            .map(|t| t.id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let pending = contains(
            user,
            &[
                "等通知",
                "等结果",
                "等下周通知",
                "还没出结果",
                "等面试结果",
                "还没收到通知",
            ],
        );
        let status = if mute || close {
            "closed"
        } else if pause {
            "paused"
        } else if pending {
            "waiting"
        } else {
            "active"
        };
        let title = provisional_title(user);
        let stored_input = bounded_text(user, 400);
        let stored_reply = (!assistant.trim().is_empty()).then(|| bounded_text(assistant, 300));
        let prior = current_or_latest.map(|t| t.id.as_str());
        tx.execute(
            "INSERT OR IGNORE INTO topics(id,subject,status,updated,session,turns,seq) VALUES(?,?,?,?,?,0,0)",
            params![id, title, status, now, session],
        )?;
        tx.execute(
            "INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input,reply) VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![
                id,
                uid,
                aid,
                mid,
                session,
                now,
                if control { "explicit" } else { "pending" },
                prior,
                stored_input,
                stored_reply
            ],
        )?;
        let seq = tx.last_insert_rowid();
        tx.execute(
            "UPDATE topics SET status='paused' WHERE status='active' AND id<>?",
            [&id],
        )?;
        tx.execute(
            "UPDATE topics SET status=?,updated=?,session=?,turns=turns+1,seq=?,muted=CASE WHEN ? THEN 1 WHEN ? THEN 0 ELSE muted END,question=? WHERE id=?",
            params![
                status,
                now,
                session,
                seq,
                mute,
                allow,
                (status == "waiting").then_some(&title),
                id
            ],
        )?;
        tx.commit()
    }

    /// Collect the oldest batch of unorganized exchanges together with immediate
    /// preceding context and existing anchor topics for semantic classification.
    pub fn pending_batch(&self, now: i64, force: bool) -> Result<Option<OrganizationBatch>> {
        let db = self.db.lock();
        let epoch = self.epoch.load(Ordering::Acquire);
        let mut stmt = db.prepare(
            "SELECT e.seq,e.topic,t.subject,COALESCE(e.user_id,''),COALESCE(e.assistant_id,''),COALESCE(e.session,''),COALESCE(e.at,0),COALESCE(e.decision,'pending'),COALESCE(e.input,''),e.reply
             FROM exchanges e JOIN topics t ON t.id=e.topic
             WHERE e.decision='pending'
             ORDER BY e.seq ASC LIMIT ?1",
        )?;
        let pending: Vec<ExchangeRecord> = stmt
            .query_map([MAX_BATCH_EXCHANGES as i64], read_exchange)?
            .collect::<Result<Vec<_>>>()?;
        if pending.is_empty() {
            return Ok(None);
        }
        if !force && pending.len() < BATCH_IMMEDIATE_THRESHOLD {
            let newest_at = pending.last().map(|e| e.at).unwrap_or(now);
            if now - newest_at < BATCH_IDLE_SECS {
                return Ok(None);
            }
        }
        let first_seq = pending.first().unwrap().seq;
        let last_seq = pending.last().unwrap().seq;

        let mut prior_stmt = db.prepare(
            "SELECT e.seq,e.topic,t.subject,COALESCE(e.user_id,''),COALESCE(e.assistant_id,''),COALESCE(e.session,''),COALESCE(e.at,0),COALESCE(e.decision,''),COALESCE(e.input,''),e.reply
             FROM exchanges e JOIN topics t ON t.id=e.topic
             WHERE e.seq < ?1 AND e.decision <> 'pending'
             ORDER BY e.seq DESC LIMIT ?2",
        )?;
        let mut context: Vec<ExchangeRecord> = prior_stmt
            .query_map(params![first_seq, CONTEXT_EXCHANGES as i64], read_exchange)?
            .collect::<Result<Vec<_>>>()?;
        context.reverse();

        let mut mid_stmt = db.prepare(
            "SELECT e.seq,e.topic,t.subject,COALESCE(e.user_id,''),COALESCE(e.assistant_id,''),COALESCE(e.session,''),COALESCE(e.at,0),COALESCE(e.decision,''),COALESCE(e.input,''),e.reply
             FROM exchanges e JOIN topics t ON t.id=e.topic
             WHERE e.seq > ?1 AND e.seq < ?2 AND e.decision <> 'pending'
             ORDER BY e.seq ASC",
        )?;
        let interleaved: Vec<ExchangeRecord> = mid_stmt
            .query_map(params![first_seq, last_seq], read_exchange)?
            .collect::<Result<Vec<_>>>()?;
        context.extend(interleaved);

        let context_topic_ids: HashSet<String> =
            context.iter().map(|e| e.topic_id.clone()).collect();
        let mut anchor_stmt = db.prepare(
            "SELECT id,subject,status,question,updated,session,turns,muted,last_contact
             FROM topics t
             WHERE t.muted=1 OR t.last_contact>0
                OR EXISTS(SELECT 1 FROM exchanges e WHERE e.topic=t.id AND e.decision<>'pending')
             ORDER BY t.seq DESC LIMIT ?1",
        )?;
        let mut existing_topics: Vec<Topic> = anchor_stmt
            .query_map([MAX_EXISTING_TOPICS as i64], read_topic)?
            .collect::<Result<Vec<_>>>()?;
        let mut existing_ids: HashSet<String> =
            existing_topics.iter().map(|t| t.id.clone()).collect();
        for tid in context_topic_ids {
            if existing_ids.insert(tid.clone()) {
                if let Some(topic) = db
                    .query_row(
                        "SELECT id,subject,status,question,updated,session,turns,muted,last_contact FROM topics WHERE id=?1",
                        [&tid],
                        read_topic,
                    )
                    .optional()?
                {
                    existing_topics.push(topic);
                }
            }
        }

        Ok(Some(OrganizationBatch {
            epoch,
            context,
            pending,
            existing_topics,
        }))
    }

    /// Atomically commit a validated semantic organization plan for `batch.pending`.
    /// Preserves all fact links, muted flags, explicit control turns, and any
    /// exchanges that arrived concurrently while the model call was in flight.
    pub fn apply_organization(
        &self,
        batch: &OrganizationBatch,
        assignments: &[TopicAssignment],
        backfilled_texts: &HashMap<i64, (String, Option<String>)>,
    ) -> Result<bool> {
        if batch.pending.is_empty() || assignments.is_empty() {
            return Ok(false);
        }
        let expected_seqs: HashSet<i64> = batch.pending.iter().map(|e| e.seq).collect();
        let allowed_existing: HashSet<&str> =
            batch.existing_topics.iter().map(|t| t.id.as_str()).collect();
        let mut seen_seqs = HashSet::with_capacity(expected_seqs.len());
        let mut claimed_existing = HashSet::new();
        for group in assignments {
            let subject = group.subject.trim();
            if subject.is_empty()
                || subject.chars().count() > 80
                || group.exchange_seqs.is_empty()
                || !matches!(
                    group.status.as_str(),
                    "active" | "paused" | "waiting" | "closed"
                )
            {
                return Ok(false);
            }
            if let Some(eid) = group.existing_topic_id.as_deref() {
                if !allowed_existing.contains(eid) || !claimed_existing.insert(eid) {
                    return Ok(false);
                }
            }
            for &seq in &group.exchange_seqs {
                if !expected_seqs.contains(&seq) || !seen_seqs.insert(seq) {
                    return Ok(false);
                }
            }
        }
        if seen_seqs.len() != expected_seqs.len() {
            return Ok(false);
        }

        let mut db = self.db.lock();
        if self.epoch.load(Ordering::Acquire) != batch.epoch {
            return Ok(false);
        }
        let tx = db.transaction()?;

        let mut old_topic_by_seq: HashMap<i64, String> = HashMap::with_capacity(batch.pending.len());
        for ex in &batch.pending {
            let row: Option<(String, String)> = tx
                .query_row(
                    "SELECT topic, decision FROM exchanges WHERE seq=?1",
                    [ex.seq],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match row {
                Some((topic_id, decision)) if decision == "pending" => {
                    old_topic_by_seq.insert(ex.seq, topic_id);
                }
                _ => return Ok(false),
            }
        }
        let by_seq: HashMap<i64, &ExchangeRecord> =
            batch.pending.iter().map(|e| (e.seq, e)).collect();
        let max_batch_seq = batch.pending.iter().map(|e| e.seq).max().unwrap_or(0);
        let max_batch_old_topic = old_topic_by_seq.get(&max_batch_seq).cloned();

        let mut used_target_ids: HashSet<String> = assignments
            .iter()
            .filter_map(|g| g.existing_topic_id.clone())
            .collect();
        let mut last_batch_seq_target: Option<String> = None;

        for group in assignments {
            let target_id = if let Some(eid) = &group.existing_topic_id {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM topics WHERE id=?1)",
                    [eid],
                    |r| r.get(0),
                )?;
                if !exists {
                    return Ok(false);
                }
                eid.clone()
            } else {
                let first_seq = *group.exchange_seqs.iter().min().unwrap();
                let candidate = old_topic_by_seq.get(&first_seq).cloned();
                let can_reuse = match candidate.as_deref() {
                    Some(cid) if !used_target_ids.contains(cid) => {
                        let anchored: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM topics WHERE id=?1 AND (muted=1 OR last_contact>0))
                             OR EXISTS(SELECT 1 FROM exchanges WHERE topic=?1 AND decision<>'pending')",
                            [cid],
                            |r| r.get(0),
                        )?;
                        !anchored
                    }
                    _ => false,
                };
                let chosen = if can_reuse {
                    candidate.unwrap()
                } else {
                    uuid::Uuid::new_v4().to_string()
                };
                used_target_ids.insert(chosen.clone());
                chosen
            };

            if group.exchange_seqs.contains(&max_batch_seq) {
                last_batch_seq_target = Some(target_id.clone());
            }

            let group_max_seq = *group.exchange_seqs.iter().max().unwrap();
            let newest = by_seq[&group_max_seq];
            let subject = group.subject.trim();
            let question = if matches!(group.status.as_str(), "closed" | "paused") {
                None
            } else {
                group
                    .open_question
                    .as_deref()
                    .map(str::trim)
                    .filter(|q| !q.is_empty())
            };
            let status = if group.status == "waiting" && question.is_none() {
                "active"
            } else {
                group.status.as_str()
            };

            tx.execute(
                "INSERT OR IGNORE INTO topics(id,subject,status,question,updated,session,turns,muted,last_contact,seq)
                 VALUES(?1,?2,?3,?4,?5,?6,0,0,0,?7)",
                params![
                    target_id,
                    subject,
                    status,
                    question,
                    newest.at,
                    newest.session,
                    group_max_seq
                ],
            )?;

            for &seq in &group.exchange_seqs {
                if let Some((full_input, full_reply)) = backfilled_texts.get(&seq) {
                    tx.execute(
                        "UPDATE exchanges SET topic=?1, decision='organized',
                         input=CASE WHEN length(COALESCE(input,'')) < length(?2) THEN ?2 ELSE input END,
                         reply=COALESCE(reply, ?3)
                         WHERE seq=?4",
                        params![target_id, full_input, full_reply, seq],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE exchanges SET topic=?1, decision='organized' WHERE seq=?2",
                        params![target_id, seq],
                    )?;
                }
            }

            let has_newer_explicit: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM exchanges WHERE topic=?1 AND seq>?2 AND decision='explicit')",
                params![target_id, group_max_seq],
                |r| r.get(0),
            )?;
            let is_muted: bool = tx.query_row(
                "SELECT muted FROM topics WHERE id=?1",
                [&target_id],
                |r| r.get(0),
            )?;
            if has_newer_explicit || is_muted {
                tx.execute(
                    "UPDATE topics SET subject=?1 WHERE id=?2",
                    params![subject, target_id],
                )?;
            } else {
                tx.execute(
                    "UPDATE topics SET subject=?1, status=?2, question=?3 WHERE id=?4",
                    params![subject, status, question, target_id],
                )?;
            }
        }

        // If new pending turns arrived while the LLM was running and were provisionally
        // attached to the previous topic of `max_batch_seq`, move them along to its new
        // resolved topic so the next batch sees clean continuity.
        if let (Some(old_tid), Some(new_tid)) = (max_batch_old_topic, last_batch_seq_target) {
            if old_tid != new_tid {
                let old_has_settled: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM exchanges WHERE topic=?1 AND decision<>'pending')",
                    [&old_tid],
                    |r| r.get(0),
                )?;
                if !old_has_settled {
                    tx.execute(
                        "UPDATE exchanges SET topic=?1 WHERE topic=?2 AND seq>?3 AND decision='pending'",
                        params![new_tid, old_tid, max_batch_seq],
                    )?;
                }
            }
        }

        tx.execute(
            "DELETE FROM topics WHERE NOT EXISTS (SELECT 1 FROM exchanges WHERE exchanges.topic = topics.id)",
            [],
        )?;
        tx.execute(
            "UPDATE topics
             SET turns = (SELECT COUNT(*) FROM exchanges WHERE topic = topics.id),
                 seq = COALESCE((SELECT MAX(seq) FROM exchanges WHERE topic = topics.id), seq),
                 updated = COALESCE((SELECT MAX(at) FROM exchanges WHERE topic = topics.id), updated),
                 session = COALESCE((SELECT session FROM exchanges WHERE topic = topics.id ORDER BY seq DESC LIMIT 1), session)",
            [],
        )?;
        if let Some(newest_id) = tx
            .query_row("SELECT id FROM topics ORDER BY seq DESC LIMIT 1", [], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        {
            tx.execute(
                "UPDATE topics SET status='paused' WHERE status='active' AND id<>?1",
                [&newest_id],
            )?;
        }

        tx.commit()?;
        Ok(true)
    }

    // Only validated assessments for the newest completed exchange may revise its grouping.
    pub fn assess(&self, session: &str, user: &str, a: &TopicAssessment) -> Result<()> {
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        let all = rows(&tx)?;
        let Some(top) = all.first().filter(|t| t.session == session) else {
            return Ok(());
        };
        let (seq, prior, decision, original): (i64, Option<String>, String, String) = tx
            .query_row(
                "SELECT seq,prior,decision,input FROM exchanges ORDER BY seq DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        let original_prefix: String = original.chars().take(60).collect();
        if decision != "pending" || !user.starts_with(&original_prefix) {
            return Ok(());
        }
        let alternatives: Vec<_> = all
            .iter()
            .filter(|t| t.id != top.id || t.turns > 1)
            .cloned()
            .collect();
        let target = match a.relation {
            TopicRelation::Switch => best(
                &alternatives
                    .iter()
                    .filter(|t| Some(&t.id) != prior.as_ref())
                    .cloned()
                    .collect::<Vec<_>>(),
                &a.subject,
            )
            .map(|t| t.id.clone()),
            _ => prior
                .clone()
                .or_else(|| best(&alternatives, &a.subject).map(|t| t.id.clone())),
        };
        let id = target.unwrap_or_else(|| {
            if a.relation == TopicRelation::Switch && top.turns > 1 {
                uuid::Uuid::new_v4().to_string()
            } else {
                top.id.clone()
            }
        });
        let question = a.open_question.as_deref().or_else(|| {
            (top.status == "waiting" && a.relation == TopicRelation::Continue)
                .then_some(top.question.as_deref())
                .flatten()
        });
        let status = match a.relation {
            TopicRelation::Close => "closed",
            TopicRelation::Pause => "paused",
            _ if question.is_some() => "waiting",
            _ => "active",
        };
        tx.execute(
            "INSERT OR IGNORE INTO topics(id,subject,status,updated,session,turns,seq) VALUES(?,?,?,?,?,0,0)",
            params![id, a.subject, status, top.updated, session],
        )?;
        tx.execute(
            "UPDATE exchanges SET topic=?,decision=? WHERE seq=?",
            params![id, status, seq],
        )?;
        if id != top.id {
            tx.execute(
                "DELETE FROM topics WHERE id=?1 AND NOT EXISTS (SELECT 1 FROM exchanges WHERE topic=?1)",
                [&top.id],
            )?;
            tx.execute(
                "UPDATE topics SET turns=(SELECT COUNT(*) FROM exchanges WHERE topic=?1),status='paused',seq=COALESCE((SELECT MAX(seq) FROM exchanges WHERE topic=?1),seq),updated=COALESCE((SELECT MAX(at) FROM exchanges WHERE topic=?1),updated),session=COALESCE((SELECT session FROM exchanges WHERE topic=?1 ORDER BY seq DESC LIMIT 1),session) WHERE id=?1",
                [&top.id],
            )?;
        }
        tx.execute(
            "UPDATE topics SET subject=?,status=?,question=?,updated=?,session=?,seq=?,turns=(SELECT COUNT(*) FROM exchanges WHERE topic=?) WHERE id=?",
            params![a.subject, status, question, top.updated, session, seq, id, id],
        )?;
        tx.commit()
    }

    pub fn link(&self, source: &str, memory: &str) -> Result<()> {
        self.db.lock().execute(
            "INSERT OR IGNORE INTO facts VALUES(?,?)",
            params![source, memory],
        )?;
        Ok(())
    }

    pub fn memory_ids(&self, id: &str) -> Result<Vec<String>> {
        let db = self.db.lock();
        let mut stmt = db.prepare(
            "SELECT mid FROM (SELECT seq,memory_id mid FROM exchanges WHERE topic=?1 AND memory_id IS NOT NULL UNION ALL SELECT e.seq,f.memory FROM exchanges e JOIN facts f ON f.source IN(e.user_id,e.assistant_id,e.memory_id) WHERE e.topic=?1) GROUP BY mid ORDER BY MAX(seq) DESC",
        )?;
        let ids = stmt.query_map([id], |r| r.get(0))?;
        ids.collect()
    }

    pub fn recall(&self, input: &str) -> Option<Topic> {
        let all = self.list().ok()?;
        best(&all, input).filter(|t| !t.muted).cloned()
    }

    /// Stronger evidence than a single incidental hit: two distinct retrieved
    /// memories must point to the same thread, with no tie for first place.
    pub fn from_evidence(&self, ids: &[&str]) -> Option<Topic> {
        if ids.len() < 2 {
            return None;
        }
        let db = self.db.lock();
        let mut stmt = db
            .prepare(
                "SELECT topic FROM exchanges WHERE memory_id=?1
            UNION SELECT e.topic FROM facts f JOIN exchanges e
            ON f.source IN(e.user_id,e.assistant_id,e.memory_id) WHERE f.memory=?1",
            )
            .ok()?;
        let mut scores = std::collections::HashMap::<String, usize>::new();
        for id in ids.iter().take(8).collect::<std::collections::HashSet<_>>() {
            for topic in stmt.query_map([id], |r| r.get::<_, String>(0)).ok()? {
                *scores.entry(topic.ok()?).or_default() += 1;
            }
        }
        let (id, count) = scores.iter().max_by_key(|(_, n)| **n)?;
        if *count < 2 || scores.values().filter(|n| *n == count).count() > 1 {
            return None;
        }
        rows(&db)
            .ok()?
            .into_iter()
            .find(|t| !t.muted && &t.id == id)
    }

    pub fn due(&self, now: i64) -> Option<Topic> {
        self.db
            .lock()
            .query_row(
                "SELECT id,subject,status,question,updated,session,turns,muted,last_contact FROM topics
 WHERE muted=0 AND status='waiting' AND question IS NOT NULL AND updated<=? AND last_contact<updated
 ORDER BY seq DESC LIMIT 1",
                [now - FOLLOW_UP_DELAY],
                read_topic,
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn blocked(&self, text: &str, now: i64) -> bool {
        let Ok(all) = self.list() else { return true };
        if !all.iter().any(|t| t.restricted(now)) {
            return false;
        }
        let words = terms(text);
        all.iter().filter(|t| t.restricted(now)).any(|t| {
            let keys = terms(&t.subject);
            let min_hits = if t.muted || keys.len() <= 1 { 1 } else { 2 };
            text.contains(&t.subject)
                || keys.iter().filter(|s| words.contains(s)).count() >= min_hits
        })
    }

    pub fn delivered(&self, text: &str, event: Option<&str>, now: i64) -> Result<()> {
        let db = self.db.lock();
        let all = rows(&db)?;
        let target = match event {
            Some(id) => all.iter().find(|t| t.event_id() == id),
            None => best(&all, text),
        };
        if let Some(t) = target.filter(|t| t.due(now)) {
            db.execute(
                "UPDATE topics SET last_contact=? WHERE id=?",
                params![now, t.id],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn db() -> TopicManager {
        TopicManager::open(std::path::Path::new(":memory:")).unwrap()
    }
    fn turn(db: &TopicManager, s: &str, u: &str, n: i64) {
        db.record(
            s,
            u,
            &format!("u{n}"),
            &format!("a{n}"),
            Some(&format!("m{n}")),
            n,
        )
        .unwrap()
    }
    fn assess(db: &TopicManager, u: &str, subject: &str, relation: TopicRelation, q: Option<&str>) {
        db.assess(
            "s",
            u,
            &TopicAssessment {
                turn_id: "t".into(),
                subject: subject.into(),
                relation,
                confidence: 1.,
                evidence: u.into(),
                open_question: q.map(String::from),
            },
        )
        .unwrap()
    }
    #[test]
    fn semantic_recall_requires_distinct_evidence_and_no_tie() {
        let d = db();
        turn(&d, "s", "面试", 1);
        d.link("u1", "offer").unwrap();
        turn(&d, "next", "显卡升级", 2);
        d.link("m2", "reply").unwrap();
        assert!(d.from_evidence(&["m1", "m1"]).is_none());
        assert!(d.from_evidence(&["m1", "offer", "m2", "reply"]).is_none());
        assert_eq!(
            d.from_evidence(&["m1", "offer", "m2"]).unwrap().subject,
            "面试"
        );
        assert_eq!(
            d.from_evidence(&["m2", "reply"]).unwrap().subject,
            "显卡升级"
        );
        let id = d.list().unwrap()[0].id.clone();
        assert!(d.set_muted(&id, true).unwrap());
        assert!(d.from_evidence(&["m2", "reply"]).is_none());
        assert!(d.set_muted(&id, false).unwrap());
        assert!(d.from_evidence(&["m2", "reply"]).is_some());
    }
    #[test]
    fn persists_and_groups_by_both_utterances_across_sessions() {
        let file = std::env::temp_dir().join(format!("{}.db", uuid::Uuid::new_v4()));
        let d = TopicManager::open(&file).unwrap();
        turn(&d, "s", "周五面试", 1);
        turn(&d, "s", "周五面试", 1);
        let id = d.list().unwrap()[0].id.clone();
        turn(&d, "s", "对了，显卡升级", 2);
        assess(
            &d,
            "对了，显卡升级",
            "显卡升级",
            TopicRelation::Switch,
            None,
        );
        drop(d);
        let d = TopicManager::open(&file).unwrap();
        turn(&d, "next", "面试通过了", 3);
        d.link("u1", "fact").unwrap();
        d.link("a3", "reply").unwrap();
        d.link("a2", "other").unwrap();
        let all = d.list().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, id);
        assert_eq!(all[0].turns, 2);
        let page = d.list_with_sources().unwrap();
        assert_eq!(page[0].topic.id, id);
        let data = serde_json::to_value(&page).unwrap();
        assert_eq!(data[0]["id"], id);
        assert_eq!(data[0]["exchanges"], serde_json::json!([
            {"input_id":"u1", "reply_id":"a1", "memory_id":"m1"},
            {"input_id":"u3", "reply_id":"a3", "memory_id":"m3"},
        ]));
        assert_eq!(data[1]["exchanges"][0]["input_id"], "u2");
        let ids = d.memory_ids(&id).unwrap();
        assert_eq!(ids.len(), 4);
        for id in ["fact", "reply", "m1", "m3"] {
            assert!(ids.iter().any(|x| x == id))
        }
        d.clear().unwrap();
        assert!(d.list().unwrap().is_empty());
        assert!(d.memory_ids(&id).unwrap().is_empty());
        drop(d);
        std::fs::remove_file(file).unwrap();
    }
    #[test]
    fn follow_up_is_once_only_after_delivery_and_never_after_mute() {
        let d = db();
        turn(&d, "s", "面试结果还没出来", 10);
        assess(
            &d,
            "面试结果还没出来",
            "面试",
            TopicRelation::Continue,
            Some("面试结果还没出来"),
        );
        let now = 10 + FOLLOW_UP_DELAY;
        assert!(d.due(now - 1).is_none());
        assert!(d.due(now).is_some());
        assert!(!d.blocked("面试怎么样了", now));
        let receipt = d.due(now).unwrap().event_id();
        d.delivered("后来顺利吗？", Some(&receipt), now).unwrap();
        assert!(d.due(now + 1).is_none());
        assert!(d.blocked("面试怎么样了", now + 1));
        turn(&d, "s", "以后别再提了", 11);
        assert!(d.list().unwrap()[0].muted);
        turn(&d, "next", "面试", now + 2);
        assert!(d.blocked("面试顺利吗", now + 3));
        assert!(!d.blocked("晚餐吃什么", now + 3));
        turn(&d, "next", "可以再提了", now + 4);
        assert!(!d.blocked("面试顺利吗", now + 5))
    }
    #[test]
    fn stale_review_cannot_move_a_new_turn_and_explicit_pause_wins() {
        let d = db();
        turn(&d, "s", "显卡升级", 1);
        turn(&d, "s", "对了，养猫计划", 2);
        assess(&d, "显卡升级", "错误话题", TopicRelation::Close, None);
        assert_eq!(d.list().unwrap()[0].subject, "对了，养猫计划");
        turn(&d, "s", "晚点再说", 3);
        assess(&d, "晚点再说", "错误话题", TopicRelation::Continue, None);
        assert_eq!(d.list().unwrap()[0].status, "paused");
        assert!(d.due(999999).is_none());
    }
    #[test]
    fn semantic_reassignment_keeps_links_and_closes() {
        let d = db();
        turn(&d, "s", "显卡升级", 1);
        turn(&d, "s", "预算只有三千块钱", 2);
        assess(
            &d,
            "预算只有三千块钱",
            "显卡升级",
            TopicRelation::Continue,
            None,
        );
        let all = d.list().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(d.memory_ids(&all[0].id).unwrap().len(), 2);
        turn(&d, "s", "我决定不买了", 3);
        assess(&d, "我决定不买了", "显卡升级", TopicRelation::Close, None);
        assert_eq!(d.list().unwrap()[0].status, "closed");
        assert!(d.blocked("显卡升级了吗", 100));
    }
    #[test]
    fn continuous_same_session_turns_stay_together_provisionally_and_batch_resegments() {
        let d = db();
        d.record_exchange("s1", "merry Christmas", "圣诞快乐！", "u1", "a1", Some("m1"), 100)
            .unwrap();
        d.record_exchange(
            "s1",
            "今天不仅是圣诞节，也是我们第一次相遇的日子哦",
            "第一次相遇真好！",
            "u2",
            "a2",
            Some("m2"),
            120,
        )
        .unwrap();
        d.record_exchange(
            "s1",
            "那我们先互相了解一下吧",
            "好呀，你叫什么名字？",
            "u3",
            "a3",
            Some("m3"),
            150,
        )
        .unwrap();
        d.record_exchange(
            "s1",
            "我是AlenTinn，叫我Alen吧",
            "Alen你好呀！",
            "u4",
            "a4",
            Some("m4"),
            180,
        )
        .unwrap();
        d.record_exchange(
            "s1",
            "帮我换张好看的壁纸吧",
            "好的，帮你换了一张海边风景壁纸。",
            "u5",
            "a5",
            Some("m5"),
            240,
        )
        .unwrap();
        d.record_exchange(
            "s1",
            "已经变了呀，你看不到吗",
            "哇看到了，从光影看风很大呢。",
            "u6",
            "a6",
            Some("m6"),
            300,
        )
        .unwrap();
        d.record_exchange(
            "s1",
            "你能从光影看出风很大是什么逻辑",
            "哈哈我瞎猜的，画面里的云和草被吹斜了。",
            "u7",
            "a7",
            Some("m7"),
            420,
        )
        .unwrap();
        d.record_exchange(
            "s1",
            "好想真的到这个地方去看看啊",
            "有机会一定要去海边吹吹风。",
            "u8",
            "a8",
            Some("m8"),
            660,
        )
        .unwrap();
        d.record_exchange(
            "s1",
            "g盘的projects目录下有一个animeshelf的项目，他是我之前做的一个追番目录",
            "听起来很实用的追番工具！",
            "u9",
            "a9",
            Some("m9"),
            780,
        )
        .unwrap();
        d.link("u4", "fact_name").unwrap();
        d.link("u5", "fact_wallpaper").unwrap();
        d.link("u9", "fact_animeshelf").unwrap();

        // Provisionally stays as 1 thread instead of shattering into 9 fragmented topics.
        assert_eq!(d.list().unwrap().len(), 1);
        assert_eq!(d.list().unwrap()[0].turns, 9);

        let batch = d.pending_batch(785, false).unwrap().unwrap();
        assert_eq!(batch.pending.len(), 9);
        assert!(batch.existing_topics.is_empty());

        let seqs: Vec<i64> = batch.pending.iter().map(|e| e.seq).collect();
        let applied = d
            .apply_organization(
                &batch,
                &[
                    TopicAssignment {
                        existing_topic_id: None,
                        subject: "圣诞节初次见面与自我介绍".into(),
                        status: "closed".into(),
                        open_question: None,
                        exchange_seqs: seqs[0..4].to_vec(),
                    },
                    TopicAssignment {
                        existing_topic_id: None,
                        subject: "换壁纸".into(),
                        status: "paused".into(),
                        open_question: None,
                        exchange_seqs: seqs[4..8].to_vec(),
                    },
                    TopicAssignment {
                        existing_topic_id: None,
                        subject: "AnimeShelf 追番项目".into(),
                        status: "active".into(),
                        open_question: None,
                        exchange_seqs: seqs[8..9].to_vec(),
                    },
                ],
                &HashMap::new(),
            )
            .unwrap();
        assert!(applied);
        assert!(!d.has_pending());

        let all = d.list().unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].subject, "AnimeShelf 追番项目");
        assert_eq!(all[0].turns, 1);
        assert_eq!(all[0].status, "active");
        assert_eq!(all[1].subject, "换壁纸");
        assert_eq!(all[1].turns, 4);
        assert_eq!(all[1].status, "paused");
        assert_eq!(all[2].subject, "圣诞节初次见面与自我介绍");
        assert_eq!(all[2].turns, 4);
        assert_eq!(all[2].status, "closed");

        // Fact links move automatically with their immutable exchange IDs.
        assert!(d.memory_ids(&all[0].id).unwrap().contains(&"fact_animeshelf".into()));
        assert!(d.memory_ids(&all[1].id).unwrap().contains(&"fact_wallpaper".into()));
        assert!(d.memory_ids(&all[2].id).unwrap().contains(&"fact_name".into()));
    }

    #[test]
    fn legacy_database_migration_requeues_fragmented_topics_without_losing_controls() {
        let file = std::env::temp_dir().join(format!("legacy-topics-{}.db", uuid::Uuid::new_v4()));
        {
            // Simulate a pre-upgrade topics.db (user_version=0, no reply column, fragmented topics).
            let raw = Connection::open(&file).unwrap();
            raw.execute_batch(
                "CREATE TABLE topics(id TEXT PRIMARY KEY,subject TEXT NOT NULL,status TEXT NOT NULL,question TEXT,updated INTEGER NOT NULL,session TEXT NOT NULL,turns INTEGER NOT NULL,muted INTEGER NOT NULL DEFAULT 0,last_contact INTEGER NOT NULL DEFAULT 0,seq INTEGER NOT NULL);
                 CREATE TABLE exchanges(seq INTEGER PRIMARY KEY AUTOINCREMENT,topic TEXT NOT NULL,user_id TEXT UNIQUE,assistant_id TEXT UNIQUE,memory_id TEXT,session TEXT,at INTEGER,decision TEXT,prior TEXT,input TEXT);
                 CREATE TABLE facts(source TEXT,memory TEXT,PRIMARY KEY(source,memory));
                 INSERT INTO topics VALUES('t1','merry Christmas','paused',NULL,100,'s1',1,0,0,1);
                 INSERT INTO topics VALUES('t2','帮我换张好看的壁纸吧','active',NULL,200,'s1',1,0,0,2);
                 INSERT INTO topics VALUES('t3','以后别再提','closed',NULL,300,'s1',1,1,0,3);
                 INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input) VALUES('t1','u1','a1','m1','s1',100,'active',NULL,'merry Christmas');
                 INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input) VALUES('t2','u2','a2','m2','s1',200,'pending','t1','帮我换张好看的壁纸吧');
                 INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input) VALUES('t3','u3','a3','m3','s1',300,'explicit','t2','以后别再提');",
            )
            .unwrap();
        }
        let d = TopicManager::open(&file).unwrap();
        assert!(d.has_pending());
        let batch = d.pending_batch(1000, true).unwrap().unwrap();
        // Both legacy non-explicit turns are queued; explicit muted turn stays anchored.
        assert_eq!(batch.pending.len(), 2);
        assert_eq!(batch.existing_topics.len(), 1);
        assert_eq!(batch.existing_topics[0].id, "t3");
        assert!(batch.existing_topics[0].muted);
        drop(d);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn clear_invalidates_inflight_organization_and_concurrent_new_turn_survives() {
        let d = db();
        d.record_exchange("s1", "帮我换张好看的壁纸吧", "换好了", "u1", "a1", None, 100)
            .unwrap();
        d.record_exchange("s1", "已经变了呀，你看不到吗", "看到了", "u2", "a2", None, 120)
            .unwrap();
        let batch = d.pending_batch(200, true).unwrap().unwrap();
        // A third turn arrives while the LLM is organizing turns 1..2.
        d.record_exchange("s1", "风好大啊", "确实", "u3", "a3", None, 150)
            .unwrap();
        let applied = d
            .apply_organization(
                &batch,
                &[TopicAssignment {
                    existing_topic_id: None,
                    subject: "换壁纸".into(),
                    status: "active".into(),
                    open_question: None,
                    exchange_seqs: batch.pending.iter().map(|e| e.seq).collect(),
                }],
                &HashMap::new(),
            )
            .unwrap();
        assert!(applied);
        // Turn 3 remains pending for the next batch and stays in the same topic.
        assert!(d.has_pending());
        let all = d.list().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].subject, "换壁纸");
        assert_eq!(all[0].turns, 3);

        // Now verify clear() rejects an in-flight batch.
        let batch2 = d.pending_batch(300, true).unwrap().unwrap();
        d.clear().unwrap();
        let rejected = d
            .apply_organization(
                &batch2,
                &[TopicAssignment {
                    existing_topic_id: None,
                    subject: "已清空".into(),
                    status: "active".into(),
                    open_question: None,
                    exchange_seqs: batch2.pending.iter().map(|e| e.seq).collect(),
                }],
                &HashMap::new(),
            )
            .unwrap();
        assert!(!rejected);
        assert!(d.list().unwrap().is_empty());
    }
}
