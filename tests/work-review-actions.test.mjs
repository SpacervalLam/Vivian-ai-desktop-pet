import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

// Run the real Rust command logic in a small crate, without starting a desktop application.
const directory = await mkdtemp(path.join(tmpdir(), 'vivian-review-'));
const source = name => JSON.stringify(path.resolve('src-tauri/src', name + '.rs').replaceAll('\\', '/'));
try {
  await mkdir(path.join(directory, 'src'));
  const git = (await readFile('src-tauri/src/commands/git.rs', 'utf8')).replace(/^#\[tauri::command.*$/gm, '');
  await writeFile(path.join(directory, 'src/lib.rs'), `
#![allow(dead_code)]
mod commands { pub mod git {
${git}
} }
mod tools { pub mod types {
    pub fn is_path_within(path: &str, base: &str) -> bool { std::path::Path::new(path).starts_with(base) }
} }
mod utils {
    pub mod path {
        pub fn get_user_data_dir() -> std::path::PathBuf { panic!("tests never use application data") }
    }
    #[path = ${source('utils/git_changes')}] pub mod git_changes;
    #[path = ${source('utils/git_repository')}] pub mod git_repository;
}
#[path = ${source('commands/coding_agent/preview_file')}] mod preview_file;
#[path = ${source('brain/work_workspace')}] mod work_workspace;
`);
  await writeFile(path.join(directory, 'Cargo.toml'), `
[package]
name="workbench_review_checks"
version="0.1.0"
edition="2021"
[dependencies]
serde={version="1",features=["derive"]}
sha2="0.10"
tempfile="3"
tokio={version="1",features=["rt"]}
uuid={version="1",features=["v4"]}
chardetng="0.1"
encoding_rs="0.8"
`);
  // The repository service also defines a push/pull lifecycle suite. Keep the
  // default workbench run local to the three reviewed modules. The extended run
  // additionally spawns Git's transport helper against a temporary bare repo.
  const modules = process.argv.includes('--with-repository-commands')
    ? [] : ['utils::git_changes::', 'preview_file::', 'work_workspace::'];
  const result = spawnSync('cargo', ['test', '--lib', '--offline', '--quiet', '--manifest-path', path.join(directory, 'Cargo.toml'),
    '--target-dir', path.resolve('tmp/work-review-target'), '--', ...modules], {
    encoding: 'utf8', env: { ...process.env, CARGO_BUILD_JOBS: '2', GIT_TERMINAL_PROMPT: '0' },
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  console.log(result.stdout.trim());
} finally {
  await rm(directory, { recursive: true, force: true });
}
