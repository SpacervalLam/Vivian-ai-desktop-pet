// npm run package:compatibility -- 12 rules.json [previous-full-envelope.json ...]
// Produces signed assets only. Release operators publish them together under
// the model-compatibility tag. Keep private keys out of source and build inputs.
import { spawnSync } from 'node:child_process';
import { createHash, createPublicKey, verify } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const [versionArg, input, ...previous] = process.argv.slice(2);
const version = Number(versionArg);
const format = 'vivian.model-compatibility.v1';
if (!Number.isInteger(version) || version < 1 || version > 0xffffffff || !input)
  throw new Error('Expected a positive integer version, a JSON rule array and optional signed base catalogs.');
const read = path => JSON.parse(readFileSync(path, 'utf8'));
const rules = read(input);
const fields = new Set(['id', 'protocol', 'vendor', 'model', 'modelPrefix', 'endpointHash', 'features']);
const vendors = new Set(['OpenAi', 'Anthropic', 'Deepseek', 'Glm', 'Kimi', 'Qwen', 'Doubao',
  'MiniMax', 'Mimo', 'Gemini', 'Wenxin', 'Spark', 'Unknown']);
const features = new Set(['chat', 'system', 'streaming', 'tools', 'streamingTools', 'parallelTools', 'vision',
  'structuredOutput', 'jsonMode', 'temperature', 'maxTokens', 'topP', 'presencePenalty', 'frequencyPenalty', 'reasoning',
  'streamOptions', 'additionalProperties', 'schemaDefault', 'schemaExamples', 'schemaTitle', 'schemaDialect']);
const token = v => typeof v === 'string' && /^[\w.:-]{1,96}$/.test(v);
const valid = r => r && token(r.id) && token(r.protocol) && Object.keys(r).every(k => fields.has(k))
  && (r.vendor === undefined || vendors.has(r.vendor))
  && (r.endpointHash === undefined || (typeof r.endpointHash === 'string' && /^[a-f0-9]{64}$/.test(r.endpointHash)))
  && !(r.model && r.modelPrefix)
  && [r.model, r.modelPrefix].every(v => v === undefined || (typeof v === 'string' && v.trim() && Buffer.byteLength(v) <= 192 && !/\p{Cc}/u.test(v)))
  && r.features && Object.keys(r.features).length && Object.entries(r.features).every(([feature, value]) =>
    features.has(feature) && ['supported', 'unsupported', 'unknown'].includes(value));
if (!Array.isArray(rules) || rules.length > 512 || !rules.every(valid) || new Set(rules.map(r => r.id)).size !== rules.length)
  throw new Error('Invalid compatibility rule array.');

const decode = encoded => Buffer.from(Buffer.from(encoded ?? '', 'base64').toString('utf8').split(/\r?\n/)[1] ?? '', 'base64');
const pub = decode(process.env.VIVIAN_UPDATE_PUBLIC_KEY);
if (pub.length !== 42) throw new Error('Configure VIVIAN_UPDATE_PUBLIC_KEY and the Tauri signing key.');
const key = createPublicKey({
  key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), pub.subarray(10)]),
  format: 'der', type: 'spki',
});
function checked({ manifest, signature }) {
  const sig = decode(signature);
  if (sig.length !== 74 || sig.subarray(0, 2).toString() !== 'ED' || !sig.subarray(2, 10).equals(pub.subarray(2, 10))
    || !verify(null, createHash('blake2b512').update(manifest).digest(), key, sig.subarray(10))) {
    throw new Error('Unexpected signing key or invalid signature.');
  }
  return JSON.parse(manifest);
}
const assets = new Map([['vivian-compatibility.json', { format, version, rules }]]);
for (const path of previous) {
  const base = checked(read(path));
  if (base.format !== format || base.baseVersion != null || !Number.isInteger(base.version) || !(base.version > 0 && base.version < version))
    throw new Error('Expected a signed older full catalog.');
  const prior = new Map(base.rules.map(rule => [rule.id, JSON.stringify(rule)]));
  const remove = [...prior.keys()].filter(id => !rules.some(rule => rule.id === id));
  const changed = rules.filter(rule => JSON.stringify(rule) !== prior.get(rule.id));
  // Order breaks specificity ties. Omit patches that would reorder rules.
  const applied = [...prior.keys()].filter(id => !remove.includes(id)).concat(changed.filter(r => !prior.has(r.id)).map(r => r.id));
  if (applied.every((id, i) => id === rules[i].id)) {
    assets.set('vivian-compatibility-from-' + base.version + '.json', {
      format, version, baseVersion: base.version, remove, rules: changed,
    });
  }
}
const cli = fileURLToPath(new URL('../node_modules/@tauri-apps/cli/tauri.js', import.meta.url));
const dir = mkdtempSync(join(tmpdir(), 'vivian-compat-sign-'));
const file = join(dir, 'manifest.json');
try {
  const output = join('release', 'model-compatibility', String(version));
  mkdirSync(output, { recursive: true });
  for (const [name, data] of assets) {
    const manifest = JSON.stringify(data);
    writeFileSync(file, manifest);
    const result = spawnSync(process.execPath, [cli, 'signer', 'sign', file], {
      env: { ...process.env, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ?? '' },
    });
    if (result.status !== 0) throw new Error('Could not sign the compatibility package.');
    const signature = readFileSync(file + '.sig', 'utf8').trim();
    rmSync(file + '.sig');
    checked({ manifest, signature });
    const envelope = JSON.stringify({ manifest, signature });
    if (Buffer.byteLength(envelope) > 256 * 1024) throw new Error('Package exceeds 256 KiB.');
    writeFileSync(join(output, name), envelope);
  }
  console.log('Signed compatibility assets in ' + output);
} finally {
  rmSync(file + '.sig', { force: true });
  rmSync(file, { force: true });
  rmdirSync(dir);
}
