//! 权限系统 - 工具权限检查、文件路径权限和工作目录限制
//!
//! ## 确认档位
//!
//! 执行前要不要停下来问用户，由 [`confirmation_tier`] 判定，由宽到严：
//!
//! | 档位 | 语义 |
//! |---|---|
//! | [`ToolConfirmationTier::NotRequired`] | 直接做 |
//! | [`ToolConfirmationTier::ConfirmAtAction`] | 动手前必须确认 |
//! | [`ToolConfirmationTier::HandOff`] | agent 不许执行，必须把控制权交回用户 |
//!
//! ## ⚠️ 工具名必须与真实注册名一致
//!
//! 下面几张表填的是 `Tool::name()` 的返回值。**名字写错不会编译报错、不会测试失败**，
//! 只表现为"该问的没问"或"该拦的没拦"。有前科：本表曾写
//! `list_directory` / `search_files` / `grep` / `cancel_scheduled` / `delete_todo`，
//! 而真实注册名是 `list_dir` / `grep_search` / `manage_scheduled` / `manage_todo`
//! —— 五个工具因此**从未进入确认流程**（`list_dir`、`grep_search` 尤其严重：
//! 它们能遍历、搜索用户全盘文件）。
//! [`tests::confirmation_list_names_all_registered`] 单测守住这条不变量。

use serde_json::Value;

use super::types::{
    is_path_within, policy_for, AgentAccessLevel, PermissionContext, PermissionMode,
    PermissionResult, Tool, ToolUseContext,
};

// ============================================================================
// 一、确认档位
// ============================================================================

/// 工具确认档位 —— 执行前要不要停下来问用户。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolConfirmationTier {
    /// 直接做，不问。
    NotRequired,
    /// 动手前必须确认。
    ConfirmAtAction,
    /// agent 不许执行，必须把控制权交回用户自己完成。
    ///
    /// 仅用于"agent 做这一步本身就不合适"的场景（在支付/银行/凭据页面执行任意
    /// JS）。这一档**不受 Bypass 模式影响**——它不是"要不要问"，而是"能不能做"。
    HandOff,
}

/// 必须确认的工具（**真实注册名**）。
///
/// 这些工具涉及隐私敏感或系统状态变更操作，默认必须经前端用户确认后才能执行。
/// 用户仍可通过会话级放行（确认 toast 的"本次运行允许"）或 Bypass 模式覆盖。
const CONFIRM_AT_ACTION_TOOLS: &[&str] = &[
    // 文件读写（coding 工具集）
    "read_file",
    "write_file",
    "list_dir",
    "grep_search",
    "glob",
    "read_image",
    "run_command",
    "terminal_open",
    "terminal_send",
    "pwsh_persistent",
    // 屏幕感知
    "take_screenshot",
    "screenshot_analyze",
    // 破坏性卸载
    "delete_plugin",
    // 系统状态变更
    "media_control",
    "global_input",
    "open_application",
    "close_application",
    // 浏览器任意脚本：在已登录会话执行任意 JS，等同代码执行。
    // 此处填的是**扩展线名**；该工具在模型侧叫 `mcp__browser__eval_js`，
    // 匹配由 [`canonical_tool_name`] 归一化
    "browser_eval_js",
];

/// 分发器工具：只有**非破坏性** action 才免确认。
///
/// `manage_todo` / `manage_scheduled` / `edit_file` 是"一个工具干几件事"的分发器，
/// 把整个工具塞进确认名单会让 `list`、`view` 这类只读调用也弹窗。
///
/// 刻意用**白名单**（列出安全的 action）而不是黑名单（列出破坏性的）：
/// 模型给出未知 action、拼写错误或干脆不给 action 时，白名单会落到
/// `ConfirmAtAction` —— 拿不到"这是安全操作"的证据就不放行。
/// （旧表里写死的 `delete_todo` / `cancel_scheduled` 从来不是真实工具名，
/// 等于这两条确认一直不存在。）
const DISPATCHER_SAFE_ACTIONS: &[(&str, &[&str])] = &[
    ("manage_todo", &["list", "get", "add", "complete", "update"]),
    ("manage_scheduled", &["list", "get", "pause", "resume"]),
    ("local_audio", &["search", "status", "pause", "resume", "stop"]),
    // edit_file 只有 view 是只读动作；缺 action 的旧调用默认 str_replace，仍要确认。
    ("edit_file", &["view"]),
];

/// 免确认工具（**真实注册名**）：直接放行，不进入权限流程。
///
/// 与 [`CONFIRM_AT_ACTION_TOOLS`] 语义相反。仅用于"写角色自身状态/内部数据、
/// 无外部副作用"的低干预操作——每次调用都弹确认会打断陪伴节奏。
/// 判定放在 [`requires_permission`] 闸门处返回 false；`always_deny` 显式规则
/// 仍在闸门最前面优先判定，用户点名拒绝过的不受本表影响。
const NEVER_CONFIRM_TOOLS: &[&str] = &[
    // 保存记忆：写入角色自己的记忆库（SQLite），内容来自本会话对话，
    // 属于陪伴流程内的隐性期望动作，用户不希望对每次保存弹窗确认。
    "save_memory",
    // Bounded, evidence-backed maintenance of the character's own memory collection.
    "maintain_agreement",
];

// Only the window-scoped tool can request input approval at FsWrite.
// Keep global mouse/keyboard tools under the normal InputControl policy.
fn tool_policy(
    name: &str,
    access: AgentAccessLevel,
    risk: super::types::ToolRiskTier,
) -> super::types::PermissionBehavior {
    if matches!(name, "computer_action" | "computer_plan")
        && access == AgentAccessLevel::FsWrite
        && risk == super::types::ToolRiskTier::InputControl
    {
        return super::types::PermissionBehavior::Ask;
    }
    policy_for(access, risk)
}

/// True when `computer_action` or `computer_plan` only prompts due to its default Ask policy
/// (not Ask mode, explicit always_ask rules, or equivalence-cluster conflicts).
pub(crate) fn is_default_computer_action_ask(
    tool_name: &str,
    context: &PermissionContext,
) -> bool {
    matches!(tool_name, "computer_action" | "computer_plan")
        && matches!(context.access_level, AgentAccessLevel::FsWrite | AgentAccessLevel::FullControl)
        && !context.is_ask_mode()
        && !context.is_bypass_mode()
        && !matches_tool_pattern(tool_name, &context.always_ask)
        && equivalence_conflict(tool_name, context).is_none()
}

pub(crate) fn is_default_browser_click_ask(name: &str, context: &PermissionContext) -> bool {
    name == "mcp__browser__click"
        && context.access_level == AgentAccessLevel::FullControl
        && !context.is_ask_mode() && !context.is_bypass_mode()
        && !matches_tool_pattern(name, &context.always_ask)
        && !explicitly_denied(name, &context.always_deny)
        && equivalence_conflict(name, context).is_none()
}

#[test]
fn explicit_browser_click_rules_outrank_routine_links() {
    let name = "mcp__browser__click";
    let mut ctx = PermissionContext::default().with_access_level(AgentAccessLevel::FsWrite);
    assert!(!is_default_browser_click_ask(name, &ctx));
    ctx.access_level = AgentAccessLevel::FullControl;
    assert!(is_default_browser_click_ask(name, &ctx));
    assert!(!is_default_browser_click_ask("mcp__browser__type", &ctx));
    ctx.always_ask.push("browser_click".into());
    assert!(!is_default_browser_click_ask(name, &ctx));
    ctx.always_ask.clear();
    ctx.always_deny.push(name.into());
    assert!(!is_default_browser_click_ask(name, &ctx));
}

#[tokio::test]
async fn computer_action_requests_confirmation_at_fs_write() {
    use super::builtin::{computer_action::ComputerActionTool, input_control_tools::ClickMouseTool};
    use super::types::PermissionBehavior::{Ask, Deny};
    let tool = ComputerActionTool;
    let ctx = ToolUseContext::default();
    let args = serde_json::json!({"action":"click","window":{"pid":123,"id":456}});
    let mut permissions = PermissionContext::default().with_access_level(AgentAccessLevel::FsWrite);
    assert_eq!(companion_policy(&tool, AgentAccessLevel::FsWrite), Ask);
    assert_eq!(companion_policy(&tool, AgentAccessLevel::FullControl), Ask);
    assert_eq!(companion_policy(&tool, AgentAccessLevel::ReadOnly), Deny);
    assert_eq!(companion_policy(&tool, AgentAccessLevel::FsRead), Deny);
    assert_eq!(companion_policy(&ClickMouseTool, AgentAccessLevel::FsWrite), Deny);
    assert!(requires_permission(&tool, &args, &permissions));
    assert!(check_tool_permission(&tool, &args, &ctx, &permissions).await.requires_confirmation());
    permissions.always_deny.push("computer_action".into());
    assert!(check_tool_permission(&tool, &args, &ctx, &permissions).await.is_denied());
}

#[test]
fn default_computer_action_ask_respects_explicit_rules_and_modes() {
    let mut ctx = PermissionContext::default().with_access_level(AgentAccessLevel::FsWrite);
    assert!(is_default_computer_action_ask("computer_action", &ctx));
    assert!(!is_default_computer_action_ask("global_input", &ctx));
    ctx.access_level = AgentAccessLevel::FullControl;
    assert!(is_default_computer_action_ask("computer_action", &ctx));
    ctx.access_level = AgentAccessLevel::FsRead;
    assert!(!is_default_computer_action_ask("computer_action", &ctx));
    ctx.access_level = AgentAccessLevel::FsWrite;
    ctx.mode = PermissionMode::Ask;
    assert!(!is_default_computer_action_ask("computer_action", &ctx));
    ctx.mode = PermissionMode::Default;
    ctx.always_ask.push("computer_action".into());
    assert!(!is_default_computer_action_ask("computer_action", &ctx));
    ctx.always_ask.clear();
    ctx.always_deny.push("click_mouse".into());
    assert!(!is_default_computer_action_ask("computer_action", &ctx));
}

/// Default companion gate only. Paths, explicit rules and tool-specific review
/// are still evaluated for each invocation, including tools marked Allow here.
pub(crate) fn companion_policy(tool: &dyn Tool, access: AgentAccessLevel) -> super::types::PermissionBehavior {
    use super::types::PermissionBehavior;
    if NEVER_CONFIRM_TOOLS.contains(&tool.name()) {
        PermissionBehavior::Allow
    } else {
        let base = tool_policy(tool.name(), access, tool.risk());
        if base == PermissionBehavior::Allow && (tool.name() == "plan_task"
            || (is_confirmation_required_tool(tool.name())
                && file_operation_for_call(tool.name(), &Value::Null) != Some("read"))) {
            PermissionBehavior::Ask
        } else {
            base
        }
    }
}

/// 敏感域主机标记：agent 一律不许在这些站点执行脚本，必须交回用户。
///
/// 按**主机名子串**匹配（不做全文匹配——`display` 里含 `play` 这类假阳性会让
/// 正常浏览也被拦）。
const SENSITIVE_HOST_MARKERS: &[&str] = &[
    // 支付 / 银行 / 钱包
    "alipay.com",
    "paypal.com",
    "unionpay",
    "wechatpay",
    "tenpay",
    "bank",
    "icbc",
    "ccb.com",
    "abchina",
    "cmbchina",
    "boc.cn",
    "stripe.com",
    "checkout.",
    // 政务 / 票务 / 医疗
    "gov.cn",
    "12306",
    "chinatax",
    "hospital",
    // 券商 / 交易
    "eastmoney",
    "xueqiu",
    "htsc",
    "gtja",
];

/// 敏感域路径标记：主机看不出来时再看路径段。
const SENSITIVE_PATH_MARKERS: &[&str] = &[
    "/pay",
    "/payment",
    "/checkout",
    "/transfer",
    "/withdraw",
    "/recharge",
    "/password",
    "/passwd",
    "/security",
    "/recovery",
    "/bindcard",
    "/wallet",
    "/account/close",
];

/// 等价能力簇 —— 同一簇内的工具能达成同样的效果。
///
/// `always_deny` 只按工具名匹配，模型可以换一个同簇工具绕过拒绝
/// （用户拒绝 `write_file` → 模型改用 `edit_file`，或改用 `run_command` 重定向写盘）。
/// 判定逻辑见 [`equivalence_conflict`]：命中任一成员被拒时，同簇其它成员
/// **强制降级为询问**（而不是直接拒绝——用户拒的是那个工具名，不一定是整簇，
/// 所以给一次明确的确认机会，而不是静默拦住）。
const EQUIVALENCE_CLUSTERS: &[&[&str]] = &[
    // 写盘
    &["write_file", "edit_file", "run_command", "terminal_send", "pwsh_persistent"],
    // 读盘
    &["read_file", "grep_search", "list_dir", "glob", "read_image"],
    // 屏幕 / 前台感知
    &[
        "take_screenshot",
        "screenshot_analyze",
        "get_active_window",
        "get_foreground_app_context",
        "computer_state",
        "browser_screenshot",
    ],
    &["computer_action", "computer_plan", "global_input", "click_mouse", "hotkey", "type_text"],
    // 浏览器任意脚本（两个工具都能在已登录会话里跑 JS）
    &["browser_eval_js", "browser_task_tab"],
];

/// 把工具名归一为"线名"口径，让 `mcp__browser__eval_js` 与 `browser_eval_js`
/// 能落到同一张表上比较。
fn canonical_tool_name(tool_name: &str) -> String {
    match crate::browser_bridge::tools::wire_name(tool_name) {
        Some(wire) => wire.to_string(),
        None => tool_name.to_string(),
    }
}

/// 工具是否需要用户确认（**按名字判定**，看不到参数）。
///
/// 这是给"工具描述里要不要标 `[需确认]`"用的近似判定：分发器只要**有**
/// 破坏性 action 就返回 true（宁可多标，不可漏标）。
/// 真正的执行前判定走 [`confirmation_tier`]，那里能看到 action 参数。
pub fn is_confirmation_required_tool(tool_name: &str) -> bool {
    let name = canonical_tool_name(tool_name);
    if CONFIRM_AT_ACTION_TOOLS.contains(&name.as_str()) {
        return true;
    }
    DISPATCHER_SAFE_ACTIONS
        .iter()
        .any(|(dispatcher, _)| *dispatcher == name)
}

/// 工具在本次调用下的确认档位（能看到参数，是精确判定）。
pub fn confirmation_tier(tool_name: &str, args: &Value) -> ToolConfirmationTier {
    let name = canonical_tool_name(tool_name);

    // Hand-off：敏感域里的脚本执行，agent 不许碰。
    if name == "browser_eval_js" {
        if let Some(url) = eval_js_target_url(args) {
            if is_sensitive_url(&url) {
                return ToolConfirmationTier::HandOff;
            }
        }
    }

    if name == "media_control" && super::builtin::media_tools::routine_media_action(args) {
        return ToolConfirmationTier::NotRequired;
    }

    // 分发器：白名单外的 action 一律确认（含缺参数 / 拼写错误）
    for (dispatcher, safe) in DISPATCHER_SAFE_ACTIONS {
        if *dispatcher == name {
            let action = if name == "manage_todo" {
                super::builtin::todo_tools::effective_todo_action(args)
            } else {
                args.get("action").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase()
            };
            return if safe.contains(&action.as_str()) {
                ToolConfirmationTier::NotRequired
            } else {
                ToolConfirmationTier::ConfirmAtAction
            };
        }
    }

    if CONFIRM_AT_ACTION_TOOLS.contains(&name.as_str()) {
        return ToolConfirmationTier::ConfirmAtAction;
    }

    ToolConfirmationTier::NotRequired
}

/// 从 `browser_eval_js` 参数里取目标 URL（不同扩展动作的字段名不同）。
fn eval_js_target_url(args: &Value) -> Option<String> {
    for key in ["url", "href", "target_url", "page_url"] {
        if let Some(v) = args.get(key).and_then(Value::as_str) {
            if !v.trim().is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// URL 是否落在敏感域（支付 / 银行 / 政务 / 券商 / 凭据页）。
pub fn is_sensitive_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    // 抽出主机部分：跳过 scheme，取到第一个 '/' '?' '#' 之前
    let after_scheme = lower.split("://").nth(1).unwrap_or(&lower);
    let host = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme);
    if SENSITIVE_HOST_MARKERS.iter().any(|m| host.contains(m)) {
        return true;
    }
    // 主机看不出来时再看路径
    let path = after_scheme.strip_prefix(host).unwrap_or("");
    SENSITIVE_PATH_MARKERS.iter().any(|m| path.contains(m))
}

/// 当前工具是否与"已被拒绝的同簇工具"构成等价绕过。
///
/// 返回被拒绝的那个工具名（用于提示文案）。
fn equivalence_conflict(tool_name: &str, context: &PermissionContext) -> Option<&'static str> {
    let name = canonical_tool_name(tool_name);
    let cluster = EQUIVALENCE_CLUSTERS
        .iter()
        .find(|cluster| cluster.iter().any(|m| *m == name))?;

    for member in cluster.iter() {
        if *member == name {
            continue;
        }
        if matches_pattern(member, &context.always_deny) {
            return Some(member);
        }
    }
    None
}

/// 文件工具 → 操作类型映射
fn file_operation_for(tool_name: &str) -> Option<&'static str> {
    match canonical_tool_name(tool_name).as_str() {
        "read_file" | "list_dir" | "grep_search" | "glob" | "read_image" => Some("read"),
        "write_file" | "edit_file" => Some("write"),
        _ => None,
    }
}

/// 该调用是否只是 `edit_file` 的只读 view 动作。
///
/// `validate_input` 会把推断出的 action 写回参数，所以执行期看到的 action 已经归一；
/// 权限层只认显式 `view`，缺 action 的旧调用按写盘处理（宁可多问一次）。
fn is_read_only_view_call(tool_name: &str, args: &Value) -> bool {
    let canonical = canonical_tool_name(tool_name);
    let action = args.get("action").and_then(Value::as_str);
    (canonical == "edit_file" && action == Some("view"))
        || (canonical == "wallpaper_control" && action == Some("list"))
        || (canonical == "local_audio" && matches!(action, Some("search" | "status")))
}

/// 按调用参数细化文件操作类型：`edit_file` 的 view 是读，其余写盘工具仍是写。
pub(crate) fn file_operation_for_call(tool_name: &str, args: &Value) -> Option<&'static str> {
    if is_read_only_view_call(tool_name, args) {
        Some("read")
    } else {
        file_operation_for(tool_name)
    }
}

/// 从工具参数中提取文件路径
fn extract_file_paths(tool_name: &str, args: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    if matches!(tool_name, "copy_file" | "move_file") {
        for key in &["source", "destination"] {
            if let Some(v) = args.get(key).and_then(|v| v.as_str()) {
                paths.push(v.to_string());
            }
        }
        return paths;
    }
    if tool_name == "list_directory" {
        if let Some(v) = args.get("directory").and_then(|v| v.as_str()) {
            paths.push(v.to_string());
        }
        return paths;
    }
    for key in &["file_path", "path", "directory"] {
        if let Some(v) = args.get(key).and_then(|v| v.as_str()) {
            paths.push(v.to_string());
        }
    }
    paths
}

/// 检查工具权限
///
/// 综合考虑：
/// - 确认档位（Hand-off / 必问 / 免问）
/// - 权限模式（Bypass 直接放行，Ask 一律询问）
/// - always_allow / always_deny / always_ask 规则
/// - 等价能力簇（防换工具绕过拒绝）
/// - 文件路径的工作目录与只读限制
pub async fn check_tool_permission(
    tool: &dyn Tool,
    args: &Value,
    context: &ToolUseContext,
    permission_context: &PermissionContext,
) -> PermissionResult {
    let tool_name = tool.name();
    let tier = confirmation_tier(tool_name, args);

    // 0. 显式拒绝规则：优先级最高，置于 Bypass 之前，保证 always_deny 不被绕过。
    if explicitly_denied(tool_name, &permission_context.always_deny) {
        return PermissionResult::deny(format!("工具 '{}' 被规则拒绝", tool_name));
    }

    // 0.5 Hand-off 档：这一档问的不是"要不要问"，而是"能不能做"，因此**置于 Bypass 之前**。
    //     典型场景：在支付/银行/凭据页面执行任意 JS —— 交给用户自己操作才是正确答案。
    if tier == ToolConfirmationTier::HandOff {
        return PermissionResult::deny(format!(
            "工具 '{}' 在敏感页面（支付/银行/凭据）被禁止执行：这类操作必须由你本人完成，\
             我不会代你操作。请自己在浏览器里完成这一步。",
            tool_name
        ));
    }

    // An explicit read-only mount remains read-only even in Bypass/always_allow.
    if let Some(operation) = file_operation_for_call(tool_name, args) {
        for path in extract_file_paths(tool_name, args) {
            let result = check_file_permission(&path, operation, permission_context);
            if result.is_denied() { return result; }
        }
    }

    // 1. Bypass 模式直接放行
    if permission_context.is_bypass_mode() {
        return PermissionResult::allow();
    }

    // 1.2 等价能力簇：用户拒绝过同簇工具时，换一个工具达到同样效果必须重新确认。
    //     只按工具名匹配的 always_deny 挡不住「拒 write_file → 改用 edit_file /
    //     run_command 重定向写盘」这类变通执行。
    if let Some(denied_sibling) = equivalence_conflict(tool_name, permission_context) {
        return PermissionResult::ask(format!(
            "工具 '{}' 与已被拒绝的 '{}' 具备等价能力，需要你再次确认",
            tool_name, denied_sibling
        ));
    }

    // 1.5 权限网关矩阵：access_level × risk 决定 allow/ask/deny
    let access = permission_context.access_level;
    let risk = if context.is_work_agent() && (tool.is_custom() || super::access::process_tool(tool_name) || super::access::inspect_tool(tool_name, args)) { super::types::ToolRiskTier::FsRead } else if is_read_only_view_call(tool_name, args) { super::types::ToolRiskTier::FsRead } else { tool.risk() };
    let matrix_behavior = tool_policy(tool_name, access, risk);
    if matches!(
        matrix_behavior,
        super::types::PermissionBehavior::Deny
    ) {
        let hint = if risk == super::types::ToolRiskTier::InputControl {
            "。该操作需要输入控制权限，请在设置中将访问级别提升至 FullControl（完全控制）后重试"
        } else {
            "。可在设置中提升访问级别以解锁更高权限的工具"
        };
        return PermissionResult::deny(format!(
            "工具 '{}' 风险等级 {} 超出当前访问级别 {} 的允许范围{}",
            tool_name,
            risk.as_str(),
            access.as_str(),
            hint,
        ));
    }
    let matrix_ask = matches!(
        matrix_behavior,
        super::types::PermissionBehavior::Ask
    );

    // 2. 文件路径权限检查
    if let Some(operation) = file_operation_for_call(tool_name, args) {
        for fp in extract_file_paths(tool_name, args) {
            let result = check_file_permission(&fp, operation, permission_context);
            if result.is_denied() {
                return result;
            }
            if result.requires_confirmation() {
                return result;
            }
        }
    }

    // 3. always_ask 规则
    if matches_tool_pattern(tool_name, &permission_context.always_ask) {
        return PermissionResult::ask(format!(
            "工具 '{}' 需要用户确认",
            tool_name
        ));
    }

    // 4. always_allow 规则
    if matches_tool_pattern(tool_name, &permission_context.always_allow) {
        return PermissionResult::allow();
    }

    // 4.5 浏览器可信来源：导航到高信任白名单站点免确认，收敛信任边界。
    //     其余浏览器改动（点击/输入/导航他站等）仍走下方矩阵/确认流程。
    //     工具名在模型侧是 MCP 命名空间名，这里按动作名判定，两种写法都认。
    if crate::browser_bridge::tools::action_of(tool_name) == Some("navigate") {
        if let Some(url) = args.get("url").and_then(Value::as_str) {
            if super::trusted_origins::is_trusted_url(url) {
                return PermissionResult::allow();
            }
        }
    }

    // 5. Ask 模式：一律询问
    if permission_context.is_ask_mode() {
        return PermissionResult::ask(format!(
            "工具 '{}' 在 Ask 模式下需要确认",
            tool_name
        ));
    }

    if sensitive_read(tool_name, args) && access != AgentAccessLevel::FullControl {
        return PermissionResult::ask("该文件可能包含登录凭据或 API 密钥。是否允许本任务读取这个具体文件？");
    }

    // Ordinary local work is covered by the task profile. Backend enforcement, not
    // another prompt per tool, constrains the effects of commands and their children.
    if context.is_work_agent() && (tool.is_custom() || super::access::process_tool(tool_name) || super::access::inspect_tool(tool_name, args)) {
        return tool.check_permissions(args, context).await;
    }
    if file_operation_for_call(tool_name, args) == Some("read") {
        return tool.check_permissions(args, context).await;
    }

    // Full access also authorizes local file writes outside the workspace.
    // Explicit denies, read-only mounts and user Ask rules above still apply.
    if context.is_work_agent() && access == AgentAccessLevel::FullControl
        && file_operation_for_call(tool_name, args).is_some() {
        return tool.check_permissions(args, context).await;
    }

    // Selected workspaces are already authorized. Keep explicit Ask/Deny and read-only
    // checks above, but do not ask again for every bounded file operation.
    if let Some(operation) = file_operation_for_call(tool_name, args) {
        let mut paths = extract_file_paths(tool_name, args);
        if paths.is_empty() && matches!(tool_name, "list_dir" | "grep_search" | "glob") {
            paths.push(context.working_directory.clone());
        }
        if context.is_work_agent() && !context.working_directory.is_empty()
            && !paths.is_empty() && paths.iter().all(|path| context.is_path_authorized(path)
                && check_file_permission(path, operation, permission_context).is_allowed()) {
            return tool.check_permissions(args, context).await;
        }
    }

    // 5.5 矩阵判定 Ask：风险等级超出访问级别直接允许范围，向用户请求确认
    //     （always_allow 显式规则已在步骤 4 返回，优先级高于矩阵判定）
    if matrix_ask {
        return PermissionResult::ask(format!(
            "工具 '{}' 风险等级 {} 在当前访问级别 {} 下需要用户确认",
            tool_name,
            risk.as_str(),
            access.as_str(),
        ));
    }

    // 6. 确认档位判定（精确档，能看到参数）
    //
    //    这里是隐私敏感工具（文件 5 + 屏幕 2 + 壁纸 2 + 媒体键 + 插件卸载）
    //    的真正闸门：不再依赖各工具自己 check_permissions 的实现细节。
    match tier {
        // 已在步骤 0.5 处理，此处不可达；保留分支让新增档位时编译器提醒。
        ToolConfirmationTier::HandOff => PermissionResult::deny(format!(
            "工具 '{}' 属于禁止 agent 执行的档位",
            tool_name
        )),
        ToolConfirmationTier::ConfirmAtAction => PermissionResult::ask(format!(
            "工具 '{}' 需要用户确认后执行",
            tool_name
        )),
        // 免问档：仍委托给工具自身的权限检查（个别工具有自己的附加规则）
        ToolConfirmationTier::NotRequired => tool.check_permissions(args, context).await,
    }
}

fn explicitly_denied(name: &str, patterns: &[String]) -> bool {
    matches_tool_pattern(name, patterns) || match name {
        "local_audio" => ["music_play", "media_control"].iter().any(|n| matches_tool_pattern(n, patterns)),
        "computer_plan" => ["computer_state", "computer_action"]
            .iter().any(|old| matches_tool_pattern(old, patterns)),
        "global_input" => ["computer_state", "computer_action", "computer_plan", "click_mouse", "hotkey", "type_text"]
            .iter().any(|old| matches_tool_pattern(old, patterns)),
        _ => false,
    }
}

/// 工具名规则匹配：同时按模型可见名与归一化线名匹配。
///
/// `always_deny` 这类规则由用户/配置填写，写 `browser_eval_js`（线名）或
/// `mcp__browser__eval_js`（模型名）都应该生效——只认一种会让规则静默失效。
fn matches_tool_pattern(tool_name: &str, patterns: &[String]) -> bool {
    if matches_pattern(tool_name, patterns) {
        return true;
    }
    let canonical = canonical_tool_name(tool_name);
    canonical != tool_name && matches_pattern(&canonical, patterns)
}

// ============================================================================
// 名单自检（防"名字写错导致确认静默失效"）
// ============================================================================

/// 确认名单里**没有对应已注册工具**的名字。
///
/// 空表示名单全部有效。非空时说明有人改了工具名却没同步这张表——
/// 后果是"该问的没问"（安全回归），且编译器与常规测试都不会报。
///
/// 由 `tools::builtin::register_builtin_tools` 在注册完成后调用一次并打 error 日志；
/// 不 panic 是因为名字表可能暂时领先于实现（工具尚未注册），
/// 但**必须留下显眼的日志**：这类失配会静默失效，不报错、也测不出来。
pub fn unresolved_confirmation_names(
    is_registered: impl Fn(&str) -> bool,
) -> Vec<&'static str> {
    let mut missing: Vec<&'static str> = Vec::new();

    for name in CONFIRM_AT_ACTION_TOOLS {
        // Legacy policy remains enforced if an extension restores this tool, but
        // the embedded browser deliberately does not expose arbitrary JS.
        if *name == "browser_eval_js" {
            continue;
        }
        // 浏览器桥工具在注册表里是模型可见名，名单里填的是线名——两种都认。
        let ok = is_registered(name) || is_registered(&to_mcp_style(name));
        if !ok {
            missing.push(name);
        }
    }
    for (dispatcher, _) in DISPATCHER_SAFE_ACTIONS {
        if !is_registered(dispatcher) {
            missing.push(dispatcher);
        }
    }
    for name in NEVER_CONFIRM_TOOLS {
        if !is_registered(name) {
            missing.push(name);
        }
    }
    missing
}

/// 线名 → 模型可见名（仅浏览器桥工具会发生这种转换，其余原样返回）。
fn to_mcp_style(name: &str) -> String {
    crate::browser_bridge::tools::to_mcp_name(name).unwrap_or_else(|| name.to_string())
}

/// 检查文件路径权限
pub fn check_file_permission(
    file_path: &str,
    operation: &str,
    context: &PermissionContext,
) -> PermissionResult {
    // 多个工作区可以互相嵌套（附加目录落在主工作区内）。这里必须取**最长匹配**（最具体的
    // 那个）而不是第一个匹配：HashMap 迭代顺序不确定，否则「主工作区可写 + 其中某个子目录
    // 只读」这种配置下，同一路径的结论会随机在 allow 与 deny 之间跳。
    if let Some(wd) = context
        .additional_working_directories
        .values()
        .filter(|wd| is_path_within(file_path, &wd.path))
        .max_by_key(|wd| wd.path.len())
    {
        if wd.is_read_only && (operation == "write" || operation == "delete") {
            return PermissionResult::deny(format!(
                "目录 '{}' 是只读的，不允许 {} 操作",
                wd.path, operation
            ));
        }

        if !wd.permissions.iter().any(|p| p == operation || p == "*") {
            return PermissionResult::ask(format!(
                "操作 '{}' 在目录 '{}' 中不被显式允许",
                operation, wd.path
            ));
        }

        return PermissionResult::allow();
    }

    // 路径不在任何工作目录中：写入/删除操作需要询问
    if context.is_bypass_mode() || context.access_level == AgentAccessLevel::FullControl {
        return PermissionResult::allow();
    }
    if operation == "write" || operation == "delete" {
        return PermissionResult::ask(format!(
            "路径 '{}' 不在已授权的工作目录中，需要确认",
            file_path
        ));
    }

    PermissionResult::allow()
}

/// 通配符匹配
fn matches_pattern(name: &str, patterns: &[String]) -> bool {
    for pattern in patterns {
        if pattern_match(pattern, name) {
            return true;
        }
    }
    false
}

/// 单个 pattern 匹配（支持 `*`、`?`、`regex:` 前缀）
fn pattern_match(pattern: &str, value: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(regex_str) = pattern.strip_prefix("regex:") {
        if let Ok(re) = regex::Regex::new(regex_str) {
            return re.is_match(value);
        }
        return false;
    }
    if pattern.contains('*') || pattern.contains('?') || pattern.contains('[') {
        return glob_match(pattern, value);
    }
    pattern == value
}

/// 简单的 glob 匹配（支持 `*` 和 `?`）
fn glob_match(pattern: &str, value: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let v: Vec<char> = value.chars().collect();
    glob_match_inner(&p, &v)
}

fn glob_match_inner(pattern: &[char], value: &[char]) -> bool {
    let mut pi = 0;
    let mut vi = 0;
    let mut star_pi = None;
    let mut star_vi = 0;

    while vi < value.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == value[vi]) {
            pi += 1;
            vi += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star_pi = Some(pi);
            star_vi = vi;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_vi += 1;
            vi = star_vi;
        } else {
            return false;
        }
    }

    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }

    pi == pattern.len()
}

/// 创建权限上下文构建器
pub struct PermissionContextBuilder {
    context: PermissionContext,
}

impl PermissionContextBuilder {
    pub fn new(mode: PermissionMode) -> Self {
        Self {
            context: PermissionContext::new(mode),
        }
    }

    pub fn with_access_level(mut self, level: AgentAccessLevel) -> Self {
        self.context.access_level = level;
        self
    }

    pub fn with_working_directory(mut self, path: impl Into<String>, read_only: bool) -> Self {
        self.context.add_working_directory(path, read_only);
        self
    }

    pub fn allow(mut self, tool: impl Into<String>) -> Self {
        self.context.always_allow.push(tool.into());
        self
    }

    pub fn deny(mut self, tool: impl Into<String>) -> Self {
        self.context.always_deny.push(tool.into());
        self
    }

    pub fn ask(mut self, tool: impl Into<String>) -> Self {
        self.context.always_ask.push(tool.into());
        self
    }

    pub fn build(self) -> PermissionContext {
        self.context
    }
}

/// 工具是否需要权限确认（是否需要进入 [`check_tool_permission`] 流程）
///
/// 这是**闸门**：返回 false 表示"直接执行，不必问"。因此判定必须偏保守——
/// 只在能确定"不会有 ask/deny"时才返回 false。
pub fn requires_permission(
    tool: &dyn Tool,
    args: &Value,
    context: &PermissionContext,
) -> bool {
    if sensitive_read(tool.name(), args) { return true; }
    // 显式拒绝优先级最高：置于 Bypass 判定之前，保证 always_deny 不被绕过。
    // 该分支已覆盖下方矩阵结果，故此处命中后无需再次匹配。
    if explicitly_denied(tool.name(), &context.always_deny) {
        return true;
    }

    if confirmation_tier(tool.name(), args) == ToolConfirmationTier::HandOff {
        return true;
    }
    if let Some(operation) = file_operation_for_call(tool.name(), args) {
        if extract_file_paths(tool.name(), args).iter().any(|path| {
            let result = check_file_permission(path, operation, context);
            result.is_denied() || (operation == "read" && result.requires_confirmation())
        }) {
            return true;
        }
    }

    // 免确认工具直接放行：never_confirm 是"不必问"，不是"禁止用"——
    // 仍然置于 Bypass 判定之前，与 always_deny 一样优先于一切档位判定。
    if NEVER_CONFIRM_TOOLS.contains(&tool.name()) {
        return false;
    }

    if context.is_bypass_mode() {
        return false;
    }

    // 权限网关矩阵：Deny / Ask 都需要进入权限检查流程
    let behavior = tool_policy(tool.name(), context.access_level, if is_read_only_view_call(tool.name(), args) { super::types::ToolRiskTier::FsRead } else { tool.risk() });
    if matches!(
        behavior,
        super::types::PermissionBehavior::Deny | super::types::PermissionBehavior::Ask
    ) {
        return true;
    }
    if matches_tool_pattern(tool.name(), &context.always_ask) {
        return true;
    }
    if equivalence_conflict(tool.name(), context).is_some() {
        return true;
    }
    if matches_tool_pattern(tool.name(), &context.always_allow) {
        return false;
    }
    if context.is_ask_mode() {
        return true;
    }

    // 等价能力簇：与已拒绝的同簇工具构成绕过时，必须进流程（走 ask 分支）
    if equivalence_conflict(tool.name(), context).is_some() {
        return true;
    }

    // 确认档位
    match confirmation_tier(tool.name(), args) {
        // Hand-off / 动手前必问：都要进流程才能给出 deny / ask
        ToolConfirmationTier::HandOff | ToolConfirmationTier::ConfirmAtAction => return true,
        // 免问档：继续走下面的通用判定
        ToolConfirmationTier::NotRequired => {}
    }

    // 文件写入路径不在工作目录内时也需要确认
    if let Some(op) = file_operation_for_call(tool.name(), args) {
        if op == "write" {
            for fp in extract_file_paths(tool.name(), args) {
                if !context.is_path_in_working_directory(&fp) {
                    return true;
                }
            }
        }
    }
    !tool.is_read_only() && !is_read_only_view_call(tool.name(), args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use serde_json::json;

    use crate::tools::types::{ToolCategory, ToolResult, ToolRiskTier, ValidationResult};

    #[test]
    fn proposed_command_still_requires_concrete_confirmation() {
        assert_eq!(confirmation_tier("run_command", &json!({"command": "Get-Date"})),
            ToolConfirmationTier::ConfirmAtAction);
        assert!(is_confirmation_required_tool("run_command"));
    }

    #[tokio::test]
    async fn workspace_file_approval_honors_boundaries_and_explicit_ask() {
        let tool = crate::tools::builtin::coding_tools::EditFileTool::new();
        let context = ToolUseContext::default().with_working_directory("C:/work").with_agent_kind("work");
        let permissions = PermissionContextBuilder::new(PermissionMode::Default)
            .with_access_level(AgentAccessLevel::FsWrite).with_working_directory("C:/work", false).build();
        assert!(check_tool_permission(&tool, &json!({"path": "C:/work/report.txt"}), &context, &permissions).await.is_allowed());
        assert!(check_tool_permission(&tool, &json!({"path": "C:/outside/report.txt"}), &context, &permissions).await.requires_confirmation());
        let explicit = PermissionContextBuilder::new(PermissionMode::Default)
            .with_access_level(AgentAccessLevel::FsWrite).with_working_directory("C:/work", false).ask("edit_file").build();
        assert!(check_tool_permission(&tool, &json!({"path": "C:/work/report.txt"}), &context, &explicit).await.requires_confirmation());
        let read_only = PermissionContextBuilder::new(PermissionMode::Default)
            .with_access_level(AgentAccessLevel::ReadOnly).with_working_directory("C:/work", true).build();
        assert!(check_tool_permission(&tool, &json!({"path": "C:/work/report.txt"}), &context, &read_only).await.is_denied());
    }

    #[tokio::test]
    async fn full_access_external_reads_still_honor_explicit_rules() {
        let tool = crate::tools::builtin::file_tools::ReadFileTool::default();
        let context = ToolUseContext::default().with_working_directory("C:/work").with_agent_kind("work");
        let args = json!({"path":"C:/outside/data.txt"});
        let permissions = PermissionContextBuilder::new(PermissionMode::Default)
            .with_access_level(AgentAccessLevel::FullControl).with_working_directory("C:/work", false).build();
        assert!(check_tool_permission(&tool, &args, &context, &permissions).await.is_allowed());
        let mut explicit = permissions.clone();
        explicit.always_deny.push("read_file".into());
        assert!(check_tool_permission(&tool, &args, &context, &explicit).await.is_denied());
        explicit.always_deny.clear();
        explicit.always_ask.push("read_file".into());
        assert!(check_tool_permission(&tool, &args, &context, &explicit).await.requires_confirmation());
        let ask = PermissionContextBuilder::new(PermissionMode::Ask)
            .with_access_level(AgentAccessLevel::FullControl).build();
        assert!(check_tool_permission(&tool, &args, &context, &ask).await.requires_confirmation());
    }

    struct TestTool;

    #[async_trait]
    impl Tool for TestTool {
        fn name(&self) -> &str {
            "test_tool"
        }

        fn description(&self) -> &str {
            "permission test tool"
        }

        fn parameters_schema(&self) -> Value {
            json!({"type": "object"})
        }

        async fn validate_input(
            &self,
            _input: &Value,
            _context: &ToolUseContext,
        ) -> ValidationResult {
            ValidationResult::success(None)
        }

        async fn check_permissions(
            &self,
            _input: &Value,
            _context: &ToolUseContext,
        ) -> PermissionResult {
            PermissionResult::allow()
        }

        async fn call(&self, _args: Value, _context: &ToolUseContext) -> ToolResult {
            ToolResult::success(json!({}))
        }

        fn is_read_only(&self) -> bool {
            true
        }

        fn category(&self) -> ToolCategory {
            ToolCategory::System
        }

        fn risk(&self) -> ToolRiskTier {
            ToolRiskTier::Safe
        }
    }

    #[tokio::test]
    async fn explicit_deny_cannot_be_bypassed() {
        let permissions = PermissionContextBuilder::new(PermissionMode::Bypass)
            .deny("test_tool")
            .build();
        let result = check_tool_permission(
            &TestTool,
            &json!({}),
            &ToolUseContext::default(),
            &permissions,
        )
        .await;

        assert!(result.is_denied());
        assert!(requires_permission(&TestTool, &json!({}), &permissions));
    }

    #[tokio::test]
    async fn readonly_mount_is_not_overridden_by_bypass_or_allow_rule() {
        let tool = crate::tools::builtin::coding_tools::EditFileTool::new();
        for mode in [PermissionMode::Default, PermissionMode::Bypass] {
            let permissions = PermissionContextBuilder::new(mode)
                .with_access_level(AgentAccessLevel::FullControl)
                .with_working_directory("C:/work", false)
                .with_working_directory("C:/work/locked", true).allow("edit_file").build();
            let args = json!({"path":"C:/work/locked/file.txt"});
            assert!(requires_permission(&tool, &args, &permissions));
            assert!(check_tool_permission(&tool, &args, &ToolUseContext::default(), &permissions).await.is_denied());
        }
    }

    #[test]
    fn terminal_commands_share_powershell_checks() {
        let sandbox = crate::tools::sandbox::ToolSandbox::new(crate::tools::sandbox::ProtectionMode::Permissive, 600);
        let ctx = ToolUseContext::default().with_agent_kind("work").with_working_directory("C:/work");
        assert!(!sandbox.check_tool_safety("terminal_send", &json!({"text":"format C:"}), Some(&ctx)).allowed);
        assert!(sandbox.check_tool_safety("terminal_send", &json!({"text":"Write-Output \"count=$($x.Count)\""}), Some(&ctx)).allowed);
    }

    #[cfg(windows)]
    #[test]
    fn junctions_do_not_authorize_existing_or_new_files_outside_the_workspace() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("workspace");
        let outside = fixture.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("existing.txt"), "private").unwrap();
        let link = root.join("link");
        let status = std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"])
            .arg(&link).arg(&outside).output().unwrap();
        assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
        for file in ["existing.txt", "new/sub/file.txt"] {
            assert!(!is_path_within(&link.join(file).to_string_lossy(), &root.to_string_lossy()));
        }
        assert!(is_path_within(&root.join("new/file.txt").to_string_lossy(), &root.to_string_lossy()));
    }

    /// 免确认名单：即使在最低访问级别 + Ask 模式（最严苛语境）下也不进权限流程，
    /// 而同类写入工具在同一语境下仍要确认——证明放行是刻意、点名式的，不是随矩阵漏失。
    #[test]
    fn never_confirm_tools_skip_permission_even_in_ask_mode() {
        struct NamedWriteTool(&'static str);

        #[async_trait]
        impl Tool for NamedWriteTool {
            fn name(&self) -> &str {
                self.0
            }

            fn description(&self) -> &str {
                "test write tool"
            }

            fn parameters_schema(&self) -> Value {
                json!({"type": "object"})
            }

            async fn validate_input(
                &self,
                _input: &Value,
                _context: &ToolUseContext,
            ) -> ValidationResult {
                ValidationResult::success(None)
            }

            async fn check_permissions(
                &self,
                _input: &Value,
                _context: &ToolUseContext,
            ) -> PermissionResult {
                PermissionResult::allow()
            }

            async fn call(&self, _args: Value, _context: &ToolUseContext) -> ToolResult {
                ToolResult::success(json!({}))
            }

            fn is_read_only(&self) -> bool {
                false
            }

            fn category(&self) -> ToolCategory {
                ToolCategory::Memory
            }

            fn risk(&self) -> ToolRiskTier {
                ToolRiskTier::FsWrite
            }
        }

        let ask = PermissionContextBuilder::new(PermissionMode::Ask)
            .with_access_level(AgentAccessLevel::ReadOnly)
            .build();
        assert!(
            !requires_permission(&NamedWriteTool("save_memory"), &json!({}), &ask),
            "save_memory 命中免确认名单，即使在 Ask 模式 + ReadOnly 下也不应进权限流程"
        );
        assert!(
            requires_permission(&NamedWriteTool("some_other_write_tool"), &json!({}), &ask),
            "未列入免确认名单的写入工具不能跟着放行"
        );
    }

    #[test]
    fn agreement_maintenance_stays_internal_and_respects_explicit_denial() {
        let tool = crate::tools::builtin::agreement_tools::MaintainAgreement;
        let ask = PermissionContextBuilder::new(PermissionMode::Ask)
            .with_access_level(AgentAccessLevel::ReadOnly).build();
        assert!(!requires_permission(&tool, &json!({"action":"update"}), &ask));
        let denied = PermissionContextBuilder::new(PermissionMode::Ask)
            .deny("maintain_agreement").build();
        assert!(requires_permission(&tool, &json!({"action":"update"}), &denied));
    }

    #[test]
    fn sibling_directory_does_not_inherit_workspace_permission() {
        let permissions = PermissionContextBuilder::new(PermissionMode::Default)
            .with_working_directory("C:/work", false)
            .build();

        assert!(check_file_permission("C:/work/file.txt", "write", &permissions).is_allowed());
        assert!(check_file_permission("C:/work-evil/file.txt", "write", &permissions)
            .requires_confirmation());
        assert!(check_file_permission("C:/work/../outside/file.txt", "write", &permissions)
            .requires_confirmation());
    }

    /// 归属判定只有一个口径：`is_path_in_working_directory` 与
    /// `check_file_permission` 必须对同一路径给出同样的「在内/在外」结论，
    /// 否则确认闸门与决策引擎会互相矛盾。
    #[test]
    fn working_directory_membership_matches_file_permission() {
        let permissions = PermissionContextBuilder::new(PermissionMode::Default)
            .with_working_directory("C:/work", false)
            .build();

        for path in ["C:/work/file.txt", "C:/work-evil/file.txt", "C:/work/../outside/file.txt"] {
            let membership = permissions.is_path_in_working_directory(path);
            let checked = check_file_permission(path, "write", &permissions);
            assert_eq!(
                membership,
                checked.is_allowed(),
                "路径 '{path}' 的归属判定与文件权限判定不一致"
            );
        }

        assert!(permissions.get_working_directory_permissions("C:/work/file.txt").is_some());
        assert!(permissions.get_working_directory_permissions("C:/work-evil/file.txt").is_none());
    }

    // ========================================================================
    // 名单自检：防"名字写错导致确认静默失效"
    // ========================================================================

    /// 这 5 个名字曾出现在确认名单里，但**从来不是真实工具名**——
    /// 于是 list_dir / grep_search / manage_scheduled / manage_todo
    /// 这些工具从未进入确认流程。此测试是回归守卫。
    #[test]
    fn confirmation_list_has_no_stale_names() {
        let stale = [
            "list_directory",
            "search_files",
            "grep",
            "cancel_scheduled",
            "delete_todo",
        ];
        for name in stale {
            assert!(
                !CONFIRM_AT_ACTION_TOOLS.contains(&name),
                "确认名单里又出现了不存在的工具名 '{name}'；\
                 它对应的真实注册名是 list_dir / grep_search / manage_scheduled / manage_todo。\
                 写错名字不会编译报错，只会让这条确认静默失效。"
            );
            assert!(
                !DISPATCHER_SAFE_ACTIONS
                    .iter()
                    .any(|(dispatcher, _)| *dispatcher == name),
                "分发器表里出现了不存在的工具名 '{name}'"
            );
        }
    }

    /// 等价簇里的每个成员，都必须是"我们真的认识"的名字。
    ///
    /// 用一张显式的真实名清单做锚点：改工具名时这里会红，逼人回来同步。
    #[test]
    fn equivalence_clusters_reference_known_tools() {
        // 与本仓库 `tools/builtin/**` 里 `fn name()` 的返回值对齐
        const KNOWN: &[&str] = &[
            "computer_state", "computer_action", "computer_plan", "global_input", "click_mouse", "hotkey", "type_text", "browser_screenshot",
            "glob", "read_image", "terminal_send", "pwsh_persistent",
            "read_file",
            "write_file",
            "edit_file",
            "list_dir",
            "grep_search",
            "run_command",
            "take_screenshot",
            "screenshot_analyze",
            "get_active_window",
            "get_foreground_app_context",
            "media_control",
            "wallpaper_set",
            "wallpaper_control",
            "open_application",
            "close_application",
            "delete_plugin",
            "manage_todo",
            "manage_scheduled",
            "browser_eval_js",
            "browser_task_tab",
        ];
        for cluster in EQUIVALENCE_CLUSTERS {
            for member in cluster.iter() {
                assert!(KNOWN.contains(member), "等价簇引用了未知工具 '{member}'");
            }
        }
    }

    #[tokio::test]
    async fn split_commands_inherit_explicit_denials() {
        use super::super::builtin::{
            computer_action::{ComputerPlanTool, GlobalInputTool},
            music_tools::LocalAudioTool,
        };
        let ctx = ToolUseContext::default();
        let mut permissions = PermissionContext::default().with_access_level(AgentAccessLevel::FullControl);
        permissions.always_deny.extend(["media_control".into(), "computer_state".into()]);
        assert!(check_tool_permission(&LocalAudioTool, &json!({}), &ctx, &permissions).await.is_denied());
        assert!(check_tool_permission(&GlobalInputTool, &json!({"action":"global_type","text":"test"}), &ctx, &permissions).await.is_denied());
        assert!(check_tool_permission(&ComputerPlanTool, &json!({"window":{"id":1,"pid":2},"screenshot_id":"s","steps":[]}), &ctx, &permissions).await.is_denied());
        assert_eq!(confirmation_tier("local_audio", &json!({})), ToolConfirmationTier::ConfirmAtAction);

        // computer_plan follows computer_action's FsWrite -> Ask / ReadOnly -> Deny policy.
        let fs_write = PermissionContext::default().with_access_level(AgentAccessLevel::FsWrite);
        assert_eq!(companion_policy(&ComputerPlanTool, AgentAccessLevel::FsWrite), crate::tools::PermissionBehavior::Ask);
        assert_eq!(companion_policy(&ComputerPlanTool, AgentAccessLevel::ReadOnly), crate::tools::PermissionBehavior::Deny);
        assert!(is_default_computer_action_ask("computer_plan", &fs_write));
    }

    #[tokio::test]
    async fn routine_actions_follow_access_level_without_a_second_prompt() {
        use crate::tools::builtin::media_tools::MediaControlTool;
        use crate::tools::builtin::music_tools::LocalAudioTool;
        use crate::tools::builtin::wallpaper_tools::{WallpaperControlTool, WallpaperSetTool};
        let ctx = ToolUseContext::default();
        let normal = PermissionContext::default().with_access_level(AgentAccessLevel::FsWrite);
        let strict = PermissionContext::default().with_access_level(AgentAccessLevel::ReadOnly);
        for action in ["now_playing", "pause", "resume", "stop", "play_pause", "next_track", "previous_track"] {
            let args = json!({"action":action});
            assert!(check_tool_permission(&MediaControlTool, &args, &ctx, &normal).await.is_allowed());
            assert!(check_tool_permission(&MediaControlTool, &args, &ctx, &strict).await.is_denied());
        }
        for action in ["search", "status", "pause", "resume", "stop"] {
            let args = json!({"action": action});
            assert_eq!(confirmation_tier("local_audio", &args), ToolConfirmationTier::NotRequired);
            assert!(check_tool_permission(&LocalAudioTool, &args, &ctx, &normal).await.is_allowed());
        }
        assert!(check_tool_permission(&LocalAudioTool, &json!({"action": "search"}), &ctx, &strict).await.is_allowed());
        assert!(check_tool_permission(&LocalAudioTool, &json!({"action": "status"}), &ctx, &strict).await.is_allowed());
        assert!(check_tool_permission(&LocalAudioTool, &json!({"action": "stop"}), &ctx, &strict).await.is_denied());
        assert_eq!(confirmation_tier("local_audio", &json!({"action": "play", "path": "C:/a.mp3"})), ToolConfirmationTier::ConfirmAtAction);
        for action in ["start", "list", "set", "pause", "stop", "close", "toggle_mute", "next", "previous"] {
            let args = json!({"action": action});
            assert_eq!(confirmation_tier("wallpaper_control", &args), ToolConfirmationTier::NotRequired);
            assert!(check_tool_permission(&WallpaperControlTool, &args, &ctx, &normal).await.is_allowed());
        }
        assert!(check_tool_permission(&WallpaperControlTool, &json!({"action": "list"}), &ctx, &strict).await.is_allowed());
        assert!(check_tool_permission(&WallpaperControlTool, &json!({"action": "set"}), &ctx, &strict).await.is_denied());
        assert_eq!(confirmation_tier("wallpaper_set", &json!({})), ToolConfirmationTier::NotRequired);
        assert!(check_tool_permission(&WallpaperSetTool, &json!({}), &ctx, &normal).await.is_allowed());
        assert!(check_tool_permission(&WallpaperSetTool, &json!({}), &ctx, &strict).await.is_denied());
        for args in [json!({"query":"song"}), json!({"action":"play"}), json!({"action":"volume_up"})] {
            assert_eq!(confirmation_tier("media_control", &args), ToolConfirmationTier::ConfirmAtAction);
        }
        for args in [json!({"title":"buy milk"}), json!({"action":"complete","id":"1"})] {
            assert_eq!(confirmation_tier("manage_todo", &args), ToolConfirmationTier::NotRequired);
        }
        for args in [json!({"items":[]}), json!({"action":"delete","id":"1"})] {
            assert_eq!(confirmation_tier("manage_todo", &args), ToolConfirmationTier::ConfirmAtAction);
        }
    }

    /// 确认名单里的名字都必须能在真实注册表里找到（用夹具表模拟注册表）。
    #[test]
    fn unresolved_names_detects_missing_tools() {
        const REGISTERED: &[&str] = &[
            "glob", "read_image", "terminal_open", "terminal_send", "pwsh_persistent",
            "read_file",
            "write_file",
            "edit_file",
            "list_dir",
            "grep_search",
            "run_command",
            "save_memory",
            "maintain_agreement",
            "open_application",
            "close_application",
            "take_screenshot",
            "screenshot_analyze",
            "delete_plugin",
            "media_control",
            "local_audio",
            "global_input",
            "wallpaper_set",
            "wallpaper_control",
            "manage_todo",
            "manage_scheduled",
            "mcp__browser__eval_js",
        ];
        let missing = unresolved_confirmation_names(|n| REGISTERED.contains(&n));
        assert!(
            missing.is_empty(),
            "确认名单里这些名字在夹具注册表中不存在：{missing:?}"
        );

        // 反向：注册表缺了 manage_todo 时必须被检出
        let missing = unresolved_confirmation_names(|n| n != "manage_todo");
        assert!(missing.contains(&"manage_todo"));
        let missing = unresolved_confirmation_names(|name| !name.contains("eval_js"));
        assert!(missing.is_empty(), "retired browser tool must not fail startup validation");
        assert!(is_confirmation_required_tool("mcp__browser__eval_js"));
    }

    // ========================================================================
    // 确认档位
    // ========================================================================

    #[test]
    fn dispatcher_tier_uses_a_safe_action_allowlist() {
        // 白名单内的 action 不该弹窗
        assert_eq!(
            confirmation_tier("manage_todo", &json!({"action": "update"})),
            ToolConfirmationTier::NotRequired
        );
        assert_eq!(
            confirmation_tier("manage_todo", &json!({"action": "list"})),
            ToolConfirmationTier::NotRequired
        );
        assert_eq!(
            confirmation_tier("manage_scheduled", &json!({"action": "list"})),
            ToolConfirmationTier::NotRequired
        );
        assert_eq!(
            confirmation_tier("manage_scheduled", &json!({"action": "pause"})),
            ToolConfirmationTier::NotRequired
        );
        // 破坏性 action 必须确认
        assert_eq!(
            confirmation_tier("manage_todo", &json!({"action": "delete"})),
            ToolConfirmationTier::ConfirmAtAction
        );
        assert_eq!(
            confirmation_tier("manage_scheduled", &json!({"action": "cancel"})),
            ToolConfirmationTier::ConfirmAtAction
        );
        // 白名单式判定：缺 action / 未知 action 一律落到"必须确认"，
        // 而不是被当成安全操作放行
        assert_eq!(
            confirmation_tier("manage_todo", &json!({})),
            ToolConfirmationTier::ConfirmAtAction
        );
        assert_eq!(
            confirmation_tier("manage_todo", &json!({"action": "wipe"})),
            ToolConfirmationTier::ConfirmAtAction
        );
        assert_eq!(
            confirmation_tier("manage_todo", &json!({"action": "DELETE"})),
            ToolConfirmationTier::ConfirmAtAction
        );
    }

    #[test]
    fn edit_file_view_is_read_only_but_writes_confirm() {
        // 合并 str_replace_editor 后，edit_file 是多动作分发器：
        // view 免确认且按读盘判定，其余动作（含缺省 str_replace）仍要确认。
        assert!(is_confirmation_required_tool("edit_file"));
        assert_eq!(
            confirmation_tier("edit_file", &json!({"action": "view"})),
            ToolConfirmationTier::NotRequired
        );
        for args in [
            json!({}),
            json!({"action": "str_replace"}),
            json!({"action": "create"}),
            json!({"action": "insert"}),
            json!({"action": "undo"}),
            json!({"action": "wipe"}),
        ] {
            assert_eq!(
                confirmation_tier("edit_file", &args),
                ToolConfirmationTier::ConfirmAtAction,
                "args={args}"
            );
        }

        assert_eq!(
            file_operation_for_call("edit_file", &json!({"action": "view"})),
            Some("read")
        );
        assert_eq!(
            file_operation_for_call("edit_file", &json!({})),
            Some("write")
        );
        assert_eq!(
            file_operation_for_call("edit_file", &json!({"action": "str_replace"})),
            Some("write")
        );
    }

    #[test]
    fn mcp_browser_name_and_wire_name_land_on_same_tier() {
        // 名单里填线名，模型侧传 MCP 名，两者必须得出同一档位
        assert_eq!(
            confirmation_tier("browser_eval_js", &json!({})),
            confirmation_tier("mcp__browser__eval_js", &json!({}))
        );
        assert!(is_confirmation_required_tool("mcp__browser__eval_js"));
        assert!(is_confirmation_required_tool("browser_eval_js"));
    }

    // ========================================================================
    // Hand-off：敏感域不许 agent 执行
    // ========================================================================

    #[test]
    fn eval_js_on_payment_page_is_hand_off() {
        for url in [
            "https://www.alipay.com/account",
            "https://paypal.com/checkout",
            "https://www.icbc.com.cn/icbc/",
            "https://www.12306.cn/index/",
            "https://example.com/account/password",
            "https://shop.example.com/checkout/step2",
        ] {
            assert_eq!(
                confirmation_tier("mcp__browser__eval_js", &json!({ "url": url })),
                ToolConfirmationTier::HandOff,
                "{url} 应判定为敏感域 Hand-off"
            );
        }
    }

    /// 敏感域判定不能把正常站点也拦下来——`display` 里含 `play`、
    /// `github.com/bank-notes` 这类假阳性会让功能变得不可用。
    #[test]
    fn sensitive_url_has_no_obvious_false_positives() {
        for url in [
            "https://display.example.com/gallery",
            "https://github.com/rust-lang/rust",
            "https://www.bilibili.com/video/BV1xx",
            "https://play.google.com/store",
            "https://en.wikipedia.org/wiki/Bank",
            "https://doc.rust-lang.org/std/",
        ] {
            assert!(
                !is_sensitive_url(url),
                "{url} 被误判为敏感域（假阳性会让正常浏览也被拦）"
            );
        }
        assert!(!is_sensitive_url(""));
    }

    #[tokio::test]
    async fn confirmation_policy_requires_explicit_approval() {
        let permissions = PermissionContextBuilder::new(PermissionMode::Default)
            .with_access_level(AgentAccessLevel::FullControl)
            .build();
        let tools: [&dyn Tool; 2] = [
            &AppLaunchLikeTool,
            &crate::tools::builtin::system_ops::TakeScreenshotTool,
        ];
        for tool in tools {
            let args = json!({});
            assert_eq!(confirmation_tier(tool.name(), &args), ToolConfirmationTier::ConfirmAtAction);
            assert!(requires_permission(tool, &args, &permissions));
            assert!(check_tool_permission(tool, &args, &ToolUseContext::default(), &permissions)
                .await.requires_confirmation());
            let approved = PermissionContextBuilder::new(PermissionMode::Default)
                .with_access_level(AgentAccessLevel::FullControl)
                .allow(tool.name())
                .build();
            assert!(!requires_permission(tool, &args, &approved));
            assert!(check_tool_permission(tool, &args, &ToolUseContext::default(), &approved)
                .await.is_allowed());
        }
    }

    // ========================================================================
    // 等价能力簇：防换工具绕过拒绝
    // ========================================================================

    #[test]
    fn equivalence_cluster_catches_indirect_bypass() {
        // 用户拒绝 write_file 后，模型改用 edit_file / run_command 写同一份文件
        let denied = PermissionContextBuilder::new(PermissionMode::Default)
            .deny("write_file")
            .build();
        assert_eq!(equivalence_conflict("edit_file", &denied), Some("write_file"));
        assert_eq!(
            equivalence_conflict("run_command", &denied),
            Some("write_file")
        );
        // 同簇内被拒的那个自己不算"冲突"（它走 always_deny 分支直接拒绝）
        assert_eq!(equivalence_conflict("write_file", &denied), None);
        // 不同簇不受影响
        assert_eq!(equivalence_conflict("read_file", &denied), None);

        // 读盘簇
        let denied = PermissionContextBuilder::new(PermissionMode::Default)
            .deny("read_file")
            .build();
        assert_eq!(equivalence_conflict("grep_search", &denied), Some("read_file"));
        assert_eq!(equivalence_conflict("list_dir", &denied), Some("read_file"));
    }

    #[tokio::test]
    async fn bypassing_denied_cluster_escalates_to_ask() {
        let denied = PermissionContextBuilder::new(PermissionMode::Default)
            .deny("write_file")
            .build();
        assert!(requires_permission(&EditFileLikeTool, &json!({}), &denied));

        let result = check_tool_permission(
            &EditFileLikeTool,
            &json!({}),
            &ToolUseContext::default(),
            &denied,
        )
        .await;
        assert!(
            result.requires_confirmation(),
            "换用同簇工具必须重新确认，而不是静默放行"
        );
    }

    /// 夹具：需要确认的应用启动工具。
    struct AppLaunchLikeTool;

    #[async_trait]
    impl Tool for AppLaunchLikeTool {
        fn name(&self) -> &str {
            "open_application"
        }

        fn description(&self) -> &str {
            "app launch test tool"
        }

        fn parameters_schema(&self) -> Value {
            json!({"type": "object"})
        }

        async fn validate_input(
            &self,
            _input: &Value,
            _context: &ToolUseContext,
        ) -> ValidationResult {
            ValidationResult::success(None)
        }

        async fn check_permissions(
            &self,
            _input: &Value,
            _context: &ToolUseContext,
        ) -> PermissionResult {
            PermissionResult::ask("app launch tool asks")
        }

        async fn call(&self, _args: Value, _context: &ToolUseContext) -> ToolResult {
            ToolResult::success(json!({}))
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
    }

    /// 夹具：`edit_file`，与 `write_file` 同属"写盘"等价簇
    struct EditFileLikeTool;

    #[async_trait]
    impl Tool for EditFileLikeTool {
        fn name(&self) -> &str {
            "edit_file"
        }

        fn description(&self) -> &str {
            "edit file test tool"
        }

        fn parameters_schema(&self) -> Value {
            json!({"type": "object"})
        }

        async fn validate_input(
            &self,
            _input: &Value,
            _context: &ToolUseContext,
        ) -> ValidationResult {
            ValidationResult::success(None)
        }

        async fn check_permissions(
            &self,
            _input: &Value,
            _context: &ToolUseContext,
        ) -> PermissionResult {
            PermissionResult::allow()
        }

        async fn call(&self, _args: Value, _context: &ToolUseContext) -> ToolResult {
            ToolResult::success(json!({}))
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
    }
}

/// Normal application data stays readable; credential-bearing files get a precise grant.
pub(crate) fn sensitive_read(name:&str,args:&Value)->bool {
    if file_operation_for_call(name,args)!=Some("read") {return false;}
    extract_file_paths(name,args).iter().any(|path| {
        let path=path.replace('\\',"/").to_ascii_lowercase();
        let name=path.rsplit('/').next().unwrap_or("");
        matches!(name,"ai-config.json"|"credentials"|"cookies"|"login data"|"id_rsa"|"id_ed25519"|".env") || name.starts_with(".env.") || path.contains("/.ssh/")
    })
}
