//! 扩展系统工具 - 剪贴板、URL、文件夹、系统信息

use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::{AppHandle, Manager};

use crate::state::AppState;
use crate::tools::types::{
    PermissionResult, Tool, ToolCategory, ToolResult, ToolRiskTier, ToolUseContext, ValidationResult,
};
use crate::utils::process::silent_command;

/// 全局 AppHandle（由 lib.rs setup 注入，用于读取 AppState 中的 WorldStateProvider）
static APP_HANDLE: Lazy<RwLock<Option<AppHandle>>> = Lazy::new(|| RwLock::new(None));

/// 注入 AppHandle（lib.rs setup 调用一次）
pub fn set_app_handle(handle: AppHandle) {
    *APP_HANDLE.write() = Some(handle);
}

/// open_url 工具 - 优先使用内置浏览器，并将对应页面带到前台。
pub struct OpenUrlTool;

impl OpenUrlTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for OpenUrlTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for OpenUrlTool {
    fn name(&self) -> &str {
        "open_url"
    }

    fn description(&self) -> &str {
        "Open the URL in the embedded browser and bring its page to the foreground; use the system browser only if the embedded browser is unavailable."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "优先在内置浏览器中打开网址，并将对应页面显示到前台；内置浏览器不可用时使用系统浏览器。",
            "ja" => "内蔵ブラウザーでURLを開いて前面に表示する。利用できない場合はシステムブラウザーを使う。",
            _ => self.description(),
        }
    }

    fn anti_use_cases(&self) -> &[&str] {
        &[
            "Open local files or folders (use open_folder instead)",
            "Launch applications (use open_application instead)",
            "Research public information (use web_search)",
            "Follow a visible link in the embedded browser (use its live snapshot and click)",
        ]
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "帮我打开这个链接\n打开这个网址\n访问一下这个地址",
            "en" => "open this link\ngo to this URL\nvisit this address",
            "ja" => "このリンクを開いて\nこのURLを開いて\nこのアドレスへ",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "URL to open"}
            },
            "required": ["url"]
        })
    }

    fn parameters_schema_in(&self, lang: &str) -> Value {
        match lang {
            "zh" => json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "要打开的 URL"}
                },
                "required": ["url"]
            }),
            "ja" => json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "開く URL"}
                },
                "required": ["url"]
            }),
            _ => self.parameters_schema(),
        }
    }

    async fn validate_input(&self, input: &Value, _context: &ToolUseContext) -> ValidationResult {
        let url = match input.get("url").and_then(|v| v.as_str()) {
            Some(u) if !u.is_empty() => u.to_string(),
            _ => return ValidationResult::failure("url 是必填项且不能为空", 2),
        };
        if let Err(error) = crate::browser_bridge::navigation::browser_page_url(&url) {
            return ValidationResult::failure(&error, 2);
        }
        ValidationResult::success(None)
    }

    async fn check_permissions(&self, _input: &Value, _context: &ToolUseContext) -> PermissionResult {
        PermissionResult::ask("打开浏览器需要用户确认")
    }

    async fn call(&self, args: Value, _context: &ToolUseContext) -> ToolResult {
        let url = match crate::browser_bridge::navigation::browser_page_url(args.get("url").and_then(Value::as_str).unwrap_or("")) {
            Ok(url) => url,
            Err(error) => return ToolResult::standard_error(&error, None, None),
        };
        let app = APP_HANDLE.read().clone();
        let mut fallback_reason = "内置浏览器尚未初始化".to_string();
        if let Some(app) = app {
            let state = app.try_state::<Arc<AppState>>().map(|state| state.inner().clone());
            if let Some(state) = state {
                match crate::browser_bridge::navigation::open_browser_page(&app, &state.browser_bridge, Some(url.clone())).await {
                    Ok(()) => return ToolResult::standard_success(
                        &format!("已在内置浏览器打开并前台显示: {url}"),
                        Some(json!({"url":url,"browser":"embedded","foreground":true})),
                    ),
                    Err(error) => fallback_reason = error,
                }
            }
        }

        #[cfg(target_os = "windows")]
        {
            match silent_command("explorer").arg(&url).spawn() {
                Ok(_) => {
                    return ToolResult::standard_success(
                        &format!("内置浏览器不可用，已使用系统浏览器打开: {url}"),
                        Some(json!({ "url": url, "browser":"system", "fallback_reason":fallback_reason })),
                    );
                }
                Err(e) => {
                    return ToolResult::standard_error(
                        &format!("打开 URL 失败: {e}"),
                        None,
                        None,
                    );
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (url, fallback_reason);
            ToolResult::standard_error("当前平台不支持打开 URL", None, None)
        }
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    /// 始终全量加载（核心工具）
    fn always_load(&self) -> bool {
        true
    }

    /// 搜索提示
    fn search_hint(&self) -> &str {
        "open URL link"
    }

    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::Network
    }
}

/// get_active_window 工具 - 获取当前活动窗口标题
pub struct GetActiveWindowTool;

impl GetActiveWindowTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GetActiveWindowTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for GetActiveWindowTool {
    fn name(&self) -> &str {
        "get_active_window"
    }

    fn description(&self) -> &str {
        "Get the title of the current foreground active window."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "获取当前前台活动窗口的标题。",
            "ja" => "現在のフォアグラウンドアクティブウィンドウのタイトルを取得する。",
            _ => self.description(),
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "我现在开着什么\n当前窗口是哪个\n看看活动窗口",
            "en" => "what window is active\nwhich window is focused\nwhat's currently open",
            "ja" => "今アクティブなウィンドウは\n前面のウィンドウは\n今開いてるのは",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn parameters_schema_in(&self, lang: &str) -> Value {
        match lang {
            "zh" => json!({"type": "object"}),
            "ja" => json!({"type": "object"}),
            _ => self.parameters_schema(),
        }
    }

    async fn validate_input(&self, _input: &Value, _context: &ToolUseContext) -> ValidationResult {
        ValidationResult::success(None)
    }

    async fn check_permissions(&self, _input: &Value, _context: &ToolUseContext) -> PermissionResult {
        PermissionResult::allow()
    }

    async fn call(&self, _args: Value, _context: &ToolUseContext) -> ToolResult {
        let Some(environment) = crate::world::environment_agent::shared() else {
            return ToolResult::standard_error("环境智能体尚未就绪", Some("EnvironmentUnavailable"), None);
        };
        let context = environment.refresh_foreground();
        let window = context.current_window(chrono::Utc::now().timestamp_millis()).unwrap_or_default();
        ToolResult::standard_success("获取活动窗口成功", Some(json!({"title": window.title})))
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    // 长尾工具：延迟加载，需通过 tool_search 唤起
    fn should_defer(&self) -> bool {
        true
    }

    fn search_hint(&self) -> &str {
        "get current active window"
    }

    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::Safe
    }
}

fn resource_result(s: crate::world::resource_usage::Sample) -> ToolResult {
    use crate::world::resource_usage::Usage;
    let mut by_memory: Vec<_> = s.groups().filter(|p| p.bytes > 0).collect();
    by_memory.sort_by_key(|p| std::cmp::Reverse(p.bytes));
    by_memory.truncate(10);
    let mut by_cpu: Vec<_> = s.groups().filter(|p| p.cpu_pct > 0.).collect();
    by_cpu.sort_by(|a, b| b.cpu_pct.total_cmp(&a.cpu_pct));
    by_cpu.truncate(5);
    let memory_pct = 100. * s.used as f64 / s.total as f64;
    let row = |p: &Usage| json!({
        "name": p.name, "process_count": p.count,
        "total_memory_bytes": p.bytes, "peak_memory_bytes": p.peak,
        "cpu_usage_pct": (p.cpu_pct * 100.).round() / 100.,
    });
    let describe = |p: &Usage| format!("{} ({}): {:.1}% CPU, {:.0} MiB",
        p.name, p.count, p.cpu_pct, p.bytes as f64 / 1048576.);
    let leaders = |groups: &[&Usage]| groups.iter().take(3)
        .map(|p| describe(p)).collect::<Vec<_>>().join(", ");
    let own = s.companion.as_ref().map(describe).unwrap_or_else(|| "unknown".into());
    let message = format!(
        "采样 {} ms，整机 CPU {:.1}%，内存 {:.1}%（{:.1}/{:.1} GiB）。Vivian 含子进程合计 {}。可测 CPU 前列 [{}]。内存前列 [{}]。其余按同名进程合计，工作集可能重复计入共享页。部分进程不可测，短时采样无法确定风扇噪声原因。",
        s.elapsed_ms, s.cpu_pct, memory_pct, s.used as f64 / 1073741824.,
        s.total as f64 / 1073741824., own, leaders(&by_cpu), leaders(&by_memory)
    );
    ToolResult::standard_success(&message, Some(json!({
        "sample_ms": s.elapsed_ms, "cpu_usage_pct": s.cpu_pct,
        "memory_usage_pct": memory_pct, "memory_used_bytes": s.used, "memory_total_bytes": s.total,
        "companion_tree": s.companion.as_ref().map(row),
        "top_cpu_processes": by_cpu.into_iter().map(row).collect::<Vec<_>>(),
        "top_processes": by_memory.into_iter().map(row).collect::<Vec<_>>(),
    })))
}

#[cfg(test)]
#[test]
fn resource_usage_ranks_cpu_and_memory_independently() {
    use crate::world::resource_usage::{Sample, Usage};
    let result = resource_result(Sample {
        elapsed_ms: 510, cpu_pct: 42., used: 30, total: 100,
        companion: Some(Usage { name: "Vivian".into(), bytes: 1, count: 3, ..Default::default() }),
        others: (1..=12).map(|n| Usage {
            name: format!("app{n}"), count: 1, bytes: n * 1024, peak: n * 1024,
            cpu_pct: if n == 1 { 40. } else { 0. },
        }).collect(),
    });
    let payload = result.data.unwrap();
    let data = &payload["data"];
    assert_eq!(data["top_cpu_processes"][0]["name"], "app1");
    assert_eq!(data["top_cpu_processes"].as_array().unwrap().len(), 1);
    assert_eq!(data["top_processes"][0]["name"], "app12");
    assert_eq!(data["top_processes"].as_array().unwrap().len(), 10);
    assert_eq!(data["companion_tree"]["process_count"], 3);
    assert!(payload["message"].as_str().unwrap().contains("Vivian"));
}

/// On-demand process diagnostics exposed through computer_state(memory_usage).
pub struct GetMemoryUsageTool;

impl GetMemoryUsageTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GetMemoryUsageTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for GetMemoryUsageTool {
    fn name(&self) -> &str {
        "get_memory_usage"
    }

    fn description(&self) -> &str {
        "Sample CPU and RAM usage, top processes and Vivian's own process tree."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "采样当前 CPU 和内存占用、进程排名及 Vivian 自身进程树。",
            "ja" => "システムのメモリ使用量と、メモリを多く消費しているプロセス/アプリを調べる（実行ファイル名で集計、例：chrome.exe が N プロセス）。ユーザーがメモリの使用状況や動作が遅い原因、メモリ解放の方法を尋ねたときに使う。",
            _ => self.description(),
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "风扇呼呼转，你们很占用内存吗\n哪个进程占用CPU最高\n内存谁占的\n谁在吃内存\n电脑怎么这么卡\n内存占用高的应用有哪些\n内存快满了怎么办\n帮我看看内存\n怎么释放内存",
            "en" => "top CPU processes\nwhy is my fan so loud\nwhat's eating my memory\nwhy is my computer so slow\nwhich apps use the most memory\nmemory usage\nhow to free up RAM",
            "ja" => "CPU使用率の高いプロセス\nメモリの使用量が多い\nなんでパソコンが重いの\nメモリをたくさん使っているアプリ\nメモリを解放したい",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        })
    }

    fn parameters_schema_in(&self, lang: &str) -> Value {
        let _ = lang;
        self.parameters_schema()
    }

    async fn validate_input(&self, _input: &Value, _context: &ToolUseContext) -> ValidationResult {
        ValidationResult::success(None)
    }

    async fn check_permissions(&self, _input: &Value, _context: &ToolUseContext) -> PermissionResult {
        // 只读查询，无副作用，不需要用户确认
        PermissionResult::allow()
    }

    async fn call(&self, _args: Value, _context: &ToolUseContext) -> ToolResult {
        // Never hold the periodic collector lock or block the async chat worker.
        match tokio::task::spawn_blocking(crate::world::resource_usage::sample).await {
            Ok(Some(sample)) => resource_result(sample),
            _ => ToolResult::standard_error("系统资源采样失败，无法判断进程占用", None, None),
        }
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    // 长尾工具：延迟加载，需通过 tool_search 唤起（用户不问内存就不占上下文）
    fn should_defer(&self) -> bool {
        true
    }

    fn search_hint(&self) -> &str {
        "memory usage top processes ram cpu usage fan noise"
    }

    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::Safe
    }
}
