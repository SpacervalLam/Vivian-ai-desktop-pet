import assert from 'node:assert/strict';
import { build } from 'esbuild';

const bundle = await build({
  entryPoints: ['src/utils/watchToolConfirmations.ts'], bundle: true, write: false,
  platform: 'node', format: 'esm',
});
const { watchToolConfirmations } = await import('data:text/javascript;base64,' + Buffer.from(bundle.outputFiles[0].contents).toString('base64'));
const flush = () => new Promise(resolve => setImmediate(resolve));
const request = { request_id: 1, char_id: 'vivian', tool: 'wallpaper_set' };

async function setup(ready, registered = Promise.resolve()) {
  const handlers = new Map(), sent = [], cleanups = [];
  const pendingConfirmRef = { current: [] }, completedConfirmRef = { current: new Set() };
  const toastReadyRef = { current: ready };
  let snapshot = [request], tick, release;
  const ensureToastWindow = () => ready ? Promise.resolve() : new Promise(resolve => { release = resolve; });
  cleanups.push(watchToolConfirmations({
    listen: async (name, fn) => {
      await registered;
      handlers.set(name, fn);
      return () => handlers.delete(name);
    },
    safeUnlisten: fn => fn?.(), getCharacterId: () => 'vivian',
    emit: async (name, payload) => sent.push({ name, payload }),
    invoke: async () => snapshot, ensureToastWindow, pendingConfirmRef, completedConfirmRef, toastReadyRef,
    timers: { setInterval(fn) { tick = fn; return 1; }, clearInterval() {} },
  }));
  await flush();
  return { handlers, sent, pendingConfirmRef, toastReadyRef,
    recover: async () => { tick(); await flush(); },
    finish: () => handlers.get('toast:confirm_done')({ payload: { request_id: 1 } }),
    release: async () => { toastReadyRef.current = true; release(); await flush(); },
    snapshot(value) { snapshot = value; },
    cleanup() { cleanups.forEach(fn => fn()); },
  };
}

const delivered = await setup(true);
assert.equal(delivered.sent.length, 1);
assert.deepEqual(delivered.pendingConfirmRef.current, [], 'delivered recovery must not remain queued for the next toast window');
delivered.finish();
await delivered.recover(); // Simulate an old registry snapshot arriving after confirmation.
assert.equal(delivered.sent.length, 1, 'completed request is not recovered again');
delivered.handlers.get('tool:confirmation_request')({ payload: request });
assert.equal(delivered.sent.length, 1, 'late live events cannot replay a completed request');
delivered.snapshot([{ ...request, request_id: 2 }]);
await delivered.recover();
assert.equal(delivered.sent.at(-1).payload.request_id, 2, 'a new invocation still requires its own confirmation');
delivered.cleanup();

const racing = await setup(false);
assert.equal(racing.pendingConfirmRef.current.length, 1);
racing.finish();
assert.equal(racing.pendingConfirmRef.current.length, 0, 'completion removes queued replay');
await racing.release();
assert.equal(racing.sent.length, 0, 'completion during window creation suppresses the captured snapshot');
racing.cleanup();
assert.equal(racing.handlers.size, 0, 'confirmation listeners are cleaned up');
let resume;
const late = await setup(true, new Promise(resolve => { resume = resolve; }));
late.cleanup();
resume();
await flush();
assert.equal(late.handlers.size, 0, 'unmount before registration leaves no listeners');
const drained = await setup(false);
drained.pendingConfirmRef.current = [];
await drained.release();
assert.equal(drained.sent.length, 0, 'toast:ready already delivered the queue');
drained.cleanup();
console.log('Tool confirmation recovery: delivered queues, completed IDs, late events and window creation race passed.');
