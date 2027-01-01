//! 工作智能体桥接工具 — 让桌宠把工作侧智能体作为全周期多轮执行引擎来驱动、感知与控制。
//!
//! 三个互补工具：
//! - `delegate_to_work_agent`：新建工作会话（第 1 轮）或向已有 `session_id` 续发第 2/3…N 轮消息
//!   （支持运行中 `steer` 引导 / `queue` 排队、文件与图片附件、计划模式及主动监工配置）；
//! - `get_work_status`：分层感知工作会话进度（`overview` / `timeline` / `artifacts` / `all`），
//!   可见完整待办、每轮过程、挂起提问、方案草案、交付产物与监工状态；
//! - `control_work_session`：全生命周期控制（回答 `work_ask_user`、批准/退出计划模式、取消、恢复、
//!   更新目标、调整监工模式与自主迭代预算）。

use std::sync::Arc;

use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::brain::coding_agent::{
    CodingAgentService, CodingFileRef, CodingImage, CodingRole, CodingSession,
};
use crate::brain::work_supervisor::{self, AutonomyMode, WatchStatus};
use crate::brain::coding_agent::CODING_AGENT;
use crate::state::AppState;
use crate::tools::types::{
    PermissionResult, Tool, ToolCategory, ToolResult, ToolRiskTier, ToolUseContext, ValidationResult,
};

/// 全局 AppHandle（lib.rs setup 注入，用于取 AppState 与 emit 事件）
static APP_HANDLE: Lazy<RwLock<Option<AppHandle>>> = Lazy::new(|| RwLock::new(None));

/// 注入 AppHandle（lib.rs setup 调用）
pub fn set_app_handle(handle: AppHandle) {
    *APP_HANDLE.write() = Some(handle);
}

/// 会话状态转文本。
fn status_text(s: crate::brain::coding_agent::CodingStatus) -> &'static str {
    use crate::brain::coding_agent::CodingStatus;
    match s {
        CodingStatus::Idle => "空闲",
        CodingStatus::Running => "运行中",
        CodingStatus::Canceled => "已取消",
    }
}

/// 取工作会话最后一条可见的助手总结。
///
/// 工具调用意图与结果使用独立 role；这里只返回工作智能体真正交付给用户的
/// assistant 文本。限制长度是为了避免状态查询把整个陪伴侧上下文挤满。
fn latest_work_summary(session: &CodingSession) -> Option<String> {
    full_work_summary(session).map(|summary| summary.chars().take(4000).collect())
}

fn full_work_summary(session: &CodingSession) -> Option<String> {
    let task = crate::brain::work_jobs::global_work_job_registry().foreground(&session.session_id);
    if let Some(result) = task.as_ref().and_then(|task| task.result.as_ref()) {
        return Some(result.summary.trim().to_string()).filter(|text| !text.is_empty());
    }
    let start = task.as_ref().map(|task| task.start_message).unwrap_or(0).min(session.messages.len());
    session.messages[start..].iter().rev()
        .find(|message| message.role == CodingRole::Assistant && !message.content.trim().is_empty())
        .map(|message| message.content.trim().to_string())
        .or_else(|| task.is_none().then(|| session.last_reply_preview.clone()).flatten())
        .filter(|text| !text.trim().is_empty())
}

fn continuation_session(args: &Value) -> Result<Option<&str>, &'static str> {
    let Some(value) = args.get("session_id") else { return Ok(None); };
    let id = value.as_str().map(str::trim).filter(|id| !id.is_empty())
        .ok_or("session_id 必须是有效的工作会话编号，不得为空")?;
    let has_project_name = args.get("project_name")
        .is_some_and(|v| !v.is_null() && v.as_str().map(str::trim) != Some(""));
    if args.get("mode").is_some() || args.get("working_directory").is_some() || has_project_name {
        return Err("续接原任务时不传 mode、working_directory 或 project_name");
    }
    Ok(Some(id))
}

fn work_task_without_duplicate_summary(task: &Value) -> Value {
    let mut task = task.clone();
    if let Some(result) = task.get_mut("result").and_then(Value::as_object_mut) {
        result.remove("summary");
        result.insert("summary_ref".into(), json!("final_summary"));
    }
    task
}

// ===== delegate_to_work_agent =====

fn clean_explicit_project_title(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn resolve_delegated_project_title(
    created_workspace: bool,
    working_directory: &str,
    requested_project_name: Option<&str>,
) -> Option<String> {
    if created_workspace {
        // Use the actual created folder basename so workspace and project/session names match
        // even when collision disambiguation appends `-2`, `-3`, etc.
        requested_project_name
            .and_then(crate::utils::workspace::sanitize_workspace_name)
            .and_then(|_| {
                std::path::Path::new(working_directory)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
            })
    } else {
        requested_project_name.and_then(clean_explicit_project_title)
    }
}

/// 以用户身份向工作智能体派发任务。
pub struct DelegateToWorkAgentTool;

impl DelegateToWorkAgentTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for DelegateToWorkAgentTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for DelegateToWorkAgentTool {
    fn name(&self) -> &str {
        "delegate_to_work_agent"
    }

    fn description(&self) -> &str {
        "Use the independent work agent as your multi-turn execution engine for sustained research, multi-step execution, coding, commands, file processing, or producing deliverables (PPTs, documents, spreadsheets, reports, visuals). You can start a new session (turn 1) AND send turn 2, 3, ...N follow-ups to any existing session_id you own to review, steer, refine, or iterate on results. Answer ordinary explanations and casual conversation yourself. Resolve follow-ups using the preceding task and write a self-contained prompt preserving objective, constraints, known context, deliverable and verification criteria without inventing authority. Runs in a background session; claim it started only after a successful session_id receipt. Use get_work_status(detail=overview|timeline|artifacts) to inspect live progress, todos, turns, pending questions and deliverables, and control_work_session to answer questions, approve plans, cancel, resume or tune supervision. When continuing an existing session_id, omit mode, working_directory, project_name and plan_mode; choose delivery=steer (interrupt at next decision) or delivery=queue (run right after current turn). For a new task without an explicitly selected directory, omit working_directory and provide a concise, descriptive project_name based on the work content: the system creates a fresh workspace under the default workspace with that name and uses it as the project name. Do not duplicate delegated execution."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "把独立的工作智能体当作你的多轮执行引擎，用于持续研究、多步骤执行、编程、命令、文件处理或制作 PPT、文档、表格、报告与内容产物。你不仅可以发起第 1 轮新任务，还可以反复传入 session_id 发第 2、3…N 条消息进行审阅纠偏、补充材料和迭代打磨；无需用户点名工具，原请求就是范围内的授权。普通解释和闲聊自己回答。以自包含提示词保留目标、约束、已知上下文、交付物和验证标准，不虚构授权或路径。配合 get_work_status(detail=overview|timeline|artifacts) 持续查看进度、待办、过程与产物，配合 control_work_session 回答提问、批准方案、取消或恢复。续接已有 session_id 时省略 mode、working_directory、project_name 和 plan_mode，可用 delivery=steer（运行中下轮立即引导）或 queue（当前轮结束后接力），并支持附带 file_paths / image_paths。新建任务未指定 working_directory 时省略 working_directory，并提供简短贴切的 project_name，系统会在默认工作区下按该名称新建独立目录。",
            "ja" => "独立した作業エージェントをマルチターンの実行エンジンとして使い、継続的な調査、多段階実行、コード、コマンド、ファイル処理、PPT・文書・表・レポート制作を行います。新規セッション（1ターン目）の開始だけでなく、既存の session_id に2・3…Nターン目の指示を追加してレビュー・修正・反復できます。通常の説明や雑談は自分で答えます。get_work_status(detail=overview|timeline|artifacts) で進捗・手順・成果物を確認し、control_work_session で質問回答・計画承認・中止・再開を行えます。新規タスクで既存の working_directory を明示しない場合は working_directory を省略し、作業内容に合う簡潔な project_name を指定してください。session_id で続行するときは mode・working_directory・project_name・plan_mode を省略してください。",
            _ => self.description(),
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "找一条今天的新闻并做成两页PPT\n帮我整理文件并生成报告\n研究这些资料做一份表格\n修复代码并运行验证\n让工作智能体去做\n给那个任务发第二条指示\n继续完善刚才的产物",
            "en" => "find today's news and create a two-slide PPT\nprocess these files and create a report\nresearch these sources and build a spreadsheet\nfix the code and verify it\nhand this to the coding agent\nsend a follow-up turn to that work session\niterate on the draft",
            "ja" => "今日のニュースを探して2枚のPPTを作成して\nファイルを整理してレポートを作成して\n資料を調査して表を作成して\nコードを修正して検証して\n作業エージェントに任せて\n作業セッションに次の指示を送って",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "session_id": {"type":"string", "description":"Existing session from get_work_status: send turn 2, 3, ...N instructions to that session instead of creating a duplicate. Only this companion's sessions are allowed; omit mode, working_directory, project_name and plan_mode."},
                "project_name": {"type":"string", "description":"Concise, meaningful project name based on the work content (2-5 words, <= 30 chars, e.g. 'daily-news-ppt', 'Q4销售分析'), without path separators. Required for a new task when working_directory is omitted; used for both the new workspace directory name and the project name. Omit when continuing an existing session_id."},
                "task": {"type": "string", "description": "New task prompt (turn 1) or follow-up/refinement instruction (turn 2..N) for an existing session_id. Include objective, constraints, relevant context, expected deliverable, and verification criteria; do not invent authorization."},
                "working_directory": {"type": "string", "description": "Optional existing working directory explicitly selected for the task. Omit to create a new, independent task workspace named after project_name under the user's default workspace (Documents/Vivian when not customized). Do not pass the default workspace itself merely to select the default."},
                "mode": {"type": "string", "enum": ["standard", "code", "minimal"], "description": "Work agent mode (default standard). Omit when continuing."},
                "delivery": {"type": "string", "enum": ["steer", "queue"], "description": "For a running session_id: 'steer' (default) injects guidance at the next decision boundary; 'queue' runs automatically right after the current turn completes."},
                "file_paths": {"type": "array", "items": {"type": "string"}, "description": "Optional file paths inside the workspace or attachments directory to attach as context for this turn."},
                "image_paths": {"type": "array", "items": {"type": "string"}, "description": "Optional local image paths inside the workspace or attachments/images directory to attach visually for this turn."},
                "plan_mode": {"type": "boolean", "description": "For a new session only: start in read-only planning mode first so you can review the plan and approve it with control_work_session."},
                "supervise": {"type": "boolean", "description": "Keep actively watching this session and autonomously inspect/iterate within budget (default true)."},
                "autonomy_mode": {"type": "string", "enum": ["auto_iterate", "observe_only", "paused"], "description": "Supervision mode: auto_iterate (default) allows bounded autonomous follow-up turns; observe_only watches and records memory without sending auto turns; paused disables supervision."},
                "max_auto_turns": {"type": "integer", "minimum": 0, "maximum": 6, "description": "Optional budget of autonomous follow-up turns the companion may dispatch while supervising (default 3, max 6)."},
                "objective": {"type": "string", "description": "Optional overarching multi-turn acceptance goal tracked by supervision (defaults to task on turn 1)."},
                "expected_revision": {"type": "integer", "minimum": 0, "description": "Optional optimistic concurrency revision from get_work_status when collaborating on a shared session."}
            },
            "required": ["task"]
        })
    }

    fn parameters_schema_in(&self, lang: &str) -> Value {
        match lang {
            "zh" => json!({
                "type": "object",
                "properties": {
                    "session_id": {"type":"string", "description":"已有工作会话编号（来自 get_work_status 或背景任务区）。传入即给该会话发第 2、3…N 条消息，不另建任务；仅能操作当前角色的会话，此时不传 mode、working_directory、project_name 或 plan_mode。"},
                    "project_name": {"type":"string", "description":"根据工作内容为新项目取一个简短贴切的名称（建议 2~15 字、不超过 30 字，如「今日新闻PPT」「Q4销售分析」），不要含路径分隔符。新建任务且未指定 working_directory 时必填，将同时用作新工作区文件夹名和项目名称；传 session_id 续接原任务时省略。"},
                    "task": {"type": "string", "description": "新任务的完整提示词（第 1 轮），或针对已有 session_id 的第 2/3…N 轮补充、纠偏、细化指令：包含目标、约束、相关上下文、预期交付物和验证标准，不得虚构授权。"},
                    "working_directory": {"type": "string", "description": "可选的已有工作目录，仅在任务明确指定目录时传入。省略时会在用户默认工作区下按 project_name 自动新建独立任务目录，未自定义时位于系统文档目录下的 Vivian 中；不要为了使用默认位置而传入默认工作区本身。"},
                    "mode": {"type": "string", "enum": ["standard", "code", "minimal"], "description": "工作智能体模式（默认 standard）；续接时不传。"},
                    "delivery": {"type": "string", "enum": ["steer", "queue"], "description": "向运行中会话续发时的投递方式：steer（默认）在下一决策边界立即引导，queue 等当前轮完成后自动接力。"},
                    "file_paths": {"type": "array", "items": {"type": "string"}, "description": "可选：附带给工作侧参考的工作区或附件文件路径列表。"},
                    "image_paths": {"type": "array", "items": {"type": "string"}, "description": "可选：附带给工作侧查看的本地图片路径列表（工作区/附件/图片目录内）。"},
                    "plan_mode": {"type": "boolean", "description": "仅新建会话可用：为 true 时先进入只读计划模式产出方案，由你审阅后再用 control_work_session 批准执行。"},
                    "supervise": {"type": "boolean", "description": "是否持续主动关注该工作会话并在预算内自主验收/迭代（默认 true）。"},
                    "autonomy_mode": {"type": "string", "enum": ["auto_iterate", "observe_only", "paused"], "description": "监工模式：auto_iterate（默认，允许预算内自主发后续轮次）、observe_only（仅盯进度和记记忆）、paused（暂不监工）。"},
                    "max_auto_turns": {"type": "integer", "minimum": 0, "maximum": 6, "description": "自主续发轮次上限（默认 3，上限 6）。"},
                    "objective": {"type": "string", "description": "可选：跨多轮的总验收目标（新建时默认取 task）。"},
                    "expected_revision": {"type": "integer", "minimum": 0, "description": "可选：多人协作会话的乐观并发版本号（来自 get_work_status 的 revision），防止覆盖他人刚推进的新一轮。"}
                },
                "required": ["task"]
            }),
            "ja" => json!({
                "type": "object",
                "properties": {
                    "session_id": {"type":"string", "description":"既存の作業セッションID。2・3…Nターン目の指示を追加し、新規タスクは作成しません。このときは mode・working_directory・project_name・plan_mode を省略してください。"},
                    "project_name": {"type":"string", "description":"作業内容に合う簡潔で分かりやすいプロジェクト名（30文字以内、例：「今日のニュースPPT」「Q4売上分析」、パス区切り記号不可）。working_directory を指定しない新規タスクでは必須で、新しいワークスペースのフォルダー名とプロジェクト名の両方に使われます。session_id で続行するときは省略。"},
                    "task": {"type": "string", "description": "作業エージェントへの新規タスク指示（1ターン目）または続行・修正指示（2〜Nターン目）。"},
                    "working_directory": {"type": "string", "description": "明示的に指定された既存の作業ディレクトリ。省略時は既定のワークスペースの下に project_name の独立フォルダーを作成します。"},
                    "mode": {"type": "string", "enum": ["standard", "code", "minimal"], "description": "作業エージェントのモード（デフォルト standard）。"},
                    "delivery": {"type": "string", "enum": ["steer", "queue"], "description": "実行中セッションへの送信方法：steer（既定・次の判断で即反映）または queue（現在のターン終了後に自動実行）。"},
                    "file_paths": {"type": "array", "items": {"type": "string"}, "description": "このターンに添付するファイルパス一覧。"},
                    "image_paths": {"type": "array", "items": {"type": "string"}, "description": "このターンに添付する画像パス一覧。"},
                    "plan_mode": {"type": "boolean", "description": "新規セッションのみ：true にすると最初に読み取り専用の計画モードで案を作成します。"},
                    "supervise": {"type": "boolean", "description": "進捗を継続監視し、予算内で自律的にレビュー・反復するか（既定 true）。"},
                    "autonomy_mode": {"type": "string", "enum": ["auto_iterate", "observe_only", "paused"], "description": "監視モード。"},
                    "max_auto_turns": {"type": "integer", "minimum": 0, "maximum": 6, "description": "自律的に追加指示を送れる最大ターン数（既定 3、最大 6）。"},
                    "objective": {"type": "string", "description": "複数ターン全体の完了目標。"}
                },
                "required": ["task"]
            }),
            _ => self.parameters_schema(),
        }
    }

    async fn validate_input(&self, input: &Value, _ctx: &ToolUseContext) -> ValidationResult {
        let existing_session = match continuation_session(input) {
            Ok(session) => session,
            Err(error) => return ValidationResult::failure(error, 2),
        };
        if !input.get("task").and_then(|v| v.as_str()).is_some_and(|t| !t.trim().is_empty()) {
            return ValidationResult::failure("task 是必填项且不能为空", 2);
        }
        if let Some(delivery) = input.get("delivery").and_then(Value::as_str) {
            if !matches!(delivery, "steer" | "queue") {
                return ValidationResult::failure("delivery 只能是 steer 或 queue", 2);
            }
        }
        if let Some(mode) = input.get("autonomy_mode").and_then(Value::as_str) {
            if AutonomyMode::from_str(mode).is_none() {
                return ValidationResult::failure("autonomy_mode 只能是 auto_iterate、observe_only 或 paused", 2);
            }
        }
        for field in ["file_paths", "image_paths"] {
            match input.get(field) {
                None | Some(Value::Null) => {}
                Some(Value::Array(items)) if items.iter().all(|v| v.is_string()) => {}
                Some(_) => {
                    return ValidationResult::failure(format!("{field} 必须是字符串数组"), 2);
                }
            }
        }
        if existing_session.is_some() {
            if input.get("plan_mode").is_some_and(|v| !v.is_null()) {
                return ValidationResult::failure("续接已有会话时不传 plan_mode，请用 control_work_session 调整计划模式", 2);
            }
            return ValidationResult::success(Some(input.clone()));
        }
        let working_directory = match input.get("working_directory") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => return ValidationResult::failure("working_directory 必须是字符串", 2),
        };
        let project_name = match input.get("project_name") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => return ValidationResult::failure("project_name 必须是字符串", 2),
        };
        let has_explicit_workspace = working_directory.is_some_and(|s| !s.trim().is_empty());
        if !has_explicit_workspace
            && project_name.and_then(crate::utils::workspace::sanitize_workspace_name).is_none()
        {
            return ValidationResult::failure(
                "新建任务未指定 working_directory 时，请根据工作内容提供简短合适的 project_name（将同时用作新工作区目录名和项目名称，不得为空、系统保留名或仅含路径符号）",
                2,
            );
        }
        ValidationResult::success(Some(input.clone()))
    }

    async fn check_permissions(&self, _input: &Value, _ctx: &ToolUseContext) -> PermissionResult {
        PermissionResult::allow()
    }

    async fn call(&self, args: Value, context: &ToolUseContext) -> ToolResult {
        let Some(app) = APP_HANDLE.read().clone() else {
            return ToolResult::standard_error("无法派发任务（后端未初始化）", Some("WorkAgentUnavailable"), None);
        };

        let existing_session = match continuation_session(&args) {
            Ok(session) => session,
            Err(error) => return ToolResult::standard_error(error, Some("InvalidWorkContinuation"), None),
        };
        let task = args
            .get("task")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mode = args
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("standard")
            .to_string();

        let state = app.state::<Arc<AppState>>();
        let router = match state.model_router.read().clone() {
            Some(r) => r,
            None => {
                return ToolResult::standard_error(
                    "模型路由未初始化，无法派发工作任务",
                    Some("RouterUnavailable"),
                    None,
                )
            }
        };
        let tool_system = state.tool_system.clone();
        let cfg = state.config.read().get_all();
        // 单轮 LLM↔工具 循环预算（与设置-工具-编程智能体最大轮次一致）
        let max_rounds = cfg.tools.max_coding_rounds as usize;

        let delivery = args
            .get("delivery")
            .and_then(Value::as_str)
            .unwrap_or("steer");
        let supervise = args
            .get("supervise")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let requested_autonomy = args
            .get("autonomy_mode")
            .and_then(Value::as_str)
            .and_then(AutonomyMode::from_str)
            .or_else(|| (!supervise).then_some(AutonomyMode::Paused));
        let max_auto_turns = args
            .get("max_auto_turns")
            .and_then(Value::as_u64)
            .map(|n| n as u32);
        let objective = args
            .get("objective")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let file_paths: Vec<String> = args
            .get("file_paths")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let image_paths: Vec<String> = args
            .get("image_paths")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let build_attachments = |working_dir: &str, extras: &[crate::brain::coding_agent::ExtraWorkspace]| -> Result<(Vec<CodingImage>, Vec<CodingFileRef>), String> {
            let mut imgs = Vec::new();
            for p in &image_paths {
                imgs.push(CodingAgentService::build_image_from_path(p, working_dir, extras)?);
            }
            let refs = file_paths
                .iter()
                .map(|p| CodingFileRef {
                    path: p.clone(),
                    content: None,
                    error: None,
                })
                .collect();
            Ok((imgs, refs))
        };

        if let Some(session_id) = existing_session {
            let Some(session) = CODING_AGENT.get_session(session_id) else {
                return ToolResult::standard_error("工作会话不存在，请先用 get_work_status 确认", Some("WorkSessionUnavailable"), None);
            };
            if !crate::brain::work_project_acl::global().can_control_session(&session, &context.char_id) {
                return ToolResult::standard_error(
                    "当前桌宠对该项目仅有只读权限，无法向该会话发指令；请先在工作台项目菜单中授予该桌宠操控权限",
                    Some("ProjectPermissionDenied"),
                    None,
                );
            }
            let expected_revision = args.get("expected_revision").and_then(Value::as_u64);
            let (images, file_refs) = match build_attachments(&session.working_directory, &session.extra_workspaces) {
                Ok(v) => v,
                Err(error) => return ToolResult::standard_error(&error, Some("InvalidAttachment"), None),
            };
            crate::brain::work_sessions::sync_session_context_window(&cfg, session_id);
            let actor = format!("companion:{}", context.char_id);
            let dispatch_mode = match CODING_AGENT.dispatch_companion_message(
                app.clone(),
                &context.char_id,
                session_id,
                router,
                tool_system,
                task.clone(),
                images,
                file_refs,
                max_rounds,
                delivery,
                &actor,
                expected_revision,
            ) {
                Ok(mode) => mode,
                Err(error) => return ToolResult::standard_error(&error, Some("WorkContinuationFailed"), None),
            };
            let queued = dispatch_mode != "started";
            let watch = work_supervisor::global().register_or_update(
                &context.char_id,
                session_id,
                objective,
                requested_autonomy,
                max_auto_turns,
                false,
                Some("turn_sent"),
                Some(&format!("续发指令：{}", task.chars().take(180).collect::<String>())),
            );
            let _ = app.emit(
                "coding:companion_instruction",
                json!({
                    "session_id": session_id,
                    "content": task,
                    "guided": dispatch_mode == "steered",
                    "delivery": dispatch_mode,
                    "actor": actor,
                }),
            );
            let msg = match dispatch_mode {
                "steered" => "后续指令已作为高优引导排入原工作会话，工作侧将在下一次决策边界立即读取；尚不代表已经执行完成。",
                "queued" => "后续指令已加入原工作会话排队队列，将在当前轮结束后自动接力执行。",
                _ => "已在原工作会话中发出新一轮指令并开始执行。",
            };
            return ToolResult::standard_success(
                msg,
                Some(json!({
                    "session_id": session_id,
                    "char_id": session.char_id,
                    "lead_char_id": watch.char_id,
                    "actor": actor,
                    "revision": CODING_AGENT.session_revision(session_id).unwrap_or(session.revision),
                    "delivery": dispatch_mode,
                    "queued": queued,
                    "created": false,
                    "watch": {
                        "autonomy_mode": watch.autonomy_mode.as_str(),
                        "status": watch.status.as_str(),
                        "total_turns": watch.total_turns,
                        "auto_turns_used": watch.auto_turns_used,
                        "max_auto_turns": watch.max_auto_turns,
                    },
                })),
            );
        }

        let requested_directory = args.get("working_directory").and_then(Value::as_str).unwrap_or("");
        let requested_project_name = args.get("project_name").and_then(Value::as_str);
        let created_workspace = requested_directory.trim().is_empty();
        let working_directory = match crate::utils::workspace::resolve_delegated_workspace(
            requested_directory,
            cfg.default_workspace.as_deref(),
            requested_project_name,
        ) {
            Ok(directory) => directory,
            Err(error) => return ToolResult::standard_error(&error, Some("WorkspaceUnavailable"), None),
        };
        if !created_workspace
            && !crate::brain::work_project_acl::global().can_control(&working_directory, &context.char_id)
        {
            return ToolResult::standard_error(
                "当前桌宠对该项目仅有只读权限，无法在该项目下发起新任务；请先在工作台项目菜单中为该桌宠开启操控权限",
                Some("ProjectPermissionDenied"),
                None,
            );
        }
        let resolved_project_name = resolve_delegated_project_title(
            created_workspace,
            &working_directory,
            requested_project_name,
        );

        let level = context.access_level.unwrap_or_else(|| crate::tools::types::AgentAccessLevel::from_str(&cfg.tools.access_level));
        let permission = match level {
            crate::tools::types::AgentAccessLevel::FullControl => "full_access",
            crate::tools::types::AgentAccessLevel::ReadOnly => "read_only",
            _ => "workspace_write",
        };
        // 桌宠委派新建项目时自动获得该项目的操控权限
        if created_workspace {
            crate::brain::work_project_acl::global().grant(
                &working_directory,
                &context.char_id,
                crate::brain::work_project_acl::GrantSource::AutoDelegated,
            );
        }
        // 创建工作会话：复用 create_work_session 以正确继承活跃工作模型、推理档位与上下文窗口
        let mut session = crate::brain::work_sessions::create_work_session(
            &context.char_id, &working_directory, &mode, None, &cfg, None, Some(permission),
        );
        let session_id = session.session_id.clone();
        if let Some(title) = resolved_project_name.as_deref() {
            match CODING_AGENT.rename_session(&session_id, title) {
                Ok(updated) => session = updated,
                Err(error) => {
                    CODING_AGENT.delete_session(&session_id);
                    if created_workspace {
                        crate::brain::work_project_acl::global().remove_project(&working_directory);
                        let _ = std::fs::remove_dir(&working_directory);
                    }
                    return ToolResult::standard_error(
                        &format!("派发失败：无法设置项目名称：{error}"),
                        Some("DelegateTitleFailed"),
                        None,
                    );
                }
            }
        }
        if let Err(e) = CODING_AGENT.mark_delegated_by_companion(&session_id) {
            CODING_AGENT.delete_session(&session_id);
            if created_workspace {
                crate::brain::work_project_acl::global().remove_project(&working_directory);
                let _ = std::fs::remove_dir(&working_directory);
            }
            return ToolResult::standard_error(
                &format!("派发失败：无法标记任务来源：{e}"),
                Some("DelegateSourceFailed"),
                None,
            );
        }
        let (images, file_refs) = match build_attachments(&session.working_directory, &session.extra_workspaces) {
            Ok(v) => v,
            Err(error) => {
                CODING_AGENT.delete_session(&session_id);
                if created_workspace {
                    crate::brain::work_project_acl::global().remove_project(&working_directory);
                    let _ = std::fs::remove_dir(&working_directory);
                }
                return ToolResult::standard_error(&error, Some("InvalidAttachment"), None);
            }
        };
        if args.get("plan_mode").and_then(Value::as_bool) == Some(true) {
            let _ = CODING_AGENT.set_plan_mode_for_session(&context.char_id, &session_id, true);
        }
        let task_for_watch = task.clone();
        let actor = format!("companion:{}", context.char_id);
        match CODING_AGENT.send_message_as_actor(
            app.clone(),
            session_id.clone(),
            router,
            tool_system,
            task,
            images,
            file_refs,
            max_rounds,
            false,
            false,
            Some(actor),
        ) {
            Ok(()) => {
                let watch = work_supervisor::global().register_or_update(
                    &context.char_id,
                    &session_id,
                    Some(objective.unwrap_or(&task_for_watch)),
                    Some(requested_autonomy.unwrap_or(AutonomyMode::AutoIterate)),
                    max_auto_turns,
                    false,
                    Some("dispatched"),
                    Some(&format!("第1轮派发：{}", task_for_watch.chars().take(180).collect::<String>())),
                );
                let session_title = CODING_AGENT
                    .get_session(&session_id)
                    .map(|s| s.title)
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| session.title.clone());
                // 广播给前端（工作面板可感知新任务）
                let _ = tauri::Emitter::emit(
                    &app,
                    "work:delegated",
                    json!({
                        "session_id": session_id,
                        "char_id": context.char_id,
                        "title": session_title,
                        "project_name": resolved_project_name,
                        "working_directory": session.working_directory,
                        "mode": session.mode,
                        "delegated_by_companion": true,
                    }),
                );
                let toast_message = match resolved_project_name.as_deref() {
                    Some(name) => format!("任务「{name}」已经开始，是否打开办公页？"),
                    None => "任务已经开始，是否打开办公页？".to_string(),
                };
                let _ = tauri::Emitter::emit(&app, "toast:show", json!({
                    "message": toast_message, "type": "info", "duration": 0,
                    "key": format!("delegated-start:{session_id}"), "character_id": context.char_id,
                    "action": { "kind": "open_work_session", "sessionId": session_id,
                        "label": "打开", "cancelLabel": "取消" }
                }));
                let success_message = match resolved_project_name.as_deref() {
                    Some(name) => format!("任务已派发给工作智能体（项目「{name}」，会话 {session_id}），正在后台执行并已开启持续关注。用 get_work_status 查看过程/产物；发第 2、3…N 轮指令请传本 session_id 调用 delegate_to_work_agent；回答提问/批方案/取消请用 control_work_session。"),
                    None => format!("任务已派发给工作智能体（会话 {session_id}），正在后台执行并已开启持续关注。用 get_work_status 查看过程/产物；发第 2、3…N 轮指令请传本 session_id 调用 delegate_to_work_agent；回答提问/批方案/取消请用 control_work_session。"),
                };
                ToolResult::standard_success(
                    &success_message,
                    Some(json!({
                        "session_id": session_id,
                        "title": session_title,
                        "project_name": resolved_project_name,
                        "working_directory": session.working_directory,
                        "mode": session.mode,
                        "delegated_by_companion": true,
                        "watch": {
                            "autonomy_mode": watch.autonomy_mode.as_str(),
                            "status": watch.status.as_str(),
                            "max_auto_turns": watch.max_auto_turns,
                        },
                    })),
                )
            }
            Err(e) => {
                // 首条消息未启动时清理空会话与自动创建的空目录；不递归删除任何文件。
                CODING_AGENT.delete_session(&session_id);
                if created_workspace { let _ = std::fs::remove_dir(&working_directory); }
                ToolResult::standard_error(
                    &format!("派发失败：{e}"),
                    Some("DelegateFailed"),
                    None,
                )
            }
        }
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::Shell
    }

    fn always_load(&self) -> bool {
        true
    }

    fn search_hint(&self) -> &str {
        "delegate work task agent coding"
    }
}

// ===== get_work_status =====

/// 查询工作智能体会话状态。
pub struct GetWorkStatusTool;

impl GetWorkStatusTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GetWorkStatusTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for GetWorkStatusTool {
    fn name(&self) -> &str {
        "get_work_status"
    }

    fn description(&self) -> &str {
        "Inspect work-agent sessions owned by this companion. Omit session_id to list recent sessions with live stage, todo progress, pending questions/plans, deliverables count and supervision state. With session_id, choose detail='overview' (default: live status, stage, goal, todos, pending question, pending plan draft, deliverables, background jobs, supervision watch and final_summary), 'timeline' (adds turn-by-turn history, tool summaries and changed files), 'artifacts' (adds recorded delivery snapshots and diffs), or 'all'. Set include_details=true for full unclipped summary/plan text. Preserve actual verification status and blockers when reporting to the user."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "查看当前角色名下的工作智能体会话与过程详情。省略 session_id 列出最近会话（含实时阶段、待办进度、是否卡在提问或待批方案、产物数与监工状态）。传入 session_id 时支持 detail=overview（默认：完整状态、目标、待办清单、挂起提问及选项、待批方案草案、产物路径、子任务、监工状态与最终总结）、timeline（附带第 1/2/3…N 轮对话与工具成败/改动文件轨迹）、artifacts（附带交付物快照与 diff 摘要）或 all；include_details=true 可读完整未截断总结。向用户汇报时保留真实结果、验证与阻塞，不擅自美化。",
            "ja" => "作業エージェントのセッション状態と進捗を詳しく確認する。session_id 省略時は最近のセッション一覧（進捗・質問待ち・計画案・成果物数・監視状態を含む）。session_id 指定時は detail=overview|timeline|artifacts|all で段階的に確認でき、include_details=true で要約全文を取得できます。",
            _ => self.description(),
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "那个任务进度如何\n它做到哪一步了\n工作智能体在干嘛\n看看工作过程和产出文件\n检查工作侧有没有卡在提问",
            "en" => "how's that task going\nwhat's the progress\nwhat is the work agent doing\ncheck work timeline and artifacts\nis there a pending question",
            "ja" => "あのタスクの進捗は\nどこまで進んだ\n作業の状況と成果物を見て",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "session_id": {"type": "string", "description": "Optional session ID to inspect one session in detail"},
                "detail": {"type": "string", "enum": ["overview", "timeline", "artifacts", "all"], "description": "Inspection depth for a single session (default overview). Use timeline to read multi-turn instructions/tool summaries, artifacts to inspect deliveries/diffs."},
                "turn_limit": {"type": "integer", "minimum": 1, "maximum": 20, "description": "Max recent turns to return when detail includes timeline (default 8)."},
                "turn_offset": {"type": "integer", "minimum": 0, "description": "Offset from the latest turn for pagination when detail includes timeline (default 0)."},
                "include_details":{"type":"boolean","description":"Return the complete summary and plan draft instead of bounded previews; default false"}
            }
        })
    }

    fn parameters_schema_in(&self, lang: &str) -> Value {
        match lang {
            "zh" => json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "可选的完整会话 ID（查单个会话）"},
                    "detail": {"type": "string", "enum": ["overview", "timeline", "artifacts", "all"], "description": "查看深度（默认 overview）：timeline 返回最近多轮指令/助手回复/工具成败与改动文件，artifacts 返回交付物快照与 diff 摘要，all 全部返回。"},
                    "turn_limit": {"type": "integer", "minimum": 1, "maximum": 20, "description": "timeline 返回的最近轮数（默认 8，最多 20）"},
                    "turn_offset": {"type": "integer", "minimum": 0, "description": "timeline 从最新一轮往回跳过的轮数（默认 0，用于翻页）"},
                    "include_details":{"type":"boolean","description":"读取完整未截断总结与方案；默认返回有界预览，验证、产物和剩余工作始终保留"}
                }
            }),
            "ja" => json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "任意のセッション ID（1件取得）"},
                    "detail": {"type": "string", "enum": ["overview", "timeline", "artifacts", "all"], "description": "詳細レベル（既定 overview）"},
                    "turn_limit": {"type": "integer", "minimum": 1, "maximum": 20, "description": "timeline で取得する直近ターン数（既定 8）"},
                    "turn_offset": {"type": "integer", "minimum": 0, "description": "timeline のページング用オフセット（既定 0）"},
                    "include_details":{"type":"boolean","description":"要約と計画案の全文を取得。既定は有界プレビュー"}
                }
            }),
            _ => self.parameters_schema(),
        }
    }

    async fn validate_input(&self, input: &Value, _ctx: &ToolUseContext) -> ValidationResult {
        if let Some(detail) = input.get("detail").and_then(Value::as_str) {
            if !matches!(detail, "overview" | "timeline" | "artifacts" | "all") {
                return ValidationResult::failure("detail 只能是 overview、timeline、artifacts 或 all", 2);
            }
        }
        ValidationResult::success(None)
    }

    async fn check_permissions(&self, _input: &Value, _ctx: &ToolUseContext) -> PermissionResult {
        PermissionResult::allow()
    }

    async fn call(&self, args: Value, context: &ToolUseContext) -> ToolResult {
        let sessions = CODING_AGENT.list_sessions();
        let acl = crate::brain::work_project_acl::global();
        // 所有项目默认对桌宠只读可见；返回每条会话对该桌宠的 access（control / read_only）与当前值班监工。
        if let Some(sid) = args.get("session_id").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            let detail = CODING_AGENT.get_session(sid);
            match detail.as_ref() {
                Some(s) => {
                    let access = acl.access_for_session(s, &context.char_id);
                    let project_path = crate::brain::work_project_acl::project_path_for_session(s);
                    let project_controllers = acl.controllers_for(project_path);
                    let view_mode = args.get("detail").and_then(Value::as_str).unwrap_or("overview");
                    let full_summary = full_work_summary(s);
                    let include_details = args["include_details"].as_bool().unwrap_or(false);
                    let summary_truncated = !include_details && full_summary.as_ref().is_some_and(|summary| summary.chars().count() > 4000);
                    let final_summary = if include_details { full_summary } else { latest_work_summary(s) };
                    let stage = CODING_AGENT.session_stage(&s.session_id).map(|st| st.as_str()).unwrap_or("idle");
                    let pending_question = crate::brain::work_question::global_work_question_registry().pending_for(&s.session_id);
                    let pending_plan_draft = CODING_AGENT.pending_plan_draft(&s.session_id).map(|plan| {
                        if include_details { plan } else { plan.chars().take(1600).collect() }
                    });
                    let todos_done = s.work_todos.iter().filter(|t| t.is_completed()).count();
                    let todos_total = s.work_todos.len();
                    let watch = work_supervisor::global().get(&s.session_id);
                    let lead_char_id = watch
                        .as_ref()
                        .map(|w| w.char_id.as_str())
                        .unwrap_or(s.char_id.as_str());
                    let background_jobs: Vec<Value> = crate::brain::work_jobs::global_work_job_registry()
                        .list_for(&s.session_id)
                        .into_iter()
                        .take(8)
                        .map(|job| job.summary())
                        .collect();
                    let message = match (&pending_question, &pending_plan_draft, &final_summary) {
                        (Some(q), _, _) => format!(
                            "会话「{}」正在等待回答提问（权限：{}，question_id={}）：{}；{}",
                            s.title,
                            access.as_str(),
                            q.question_id,
                            q.question.chars().take(100).collect::<String>(),
                            if access.can_control() {
                                "可用 control_work_session(action=\"answer_question\") 回答。"
                            } else {
                                "当前桌宠对该项目仅只读，请提示用户处理或授予操控权。"
                            }
                        ),
                        (_, Some(_), _) => format!(
                            "会话「{}」已产出待批准方案（权限：{}）；{}",
                            s.title,
                            access.as_str(),
                            if access.can_control() {
                                "查看 pending_plan_draft 后可用 control_work_session(action=\"approve_plan\") 放行或发下一轮修改。"
                            } else {
                                "当前桌宠对该项目仅只读，可向用户汇报方案内容。"
                            }
                        ),
                        (_, _, Some(_)) => format!(
                            "会话「{}」状态：{}（权限：{}，stage={}，待办 {}/{}）；本轮总结见 final_summary。",
                            s.title, status_text(s.status), access.as_str(), stage, todos_done, todos_total
                        ),
                        _ => format!(
                            "会话「{}」状态：{}（权限：{}，stage={}，待办 {}/{}），尚无可返回的工作总结。",
                            s.title, status_text(s.status), access.as_str(), stage, todos_done, todos_total
                        ),
                    };
                    let mut payload = json!({
                        "session_id": s.session_id,
                        "title": s.title,
                        "status": status_text(s.status),
                        "stage": stage,
                        "access": access.as_str(),
                        "can_control": access.can_control(),
                        "project_controllers": project_controllers,
                        "revision": s.revision,
                        "participants": s.participants,
                        "lead_char_id": lead_char_id,
                        "mode": s.mode,
                        "permission": s.permission,
                        "working_directory": s.working_directory,
                        "updated_at": s.updated_at,
                        "message_count": s.message_count(),
                        "delegated_by_companion": s.delegated_by_companion,
                        "goal": s.goal,
                        "goal_status": s.goal_status,
                        "plan_mode": s.plan_mode,
                        "pending_plan_draft": pending_plan_draft,
                        "work_todos": s.work_todos,
                        "todos_done": todos_done,
                        "todos_total": todos_total,
                        "pending_question": pending_question,
                        "input_queue_count": s.input_queue.items.len(),
                        "deliverables": s.deliverables,
                        "resume_available": s.resume_available,
                        "final_summary": final_summary,
                        "summary_truncated": summary_truncated,
                        "task": work_task_without_duplicate_summary(&json!(
                            crate::brain::work_jobs::global_work_job_registry().foreground(&s.session_id))),
                        "background_jobs": background_jobs,
                        "watch": watch,
                    });
                    if matches!(view_mode, "timeline" | "all") {
                        let turn_limit = args.get("turn_limit").and_then(Value::as_u64).unwrap_or(8) as usize;
                        let turn_offset = args.get("turn_offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                        payload["recent_turns"] = CODING_AGENT
                            .recent_turns_view(&s.session_id, turn_limit, turn_offset)
                            .unwrap_or_else(|| json!({}));
                    }
                    if matches!(view_mode, "artifacts" | "all") {
                        let deliveries: Vec<Value> = crate::brain::work_artifacts::list_deliveries(&s.session_id)
                            .unwrap_or_default()
                            .into_iter()
                            .take(6)
                            .map(|d| json!({
                                "delivery_id": d.id,
                                "task_id": d.task_id,
                                "revision": d.revision,
                                "status": d.result.status,
                                "artifact_ids": d.artifact_ids,
                                "artifacts": d.result.artifacts,
                                "verification_count": d.result.verification.len(),
                                "remaining_work": d.result.remaining_work,
                                "changes": d.changes.iter().take(12).map(|c| json!({
                                    "path": c.path,
                                    "diff_preview": c.diff.chars().take(600).collect::<String>(),
                                })).collect::<Vec<_>>(),
                            }))
                            .collect();
                        payload["deliveries"] = json!(deliveries);
                    }
                    ToolResult::standard_success(&message, Some(payload))
                }
                None => ToolResult::standard_error("会话不存在", Some(&format!("未找到 {sid}")), None),
            }
        } else {
            let mut recent: Vec<_> = sessions.into_iter().collect();
            recent.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
            recent.truncate(12);
            let arr: Vec<Value> = recent
                .iter()
                .map(|s| {
                    let access = acl.access_for_session(s, &context.char_id);
                    let project_path = crate::brain::work_project_acl::project_path_for_session(s);
                    let stage = CODING_AGENT.session_stage(&s.session_id).map(|st| st.as_str()).unwrap_or("idle");
                    let has_q = crate::brain::work_question::global_work_question_registry()
                        .pending_for(&s.session_id)
                        .is_some();
                    let has_plan = CODING_AGENT.pending_plan_draft(&s.session_id).is_some();
                    let todos_done = s.work_todos.iter().filter(|t| t.is_completed()).count();
                    let watch = work_supervisor::global().get(&s.session_id);
                    json!({
                        "session_id": s.session_id,
                        "title": s.title,
                        "status": status_text(s.status),
                        "stage": stage,
                        "access": access.as_str(),
                        "can_control": access.can_control(),
                        "project_controllers": acl.controllers_for(project_path),
                        "revision": s.revision,
                        "participants": s.participants,
                        "lead_char_id": watch.as_ref().map(|w| w.char_id.as_str()).unwrap_or(s.char_id.as_str()),
                        "working_directory": s.working_directory,
                        "updated_at": s.updated_at,
                        "delegated_by_companion": s.delegated_by_companion,
                        "has_final_summary": latest_work_summary(s).is_some(),
                        "todos_done": todos_done,
                        "todos_total": s.work_todos.len(),
                        "has_pending_question": has_q,
                        "has_pending_plan": has_plan,
                        "deliverables_count": s.deliverables.len(),
                        "watch_status": watch.as_ref().map(|w| w.status.as_str()),
                        "auto_turns_used": watch.as_ref().map(|w| w.auto_turns_used),
                        "max_auto_turns": watch.as_ref().map(|w| w.max_auto_turns),
                    })
                })
                .collect();
            ToolResult::standard_success(
                &format!("共 {} 个工作会话（最近，未授权项目仅只读）", arr.len()),
                Some(json!({ "sessions": arr })),
            )
        }
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    /// 权限风险等级：读取本地文件 / 持久化数据，无写入
    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::FsRead
    }

    fn always_load(&self) -> bool {
        true
    }

    fn search_hint(&self) -> &str {
        "work status session progress timeline artifacts"
    }
}

// ===== control_work_session =====

/// 陪伴侧对工作会话的全生命周期控制工具：回答提问、批准/退出计划模式、取消、恢复、设置目标、调整监工模式。
pub struct ControlWorkSessionTool;

impl ControlWorkSessionTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ControlWorkSessionTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for ControlWorkSessionTool {
    fn name(&self) -> &str {
        "control_work_session"
    }

    fn description(&self) -> &str {
        "Control an existing work-agent session owned by this companion across its full lifecycle. Supported actions: 'answer_question' (answer a pending work_ask_user question when the user already supplied the answer/constraint; escalate subjective choices or new permissions to the user instead), 'approve_plan' (approve the pending plan draft and start execution), 'exit_plan' (turn off plan mode), 'cancel' (stop a running or off-track session), 'resume' (continue a paused/canceled session when resume_available is true), 'set_goal' (update or clear the session goal), and 'configure_watch' (set supervision autonomy_mode, max_auto_turns or objective)."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "全生命周期控制当前角色名下的工作会话。支持 action：answer_question（回答工作侧挂起的 work_ask_user 提问——仅限用户已明确交代的约束或客观信息，涉及新授权或用户主观取舍仍应先问用户）、approve_plan（批准待批方案并立即开始执行）、exit_plan（退出计划模式）、cancel（叫停运行中或跑偏的任务）、resume（恢复可续跑的中断会话）、set_goal（设置或清空会话持久目标）、configure_watch（开启/暂停主动监工、调整 autonomy_mode / max_auto_turns / objective）。",
            "ja" => "このコンパニオンが所有する作業セッションを制御する。action: answer_question（質問回答）、approve_plan（計画承認）、exit_plan（計画モード終了）、cancel（中止）、resume（再開）、set_goal（目標更新）、configure_watch（監視設定）。",
            _ => self.description(),
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "帮工作侧回答那个问题\n批准刚才的工作方案\n取消那个后台任务\n恢复刚才中断的任务\n让桌宠盯着这个工作会话",
            "en" => "answer the work agent's question\napprove the work plan\ncancel that running work session\nresume the stopped task\nsupervise this work session",
            "ja" => "作業側の質問に答えて\n作業計画を承認して\n実行中の作業を中止して\n中断した作業を再開して",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "session_id": {"type": "string", "description": "Full work session ID owned by this companion."},
                "action": {"type": "string", "enum": ["answer_question", "approve_plan", "exit_plan", "cancel", "resume", "set_goal", "configure_watch"], "description": "Lifecycle control action to perform."},
                "question_id": {"type": "integer", "description": "For answer_question: optional question_id (defaults to the active pending question of session_id)."},
                "selected": {"type": "array", "items": {"type": "string"}, "description": "For answer_question: exact option label(s) chosen from pending_question.options."},
                "custom": {"type": "string", "description": "For answer_question: free-text answer or supplemental clarification."},
                "goal": {"type": "string", "description": "For set_goal: new goal text (empty or omitted clears the goal)."},
                "autonomy_mode": {"type": "string", "enum": ["auto_iterate", "observe_only", "paused"], "description": "For configure_watch: supervision autonomy mode."},
                "max_auto_turns": {"type": "integer", "minimum": 0, "maximum": 6, "description": "For configure_watch: max autonomous follow-up turns (0..=6)."},
                "objective": {"type": "string", "description": "For configure_watch: overarching multi-turn acceptance objective."}
            },
            "required": ["session_id", "action"]
        })
    }

    fn parameters_schema_in(&self, lang: &str) -> Value {
        match lang {
            "zh" => json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "当前角色名下的完整工作会话 ID"},
                    "action": {"type": "string", "enum": ["answer_question", "approve_plan", "exit_plan", "cancel", "resume", "set_goal", "configure_watch"], "description": "控制动作"},
                    "question_id": {"type": "integer", "description": "answer_question 用：可选的提问 ID（省略则自动匹配该会话当前挂起的问题）"},
                    "selected": {"type": "array", "items": {"type": "string"}, "description": "answer_question 用：选中的候选选项标签（需与 pending_question.options.label 一致）"},
                    "custom": {"type": "string", "description": "answer_question 用：自由填写的回答或补充说明"},
                    "goal": {"type": "string", "description": "set_goal 用：新的会话目标（空串或省略表示清除目标）"},
                    "autonomy_mode": {"type": "string", "enum": ["auto_iterate", "observe_only", "paused"], "description": "configure_watch 用：监工模式"},
                    "max_auto_turns": {"type": "integer", "minimum": 0, "maximum": 6, "description": "configure_watch 用：自主追发轮次上限（0~6）"},
                    "objective": {"type": "string", "description": "configure_watch 用：跨多轮总验收目标"}
                },
                "required": ["session_id", "action"]
            }),
            _ => self.parameters_schema(),
        }
    }

    async fn validate_input(&self, input: &Value, _ctx: &ToolUseContext) -> ValidationResult {
        if !input.get("session_id").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()) {
            return ValidationResult::failure("session_id 是必填项且不能为空", 2);
        }
        let Some(action) = input.get("action").and_then(Value::as_str) else {
            return ValidationResult::failure("action 是必填项", 2);
        };
        if !matches!(
            action,
            "answer_question" | "approve_plan" | "exit_plan" | "cancel" | "resume" | "set_goal" | "configure_watch"
        ) {
            return ValidationResult::failure("不支持的 action", 2);
        }
        if action == "answer_question" {
            let has_selected = input
                .get("selected")
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.iter().any(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())));
            let has_custom = input
                .get("custom")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            if !has_selected && !has_custom {
                return ValidationResult::failure("answer_question 需要至少提供 selected 或 custom", 2);
            }
        }
        if action == "configure_watch" {
            if let Some(mode) = input.get("autonomy_mode").and_then(Value::as_str) {
                if AutonomyMode::from_str(mode).is_none() {
                    return ValidationResult::failure("autonomy_mode 只能是 auto_iterate、observe_only 或 paused", 2);
                }
            }
        }
        ValidationResult::success(Some(input.clone()))
    }

    async fn check_permissions(&self, _input: &Value, _ctx: &ToolUseContext) -> PermissionResult {
        PermissionResult::allow()
    }

    async fn call(&self, args: Value, context: &ToolUseContext) -> ToolResult {
        let session_id = args["session_id"].as_str().unwrap_or("").trim().to_string();
        let action = args["action"].as_str().unwrap_or("");
        let Some(session) = CODING_AGENT.get_session(&session_id) else {
            return ToolResult::standard_error("工作会话不存在，请先用 get_work_status 确认", Some("WorkSessionUnavailable"), None);
        };
        if !crate::brain::work_project_acl::global().can_control_session(&session, &context.char_id) {
            return ToolResult::standard_error(
                "当前桌宠对该项目仅有只读权限，无法执行操控动作；请先在工作台项目菜单中为该桌宠开启操控权限",
                Some("ProjectPermissionDenied"),
                None,
            );
        }

        match action {
            "answer_question" => {
                let registry = crate::brain::work_question::global_work_question_registry();
                let pending = registry.pending_for(&session_id);
                let Some(req) = pending else {
                    return ToolResult::standard_error("该工作会话当前没有待回答的问题", Some("NoPendingQuestion"), None);
                };
                let Some(app) = APP_HANDLE.read().clone() else {
                    return ToolResult::standard_error("后端未初始化，无法回答工作会话问题", Some("WorkAgentUnavailable"), None);
                };
                let state = app.state::<Arc<AppState>>();
                if let Some(qid) = args.get("question_id").and_then(Value::as_u64) {
                    if qid != req.question_id {
                        return ToolResult::standard_error(
                            &format!("question_id={qid} 与当前挂起问题（{}）不匹配", req.question_id),
                            Some("QuestionIdMismatch"),
                            None,
                        );
                    }
                }
                let selected: Vec<String> = args
                    .get("selected")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let custom = args
                    .get("custom")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let answer = crate::brain::work_question::WorkQuestionAnswer { selected, custom };
                if let Err(error) = crate::brain::work_sessions::respond_work_question(
                    app.clone(),
                    state.inner(),
                    req.question_id,
                    answer.clone(),
                ) {
                    return ToolResult::standard_error(&error, Some("AnswerQuestionFailed"), None);
                }
                crate::brain::work_notices::global().clear_attention_callback(&session_id);
                work_supervisor::global().record_milestone(
                    &session_id,
                    "question_answered",
                    &format!("回答提问「{}」→ {}", req.question.chars().take(60).collect::<String>(), answer.render()),
                );
                ToolResult::standard_success(
                    "已将回答交回工作会话，工作智能体将继续执行。",
                    Some(json!({"session_id": session_id, "question_id": req.question_id, "rendered": answer.render()})),
                )
            }
            "approve_plan" => {
                if CODING_AGENT.pending_plan_draft(&session_id).is_none() {
                    return ToolResult::standard_error("该会话当前没有待批准的方案草案", Some("NoPendingPlan"), None);
                }
                let Some(app) = APP_HANDLE.read().clone() else {
                    return ToolResult::standard_error("后端未初始化，无法批准工作方案", Some("WorkAgentUnavailable"), None);
                };
                let state = app.state::<Arc<AppState>>();
                let Some(router) = state.model_router.read().clone() else {
                    return ToolResult::standard_error("模型路由未初始化", Some("RouterUnavailable"), None);
                };
                let cfg = state.config.read().get_all();
                crate::brain::work_sessions::sync_session_context_window(&cfg, &session_id);
                let max_rounds = cfg.tools.max_coding_rounds as usize;
                let actor = format!("companion:{}", context.char_id);
                match CODING_AGENT.send_message_as_actor(
                    app.clone(),
                    session_id.clone(),
                    router,
                    state.tool_system.clone(),
                    "/plan approve".into(),
                    Vec::new(),
                    Vec::new(),
                    max_rounds,
                    false,
                    false,
                    Some(actor),
                ) {
                    Ok(()) => {
                        crate::brain::work_notices::global().clear_session_alerts(&context.char_id, &session_id);
                        work_supervisor::global().register_or_update(
                            &context.char_id,
                            &session_id,
                            None,
                            None,
                            None,
                            false,
                            Some("plan_approved"),
                            Some("批准方案并启动执行"),
                        );
                        ToolResult::standard_success(
                            "已批准方案，工作智能体开始按方案执行。",
                            Some(json!({"session_id": session_id, "action": "approve_plan"})),
                        )
                    }
                    Err(error) => ToolResult::standard_error(&error, Some("ApprovePlanFailed"), None),
                }
            }
            "exit_plan" => match CODING_AGENT.set_plan_mode_for_session(&context.char_id, &session_id, false) {
                Ok(msg) => ToolResult::standard_success(&msg, Some(json!({"session_id": session_id, "plan_mode": false}))),
                Err(error) => ToolResult::standard_error(&error, Some("ExitPlanFailed"), None),
            },
            "cancel" => {
                let canceled = CODING_AGENT.cancel(&session_id);
                work_supervisor::global().record_milestone(&session_id, "canceled", "由桌宠叫停任务");
                work_supervisor::global().set_status(
                    &session_id,
                    WatchStatus::Stopped,
                    Some("canceled_by_companion_tool".into()),
                    None,
                );
                let msg = if canceled {
                    "已叫停运行中的工作会话。"
                } else {
                    "该工作会话当前未在运行，已停止后续监工。"
                };
                ToolResult::standard_success(msg, Some(json!({"session_id": session_id, "canceled": canceled})))
            }
            "resume" => {
                let Some(app) = APP_HANDLE.read().clone() else {
                    return ToolResult::standard_error("后端未初始化，无法恢复工作会话", Some("WorkAgentUnavailable"), None);
                };
                let state = app.state::<Arc<AppState>>();
                let Some(router) = state.model_router.read().clone() else {
                    return ToolResult::standard_error("模型路由未初始化", Some("RouterUnavailable"), None);
                };
                let cfg = state.config.read().get_all();
                crate::brain::work_sessions::sync_session_context_window(&cfg, &session_id);
                let max_rounds = cfg.tools.max_coding_rounds as usize;
                match CODING_AGENT.resume(
                    app.clone(),
                    session_id.clone(),
                    router,
                    state.tool_system.clone(),
                    max_rounds,
                ) {
                    Ok(()) => {
                        work_supervisor::global().register_or_update(
                            &context.char_id,
                            &session_id,
                            None,
                            None,
                            None,
                            false,
                            Some("resumed"),
                            Some("恢复中断的工作会话"),
                        );
                        ToolResult::standard_success(
                            "已恢复该工作会话继续执行。",
                            Some(json!({"session_id": session_id, "action": "resume"})),
                        )
                    }
                    Err(error) => ToolResult::standard_error(&error, Some("ResumeFailed"), None),
                }
            }
            "set_goal" => {
                let goal = args.get("goal").and_then(Value::as_str);
                match CODING_AGENT.set_goal_for_session(&context.char_id, &session_id, goal) {
                    Ok(msg) => {
                        if let Some(obj) = goal.map(str::trim).filter(|g| !g.is_empty()) {
                            work_supervisor::global().register_or_update(
                                &context.char_id,
                                &session_id,
                                Some(obj),
                                None,
                                None,
                                false,
                                Some("progress"),
                                Some(&format!("更新会话目标：{}", obj.chars().take(120).collect::<String>())),
                            );
                        }
                        ToolResult::standard_success(&msg, Some(json!({"session_id": session_id, "goal": goal})))
                    }
                    Err(error) => ToolResult::standard_error(&error, Some("SetGoalFailed"), None),
                }
            }
            "configure_watch" => {
                let mode = args
                    .get("autonomy_mode")
                    .and_then(Value::as_str)
                    .and_then(AutonomyMode::from_str);
                let max_auto = args
                    .get("max_auto_turns")
                    .and_then(Value::as_u64)
                    .map(|n| n as u32);
                let objective = args
                    .get("objective")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let watch = work_supervisor::global().register_or_update(
                    &context.char_id,
                    &session_id,
                    objective.or(session.goal.as_deref()),
                    mode,
                    max_auto,
                    false,
                    Some("progress"),
                    Some(&format!(
                        "调整监工配置：mode={}, max_auto_turns={}",
                        mode.map(|m| m.as_str()).unwrap_or("unchanged"),
                        max_auto.map(|n| n.to_string()).unwrap_or_else(|| "unchanged".into())
                    )),
                );
                ToolResult::standard_success(
                    &format!(
                        "已更新监工配置（模式：{}，状态：{}，自主轮次预算：{}/{}）。",
                        watch.autonomy_mode.as_str(),
                        watch.status.as_str(),
                        watch.auto_turns_used,
                        watch.max_auto_turns
                    ),
                    Some(json!({"session_id": session_id, "watch": watch})),
                )
            }
            _ => ToolResult::standard_error("不支持的 action", Some("UnsupportedAction"), None),
        }
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::FsWrite
    }

    fn always_load(&self) -> bool {
        true
    }

    fn search_hint(&self) -> &str {
        "work session control answer question approve plan cancel resume watch supervise"
    }
}

/// 把需要用户知道的事交给陪伴角色，由 TA 以角色口吻转告。
///
/// 只登记事实，不生成文案、不直投气泡——文案由陪伴角色在它自己的主动交互
/// 流程里生成（人设、语气、反重复都在那儿），否则角色一开口就不像自己。
pub struct NotifyCompanionTool;

impl NotifyCompanionTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for NotifyCompanionTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for NotifyCompanionTool {
    fn name(&self) -> &str {
        "notify_companion"
    }

    fn description(&self) -> &str {
        "Hand something to your companion persona so it tells the user in the character's own voice. Use it for key findings, real blockers and decisions the user needs to make. Use it once per key milestone or real blocker. For every user office session, including manually started sessions, its companion proactively relays key callbacks even when the work page is visible. Do not send routine per-step chatter."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "把需要用户知道的事交给你的陪伴人格，由 TA 以角色口吻转告用户。用于用户应该知道的关键发现、卡点和需要拍板的事。每个关键节点或真实阻塞通知一次。所有用户办公会话（含手动发起）的关键回调都会主动转达，即使用户已打开办公页；不要每小步播报常规进度。",
            "ja" => "ユーザーが知っておくべきことをコンパニオンペルソナに渡し、キャラ口調で伝えてもらう。重要な発見、実際の障害、判断を仰ぐ事柄に使う。重要な節目や実際の障害ごとに一度通知する。手動開始も含むすべてのユーザー作業セッションの重要な通知を、画面が見えていても能動的に伝える。細かい定型の進捗は通知しない。",
            _ => self.description(),
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "通知一下她\n跟她说一声\n告诉另一个",
            "en" => "notify her\nlet her know\ntell the other one",
            "ja" => "彼女に知らせて\nあの人に伝えて\n通知して",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "title": {"type": "string", "description": "Short milestone title (e.g. 'build passing')"},
                "message": {"type": "string", "description": "What was accomplished, key results, anything the user should know"}
            },
            "required": ["message"]
        })
    }

    fn parameters_schema_in(&self, lang: &str) -> Value {
        match lang {
            "zh" => json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "里程碑短标题（如「构建通过」）"},
                    "message": {"type": "string", "description": "完成了什么、关键结果、用户需要知道的事"}
                },
                "required": ["message"]
            }),
            "ja" => json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "マイルストーンの短いタイトル（例「ビルド成功」）"},
                    "message": {"type": "string", "description": "何を達成したか、重要な結果、ユーザーが知るべきこと"}
                },
                "required": ["message"]
            }),
            _ => self.parameters_schema(),
        }
    }

    async fn validate_input(&self, input: &Value, _ctx: &ToolUseContext) -> ValidationResult {
        match input.get("message").and_then(|v| v.as_str()) {
            Some(m) if !m.trim().is_empty() => ValidationResult::success(Some(input.clone())),
            _ => ValidationResult::failure("message 是必填项且不能为空", 2),
        }
    }

    async fn check_permissions(&self, _input: &Value, _ctx: &ToolUseContext) -> PermissionResult {
        PermissionResult::allow()
    }

    async fn call(&self, args: Value, context: &ToolUseContext) -> ToolResult {
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("工作进展");
        let message = args
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if message.is_empty() {
            return ToolResult::standard_error("message 不能为空", Some("EmptyMessage"), None);
        }

        let ok = CODING_AGENT.report_work_progress(&context.session_id, title, &message);
        if !ok {
            return ToolResult::standard_error(
                "登记失败（工作会话不存在、所属角色或内容为空）",
                Some("NotifyFailed"),
                None,
            );
        }
        ToolResult::standard_success(
            "已登记，陪伴角色会用自己的口吻转告用户。\
             所有办公会话的关键回调均会主动转达，包括用户手动发起的会话。",
            None,
        )
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::Safe
    }

    fn always_load(&self) -> bool {
        true
    }

    fn search_hint(&self) -> &str {
        "notify companion report milestone progress user"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn delegate_validate_input_enforces_project_name_for_new_default_workspaces() {
        let tool = DelegateToWorkAgentTool::new();
        let ctx = ToolUseContext::default();

        // New task without explicit working_directory requires a valid project_name.
        assert!(!tool.validate_input(&json!({"task": "做两页新闻PPT"}), &ctx).await.result);
        assert!(!tool.validate_input(&json!({"task": "做两页新闻PPT", "project_name": "   "}), &ctx).await.result);
        assert!(!tool.validate_input(&json!({"task": "做两页新闻PPT", "project_name": "///..."}), &ctx).await.result);
        assert!(!tool.validate_input(&json!({"task": "做两页新闻PPT", "project_name": "CON"}), &ctx).await.result);
        assert!(!tool.validate_input(&json!({"task": "做两页新闻PPT", "project_name": 123}), &ctx).await.result);
        assert!(!tool.validate_input(&json!({"task": "做两页新闻PPT", "project_name": "新闻PPT", "working_directory": 42}), &ctx).await.result);
        assert!(tool.validate_input(&json!({"task": "做两页新闻PPT", "project_name": "今日新闻PPT"}), &ctx).await.result);

        // Explicit working_directory reuses the existing folder, so project_name is optional.
        assert!(tool.validate_input(&json!({"task": "修复登录问题", "working_directory": "G:/repo"}), &ctx).await.result);
        assert!(tool.validate_input(&json!({"task": "修复登录问题", "working_directory": "G:/repo", "project_name": "登录修复"}), &ctx).await.result);

        // Continuations reject non-empty project_name, and accept omitted / null / empty.
        assert!(tool.validate_input(&json!({"session_id": "code-1", "task": "补充一页总结"}), &ctx).await.result);
        assert!(tool.validate_input(&json!({"session_id": "code-1", "task": "补充一页总结", "project_name": null}), &ctx).await.result);
        assert!(tool.validate_input(&json!({"session_id": "code-1", "task": "补充一页总结", "project_name": ""}), &ctx).await.result);
        assert!(!tool.validate_input(&json!({"session_id": "code-1", "task": "补充一页总结", "project_name": "重命名"}), &ctx).await.result);
    }

    #[test]
    fn resolve_delegated_project_title_matches_created_folder_and_explicit_title() {
        assert_eq!(
            resolve_delegated_project_title(true, "C:/Users/demo/Documents/Vivian/今日新闻PPT", Some("今日新闻PPT")).as_deref(),
            Some("今日新闻PPT"),
        );
        // Collision disambiguation suffix `-2` stays identical between workspace folder and project title.
        assert_eq!(
            resolve_delegated_project_title(true, "C:/Users/demo/Documents/Vivian/今日新闻PPT-2", Some("今日新闻PPT")).as_deref(),
            Some("今日新闻PPT-2"),
        );
        // Fallback UUID workspace names are not copied into the session title.
        assert_eq!(
            resolve_delegated_project_title(true, "C:/Users/demo/Documents/Vivian/task-20261225-191802-abc", None),
            None,
        );
        // Explicit existing workspaces can still accept a clean custom title when supplied.
        assert_eq!(
            resolve_delegated_project_title(false, "G:/my-repo", Some("  修复\n登录/注册  ")).as_deref(),
            Some("修复 登录/注册"),
        );
        assert_eq!(resolve_delegated_project_title(false, "G:/my-repo", None), None);
    }

    #[test]
    fn delegate_schemas_expose_project_name_across_languages() {
        let tool = DelegateToWorkAgentTool::new();
        for lang in ["en", "zh", "ja"] {
            let schema = tool.parameters_schema_in(lang);
            assert!(schema["properties"].get("project_name").is_some(), "missing project_name in {lang}");
            assert!(schema["properties"].get("delivery").is_some(), "missing delivery in {lang}");
            assert!(schema["properties"].get("autonomy_mode").is_some(), "missing autonomy_mode in {lang}");
            assert!(tool.description_in(lang).contains("project_name"), "missing project_name in {lang} description");
        }
    }

    #[tokio::test]
    async fn delegate_validate_input_checks_delivery_autonomy_and_plan_mode() {
        let tool = DelegateToWorkAgentTool::new();
        let ctx = ToolUseContext::default();

        assert!(tool
            .validate_input(
                &json!({"session_id": "code-1", "task": "补充单元测试", "delivery": "steer", "autonomy_mode": "auto_iterate"}),
                &ctx
            )
            .await
            .result);
        assert!(tool
            .validate_input(
                &json!({"session_id": "code-1", "task": "排队下一轮", "delivery": "queue", "autonomy_mode": "observe_only"}),
                &ctx
            )
            .await
            .result);
        assert!(!tool
            .validate_input(&json!({"session_id": "code-1", "task": "x", "delivery": "bogus"}), &ctx)
            .await
            .result);
        assert!(!tool
            .validate_input(&json!({"session_id": "code-1", "task": "x", "autonomy_mode": "yolo"}), &ctx)
            .await
            .result);
        // plan_mode=true is only for new sessions, not continuations.
        assert!(!tool
            .validate_input(&json!({"session_id": "code-1", "task": "x", "plan_mode": true}), &ctx)
            .await
            .result);
        assert!(tool
            .validate_input(&json!({"task": "设计重构方案", "project_name": "架构重构", "plan_mode": true}), &ctx)
            .await
            .result);
        // file_paths / image_paths must be arrays of strings.
        assert!(!tool
            .validate_input(&json!({"session_id": "code-1", "task": "看图", "image_paths": "not-an-array"}), &ctx)
            .await
            .result);
    }

    #[tokio::test]
    async fn get_work_status_supports_layered_views_and_project_read_only_visibility() {
        let char_a = format!("status-a-{}", uuid::Uuid::new_v4());
        let char_b = format!("status-b-{}", uuid::Uuid::new_v4());
        let ws_a = format!("G:/test-status-a-{}", uuid::Uuid::new_v4());
        let ws_b = format!("G:/test-status-b-{}", uuid::Uuid::new_v4());
        crate::brain::work_project_acl::global().grant(
            &ws_a,
            &char_a,
            crate::brain::work_project_acl::GrantSource::AutoDelegated,
        );
        let sess_a = CODING_AGENT.create_session(&char_a, &ws_a, "standard");
        let sess_b = CODING_AGENT.create_session(&char_b, &ws_b, "standard");
        let _ = CODING_AGENT.set_goal_for_session(&char_a, &sess_a.session_id, Some("完成接口核验"));

        let tool = GetWorkStatusTool::new();
        let ctx_a = ToolUseContext::default().with_char_id(char_a.clone());

        // List mode exposes all projects (default read-only visible), with explicit access flags.
        let list_res = tool.call(json!({}), &ctx_a).await;
        assert!(list_res.success);
        let list_data = list_res.data.unwrap();
        let list_sessions = list_data["data"]["sessions"].as_array().unwrap();
        let row_a = list_sessions.iter().find(|s| s["session_id"] == sess_a.session_id).unwrap();
        let row_b = list_sessions.iter().find(|s| s["session_id"] == sess_b.session_id).unwrap();
        assert_eq!(row_a["access"], "control");
        assert_eq!(row_a["can_control"], true);
        assert_eq!(row_b["access"], "read_only");
        assert_eq!(row_b["can_control"], false);

        // Layered detail views: overview, timeline, artifacts, all.
        let overview = tool
            .call(json!({"session_id": sess_a.session_id, "detail": "overview"}), &ctx_a)
            .await;
        assert!(overview.success);
        let ov_data = overview.data.unwrap();
        let ov = &ov_data["data"];
        assert_eq!(ov["goal"], "完成接口核验");
        assert_eq!(ov["access"], "control");
        assert!(ov.get("recent_turns").is_none());
        assert!(ov.get("deliveries").is_none());

        let all = tool
            .call(json!({"session_id": sess_a.session_id, "detail": "all", "turn_limit": 5}), &ctx_a)
            .await;
        assert!(all.success);
        let all_data = all.data.unwrap();
        let all_inner = &all_data["data"];
        assert!(all_inner.get("recent_turns").is_some());
        assert!(all_inner.get("deliveries").is_some());
        assert!(all_inner.get("stage").is_some());
        assert!(all_inner.get("revision").is_some());

        // Ungranted project session is read-only visible to char_a (never hidden).
        let read_other = tool
            .call(json!({"session_id": sess_b.session_id}), &ctx_a)
            .await;
        assert!(read_other.success);
        assert_eq!(read_other.data.unwrap()["data"]["access"], "read_only");

        crate::brain::work_project_acl::global().remove_project(&ws_a);
        crate::brain::work_project_acl::global().remove_project(&ws_b);
        CODING_AGENT.delete_session(&sess_a.session_id);
        CODING_AGENT.delete_session(&sess_b.session_id);
    }

    #[tokio::test]
    async fn control_work_session_enforces_project_acl_and_multi_companion_handoff() {
        let tool = ControlWorkSessionTool::new();
        let char_a = format!("ctrl-a-{}", uuid::Uuid::new_v4());
        let char_b = format!("ctrl-b-{}", uuid::Uuid::new_v4());
        let ws_a = format!("G:/test-ctrl-a-{}", uuid::Uuid::new_v4());
        let ws_b = format!("G:/test-ctrl-b-{}", uuid::Uuid::new_v4());
        let ctx_a = ToolUseContext::default().with_char_id(char_a.clone());
        let ctx_b = ToolUseContext::default().with_char_id(char_b.clone());

        // Input validation checks.
        assert!(!tool.validate_input(&json!({"session_id": "", "action": "cancel"}), &ctx_a).await.result);
        assert!(!tool.validate_input(&json!({"session_id": "s1", "action": "unknown"}), &ctx_a).await.result);
        assert!(!tool.validate_input(&json!({"session_id": "s1", "action": "answer_question"}), &ctx_a).await.result);
        assert!(tool
            .validate_input(&json!({"session_id": "s1", "action": "answer_question", "custom": "用 Rust"}), &ctx_a)
            .await
            .result);
        assert!(!tool
            .validate_input(&json!({"session_id": "s1", "action": "configure_watch", "autonomy_mode": "invalid"}), &ctx_a)
            .await
            .result);

        let sess_a = CODING_AGENT.create_session(&char_a, &ws_a, "standard");
        let sess_b = CODING_AGENT.create_session(&char_b, &ws_b, "standard");

        // Without project ACL grant, even the creator cannot control the session (default read-only).
        let ungranted = tool
            .call(json!({"session_id": sess_a.session_id, "action": "set_goal", "goal": "无权限"}), &ctx_a)
            .await;
        assert!(!ungranted.success);

        // Grant BOTH char_a and char_b control on ws_a -> both can collaborate on sess_a!
        let acl = crate::brain::work_project_acl::global();
        acl.grant(&ws_a, &char_a, crate::brain::work_project_acl::GrantSource::AutoDelegated);
        acl.grant(&ws_a, &char_b, crate::brain::work_project_acl::GrantSource::Manual);

        // char_a still cannot control ungranted ws_b.
        let cross = tool
            .call(json!({"session_id": sess_b.session_id, "action": "set_goal", "goal": "hijack"}), &ctx_a)
            .await;
        assert!(!cross.success);

        // char_a sets goal, char_b configures watch (handoff of lead_char_id to char_b).
        let set_goal = tool
            .call(json!({"session_id": sess_a.session_id, "action": "set_goal", "goal": "跑通所有单测"}), &ctx_a)
            .await;
        assert!(set_goal.success);
        assert_eq!(
            CODING_AGENT.get_session(&sess_a.session_id).unwrap().goal.as_deref(),
            Some("跑通所有单测")
        );

        let _ = CODING_AGENT.set_plan_mode_for_session(&char_a, &sess_a.session_id, true);
        let exit_plan = tool
            .call(json!({"session_id": sess_a.session_id, "action": "exit_plan"}), &ctx_b)
            .await;
        assert!(exit_plan.success);
        assert!(!CODING_AGENT.get_session(&sess_a.session_id).unwrap().plan_mode);

        let cfg = tool
            .call(
                json!({
                    "session_id": sess_a.session_id,
                    "action": "configure_watch",
                    "autonomy_mode": "auto_iterate",
                    "max_auto_turns": 4,
                    "objective": "持续迭代直到全部单测通过"
                }),
                &ctx_b,
            )
            .await;
        assert!(cfg.success);
        let watch = work_supervisor::global().get(&sess_a.session_id).unwrap();
        assert_eq!(watch.char_id, char_b, "lead_char_id hands off to collaborating companion");
        assert_eq!(watch.max_auto_turns, 4);
        assert_eq!(watch.autonomy_mode, work_supervisor::AutonomyMode::AutoIterate);

        // Revoking char_a drops char_a back to read-only while char_b keeps control.
        assert!(acl.revoke(&ws_a, &char_a));
        assert!(!tool
            .call(json!({"session_id": sess_a.session_id, "action": "set_goal", "goal": "撤销后应失败"}), &ctx_a)
            .await
            .success);

        let no_q = tool
            .call(json!({"session_id": sess_a.session_id, "action": "answer_question", "custom": "选 A"}), &ctx_b)
            .await;
        assert!(!no_q.success);

        let cancel = tool
            .call(json!({"session_id": sess_a.session_id, "action": "cancel"}), &ctx_b)
            .await;
        assert!(cancel.success);
        assert_eq!(
            work_supervisor::global().get(&sess_a.session_id).unwrap().status,
            work_supervisor::WatchStatus::Stopped
        );

        acl.remove_project(&ws_a);
        acl.remove_project(&ws_b);
        CODING_AGENT.delete_session(&sess_a.session_id);
        CODING_AGENT.delete_session(&sess_b.session_id);
    }
}
