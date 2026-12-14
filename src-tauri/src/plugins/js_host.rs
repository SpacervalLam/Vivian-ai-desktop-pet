//! JS 插件宿主桥 —— 把插件目录中的 JS 代码接入宿主（provider 全链路插件化）
//!
//! 职责与装载语义：
//! - 插件 manifest 的 `js` 字段声明 JS 入口 glob（如 `["js/*.js"]` 或 `["js"]`），
//!   展开规则与 skills/tools 一致（一层 `*.js` 或整目录递归）
//! - 每个含 JS 的插件独占一个 [`JsRuntime`]（独立线程 + 独立全局对象与
//!   `ctx` 命名空间——插件间故障隔离，一个插件抛异常不影响其余插件）
//! - 贡献桥接（对齐 Cordis 的 `ctx.x()` 注册面）：
//!   - **Provider**：`ctx.provider(type, spec)` 贡献的 ProtocolSpec 编译后进入
//!     `protocol_registry` 的动态覆盖层，factory 按新 provider_type 路由到
//!     `DeclarativeProvider` —— **新协议纯靠插件接入，无需改 Rust**
//!   - **Skill**：`ctx.skill(name, desc, body)` 贡献经装载报告交给上层注册进
//!     SkillService（命名空间 `<plugin>/<skill>`）
//!   - **Mcp**：`ctx.mcp(id, config)` 贡献解析为 McpServerConfig 后由上层合并
//!     进 McpManager（与 manifest 声明的 mcp_servers 同一信任与归属规则）
//!   - **Tool**：`ctx.tool(name, desc, schema, handler)` 注册为 [`JsPluginTool`]，
//!     执行经发布时绑定的 worker（与文件工具同走
//!     ToolSystem 的 owner 归属与卸载语义）
//! - 全局单例：`load_all_js`（启动全量）/ `reload_one` / `unload_one`
//!   （运行时装载/卸载，与 plugins.rs 的 load_one/unload_one 联动）
//!
//! 动态协议优先级：JS 贡献 > 插件 `protocols/*.json` 文件 > 内置兜底
//! （与「后到覆盖先到」一致——代码级贡献是最强的定制点）。
//! 原生 provider_type 白名单在 factory 层拦截，JS 插件不能劫持原生协议。

use std::collections::HashMap;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use async_trait::async_trait;
use serde_json::Value;

use crate::providers::js_runtime::{JsContribution, JsRuntime, JsSourceFile};
use crate::providers::protocol_registry;
use crate::providers::spec::{CompiledSpec, ProtocolSpec};
use crate::tools::types::{
    PermissionResult, Tool, ToolCategory, ToolResult, ToolRiskTier, ToolUseContext,
    ValidationResult,
};

/// JS 插件装载报告（诊断 / 设置页展示 / 上层注册用）
#[derive(Debug, Default, Clone)]
pub struct JsLoadReport {
    /// 装载了 JS 的插件名
    pub plugins: Vec<String>,
    /// 注册为动态协议的 provider_type
    pub protocols: Vec<String>,
    /// ctx.skill 贡献（插件名，完整命名空间名，描述，正文）——由上层注册进 SkillService
    pub skills: Vec<(String, String, String, String)>,
    /// ctx.mcp 贡献（插件名，配置）——由上层合并进 McpManager
    pub mcp: Vec<(String, crate::tools::mcp::McpServerConfig)>,
    /// ctx.tool 贡献（插件名，注册名，描述，参数 schema）——由上层注册进 ToolSystem，
    /// 执行经发布时绑定的 worker
    pub tools: Vec<(String, String, String, serde_json::Value)>,
    /// 插件名 → 目录 key（上层快照归属用）
    pub plugin_keys: HashMap<String, String>,
    /// 跳过/失败的插件（诊断用）
    pub skipped: Vec<String>,
}

/// 宿主单例：目录 key → 该插件的 JS 运行时 + 插件名 → 目录 key 反查表。
struct Host {
    runtimes: HashMap<String, Arc<JsRuntime>>,
    by_name: HashMap<String, String>,
}

static HOST: OnceLock<Mutex<Host>> = OnceLock::new();

fn host() -> &'static Mutex<Host> {
    HOST.get_or_init(|| Mutex::new(Host::empty()))
}

pub fn is_loaded(key: &str) -> bool {
    host()
        .lock()
        .unwrap()
        .runtimes
        .get(key)
        .is_some_and(|rt| rt.is_alive())
}

impl Host {
    fn empty() -> Self {
        Host {
            runtimes: HashMap::new(),
            by_name: HashMap::new(),
        }
    }
}

/// 调用某插件 ctx.tool 注册的处理函数（工具执行入口）。
///
/// 由 JsPluginTool 适配器的 `call` 调用；插件名 → 运行时经宿主反查表定位。
#[cfg(test)]
pub fn call_plugin_tool(
    plugin: &str,
    tool_name: &str,
    args: serde_json::Value,
) -> Result<String, String> {
    let rt = current_runtime(plugin).ok_or_else(|| format!("插件 {plugin} 未装载 JS 运行时"))?;
    rt.call_tool(tool_name, args)
}

fn current_runtime(plugin: &str) -> Option<Arc<JsRuntime>> {
    let host = host().lock().unwrap();
    host.runtimes.get(host.by_name.get(plugin)?).cloned()
}

fn name_for_key(host: &Host, key: &str) -> String {
    host.by_name
        .iter()
        .find(|(_, value)| value.as_str() == key)
        .map(|(name, _)| name.clone())
        .unwrap_or_else(|| key.to_string())
}

/// 把一条 JS Provider 贡献编译为 CompiledSpec（失败告警并跳过该条）。
fn compile_provider(
    plugin: &str,
    reg: &crate::providers::js_runtime::JsProviderReg,
) -> Option<CompiledSpec> {
    let spec = match serde_json::from_value::<ProtocolSpec>(reg.spec.clone()) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(
                "[JsHost] 插件 {plugin} 的协议 `{}` spec 不合法（缺 id/provider_type/request？）: {e}",
                reg.provider_type
            );
            return None;
        }
    };
    if spec.provider_type != reg.provider_type {
        tracing::warn!(
            "[JsHost] 插件 {plugin} 协议声明的 provider_type=`{}` 与 spec.provider_type=`{}` 不一致，以 spec 为准",
            reg.provider_type,
            spec.provider_type
        );
    }
    match CompiledSpec::compile(spec) {
        Ok(c) => Some(c),
        Err(e) => {
            tracing::warn!("[JsHost] 插件 {plugin} 协议编译失败: {e}");
            None
        }
    }
}

/// 汇总宿主内全部运行时的贡献 → (specs，skills，mcps，tools)。
/// 插件名字典序遍历保证覆盖顺序稳定（与文件协议装载语义一致）。
fn collect_contributions(
    host: &Host,
) -> (
    Vec<CompiledSpec>,
    Vec<(String, String, String, String)>,
    Vec<(String, crate::tools::mcp::McpServerConfig)>,
    Vec<(String, String, String, serde_json::Value)>,
) {
    let mut specs: Vec<CompiledSpec> = Vec::new();
    let mut skills = Vec::new();
    let mut mcps = Vec::new();
    let mut tools = Vec::new();
    let mut names: Vec<&String> = host.runtimes.keys().collect();
    names.sort();
    for key in names {
        let plugin = name_for_key(host, key);
        for c in host.runtimes[key].contributions() {
            match c {
                JsContribution::Provider(reg) => {
                    if let Some(c) = compile_provider(&plugin, &reg) {
                        specs.push(c);
                    }
                }
                JsContribution::Skill(reg) => {
                    if reg.name.is_empty() {
                        tracing::warn!("[JsHost] 插件 {plugin} 的 ctx.skill 贡献缺 name，跳过");
                        continue;
                    }
                    let full = format!("{}/{}", reg.namespace, reg.name);
                    skills.push((plugin.clone(), full, reg.description, reg.body));
                }
                JsContribution::Mcp(reg) => {
                    match serde_json::from_value::<crate::tools::mcp::McpServerConfig>(reg.config) {
                        Ok(mut config) => {
                            if config.id.is_empty() {
                                config.id = reg.id.clone();
                            }
                            if config.name.is_empty() {
                                config.name = reg.id.clone();
                            }
                            mcps.push((plugin.clone(), config));
                        }
                        Err(e) => {
                            tracing::warn!(
                                "[JsHost] 插件 {plugin} 的 ctx.mcp 贡献 `{}` 配置不合法（缺 command？）: {e}",
                                reg.id
                            );
                        }
                    }
                }
                JsContribution::Tool(reg) => {
                    if reg.name.is_empty() {
                        tracing::warn!("[JsHost] 插件 {plugin} 的 ctx.tool 贡献缺 name，跳过");
                        continue;
                    }
                    tools.push((plugin.clone(), reg.name, reg.description, reg.parameters));
                }
            }
        }
    }
    (specs, skills, mcps, tools)
}

/// 动态协议注册表重建（供 load_all_js / reload_one / unload_one 共用）。
fn rebuild_dynamic(host: &Host) -> Vec<String> {
    let (specs, ..) = collect_contributions(host);
    protocol_registry::replace_dynamic_specs(specs)
}

/// 读取插件目录的 JS 入口（manifest `js` glob 展开），返回 (插件名, 源文件集)。
#[cfg(test)]
fn entry_sources(pdir: &std::path::Path) -> Option<(String, Vec<JsSourceFile>)> {
    let (name, files) = crate::plugins::js_plugin_entry(pdir)?;
    let sources: Vec<JsSourceFile> = files
        .into_iter()
        .filter_map(|path| {
            std::fs::read_to_string(&path)
                .ok()
                .map(|source| JsSourceFile { path, source })
        })
        .collect();
    if sources.is_empty() {
        None
    } else {
        Some((name, sources))
    }
}

/// A new worker is fully evaluated and validated before replacing an old one.
pub(super) struct PreparedJs {
    key: String,
    name: String,
    runtime: Option<Arc<JsRuntime>>,
    pub report: JsLoadReport,
}

impl PreparedJs {
    pub(super) fn tool_runtime(&self) -> Weak<JsRuntime> {
        self.runtime.as_ref().map(Arc::downgrade).unwrap_or_default()
    }
}

pub(super) fn prepare_one(pdir: &std::path::Path) -> Result<PreparedJs, String> {
    let key = pdir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let (name, manifest) = super::read_manifest(pdir).map_err(|(_, error)| error)?;
    let mut prepared = PreparedJs {
        key: key.clone(),
        name: name.clone(),
        runtime: None,
        report: JsLoadReport::default(),
    };
    if manifest.js.is_empty() {
        return Ok(prepared);
    }
    let (_, files) = super::js_plugin_entry(pdir).ok_or("JS 声明没有匹配到入口文件")?;
    let sources = files
        .into_iter()
        .map(|path| {
            let source = std::fs::read_to_string(&path)
                .map_err(|error| format!("读取 {} 失败: {error}", path.display()))?;
            Ok(JsSourceFile { path, source })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let runtime = Arc::new(JsRuntime::new(
        pdir.to_path_buf(),
        name.clone(),
        manifest.version,
    ));
    runtime.reload_with(sources)?;
    for contribution in runtime.contributions() {
        match contribution {
            JsContribution::Tool(reg) => {
                if !crate::tools::custom_tools::is_valid_tool_name(&reg.name) {
                    return Err(format!("JS 工具名无效：{}", reg.name));
                }
                let schema = crate::tools::custom_tools::sanitize_parameters(&reg.parameters)
                    .ok_or_else(|| format!("JS 工具 {} 参数 schema 必须为 object", reg.name))?;
                prepared
                    .report
                    .tools
                    .push((name.clone(), reg.name, reg.description, schema));
            }
            JsContribution::Skill(reg) => {
                if !crate::skills::is_valid_skill_name(&reg.name) || reg.name.contains('/') {
                    return Err(format!("JS 技能名无效：{}", reg.name));
                }
                prepared.report.skills.push((
                    name.clone(),
                    format!("{name}/{}", reg.name),
                    reg.description,
                    reg.body,
                ));
            }
            JsContribution::Mcp(reg) => {
                let mut config: crate::tools::mcp::McpServerConfig =
                    serde_json::from_value(reg.config)
                        .map_err(|error| format!("JS MCP {} 配置无效: {error}", reg.id))?;
                if config.id.is_empty() {
                    config.id = reg.id.clone();
                }
                if config.name.is_empty() {
                    config.name = reg.id;
                }
                config.validate().map_err(|error| error.to_string())?;
                prepared.report.mcp.push((name.clone(), config));
            }
            JsContribution::Provider(reg) => {
                let spec = compile_provider(&name, &reg)
                    .ok_or_else(|| format!("JS 协议 {} 编译失败", reg.provider_type))?;
                prepared
                    .report
                    .protocols
                    .push(spec.spec.provider_type.clone());
            }
        }
    }
    // Purely declarative JS plugins (no ctx.tool handlers and no stop/dispose hooks)
    // do not need a permanent boa_engine Context + OS worker thread after initial load;
    // shutting down the worker preserves `contributions()` / `logs()` in `HostState`.
    if prepared.report.tools.is_empty() && !runtime.has_shutdown_hooks() {
        runtime.shutdown();
    }
    prepared.report.plugins.push(name.clone());
    prepared.report.plugin_keys.insert(name, key);
    prepared.runtime = Some(runtime);
    Ok(prepared)
}

fn install_prepared(
    host: &mut Host,
    prepared: PreparedJs,
) -> (JsLoadReport, Option<Arc<JsRuntime>>) {
    let old = host.runtimes.remove(&prepared.key);
    host.by_name.retain(|_, key| key != &prepared.key);
    if let Some(runtime) = prepared.runtime {
        host.by_name.insert(prepared.name, prepared.key.clone());
        host.runtimes.insert(prepared.key, runtime);
    }
    (prepared.report, old)
}

pub(super) fn commit_one(prepared: PreparedJs) -> JsLoadReport {
    let (report, old) = {
        let mut h = host().lock().unwrap();
        let result = install_prepared(&mut h, prepared);
        rebuild_dynamic(&h);
        result
    };
    if let Some(old) = old {
        old.shutdown();
    }
    report
}

/// Used by local-host tests; production preparation never holds the host lock.
#[cfg(test)]
fn mount(host: &mut Host, pdir: &std::path::Path, report: &mut JsLoadReport) {
    if !super::is_plugin_dir_trusted(pdir) {
        report.skipped.push("插件未信任".into());
        return;
    }
    match prepare_one(pdir) {
        Ok(prepared) => {
            let (loaded, old) = install_prepared(host, prepared);
            if let Some(old) = old {
                old.shutdown();
            }
            *report = loaded;
        }
        Err(error) => report.skipped.push(error),
    }
}

pub fn load_all_js() -> JsLoadReport {
    let mut report = JsLoadReport::default();
    let old = {
        let mut h = host().lock().unwrap();
        h.by_name.clear();
        std::mem::take(&mut h.runtimes)
    };
    for runtime in old.into_values() {
        runtime.shutdown();
    }
    for pdir in super::ordered_plugin_dirs().0 {
        let key = pdir.file_name().unwrap().to_string_lossy();
        if !super::is_plugin_dir_trusted(&pdir) {
            continue;
        }
        let loaded = reload_one(&key);
        report.plugins.extend(loaded.plugins);
        report.protocols.extend(loaded.protocols);
        report.skills.extend(loaded.skills);
        report.tools.extend(loaded.tools);
        report.mcp.extend(loaded.mcp);
        report.plugin_keys.extend(loaded.plugin_keys);
        report.skipped.extend(loaded.skipped);
    }
    report
}

pub fn reload_one(key: &str) -> JsLoadReport {
    let pdir = super::plugins_dir().join(key);
    let result = if super::is_plugin_dir_trusted(&pdir) {
        prepare_one(&pdir)
    } else {
        Err(format!("插件 {key} 未信任或依赖不可用"))
    };
    match result {
        Ok(prepared) => commit_one(prepared),
        Err(error) => JsLoadReport {
            skipped: vec![error],
            ..Default::default()
        },
    }
}

pub fn unload_one(key: &str) {
    let old = {
        let mut h = host().lock().unwrap();
        let old = h.runtimes.remove(key);
        h.by_name.retain(|_, value| value != key);
        rebuild_dynamic(&h);
        old
    };
    if let Some(old) = old {
        old.shutdown();
    }
    protocol_registry::remove_plugin(key);
}

/// 收集当前全部运行时捕获的 ctx.tool 贡献（启动工具注册入口用）。
///
/// 返回 `(插件名, 目录 key, 工具名, 描述, 参数 schema)`；插件名字典序遍历，
/// 顺序稳定。注册动作由 `plugins::load_all_tools` 完成（须在内置工具注册之后，
/// 防影子化校验才有效）——本函数只读宿主快照，无副作用。
pub fn captured_tools() -> Vec<(String, String, String, String, Value)> {
    let h = host().lock().unwrap();
    let mut keys: Vec<&String> = h.runtimes.keys().collect();
    keys.sort();
    let mut out = Vec::new();
    for key in keys {
        let plugin = name_for_key(&h, key);
        for c in h.runtimes[key].contributions() {
            if let JsContribution::Tool(reg) = c {
                if reg.name.is_empty() {
                    continue;
                }
                out.push((
                    plugin.clone(),
                    key.clone(),
                    reg.name.clone(),
                    reg.description.clone(),
                    reg.parameters.clone(),
                ));
            }
        }
    }
    out
}

// ============================================================================
// JsPluginTool —— ctx.tool 贡献 → Tool trait 适配器
// ============================================================================

/// JS 插件工具：执行经注册时绑定的 worker 线程。
///
/// 风险分级 Safe：boa 运行时未向插件暴露任何 I/O 能力（文件 / 网络 / 进程
/// 皆不可达），处理函数只能做纯计算——危险面在装载期（`ctx.mcp` 启动
/// MCP server、`ctx.provider` 声明请求模板），由信任门禁管辖，不在工具
/// 调用期。参数校验复用文件工具的 JSON Schema 校验（同一套语义）。
pub struct JsPluginTool {
    plugin: String,
    runtime: Weak<JsRuntime>,
    name: String,
    description: String,
    parameters: Value,
    hint: String,
}

impl JsPluginTool {
    pub fn new(plugin: String, name: String, description: String, parameters: Value) -> Self {
        let runtime = current_runtime(&plugin).as_ref().map(Arc::downgrade).unwrap_or_default();
        Self::with_runtime(plugin, name, description, parameters, runtime)
    }

    pub(super) fn with_runtime(plugin: String, name: String, description: String, parameters: Value, runtime: Weak<JsRuntime>) -> Self {
        let hint: String = description.chars().take(30).collect();
        Self {
            plugin,
            runtime,
            name,
            description,
            parameters,
            hint,
        }
    }
}

#[async_trait]
impl Tool for JsPluginTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters_schema(&self) -> Value {
        self.parameters.clone()
    }

    async fn validate_input(&self, input: &Value, _context: &ToolUseContext) -> ValidationResult {
        crate::tools::custom_tools::validate_tool_input(&self.parameters, input)
    }

    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolUseContext,
    ) -> PermissionResult {
        PermissionResult::allow()
    }

    async fn call(&self, args: Value, _context: &ToolUseContext) -> ToolResult {
        let Some(runtime) = self.runtime.upgrade().filter(|expected| current_runtime(&self.plugin)
            .is_some_and(|current| Arc::ptr_eq(expected, &current))) else {
            return ToolResult::standard_error("插件实现已更新或卸载，请重新发起工具调用。", Some("ToolDefinitionChanged"), None);
        };
        let name = self.name.clone();
        // call_tool 阻塞等待 worker 应答（上限 CALL_TOOL_TIMEOUT），
        // spawn_blocking 承载，不占调用方的异步 worker 线程
        match tokio::task::spawn_blocking(move || runtime.call_tool(&name, args)).await {
            Ok(Ok(text)) => ToolResult::success(serde_json::json!({ "output": text })),
            Ok(Err(e)) => ToolResult::standard_error(&e, Some("JsPluginTool"), None),
            Err(e) => ToolResult::standard_error(
                &format!("JS 工具任务执行失败: {e}"),
                Some("JsPluginTool"),
                None,
            ),
        }
    }

    fn is_read_only(&self) -> bool {
        // 保守默认：处理函数行为由插件代码决定，视为非只读
        false
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn is_custom(&self) -> bool {
        true
    }

    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::Safe
    }

    fn should_defer(&self) -> bool {
        // 与 MCP 工具一致：延迟加载，避免 prompt 膨胀
        true
    }

    fn search_hint(&self) -> &str {
        &self.hint
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_js_reload_checks_content_again_inside_the_fingerprint_cache_ttl() {
        assert!(
            std::env::var_os("VIVIAN_TEST_DATA_DIR").is_some(),
            "Use the isolated extension test runner"
        );
        let key = format!("fresh-{}", uuid::Uuid::new_v4().simple());
        let pdir = super::super::plugins_dir().join(&key);
        std::fs::create_dir_all(pdir.join("js")).unwrap();
        std::fs::write(
            pdir.join("plugin.json"),
            serde_json::json!({"name":key,"version":"1","js":["js/*.js"]}).to_string(),
        )
        .unwrap();
        std::fs::write(
            pdir.join("js/main.js"),
            "ctx.tool('value','fixture',{type:'object'},function(){return 'approved';});",
        )
        .unwrap();
        super::super::authorize_plugin_for_tests(&pdir);
        let (_, manifest) = super::super::read_manifest(&pdir).unwrap();
        super::super::cached_fingerprint(&pdir, &manifest);
        commit_one(prepare_one(&pdir).unwrap());
        std::fs::write(
            pdir.join("js/main.js"),
            "ctx.tool('value','fixture',{type:'object'},function(){return 'changed';});",
        )
        .unwrap();
        let report = reload_one(&key);
        let output = call_plugin_tool(&key, "value", serde_json::json!({})).unwrap();
        unload_one(&key);
        std::fs::remove_dir_all(&pdir).unwrap();
        super::super::invalidate_fingerprint_cache();
        assert!(!report.skipped.is_empty());
        assert_eq!(output, "approved");
    }

    #[test]
    fn extension_blocked_plugin_does_not_hold_the_global_host_lock() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let first = format!("lock-a-{}", uuid::Uuid::new_v4().simple());
        let second = format!("lock-b-{}", uuid::Uuid::new_v4().simple());
        let make_runtime = |name: &str| {
            let runtime = Arc::new(JsRuntime::new(
                std::env::temp_dir(),
                name.into(),
                "1".into(),
            ));
            runtime
                .reload_with(vec![JsSourceFile {
                    path: PathBuf::from("fixture.js"),
                    source: "ctx.tool('value','fixture',{type:'object'},function(){return 'ok';});"
                        .into(),
                }])
                .unwrap();
            runtime
        };
        let first_runtime = make_runtime(&first);
        let second_runtime = make_runtime(&second);
        {
            let mut h = host().lock().unwrap();
            h.by_name.insert(first.clone(), first.clone());
            h.runtimes.insert(first.clone(), first_runtime.clone());
            h.by_name.insert(second.clone(), second.clone());
            h.runtimes.insert(second.clone(), second_runtime);
        }
        let (paused, release) = first_runtime.pause_for_test();
        paused.recv_timeout(Duration::from_secs(2)).unwrap();
        let (queued, waiting) = channel();
        first_runtime.notify_next_tool_for_test(queued);
        let name = first.clone();
        let first_call =
            std::thread::spawn(move || call_plugin_tool(&name, "value", serde_json::json!({})));
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        let (finished, completed) = channel();
        let name = second.clone();
        let second_call = std::thread::spawn(move || {
            let result = call_plugin_tool(&name, "value", serde_json::json!({}));
            let _ = finished.send(result);
        });
        let result = completed.recv_timeout(Duration::from_secs(1));
        let _ = release.send(());
        first_call.join().unwrap().unwrap();
        second_call.join().unwrap();
        unload_one(&first);
        unload_one(&second);
        assert_eq!(
            result
                .expect("Another plugin must execute while the first worker is blocked")
                .unwrap(),
            "ok"
        );
    }

    /// 构造临时 JS 插件目录（plugin.json 声明 js 入口 + 一个贡献 acme 协议的脚本）
    fn acme_plugin_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vivian-jshost-{}", uuid::Uuid::new_v4()));
        let js_dir = dir.join("js");
        std::fs::create_dir_all(&js_dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            r#"{"name":"acme-js","version":"1.0.0","description":"t","js":["js/*.js"]}"#,
        )
        .unwrap();
        std::fs::write(
            js_dir.join("index.js"),
            r#"
            ctx.provider('acme', {
              id: 'acme',
              provider_type: 'acme',
              auth: { type: 'header', scheme: 'Bearer', value_from: 'api_key' },
              transport: { method: 'POST', path: '/v1/chat' },
              request: {
                message_format: 'chat_completions',
                body: {
                  model: '{model}',
                  messages: '{messages}',
                  temperature: '{temperature}',
                  stream: '{stream}'
                }
              },
              response: { content: '$.choices[0].message.content' }
            });
            ctx.log('info', 'acme plugin loaded');
            "#,
        )
        .unwrap();
        dir
    }

    /// manifest `js` glob 展开与入口读取
    #[test]
    fn entry_sources_reads_js_plugin() {
        let dir = acme_plugin_dir();
        let (name, sources) = entry_sources(&dir).expect("应识别 JS 入口");
        assert_eq!(name, "acme-js");
        assert_eq!(sources.len(), 1);
        assert!(sources[0].source.contains("ctx.provider"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 动态协议注册表是全局的（protocol_registry 单例），操作它的测试必须
    /// 串行——并行下 A 测试的清理会清掉 B 测试刚注册的协议。
    fn registry_lock() -> std::sync::MutexGuard<'static, ()> {
        static REGISTRY_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        REGISTRY_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap()
    }

    /// 端到端桥：装载 JS 插件 → 动态协议注册表命中 → DeclarativeProvider 可创建
    #[test]
    fn js_provider_contribution_registers_dynamic_spec() {
        let _registry = registry_lock();
        let dir = acme_plugin_dir();
        // 直接构造 Host 局部验证桥接（不触全局单例，避免污染其他测试）
        let mut h = Host::empty();
        let mut report = JsLoadReport::default();
        crate::plugins::authorize_plugin_for_tests(&dir);
        mount(&mut h, &dir, &mut report);
        assert_eq!(report.plugins.len(), 1);
        assert!(report.skipped.is_empty());

        let registered = rebuild_dynamic(&h);
        assert!(registered.contains(&"acme".to_string()), "acme 协议应注册");
        // 注册表可按 provider_type 查到（动态层优先于文件层）
        let spec = protocol_registry::spec_for("acme").expect("动态协议应可查询");
        assert_eq!(spec.spec.id, "acme");
        assert_eq!(
            spec.spec.request.message_format,
            crate::providers::spec::MessageFormat::ChatCompletions
        );

        // 清理全局动态层（测试隔离）
        protocol_registry::replace_dynamic_specs(Vec::new());
        for (_, rt) in h.runtimes.drain() {
            rt.shutdown();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 端到端：JS 插件贡献协议 → 动态注册表 → DeclarativeProvider
    /// 经真实 HTTP 请求跑通 call_chat（本地 mock server）。
    ///
    /// 验证整条链路：ctx.provider(spec) → 编译注册 → factory 同款 spec 查询 →
    /// 请求体构造（占位符替换 + 消息序列化）→ 鉴权头 → 响应路径提取。
    #[tokio::test]
    async fn js_provider_end_to_end_call_chat() {
        // 全局动态协议注册表的操作段与其他测试串行（锁跨 await 安全：
        // 只有两个注册表测试竞争，无嵌套锁）
        let _registry = registry_lock();
        use crate::config::manager::ProviderConfig;
        use crate::providers::{BaseProvider, DeclarativeProvider};
        use crate::types::response::ChatMessage;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 1. 装载 JS 插件，协议进动态注册表
        let dir = acme_plugin_dir();
        let mut h = Host::empty();
        let mut report = JsLoadReport::default();
        crate::plugins::authorize_plugin_for_tests(&dir);
        mount(&mut h, &dir, &mut report);
        assert!(
            report.skipped.is_empty(),
            "JS 装载不应失败: {:?}",
            report.skipped
        );
        rebuild_dynamic(&h);
        let spec = protocol_registry::spec_for("acme").expect("acme 动态协议应可查询");

        // 2. 本地 mock HTTP server：收一个请求，回 chat_completions 风格 JSON
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16384];
            let mut read = 0usize;
            // 读到请求头结束且 body 按 Content-Length 收满
            loop {
                let n = sock.read(&mut buf[read..]).await.unwrap();
                if n == 0 {
                    break;
                }
                read += n;
                let req = String::from_utf8_lossy(&buf[..read]);
                if let Some(pos) = req.find("\r\n\r\n") {
                    let body_len: usize = req
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("content-length"))
                        .and_then(|l| l.split(':').nth(1))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if req.len() - pos - 4 >= body_len {
                        break;
                    }
                }
            }
            let captured = String::from_utf8_lossy(&buf[..read]).to_string();
            let resp_body =
                r#"{"choices":[{"message":{"content":"hello from acme"},"finish_reason":"stop"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.shutdown().await.ok();
            captured
        });

        // 3. DeclarativeProvider 指向 mock server（直连客户端避免系统代理干扰）
        let config = ProviderConfig {
            base_url: format!("http://{addr}"),
            api_key: "sk-acme-test".into(),
            model: "acme-1".into(),
        };
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let provider =
            DeclarativeProvider::new(&config, 0.7, 512, None, Some(client), spec, String::new());

        let msgs = vec![ChatMessage {
            prompt_cache_boundary: false,
            role: "user".into(),
            content: "hi".into(),
            images: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning: None,
            timestamp: None,
            meta: None,
        }];
        let out = provider.call_chat(msgs).await.expect("call_chat 应成功");
        assert_eq!(out, "hello from acme");

        // 4. 校验 mock 收到的请求：路径 / 鉴权头 / 模型 / 消息序列化 / 流式开关
        let captured = server.await.unwrap();
        assert!(
            captured.starts_with("POST /v1/chat HTTP/1.1"),
            "请求行应为 POST /v1/chat，实际: {}",
            captured.lines().next().unwrap_or_default()
        );
        // 头名大小写不敏感（reqwest 发送时统一小写化），断言用小写比较
        let captured_lower = captured.to_ascii_lowercase();
        assert!(
            captured_lower.contains("authorization: bearer sk-acme-test"),
            "应按 spec 鉴权声明发送 Bearer 头，实际: {captured}"
        );
        assert!(
            captured.contains(r#""model":"acme-1""#),
            "model 占位符应替换"
        );
        // 键序无关断言：serde_json 默认 BTreeMap（字母序），不保证 role 在前
        assert!(
            captured.contains(r#""messages":"#),
            "messages 字段应存在: {captured}"
        );
        assert!(
            captured.contains(r#""role":"user""#),
            "user 角色应存在: {captured}"
        );
        assert!(
            captured.contains(r#""content":"hi""#),
            "消息内容应存在: {captured}"
        );
        assert!(
            captured.contains(r#""stream":false"#),
            "非流式调用 stream=false"
        );

        // 清理
        protocol_registry::replace_dynamic_specs(Vec::new());
        for (_, rt) in h.runtimes.drain() {
            rt.shutdown();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
