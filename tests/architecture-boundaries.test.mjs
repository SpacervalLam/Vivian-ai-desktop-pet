import assert from 'node:assert/strict';
import { readdir, readFile } from 'node:fs/promises';
import path from 'node:path';

// Explicit cross-layer paths only. Keep allowances narrow enough that an existing
// import of one submodule cannot hide a new dependency on another.
const allowed = {
  tools: {
    'builtin/agent_control_tools.rs': 'coding_subagent work_jobs',
    'builtin/agent_meta_tools.rs': 'coding_agent',
    'builtin/computer_action.rs': 'coding_agent',
    'builtin/editor_tools.rs': 'coding_agent',
    'builtin/image_gen_tool.rs': 'coding_agent',
    'builtin/jobs_tools.rs': 'jobs',
    'builtin/plan_tools.rs': 'plan_mode',
    'builtin/runtime_env_tools.rs': 'coding_agent',
    'builtin/scheduler_tools.rs': 'reminder_delivery scheduler',
    'builtin/send_image_tool.rs': 'coding_agent',
    'builtin/session_query_tools.rs': 'coding_agent coding_event_log coding_session_store history_search',
    'builtin/show_widget_tool.rs': 'coding_agent',
    'builtin/subagent_tools.rs': 'TaskService',
    'builtin/system_ops.rs': 'coding_agent',
    'builtin/task_progress_tools.rs': 'task_progress',
    'builtin/todo_tools.rs': 'reminder_delivery scheduler',
    'builtin/web_fetch_tool.rs': 'coding_agent',
    'builtin/work_agent_tools.rs': 'coding_agent work_artifacts work_jobs work_notices work_project_acl work_question work_sessions work_supervisor',
    'builtin/work_facts_tools.rs': 'work_facts',
    'builtin/work_loops_tools.rs': 'work_loops',
    'builtin/work_question_tools.rs': 'coding_agent work_notices work_question',
    'builtin/work_subagent_tools.rs': 'coding_agent coding_subagent work_contract work_jobs',
    'builtin/work_todo_tools.rs': 'coding_agent work_jobs',
    'builtin/workflow_tools.rs': 'workflow',
    'executor.rs': 'work_effects',
    'registry.rs': 'coding_agent work_effects work_harness',
  },
  brain: {
    'action_planner.rs': 'ToolSystem executor types',
    'augment_reply_service.rs': 'builtin',
    'brain.rs': 'ToolSemanticFilter ToolSystem builtin executor',
    'chat_chain.rs': 'ToolSemanticFilter ToolSystem executor tool_call_manager types usage_corpus',
    'coding_agent.rs': 'ToolSystem access builtin confirmation content_visibility custom_tools executor registry surface types',
    'coding_agent/turn_changes.rs': 'types',
    'coding_subagent.rs': 'ToolSystem builtin content_visibility types',
    'cognitive_tick.rs': 'types',
    'jobs.rs': 'access builtin types',
    'task_service.rs': 'ToolSystem executor types',
    'work_effects.rs': 'types',
    'work_harness.rs': 'surface',
    'work_jobs.rs': 'types',
    'work_session_view.rs': 'confirmation',
    'work_tool_offer.rs': 'registry types',
    'work_workspace.rs': 'types',
    'workflow.rs': 'ToolSystem executor types',
  },
};

// Expand nested Rust imports before checking qualified references in expressions.
function expandImports(source) {
  const code = source.replace(/^\s*\/\/.*$/gm, '').replace(/\s*::\s*/g, '::');
  return code.replace(/\buse\s+((?:crate|super)::[^;]+);/g, (_, tree) => {
    const paths = [];
    const stack = [];
    for (const part of tree.replace(/\s+as\s+\w+/g, '').split(/([{},])/)) {
      const token = part.trim();
      if (!token || token === ',') continue;
      if (token === '{') stack.push(paths.pop());
      else if (token === '}') stack.pop();
      else paths.push((stack.at(-1) ?? '') + token);
    }
    return paths.join(';\n') + ';';
  });
}

function dependencies(source, layer) {
  const paths = expandImports(source);
  const found = new Set();
  for (const match of paths.matchAll(/\b(?:crate::|(?:super::)+)(commands|brain|tools)\b(?:::(\w+|\*))?/g)) {
    if (match[1] === layer) found.add(match[2] ?? '*');
  }
  return [...found].sort();
}

const sample = `
  // crate::commands::comment()
  use crate::{brain::{work_jobs::Job, coding_agent::{Foo, Bar}}, commands::window as other};
  super::super::commands::chat::run();
  crate::tools::executor::run();
  use crate::tools::{registry::ToolSystem, types::Tool};
`;
assert.deepEqual(dependencies(sample, 'commands'), ['chat', 'window']);
assert.deepEqual(dependencies(sample, 'brain'), ['coding_agent', 'work_jobs']);
assert.deepEqual(dependencies(sample, 'tools'), ['executor', 'registry', 'types']);
assert.deepEqual(dependencies('use crate::commands as invoke;', 'commands'), ['*']);

const violations = [];
for (const [owner, target] of [['brain', 'tools'], ['tools', 'brain']]) {
  const root = path.join('src-tauri', 'src', owner);
  const files = (await readdir(root, { recursive: true })).filter(file => file.endsWith('.rs'));
  assert(files.length > 0);
  for (const file of files) {
    const source = await readFile(path.join(root, file), 'utf8');
    const relative = file.replaceAll('\\', '/');
    for (const layer of ['commands', target]) {
      const baseline = layer === target ? allowed[owner][relative]?.split(' ') ?? [] : [];
      for (const name of dependencies(source, layer)) {
        if (!baseline.includes(name)) violations.push(`${owner}/${relative} -> ${layer}::${name}`);
      }
    }
  }
}
assert.deepEqual(violations.sort(), [], 'Route new cross-layer dependencies through shared services or injected interfaces');
console.log('No command dependencies or new cross-layer imports in brain and tools.');
