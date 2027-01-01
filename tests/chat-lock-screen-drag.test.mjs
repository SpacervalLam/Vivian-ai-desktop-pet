// @test-environment live-desktop
import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { readFile } from 'node:fs/promises';
import { chromium } from 'playwright-core';

// 1. Verify Rust backend registration and Windows primary-button guard
const [windowRs, libRs] = await Promise.all([
  readFile('src-tauri/src/commands/window.rs', 'utf8'),
  readFile('src-tauri/src/lib.rs', 'utf8'),
]);
assert.match(
  windowRs,
  /pub async fn drag_window_until_release[\s\S]*?is_primary_mouse_button_down\(\)[\s\S]*?window\.start_dragging\(\)/,
  'Rust drag_window_until_release checks primary button state before calling start_dragging',
);
assert.match(
  windowRs,
  /SM_SWAPBUTTON/,
  'Rust primary mouse button check accounts for swapped left/right mouse buttons',
);
assert.match(
  libRs,
  /commands::window::drag_window_until_release,/,
  'drag_window_until_release is registered in Tauri invoke_handler',
);

// 2. Render real ChatWindow in Playwright and verify lock-screen long-press drag & isolation
const built = await build({
  stdin: {
    contents: `
      import React from 'react';
      import { createRoot } from 'react-dom/client';
      import ChatWindow from './src/components/ChatWindow';
      import './src/styles/global.css';
      import { registerCharacters } from './src/characters';
      registerCharacters([{ id: 'vivian', name: 'Vivian' }, { id: 'nana', name: 'Nana' }]);
      createRoot(document.getElementById('root')).render(<ChatWindow />);
    `,
    resolveDir: process.cwd(),
    loader: 'tsx',
  },
  bundle: true,
  write: false,
  outfile: 'chat-lock-drag-test.js',
  format: 'esm',
  jsx: 'automatic',
  external: ['/wallpapers/*', '/fonts/*'],
  plugins: [
    {
      name: 'lock-drag-native-fixture',
      setup(b) {
        b.onResolve({ filter: /^@tauri-apps\// }, (a) => ({ path: a.path, namespace: 'native' }));
        b.onLoad({ filter: /.*/, namespace: 'native' }, (a) => ({
          contents: `
            export const invoke = (...args) => window.nativeInvoke(...args);
            export const convertFileSrc = (p) => p;
            export const emit = async (name, payload) => window.nativeCalls.push({ command: 'emit', name, payload });
            export const emitTo = async (target, name, payload) => window.nativeCalls.push({ command: 'emitTo', target, name, payload });
            export const listen = async (name, callback) => {
              (window.nativeListeners[name] ??= new Set()).add(callback);
              return () => window.nativeListeners[name].delete(callback);
            };
            export const getCurrentWindow = () => ({
              label: 'chat',
              startDragging: async () => window.nativeCalls.push({ command: 'start_dragging' }),
              isVisible: async () => true,
              onDragDropEvent: async () => () => {},
              onFocusChanged: async () => () => {},
              setFocus: async () => {},
              hide: async () => {},
            });
            export class WebviewWindow { static getByLabel = async () => null; }
            export const open = async (options) => ${
              a.path === '@tauri-apps/plugin-shell'
                ? "window.nativeInvoke('plugin:shell|open', { path: options })"
                : "window.nativeInvoke('open_file_dialog', options)"
            };
          `,
        }));
      },
    },
  ],
});

const js = built.outputFiles.find((f) => f.path.endsWith('.js')).text;
const css = built.outputFiles.find((f) => f.path.endsWith('.css')).text;
const browser = await chromium.launch({ channel: 'chrome', headless: true });

try {
  const page = await browser.newPage({ viewport: { width: 650, height: 920 } });
  await page.clock.install();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));

  await page.route('https://lock-drag.test/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === '/') {
      return route.fulfill({
        contentType: 'text/html',
        body: `<!doctype html><meta charset="utf-8"><style>${css}#root{width:390px;height:846px;margin:30px auto}body{background:#ddd}</style><div id="root"></div><script>
          localStorage.setItem('vivian_chat_last_seen', JSON.stringify({ vivian: 1 }));
          localStorage.setItem('i18nextLng', 'zh-CN');
          window.nativeCalls = [];
          window.nativeListeners = {};
          window.nativeDragMode = 'fallback';
          window.pendingNativeDragResolve = null;
          window.dispatchNative = (name, payload) => {
            for (const cb of window.nativeListeners[name] ?? []) cb({ payload });
          };
          window.nativeInvoke = async (command, args) => {
            window.nativeCalls.push({ command, args });
            if (command === 'drag_window_until_release') {
              if (window.nativeDragMode === 'deferred') {
                return new Promise((resolve) => { window.pendingNativeDragResolve = resolve; });
              }
              if (window.nativeDragMode === 'aborted') {
                return 'aborted';
              }
              return [];
            }
            if (command === 'companion_desktop_context') {
              return {
                shortcuts: [{ id: 'web', name: 'GitHub', kind: 'website', target: 'https://github.com', group: '工作' }],
                city: '西安市长安区',
                weather: null,
              };
            }
            if (command === 'list_characters') return { active_id: 'vivian', characters: [{ id: 'vivian', name: 'Vivian', online: true }] };
            if (command === 'list_chat_partners') return { characters: [] };
            if (command === 'get_latest_previews') {
              return {
                previews: [{ id: 'p1', character_id: 'vivian', character_name: 'Vivian', role: 'assistant', content: '等你来聊天。', timestamp: Date.now(), metadata: { channel: 'wechat' } }],
                unread: { vivian: 1 },
              };
            }
            if (command === 'get_chat_history') {
              return [{ id: 'h1', role: 'assistant', content: '你好呀。', timestamp: Date.now() - 10000, metadata: { channel: 'wechat' } }];
            }
            if (command === 'get_config') return args?.key === 'base.theme' ? 'light' : null;
            if (command === 'companion_now_playing') return { music: null };
            if (command === 'companion_status') return { quiet_reason: 'focus' };
            if (command === 'get_system_mute') return false;
            if (command === 'list_gallery_images') return [];
            if (command === 'get_recognition_status') return false;
            if (command === 'get_avatar_url') return '/icons/vivian.webp';
            return [];
          };
        </script><script type="module">${js}</script>`,
      });
    }
    try {
      return await route.fulfill({
        contentType: url.pathname.endsWith('.svg') ? 'image/svg+xml' : 'image/webp',
        body: await readFile('public' + url.pathname),
      });
    } catch {
      return route.fulfill({ status: 404, body: '' });
    }
  });

  const dragCallsCount = () => page.evaluate(() =>
    window.nativeCalls.filter((c) => c.command === 'drag_window_until_release' || c.command === 'start_dragging').length,
  );
  const resetNativeCalls = () => page.evaluate(() => { window.nativeCalls = []; });
  const relock = async () => {
    await page.mouse.move(0, 0);
    await page.clock.fastForward(30_000);
    await page.locator('.phone-home.is-asleep').waitFor();
    await page.mouse.move(320, 300);
    await page.locator('.phone-home.is-awake.is-lock-screen').waitFor();
  };

  await page.mouse.move(0, 0);
  await page.goto('https://lock-drag.test/');
  await page.locator('.phone-home').waitFor();
  await page.waitForFunction(() => window.nativeListeners['chatwindow:navigate']?.size);
  await page.mouse.move(320, 300);
  await page.locator('.phone-home.is-awake.is-lock-screen').waitFor();

  // Case 1: Single click on lock screen still unlocks immediately without triggering drag
  await resetNativeCalls();
  await page.locator('.phone-home-date').click();
  await page.locator('.phone-home.is-home-screen').waitFor();
  assert.equal(await dragCallsCount(), 0, 'single click unlocks without starting window drag');

  // Case 2: Unlocked home screen long-press MUST NOT trigger lock-screen window drag (enters edit mode instead)
  await resetNativeCalls();
  const clockBtn = await page.getByRole('button', { name: '时钟', exact: true }).boundingBox();
  await page.mouse.move(clockBtn.x + clockBtn.width / 2, clockBtn.y + clockBtn.height / 2);
  await page.mouse.down();
  await page.clock.fastForward(680);
  await page.mouse.up();
  await page.locator('.phone-home-layout.is-editing').waitFor();
  assert.equal(await dragCallsCount(), 0, 'long-press on unlocked home screen does not drag window');

  // Case 3: Inside LINE private chat, long-press MUST NOT trigger lock-screen window drag
  await page.evaluate(() => window.dispatchNative('chatwindow:navigate', { view: 'private', character_id: 'vivian' }));
  const draft = page.locator('.chat-phone-app textarea').last();
  await draft.waitFor();
  await draft.fill('草稿保持不变');
  await resetNativeCalls();
  const chatScroll = await page.locator('.is-chat-room > .vivian-scroll').boundingBox();
  await page.mouse.move(chatScroll.x + chatScroll.width / 2, chatScroll.y + 100);
  await page.mouse.down();
  await page.clock.fastForward(450);
  await page.mouse.up();
  assert.equal(await dragCallsCount(), 0, 'long-press inside LINE chat does not drag window');

  // Case 4: Auto-lock from private chat -> long-press anywhere on lock screen -> drags while held -> unlocks back to private chat on release
  await relock();
  await resetNativeCalls();
  const lockBox = await page.locator('.phone-home.is-lock-screen').boundingBox();
  await page.mouse.move(lockBox.x + lockBox.width / 2, lockBox.y + lockBox.height / 2);
  await page.mouse.down();
  await page.clock.fastForward(280);
  await page.locator('.chat-device-screen.is-lock-dragging').waitFor();
  assert.equal(
    await page.evaluate(() => window.nativeCalls.some((c) => c.command === 'drag_window_until_release')),
    true,
    'long-press on lock screen invokes drag_window_until_release',
  );
  assert.equal(
    await page.evaluate(() => window.nativeCalls.some((c) => c.command === 'start_dragging')),
    true,
    'fallback calls startDragging in browser test fixture',
  );
  assert.equal(await page.locator('.phone-home.is-lock-screen:visible').count(), 1, 'stays locked while mouse is still held down');
  await page.mouse.move(lockBox.x + lockBox.width / 2 + 24, lockBox.y + lockBox.height / 2 + 18);
  assert.equal(await page.locator('.phone-home.is-lock-screen:visible').count(), 1, 'stays locked during drag movement');
  await page.mouse.up();
  await page.locator('.phone-home.is-lock-screen').waitFor({ state: 'hidden' });
  assert.equal(await page.locator('.chat-device-screen.is-lock-dragging').count(), 0, 'dragging class clears on release');
  assert.equal(await draft.inputValue(), '草稿保持不变', 'releasing lock-screen drag restores previous chat view with draft');

  // Return to phone home then relock for lock-screen control & native release tests
  await page.getByRole('button', { name: '返回手机主屏' }).click();
  await page.locator('.phone-home.is-home-screen').waitFor();
  await relock();

  // Case 5: Long-press on lock screen flashlight button drags, suppresses flashlight toggle, and unlocks on release
  await resetNativeCalls();
  const flashBtn = await page.getByRole('button', { name: '打开闪光灯' }).boundingBox();
  await page.mouse.move(flashBtn.x + flashBtn.width / 2, flashBtn.y + flashBtn.height / 2);
  await page.mouse.down();
  await page.clock.fastForward(280);
  await page.locator('.chat-device-screen.is-lock-dragging').waitFor();
  await page.mouse.up();
  await page.locator('.phone-home.is-home-screen').waitFor();
  assert.equal(
    await page.evaluate(() => window.nativeCalls.some((c) => c.command === 'set_system_flashlight')),
    false,
    'long-press drag on flashlight button does not toggle flashlight on release',
  );

  // Case 6: Long-press on lock screen notification card drags, suppresses opening chat, and unlocks to phone home on release
  await relock();
  await page.evaluate(() => {
    window.dispatchNative('chat:assistant_message', {
      character_id: 'vivian',
      channel: 'wechat',
      content: '有一条新的锁屏通知。',
    });
  });
  await page.getByRole('button', { name: '打开消息：Vivian' }).waitFor();
  await resetNativeCalls();
  const notifBtn = await page.getByRole('button', { name: '打开消息：Vivian' }).boundingBox();
  await page.mouse.move(notifBtn.x + notifBtn.width / 2, notifBtn.y + notifBtn.height / 2);
  await page.mouse.down();
  await page.clock.fastForward(280);
  await page.locator('.chat-device-screen.is-lock-dragging').waitFor();
  await page.mouse.up();
  await page.locator('.phone-home.is-home-screen').waitFor();
  assert.equal(await page.locator('.chat-phone-app:not([hidden])').count(), 0, 'long-press drag on notification unlocks without jumping into chat');

  // Case 7: Native Windows release path (WM_NCLBUTTONDOWN swallows DOM pointerup & may fire pointercancel on drag start)
  await relock();
  await resetNativeCalls();
  await page.evaluate(() => { window.nativeDragMode = 'deferred'; });
  await page.mouse.move(lockBox.x + lockBox.width / 2, lockBox.y + 180);
  await page.mouse.down();
  await page.clock.fastForward(280);
  await page.locator('.chat-device-screen.is-lock-dragging').waitFor();
  // Simulate ReleaseCapture firing pointercancel when OS modal drag loop takes over
  await page.evaluate(() => {
    window.dispatchEvent(new PointerEvent('pointercancel', { pointerId: 1, bubbles: true }));
  });
  assert.equal(await page.locator('.chat-device-screen.is-lock-dragging').count(), 1, 'pointercancel during native drag does not cancel drag prematurely');
  assert.equal(await page.locator('.phone-home.is-lock-screen:visible').count(), 1, 'stays locked until native release resolves');
  // Simulate physical mouse release on Windows WITHOUT DOM pointerup
  await page.evaluate(() => { window.pendingNativeDragResolve('released'); });
  await page.locator('.phone-home.is-home-screen').waitFor();
  assert.equal(await page.locator('.chat-device-screen.is-lock-dragging').count(), 0, 'native release clears dragging state and unlocks');
  // Release mouse in Playwright state (now on unlocked home screen) & verify next real click on unlocked UI is NOT swallowed
  await page.mouse.up();
  await page.getByRole('button', { name: '时钟', exact: true }).click();
  await page.locator('.phone-clock-page').waitFor();
  await page.getByRole('button', { name: '返回主屏', exact: true }).click();
  await page.locator('.phone-clock-page').waitFor({ state: 'detached' });

  // Case 8: Native aborted path (button already released before native drag starts) cleans up without fallback drag or unlock
  await relock();
  await resetNativeCalls();
  await page.evaluate(() => { window.nativeDragMode = 'aborted'; });
  await page.mouse.move(lockBox.x + lockBox.width / 2, lockBox.y + 180);
  await page.mouse.down();
  await page.clock.fastForward(280);
  await page.waitForFunction(() => !document.querySelector('.chat-device-screen.is-lock-dragging'));
  assert.equal(
    await page.evaluate(() => window.nativeCalls.some((c) => c.command === 'start_dragging')),
    false,
    'aborted native drag does not invoke fallback startDragging',
  );
  assert.equal(await page.locator('.phone-home.is-lock-screen:visible').count(), 1, 'aborted native drag stays locked');
  // Move outside before releasing so stray mouseup does not trigger click unlock
  await page.mouse.move(0, 0);
  await page.mouse.up();
  await page.evaluate(() => { window.nativeDragMode = 'fallback'; });

  // Case 9: Right-click hold on lock screen does NOT drag or unlock
  await page.mouse.move(lockBox.x + lockBox.width / 2, lockBox.y + 180);
  await resetNativeCalls();
  await page.mouse.down({ button: 'right' });
  await page.clock.fastForward(400);
  await page.mouse.up({ button: 'right' });
  assert.equal(await dragCallsCount(), 0, 'right-click hold does not trigger lock-screen drag');
  assert.equal(await page.locator('.phone-home.is-lock-screen:visible').count(), 1, 'right-click hold stays locked');

  // Case 10: System tray opened over lock screen MUST NOT allow lock-screen long-press drag
  await page.locator('.chat-status-tray-trigger').click();
  await page.locator('.phone-system-tray.is-open').waitFor();
  await resetNativeCalls();
  const trayBox = await page.locator('.phone-system-tray-sheet').boundingBox();
  await page.mouse.move(trayBox.x + trayBox.width / 2, trayBox.y + 20);
  await page.mouse.down();
  await page.clock.fastForward(400);
  await page.mouse.up();
  assert.equal(await dragCallsCount(), 0, 'long-press inside open system tray does not drag window');
  await page.getByRole('button', { name: '收起系统托盘', exact: true }).click();
  await page.locator('.phone-system-tray.is-open').waitFor({ state: 'detached' });

  // Case 11: Status bar left area on lock screen still drags immediately and stays locked
  await resetNativeCalls();
  await page.locator('.chat-phone-status > span').first().click();
  assert.equal(
    await page.evaluate(() => window.nativeCalls.some((c) => c.command === 'start_dragging')),
    true,
    'status bar drag still calls startDragging',
  );
  assert.equal(await page.locator('.phone-home.is-lock-screen:visible').count(), 1, 'status bar drag keeps lock screen locked');

  // Case 12: Short press (< 250ms) on flashlight button still toggles flashlight without dragging
  await resetNativeCalls();
  const flashBtn2 = await page.getByRole('button', { name: '打开闪光灯' }).boundingBox();
  await page.mouse.move(flashBtn2.x + flashBtn2.width / 2, flashBtn2.y + flashBtn2.height / 2);
  await page.mouse.down();
  await page.clock.fastForward(120);
  await page.mouse.up();
  await page.getByRole('button', { name: '关闭闪光灯' }).waitFor();
  assert.equal(await dragCallsCount(), 0, 'short press on flashlight toggles it without dragging');

  // Case 13: Long-press on bottom home indicator drags and unlocks on release
  await resetNativeCalls();
  const homeBar = await page.getByRole('button', { name: '返回手机主屏' }).boundingBox();
  await page.mouse.move(homeBar.x + homeBar.width / 2, homeBar.y + homeBar.height / 2);
  await page.mouse.down();
  await page.clock.fastForward(280);
  await page.locator('.chat-device-screen.is-lock-dragging').waitFor();
  assert.equal(await page.locator('.phone-home.is-lock-screen:visible').count(), 1, 'stays locked while holding home indicator');
  await page.mouse.up();
  await page.locator('.phone-home.is-home-screen').waitFor();

  assert.deepEqual(errors, [], 'no uncaught page errors');
  console.log('ChatWindow lock-screen long-press drag: all 13 scenarios passed.');
} finally {
  await browser.close();
}
