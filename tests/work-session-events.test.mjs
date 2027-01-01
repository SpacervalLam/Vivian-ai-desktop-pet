import assert from 'node:assert/strict';
import test from 'node:test';
import { workEvents, mountWorkEvents } from './helpers/work-session-events.mjs';

const { workSessionEvents, refreshCompletedTurn, updateSubagents } = workEvents;
const owner = { active: () => 'a', selection: () => 1, deleted: id => id === 'deleted' };

test('one failed registration does not skip subsequent events, late registrations are released once', async () => {
  const listeners = new Map();
  const errors = [];
  let late, removed = 0, called = 0;
  const events = workSessionEvents(async (name, cb) => {
    if (name === 'bad') throw Error('unavailable');
    listeners.set(name, cb);
    if (name === 'late') await new Promise(resolve => { late = resolve; });
    return () => { removed++; };
  }, owner, error => errors.push(error));
  for (const name of ['bad', 'late', 'ready']) events.active(name, () => called++);
  await Promise.resolve();
  listeners.get('ready')({ session_id: 'b' });
  listeners.get('ready')({ session_id: 'a' });
  events.dispose();
  listeners.get('late')({ session_id: 'a' });
  late();
  await new Promise(resolve => setImmediate(resolve));
  events.dispose();
  assert.equal(called, 1);
  assert.equal(errors.length, 1);
  assert.equal(removed, 2);
});

test('completed turn requires the same selection, row and generation across both awaits', async () => {
  for (const scenario of ['valid', 'deleted', 'reselected', 'wrong-row', 'disposed', 'new-turn']) {
    let approved = 0, event, selection = 1, deleted = false, work;
    const events = workSessionEvents(async (_, cb) => { event = cb; return () => {}; },
      { ...owner, selection: () => selection, deleted: () => deleted }, assert.fail);
    let resolve;
    events.active('coding:turn_done', (p, current) => {
      work = refreshCompletedTurn(p.session_id, current, async () => {}, async () =>
        new Promise(done => { resolve = done; }), () => { approved++; });
    });
    event({ session_id: 'a' });
    await Promise.resolve();
    if (scenario === 'deleted') deleted = true;
    if (scenario === 'reselected') selection++;
    if (scenario === 'disposed') events.dispose();
    if (scenario === 'new-turn') {
      events.active('coding:thinking', () => {});
      event({ session_id: 'a' });
    }
    resolve([{ session_id: scenario === 'wrong-row' ? 'b' : 'a' }]);
    await work;
    assert.equal(approved, Number(scenario === 'valid'), scenario);
    events.dispose();
  }
});

test('concurrent subagents at the same depth and in different sessions finish independently', () => {
  const start = { phase: 'started', session_id: 'a', run_id: 'x', depth: 2, task: 'first' };
  let state = updateSubagents(new Map(), start);
  state = updateSubagents(state, { ...start, run_id: 'y' });
  state = updateSubagents(state, { ...start, session_id: 'b' });
  assert.equal(state.size, 3);
  const old = state;
  state = updateSubagents(state, { ...start, phase: 'finished' });
  state = updateSubagents(state, { session_id: 'a', run_id: 'y', phase: 'interrupted' });
  assert.equal(old.size, 3);
  assert.deepEqual([...state.values()].map(run => run.sessionId), ['b']);
  assert.equal(updateSubagents(state, { ...start, phase: 'finished' }), state);
});

test('a captured session ID survives deferred React updates and deleted sessions stay gone', async () => {
  const deletedSessionIds = { current: new Set(['deleted']) };
  const activeIdRef = { current: 'a' };
  const pending = [];
  const mounted = await mountWorkEvents('a', {
    activeIdRef, deletedSessionIds, dismissedSuggestionsRef: { current: new Map() },
    setNextStepSuggestions: () => {}, setRunning: () => {}, syncWorkView: async () => {},
    setSessions: update => pending.push(update), setPermission: () => {},
  });
  mounted.handlers.get('coding:permission_changed')({ session_id: 'deleted', permission: 'full' });
  mounted.handlers.get('coding:user_message')({ session_id: 'a', command_state: { goal: 'A' } });
  activeIdRef.current = 'b';
  assert.equal(pending.length, 1);
  assert.deepEqual(pending[0]([{ session_id: 'a' }, { session_id: 'b' }]).map(row => row.goal), ['A', undefined]);
  mounted.dispose();
});

test('incomplete or malformed events cannot corrupt the selected conversation', async () => {
  const mounted = await mountWorkEvents('a', {});
  for (const name of ['chunk', 'thinking_chunk', 'turn_tokens', 'notice', 'work_text', 'tool_result', 'error', 'permission_changed']) {
    for (const payload of [null, 7, {}, { session_id: 'a', content: 3, message: false, output_tokens: '15' }]) {
      mounted.handlers.get('coding:' + name)(payload);
    }
  }
  mounted.dispose();
});
