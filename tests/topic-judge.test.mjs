// Exercise the production topic buffer, window, persistent index and semantic organizer without model calls.
import { mkdir, writeFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import path from 'node:path';
const root = process.cwd();
const dir = path.join(root, 'tmp', 'topic-judge-tests');
await mkdir(path.join(dir, 'src'), { recursive: true });
await writeFile(path.join(dir, 'Cargo.toml'), `[package]
name="vivian-topic-judge-tests"
version="0.1.0"
edition="2021"
[dependencies]
parking_lot="0.12"
serde={version="1",features=["derive"]}
rusqlite={version="0.32",features=["bundled"]}
uuid={version="1",features=["v4"]}
jieba-rs="0.7"
once_cell="1"
serde_json="1"
chrono="0.4"
tracing="0.1"
tokio={version="1",features=["macros","rt-multi-thread","time","sync"]}
`);
await writeFile(path.join(dir, 'src/lib.rs'), `#![allow(dead_code)]
pub mod messages { #[derive(Default)] pub struct MessageMeta {pub kind:Option<String>,pub is_memory_disabled:bool} }
pub mod types {pub mod response {
    pub struct ChatMessage {pub role:String,pub content:String,pub tool_calls:Option<()>,pub meta:Option<crate::messages::MessageMeta>}
    impl ChatMessage {
        pub fn user(t:impl Into<String>)->Self{Self::make("user",t)}
        pub fn assistant(t:impl Into<String>)->Self{Self::make("assistant",t)}
        pub fn system(t:impl Into<String>)->Self{Self::make("system",t)}
        pub fn tool_result(t:impl Into<String>,_:&str)->Self{Self::make("tool",t)}
        fn make(r:&str,t:impl Into<String>)->Self{Self{role:r.into(),content:t.into(),tool_calls:None,meta:None}}
    }
}}
pub mod dialogue {
    use parking_lot::RwLock;
    #[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
    pub struct HistoryEntry {
        pub id: String,
        pub role: String,
        pub content: String,
        pub timestamp: f64,
        pub session_id: Option<String>,
        pub metadata: serde_json::Value,
    }
    #[derive(Default)]
    pub struct DialogueManager {
        pub entries: RwLock<Vec<HistoryEntry>>,
    }
    impl DialogueManager {
        pub fn new(entries: Vec<HistoryEntry>) -> Self {
            Self { entries: RwLock::new(entries) }
        }
        pub fn get_all_history(&self) -> Result<Vec<HistoryEntry>, String> {
            Ok(self.entries.read().clone())
        }
    }
}
pub mod providers {
    use parking_lot::Mutex;
    use std::collections::VecDeque;
    pub mod base {
        pub struct LLMRequest {
            pub task: String,
            pub messages: Vec<crate::types::response::ChatMessage>,
        }
        impl LLMRequest {
            pub fn new(task: &str, messages: Vec<crate::types::response::ChatMessage>) -> Self {
                Self { task: task.into(), messages }
            }
            pub fn without_framework_instructions(self) -> Self { self }
            pub fn with_json_schema(self, _: serde_json::Value) -> Self { self }
            pub fn with_temperature(self, _: f64) -> Self { self }
            pub fn with_max_tokens(self, _: u32) -> Self { self }
            pub fn with_character_id(self, _: String) -> Self { self }
        }
    }
    #[derive(Default)]
    pub struct ModelRouter {
        pub outputs: Mutex<VecDeque<Result<String, String>>>,
        pub prompts: Mutex<Vec<String>>,
    }
    impl ModelRouter {
        pub async fn generate(&self, req: base::LLMRequest) -> Result<String, String> {
            self.prompts.lock().push(
                req.messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\\n---\\n")
            );
            self.outputs.lock().pop_front().unwrap_or_else(|| Err("no mock response".into()))
        }
    }
}
#[path="${path.join(root, 'src-tauri/src/brain/topic_signal.rs').replaceAll('\\', '/')}"] pub mod topic_signal;
pub mod world {
    #[path="${path.join(root, 'src-tauri/src/world/topic_window.rs').replaceAll('\\', '/')}"] pub mod topic_window;
}
pub mod memory {
    #[path="${path.join(root, 'src-tauri/src/memory/tokenize.rs').replaceAll('\\', '/')}"] pub mod tokenize;
    #[path="${path.join(root, 'src-tauri/src/memory/topic_manager.rs').replaceAll('\\', '/')}"] pub mod topic_manager;
    pub mod manager {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        pub struct MemoryManager {
            pub topics: Arc<super::topic_manager::TopicManager>,
            pub updated_notifications: AtomicUsize,
        }
        impl MemoryManager {
            pub fn new(topics: super::topic_manager::TopicManager) -> Self {
                Self { topics: Arc::new(topics), updated_notifications: AtomicUsize::new(0) }
            }
            pub fn char_id(&self) -> &str { "chatgpt" }
            pub fn notify_topics_updated(&self) {
                self.updated_notifications.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
    #[path="${path.join(root, 'src-tauri/src/memory/topic_organizer.rs').replaceAll('\\', '/')}"] pub mod topic_organizer;
}
#[cfg(test)] mod integration {
    use super::dialogue::{DialogueManager, HistoryEntry};
    use super::memory::manager::MemoryManager;
    use super::memory::topic_manager::TopicManager;
    use super::memory::topic_organizer::TopicOrganizer;
    use super::providers::ModelRouter;
    use super::topic_signal::TopicSignalBuffer;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    #[test] fn stable_topics_flush_once_and_changes_restabilize() {
        let buffer=TopicSignalBuffer::new();
        assert_eq!(buffer.should_flush("nana"),None);
        for _ in 0..2 {buffer.record_topics("nana",vec!["电影".into()]);assert_eq!(buffer.should_flush("nana"),None);}
        buffer.record_topics("nana",vec!["电影".into()]);
        assert_eq!(buffer.should_flush("nana"),Some(vec!["电影".into()]));
        for _ in 0..4 {buffer.record_topics("nana",vec!["电影".into()]);assert_eq!(buffer.should_flush("nana"),None);}
        for _ in 0..2 {buffer.record_topics("nana",vec!["晚饭".into()]);assert_eq!(buffer.should_flush("nana"),None);}
        buffer.record_topics("nana",vec!["晚饭".into()]);
        assert_eq!(buffer.should_flush("nana"),Some(vec!["晚饭".into()]));
    }
    #[test] fn characters_are_isolated_and_initial_empty_topics_do_not_flush() {
        let buffer=TopicSignalBuffer::new();
        for _ in 0..3 {buffer.record_topics("nana",vec!["电影".into()]);buffer.record_topics("empty",vec![]);}
        buffer.record_topics("vivian",vec!["工作".into()]);
        assert_eq!(buffer.should_flush("vivian"),None);
        assert_eq!(buffer.should_flush("empty"),None);
        assert_eq!(buffer.should_flush("nana"),Some(vec!["电影".into()]));
    }
    #[tokio::test] async fn organizer_resegments_legacy_fragmented_topics_with_dialogue_backfill() {
        let file = std::env::temp_dir().join(format!("vivian-organizer-legacy-{}.db", uuid::Uuid::new_v4()));
        {
            let raw = rusqlite::Connection::open(&file).unwrap();
            raw.execute_batch(
                "CREATE TABLE topics(id TEXT PRIMARY KEY,subject TEXT NOT NULL,status TEXT NOT NULL,question TEXT,updated INTEGER NOT NULL,session TEXT NOT NULL,turns INTEGER NOT NULL,muted INTEGER NOT NULL DEFAULT 0,last_contact INTEGER NOT NULL DEFAULT 0,seq INTEGER NOT NULL);
                 CREATE TABLE exchanges(seq INTEGER PRIMARY KEY AUTOINCREMENT,topic TEXT NOT NULL,user_id TEXT UNIQUE,assistant_id TEXT UNIQUE,memory_id TEXT,session TEXT,at INTEGER,decision TEXT,prior TEXT,input TEXT);
                 CREATE TABLE facts(source TEXT,memory TEXT,PRIMARY KEY(source,memory));
                 INSERT INTO topics VALUES('t1','merry Christmas','paused',NULL,100,'s1',1,0,0,1);
                 INSERT INTO topics VALUES('t2','我是AlenTinn，叫我Alen吧','paused',NULL,120,'s1',1,0,0,2);
                 INSERT INTO topics VALUES('t3','帮我换张好看的壁纸吧','paused',NULL,200,'s1',1,0,0,3);
                 INSERT INTO topics VALUES('t4','已经变了呀，你看不到吗','paused',NULL,260,'s1',1,0,0,4);
                 INSERT INTO topics VALUES('t5','你能从光影看出风很大是什么逻辑','paused',NULL,320,'s1',1,0,0,5);
                 INSERT INTO topics VALUES('t6','g盘的projects目录下有一个animeshelf的项目','active',NULL,500,'s1',1,0,0,6);
                 INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input) VALUES('t1','u1','a1','m1','s1',100,'pending',NULL,'merry Christmas');
                 INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input) VALUES('t2','u2','a2','m2','s1',120,'pending','t1','我是AlenTinn，叫我Alen吧');
                 INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input) VALUES('t3','u3','a3','m3','s1',200,'pending','t2','帮我换张好看的壁纸吧');
                 INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input) VALUES('t4','u4','a4','m4','s1',260,'pending','t3','已经变了呀，你看不到吗');
                 INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input) VALUES('t5','u5','a5','m5','s1',320,'pending','t4','你能从光影看出风很大是什么逻辑');
                 INSERT INTO exchanges(topic,user_id,assistant_id,memory_id,session,at,decision,prior,input) VALUES('t6','u6','a6','m6','s1',500,'pending','t5','g盘的projects目录下有一个animeshelf的项目');
                 INSERT INTO facts VALUES('u2','fact_alen');
                 INSERT INTO facts VALUES('u5','fact_wind');
                 INSERT INTO facts VALUES('u6','fact_animeshelf');"
            ).unwrap();
        }
        let memory = MemoryManager::new(TopicManager::open(&file).unwrap());
        let dialogue = Arc::new(DialogueManager::new(vec![
            HistoryEntry { id:"h1".into(), role:"assistant".into(), content:"圣诞快乐呀！".into(), timestamp:101.0, session_id:Some("s1".into()), metadata:serde_json::json!({"utterance_id":"a1"}) },
            HistoryEntry { id:"h2".into(), role:"assistant".into(), content:"Alen你好！".into(), timestamp:121.0, session_id:Some("s1".into()), metadata:serde_json::json!({"utterance_id":"a2"}) },
            HistoryEntry { id:"h3".into(), role:"assistant".into(), content:"好，帮你换了一张海边壁纸！".into(), timestamp:201.0, session_id:Some("s1".into()), metadata:serde_json::json!({"utterance_id":"a3"}) },
            HistoryEntry { id:"h4".into(), role:"assistant".into(), content:"看到了，从光影看感觉风好大。".into(), timestamp:261.0, session_id:Some("s1".into()), metadata:serde_json::json!({"utterance_id":"a4"}) },
            HistoryEntry { id:"h5".into(), role:"assistant".into(), content:"哈哈你看草都被吹斜了。".into(), timestamp:321.0, session_id:Some("s1".into()), metadata:serde_json::json!({"utterance_id":"a5"}) },
            HistoryEntry { id:"h6".into(), role:"assistant".into(), content:"这个追番目录项目很有意思！".into(), timestamp:501.0, session_id:Some("s1".into()), metadata:serde_json::json!({"utterance_id":"a6"}) },
        ]));
        let router = Arc::new(ModelRouter::default());
        // First response is malformed; organizer must leave DB untouched and retry on forced call.
        router.outputs.lock().push_back(Ok("not json".into()));
        router.outputs.lock().push_back(Ok(serde_json::json!({
            "topics": [
                {"existing_topic_id":null,"subject":"初次见面与自我介绍","status":"closed","open_question":null,"exchange_seqs":[1,2]},
                {"existing_topic_id":null,"subject":"换壁纸","status":"paused","open_question":null,"exchange_seqs":[3,4,5]},
                {"existing_topic_id":null,"subject":"AnimeShelf 追番项目","status":"active","open_question":null,"exchange_seqs":[6]}
            ]
        }).to_string()));
        let organizer = TopicOrganizer::new(router.clone(), dialogue);

        assert_eq!(organizer.organize(&memory, false).await, 0);
        assert_eq!(memory.topics.list().unwrap().len(), 6);
        assert_eq!(memory.updated_notifications.load(Ordering::SeqCst), 0);
        // Auto call respects retry backoff right after a failure.
        assert_eq!(organizer.organize(&memory, false).await, 0);

        // Forced call (e.g. opening MemoryPage) runs and succeeds.
        assert_eq!(organizer.organize(&memory, true).await, 1);
        assert_eq!(memory.updated_notifications.load(Ordering::SeqCst), 1);
        assert!(!memory.topics.has_pending());

        // Prompt included backfilled assistant text so the model saw the wallpaper lighting/wind link.
        let prompts = router.prompts.lock();
        assert!(prompts[1].contains("从光影看感觉风好大"));

        let topics = memory.topics.list().unwrap();
        assert_eq!(topics.len(), 3);
        assert_eq!(topics[0].subject, "AnimeShelf 追番项目");
        assert_eq!(topics[0].turns, 1);
        assert_eq!(topics[1].subject, "换壁纸");
        assert_eq!(topics[1].turns, 3);
        assert_eq!(topics[2].subject, "初次见面与自我介绍");
        assert_eq!(topics[2].turns, 2);

        // Fact links survive re-grouping into the merged topics.
        assert!(memory.topics.memory_ids(&topics[0].id).unwrap().contains(&"fact_animeshelf".into()));
        assert!(memory.topics.memory_ids(&topics[1].id).unwrap().contains(&"fact_wind".into()));
        assert!(memory.topics.memory_ids(&topics[2].id).unwrap().contains(&"fact_alen".into()));

        drop(memory);
        std::fs::remove_file(file).unwrap();
    }
}
`);
// CARGO_INCREMENTAL=0: rustc 1.96.0 panics in rmeta::encoder when it reuses the
// incremental cache of these generated crates ("the compiler unexpectedly
// panicked"), which made the second and later runs of this harness fail.
const result = spawnSync('cargo', ['test', ...(process.env.VIVIAN_TEST_OFFLINE === '0' ? [] : ['--offline']), '--manifest-path', path.join(dir, 'Cargo.toml'), '-j', '1'], { stdio: 'inherit', env: { ...process.env, CARGO_INCREMENTAL: '0' } });
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
