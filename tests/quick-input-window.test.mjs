import assert from 'node:assert/strict';
import { build } from 'esbuild';

globalThis.__quickInput = { state: null, effects: [], callbacks: {}, calls: [], cleanups: 0, foreground: false };
const previousDocument = globalThis.document;
const previousWindow = globalThis.window;
globalThis.document = { documentElement: { dataset: {} } };
const built = await build({
  stdin: { contents: "export { default as Window } from './src/components/QuickInputWindow.tsx'; export { focusQuickInput } from './src/components/quickInputFocus.ts';", resolveDir: process.cwd(), loader: 'tsx' },
  bundle: true, write: false, format: 'esm', jsx: 'automatic',
  plugins: [{ name: 'window-fixture', setup(builder) {
    builder.onResolve({ filter: /^(react|react\/jsx-runtime|@tauri-apps\/api\/.*)$|\.\/InputDialog$/ }, args => ({ path: args.path, namespace: 'fixture' }));
    builder.onLoad({ filter: /.*/, namespace: 'fixture' }, ({ path }) => ({ contents:
      path === 'react' ? 'export const useState=()=>[globalThis.__quickInput.state,value=>globalThis.__quickInput.state=value],useCallback=callback=>callback,useEffect=callback=>globalThis.__quickInput.effects.push(callback);' :
      path === 'react/jsx-runtime' ? 'export const jsx=(type,props,key)=>({type,props,key}),jsxs=jsx;' :
      path === './InputDialog' ? 'export default function InputDialog(){}' :
      path.endsWith('/webview') ? 'export const getCurrentWebview=()=>({setFocus:async()=>{globalThis.__quickInput.webFocused=true}});' :
      path.endsWith('/core') ? 'export const invoke=async name=>{globalThis.__quickInput.calls.push(name); if (name === "is_quick_input_foreground") return globalThis.__quickInput.foreground;};' :
      path.endsWith('/event') ? 'export const emit=async(name,payload)=>globalThis.__quickInput.calls.push({name,payload}),listen=async(name,callback)=>{globalThis.__quickInput.callbacks[name]=callback;return()=>globalThis.__quickInput.cleanups++};' :
      'export const getCurrentWindow=()=>({destroy:async()=>globalThis.__quickInput.calls.push("destroy"),onFocusChanged:async callback=>{globalThis.__quickInput.callbacks.focus=callback;return()=>globalThis.__quickInput.cleanups++}});'
    }));
  } }],
});
try {
  const { Window, focusQuickInput } = await import(`data:text/javascript;base64,${Buffer.from(built.outputFiles[0].text).toString('base64')}`);
  const fixture = globalThis.__quickInput;
  assert.equal(Window(), null);
  const cleanup = fixture.effects[0]();
  await new Promise(resolve => setImmediate(resolve));
  assert.ok(fixture.callbacks['quick_input:configure']);
  assert.ok(fixture.calls.includes('quick_input_ready'));
  const configure = config => fixture.callbacks['quick_input:configure']({ payload: config });
  const timers = new Map();
  let timerId = 0;
  globalThis.window = {
    setTimeout(fn) { timers.set(++timerId, fn); return timerId; },
    clearTimeout(id) { timers.delete(id); },
  };
  configure({ character_id: 'nana', broadcast: false, auto_voice: false });
  const publicInput = Window();
  assert.equal(publicInput.props.characterId, 'nana');
  assert.equal(publicInput.props.broadcast, true, 'former private shortcuts open the public composer');
  assert.equal(publicInput.props.onSend, undefined, 'the composer dispatches one backend-owned public turn');
  configure({ character_id: 'nana', broadcast: false, auto_voice: true });
  const voiceInput = Window();
  assert.equal(voiceInput.key, publicInput.key, 'long press upgrades without losing the draft');
  assert.equal(voiceInput.props.autoStartVoice, true);
  configure({ character_id: 'vivian', broadcast: true, auto_voice: false });
  assert.equal(Window().props.broadcast, true);
  assert.equal(Window().key, publicInput.key, 'switching former targets retains the same public draft');

  const flushTimers = async () => {
    const pending = Array.from(timers.values());
    timers.clear();
    for (const fn of pending) fn();
    await new Promise(resolve => setImmediate(resolve));
  };

  globalThis.document.hasFocus = () => fixture.webFocused;
  const events = new EventTarget();
  window.addEventListener = events.addEventListener.bind(events);
  window.removeEventListener = events.removeEventListener.bind(events);
  globalThis.requestAnimationFrame = window.setTimeout;
  globalThis.cancelAnimationFrame = window.clearTimeout;
  for (const [initial, foreground, cancel, expected] of [
    [true, true, false, true],
    [false, true, false, true],
    [false, false, false, false],
    [false, true, true, false],
  ]) {
    fixture.webFocused = initial;
    fixture.foreground = foreground;
    let caret = false;
    const dispose = focusQuickInput({ isConnected: true, focus() { caret = fixture.webFocused; } });
    const pending = flushTimers();
    if (cancel) dispose();
    await pending;
    assert.equal(caret, expected);
    dispose();
  }
  delete globalThis.requestAnimationFrame;
  delete globalThis.cancelAnimationFrame;
  fixture.foreground = false;
  configure({ character_id: 'vivian', broadcast: true, auto_voice: false });
  fixture.callbacks.focus({ payload: true });
  fixture.callbacks.focus({ payload: false });
  await flushTimers();
  assert.notEqual(fixture.state, null, 'initial activation failed, keep the composer available');

  // 1) Refocus while the previous foreground query is still pending.
  fixture.foreground = true;
  fixture.callbacks.focus({ payload: true });
  await flushTimers();
  fixture.foreground = false;
  fixture.callbacks.focus({ payload: false });
  const pendingBlur = flushTimers();
  fixture.callbacks.focus({ payload: true });
  fixture.foreground = true;
  await pendingBlur;
  await flushTimers();
  assert.notEqual(fixture.state, null, 'transient blur cancelled by focus(true) keeps input open');

  // 2) Spurious blur while OS foreground window is still the input window must NOT dismiss.
  fixture.foreground = true;
  fixture.callbacks.focus({ payload: false });
  await flushTimers();
  assert.notEqual(fixture.state, null, 'blur ignored when input window is still OS foreground');

  // 3) Genuine blur destroys the WebView so every reopen follows cold startup.
  fixture.foreground = false;
  fixture.callbacks.focus({ payload: false });
  await flushTimers();
  assert.equal(fixture.state, null);
  assert.equal(fixture.calls.at(-1), 'destroy');

  cleanup();
  assert.equal(fixture.cleanups, 3);
  console.log('Quick input readiness, unified public routing, voice upgrade, stable draft and blur cleanup passed.');
} finally {
  delete globalThis.__quickInput;
  if (previousDocument === undefined) delete globalThis.document;
  else globalThis.document = previousDocument;
  if (previousWindow === undefined) delete globalThis.window;
  else globalThis.window = previousWindow;
}
