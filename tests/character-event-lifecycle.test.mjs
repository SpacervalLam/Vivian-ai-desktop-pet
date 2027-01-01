import assert from 'node:assert/strict';
import { build } from 'esbuild';
const bundle = await build({entryPoints:['src/utils/chatEvents.ts'], write:false, format:'esm'});
const { watchCharacterChanges, createChatEventScope } = await import('data:text/javascript;base64,' + Buffer.from(bundle.outputFiles[0].text).toString('base64'));
for (const late of [true, false]) {
  let resolve, handler, called = 0, stopped = 0;
  const dispose = watchCharacterChanges((name, fn) => {
    assert.equal(name, 'character:online_changed');
    handler = fn;
    return new Promise(done => { resolve = done; });
  }, () => { called++; });
  if (late) dispose();
  resolve(() => { stopped++; });
  await Promise.resolve();
  handler({ payload: {} });
  dispose();
  handler({ payload: {} });
  assert.equal(called, late ? 0 : 1);
  assert.equal(stopped, 1);
}

const registered = new Map();
const removed = [];
const failures = [];
const calls = [];
const warn = console.warn;
try {
  console.warn = (...args) => failures.push(String(args[0]));
  const scope = createChatEventScope((name, handler) => new Promise((resolve, reject) => {
    registered.set(name, { handler, finish: () => resolve(() => { removed.push(name); }), reject });
  }));
  for (const event of ['chat:start', 'chat:chunk', 'chat:done']) {
    scope.on(event, data => calls.push([event, data.stream_id]));
  }
  assert.equal(registered.size, 3, 'slow start must not delay other subscriptions');
  registered.get('chat:chunk').reject(new Error('unavailable'));
  registered.get('chat:done').finish();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(failures.length, 1);
  assert.match(failures[0], /chat:chunk/);
  registered.get('chat:done').handler({ payload: { stream_id: 'active' } });
  scope.dispose();
  registered.get('chat:start').handler({ payload: { stream_id: 'stale' } });
  registered.get('chat:start').finish();
  await Promise.resolve();
  scope.dispose();
  scope.on('chat:cancelled', () => assert.fail('disposed scope'));
  assert.equal(registered.size, 3);
  assert.deepEqual(removed.sort(), ['chat:done', 'chat:start']);
  assert.deepEqual(calls, [['chat:done', 'active']]);
} finally {
  console.warn = warn;
}
console.log('Chat listeners: independent registration, partial failure, disposal and late release passed.');
