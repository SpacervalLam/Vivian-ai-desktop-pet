import { discoverTests, selectedTests } from './test-groups.mjs';
import { packageIds } from './character-assets.mjs';
import { spawn } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const flags = process.argv.slice(2);
const selected = selectedTests(await discoverTests(root), flags);
if (!selected.length) throw new Error(`No tests match ${JSON.stringify(flags)}`);
const listing = flags.includes('--list');
const files = [];
const missing = [];
const withoutPacks = flags.includes('--without-packs');
const havePacks = !withoutPacks && !listing && packageIds().length > 0;
for (const { file, group, packs, rust } of selected) {
  if (packs && withoutPacks) {
    if (!listing) console.log(`[excluded: --without-packs] ${file}`);
  } else if (listing) {
    console.log(`${group}${packs ? ' +character-packs' : ''}\t${file}`);
  } else if (packs && !havePacks) {
    missing.push(file);
    console.error(`[missing character-packs/*/character.json] ${file}`);
  } else {
    files.push({ file, rust });
  }
}
// Let Node drain stdout, including when --list is used through a pipe on Windows.
if (!listing) {
  const failures = [];
  // Fixture crates are created in temporary directories. Reuse their compiled
  // dependencies, keep them separate from the app, and respect explicit overrides.
  const rustEnv = {
    ...process.env,
    CARGO_TARGET_DIR: process.env.CARGO_TARGET_DIR || path.join(root, 'tmp', 'native-test-target'),
    CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS || '1',
    CARGO_PROFILE_DEV_DEBUG: process.env.CARGO_PROFILE_DEV_DEBUG ?? '0',
    CARGO_PROFILE_TEST_DEBUG: process.env.CARGO_PROFILE_TEST_DEBUG ?? '0',
    CARGO_INCREMENTAL: process.env.CARGO_INCREMENTAL ?? '0',
  };
  for (const { file, rust } of files) {
    console.log(`\n[test] ${file}`);
    const status = await new Promise(resolve => {
      const child = spawn(process.execPath, [file], {
        cwd: root, stdio: 'inherit', env: rust ? rustEnv : process.env,
      });
      const timer = setTimeout(() => {
        console.error(`[timeout] ${file}`);
        child.kill();
      }, 10 * 60_000);
      child.once('error', error => { clearTimeout(timer); resolve(String(error)); });
      child.once('exit', (code, signal) => { clearTimeout(timer); resolve(code ?? signal); });
    });
    if (status !== 0) failures.push({ file, status });
  }
  console.log(`\n${files.length - failures.length}/${files.length} test scripts passed.`);
  for (const failure of failures) console.error(`${failure.file}: ${failure.status}`);
  if (missing.length) console.error(`${missing.length} scripts require local packages in character-packs/.`);
  if (withoutPacks) console.log(`${selected.length - files.length} scripts excluded by --without-packs.`);
  process.exitCode = failures.length || missing.length ? 1 : 0;
}
