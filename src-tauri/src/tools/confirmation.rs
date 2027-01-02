//! 工具执行确认注册表
//!
//! 当工具需要用户确认（如文件操作、屏幕截图等隐私敏感操作）时，
//! 通过此注册表创建一个 pending request，emit 事件给前端，
//! 前端弹 toast/Modal 询问用户，用户选择后通过 Tauri command 回传结果，
//! 注册表通过 oneshot channel 恢复 await 的工具执行流程。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use tokio::sync::oneshot;

/// 单调递增的请求 ID
static NEXT_REQUEST_ID: std::sync::LazyLock<AtomicU64> = std::sync::LazyLock::new(|| {
    AtomicU64::new((chrono::Utc::now().timestamp_millis() as u64) * 1024)
});

/// pending 请求的 TTL：超过 5 分钟未响应自动清理
const PENDING_TTL: Duration = Duration::from_secs(5 * 60);

/// 发送给前端的确认请求 payload
#[derive(Debug, Clone, Serialize)]
pub struct ConfirmationRequest {
    /// 唯一请求 ID，前端回传时需要带上
    pub request_id: u64,
    /// 工具名
    pub tool: String,
    /// 工具参数（JSON）
    pub arguments: serde_json::Value,
    /// 权限询问原因（如"该工具将读取文件 /etc/hosts"）
    pub reason: String,
    /// 风险等级描述（用于前端 UI 颜色/图标区分）
    pub risk_level: ConfirmationRisk,
    /// 发起请求的角色 ID（多角色场景下前端按此路由到对应 toast 窗口）
    pub char_id: String,
    /// "always allow" 按钮的作用域：persistent（持久信任，如应用白名单）/ session（本次运行）
    pub allow_always_scope: String,
}

/// 用户对确认请求的三态响应
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationResponse {
    /// 拒绝执行
    Deny,
    /// 仅本次放行
    AllowOnce,
    /// 始终允许（open_application 持久化到信任列表，其余工具会话级放行）
    AllowAlways,
}

/// 风险等级
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationRisk {
    /// 低风险（如读取文件、列目录）
    Low,
    /// 中风险（如截屏、OCR）
    Medium,
    /// 高风险（如写入文件、编辑文件）
    High,
}

/// pending 请求条目：oneshot sender + 创建时间（用于 TTL 清理）+ 请求描述（供远程端轮询展示）
struct PendingEntry {
    sender: oneshot::Sender<ConfirmationResponse>,
    created_at: Instant,
    ttl: Duration,
    request: ConfirmationRequest,
    session: Option<String>,
}

/// 工具确认注册表
///
/// 存储 pending 的确认请求 + oneshot sender，等待前端回传结果。
/// 线程安全，可被多个工具执行流共享。
///
/// 内存保护：pending 请求带 TTL（工具系统使用配置的确认窗口期），过期请求惰性清理，
/// 惰性清理，避免用户忽略确认弹窗导致 pending 永驻内存。
pub struct ToolConfirmationRegistry {
    /// pending 请求：request_id → PendingEntry
    pending: Mutex<HashMap<u64, PendingEntry>>,
}

impl ToolConfirmationRegistry {
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// 创建一个新的确认请求
    ///
    /// 返回 `(request_id, receiver)`：
    /// - `request_id`：用于 emit 事件给前端
    /// - `receiver`：await 此 receiver 获取用户选择（Deny/AllowOnce/AllowAlways）
    ///   receiver 在 sender 被 drop 时返回 `Err`，表示用户未响应（如关闭窗口或 TTL 清理）
    pub fn create_request(&self, request: ConfirmationRequest) -> (u64, oneshot::Receiver<ConfirmationResponse>) {
        self.create_request_with_timeout(request, PENDING_TTL)
    }

    pub fn create_request_with_timeout(&self, request: ConfirmationRequest, ttl: Duration) -> (u64, oneshot::Receiver<ConfirmationResponse>) {
        self.create_scoped_request(request, ttl, None)
    }

    pub(crate) fn create_scoped_request(&self, mut request: ConfirmationRequest, ttl: Duration, session: Option<&str>) -> (u64, oneshot::Receiver<ConfirmationResponse>) {
        let id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        request.request_id = id;
        let (tx, rx) = oneshot::channel();
        // 惰性清理过期请求，避免 pending 永驻
        self.cleanup_expired_locked();
        self.pending.lock().insert(
            id,
            PendingEntry {
                sender: tx,
                created_at: Instant::now(),
                ttl,
                request,
                session: session.map(ToOwned::to_owned),
            },
        );
        (id, rx)
    }

    /// 列出所有 pending 请求（供远程端轮询展示确认 toast）
    ///
    /// 返回按创建顺序排列的请求快照，附带 request_id。
    pub fn list_pending(&self) -> Vec<ConfirmationRequest> {
        self.list_for_session(None)
    }

    pub(crate) fn list_for_session(&self, session: Option<&str>) -> Vec<ConfirmationRequest> {
        self.cleanup_expired_locked();
        let pending = self.pending.lock();
        let mut list: Vec<ConfirmationRequest> = pending
            .values()
            .filter(|entry| session.is_none() || entry.session.as_deref() == session)
            .map(|e| e.request.clone())
            .collect();
        list.sort_by_key(|r| r.request_id);
        list
    }

    /// 解决一个 pending 请求
    ///
    /// 由前端 Tauri command 调用，回传用户的三态选择：
    /// - `Deny` → 工具返回 UserDenied
    /// - `AllowOnce` → 仅本次放行，工具继续执行
    /// - `AllowAlways` → 放行并记忆（open_application 持久信任 / 其余工具会话级放行）
    /// - 请求不存在（已被超时清理或重复解决）→ 返回 false
    pub fn resolve_request(&self, request_id: u64, response: ConfirmationResponse) -> bool {
        if let Some(entry) = self.pending.lock().remove(&request_id) {
            entry.created_at.elapsed() < entry.ttl && entry.sender.send(response).is_ok()
        } else {
            false
        }
    }

    pub(crate) fn cancel_on_drop(self: &Arc<Self>, request_id: u64) -> PendingRequestGuard {
        PendingRequestGuard { registry: Arc::clone(self), request_id }
    }

    /// 取消一个 pending 请求（用于超时清理）
    ///
    /// 取消后 receiver 会收到 `Err`，工具执行流应处理此情况。
    pub fn cancel_request(&self, request_id: u64) {
        self.pending.lock().remove(&request_id);
    }

    /// 当前 pending 请求数（用于诊断/监控）
    pub fn pending_count(&self) -> usize {
        self.cleanup_expired_locked();
        self.pending.lock().len()
    }

    /// 惰性清理过期请求（超过该请求的确认窗口期未响应）
    ///
    /// 在 create_request / pending_count 时调用，无需额外后台任务。
    /// 清理时 sender 被 drop，receiver 收到 Err，await 处会处理为"未响应"。
    fn cleanup_expired_locked(&self) {
        let now = Instant::now();
        let mut pending = self.pending.lock();
        let before = pending.len();
        pending.retain(|_, entry| now.duration_since(entry.created_at) < entry.ttl);
        let removed = before - pending.len();
        if removed > 0 {
            tracing::warn!(
                "[Confirmation] 清理 {} 个超时未响应的 pending 请求",
                removed
            );
        }
    }
}

pub(crate) struct PendingRequestGuard {
    registry: Arc<ToolConfirmationRegistry>,
    request_id: u64,
}
impl Drop for PendingRequestGuard {
    fn drop(&mut self) { self.registry.cancel_request(self.request_id); }
}

impl Default for ToolConfirmationRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// 全局共享的确认注册表类型
pub type SharedConfirmationRegistry = Arc<ToolConfirmationRegistry>;

/// 生成紧凑的参数预览（key=value 连接，单值截断 40 字符，总长截断）
fn compact_args_preview(args: &serde_json::Value, max_len: usize) -> String {
    let obj = match args.as_object() {
        Some(o) if !o.is_empty() => o,
        _ => return String::new(),
    };
    let mut parts: Vec<String> = obj
        .iter()
        .map(|(k, v)| {
            let raw = match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            let val = if collapsed.chars().count() > 40 {
                format!("{}…", collapsed.chars().take(40).collect::<String>())
            } else {
                collapsed
            };
            format!("{}={}", k, val)
        })
        .collect();
    parts.truncate(4);
    let mut joined = parts.join("，");
    if joined.chars().count() > max_len {
        joined = format!("{}…", joined.chars().take(max_len).collect::<String>());
    }
    joined
}

fn command_operation_summary(command: &str) -> String {
    let lower = command.to_ascii_lowercase();
    let mut actions = Vec::new();
    for (needles, label) in [
        (&["remove-item", "del ", "rm "][..], "删除文件或目录"),
        (&["pip install", "npm install", "pnpm install"][..], "安装依赖"),
        (&["python", " py "][..], "运行 Python 代码或脚本"),
        (&["npm test", "cargo test", "pytest"][..], "运行测试"),
        (&["get-childitem", "get-content", "get-process"][..], "查看文件或运行环境"),
        (&["start-process"][..], "启动程序"),
        (&["set-content", "out-file", "new-item", "copy-item", "move-item"][..], "创建、写入或整理文件"),
    ] {
        if needles.iter().any(|needle| lower.contains(needle)) { actions.push(label); }
    }
    if actions.is_empty() { "运行系统命令以继续任务（可能读取或修改文件）".into() }
    else { actions.join("；") }
}

/// 根据工具名和参数推断风险等级与确认原因
///
/// 用于在无 `can_use_tool` 回调时，通过 Tauri 事件向前端请求确认。
/// 未覆盖的工具走兜底分支，附带紧凑参数预览避免只显示工具名。
pub fn confirmation_info(tool_name: &str, args: &serde_json::Value) -> (ConfirmationRisk, String) {
    // 浏览器桥工具在模型侧是 MCP 命名空间名（`mcp__browser__*`），
    // 但下面的分支文案是按扩展线名（`browser_*`）写的，先归一化再匹配。
    let wire;
    let tool_name = match crate::browser_bridge::tools::wire_name(tool_name) {
        Some(name) => {
            wire = name;
            wire.as_str()
        }
        None => tool_name,
    };
    match tool_name {
        "computer_state" if args["action"] == "observe" => {
            let pid = args["window"]["pid"].as_u64().map(|v| v.to_string()).unwrap_or_else(|| "?".into());
            let reason = if let Some(locate) = args.get("locate") {
                let scope = if locate["region"].is_array() { "指定区域" } else { "整个窗口" };
                let method = if locate["target"].is_string() { "本地视觉模型" } else { "颜色匹配" };
                format!("用{method}在进程 {pid} 的{scope}内查找目标。只返回定位结果，不点击。")
            } else {
                let content = match (args["include_text"] != false, args["include_screenshot"] != false) {
                    (true, true) => "控件内容和按需截取的画面",
                    (true, false) => "控件内容",
                    (false, true) => "画面",
                    (false, false) => "窗口状态",
                };
                format!("读取进程 {pid} 的{content}，结果会提供给当前模型。不会操作窗口。")
            };
            (ConfirmationRisk::Medium, reason)
        }
        "computer_action" => {
            let action = match args["action"].as_str() {
                Some("click") => "点击",
                Some("key") => "发送按键",
                Some("type") => "输入文字",
                Some("move") => "移动鼠标",
                Some("drag") => "拖动鼠标",
                Some("scroll") => "滚动",
                Some("set_value") => "修改控件值",
                Some("secondary") => "操作控件",
                Some("focus") => "激活窗口",
                _ => "执行电脑操作",
            };
            let pid = args["window"]["pid"].as_u64().map(|v| v.to_string()).unwrap_or_else(|| "?".into());
            let target = if let Some(index) = args["element_index"].as_u64() {
                format!("控件 #{index}")
            } else if let (Some(x), Some(y)) = (args["x"].as_i64(), args["y"].as_i64()) {
                format!("位置 ({x}, {y})")
            } else {
                String::new()
            };
            let after = if args["observe_after"].as_bool().unwrap_or(true) {
                "，并在操作后观察窗口"
            } else { "" };
            let bg = if args["background"].as_bool().unwrap_or(false) { "后台" } else { "" };
            (ConfirmationRisk::High, format!("将在目标窗口（进程 {pid}）{bg}{action}{target}{after}"))
        }
        "computer_plan" => {
            let pid = args["window"]["pid"].as_u64().map(|v| v.to_string()).unwrap_or_else(|| "?".into());
            let bg = if args["background"].as_bool().unwrap_or(false) { "后台" } else { "" };
            let steps = args["steps"].as_array();
            let count = steps.map_or(0, Vec::len);
            let titles: Vec<String> = steps
                .into_iter()
                .flatten()
                .take(4)
                .filter_map(|s| s["title"].as_str())
                .map(|t| {
                    let clean: String = t.chars().filter(|c| !c.is_control()).take(24).collect();
                    clean.trim().to_string()
                })
                .filter(|t| !t.is_empty())
                .collect();
            let preview = if titles.is_empty() {
                String::new()
            } else if count > titles.len() {
                format!("：{} 等", titles.join(" → "))
            } else {
                format!("：{}", titles.join(" → "))
            };
            (
                ConfirmationRisk::High,
                format!("将在目标窗口（进程 {pid}）{bg}执行 {count} 步桌面计划{preview}"),
            )
        }
        "write_file" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("?");
            (ConfirmationRisk::High, format!("将写入文件：{}", path))
        }
        "edit_file" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("?");
            if args.get("action").and_then(|v| v.as_str()) == Some("view") {
                (ConfirmationRisk::Low, format!("将查看文件：{}", path))
            } else {
                (ConfirmationRisk::High, format!("将编辑文件：{}", path))
            }
        }
        "read_file" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("?");
            (ConfirmationRisk::Low, format!("将读取文件：{}", path))
        }
        "list_directory" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("?");
            (ConfirmationRisk::Low, format!("将列出目录：{}", path))
        }
        "search_files" => {
            let dir = args.get("directory").and_then(|v| v.as_str()).unwrap_or("?");
            (ConfirmationRisk::Low, format!("将在目录 {} 中搜索文件", dir))
        }
        "grep" => {
            let dir = args.get("directory").and_then(|v| v.as_str()).unwrap_or("?");
            (ConfirmationRisk::Low, format!("将在目录 {} 中搜索文件内容", dir))
        }
        "open_application" => {
            let app = args
                .get("application")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            (ConfirmationRisk::Low, format!("想要启动应用「{}」", app))
        }
        "run_command" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("?");
            let operation = command_operation_summary(cmd);
            let purpose = args.get("description").and_then(serde_json::Value::as_str)
                .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|text| !text.is_empty());
            let text = match purpose {
                Some(purpose) => format!("目的：{}\n操作：{operation}", purpose.chars().take(180).collect::<String>()),
                None => format!("操作：{operation}"),
            };
            (ConfirmationRisk::High, text)
        }
        "create_tool" => {
            // 自建工具创建确认：前端（ConfirmToast）按 arguments 渲染专用预览卡片
            // （名称/描述/参数 schema/脚本全文/权限等级/动态注入等级）
            let name = args.get("name").and_then(|v| v.as_str()).unwrap_or("?");
            let desc = args
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            (
                ConfirmationRisk::High,
                if desc.is_empty() {
                    format!("请求创建新工具「{name}」，请在预览卡片中审核后决定")
                } else {
                    format!("请求创建新工具「{name}」：{desc}")
                },
            )
        }
        "install_plugin" => {
            (ConfirmationRisk::High, format!("将安装并信任插件「{}」v{}；可能执行代码或启动 MCP 服务。请审核来源、固定版本、依赖和完整代码，仅授权本次内容。",args["preview"]["name"].as_str().unwrap_or("?"),args["preview"]["version"].as_str().unwrap_or("?")))
        }
        "create_plugin" => {
            // 插件创建确认：预览卡片展示各贡献点概要（MCP 命令行与工具脚本
            // 全文由前端卡片渲染——那是 shell 级敏感点，必须逐条可见）
            let name = args.get("name").and_then(|v| v.as_str()).unwrap_or("?");
            let skills = args.get("skills").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
            let tools = args.get("tools").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
            let mcp = args
                .get("mcpServers")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let providers = args
                .get("providers")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let parts: Vec<String> = [
                (skills > 0).then(|| format!("{skills} 条技能")),
                (tools > 0).then(|| format!("{tools} 个工具")),
                (mcp > 0).then(|| format!("{mcp} 个 MCP server")),
                (providers > 0).then(|| format!("{providers} 条供应商预设")),
            ]
            .into_iter()
            .flatten()
            .collect();
            (
                ConfirmationRisk::High,
                format!(
                    "请求生成插件候选「{name}」（{}）。预览展示 MCP 命令和工具脚本。生成后可在插件设置中验证并启用。",
                    if parts.is_empty() { "无贡献点".into() } else { parts.join("、") }
                ),
            )
        }
        "browser_navigate" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("?");
            (ConfirmationRisk::Medium, format!("将打开网站：{}", url))
        }
        "browser_task_tab" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("?");
            (
                ConfirmationRisk::Medium,
                format!("将在后台标签页打开：{}", url),
            )
        }
        "browser_visual" => {
            let action = match args["action"].as_str() {
                Some("drag") => format!("拖拽至 ({}, {})", args["end_x"], args["end_y"]),
                Some("hover") => "悬停".to_owned(),
                _ => "点击".to_owned(),
            };
            (ConfirmationRisk::Medium, format!("在内置浏览器标签 {} 的截图坐标 ({}, {}) {}", args["tab_id"], args["x"], args["y"], action))
        }
        "browser_click" => {
            let index = args.get("index").map(|v| v.to_string()).unwrap_or_else(|| "?".into());
            (
                ConfirmationRisk::Medium,
                format!("将点击网页元素（编号 {}）", index),
            )
        }
        "browser_type" => {
            let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("?");
            (
                ConfirmationRisk::Medium,
                format!("将在网页输入文本：{}", text),
            )
        }
        "browser_press" => {
            let key = args.get("key").and_then(|v| v.as_str()).unwrap_or("?");
            (ConfirmationRisk::Medium, format!("将发送按键：{}", key))
        }
        "browser_scroll" => {
            let dir = args
                .get("direction")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            (ConfirmationRisk::Low, format!("将滚动网页（方向：{}）", dir))
        }
        "browser_eval_js" => (
            ConfirmationRisk::High,
            "将在网页中执行 JavaScript 代码".to_string(),
        ),
        "take_screenshot" | "screenshot_analyze" => {
            let reason = if args.get("analyze").and_then(|value| value.as_bool()).unwrap_or(true) {
                "将截取当前屏幕并发送至配置的视觉模型分析，画面可能包含敏感信息"
            } else {
                "将截取当前屏幕，画面可能包含敏感信息"
            };
            (ConfirmationRisk::Medium, reason.to_string())
        }
        "manage_scheduled" | "cancel_scheduled" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("?");
            let action = match args.get("action").and_then(|v| v.as_str()) {
                Some("cancel") | None => "取消",
                Some("pause") => "暂停",
                Some("resume") => "恢复",
                Some(other) => other,
            };
            (
                ConfirmationRisk::Medium,
                format!("将{}定时任务（ID {}）", action, id),
            )
        }
        "manage_todo" | "delete_todo" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("?");
            let action = match args.get("action").and_then(|v| v.as_str()) {
                Some("delete") | None => "删除",
                Some("update") => "更新",
                Some(other) => other,
            };
            (
                ConfirmationRisk::Medium,
                format!("将{}待办事项（ID {}）", action, id),
            )
        }
        _ => {
            let preview = compact_args_preview(args, 120);
            if preview.is_empty() {
                (ConfirmationRisk::Low, format!("工具 {} 请求执行", tool_name))
            } else {
                (
                    ConfirmationRisk::Low,
                    format!("工具 {} 请求执行（参数：{}）", tool_name, preview),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observation_confirmation_describes_scope_and_keeps_search_text_private() {
        let mut args = serde_json::json!({"action":"observe","window":{"id":5,"pid":123}});
        let (_, reason) = confirmation_info("computer_state", &args);
        assert!(reason.contains("123") && reason.contains("当前模型"));
        args["locate"] = serde_json::json!({"target":"private","region":[0,0,110,55]});
        let (_, reason) = confirmation_info("computer_state", &args);
        assert!(reason.contains("指定区域") && reason.contains("不点击"));
        assert!(!reason.contains("private") && !reason.contains("computer_state"));
    }

    #[test]
    fn computer_action_confirmation_identifies_target_without_echoing_text() {
        let (_, reason) = confirmation_info("computer_action", &serde_json::json!({
            "action":"type", "window":{"pid":123}, "element_index":4, "text":"private"
        }));
        assert!(reason.contains("123") && reason.contains("输入文字") && reason.contains("#4"));
        assert!(!reason.contains("private"));
    }

    #[test]
    fn computer_plan_confirmation_summarizes_steps_without_echoing_typed_text() {
        let (risk, reason) = confirmation_info("computer_plan", &serde_json::json!({
            "window": {"id": 10, "pid": 456},
            "background": true,
            "steps": [
                {"kind": "set_value", "title": "填写搜索词", "element_index": 2, "label": "搜索", "text": "super-secret-query"},
                {"kind": "click", "title": "点击搜索", "element_index": 3, "label": "Go"}
            ]
        }));
        assert_eq!(risk, ConfirmationRisk::High);
        assert!(reason.contains("456"));
        assert!(reason.contains("后台"));
        assert!(reason.contains("2 步"));
        assert!(reason.contains("填写搜索词"));
        assert!(reason.contains("点击搜索"));
        assert!(!reason.contains("super-secret-query"));
    }

    #[test]
    fn command_confirmation_explains_operations_without_dumping_code() {
        let command = "python make_ppt.py; Remove-Item old.png";
        let (_, text) = confirmation_info("run_command", &serde_json::json!({"command": command, "description": "生成演示文稿并清理预览图片"}));
        assert!(text.contains("生成演示文稿"));
        assert!(text.contains("Python"));
        assert!(text.contains("删除"));
        assert!(!text.contains(command));
        assert!(!command_operation_summary("unknown-script").contains("只读"));
    }


    #[tokio::test]
    async fn configured_confirmation_window_survives_default_ttl_then_expires() {
        let registry = ToolConfirmationRegistry::new();
        let req = ConfirmationRequest {
            request_id: 0, tool: "take_screenshot".into(), arguments: serde_json::json!({}),
            reason: "test".into(), risk_level: ConfirmationRisk::Medium,
            char_id: "vivian".into(), allow_always_scope: "session".into(),
        };
        let (id, mut rx) = registry.create_request_with_timeout(req, Duration::from_secs(600));
        registry.pending.lock().get_mut(&id).unwrap().created_at =
            Instant::now() - Duration::from_secs(301);
        assert_eq!(registry.list_pending().len(), 1);
        assert!(matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
        registry.pending.lock().get_mut(&id).unwrap().created_at =
            Instant::now() - Duration::from_secs(601);
        assert!(registry.list_pending().is_empty());
        assert!(matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
        assert!(!registry.resolve_request(id, ConfirmationResponse::AllowOnce));
    }

    #[tokio::test]
    async fn test_create_and_resolve() {
        let registry = ToolConfirmationRegistry::new();
        let req = ConfirmationRequest {
            request_id: 0,
            tool: "read_file".to_string(),
            arguments: serde_json::json!({}),
            reason: "test".to_string(),
            risk_level: ConfirmationRisk::Low,
            char_id: "vivian".to_string(),
            allow_always_scope: "session".to_string(),
        };
        let (id, mut rx) = registry.create_request(req);

        let pending = registry.list_pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].request_id, id);

        // 在另一个"线程"（此处用同步调用模拟）解决请求
        let resolved = registry.resolve_request(id, ConfirmationResponse::AllowOnce);
        assert!(resolved);

        // receiver 应收到三态响应
        let response = rx.try_recv();
        assert_eq!(response, Ok(ConfirmationResponse::AllowOnce));
        assert!(!registry.resolve_request(id, ConfirmationResponse::AllowOnce));
    }

    #[tokio::test]
    async fn test_resolve_unknown_returns_false() {
        let registry = ToolConfirmationRegistry::new();
        assert!(!registry.resolve_request(999, ConfirmationResponse::Deny));
    }

    #[test]
    fn cancelled_closed_and_expired_requests_cannot_be_approved() {
        let registry = Arc::new(ToolConfirmationRegistry::new());
        let request = || ConfirmationRequest {
            request_id:0, tool:"read_file".into(), arguments:serde_json::json!({}), reason:"test".into(),
            risk_level:ConfirmationRisk::Low, char_id:"audit".into(), allow_always_scope:"session".into(),
        };
        let (id, mut rx) = registry.create_request(request());
        { let _pending = registry.cancel_on_drop(id); assert_eq!(registry.pending_count(), 1); }
        assert_eq!(registry.pending_count(), 0);
        assert!(matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
        let (id, rx) = registry.create_request(request()); drop(rx);
        assert!(!registry.resolve_request(id, ConfirmationResponse::AllowAlways));
        let (id, mut rx) = registry.create_request_with_timeout(request(), Duration::from_millis(1));
        registry.pending.lock().get_mut(&id).unwrap().created_at = Instant::now() - Duration::from_secs(1);
        assert!(!registry.resolve_request(id, ConfirmationResponse::AllowOnce));
        assert!(matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
    }

    #[tokio::test]
    async fn test_cancel_drops_sender() {
        let registry = ToolConfirmationRegistry::new();
        let req = ConfirmationRequest {
            request_id: 0,
            tool: "read_file".to_string(),
            arguments: serde_json::json!({}),
            reason: "test".to_string(),
            risk_level: ConfirmationRisk::Low,
            char_id: "vivian".to_string(),
            allow_always_scope: "session".to_string(),
        };
        let (id, mut rx) = registry.create_request(req);
        registry.cancel_request(id);
        // sender 被 drop，receiver 收到 Err
        assert!(rx.try_recv().is_err());
    }
}

/// Single-flight only for read capability requests. Side-effect approvals are never
/// shared implicitly: approving one mutation must not execute multiple mutations.
pub(crate) async fn coalesced_read<F>(key:String, request:F)->Option<ConfirmationResponse>
where F:std::future::Future<Output=Option<ConfirmationResponse>> {
    type Cell=tokio::sync::OnceCell<Option<ConfirmationResponse>>;
    static PENDING:std::sync::LazyLock<Mutex<HashMap<String,std::sync::Weak<Cell>>>>=std::sync::LazyLock::new(Default::default);
    let cell={
        let mut pending=PENDING.lock();
        pending.retain(|_,v|v.strong_count()>0);
        match pending.get(&key).and_then(std::sync::Weak::upgrade) {
            Some(cell)=>cell,
            None=>{let cell=Arc::new(Cell::new());pending.insert(key,Arc::downgrade(&cell));cell}
        }
    };
    *cell.get_or_init(||request).await
}

#[cfg(test)]
mod single_flight_tests {
    use super::*;
    #[tokio::test]
    async fn concurrent_read_requests_share_one_decision_but_not_future_approvals() {
        let count=Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let key=uuid::Uuid::new_v4().to_string();
        let request=||{let count=count.clone();async move {
            count.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;Some(ConfirmationResponse::AllowOnce)
        }};
        let (a,b)=tokio::join!(coalesced_read(key.clone(),request()),coalesced_read(key.clone(),request()));
        assert_eq!(a,Some(ConfirmationResponse::AllowOnce));assert_eq!(a,b);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst),1);
        coalesced_read(key,request()).await;
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst),2);
    }
}
