import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtemp, rmdir, unlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { desktopSources } from './helpers/desktop-commands.mjs';

function check(files) {
  const result = spawnSync(process.execPath, ['scripts/check-i18n-keys.mjs', '--all-locales', ...files], {
    encoding: 'utf8',
  });
  if (result.error) throw result.error;
  return result;
}

const files = await desktopSources();
const desktop = check(files);
assert.equal(desktop.status, 0, desktop.stdout + desktop.stderr);

const dir = await mkdtemp(join(tmpdir(), 'vivian-i18n-'));
const fixture = join(dir, 'calls.tsx');
try {
  await writeFile(fixture, `
    // t('ignored.comment')
    const example = "t('ignored.string')";
    t(dynamicKey);
    t('workbench.details');
    t('records.memoryTimeUnknown');
    t('realtime.steps', { count: 3 });
    t('realtime.steps');
    i18n.t('missing.explicit');
  `);
  const invalid = check([fixture]);
  assert.equal(invalid.status, 1, invalid.stdout + invalid.stderr);
  const missing = invalid.stdout.split(/\r?\n/).filter(line => line.startsWith('  x '));
  assert.equal(missing.length, 4, invalid.stdout);
  assert.match(missing[0], /:8: realtime\.steps \(en\)/);
  assert.equal(missing.filter(line => line.includes('missing.explicit')).length, 3);
} finally {
  await unlink(fixture);
  await rmdir(dir);
}

console.log(`Desktop translation keys in ${files.length} modules: ${desktop.stdout.trim().split('\n').at(-1)}`);
