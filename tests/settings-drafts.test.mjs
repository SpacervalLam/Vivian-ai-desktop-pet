import assert from 'node:assert/strict';
import test from 'node:test';
import { build } from 'esbuild';

const bundle = await build({
  stdin: { resolveDir: process.cwd(), contents: `
    export { TtsDrafts } from './src/components/settings/ttsDrafts';
    export { acknowledgeConfig, diffConfigEntries } from './src/components/settings/configDiff';
  ` },
  write: false, bundle: true, format: 'esm',
});
const { TtsDrafts, acknowledgeConfig, diffConfigEntries } = await import(
  'data:text/javascript;base64,' + Buffer.from(bundle.outputFiles[0].text).toString('base64')
);

const residents = (...ids) => ({
  characters: ids.map(id => ({ id, name: id, online: true })),
  configs: new Map(ids.map(id => [id, { engine: 'edgetts', voice: id }])),
});
const read = (...ids) => async () => residents(...ids);
const change = voice => prev => ({ ...prev, voice });
const voice = (store, id) => store.snapshot().drafts.get(id)?.config.voice;

test('late lists and file pickers cannot cross selections, including A → B → A', async () => {
  const store = new TtsDrafts();
  let resolve;
  const old = store.refresh(() => new Promise(done => { resolve = done; }));
  await store.refresh(read('a', 'b'));
  const pick = store.editor();
  pick(change('draft-a'));
  store.select('b');
  pick(change('late'));
  store.editor()(change('draft-b'));
  store.select('a');
  pick(change('late-again'));
  resolve(residents('obsolete'));
  await old;
  assert.equal(store.snapshot().selected, 'a');
  assert.equal(voice(store, 'a'), 'draft-a');
  assert.equal(voice(store, 'b'), 'draft-b');
  await store.refresh(read('b', 'c'));
  assert.equal(store.snapshot().selected, 'b');
  assert.equal(voice(store, 'a'), undefined);
  assert.deepEqual(store.dirty().map(([id]) => id), ['b']);
  await store.refresh(read());
  assert.equal(store.snapshot().selected, null);
  assert.equal(store.dirty().length, 0);
});

test('failed drafts alone are retried, discarding also clears non-selected drafts', async () => {
  const store = new TtsDrafts();
  await store.refresh(read('a', 'b'));
  assert.deepEqual(store.dirty(), []);
  store.editor()(change('first'));
  store.select('b');
  store.editor()(change('second'));
  const calls = [];
  const failures = await store.save(async (id, config) => {
    calls.push([id, config.voice]);
    if (id === 'a') throw Error('write failed');
  });
  assert.equal(failures.length, 1);
  assert.match(failures[0], /a.*write failed/);
  await store.save(async (id, config) => calls.push([id, config.voice]));
  assert.deepEqual(calls, [['a', 'first'], ['b', 'second'], ['a', 'first']]);
  store.editor()(change('unsaved-b'));
  store.select('a');
  store.editor()(change('unsaved-a'));
  await store.refresh(read('a', 'b'), true);
  assert.equal(voice(store, 'a'), 'a');
  assert.equal(voice(store, 'b'), 'b');
  await store.save(() => calls.push('unexpected'));
  assert.equal(calls.length, 3);
});

test('acknowledging a write does not discard edits or revive a removed character', async () => {
  const store = new TtsDrafts();
  await store.refresh(read('a', 'b'));
  store.editor()(change('first'));
  store.select('b');
  store.editor()(change('second'));
  let done;
  const calls = [];
  const task = store.save(async id => {
    calls.push(id);
    await new Promise(resolve => { done = resolve; });
  });
  store.select('a');
  store.editor()(change('after'));
  await store.refresh(read('a'));
  await store.refresh(read('a', 'b'));
  done();
  await task;
  assert.deepEqual(calls, ['a']);
  assert.equal(voice(store, 'a'), 'after');
  assert.equal(voice(store, 'b'), 'b');
  assert.deepEqual(store.dirty().map(([id]) => id), ['a']);
  store.editor()(change('first'));
  assert.deepEqual(store.dirty(), []);
});

test('only successfully persisted keys become the new baseline', () => {
  const saved = { base: { language: 'en', volume: 8 }, provider_cache: { a: true } };
  const next = { base: { language: 'ja', volume: 6 }, provider_cache: { b: true } };
  const written = diffConfigEntries(saved, next).filter(e => e.key !== 'base.volume');
  const updated = acknowledgeConfig(saved, written);
  assert.equal(saved.base.language, 'en');
  assert.deepEqual(updated.provider_cache, { b: true });
  assert.deepEqual(diffConfigEntries(updated, next), [{ key: 'base.volume', value: 6 }]);
});
