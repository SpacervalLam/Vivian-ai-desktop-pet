import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { discoverTests, selectedTests, groups, testRequirements } from '../scripts/test-groups.mjs';

const all = await discoverTests(process.cwd());
const standard = selectedTests(all, []);
const live = selectedTests(all, ['--live']);
const names = rows => rows.map(row => row.file).sort();
assert(standard.length && live.length);
assert.equal(new Set(names(all)).size, all.length);
assert.deepEqual(names([...standard, ...live]), names(all));
assert(live.every(row => row.live) && standard.every(row => !row.live));
const parts = groups.map(group => selectedTests(all, ['--' + group]));
assert(parts.every(rows => rows.length > 0));
assert.deepEqual(names(parts.flat()), names(standard));
assert.deepEqual(names(selectedTests(all, ['--frontend'])), names(standard.filter(row => !row.rust)));
assert(standard.some(row => row.packs && row.group === 'renderer'));
assert(standard.some(row => !row.packs && row.group === 'renderer'));
assert(standard.some(row => row.packs && row.group === 'native'));
assert.throws(() => selectedTests(all, ['--typo']), /Unknown test option/);
assert.equal(testRequirements("execFileSync(" + "'rustc', [])").group, 'native');

for (const flags of [[], ['--live'], ['--native'], ['--frontend'], ['--without-packs']]) {
  const output = execFileSync(process.execPath, ['scripts/run-tests.mjs', '--list', ...flags], { encoding: 'utf8' });
  const listed = output.trim().split(/\r?\n/).map(line => line.split('\t')[1]);
  const expected = selectedTests(all, flags).filter(row => !flags.includes('--without-packs') || !row.packs);
  assert.deepEqual(listed, names(expected));
}
console.log(`Test discovery: ${standard.length} default scripts partitioned, ${live.length} live scripts opt-in.`);
