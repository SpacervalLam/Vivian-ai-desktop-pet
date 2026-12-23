// Exercise the production search-budget module (and the untouched doom-loop tracker)
// without a full-crate build: both modules only need serde_json.
import { copyFile, mkdir, writeFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const dir = path.join(root, 'tmp', 'search-budget-tests');
const src = name => path.join(root, 'src-tauri', 'src', name).replaceAll('\\', '/');

await mkdir(path.join(dir, 'src'), { recursive: true });
await copyFile(path.join(root, 'src-tauri', 'Cargo.lock'), path.join(dir, 'Cargo.lock'));
await writeFile(path.join(dir, 'Cargo.toml'), `[package]
name="vivian-search-budget-tests"
version="0.1.0"
edition="2021"
[dependencies]
serde_json="1"
`);
await writeFile(path.join(dir, 'src', 'lib.rs'), `#![allow(dead_code)]
#[path="${src('pipeline/doom_loop.rs')}"] pub mod doom_loop;
#[path="${src('pipeline/search_budget.rs')}"] pub mod search_budget;
`);

const result = spawnSync(
  'cargo',
  ['test', '--offline', '--manifest-path', path.join(dir, 'Cargo.toml'), '-j', '2'],
  {
    cwd: root,
    stdio: 'inherit',
    // A fresh mini-crate must use the default dev profile (debug=2); forcing debug=0
    // here breaks proc-macro/dependency compilation on this machine.
    env: { ...process.env, CARGO_INCREMENTAL: '0', CARGO_BUILD_JOBS: '2' },
  },
);
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
