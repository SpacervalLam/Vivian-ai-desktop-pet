// @test-requires assets
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

const root = await mkdtemp(path.join(tmpdir(), 'vivian-vec-setup-'));
try {
  const script = path.join(root, 'scripts', 'prepare-sqlite-vec.py');
  const target = path.join(root, 'src-tauri', 'vendor', 'sqlite-vec', 'vec0.dll');
  const archive = path.join(root, 'offline.tar.gz');
  await mkdir(path.dirname(script));
  await copyFile('scripts/prepare-sqlite-vec.py', script);
  function reject(args, reason) {
    const result = spawnSync('python', [script, ...args], { cwd: root, encoding: 'utf8' });
    assert.ifError(result.error);
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.match(result.stderr, reason);
    assert.doesNotMatch(result.stderr, /Traceback/);
  }
  reject(['--check'], /Missing .*prepare:sqlite-vec/);
  await writeFile(archive, 'incomplete archive');
  reject(['--archive', archive], /SHA-256 mismatch for .*archive/);
  await assert.rejects(readFile(target), { code: 'ENOENT' });

  await mkdir(path.dirname(target), { recursive: true });
  await writeFile(target, 'unrecognized local file');
  reject(['--check'], /SHA-256 mismatch .*vec0\.dll/);
  reject(['--archive', archive], /SHA-256 mismatch .*vec0\.dll/);
  assert.equal(await readFile(target, 'utf8'), 'unrecognized local file');
  assert.deepEqual(await readdir(path.dirname(target)), ['vec0.dll']);
} finally {
  await rm(root, { recursive: true, force: true });
}
console.log('Offline sqlite-vec checks reject missing or invalid inputs without replacing local files.');
