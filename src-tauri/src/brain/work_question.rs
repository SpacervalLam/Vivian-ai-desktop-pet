//! 工作智能体询问注册表 — 选择题式提问，挂起 agent loop 等待用户抉择。
//!
//! 与陪伴侧的 `tools::question`（自由文本 `ask_user`）是两套独立机制：这里面向
//! 编程会话，模型给出 2-4 个候选方向，用户在编程面板点选（或自己写、或跳过），
//! 答案经 oneshot channel 交回正在 `await` 的工具，loop 随即继续推进。
//!
//! 答案以**工具返回值**回流
//! （不伪装成新的用户消息，上下文保持 append-only、对 KV cache 友好）；等待
//! 期间不产生任何 token。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

/// 单调递增的问题 ID。
static NEXT_QUESTION_ID: AtomicU64 = AtomicU64::new(1);
tokio::task_local! { pub(crate) static WORK_QUESTION_CALL: String; }

/// pending 问题的 TTL：半小时未响应自动清理（回收 sender，避免 loop 永久挂起）。
///
/// 比陪伴侧的 10 分钟长得多：编程任务常常一轮要很久，用户可能暂时离开。
const WORK_QUESTION_TTL: Duration = Duration::from_secs(30 * 60);

/// 单个候选方向。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkQuestionOption {
    /// 选项标签（简短祈使句）。推荐项的约定是"放第一个 + 标签后缀（推荐）"，
    /// 不额外占 schema 字段。
    pub label: String,
    /// 该方向的一句话说明（展示给用户帮其判断）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// 广播给前端的提问请求 payload（`coding:question` 事件）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkQuestionRequest {
    pub question_id: u64,
    pub session_id: String,
    pub question: String,
    /// 模型给出的判断依据 / 已尝试过什么，帮用户做决定。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    pub options: Vec<WorkQuestionOption>,
    pub multi_select: bool,
}

/// 用户的回答。
///
/// `selected` 存的是 **label** 而非下标——与 deepseek 一致，避免前端与后端
/// 对选项顺序产生耦合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkQuestionAnswer {
    #[serde(default)]
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

impl WorkQuestionAnswer {
    /// 用户是否跳过了这个问题（既没选也没自己写）——模型需自行选一个方向。
    pub fn is_skipped(&self) -> bool {
        self.selected.is_empty() && self.custom.as_deref().unwrap_or("").trim().is_empty()
    }

    /// 渲染成给模型看的文本。
    pub fn render(&self) -> String {
        if let Some(custom) = self.custom.as_deref() {
            let custom = custom.trim();
            if !custom.is_empty() {
                return if self.selected.is_empty() {
                    format!("用户回答：{custom}")
                } else {
                    format!("用户选择了「{}」，并补充：{custom}", self.selected.join("、"))
                };
            }
        }
        if self.selected.is_empty() {
            "用户跳过了这个问题，没有给出选择。请自行判断最合理的方向继续，并在最终总结里说明你选了哪条路。".to_string()
        } else {
            format!("用户选择了：{}", self.selected.join("、"))
        }
    }
}

/// pending 问题条目。
#[derive(Serialize, Deserialize)]
struct PendingWorkQuestion {
    #[serde(skip)]
    sender: Option<oneshot::Sender<WorkQuestionAnswer>>,
    expires_at: i64,
    call_id: Option<String>,
    answer: Option<WorkQuestionAnswer>,
    session_id: String,
    /// 发起该会话的角色 id。
    ///
    /// 提问要不要转告用户由陪伴侧决定，而陪伴侧是按角色组织的，
    /// 所以这里必须直接存下来——只存 session_id 的话，
    /// 想按角色取 pending 就得反过来去查工作会话表。
    char_id: String,
    request: WorkQuestionRequest,
}

/// 工作侧询问注册表（线程安全，带 TTL 惰性清理）。
pub struct WorkQuestionRegistry {
    pending: Mutex<HashMap<u64, PendingWorkQuestion>>,
    path: Option<std::path::PathBuf>,
}

impl WorkQuestionRegistry {
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
            path: None,
        }
    }

    fn persistent(path: std::path::PathBuf) -> Self {
        let pending: HashMap<u64, PendingWorkQuestion> = crate::utils::fs::load_json_or_backup(&path).unwrap_or_default();
        if let Some(id) = pending.keys().max() { NEXT_QUESTION_ID.fetch_max(id.saturating_add(1), Ordering::Relaxed); }
        // Millisecond seed prevents a stale client decision crossing a host restart.
        NEXT_QUESTION_ID.fetch_max((chrono::Utc::now().timestamp_millis() as u64) * 1024, Ordering::Relaxed);
        Self { pending: Mutex::new(pending), path: Some(path) }
    }

    fn persist(&self, entries: &HashMap<u64, PendingWorkQuestion>) -> Result<(), String> {
        if let Some(path) = &self.path {
            let durable: HashMap<_, _> = entries.iter().filter(|(_, entry)| entry.call_id.is_some()).collect();
            let bytes = serde_json::to_vec(&durable).map_err(|e| e.to_string())?;
            crate::utils::fs::atomic_write(path, &bytes).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn recovered_answer(&self, session_id: &str) -> Option<(String, WorkQuestionAnswer)> {
        let entries = self.pending.lock();
        let entry = entries.values().filter(|entry| entry.session_id == session_id && entry.answer.is_some())
            .max_by_key(|entry| entry.request.question_id)?;
        Some((entry.call_id.clone()?, entry.answer.clone()?))
    }

    pub fn resumed_session(&self, question_id: u64) -> Option<String> {
        let pending = self.pending.lock();
        let entry = pending.get(&question_id)?;
        (entry.sender.is_none() && entry.call_id.is_some()).then(|| entry.session_id.clone())
    }

    pub fn owns_question(&self, session_id: &str, question_id: u64) -> bool {
        self.cleanup_expired_locked();
        self.pending.lock().get(&question_id).is_some_and(|entry| entry.session_id == session_id)
    }

    pub fn session_id_for_question(&self, question_id: u64) -> Option<String> {
        self.pending
            .lock()
            .get(&question_id)
            .map(|entry| entry.session_id.clone())
    }

    /// 创建一个提问请求，返回 `(question_id, receiver)`。
    pub fn create_question(
        &self,
        char_id: String,
        session_id: String,
        question: String,
        context: Option<String>,
        options: Vec<WorkQuestionOption>,
        multi_select: bool,
    ) -> Result<(u64, oneshot::Receiver<WorkQuestionAnswer>), String> {
        let id = NEXT_QUESTION_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.cleanup_expired_locked();
        let mut pending = self.pending.lock();
        let call_id = WORK_QUESTION_CALL.try_with(Clone::clone).ok();
        pending.insert(
            id,
            PendingWorkQuestion {
                sender: Some(tx),
                expires_at: chrono::Utc::now().timestamp() + WORK_QUESTION_TTL.as_secs() as i64,
                call_id,
                answer: None,
                session_id: session_id.clone(),
                char_id,
                request: WorkQuestionRequest {
                    question_id: id,
                    session_id,
                    question,
                    context,
                    options,
                    multi_select,
                },
            },
        );
        if let Err(error) = self.persist(&pending) {
            pending.remove(&id);
            return Err(error);
        }
        Ok((id, rx))
    }

    /// 取某会话当前 pending 的提问（前端切换会话 / 重连时用来恢复卡片）。
    pub fn pending_for(&self, session_id: &str) -> Option<WorkQuestionRequest> {
        self.cleanup_expired_locked();
        self.pending
            .lock()
            .values()
            .find(|e| e.session_id == session_id && e.answer.is_none())
            .map(|e| e.request.clone())
    }

    /// 取某角色名下所有 pending 提问（陪伴侧据此判断"有没有事卡在用户那儿"）。
    pub fn pending_for_char(&self, char_id: &str) -> Vec<WorkQuestionRequest> {
        if char_id.is_empty() {
            return Vec::new();
        }
        self.cleanup_expired_locked();
        self.pending
            .lock()
            .values()
            .filter(|e| e.char_id == char_id && e.answer.is_none())
            .map(|e| e.request.clone())
            .collect()
    }

    /// 回传用户回答，唤醒正在等待的工具。
    ///
    /// 校验：选中的 label 必须属于该题选项；
    /// 单选模式下 `custom` 与 `selected` 互斥（自由输入即"我不选你给的"）。
    /// 两者都空视为跳过——合法的收尾方式，让模型自己拍板继续。
    pub fn respond(&self, question_id: u64, answer: WorkQuestionAnswer) -> Result<(), String> {
        self.cleanup_expired_locked();
        let mut pending = self.pending.lock();
        let Some(entry) = pending.get(&question_id) else {
            return Err("该提问已失效（已被回答、取消或超时）".to_string());
        };
        let labels: Vec<&str> = entry
            .request
            .options
            .iter()
            .map(|o| o.label.as_str())
            .collect();
        let mut seen: Vec<&str> = Vec::new();
        for label in &answer.selected {
            if !labels.contains(&label.as_str()) {
                return Err(format!(
                    "选项「{label}」不在本题候选中（可选：{}）",
                    labels.join(" / ")
                ));
            }
            if seen.contains(&label.as_str()) {
                return Err(format!("选项「{label}」重复提交"));
            }
            seen.push(label.as_str());
        }
        let custom = answer.custom.as_deref().unwrap_or("").trim().to_string();
        if !entry.request.multi_select {
            if answer.selected.len() > 1 {
                return Err("本题为单选，最多选一项".to_string());
            }
            if !answer.selected.is_empty() && !custom.is_empty() {
                return Err("单选模式下，选择选项与自由输入只能取其一".to_string());
            }
        }
        let normalized = WorkQuestionAnswer {
            selected: answer.selected,
            custom: if custom.is_empty() { None } else { Some(custom) },
        };
        // A rejected answer must leave the question and its waiting receiver intact.
        if let Some(previous) = &entry.answer {
            return if previous == &normalized { Ok(()) } else { Err("该提问已由另一设备回答".into()) };
        }
        let durable = entry.call_id.is_some();
        let mut entry = pending.remove(&question_id).ok_or("该提问已失效")?;
        if durable {
            entry.answer = Some(normalized.clone());
            pending.insert(question_id, entry);
            if let Err(error) = self.persist(&pending) {
                pending.get_mut(&question_id).expect("question exists").answer = None;
                return Err(error);
            }
            if let Some(sender) = pending.get_mut(&question_id).and_then(|entry| entry.sender.take()) {
                let _ = sender.send(normalized);
            }
        } else if let Some(sender) = entry.sender {
            let _ = sender.send(normalized);
        }
        Ok(())
    }

    /// 会话取消 / 重置时清理其 pending 提问，避免 loop 永久挂起。
    ///
    /// 被移除的条目连同其 sender 一起 drop，正在 `await` 的接收端随即收到
    /// `Err(Canceled)`，loop 得以继续走收尾流程。返回被清理的条数。
    pub fn cancel_session(&self, session_id: &str) -> usize {
        let mut pending = self.pending.lock();
        let before = pending.len();
        pending.retain(|_, e| e.session_id != session_id);
        let _ = self.persist(&pending);
        before - pending.len()
    }

    /// 按 id 撤销单条 pending 提问（广播失败等场景下回收，避免 loop 挂死）。
    pub fn cancel_question(&self, question_id: u64) -> bool {
        let mut pending = self.pending.lock();
        let removed = pending.remove(&question_id).is_some();
        if removed { let _ = self.persist(&pending); }
        removed
    }

    /// 惰性清理过期问题。
    fn cleanup_expired_locked(&self) {
        let mut pending = self.pending.lock();
        let before = pending.len();
        let now = chrono::Utc::now().timestamp();
        pending.retain(|_, e| e.answer.is_some() || now < e.expires_at);
        if pending.len() != before { let _ = self.persist(&pending); }
    }
}

impl Default for WorkQuestionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

static WORK_QUESTION_REGISTRY: once_cell::sync::Lazy<Arc<WorkQuestionRegistry>> =
    once_cell::sync::Lazy::new(|| Arc::new(WorkQuestionRegistry::persistent(
        crate::utils::path::get_user_data_dir().join("work_questions.json"),
    )));

/// 全局注册表访问器（工具与命令共用同一实例）。
pub fn global_work_question_registry() -> Arc<WorkQuestionRegistry> {
    Arc::clone(&WORK_QUESTION_REGISTRY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn work_upgrade_question_and_answer_survive_restarts() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("questions.json");
        let original = WorkQuestionRegistry::persistent(path.clone());
        let (id, _) = WORK_QUESTION_CALL.scope("call-1".to_string(), async {
            original.create_question("vivian".into(), "session".into(), "选哪个目录？".into(), None,
                vec![WorkQuestionOption { label: "目录 A".into(), description: None }], false).unwrap()
        }).await;
        drop(original);
        let restored = WorkQuestionRegistry::persistent(path.clone());
        assert_eq!(restored.pending_for("session").unwrap().question_id, id);
        assert!(!restored.owns_question("other-session", id));
        let answer = WorkQuestionAnswer { selected: vec!["目录 A".into()], custom: None };
        restored.respond(id, answer.clone()).unwrap();
        drop(restored);
        let restored = WorkQuestionRegistry::persistent(path);
        assert!(restored.pending_for("session").is_none());
        assert_eq!(restored.recovered_answer("session"), Some(("call-1".into(), answer)));
    }

    #[tokio::test]
    async fn invalid_answers_preserve_the_pending_question_and_waiter() {
        let registry = WorkQuestionRegistry::new();
        let (id, mut receiver) = registry.create_question(
            "vivian".into(), "mobile-session".into(), "下一步？".into(), None,
            vec![WorkQuestionOption { label: "继续".into(), description: None }], false,
        ).unwrap();
        for answer in [
            WorkQuestionAnswer { selected: vec!["无效选项".into()], custom: None },
            WorkQuestionAnswer { selected: vec!["继续".into(), "继续".into()], custom: None },
            WorkQuestionAnswer { selected: vec!["继续".into()], custom: Some("另一个方向".into()) },
        ] {
            assert!(registry.respond(id, answer).is_err());
            assert_eq!(registry.pending_for("mobile-session").unwrap().question_id, id);
            assert!(matches!(receiver.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
        }
        registry.respond(id, WorkQuestionAnswer { selected: vec!["继续".into()], custom: None }).unwrap();
        assert_eq!(receiver.await.unwrap().selected, vec!["继续"]);
        assert!(registry.pending_for("mobile-session").is_none());
    }
}
