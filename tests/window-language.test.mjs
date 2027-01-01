import assert from 'node:assert/strict';
import { build } from 'esbuild';

const bundle = await build({
  stdin: {
    contents: `
      export { synchronizeWindowLanguage } from './src/utils/windowLanguage';
      export { createLanguagePreference } from './src/components/settings/languagePreference';
    `,
    resolveDir: process.cwd(),
  }, bundle: true, write: false, platform: 'node', format: 'esm',
  plugins: [{ name: 'window-language-fixtures', setup(builder) {
    builder.onResolve({ filter: /^@tauri-apps\/api\// }, args => ({ path: args.path, namespace: 'fixture' }));
    builder.onLoad({ filter: /.*/, namespace: 'fixture' }, ({ path }) => ({ contents: path.endsWith('/core')
      ? 'export const invoke=(...args)=>globalThis.__languageFixture.invoke(...args);'
      : `export const listen=(...args)=>globalThis.__languageFixture.listen(...args);
         export const emit=(...args)=>globalThis.__languageFixture.emit(...args);` }));
  } }],
});
const { synchronizeWindowLanguage, createLanguagePreference } = await import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`);
const flush = () => new Promise(resolve => setImmediate(resolve));

try {
  let callback, resolveConfig, cleanups = 0;
  const applied = [];
  globalThis.__languageFixture = {
    async listen(name, handler) {
      assert.equal(name, 'config:language-changed');
      callback = handler;
      return () => cleanups++;
    },
    invoke(name, args) {
      assert.equal(name, 'get_config');
      assert.deepEqual(args, { key: 'base.language' });
      return new Promise(resolve => { resolveConfig = resolve; });
    },
  };
  const changeLanguage = async language => { applied.push(language); };
  const sync = synchronizeWindowLanguage(changeLanguage);
  await flush();
  resolveConfig('ja');
  await sync.ready;
  assert.deepEqual(applied, ['ja'], 'a new webview reads the saved language');
  callback({ payload: { language: 'en' } });
  callback({ payload: { language: 'zh-CN' } });
  assert.deepEqual(applied, ['ja', 'en', 'zh-CN'], 'the same webview follows language changes');
  sync.dispose();
  callback({ payload: { language: 'en' } });
  assert.equal(applied.length, 3, 'disposed windows ignore events');
  assert.equal(cleanups, 1);

  const racing = synchronizeWindowLanguage(changeLanguage);
  await flush();
  callback({ payload: { language: 'en' } });
  resolveConfig('ja');
  await racing.ready;
  assert.equal(applied.at(-1), 'en', 'a stale config response cannot overwrite a newer language event');
  racing.dispose();

  const closing = synchronizeWindowLanguage(changeLanguage);
  await flush();
  closing.dispose();
  resolveConfig('ja');
  await closing.ready;
  assert.equal(applied.at(-1), 'en', 'config reads cannot update an unmounted window');

  let resolveListen;
  globalThis.__languageFixture.listen = () => new Promise(resolve => { resolveListen = resolve; });
  const pending = synchronizeWindowLanguage(changeLanguage);
  pending.dispose();
  resolveListen(() => cleanups++);
  await pending.ready;
  assert.equal(cleanups, 4, 'a late subscription is immediately released');
  let finishRegistration;
  let staleReads = 0;
  globalThis.__languageFixture.listen = (_name, handler) => {
    callback = handler;
    return new Promise(resolve => { finishRegistration = resolve; });
  };
  globalThis.__languageFixture.invoke = async () => { staleReads++; return 'ja'; };
  const early = synchronizeWindowLanguage(changeLanguage);
  callback({ payload: { language: 'en' } });
  finishRegistration(() => cleanups++);
  await early.ready;
  assert.equal(applied.at(-1), 'en', 'an event during registration must beat the initial read');
  assert.equal(staleReads, 0);
  early.dispose();
  globalThis.__languageFixture.listen = async (_name, handler) => {
    callback = handler;
    return () => cleanups++;
  };
  const active = synchronizeWindowLanguage(changeLanguage, { readInitial: false });
  await active.ready;
  assert.equal(staleReads, 0, 'a window already initialized from storage does not reread an old setting');
  const preference = createLanguagePreference();
  let releaseSave;
  const delayed = new Promise(resolve => { releaseSave = resolve; });
  const writes = [], broadcasts = [];
  let draft, saved;
  globalThis.__languageFixture.invoke = async (command, args) => {
    if (command === 'set_config') {
      assert.equal(args.key, 'base.language');
      writes.push(args.value);
      draft = args.value;
    } else {
      assert.equal(command, 'save_config');
      const snapshot = draft;
      if (writes.length === 1) await delayed;
      saved = snapshot;
    }
  };
  globalThis.__languageFixture.emit = async (name, payload) => {
    assert.equal(name, 'config:language-changed');
    assert.equal(saved, payload.language, 'a broadcast follows a successful write');
    broadcasts.push(payload.language);
    callback({ payload });
  };
  const first = preference.save('ja');
  await flush();
  const second = preference.save('zh-CN');
  const third = preference.save('en');
  await flush();
  assert.deepEqual(writes, ['ja'], 'an earlier disk write is still pending');
  releaseSave();
  await preference.flush();
  await Promise.all([first, second, third]);
  assert.deepEqual(writes, ['ja', 'en'], 'superseded choices are skipped');
  assert.deepEqual(broadcasts, ['en']);
  assert.equal(applied.at(-1), 'en');
  assert.equal(saved, 'en');

  const invoke = globalThis.__languageFixture.invoke;
  globalThis.__languageFixture.invoke = async command => {
    if (command === 'save_config') throw new Error('disk full');
  };
  await assert.rejects(preference.save('ja'), /disk full/);
  assert.deepEqual(broadcasts, ['en'], 'a failed save produces no event');
  globalThis.__languageFixture.invoke = invoke;
  await preference.save('zh-CN');
  assert.equal(saved, 'zh-CN');
  assert.deepEqual(broadcasts, ['en', 'zh-CN'], 'a failed write does not block the next selection');
  active.dispose();
  console.log('Window language: subscriptions, delayed reads, serialized preference saves and recovery passed');
} finally {
  delete globalThis.__languageFixture;
}
