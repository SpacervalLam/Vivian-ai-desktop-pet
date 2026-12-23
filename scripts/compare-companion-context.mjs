import assert from 'node:assert/strict';
import { loadProductionRequests } from './production-prompt-requests.mjs';

// Compare the same isolated scenes without sending prompts to a provider.
// Match src/utils/token_estimate.rs for speech and count serialized tools once.
const estimate = text => Math.ceil(Buffer.byteLength(text, 'utf8') / 4);
const tokens = ({messages, tools = []}) => messages.reduce((n, m) =>
  n + 4 + estimate(m.content) + (m.tool_calls ? estimate(JSON.stringify(m.tool_calls)) : 0), 0)
  + tools.reduce((n, t) => n + estimate(JSON.stringify(t)), 0);
const key = row => JSON.stringify([row.character, row.language, row.scenario_id]);
const turns = row => row.request.messages.filter(m => m.role !== 'system');
const core = row => row.request.messages.find(m => m.role === 'system' &&
  m.content.includes('[CAPABILITY_BOUNDARY]'))?.content ?? '';

const [before, after] = process.argv.slice(2);
assert(before && after, 'Usage: node scripts/compare-companion-context.mjs BASELINE_DIR CANDIDATE_DIR');
const baseline = await loadProductionRequests(before);
const candidate = await loadProductionRequests(after);
const byKey = new Map(candidate.map(row => [key(row), row]));
assert.equal(byKey.size, candidate.length, 'Duplicate candidate');
assert.equal(new Set(baseline.map(key)).size, baseline.length, 'Duplicate baseline');
const pairs = baseline.map(a => {
  const b = byKey.get(key(a));
  assert(b, 'Missing scenario ' + key(a));
  assert.deepEqual(turns(b), turns(a), 'Dialogue changed ' + key(a));
  assert.equal(b.protocol, a.protocol, 'Protocol changed ' + key(a));
  const oldCore = core(a), newCore = core(b);
  for (const text of [oldCore, newCore]) {
    assert(text.toLowerCase().includes(a.character.toLowerCase()), 'Missing persona ' + key(a));
    for (const marker of ['[SAFETY_RULES', '[CAPABILITY_BOUNDARY]', '[SESSION_RULES]'])
      assert(text.includes(marker), 'Missing ' + marker + ' in ' + key(a));
  }
  const boundary = '[CAPABILITY_BOUNDARY]';
  assert.equal(oldCore.slice(oldCore.indexOf(boundary)), newCore.slice(newCore.indexOf(boundary)),
    'Capability or safety contract changed ' + key(a));
  const names = row => row.request.tools.map(t => t.function.name).sort();
  return { character:a.character, before:tokens(a.request), after:tokens(b.request),
    toolsChanged: JSON.stringify(names(a)) !== JSON.stringify(names(b)) };
});
for (const character of [...new Set(pairs.map(p => p.character)), 'all']) {
  const rows = pairs.filter(p => character === 'all' || p.character === character);
  const mean = k => rows.reduce((n,p) => n+p[k],0) / rows.length;
  console.log(JSON.stringify({character, requests:rows.length,
    meanEstimatedBefore:Math.round(mean('before')), meanEstimatedAfter:Math.round(mean('after')),
    reductionPercent:+((1-mean('after')/mean('before'))*100).toFixed(1),
    smaller:rows.filter(p => p.after < p.before).length, changedToolSets:rows.filter(p=>p.toolsChanged).length}));
}
