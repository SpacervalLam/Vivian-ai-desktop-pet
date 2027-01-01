import assert from 'node:assert/strict';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';

if (process.platform !== 'win32') {
  console.log('Windows tao cursor-ignore focus regression requires Windows.');
  process.exit(0);
}

const root = process.cwd();
const vendor = resolve(root, 'src-tauri/vendor/tao');
const testDir = resolve(tmpdir(), `vivian-tao-cursor-focus-${process.pid}`);
const rustPath = p => p.replaceAll('\\', '/');

mkdirSync(testDir, { recursive: true });
try {
  writeFileSync(
    join(testDir, 'Cargo.toml'),
    `[package]
name = "tao-cursor-ignore-focus"
version = "0.0.0"
edition = "2021"

[workspace]

[[bin]]
name = "tao-cursor-ignore-focus"
path = "main.rs"

[dependencies]
tao = { path = "${rustPath(vendor)}" }
`,
  );

  writeFileSync(
    join(testDir, 'main.rs'),
    `use std::ffi::c_void;
use std::time::{Duration, Instant};
use tao::{
  dpi::LogicalSize,
  event::{Event, StartCause},
  event_loop::{ControlFlow, EventLoop},
  platform::{run_return::EventLoopExtRunReturn, windows::WindowExtWindows},
  window::WindowBuilder,
};

type HWND = *mut c_void;

#[link(name = "user32")]
extern "system" {
  fn GetForegroundWindow() -> HWND;
  fn IsWindowVisible(hwnd: HWND) -> i32;
}

fn main() {
  let mut event_loop = EventLoop::new();
  let pet = WindowBuilder::new()
    .with_title("pet-window")
    .with_inner_size(LogicalSize::new(120u32, 120u32))
    .with_decorations(false)
    .with_transparent(true)
    .with_always_on_top(true)
    .with_visible(false)
    .build(&event_loop)
    .expect("build pet");
  pet.set_ignore_cursor_events(true).expect("initial ignore");
  pet.set_visible(true);

  let editor = WindowBuilder::new()
    .with_title("editor-window")
    .with_inner_size(LogicalSize::new(240u32, 160u32))
    .with_visible(true)
    .build(&event_loop)
    .expect("build editor");
  editor.set_focus();

  let pet_hwnd = pet.hwnd() as HWND;
  let editor_hwnd = editor.hwnd() as HWND;
  let mut step = 0u32;
  let mut next_at = Instant::now() + Duration::from_millis(80);
  let mut stolen = false;
  let mut hidden = false;

  event_loop.run_return(|event, _, control_flow| {
    *control_flow = ControlFlow::WaitUntil(next_at);
    match event {
      Event::NewEvents(StartCause::Init | StartCause::ResumeTimeReached { .. }) => {
        if Instant::now() < next_at {
          return;
        }
        match step {
          0 => {
            editor.set_focus();
            step = 1;
            next_at = Instant::now() + Duration::from_millis(80);
          }
          1 => {
            let fg = unsafe { GetForegroundWindow() };
            if fg != editor_hwnd {
              editor.set_focus();
            }
            // Simulate Ctrl press -> pet becomes interactive
            pet.set_ignore_cursor_events(false).expect("ctrl down");
            step = 2;
            next_at = Instant::now() + Duration::from_millis(60);
          }
          2 => {
            let fg = unsafe { GetForegroundWindow() };
            if fg == pet_hwnd {
              stolen = true;
            }
            if unsafe { IsWindowVisible(pet_hwnd) } == 0 {
              hidden = true;
            }
            // Simulate Ctrl release -> pet returns to click-through
            pet.set_ignore_cursor_events(true).expect("ctrl up");
            step = 3;
            next_at = Instant::now() + Duration::from_millis(60);
          }
          _ => {
            let fg = unsafe { GetForegroundWindow() };
            if fg == pet_hwnd {
              stolen = true;
            }
            if unsafe { IsWindowVisible(pet_hwnd) } == 0 {
              hidden = true;
            }
            *control_flow = ControlFlow::Exit;
          }
        }
      }
      _ => {}
    }
  });

  assert!(!stolen, "toggling set_ignore_cursor_events on visible pet window must not steal focus");
  assert!(!hidden, "toggling set_ignore_cursor_events must keep pet window visible");
  println!("RESULT: ok");
}
`,
  );

  const result = spawnSync(
    'cargo',
    [
      'run',
      '--manifest-path',
      join(testDir, 'Cargo.toml'),
      '--offline',
      '--target-dir',
      resolve(root, 'tmp/tao-paint-reentry/target'),
      '-j',
      '2',
    ],
    { cwd: root, encoding: 'utf8' },
  );
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
  assert.match(result.stdout, /RESULT: ok/);
  console.log('Tao set_ignore_cursor_events preserves foreground focus and visibility.');
} finally {
  rmSync(testDir, { recursive: true, force: true });
}
