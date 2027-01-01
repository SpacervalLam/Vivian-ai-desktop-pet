import assert from 'node:assert/strict';
import { readFile, writeFile, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

// Run the actual session types, context builder and settlement methods without
// linking Tauri. Only platform/provider adapters are substituted. Desktop type
// compatibility is checked separately with cargo check --tests.
const source = (await readFile('src-tauri/src/brain/coding_agent.rs', 'utf8')).replaceAll('\r\n', '\n');
const inputService = (await readFile('src-tauri/src/brain/coding_input_service.rs', 'utf8')).replaceAll('\r\n', '\n');
const child = (await readFile('src-tauri/src/brain/coding_subagent.rs', 'utf8')).replaceAll('\r\n', '\n');
const workspace = (await readFile('src-tauri/src/brain/work_workspace.rs', 'utf8')).replaceAll('\r\n', '\n');
const toolTypes = (await readFile('src-tauri/src/tools/types.rs', 'utf8')).replaceAll('\r\n', '\n');
const jobTools = (await readFile('src-tauri/src/tools/builtin/work_subagent_tools.rs', 'utf8')).replaceAll('\r\n', '\n');
const jobToolImpl = item(jobTools, 'impl Tool for WorkJobTool {');

function endOf(text, start, block = true) {
  let depth = 0, quoted = false, line = false, comment = 0;
  for (let i = start; i < text.length; i++) {
    const c = text[i], next = text[i + 1];
    if (line) { if (c === '\n') line = false; continue; }
    if (comment) {
      if (c === '/' && next === '*') { comment++; i++; }
      else if (c === '*' && next === '/') { comment--; i++; }
      continue;
    }
    if (quoted) { if (c === '\\') i++; else if (c === '"') quoted = false; continue; }
    // Rust char literals can contain a double quote or a brace. Lifetimes have no closing quote.
    if (c === "'") {
      const literal = /^'(?:\\.|[^'\\\n])'/u.exec(text.slice(i, i + 5));
      if (literal) { i += literal[0].length - 1; continue; }
    }
    if (c === '/' && next === '/') { line = true; i++; continue; }
    if (c === '/' && next === '*') { comment = 1; i++; continue; }
    if (c === '"') { quoted = true; continue; }
    if (!block && c === ';') return i + 1;
    if (c === '{') depth++;
    if (c === '}' && --depth === 0) return i + 1;
  }
  throw new Error(`Unterminated Rust item at ${start}`);
}
function item(text, marker, derived = false) {
  const declaration = text.indexOf(marker);
  assert.ok(declaration >= 0, `Missing production item: ${marker}`);
  const start = derived ? text.lastIndexOf('#[derive', declaration) : declaration;
  return text.slice(start, endOf(text, text.indexOf('{', declaration)));
}
const fn = name => item(source, `fn ${name}(`);
const pubFn = name => item(source, `pub fn ${name}(`);
const constant = name => {
  const start = source.indexOf(`const ${name}:`);
  assert.ok(start >= 0);
  return source.slice(start, endOf(source, start, false));
};
const modulePath = name => JSON.stringify(path.resolve(`src-tauri/src/brain/${name}.rs`).replaceAll('\\', '/'));
const requestBody = (await readFile('src-tauri/src/providers/request_body.rs', 'utf8')).split('#[cfg(test)]')[0];
const types = ['PendingInput', 'CodingWidget', 'CodingFileRef', 'CodingMessage', 'CodingTokenUsage',
  'CodingStats', 'ExtraWorkspace', 'CodingSession', 'WorkTodo', 'FileChange', 'CodingFileChangeView']
  .map(name => item(source, `pub struct ${name} {`, true)).join('\n');
const requestView = item(source, 'struct WorkRequestView {');
const enums = ['CodingRole', 'CodingStatus', 'GoalStatus'].map(name => item(source, `pub enum ${name} {`, true)).join('\n');
const tests = ['legacy_low_reasoning_level_migrates_to_off_once', 'continuation_keeps_original_task_and_receipt_boundary', 'work_task_scope_survives_compaction_and_user_interjections',
  'model_receipt_preview_is_bounded_without_discarding_host_evidence',
  'work_context_changes_preserve_the_actual_system_prefix',
  'task_results_distinguish_text_returns_cancellation_and_restart',
  'rendered_snapshot_is_included_in_compaction_pressure', 'work_slash_goal_retains_its_task_and_receipts_on_resume',
  'work_slash_plan_approves_only_the_recorded_draft', 'work_slash_restores_legacy_approved_plans_for_execution']
  .map(name => `#[test]\n${fn(name)}`).join('\n');
const executor = await readFile('src-tauri/src/tools/executor.rs', 'utf8');
const directoryTools = await readFile('src-tauri/src/tools/builtin/coding_tools.rs', 'utf8');
const fileTools = await readFile('src-tauri/src/tools/builtin/file_tools.rs', 'utf8');
const listImpl = item(directoryTools, 'impl Tool for ListDirTool {');
const fileImpl = item(fileTools, 'impl Tool for ReadFileTool {');
const tokenSource = await readFile('src-tauri/src/utils/token_estimate.rs', 'utf8');
const directory = await mkdtemp(path.join(tmpdir(), 'vivian-work-task-contract-'));
try {
  await writeFile(path.join(directory, 'lib.rs'), `#![allow(dead_code, unused_imports)]
#[path=${JSON.stringify(path.resolve('src-tauri/src/provider_preset_updates.rs').replaceAll('\\', '/'))}] pub mod provider_preset_updates;
#[cfg(test)] mod work_job_tool_contracts {
  use serde_json::{json,Value};
  use crate::brain::work_jobs::{global_work_job_registry,output_page,WorkTaskStatus};
  struct ToolUseContext {session_id:String}
  struct ToolResult {success:bool,text:String,data:Option<Value>}
  impl ToolResult {
    fn standard_success(text:&str,data:Option<Value>)->Self {Self {success:true,text:text.into(),data}}
    fn standard_error(text:&str,_:Option<&str>,data:Option<Value>)->Self {Self {success:false,text:text.into(),data}}
  }
  struct ValidationResult {valid:bool}
  impl ValidationResult {
    fn success(_:Option<Value>)->Self {Self {valid:true}}
    fn failure(_:&str,_:u8)->Self {Self {valid:false}}
  }
  struct WorkJobTool;
  impl WorkJobTool {
    ${item(jobToolImpl, 'async fn validate_input(')}
    ${item(jobToolImpl, 'async fn call(')}
  }
  ${item(jobTools, 'fn truncate_for_display(')}
  fn context()->ToolUseContext {ToolUseContext {session_id:uuid::Uuid::new_v4().to_string()}}
  fn complete(id:&str,text:String) {
    use crate::brain::{coding_subagent::{SubagentOutcome,SubagentStop},work_contract::{unvalidated_return,TaskStatus}};
    global_work_job_registry().complete(id,SubagentOutcome {
      result:unvalidated_return(text.clone(),TaskStatus::Partial,vec!["verify".into()],vec![]),
      output:text,rounds:1,tool_calls:0,stop:SubagentStop::Completed,outbound_send:false,
    },false);
  }
  #[tokio::test] async fn another_session_cannot_read_or_cancel_a_job() {
    let owner=context();let other=context();let jobs=global_work_job_registry();
    let id=jobs.create(owner.session_id.clone(),"private task".into(),1).unwrap();
    for action in ["output","cancel"] {
      let result=WorkJobTool.call(json!({"action":action,"job_id":id}),&other).await;
      assert!(!result.success); assert!(!result.text.contains("private task"));
    }
    assert_eq!(jobs.get(&id).unwrap().status,WorkTaskStatus::Active);
    jobs.cancel(&id);
  }
  #[tokio::test] async fn tool_pages_preserve_unicode_and_the_complete_structured_result() {
    let ctx=context();let jobs=global_work_job_registry();
    let id=jobs.create(ctx.session_id.clone(),"inspect".into(),1).unwrap();
    let original="中文🦀e\\u{301}\\n".repeat(1000);complete(&id,original.clone());
    for section in ["output","task_result"] {
      let mut text=String::new();let mut offset=0;
      loop {
        let result=WorkJobTool.call(json!({"action":"output","job_id":id,"section":section,"offset":offset,"limit":113}),&ctx).await;
        assert!(result.success);
        text.push_str(result.text.split("\\n\\n[结果尚未读完").next().unwrap());
        let data=result.data.unwrap();
        match data["next_offset"].as_u64() {Some(next)=>offset=next,None=>break}
      }
      if section=="output" {assert_eq!(text,original);}
      else {let value:Value=serde_json::from_str(&text).unwrap();assert_eq!(value["summary"],original);assert_eq!(value["status"],"partial");}
    }
  }
  #[tokio::test] async fn list_pages_are_compact_and_never_embed_the_results() {
    let ctx=context();let jobs=global_work_job_registry();
    for _ in 0..35 {
      let id=jobs.create(ctx.session_id.clone(),"inspect".into(),1).unwrap();complete(&id,"PRIVATE_LARGE_BODY".repeat(500));
    }
    let first=WorkJobTool.call(json!({"action":"list"}),&ctx).await.data.unwrap();
    assert_eq!(first["jobs"].as_array().unwrap().len(),32);assert_eq!(first["total"],35);
    assert!(!first.to_string().contains("PRIVATE_LARGE_BODY"));
    let second=WorkJobTool.call(json!({"action":"list","offset":first["next_offset"]}),&ctx).await.data.unwrap();
    assert_eq!(second["jobs"].as_array().unwrap().len(),3);assert!(second["next_offset"].is_null());
  }
  #[tokio::test] async fn paging_arguments_are_validated_before_use() {
    let ctx=context();
    for args in [json!({"action":"output","job_id":"x","offset":-1}),json!({"action":"list","limit":0}),
      json!({"action":"list","limit":1.5}),json!({"action":"output","job_id":"x","section":"invalid"})] {
      assert!(!WorkJobTool.validate_input(&args,&ctx).await.valid);
    }
  }
}
#[cfg(test)] mod recovery_tools {
  use serde_json::{json,Value};
  struct ToolUseContext {working_directory:String}
  impl ToolUseContext { fn is_work_agent(&self)->bool { true } fn resolve_path(&self,path:&str)->String {
    let p=std::path::Path::new(path);if p.is_absolute(){path.into()}else{std::path::Path::new(&self.working_directory).join(p).to_string_lossy().into()}
  }}
  struct ToolResult {success:bool,data:Option<Value>}
  impl ToolResult {
    fn standard_success(message:&str,data:Option<Value>)->Self {Self{success:true,data:Some(json!({"message":message,"data":data}))}}
    fn standard_error(message:&str,_:Option<&str>,data:Option<Value>)->Self {Self{success:false,data:Some(json!({"message":message,"data":data}))}}
  }
  mod directory {
    use super::*;
    ${directoryTools.match(/const SKIP_DIRS:[^;]+;/)[0]}
    ${item(directoryTools, 'fn list_directory_argument(')}
    ${item(directoryTools, 'fn walk_tree(')}
    struct ListDirTool;
    impl ListDirTool {${item(listImpl, 'async fn call(')}}
    #[tokio::test] async fn directory_alias_reads_requested_root() {
      let root=tempfile::tempdir().unwrap();let target=tempfile::tempdir().unwrap();
      std::fs::write(target.path().join("target-only.txt"),"ok").unwrap();
      let ctx=ToolUseContext{working_directory:root.path().to_string_lossy().into()};
      let result=ListDirTool.call(json!({"path":target.path()}),&ctx).await;
      assert!(result.success);assert!(result.data.unwrap()["data"]["tree"].as_str().unwrap().contains("target-only.txt"));
      assert!(!ListDirTool.call(json!({"path":target.path(),"directory":root.path()}),&ctx).await.success);
      assert!(list_directory_argument(&json!({"path":123})).is_err());
    }
  }
  mod file {
    use super::*;
    const DEFAULT_MAX_CHARS:usize=20000;const MAX_ALLOWED_CHARS:usize=400000;
    ${item(fileTools, 'fn page_arguments(')}
    ${item(fileTools, 'struct TextPage {')}
    ${item(fileTools, 'fn text_page(')}
    fn read_text_with_encoding_detection(path:&std::path::Path)->Result<String,std::io::Error> {std::fs::read_to_string(path)}
    struct ReadFileTool;
    impl ReadFileTool {${item(fileImpl, 'async fn call(')}}
    #[tokio::test] async fn budgeted_pages_roundtrip_and_bad_offset_fails() {
      let root=tempfile::tempdir().unwrap();let path=root.path().join("output.txt");
      let raw="甲🙂乙".repeat(5000);std::fs::write(&path,&raw).unwrap();
      let ctx=ToolUseContext{working_directory:root.path().to_string_lossy().into()};
      let mut offset=0;let mut text=String::new();
      loop {
        let result=ReadFileTool.call(json!({"path":path,"offset":offset,"max_chars":20000}),&ctx).await;
        assert!(result.success);let data=result.data.unwrap();let page=&data["data"];
        text.push_str(page["content"].as_str().unwrap());
        match page["next_offset"].as_u64(){Some(next)=>{assert!(next>offset);offset=next},None=>break}
      }
      assert_eq!(text,raw);
      assert!(!ReadFileTool.call(json!({"path":path,"offset":20000}),&ctx).await.success);
    }
  }
}
// This fixture isolates work settlement; the advisor's persisted context is tested in the desktop crate.
pub mod plugin_advisor { pub fn context(_:&str)->String {String::new()} }
pub mod types {
    #[path=${modulePath('../types/attachment')}] pub mod attachment;
    pub mod response {
  use serde::{Serialize, Deserialize};
  #[derive(Debug, Clone, Serialize, Deserialize)] pub struct MessageToolCall { pub id:String, pub name:String, pub arguments:serde_json::Value }
  pub struct MessageImage { pub media_type:String, pub data:String, pub url:Option<String>, pub detail:Option<String> }
  #[derive(Default, Debug, Clone, Serialize, Deserialize)] pub struct ChatMessage { pub role:String, pub content:String, pub reasoning:Option<String>, pub tool_calls:Option<Vec<MessageToolCall>> }
  impl ChatMessage {
    fn message(role:&str, content:impl Into<String>)->Self { Self {role:role.into(),content:content.into(),..Default::default()} }
    pub fn system(content:impl Into<String>)->Self {Self::message("system",content)}
    pub fn user(content:impl Into<String>)->Self {Self::message("user",content)}
    pub fn assistant(content:impl Into<String>)->Self {Self::message("assistant",content)}
    pub fn user_with_images(content:impl Into<String>,_:Vec<MessageImage>)->Self {Self::user(content)}
    pub fn assistant_with_tool_calls(content:impl Into<String>,calls:Vec<MessageToolCall>)->Self {let mut m=Self::assistant(content);m.tool_calls=Some(calls);m}
    pub fn tool_result(content:impl Into<String>,_:impl Into<String>)->Self {Self::message("tool",content)}
  }
}}
pub mod providers {
  // The fixture contains one set of profiles with no endpoint-specific owners.
  pub mod preset_adapter {
    pub fn profile_for(rows:&[crate::plugins::Preset],kind:&str,_endpoint:&str,model:&str)
      -> Option<super::reasoning_profiles::ReasoningProfile> {
        rows.iter().flat_map(|row| &row.reasoning_profiles)
          .find(|profile| profile.matches(kind, model) && profile.validate().is_ok()).cloned()
    }
  }
  #[path=${modulePath('../providers/capabilities')}] pub mod capabilities;
  #[path=${modulePath('../providers/reasoning')}] pub mod reasoning;
  #[path=${modulePath('../providers/reasoning_profiles')}] pub mod reasoning_profiles;
  pub mod request_body { ${requestBody} }
}
pub mod plugins {
  #[derive(serde::Deserialize)]
  pub struct Preset {
    #[serde(default, rename="reasoningProfiles")]
    pub reasoning_profiles:Vec<crate::providers::reasoning_profiles::ReasoningProfile>
  }
  pub fn load_provider_presets()->Vec<Preset> {
    serde_json::from_str(include_str!(${JSON.stringify(path.resolve('src-tauri/plugins/llm-providers/providers.json').replaceAll('\\', '/'))})).unwrap()
  }
  #[test]
  fn work_model_picker_uses_the_same_profile_as_the_request() {
    use crate::brain::work_reasoning::{Options, preference};
    use crate::config::manager::TaskRouteConfig;
    let route = TaskRouteConfig { provider_type:"openai".into(), model:"deepseek-flash".into(), ..Default::default() };
    let options = Options::for_route(&route);
    let view = serde_json::to_value(&options).unwrap();
    assert_eq!(view["levels"], serde_json::json!(["off","low","high","max"]));
    assert_eq!(options.keep_or_default("medium"), "auto");
    let profile = crate::providers::reasoning_profiles::resolve(&route.provider_type, &route.model).unwrap();
    for (level, wire) in [("off","none"),("low","low"),("high","high"),("max","max")] {
      let mut body = serde_json::json!({});
      profile.apply(&mut body, preference(level));
      assert_eq!(body["reasoning"]["effort"], wire);
    }
  }
}
pub mod config {
 pub mod manager {
   #[derive(Default)] pub struct TaskRouteConfig {pub endpoint:String, pub reasoning:Option<crate::providers::reasoning::ReasoningPreference>, pub provider_type:String, pub model:String, pub reasoning_overrides:Option<serde_json::Value>}
 }
 pub mod personalization {
  // These contracts use an unconfigured office agent; production rendering has its own tests.
  pub fn prompt_section()->String {String::new()}
}}
pub mod browser_bridge { pub mod tools {
  pub struct Bridge; impl Bridge { pub fn is_connected(&self)->bool {false} }
  pub fn global_bridge()->Option<Bridge> {None}
}}
#[path=${JSON.stringify(path.resolve('src-tauri/src/utils/fs.rs').replaceAll('\\', '/'))}] pub mod work_fs;
pub mod utils {
  pub use crate::work_fs as fs;
  pub mod path {
    pub fn get_user_data_dir()->std::path::PathBuf {
      static DIR:once_cell::sync::Lazy<tempfile::TempDir>=once_cell::sync::Lazy::new(||tempfile::tempdir().unwrap());
      DIR.path().to_path_buf()
    }
  }
  pub mod token_estimate { const BYTES_PER_TOKEN:usize=4; ${item(tokenSource, 'pub fn estimate_tokens(')} }
}
pub mod cross_character { pub fn display_name(id:&str)->String { id.into() } }
pub mod tools {
  #[path=${modulePath('../tools/surface')}] pub mod surface;
  pub mod types {
    use serde::{Deserialize, Serialize};
    use std::sync::Arc;
    ${item(toolTypes, 'pub(crate) struct FileEdit {', true)}
    ${item(toolTypes, 'impl FileEdit {')}
    ${item(toolTypes, 'pub enum AgentAccessLevel {', true)}
    ${item(toolTypes, 'pub struct WorkingDirectoryPermission {', true)}
    #[derive(Clone,Default)] pub struct ToolUseContext;
    #[derive(Clone)] pub struct ToolResult {pub success:bool,pub data:Option<serde_json::Value>,pub error:Option<String>}
  }
  pub struct ToolSystem {pub outcomes:std::collections::HashMap<String,types::ToolResult>,pub started:Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>}
  impl ToolSystem { pub fn can_parallelize_read(&self,name:&str)->bool {crate::brain::work_harness::parallel_read(name)} }
  pub mod executor {
    struct Config { max_result_chars:usize }
    fn current_runtime_config()->Config {Config {max_result_chars:2800}}
    ${executor.match(/const WORK_TEXT_PAGE_MAX_CHARS:[^;]+;/)[0]}
    ${item(executor, 'pub(crate) fn text_page_budget_for(')}
    pub async fn execute_tool_use(name:&str,_:serde_json::Value,tools:&super::ToolSystem,_:&super::types::ToolUseContext,_:Option<()>)->super::types::ToolResult {
      if let Some(started)=&tools.started {started.fetch_add(1,std::sync::atomic::Ordering::SeqCst);}
      let result=tools.outcomes.get(name).expect("fixture outcome").clone();
      if result.data.as_ref().is_some_and(|v|v["pending"]==true) {std::future::pending::<()>().await;}
      result
    }
  }
}
pub mod brain {
  #[path=${modulePath('coding_input_queue')}] pub mod coding_input_queue;
  #[path=${modulePath('coding_io')}] pub mod coding_io;
  #[path=${modulePath('work_harness')}] pub mod work_harness;
  #[path=${modulePath('coding_cancel')}] pub mod coding_cancel;
  #[path=${modulePath('work_contract')}] pub mod work_contract;
  #[path=${modulePath('work_reasoning')}] pub mod work_reasoning;
  #[path=${modulePath('work_slash')}] pub mod work_slash;
  #[path=${modulePath('work_context')}] pub mod work_context;
  pub mod coding_subagent {
    use super::work_contract::{Evidence, TaskResult};
    use crate::tools::types::{AgentAccessLevel, WorkingDirectoryPermission};
    use crate::types::response::{ChatMessage, MessageToolCall};
    use std::sync::{Arc, atomic::AtomicBool};
    ${item(child, 'pub enum SubagentStop {', true)}
    ${item(child, 'pub struct SubagentOutcome {', true)}
    ${item(child, 'pub struct SubagentRequest {', true)}
    ${item(child, 'pub struct Checkpoint {', true)}
    ${item(child, 'impl Checkpoint {')}
  }
  pub mod work_workspace { use serde::{Deserialize, Serialize}; ${item(workspace, 'pub struct Isolation {', true)} }
  pub mod task_progress {
    pub fn load(_: &str, _: &str) -> Option<()> { None }
    pub fn render_index(_: &()) -> String { String::new() }
  }
  pub mod work_artifacts {
    pub fn record_delivery(_: &str, _: &str, _: u32, _: &super::work_contract::TaskResult, _: Vec<()>) -> Result<(), String> { Ok(()) }
  }
  #[path=${modulePath('work_task_status')}] pub mod work_task_status;
  #[path=${modulePath('work_jobs')}] pub mod work_jobs;
  // 跨会话事实清单在隔离 harness 里只提供空投影：本文件断言的是任务作用域
  // 与结算契约，事实注入属于独立模块的职责（见 tests/work-facts.test.mjs）。
  pub mod work_facts {
    pub fn render_for_prompt() -> String { String::new() }
    pub fn prompt_nudge(_: &str) -> Option<String> { None }
  }
  pub mod work_effects {
    #[derive(PartialEq)] pub enum Phase { Dispatched, Reconciled }
    pub struct Receipt {
      pub id: String, pub tool: String, pub target: String, pub call_id: String,
      pub phase: Phase, pub reconciliation: Option<String>,
    }
    pub fn list(_: &str) -> Result<Vec<Receipt>, String> { Ok(Vec::new()) }
    pub fn pending(id: &str) -> Result<Vec<Receipt>, String> { list(id) }
    pub fn is_active(_: &str, _: &str) -> bool { false }
  }
  #[path=${modulePath('workflow')}] pub mod workflow;
  #[cfg(test)] mod workflow_tests {
    use super::*;
    #[tokio::test] async fn nonzero_exit_codes_fail_both_parallel_and_sequential_steps() {
      let tools=std::sync::Arc::new(crate::tools::ToolSystem {started:None,outcomes:std::collections::HashMap::from([
        ("pass".into(),crate::tools::types::ToolResult {success:true,error:None,data:Some(serde_json::json!({"data":{"exit_code":0}}))}),
        ("fail".into(),crate::tools::types::ToolResult {success:true,error:None,data:Some(serde_json::json!({"data":{"exit_code":1}}))}),
      ])});
      let step=|tool:&str,parallel| workflow::WorkflowStep {tool:tool.into(),arguments:serde_json::json!({}),parallel};
      let result=workflow::run_workflow("regression",vec![step("fail",true),step("pass",true),step("fail",false)],&tools,&crate::tools::types::ToolUseContext).await;
      assert_eq!(result.total,3); assert_eq!(result.succeeded,1); assert_eq!(result.failed,2);
      assert!(!work_contract::execution_succeeded(true,Some(&serde_json::to_value(result).unwrap())));
    }
    #[tokio::test] async fn cancelled_workflow_stops_the_scoped_pool_without_dispatching_later_reads() {
      use std::sync::{Arc,atomic::{AtomicUsize,Ordering}};
      let started=Arc::new(AtomicUsize::new(0));
      let tools=Arc::new(crate::tools::ToolSystem {started:Some(started.clone()),outcomes:std::collections::HashMap::from([
        ("read_file".into(),crate::tools::types::ToolResult {success:true,error:None,data:Some(serde_json::json!({"pending":true}))}),
      ])});
      let steps=(0..20).map(|_|workflow::WorkflowStep {tool:"read_file".into(),arguments:serde_json::json!({}),parallel:true}).collect();
      assert!(tokio::time::timeout(std::time::Duration::from_millis(20),workflow::run_workflow("cancel",steps,&tools,&crate::tools::types::ToolUseContext)).await.is_err());
      tokio::task::yield_now().await;
      assert_eq!(started.load(Ordering::SeqCst),work_harness::MAX_PARALLEL_READS);
    }
  }
  #[path=${modulePath('coding_memory_records')}] pub mod coding_memory_records;
  #[path=${modulePath('work_memory')}] pub mod work_memory;
  #[path=${modulePath('work_instructions')}] pub mod work_instructions;
  #[path=${modulePath('coding_memory_navigation')}] pub mod coding_memory_navigation;
  #[path=${modulePath('work_memory_cache')}] pub mod work_memory_cache;
  pub mod coding_agent {
    #[path=${modulePath('coding_agent/turn_changes')}] pub mod turn_changes;
    use std::collections::{BTreeMap,HashMap}; use parking_lot::RwLock;
    use serde::{Serialize,Deserialize}; use std::sync::Arc;
    use crate::types::response::{ChatMessage,MessageToolCall};
    use super::work_contract::{self,Artifact,Evidence,TaskResult,TaskStatus,WorkTask};
    use super::coding_input_queue::InputQueue;
    use super::work_slash::{self, Action as SlashAction};
    ${item(inputService, 'fn validate(')}
    pub use crate::types::attachment::CodingImage;
    ${types}\n${enums}\n${requestView}
    ${item(source, "pub struct WorkMemoryDocument {", true)}
    static MEMORY_POLICY_GATE: std::sync::LazyLock<parking_lot::Mutex<()>> = std::sync::LazyLock::new(Default::default);
    ${['default_context_window_tokens', 'default_mode', 'default_permission', 'default_reasoning_level', 'default_history_loaded', 'default_work_todo_status'].map(fn).join('\n')}
    ${item(source, 'impl WorkTodo {')}
    use crate::providers::reasoning::ReasoningPreference;
    ${fn('reasoning_level_to_pref')}
    ${fn('normalize_session')}
${fn('restored_session')}
    fn restore_effect_history(_: &mut CodingSession, _: &[super::work_effects::Receipt]) {}
    ${fn('validate_goal')}
${fn('goal_status_after_turn')}
    ${fn('session_task')}\n    ${fn('begin_message_task')}\n    ${fn('task_receipts')}\n${fn('unfinished_todos')}\n${fn('task_artifacts')}\n${fn('should_pause_input_queue')}
    ${fn('web_capability_section')}
    ${['FILE_REF_MAX_COUNT','TOOL_RESULT_MAX_CHARS','PLAN_MODE_POLICY','PLAN_MODE_TOOLS','WORK_TODO_STATUSES'].map(constant).join('\n')}
    static MEMORY_TEST_DATA: once_cell::sync::Lazy<tempfile::TempDir> = once_cell::sync::Lazy::new(||tempfile::tempdir().unwrap());
    fn get_user_data_dir()->std::path::PathBuf {MEMORY_TEST_DATA.path().to_path_buf()}
    ${fn('global_work_memory_path')}
    ${fn('memory_working_directory')}
    ${fn('instruction_targets')}
    fn read_project_memory_raw(_:&str)->Option<String> {None}
    fn read_project_memory_snapshot(_:&str)->Option<Arc<super::work_memory_cache::Snapshot>> {None}
    fn read_project_memory_navigation(_:&str)->Option<String> {None}
    fn project_memory_path(wd:&str)->std::path::PathBuf {std::path::Path::new(wd).join(".vivian/memory.md")}
    fn intact_history_boundary(_:&[CodingMessage],split:usize)->usize {split}
    fn prune_tool_result(content:&str,max:usize)->String {content.chars().take(max).collect()}
    ${pubFn('actor_companion_id')}
    ${pubFn('format_actor_label')}
    ${fn('extract_preview_u64')}
    ${fn('extract_preview_str')}
    ${fn('project_tool_result_for_llm')}
    fn session_cache_from_loaded(sessions:BTreeMap<String,CodingSession>)->BTreeMap<String,CodingSession> {sessions}
    struct CodingAgentService {active_runs:Arc<super::coding_cancel::Runs>,sessions:RwLock<BTreeMap<String,CodingSession>>}
    impl CodingAgentService {
      fn persist(&self) {}
      ${item(inputService, 'pub fn input_queue(')}
      ${item(inputService, 'pub fn change_input_queue(').replaceAll('super::super::', 'super::')}
      fn recover_interrupted_work(_: &mut CodingSession) {}
      ${item(source, 'fn prepare_slash_run<')}
      fn get_session(&self,id:&str)->Option<CodingSession> {self.sessions.read().get(id).cloned()}
      ${pubFn('set_memory_policy')}
      ${pubFn('memory_documents')}
      ${fn('memory_document_path')}
      fn system_prompt(_:&str,_:&str,_:&[ExtraWorkspace],_:&str)->String {"fixed work policy".into()}
      ${pubFn('render_work_plan')}
      ${fn('build_llm_messages')}
      ${fn('estimate_pending_context')}
      ${fn('open_task_work')}
      ${fn('validate_task_return')}
      ${fn('settle_unvalidated_task')}
    }
    #[cfg(test)] mod tests {use super::*; use crate::brain::work_jobs::global_work_job_registry; ${fn('message')} ${fn('test_session')} ${tests}
      #[test] fn executed_program_steps_reach_next_model_with_paired_intents() {
        let mut session=test_session("program-history","",0);
        global_work_job_registry().begin_foreground("program-history","Build and verify HTML".into(),0);
        let mut card=message(CodingRole::ToolUse,"program plan");
        card.tool_name=Some("compose_program".into());card.tool_arguments=Some(serde_json::json!({"steps":[]}));
        session.messages.push(card);
        let mut intent=message(CodingRole::ToolUse,"");
        intent.tool_arguments=Some(serde_json::json!([{"id":"program-unique-step-0","name":"read_file","arguments":{"path":"input.txt"}}]));
        session.messages.push(intent);
        let mut receipt=message(CodingRole::ToolResult,"observed data");
        receipt.tool_call_id=Some("program-unique-step-0".into());receipt.tool_name=Some("read_file".into());receipt.tool_success=Some(true);
        session.messages.push(receipt);
        let service=CodingAgentService{active_runs:Default::default(),sessions:RwLock::new(BTreeMap::from([("program-history".into(),session)]))};
        let messages=service.build_llm_messages("program-history","vivian","standard");
        assert!(!messages.iter().any(|m|m.content=="program plan"));
        assert!(messages.iter().any(|m|m.tool_calls.as_ref().is_some_and(|calls|calls[0].id=="program-unique-step-0")));
        assert!(messages.iter().any(|m|m.role=="tool"&&m.content=="observed data"));
      }
      #[test] fn queue_pauses_for_interruptions_and_open_work_without_changing_task_verdicts() {
        let mut session=test_session("pause-policy","",0);
        let registry=global_work_job_registry();
        registry.begin_foreground("pause-policy","goal".into(),0);
        registry.settle_foreground("pause-policy",work_contract::unvalidated_return("plain reply".into(),TaskStatus::Partial,vec!["not verified".into()],vec![]));
        assert!(!should_pause_input_queue(&session,CodingStatus::Idle,false));
        assert_eq!(registry.foreground("pause-policy").unwrap().result.unwrap().status,TaskStatus::Partial);
        assert!(should_pause_input_queue(&session,CodingStatus::Canceled,false));
        assert!(should_pause_input_queue(&session,CodingStatus::Idle,true));
        session.resume_available=true;assert!(should_pause_input_queue(&session,CodingStatus::Idle,false));session.resume_available=false;
        let mut validated=work_contract::unvalidated_return("plain reply".into(),TaskStatus::Partial,vec!["not verified".into()],vec![]);
        validated.contract_validated=true;
        registry.settle_foreground("pause-policy",validated);
        assert!(should_pause_input_queue(&session,CodingStatus::Idle,false));
        registry.settle_foreground("pause-policy",work_contract::unvalidated_return("done".into(),TaskStatus::Completed,vec![],vec![]));
        assert!(!should_pause_input_queue(&session,CodingStatus::Idle,false));
      }
      #[test] fn steering_is_prioritized_in_the_first_persisted_revision_and_retries_do_not_duplicate() {
        let service=CodingAgentService {active_runs:Default::default(),sessions:RwLock::new(BTreeMap::from([("a".into(),test_session("a","",0))]))};
        let id=uuid::Uuid::new_v4().to_string();
        let mut payload=PendingInput {actor:None,content:"/help".into(),images:vec![],file_refs:vec![]};
        assert!(service.change_input_queue("a","add_steering",&id,payload.clone()).is_err());
        assert!(service.input_queue("a").unwrap().items.is_empty());
        payload.content="stop after reviewing".into();
        service.change_input_queue("a","add_steering",&id,payload.clone()).unwrap();
        service.change_input_queue("a","add_steering",&id,payload.clone()).unwrap();
        let queue=service.input_queue("a").unwrap();
        assert_eq!(queue.revision,1);
        assert_eq!(queue.items.len(),1);
        assert_eq!(queue.steering().unwrap().id,id);
        service.change_input_queue("a","remove",&id,payload.clone()).unwrap();
        service.change_input_queue("a","add_steering",&id,payload).unwrap();
        assert!(service.input_queue("a").unwrap().items.is_empty());
      }
      #[test] fn host_input_queue_keeps_attachments_edits_and_restart_pause() {
        let service=CodingAgentService {active_runs:Default::default(),sessions:RwLock::new(BTreeMap::from([("a".into(),test_session("a","",0)),("b".into(),test_session("b","",0))]))};
        let id=uuid::Uuid::new_v4().to_string();
        let payload=PendingInput {actor:None,content:"initial".into(),images:vec![CodingImage {media_type:"image/png".into(),data:"BASE64".into(),name:Some("image".into())}],file_refs:vec![CodingFileRef {path:"src/a.rs".into(),content:None,error:None}]};
        service.change_input_queue("a","add",&id,payload.clone()).unwrap();
        service.change_input_queue("a","add",&id,payload.clone()).unwrap();
        assert_eq!(service.input_queue("a").unwrap().items.len(),1);
        service.change_input_queue("a","edit",&id,PendingInput {actor:None,content:"edited".into(),images:vec![],file_refs:vec![]}).unwrap();
        service.change_input_queue("a","steer",&id,payload.clone()).unwrap();
        let queue=service.input_queue("a").unwrap();
        assert_eq!(queue.items[0].payload.content,"edited");
        assert_eq!(queue.items[0].payload.images[0].data,"BASE64");
        assert_eq!(queue.items[0].payload.file_refs[0].path,"src/a.rs");
        assert_eq!(queue.items[0].kind,super::super::coding_input_queue::InputKind::Steering);
        assert!(service.input_queue("b").unwrap().items.is_empty());
        let mut current=service.get_session("a").unwrap(); current.status=CodingStatus::Running;
        let decoded:CodingSession=serde_json::from_str(&serde_json::to_string(&current).unwrap()).unwrap();
        let restored=restored_session(decoded);
        assert!(restored.input_queue.paused && restored.input_queue.next().is_none());
        assert!(restored.resume_available);
        assert_eq!(restored.input_queue.items[0].payload.images[0].data,"BASE64");
        service.change_input_queue("a","remove",&id,payload.clone()).unwrap();
        assert!(service.change_input_queue("a","edit",&id,payload).is_err());
      }
      #[test] fn concurrent_queue_additions_preserve_every_unique_message() {
        let service=Arc::new(CodingAgentService {active_runs:Default::default(),sessions:RwLock::new(BTreeMap::from([("a".into(),test_session("a","",0))]))});
        let threads:Vec<_>=(0..16).map(|index| {let service=service.clone();std::thread::spawn(move || {
          let id=uuid::Uuid::new_v4().to_string();let payload=PendingInput {actor:None,content:format!("item {index}"),images:vec![],file_refs:vec![]};
          service.change_input_queue("a","add",&id,payload.clone()).unwrap();
          service.change_input_queue("a","add",&id,payload).unwrap();
        })}).collect();
        for thread in threads {thread.join().unwrap();}
        let queue=service.input_queue("a").unwrap(); assert_eq!(queue.items.len(),16);
        assert_eq!(queue.items.iter().map(|item|&item.id).collect::<std::collections::HashSet<_>>().len(),16);
      }
      #[test] fn memory_controls_persist_independently_and_revoke_old_jobs() {
        let mut session=test_session("memory-controls","",0);
        session.role_memory_context="stale role memory".into();
        let service=CodingAgentService {active_runs:Arc::new(super::super::coding_cancel::Runs::default()),sessions:RwLock::new(BTreeMap::from([("memory-controls".into(),session)]))};
        service.set_memory_policy("memory-controls",super::super::work_memory::MemoryPolicy {use_memories:false,generate_memories:true,revision:0}).unwrap();
        let current=service.get_session("memory-controls").unwrap();
        assert!(!current.memory_policy.use_memories && current.memory_policy.generate_memories);
        assert!(current.role_memory_context.is_empty());
        assert!(!current.memory_policy.accepts_generation(0));
        let decoded:CodingSession=serde_json::from_str(&serde_json::to_string(&current).unwrap()).unwrap();
        assert_eq!(decoded.memory_policy,current.memory_policy);
        let messages=service.build_llm_messages("memory-controls","vivian","standard");
        assert!(!messages.iter().any(|m|m.content.contains("stale role memory")));
      }
      #[test] fn memory_editor_addresses_the_same_override_as_the_loader() {
        let dir=tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.override.md"),"explicit override").unwrap();
        let session=test_session("editor",dir.path().to_str().unwrap(),0);
        let service=CodingAgentService {active_runs:Arc::new(super::super::coding_cancel::Runs::default()),sessions:RwLock::new(BTreeMap::from([("editor".into(),session)]))};
        let docs=service.memory_documents("editor").unwrap();
        let rules=docs.iter().find(|d|d.id=="rules").unwrap();
        assert!(rules.path.ends_with("AGENTS.override.md"));
        assert_eq!(rules.content.as_deref(),Some("explicit override"));
        assert!(service.memory_document_path("editor","../../escape").is_err());
      }
    }
  }
}
`);
  await writeFile(path.join(directory, 'Cargo.toml'), `[package]
name="vivian-work-task-contract-fixture"
version="0.0.0"
edition="2021"
[lib]
path="lib.rs"
[dependencies]
serde={version="1",features=["derive"]}
serde_json="1"
sha2="0.10"
similar="2.7"
chrono="0.4"
futures="0.3"
parking_lot="0.12"
once_cell="1"
regex="1"
tracing="0.1"
tempfile="3"
uuid={version="1",features=["v4"]}
tokio={version="1",features=["macros","rt-multi-thread","sync","time"]}
[target.'cfg(windows)'.dependencies]
windows={version="0.61",features=["Win32_Storage_FileSystem"]}
`);
  // 构建目录可覆盖：Windows 上旧的 .cargo-build-lock 偶尔被占住不放，
  // 换一个目录比删锁安全（删锁会撞上宿主的安全删除守卫）。
  // 这里刻意不改 CARGO_PROFILE_DEV_DEBUG：本 harness 有热缓存，改 profile 会
  // 触发全部依赖重编，冷缓存在 16GB 机器上会静默退出。只有真要编新依赖
  // 时才手工在外部环境里设 CARGO_PROFILE_DEV_DEBUG=0。
  const targetDir = process.env.WORK_TASK_CONTRACT_TARGET
    || path.resolve('tmp/work-task-contract-target');
  const result = spawnSync('cargo', ['test', '--offline', '--quiet', '--manifest-path', path.join(directory, 'Cargo.toml'),
    '--target-dir', targetDir], {
      encoding: 'utf8',
      env: { ...process.env, CARGO_BUILD_JOBS: '2' },
    });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  console.log('Actual work context, task scope, settlement, persistent jobs and job tool contracts:');
  console.log(result.stdout.trim());
} finally {
  await rm(directory, { recursive: true, force: true });
}
