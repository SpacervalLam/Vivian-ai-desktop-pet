import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { packageIds } from './character-assets.mjs';
import { groups } from './test-groups.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const flags = process.argv.slice(2);
const withPacks = flags.includes('--with-packs')
  || (!flags.includes('--without-packs') && packageIds().length > 0);
const rust = ['runtime-contracts', 'storage-contracts', 'companion-contracts', 'character-package-contracts',
  'tool-contracts', 'provider-contracts', 'speech-runtime'];
const tsc = ['node_modules/typescript/bin/tsc', '--noEmit'];
const checks = [
  ['TypeScript', process.execPath, ...tsc],
  ...(process.arch === 'x64' ? [['sqlite-vec', 'python', 'scripts/prepare-sqlite-vec.py', '--check']] : []),
  ['Application and test targets', 'cargo', 'check', '--locked', '--tests', '-j', '1', '--manifest-path', 'src-tauri/Cargo.toml'],
  ...rust.map(name => [name, 'cargo', 'test', '--locked', '-j', '1', '--manifest-path',
    `src-tauri/${name}/Cargo.toml`, '--', '--test-threads=1']),
  ...groups.map(group => [group, process.execPath, 'scripts/run-tests.mjs', `--${group}`,
    ...(withPacks ? [] : ['--without-packs'])]),
];
if (flags.includes('--with-packs')) checks.push(['Application unit tests', process.execPath, 'scripts/run-rust-tests.mjs']);
if (!withPacks) console.log('Excluding private character packages. Use npm run check:all to require them and run isolated application tests.');
const results = [];
for (const [name, program, ...args] of checks) {
  console.log(`\n[check] ${name}`);
  const start = Date.now();
  const result = await new Promise(resolve => {
    const child = spawn(program, args, { cwd: root, stdio: 'inherit' });
    child.once('error', error => resolve(error.message));
    child.once('exit', (code, signal) => resolve(code ?? signal ?? 'unknown exit'));
  });
  results.push({ name, result, seconds: Math.round((Date.now() - start) / 1000) });
}
console.log('\nCheck summary');
for (const { name, result, seconds } of results) {
  console.log(`${result === 0 ? 'PASS' : 'FAIL (' + result + ')'}  ${name}  ${seconds}s`);
}
process.exitCode = results.every(row => row.result === 0) ? 0 : 1;
