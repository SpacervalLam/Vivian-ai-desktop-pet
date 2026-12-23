//! Per-character topic index. Dialogue and facts remain in their canonical stores.
//! Joins use immutable utterance IDs, never the session's first-message title.
use super::tokenize::tokenize;
use crate::world::topic_window::{TopicAssessment, TopicRelation};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension, Result};

const FOLLOW_UP_DELAY: i64 = 24 * 3600;
pub struct TopicManager(Mutex<Connection>);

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
        self.muted
            || matches!(self.status.as_str(), "closed" | "paused")
            || (self.status == "waiting" && !self.due(now))
    }
}
fn contains(text: &str, cues: &[&str]) -> bool {
    cues.iter().any(|s| text.contains(s))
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
                    | "什么"
                    | "今天"
                    | "昨天"
                    | "明天"
                    | "最近"
                    | "之前"
                    | "以后"
                    | "再说"
                    | "继续"
                    | "已经"
                    | "还是"
                    | "现在"
                    | "可以"
                    | "结果"
                    | "怎么"
                    | "怎么样"
                    | "想要"
                    | "不要"
                    | "一下"
                    | "上次"
                    | "事情"
                    | "问题"
                    | "话题"
                    | "喜欢"
                    | "the"
                    | "and"
                    | "that"
                    | "you"
                    | "this"
                    | "my"
                    | "is"
                    | "to"
                    | "it"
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
fn rows(db: &Connection) -> Result<Vec<Topic>> {
    let mut stmt=db.prepare("SELECT id,subject,status,question,updated,session,turns,muted,last_contact FROM topics ORDER BY seq DESC")?;
    let iter = stmt.query_map([], read_topic)?;
    iter.collect()
}
impl TopicManager {
    pub fn open(path: &std::path::Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA foreign_keys=ON;
 CREATE TABLE IF NOT EXISTS topics(id TEXT PRIMARY KEY,subject TEXT NOT NULL,status TEXT NOT NULL,question TEXT,updated INTEGER NOT NULL,session TEXT NOT NULL,turns INTEGER NOT NULL,muted INTEGER NOT NULL DEFAULT 0,last_contact INTEGER NOT NULL DEFAULT 0,seq INTEGER NOT NULL);
 CREATE INDEX IF NOT EXISTS by_state ON topics(status,muted,seq);
 CREATE TABLE IF NOT EXISTS exchanges(seq INTEGER PRIMARY KEY AUTOINCREMENT,topic TEXT NOT NULL REFERENCES topics(id) ON DELETE CASCADE, user_id TEXT UNIQUE,assistant_id TEXT UNIQUE,memory_id TEXT,session TEXT,at INTEGER,decision TEXT,prior TEXT,input TEXT);
 CREATE INDEX IF NOT EXISTS by_topic ON exchanges(topic,seq);
 CREATE INDEX IF NOT EXISTS by_memory ON exchanges(memory_id);
 CREATE TABLE IF NOT EXISTS facts(source TEXT,memory TEXT,PRIMARY KEY(source,memory));
 CREATE INDEX IF NOT EXISTS by_fact ON facts(memory);")?;
        Ok(Self(Mutex::new(db)))
    }
    pub fn list(&self) -> Result<Vec<Topic>> {
        rows(&self.0.lock())
    }
    pub fn set_muted(&self, id: &str, muted: bool) -> Result<bool> {
        Ok(self
            .0
            .lock()
            .execute("UPDATE topics SET muted=?1 WHERE id=?2", params![muted, id])?
            == 1)
    }
    pub fn clear(&self) -> Result<()> {
        let mut db = self.0.lock();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM topics", [])?;
        tx.execute("DELETE FROM facts", [])?;
        tx.commit()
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
        let user = user.trim();
        if user.is_empty() || uid.is_empty() || aid.is_empty() {
            return Ok(());
        }
        let mut db = self.0.lock();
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
        let switch = contains(user, &["换个话题", "换一个话题", "对了，", "说点别的"]);
        let control = mute || allow || pause || close;
        let follow = contains(
            user,
            &[
                "那你",
                "然后呢",
                "接着说",
                "继续说",
                "那个",
                "这件事",
                "怎么办",
                "后来呢",
            ],
        );
        let matched = best(&all, user);
        // Short replies and explicit controls belong to the most recent thread even
        // when the user has just returned in a different scheduling session.
        let current = current.or_else(|| if control { all.first() } else { None });
        let chosen = matched.or_else(|| {
            current.filter(|t| {
                control
                    || (!switch
                        && matches!(t.status.as_str(), "active" | "waiting")
                        && (follow || user.chars().count() < 6))
            })
        });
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
        let title: String = user.chars().take(60).collect();
        let prior = current.map(|t| t.id.as_str());
        tx.execute("INSERT OR IGNORE INTO topics(id,subject,status,updated,session,turns,seq) VALUES(?,?,?,?,?,0,0)",params![id,title,status,now,session])?;
        tx.execute("INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input) VALUES(?,?,?,?,?,?,?,?,?)",params![id,uid,aid,mid,session,now,if control{"explicit"}else{"pending"},prior,user.chars().take(60).collect::<String>()])?;
        let seq = tx.last_insert_rowid();
        tx.execute(
            "UPDATE topics SET status='paused' WHERE status='active' AND id<>?",
            [&id],
        )?;
        tx.execute("UPDATE topics SET status=?,updated=?,session=?,turns=turns+1,seq=?,muted=CASE WHEN ? THEN 1 WHEN ? THEN 0 ELSE muted END,question=? WHERE id=?",params![status,now,session,seq,mute,allow,(status=="waiting").then_some(&title),id])?;
        tx.commit()
    }
    // Only validated assessments for the newest completed exchange may revise its grouping.
    pub fn assess(&self, session: &str, user: &str, a: &TopicAssessment) -> Result<()> {
        let mut db = self.0.lock();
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
        if decision != "pending" || !user.starts_with(&original) {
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
        tx.execute("INSERT OR IGNORE INTO topics(id,subject,status,updated,session,turns,seq) VALUES(?,?,?,?,?,0,0)",params![id,a.subject,status,top.updated,session])?;
        tx.execute(
            "UPDATE exchanges SET topic=?,decision=? WHERE seq=?",
            params![id, status, seq],
        )?;
        if id != top.id {
            tx.execute("DELETE FROM topics WHERE id=? AND turns=1", [&top.id])?;
            tx.execute("UPDATE topics SET turns=turns-1,status='paused',seq=(SELECT MAX(seq) FROM exchanges WHERE topic=?1),updated=(SELECT MAX(at) FROM exchanges WHERE topic=?1),session=(SELECT session FROM exchanges WHERE topic=?1 ORDER BY seq DESC LIMIT 1) WHERE id=?1",[&top.id])?;
        }
        tx.execute("UPDATE topics SET subject=?,status=?,question=?,updated=?,session=?,seq=?,turns=turns+? WHERE id=?",params![a.subject,status,question,top.updated,session,seq,i64::from(id!=top.id),id])?;
        tx.commit()
    }

    pub fn link(&self, source: &str, memory: &str) -> Result<()> {
        self.0.lock().execute(
            "INSERT OR IGNORE INTO facts VALUES(?,?)",
            params![source, memory],
        )?;
        Ok(())
    }
    pub fn memory_ids(&self, id: &str) -> Result<Vec<String>> {
        let db = self.0.lock();
        let mut stmt=db.prepare("SELECT mid FROM (SELECT seq,memory_id mid FROM exchanges WHERE topic=?1 AND memory_id IS NOT NULL UNION ALL SELECT e.seq,f.memory FROM exchanges e JOIN facts f ON f.source IN(e.user_id,e.assistant_id,e.memory_id) WHERE e.topic=?1) GROUP BY mid ORDER BY MAX(seq) DESC")?;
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
        let db = self.0.lock();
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
        self.0.lock().query_row("SELECT id,subject,status,question,updated,session,turns,muted,last_contact FROM topics
 WHERE muted=0 AND status='waiting' AND question IS NOT NULL AND updated<=? AND last_contact<updated
 ORDER BY seq DESC LIMIT 1",[now-FOLLOW_UP_DELAY],read_topic).optional().ok().flatten()
    }
    pub fn blocked(&self, text: &str, now: i64) -> bool {
        let Ok(all) = self.list() else { return true };
        if !all.iter().any(|t| t.restricted(now)) {
            return false;
        }
        let words = terms(text);
        all.iter().filter(|t| t.restricted(now)).any(|t| {
            let keys = terms(&t.subject);
            text.contains(&t.subject)
                || keys.iter().filter(|s| words.contains(s)).count()
                    >= if keys.len() > 3 && !t.muted { 2 } else { 1 }
        })
    }
    pub fn delivered(&self, text: &str, event: Option<&str>, now: i64) -> Result<()> {
        let db = self.0.lock();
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
}
