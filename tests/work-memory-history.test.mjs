import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { transform } from 'esbuild';
import vm from 'node:vm';
import { mergeSidebarSessions } from '../src/components/mind-inspector/pages/sessionSidebarModel.ts';

const office = (await readFile('src/components/mind-inspector/pages/CodeAgentPageNew.tsx', 'utf8')).replace(/\r\n/g, '\n');
const start = office.indexOf('  const refreshSessions = useCallback(');
const end = office.indexOf('  // Metadata is shared', start);
const code = (await transform(office.slice(start, end).replace('const refreshSessions', 'var refreshSessions').replace('const loadOlderSessions', 'var loadOlderSessions'), { loader: 'ts', format: 'cjs' })).code;
const data = Array.from({ length: 75 }, (_, i) => ({ session_id: `session-${i}`, updated_at: 75 - i }));
let visible, requestFailure = false;
const context = {
  useCallback: callback => callback, sessionRefresh: { current: 0 },
  deletedSessionIds: { current: new Set() }, mergeSidebarSessions,
  activeIdRef: { current: null },
  setSessions: value => { visible = typeof value === 'function' ? value(visible ?? []) : value; },
  invoke: async (name, { sidebar }) => { assert.equal(name, 'coding_list_sessions'); assert.equal(sidebar, true); if (requestFailure) throw new Error('offline'); return [...data].reverse(); },
};
vm.createContext(context); vm.runInContext(code, context);
await context.refreshSessions();
assert.equal(visible.length, 75);
assert.equal(visible[0].session_id, 'session-0', 'global metadata stays sorted newest first');
assert.equal(new Set(visible.map(s => s.session_id)).size, 75);
assert.equal(visible[74].session_id, 'session-74');
requestFailure = true; await context.refreshSessions();
assert.equal(visible.length, 75, 'a failed refresh must not erase already loaded history');
assert.ok(office.includes('{ sessionId: requestedSession }'), 'deep links can fetch a session outside the loaded page');
console.log('Global lightweight session metadata, stable recency, deduplication and failed refresh preservation passed.');

const linkStart = office.indexOf('  useEffect(() => {\n    if (!requestedSession) return;');
const linkEnd = office.indexOf('  /** 在指定目录新建会话', linkStart);
assert.ok(linkStart >= 0 && linkEnd > linkStart);
const linkCode = (await transform(office.slice(linkStart, linkEnd), { loader: 'tsx', format: 'cjs' })).code;
let selected, acknowledged = 0;
const linkContext = {
  requestedSession: 'session-74', refreshSessions: async () => data.slice(0, 30),
  useEffect: callback => callback(), switchSession: session => { selected = session; },
  invoke: async (name, args) => { assert.equal(name, 'coding_list_sessions'); assert.equal(args.sessionId, 'session-74'); return [data[74]]; },
  navigation: { clearPageParams: () => acknowledged++ }, setPageError: error => assert.fail(error),
  setSessions: updater => updater(data.slice(0, 30)),
};
vm.createContext(linkContext); vm.runInContext(linkCode, linkContext);
await new Promise(resolve => setImmediate(resolve));
assert.equal(selected.session_id, 'session-74'); assert.equal(acknowledged, 1);

const deleteStart = office.indexOf('  const deleteWorkspace = useCallback(');
const deleteEnd = office.indexOf('  // 工作区管理菜单', deleteStart);
const deleteCode = (await transform(office.slice(deleteStart, deleteEnd).replace('const deleteWorkspace', 'var deleteWorkspace'), { loader: 'tsx', format: 'cjs' })).code;
const deleted = [];
const deleteContext = {
  handleDelete: async id => { deleted.push(id); },
  useCallback: callback => callback, refreshSessions: async () => [], switchSession: () => {},
  activeIdRef: { current: null }, setActiveId: () => {}, setMessages: () => {},
  setManualOrder: updater => updater(data.map(s => s.session_id)), notifyError: error => assert.fail(error),
  invoke: async (name, args) => {
    if (name === 'coding_list_sessions') { assert.equal(args.workspace, 'project'); return data; }
    assert.equal(name, 'coding_delete_session'); deleted.push(args.sessionId);
  },
};
vm.createContext(deleteContext); vm.runInContext(deleteCode, deleteContext);
await deleteContext.deleteWorkspace('project');
assert.equal(deleted.length, 75, 'workspace deletion includes sessions outside the loaded page');
console.log('Deep links and workspace-wide deletion also include unloaded old sessions.');

const hydrateStart = office.indexOf('  const hydrateSession = useCallback(');
const hydrateEnd = office.indexOf('  const refreshSessions =', hydrateStart);
const switchStart = office.indexOf('  const switchSession = useCallback(');
const switchEnd = office.indexOf('  useEffect(() => {', switchStart);
const selectionCode = (await transform((office.slice(hydrateStart, hydrateEnd) + office.slice(switchStart, switchEnd))
  .replace('const hydrateSession', 'var hydrateSession').replace('const switchSession', 'var switchSession'), { loader: 'ts', format: 'cjs' })).code;
let selectedId = 'current', selectedMessages = ['current history'], selectedModel = 'current-model', rows = [];
const pending = new Map(), failures = [];
let loadActiveModel = async () => 'global-model';
const selectionContext = {
  deletedSessionIds: { current: new Set() },
  activeIdRef: { get current() { return selectedId; } },
  pendingFirstMessages: { current: new Set() },
  prepareLanding: () => {}, resetSnow: () => {},
  useCallback: callback => callback, sessionSelection: { current: 0 },
  switchComposerDraft: () => {}, switchPreview: () => {},
  loadActiveModelId: () => loadActiveModel(),
  invoke: async (_, { sessionId }) => new Promise((resolve, reject) => pending.set(sessionId, { resolve, reject })),
  setSessions: updater => { rows = updater(rows); }, setActiveId: id => { selectedId = id; },
  setMessages: messages => { selectedMessages = messages; }, notifyError: error => failures.push(error),
  setModelName: model => { selectedModel = model; },
};
for (const name of ['setRunning', 'setThinking', 'setStreamingText', 'setThinkingText', 'setStats', 'setQueue', 'setPreviewTabs', 'setActivePreview', 'setPermission', 'setReasoningLevel', 'setDraftWorkspace']) selectionContext[name] = () => {};
vm.createContext(selectionContext); vm.runInContext(selectionCode, selectionContext);
const old = selectionContext.switchSession({ session_id: 'old', history_loaded: false, messages: [] });
assert.equal(selectedId, 'current');
assert.equal(selectedMessages[0], 'current history', 'unloaded history must not clear the current conversation');
const newer = selectionContext.switchSession({ session_id: 'newer', history_loaded: false, messages: [] });
pending.get('newer').resolve([{ session_id: 'newer', history_loaded: true, messages: [{ content: 'complete history' }] }]);
await newer;
pending.get('old').resolve([{ session_id: 'old', history_loaded: true, messages: [{ content: 'late history' }] }]);
await old;
assert.equal(selectedId, 'newer', 'a late history response cannot replace a more recent selection');
assert.equal(selectedMessages[0].content, 'complete history');
assert.equal(selectedModel, 'global-model', 'older sessions use the active model when they have no saved model');
const failed = selectionContext.switchSession({ session_id: 'failed', history_loaded: false, messages: [] });
pending.get('failed').reject(new Error('unreadable archive')); await failed;
assert.equal(selectedId, 'newer'); assert.equal(failures.length, 1);
const reopened = selectionContext.switchSession(rows[0]);
pending.get('newer').resolve([{ session_id: 'newer', history_loaded: true, messages: [{ content: 'updated history' }] }]);
await reopened;
assert.equal(selectedMessages[0].content, 'updated history', 'reopening refreshes a cached conversation after new messages');
let finishModel;
const modelRequested = new Promise(resolve => {
  loadActiveModel = () => new Promise(finish => { finishModel = finish; resolve(); });
});
const slowModel = selectionContext.switchSession({ session_id: 'slow-model' });
await Promise.race([modelRequested, slowModel.then(() => assert.fail('session must wait for the default model lookup'))]);
await selectionContext.switchSession({ session_id: 'model-saved', model_id: 'saved-model' });
finishModel('late-global-model');
assert.equal(await slowModel, false);
assert.equal(selectedId, 'model-saved');
assert.equal(selectedModel, 'saved-model', 'a late default model lookup cannot overwrite a newer selection');
console.log('Lazy detail hydration, selection races, failed reads and refreshed cached histories passed.');

requestFailure = false;
context.activeIdRef.current = 'session-74';
visible = [{ ...data[74], history_loaded: true, messages: [{ content: 'archive history' }] }];
await context.refreshSessions();
assert.equal(visible.length, 75);
assert.equal(visible.find(s => s.session_id === 'session-74').messages[0].content, 'archive history', 'refresh keeps an active session outside the recent page');
let unwantedSwitches = 0;
deleteContext.activeIdRef.current = 'other-workspace-archive';
deleteContext.switchSession = () => { unwantedSwitches++; };
await deleteContext.deleteWorkspace('project');
assert.equal(unwantedSwitches, 0, 'deleting another workspace does not replace an active archived session outside the page');
console.log('Active archived sessions survive recent-page refresh and unrelated workspace deletion.');
