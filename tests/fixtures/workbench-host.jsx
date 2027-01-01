// Exercise the desktop component tree without touching a user's projects, tools or model.
import { createRoot } from 'react-dom/client';
import { mockIPC, mockWindows } from '@tauri-apps/api/mocks';
import { emit } from '@tauri-apps/api/event';
import i18next from 'i18next';
import '../../src/i18n';
import '../../src/styles/global.css';
import { emptyBrowser } from '../../src/components/mind-inspector/pages/browserModel';
import MemoryWindow from '../../src/components/MemoryWindow';

const params = new URLSearchParams(location.search);
const now = Date.now();
const names = { A: '检查报表导出', B: '整理项目文档', C: '排查指标异常', D: '新建的会话' };
function session(id, directory, age = 0) {
  const timestamp = now - age;
  return {
    session_id: id, working_directory: directory, title: names[id], status: 'idle', stage: 'idle',
    created_at: timestamp, updated_at: timestamp, model_id: 'test', mode: 'standard',
    permission: 'workspace_write', reasoning_level: 'high', history_loaded: true,
    messages: id === 'D' ? [] : [
      { role: 'user', content: names[id], timestamp: timestamp - 2000 },
      { role: 'assistant', content: '已检查项目 ' + id + ' 的文件。', timestamp },
    ],
  };
}
const root = 'G:/sample/';
const sessions = params.has('empty') ? {} : {
  A: session('A', root + 'alpha'), B: session('B', root + 'beta', 10000), C: session('C', root + 'alpha', 20000),
};
const approval = { request_id: 784, tool: 'take_screenshot', reason: '示例请求', arguments: {},
  risk_level: 'medium', allow_always_scope: 'session', char_id: 'vivian' };
const job = { job_id: 'job_17', session_id: 'A', bucket: 'in_progress', status: 'running', task: '核对导出文件',
  label: '运行中', updated_at: now, requires_review: false, result_revision: 0 };
if (params.has('approval') || params.has('running')) {
  Object.assign(sessions.A, { status: 'running', stage: 'working' });
  sessions.A.messages.pop();
}
if (params.has('attention')) sessions.B.stage = 'blocked';
if (params.has('turn')) sessions.A.message_changes = { 1: [{
  path: 'foo.ts', line: 3, added: 1, removed: 1, revision: 'turn-3',
  patch: '--- foo.ts\n+++ foo.ts\n@@ -2,2 +2,2 @@\n let old = 2;\n-const x = 6;\n+const x = 7;',
}] };
if (params.has('excerpt')) Object.assign(sessions.A.message_changes[1][0], { truncated: true, added: 5011, removed: 10 });
if (params.has('legacy')) Object.assign(sessions.A.message_changes[1][0], { patch: undefined, revision: undefined });
if (params.has('jobs')) {
  sessions.A.messages.splice(1, 0, {
    role: 'tool_result', tool_name: 'work_delegate', content: '后台任务 job_17 已启动',
    tool_call_id: 'delegated', tool_success: true, tool_arguments: { background: true, task: job.task },
    timestamp: now - 1000,
  });
  for (let i = 0; i < 12; i++) sessions.A.messages.push(
    { role: 'user', content: '追问 ' + i, timestamp: now + i * 1000 },
    { role: 'assistant', content: '答复 ' + i, timestamp: now + i * 1000 + 500 },
  );
}
if (params.has('delivery')) {
  sessions.A.messages.splice(1, 0,
    {
      role: 'tool_result', tool_name: 'run_command', content: 'app.py syntax OK',
      tool_call_id: 'call_verify_1', tool_success: true,
      tool_arguments: { command: 'python -m py_compile app.py' }, timestamp: now - 1200,
    },
    {
      role: 'tool_result', tool_name: 'read_file', content: 'print("ok")',
      tool_call_id: 'call_read_1', tool_success: true,
      tool_arguments: { path: root + 'alpha/app.py' }, timestamp: now - 1100,
    },
  );
}

const cursor = { A: 0, B: 0, C: 0, D: 0 };
const queue = { revision: 0, paused: false, items: [], recent_ids: [] };
const disk = window.disk = {};
const calls = window.calls = [];
window.emitEvent = emit;
const gate = key => new Promise(resolve => { window[key] = resolve; });
function tree(directory) {
  return Array.from({ length: 2 }, (_, index) => {
    const ext = params.has('markdown') && index === 0 ? 'md' : 'ts';
    const name = directory.split('/').pop() + '-' + (index + 1) + '.' + ext;
    return { name, path: directory + '/' + name, is_dir: false, children: [], size: 20 };
  });
}
function read(path) {
  if (window.missing === path) throw '文件已删除';
  const content = disk[path] ?? 'let start = 1;\nlet y = 0;\n';
  return { path, name: path.split('/').pop(), kind: 'text', content, revision: 'rev-' + content,
    total_lines: content.split('\n').length, size: content.length, truncated: false };
}
async function reply(command, args) {
  const s = sessions[args.sessionId];
  switch (command) {
    case 'plugin:dialog|open':
      if (params.has('picker')) await gate('finishPicker');
      return [root + 'alpha/sample-A.txt'];
    case 'plugin:dialog|message':
    case 'plugin:dialog|confirm': return false;
    case 'save_shared_file':
      await gate('finishSharing');
      return { path: root + 'attachments/test/sample-A.txt', filename: 'sample-A.txt', size: 80 };
    case 'coding_list_sessions':
      if (args.sessionId) return s ? [s] : [];
      return Object.values(sessions).map(row => args.sidebar
        ? { ...row, history_loaded: false, message_feedback: undefined, message_changes: undefined, messages: [] } : row);
    case 'coding_list_available_models':
      return [{ id: 'test', name: 'Orion', reasoning: { levels: ['low', 'medium', 'high'], default_level: 'medium' } }];
    case 'get_config': return args.key === 'base.theme' ? (params.has('dark') ? 'dark' : 'light') : false;
    case 'coding_default_workspace': return root + 'default';
    case 'get_work_models': return { active_id: 'test' };
    case 'get_active_character': return { character_id: 'vivian' };
    case 'coding_new_session': {
      if (params.has('createDelay')) await gate('finishCreate');
      const source = args.workingDirectory || root + 'default';
      const isolation = args.isolated && !params.has('broken')
        ? { source, directory: source + '-worktrees/D', base: '44bf9' } : undefined;
      return sessions.D = { ...session('D', isolation?.directory || source), permission: args.permission,
        isolation, reasoning_level: args.reasoningLevel };
    }
    case 'coding_isolation_preview': return { revision: 'isorev', diff: '', truncated: false, files: [] };
    case 'coding_session_update': {
      const reset = args.cursor !== cursor[args.sessionId];
      const deliveries = params.has('delivery') && args.sessionId === 'A' ? [{
        id: '3978b561abcdef01',
        artifact_ids: [],
        revision: 1,
        changes: [{ path: root + 'alpha/app.py', diff: '--- app.py\n+++ app.py\n@@ -1 +1 @@\n-old\n+new' }],
        result: {
          summary: 'UNIQUE_SUMMARY_NOT_IN_OVERVIEW',
          remaining_work: ['补跑集成测试'],
          verification: [{ tool_call_id: 'call_verify_1', tool: 'run_command', success: true }],
          evidence: [{ tool_call_id: 'call_read_1', tool: 'read_file', success: true }],
          artifacts: [{ path: root + 'alpha/app.py', exists: true }, { path: root + 'alpha/summary.md', exists: true }],
        },
      }] : [];
      return { messages: reset ? s.messages : [], cursor: cursor[args.sessionId], reset, status: s.status,
        resume_available: false, stats: null, pending_question: null, deliverables: [], artifacts: [],
        deliveries, pending_effects: [], pending_approvals: params.has('approval') && args.sessionId === 'A' ? [approval] : [] };
    }
    case 'coding_send_message':
      if (params.has('fail')) { await gate('failSend'); throw '模拟发送失败'; }
      s.messages.push({ role: 'user', content: args.message, timestamp: Date.now(), file_refs: args.fileRefs });
      cursor[args.sessionId]++;
      void emit('coding:turn_done', { session_id: args.sessionId, status: 'idle' });
      return;
    case 'work_task_list':
      if (args.sessionId === 'A' && params.has('jobDelay')) { await gate('finishList'); return [job]; }
      return params.has('jobs') && args.sessionId === 'A' ? [job] : [];
    case 'get_pending_tool_confirmations':
      if (params.has('error')) throw '模拟读取确认失败';
      return params.has('approval') ? [approval] : [];
    case 'confirm_tool_execution': return true;
    case 'coding_input_queue':
      if (params.has('queueDelay') && args.action === 'add_steering') await gate('finishSteer');
      return queue;
    case 'coding_workspace_files':
      return [...tree(args.directory).map(file => file.name), 'packages/app/src/components/editor/deep-sample.ts'];
    case 'coding_list_dir_tree': return tree(args.directory);
    case 'coding_read_file': return read(args.path);
    case 'coding_write_file': {
      if (params.has('writeDelay') && !window.finishWrite) await gate('finishWrite');
      if (read(args.path).revision !== args.expectedRevision) throw 'PREVIEW_CONFLICT';
      disk[args.path] = args.content;
      return 'rev-' + args.content;
    }
    case 'coding_watch_directories': return 'watch';
    case 'coding_set_message_feedback':
      s.message_feedback = { ...s.message_feedback, [args.messageIndex]: args.rating };
      return;
    case 'git_repo_status':
      return { is_repo: true, root: args.workingDirectory, branch: 'main', changed_files: 0, dirty: false,
        files: [], ahead: 0, behind: 0, has_remote: false };
    case 'git_list_branches': return { local: ['main', 'topic'], remote: [], default_base: 'main' };
    case 'git_switch_branch': return { ok: true };
    case 'git_apply_review': return args.action === 'discard' ? 'restore-rev' : null;
    case 'git_changed_files':
      return { is_repo: true, root: args.workingDirectory, files: (window.reviewPaths ?? ['foo.ts', 'bar.ts']).map(path =>
        ({ path, index_status: ' ', worktree_status: 'M', untracked: false })) };
    case 'git_file_diff':
      return { revision: window.reviewRevision ?? 'work-2', truncated: false, binary: false,
        patch: window.reviewPatch ?? 'diff --git a/foo.ts b/foo.ts\n--- a/foo.ts\n+++ b/foo.ts\n@@ -3 +3 @@\n-first\n+1\n@@ -20 +20 @@\n-second\n+2\n' };
    case 'embedded_browser_request': return { ...emptyBrowser, revision: 1 };
    case 'terminal_create': return 'fixture-terminal-' + calls.filter(call => call.command === command).length;
    case 'list_todos': return { items: [] };
    case 'list_scheduled_tasks': return { tasks: [] };
    case 'get_user_facts': return { basic_facts: [], custom_facts: [], recent_state: {} };
    case 'get_discovery_profile': return { interests: [], probes: [], disliked_topics: [] };
    case 'get_discovery_duty': return null;
    default: return [];
  }
}
mockWindows('memory');
mockIPC(async (command, args = {}) => {
  calls.push({ command, args: JSON.parse(JSON.stringify(args || {})) });
  return structuredClone(await reply(command, args));
}, { shouldMockEvents: true });
await i18next.changeLanguage(params.get('language') || 'zh-CN');
if (params.has('dark')) document.documentElement.dataset.theme = 'dark';
createRoot(document.getElementById('root')).render(<MemoryWindow />);
