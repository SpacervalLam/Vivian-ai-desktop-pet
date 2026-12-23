import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const root = mkdtempSync(join(tmpdir(), 'vivian-compat-test-'));
const cli = resolve('node_modules/@tauri-apps/cli/tauri.js');
const script = resolve('scripts/package-compatibility.mjs');
const env = { ...process.env };
for (const name of Object.keys(env)) if (/^TAURI_SIGNING_|^VIVIAN_UPDATE_/i.test(name)) delete env[name];
const run = (...args) => spawnSync(process.execPath, args, { cwd: root, encoding: 'utf8', env });
const file = (version, suffix = '') => join(root,'release','model-compatibility', String(version),'vivian-compatibility' + suffix + '.json');
const read = path => JSON.parse(readFileSync(path, 'utf8'));
try {
  const key = join(root, 'temporary');
  assert.equal(run(cli, 'signer', 'generate', '--ci', '-w', key).status, 0);
  env.VIVIAN_UPDATE_PUBLIC_KEY = readFileSync(key + '.pub', 'utf8').trim();
  env.TAURI_SIGNING_PRIVATE_KEY = readFileSync(key, 'utf8').trim();
  env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD = '';
  const rules = [{id:'legacy',protocol:'gemini',features:{temperature:'unsupported'}},
    {id:'retained',protocol:'gemini',model:'example',features:{tools:'supported'}}];
  const input = join(root, 'rules.json');
  writeFileSync(input, JSON.stringify(rules));
  const first = run(script, '1', input);
  assert.equal(first.status, 0, first.stderr);
  const next = rules.slice(1).concat([{id:'new',protocol:'gemini',features:{schemaTitle:'unsupported'}}]);
  writeFileSync(input, JSON.stringify(next));
  const second = run(script, '2', input, file(1));
  assert.equal(second.status, 0, second.stderr);
  const delta = read(file(2,'-from-1'));
  const patch = JSON.parse(delta.manifest);
  assert.deepEqual(patch.remove, ['legacy']);
  assert.deepEqual(patch.rules, [next[1]]);
  assert.deepEqual(JSON.parse(read(file(2)).manifest).rules,next);
  if (process.argv.includes('--emit-public-fixtures')) {
    console.log(JSON.stringify({ key: env.VIVIAN_UPDATE_PUBLIC_KEY, first: read(file(1)), delta, full: read(file(2)) }));
  }
  const corrupt = read(file(1));
  corrupt.manifest += ' ';
  writeFileSync(file(1), JSON.stringify(corrupt));
  assert.notEqual(run(script, '3', input, file(1)).status,0);
  for (const invalid of [
    {endpoint:'https://untrusted.invalid'}, {endpointHash:''}, {endpointHash:[]}, {vendor:'typo'},
    {model:'gemini',modelPrefix:'g'}, {features:{headers:'supported'}}, {features:{tools:'yes'}},
  ]) {
    writeFileSync(input, JSON.stringify([{...rules[0], ...invalid}]));
    assert.notEqual(run(script, '3', input).status,0);
  }
  console.log('Signed rule catalog, delta, tamper rejection and field restrictions passed.');
} finally {
  rmSync(root, { recursive: true, force: true });
}
