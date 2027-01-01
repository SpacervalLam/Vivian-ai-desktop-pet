import assert from 'node:assert/strict';
import { chmodSync, mkdtempSync, mkdirSync, writeFileSync, readFileSync, utimesSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { createHash, createPublicKey, verify } from 'node:crypto';

const root = mkdtempSync(join(tmpdir(), 'vivian-packaging-test-'));
const script = resolve('scripts/package-small.mjs');
const cli = resolve('node_modules/@tauri-apps/cli/tauri.js');
const fixtureEnv = { ...process.env };
const pathKey = Object.keys(fixtureEnv).find(key => key.toUpperCase() === 'PATH') ?? 'PATH';
for (const key of ['VIVIAN_UPDATE_PUBLIC_KEY', 'TAURI_SIGNING_PRIVATE_KEY', 'TAURI_SIGNING_PRIVATE_KEY_PATH', 'TAURI_SIGNING_PRIVATE_KEY_PASSWORD']) {
  delete fixtureEnv[key];
}
const put = (name, contents) => {
  const path = join(root, name);
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, contents);
  return path;
};
try {
  put('dist/index.html', 'current frontend');
  put('dist/assets/MemoryWindow-current.js', 'current room');
  put('dist/assets/MemoryWindow-current.css', 'current styles');
  put('src-tauri/windows/apartment-installer.nsh', 'current installer hooks');
  put('src-tauri/windows/character-installer.nsh', 'current character hooks');
  put('src-tauri/windows/resource-packages.nsh', '!define FONTS_PACKAGE "fonts.zip"\n');
  put('release/characters/catalog.json', JSON.stringify([
    { id: 'alpha', name: 'Alpha', filename: 'alpha.zip' },
    { id: 'beta', name: 'Beta', filename: 'beta.zip' },
  ]));
  put('tmp/setup-character-packages.nsh', '!macro StarterPages\n!macroend\n');
  put('package.json', '{"version":"1.0.1"}');
  put('src-tauri/installer/target/release/vivian-installer.exe', 'fixture bootstrapper');
  const cargo = process.platform === 'win32'
    ? put('bin/cargo.cmd', '@exit /b 0\r\n')
    : put('bin/cargo', '#!/bin/sh\nexit 0\n');
  chmodSync(cargo, 0o755);
  put('release/resource-packs.json', '[]');
  put('src/optional-resources.json', '[]');
  const published = put('release/Vivian_1.0.1_x64-small-setup.exe', 'keep published installer');
  const setup = put('src-tauri/target/release/bundle/nsis/Vivian_1.0.1_x64-setup.exe', 'stale installer');
  const old = new Date(Date.now() - 60000);
  utimesSync(setup, old, old);
  put('src-tauri/target/release/vivian.exe', 'MemoryWindow-current.js MemoryWindow-current.css');
  let result = spawnSync(process.execPath, [script, '--collect-only'], { cwd: root, encoding: 'utf8', env: fixtureEnv });
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /Installer is older/);
  assert.equal(readFileSync(published, 'utf8'), 'keep published installer');

  put('src-tauri/target/release/vivian.exe', 'MemoryWindow-previous.js MemoryWindow-previous.css');
  result = spawnSync(process.execPath, [script, '--collect-only'], { cwd: root, encoding: 'utf8', env: fixtureEnv });
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /does not embed the current room assets/);
  assert.equal(readFileSync(published, 'utf8'), 'keep published installer');
  put('src-tauri/target/release/vivian.exe', 'MemoryWindow-current.js MemoryWindow-current.css');
  put('release/Vivian-3D-Apartment-1.1.0.zip', 'old apartment package');
  const future = new Date(Date.now() + 60000);
  utimesSync(setup, future, future);
  const packageEnv = { ...fixtureEnv, [pathKey]: dirname(cargo) + delimiter + process.env.PATH };
  result = spawnSync(process.execPath, [script, '--collect-only'], {
    cwd: root, encoding: 'utf8', env: packageEnv,
  });
  assert.equal(result.status, 0, result.stderr);
  const wrapped = readFileSync(published);
  assert.ok(wrapped.subarray(0, 20).equals(Buffer.from('fixture bootstrapper')));
  assert.equal(wrapped.subarray(-16).toString('ascii'), 'VIVIAN_SETUP_V1\0');
  const metaLength = Number(wrapped.readBigUInt64LE(wrapped.length - 24));
  const metadata = JSON.parse(wrapped.subarray(-32 - metaLength, -32).toString('utf8'));
  assert.equal(metadata.characters.find(character => character.id === 'beta').filename, 'beta.zip');
  const archive = spawnSync('python', ['-c', 'import json,sys; from zipfile import ZipFile; print(json.dumps(ZipFile(sys.argv[1]).namelist()))', join(root, 'release/Vivian_1.0.1_x64-setup.zip')], { encoding: 'utf8' });
  assert.equal(archive.status, 0, archive.stderr);
  assert.deepEqual(JSON.parse(archive.stdout), ['Vivian_1.0.1_x64-small-setup.exe', 'checksums.json', '安装说明.txt']);
  assert.deepEqual(JSON.parse(readFileSync(join(root, 'release/checksums.json'), 'utf8')).map(item => item.name), ['Vivian_1.0.1_x64-small-setup.exe']);
  const instructions = readFileSync(join(root, 'release/安装说明.txt'), 'utf8');
  assert.doesNotMatch(instructions, /3D 公寓|APARTMENT/);
  assert.ok(instructions.includes('.\\Vivian_1.0.1_x64-small-setup.exe /S /UPDATE /R'));

  const signingKey = join(root, 'test-update-key');
  const keys = spawnSync(process.execPath, [cli, 'signer', 'generate', '--ci', '-w', signingKey], { encoding: 'utf8' });
  assert.equal(keys.status, 0, 'Could not generate a temporary test signing key');
  const publicKey = readFileSync(`${signingKey}.pub`, 'utf8').trim();
  put('src-tauri/target/release/vivian.exe', `MemoryWindow-current.js MemoryWindow-current.css ${publicKey}`);
  const signingEnv = {
    ...packageEnv,
    VIVIAN_UPDATE_PUBLIC_KEY: publicKey,
    TAURI_SIGNING_PRIVATE_KEY: readFileSync(signingKey, 'utf8').trim(),
    TAURI_SIGNING_PRIVATE_KEY_PASSWORD: '',
  };
  result = spawnSync(process.execPath, [script, '--collect-only'], { cwd: root, encoding: 'utf8', env: signingEnv });
  assert.equal(result.status, 0, result.stderr);
  const updateDir = join(root, 'release/app-updates/v1.0.1');
  const update = readFileSync(join(updateDir, 'Vivian_1.0.1_x64-update.exe'));
  const signed = JSON.parse(readFileSync(join(updateDir, 'vivian-update.json'), 'utf8'));
  assert.deepEqual(update, readFileSync(setup), 'In-app updates use the raw NSIS payload');
  assert.deepEqual(JSON.parse(signed.manifest), {
    version: '1.0.1',
    windows_x64: { bytes: update.length, sha256: createHash('sha256').update(update).digest('hex') },
  });
  const minisignKey = Buffer.from(Buffer.from(publicKey, 'base64').toString('utf8').split(/\r?\n/)[1], 'base64');
  const minisignSignature = Buffer.from(Buffer.from(signed.signature, 'base64').toString('utf8').split(/\r?\n/)[1], 'base64');
  const key = createPublicKey({
    key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), minisignKey.subarray(10)]),
    format: 'der', type: 'spki',
  });
  assert.equal(minisignSignature.subarray(0, 2).toString('ascii'), 'ED');
  const digest = manifest => createHash('blake2b512').update(manifest).digest();
  assert.ok(verify(null, digest(signed.manifest), key, minisignSignature.subarray(10)));
  assert.ok(!verify(null, digest(signed.manifest.replace('1.0.1', '1.0.2')), key, minisignSignature.subarray(10)));

  console.log('Packaging: stale installers are rejected, and GitHub update assets use the signed manifest and raw NSIS payload.');
} finally {
  assert.equal(dirname(resolve(root)), resolve(tmpdir()));
  assert.ok(root.includes('vivian-packaging-test-'));
  rmSync(root, { recursive: true, force: true });
}
