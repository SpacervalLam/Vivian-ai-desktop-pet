import assert from 'node:assert/strict';
import { buildSync } from 'esbuild';
const bundle = buildSync({ entryPoints: ['src/components/mind-inspector/pages/workbenchSnapshot.ts'], bundle: true, write: false, format: 'esm', platform: 'node' });
const { readWorkbenchSnapshot, DRAFT_VIEW_KEY, draftViewKey } = await import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`);
let stored = null;
globalThis.localStorage = { getItem: () => stored };
assert.equal(readWorkbenchSnapshot().rightTab, 'overview');
stored = JSON.stringify({ rightTab: 'workflow' });
assert.equal(readWorkbenchSnapshot().rightTab, 'workflow');
assert.equal(readWorkbenchSnapshot().workflowView, 'flow');
stored = JSON.stringify({ rightTab: 'browser', previewFullView: true });
assert.equal(readWorkbenchSnapshot().rightTab, 'browser');
assert.equal(readWorkbenchSnapshot().previewFullView, true);
stored = JSON.stringify({ rightTab: 'terminal', previewFullView: true });
assert.equal(readWorkbenchSnapshot().rightTab, 'terminal');
assert.equal(readWorkbenchSnapshot().previewFullView, true);
stored = JSON.stringify({ rightTab: 'trajectory' });
assert.equal(readWorkbenchSnapshot().rightTab, 'workflow');
assert.equal(readWorkbenchSnapshot().workflowView, 'events');
stored = JSON.stringify({ rightTab: 'workflow', workflowView: 'events' });
assert.equal(readWorkbenchSnapshot().workflowView, 'events');
stored = JSON.stringify({ rightTab: 'workflow', workflowView: 'invalid' });
assert.equal(readWorkbenchSnapshot().workflowView, 'flow');
stored = JSON.stringify({ activeId: 'session-a', input: '未发送草稿', rightTab: 'preview', previewTabs: [{ path: 'C:/docs/report.md', key: 'report' }], activePreview: 'C:/docs/report.md', previewFullView: true, sessionView: 'flat', sessionSort: 'manual', workspaceTreeOpen: false, scroll: { '.md-live': 550 } });
const restored = readWorkbenchSnapshot();
assert.equal(restored.activeId, 'session-a');
assert.equal(restored.input, '未发送草稿');
assert.equal(restored.activePreview, 'C:/docs/report.md');
assert.equal(restored.previewFullView, true);
assert.equal(restored.scroll['.md-live'], 550);
assert.equal(restored.workspaceTreeOpen, false);
stored = JSON.stringify({ rightTab: 'invalid', previewFullView: true, previewTabs: [null, { path: 12 }], scroll: { a: -1, b: 'x', c: 10 } });
assert.deepEqual(readWorkbenchSnapshot().previewTabs, []);
assert.equal(readWorkbenchSnapshot().previewFullView, false);
assert.deepEqual(readWorkbenchSnapshot().scroll, { c: 10 });
stored = JSON.stringify({ input: 'orphaned input' });
assert.equal(readWorkbenchSnapshot().draftActive, true, 'legacy drafts do not belong to the most recent session');
stored = JSON.stringify({
  activeId: 'A', input: 'new input', draftWorkspace: 'D:/beta', draftIsolated: true,
  draftBranch: 'topic', draftPermission: 'read_only', draftReasoning: 'high',
  composers: [
    { id: 'A', text: 'new input', imageIds: ['img1', '', null, 'img1'], refs: [],
      failed: { text: 'unsent', refs: [{ path: 'A/a', label: 'a' }], imageIds: ['img2'] } },
    { id: DRAFT_VIEW_KEY, text: 'beta only', refs: [null, { path: 'beta.md', label: 'beta.md' }],
      settings: { isolated: true, branch: 'topic', permission: 'read_only', reasoning: 'high' } },
    { id: draftViewKey('D:/alpha'), text: 'alpha only', settings: { isolated: false, branch: 'old', permission: 'invalid' } },
    { id: '', text: 'unowned' }, null,
  ],
});
const saved = readWorkbenchSnapshot();
assert.equal(saved.draftActive, false);
assert.equal(saved.draftBranch, 'topic');
assert.equal(saved.draftPermission, 'read_only');
assert.equal(saved.composers.length, 3);
assert.deepEqual(saved.composers[0].imageIds, ['img1']);
assert.deepEqual(saved.composers[0].failed, { text: 'unsent', refs: [{ path: 'A/a', label: 'a' }], imageIds: ['img2'] });
assert.equal(saved.composers[1].id, draftViewKey('D:/beta'));
assert.deepEqual(saved.composers[1].refs, [{ path: 'beta.md', label: 'beta.md' }]);
assert.equal(saved.composers[1].settings.permission, 'read_only');
assert.equal(saved.composers[2].settings.branch, '');
assert.equal(saved.composers[2].settings.permission, 'workspace_write');
stored = '{broken';
assert.equal(readWorkbenchSnapshot().activeId, null);
globalThis.localStorage.getItem = () => { throw new Error('disabled'); };
assert.equal(readWorkbenchSnapshot().input, '');
console.log('Workbench snapshot: state restoration, invalid data and unavailable storage passed.');
