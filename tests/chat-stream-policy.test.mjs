// Exercise the production chat-stream policy module in a zero-dependency mini-crate.
// The module is deliberately free of AppState/tauri/config imports, so a #[path]
// include is enough — no stubs, no full-crate build, no 16GB OOM risk.
import { mkdir, writeFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import path from 'node:path';

const root = process.cwd();
const dir = path.join(root, 'tmp', 'chat-stream-policy-tests');
const production = path
  .join(root, 'src-tauri', 'src', 'commands', 'chat_stream_policy.rs')
  .replaceAll('\\', '/');

await mkdir(path.join(dir, 'src'), { recursive: true });
await writeFile(
  path.join(dir, 'Cargo.toml'),
  `[package]
name="vivian-chat-stream-policy-tests"
version="0.1.0"
edition="2021"
`,
);
await writeFile(
  path.join(dir, 'src', 'lib.rs'),
  `#![allow(dead_code)]\n#[path="${production}"] pub mod chat_stream_policy;\n`,
);

// New crate: keep the default profile. CARGO_PROFILE_DEV_DEBUG=0 is for existing
// harnesses with warm debug=2 artifacts; on a fresh crate it breaks std/proc-macro
// metadata (see the verified workflow note).
const result = spawnSync(
  'cargo',
  [
    'test',
    ...(process.env.VIVIAN_TEST_OFFLINE === '0' ? [] : ['--offline']),
    '--manifest-path',
    path.join(dir, 'Cargo.toml'),
    '-j',
    '2',
  ],
  {
    stdio: 'inherit',
    env: { ...process.env, CARGO_INCREMENTAL: '0', CARGO_BUILD_JOBS: '2' },
  },
);
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
