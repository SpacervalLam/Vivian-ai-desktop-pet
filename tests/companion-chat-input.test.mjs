import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { setImmediate } from 'node:timers/promises';
import ts from 'typescript';

const source = await readFile(new URL('../src/hooks/useCompanionChatInput.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
});
const window = new EventTarget();
const document = new EventTarget();
const calls = [];
let cleanup;
let focused = true;
let renew;
document.hidden = false;
document.hasFocus = () => focused;
window.setInterval = callback => { renew = callback; return 1; };
window.clearInterval = () => { renew = undefined; };
const exports = {};
new Function('require', 'exports', 'window', 'document', outputText)(name => {
  if (name === 'react') return { useEffect: effect => { cleanup?.(); cleanup = effect(); } };
  assert.equal(name, '@tauri-apps/api/core');
  return { invoke: async (command, { active }) => {
    assert.equal(command, 'set_companion_chat_input');
    calls.push(active);
  } };
}, exports, window, document);

exports.useCompanionChatInput(true, false);
await setImmediate();
assert.deepEqual(calls, [true]);
renew();
await setImmediate();
assert.deepEqual(calls, [true, true], 'a long draft keeps its lease alive');

focused = false;
window.dispatchEvent(new Event('blur'));
await setImmediate();
assert.equal(calls.at(-1), false, 'switching away releases the draft lease');

exports.useCompanionChatInput(false, true);
await setImmediate();
assert.equal(calls.at(-1), true, 'recording stays protected even when the window is unfocused');
cleanup();
await setImmediate();
assert.equal(calls.at(-1), false, 'closing releases the lease');
assert.equal(renew, undefined);
