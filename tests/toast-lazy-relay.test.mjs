import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { transform } from 'esbuild';
import vm from 'node:vm';

// The relay must cover events emitted directly from Rust: those never go through
// showToast(), which is the only path that previously buffered an unready window.
const source = (await readFile('src/App.tsx', 'utf8')).replace(/\r\n/g, '\n');
assert.ok(!source.includes('监听器注册完成后再创建窗口'), 'toast window must not be created at mount');

const marker = "}>('toast:show', (e) => {";
const start = source.indexOf(marker);
assert.ok(start >= 0, 'toast relay handler boundary');
const bodyStart = start + marker.length;
const end = source.indexOf('\n      }));', bodyStart);
assert.ok(end > bodyStart, 'toast relay handler end');
const code = (await transform(
  `handler = (e) => {${source.slice(bodyStart, end)}\n};`,
  { loader: 'ts' },
)).code;

const pending = [];
let ensureCalls = 0;
const context = {
  toastReadyRef: { current: false },
  pendingToastRef: { current: pending },
  getCharacterId: () => 'vivian',
  ensureToastWindow: () => { ensureCalls += 1; },
};
vm.createContext(context);
vm.runInContext(code, context);

// Ready window: the toast window itself handles the event; no duplicate buffering.
context.toastReadyRef.current = true;
context.handler({ payload: { message: 'ready', character_id: 'vivian' } });
assert.equal(pending.length, 0);
assert.equal(ensureCalls, 0);

// Not ready, but owned by another character: each role window only owns its own.
context.toastReadyRef.current = false;
context.handler({ payload: { message: 'other', character_id: 'nana' } });
assert.equal(pending.length, 0);
assert.equal(ensureCalls, 0);

// Unowned events keep the pre-existing best-effort behavior (no window built here).
context.handler({ payload: { message: 'global' } });
assert.equal(pending.length, 0);
assert.equal(ensureCalls, 0);

// Owned event while unready: buffer with owner preserved and create exactly one window.
context.handler({
  payload: {
    message: '后端错误',
    type: 'error',
    duration: 8000,
    key: 42,
    character_id: 'vivian',
  },
});
assert.equal(pending.length, 1);
// vm realm objects have a different prototype: compare the payload shape, not identity.
assert.equal(JSON.stringify(pending[0], Object.keys(pending[0])), JSON.stringify({
  message: '后端错误', type: 'error', duration: 8000, key: 42,
  action: undefined, owner: 'vivian',
}));
assert.equal(ensureCalls, 1, 'one buffered toast triggers one lazy window creation');

console.log('Toast relay: lazy window creation preserves Rust-originated toasts.');
