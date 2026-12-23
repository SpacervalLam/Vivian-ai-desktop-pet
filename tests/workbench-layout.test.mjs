import assert from 'node:assert/strict';
import { buildSync } from 'esbuild';

const result = buildSync({ entryPoints: ['src/components/mind-inspector/pages/workbenchLayout.ts'], bundle: true, write: false, format: 'esm', platform: 'node' });
const { workbenchLayout, reconcileToolMessages, groupWorkMessages, stripToolCallAnnotations } = await import(`data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString('base64')}`);

let cases = 0;
for (const width of [320, 480, 640, 768, 960, 1180, 1440, 1920]) {
  for (const left of [180, 268, 460]) for (const right of [260, 360, 720]) {
    for (const leftClosed of [false, true]) for (const rightClosed of [false, true]) for (const focus of [false, true]) {
      const layout = workbenchLayout(width, left, right, leftClosed, rightClosed, focus);
      assert.ok(layout.centralWidth >= Math.min(540, width - 60), JSON.stringify({ width, left, right, layout }));
      if (layout.rightDrawer) assert.ok(layout.rightWidth <= width - 20);
      if (focus) assert.ok(layout.leftCollapsed && layout.rightCollapsed && !layout.rightDrawer);
      cases++;
    }
  }
}
assert.equal(workbenchLayout(960, 268, 360, false, false, false).rightDrawer, true);
assert.equal(workbenchLayout(1440, 268, 360, false, false, false).rightDrawer, false);
const intent = { role: 'tool_use', tool_call_id: 'a', tool_name: 'read_file', tool_arguments: { path: 'app.ts' } };
const outcome = { role: 'tool_result', tool_call_id: 'a', tool_name: 'read_file', content: 'source', tool_success: true };
assert.deepEqual(reconcileToolMessages([intent, outcome]), [{ ...intent, ...outcome }]);
assert.equal(reconcileToolMessages([outcome, intent])[0].role, 'tool_result', 'late intent must not erase a result');
assert.equal(reconcileToolMessages([intent, { ...intent, tool_call_id: 'b' }, outcome]).length, 2);
assert.equal(reconcileToolMessages([{ role: 'tool_use', tool_arguments: [] }, outcome]).length, 1, 'aggregate intent is not a visible step');
assert.equal(reconcileToolMessages([{ ...intent, tool_call_id: null }, { ...intent, tool_call_id: null }]).length, 2, 'anonymous calls remain distinct');
assert.equal(reconcileToolMessages([intent, { ...outcome, tool_name: null }])[0].tool_name, 'read_file', 'legacy results inherit the intent name');
assert.deepEqual(reconcileToolMessages([intent, { ...intent, tool_call_id: 'b' }, outcome, { ...outcome, tool_call_id: 'b' }]).map(row => row.tool_call_id), ['a', 'b'], 'parallel completion preserves invocation order');
console.log(`Workbench: ${cases} width/panel combinations and tool reconciliation checks passed.`);

// Live progress stays visible; completed work becomes one drawer before its final reply.
const thought = { role: 'thinking', content: '检查工作目录与错误原因' };
const commentary = { role: 'commentary', content: '已定位配置问题，接下来验证修复。' };
const user = { role: 'user', content: '修复项目' };
const final = { role: 'assistant', content: '修复完成' };
const live = groupWorkMessages([user, thought, commentary, intent], true);
assert.deepEqual(live.map(item => item.kind), ['msg', 'group', 'msg', 'group']);
assert.equal(live[2].msg, commentary);
assert.equal(live[3].settled, false);
assert.equal(groupWorkMessages([intent, commentary], true)[0].settled, false, 'progress is not a tool completion');
assert.equal(groupWorkMessages([intent, commentary, { ...user, interjected: true }], true)[0].settled, false, 'interjection does not stop tools');
assert.equal(groupWorkMessages([intent, commentary, final], true)[0].settled, true);
for (const running of [true, false]) {
  const history = [user, thought, intent, commentary, outcome,
    { role: 'notice', content: '历史消息已达 63 条，已自动把 23 条早期历史压缩为摘要。' },
    { role: 'notice', content: '已达到单轮最大工具调用轮数（48），检测到任务仍在推进，自动续轮 16 轮。' }, final];
  const restored = groupWorkMessages(JSON.parse(JSON.stringify(history)), running);
  assert.equal(restored.length, 3);
  assert.deepEqual(restored[1].msgs, [thought, { ...intent, ...outcome }, commentary]);
  assert.equal(restored[1].settled, true);
  assert.equal(restored[1].completed, true);
  assert.deepEqual(restored[2].msg, final);
}
assert.equal(groupWorkMessages([intent], false)[0].settled, true, 'stopped pending tools remain stopped');
const repeated = reconcileToolMessages([user, intent, outcome, user, intent, { ...outcome, content: 'new source' }]);
assert.equal(repeated.length, 4, 'call IDs may repeat in a later turn');
assert.equal(repeated[1].content, 'source');
assert.equal(repeated[3].content, 'new source');
assert.equal(reconcileToolMessages([commentary, { ...commentary, tool_call_id: 'a' }, intent]).length, 3, 'only tool rows participate in matching');
console.log('Progress, reasoning, late results, reload, interruption and repeated IDs passed.');

const acrossProgress = groupWorkMessages([user, intent, commentary, outcome], true);
assert.equal(acrossProgress[1].index, 1, 'merged calls retain the original invocation anchor');
assert.equal(reconcileToolMessages([intent, { ...user, interjected: true }, outcome]).length, 2, 'interjection preserves active call reconciliation');
for (const content of ['调用工具：write_file', '调用工具：run_command, run_command', '调用工具：`edit_file`、`read_file`', 'Tool calls: read_file, edit_file']) {
  assert.equal(stripToolCallAnnotations(content), '');
  const history = [user, { role: 'commentary', content }, intent, outcome, final];
  for (const running of [true, false]) {
    assert.deepEqual(groupWorkMessages(JSON.parse(JSON.stringify(history)), running).map(item => item.kind), ['msg', 'group', 'msg'], 'legacy tool announcements stay hidden after reload');
  }
}
assert.equal(stripToolCallAnnotations('发现编码问题。\n\n调用工具：run_command\n'), '发现编码问题。');
assert.equal(stripToolCallAnnotations('调用工具失败，需要检查权限。'), '调用工具失败，需要检查权限。');
assert.equal(stripToolCallAnnotations('调用工具：这次需要先检查编码。'), '调用工具：这次需要先检查编码。');
assert.equal(groupWorkMessages([{ role: 'user', content: '调用工具：write_file' }], false)[0].msg.content, '调用工具：write_file', 'user requests remain verbatim');

const manyPhases=[user,commentary,thought,intent,outcome,{...commentary,content:'第二步'}, {...intent,tool_call_id:'b'}, {...outcome,tool_call_id:'b'},final];
for(const running of [true,false]) {
 const items=groupWorkMessages(manyPhases,running);
 assert.deepEqual(items.map(x=>x.kind),['msg','group','msg']);
 assert.equal(items[1].msgs.filter(x=>x.role==='commentary').length,2);
 assert.equal(items[1].completed,true);
}
const resumed=groupWorkMessages([...manyPhases,{...user,content:'继续'},commentary,{...intent,tool_call_id:'next'}],true);
assert.equal(resumed[1].completed,true,'earlier completed drawer stays complete during the next turn');
assert.equal(resumed.at(-1).completed,false,'new work is not completed by an earlier final reply');
assert.equal(groupWorkMessages([user,commentary,intent],false)[1].completed,true,'interrupted work also folds without losing commentary');
console.log('Completed process drawers: phases, history restore, resumed and interrupted turns passed.');

const withNotice=groupWorkMessages([user,commentary,intent,outcome,{role:'notice',content:'连接已恢复'},thought,final],false);
assert.deepEqual(withNotice.map(x=>x.kind),['msg','group','msg']);
assert.equal(withNotice[1].msgs.some(x=>x.role==='notice'),true,'host notices remain available inside completed process');
assert.equal(groupWorkMessages([user,{role:'notice',content:'正在重试'},intent],true)[1].kind,'msg','live notices remain visible');
