// @test-environment live-desktop
import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { readFile, mkdir } from 'node:fs/promises';
import path from 'node:path';
import { chromium } from 'playwright-core';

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
  outfile: 'smart-stack-tray-test.js',
  format: 'esm',
  jsx: 'automatic',
  external: ['/wallpapers/*', '/fonts/*'],
  plugins: [
    {
      name: 'phone-native-fixture',
      setup(b) {
        b.onResolve({ filter: /^@tauri-apps\// }, (a) => ({ path: a.path, namespace: 'native' }));
        b.onLoad({ filter: /.*/, namespace: 'native' }, (a) => ({
          contents: `
            export const invoke = (...args) => window.nativeInvoke(...args);
            export const convertFileSrc = (p) => p;
            export const emitTo = async (target, name, payload) => emit(name, payload);
            export const emit = async (name, payload) => {
              window.nativeCalls.push({ command: 'emit', name, payload });
              if (name === 'config:theme-changed') window.dispatchNative(name, payload);
            };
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
  const errors = [];
  if (process.env.PHONE_SMART_SCREENSHOTS) {
    await mkdir(process.env.PHONE_SMART_SCREENSHOTS, { recursive: true });
  }
  page.on('pageerror', (e) => errors.push(e.message));

  await page.route('https://phone-smart.test/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === '/') {
      return route.fulfill({
        contentType: 'text/html',
        body: `<!doctype html><meta charset="utf-8"><style>${css}#root{width:390px;height:846px;margin:30px auto}body{background:#d8dde8}</style><div id="root"></div><script>
          localStorage.setItem('vivian_chat_last_seen', JSON.stringify({ vivian: 1 }));
          localStorage.setItem('i18nextLng', 'zh-CN');
          window.nativeCalls = [];
          window.nativeListeners = {};
          window.apiAlerts = [];
          window.quietActive = false;
          window.ttsEnabled = true;
          window.themeSetting = 'light';
          window.volumeState = { level: 68, muted: false };
          window.todos = [
            { id: 't1', title: '核对 DeepSeek API 账单', completed: false, due_date: '今天 19:00' },
            { id: 't2', title: '给 Vivian 换新壁纸', completed: false, due_date: '明天' },
          ];
          window.scheduledTasks = [
            { id: 's1', task_type: 'reminder', status: 'pending', message: '晚间站会同步进度', scheduled_time: Math.floor(Date.now() / 1000) + 3600 },
          ];
          window.reminderNotices = [
            { id: 'n1', task_id: 's0', character_id: 'vivian', content: '记得喝杯温水休息一下', delivery_id: 'd1', scheduled_time: Math.floor(Date.now() / 1000) - 120, created_at: Math.floor(Date.now() / 1000) - 120, important: false },
          ];
          window.dispatchNative = (name, payload) => {
            for (const cb of window.nativeListeners[name] ?? []) cb({ payload });
          };
          window.nativeInvoke = async (command, args) => {
            window.nativeCalls.push({ command, args });
            if (command === 'companion_desktop_context') {
              return {
                shortcuts: [{ id: 'web', name: 'GitHub', kind: 'website', target: 'https://github.com', group: '工作' }],
                city: '上海市徐汇区',
                weather: {
                  temperature: 18,
                  feels_like: 17,
                  description: '晴朗',
                  humidity: 46,
                  wind_speed: 11,
                  weather_code: 0,
                  is_day: true,
                  sunrise_hour: 6.4,
                  sunset_hour: 17.8,
                  weather_source: 'Open-Meteo',
                  cached_at: Math.floor(Date.now() / 1000) - 300,
                  sources: [{ temp_max: 21, temp_min: 11, humidity_pct: 46 }],
                },
              };
            }
            if (command === 'list_api_quota_alerts') return window.apiAlerts;
            if (command === 'dismiss_api_quota_alert') {
              window.apiAlerts = window.apiAlerts.filter((item) => item.id !== args.id);
              window.dispatchNative('api:quota-alerts-changed', window.apiAlerts);
              return window.apiAlerts;
            }
            if (command === 'clear_api_quota_alerts') {
              window.apiAlerts = [];
              window.dispatchNative('api:quota-alerts-changed', []);
              return [];
            }
            if (command === 'pending_reminder_notices') return window.reminderNotices;
            if (command === 'acknowledge_reminder_notice') {
              window.reminderNotices = window.reminderNotices.filter((n) => n.id !== args.noticeId);
              return null;
            }
            if (command === 'list_scheduled_tasks') return { tasks: window.scheduledTasks, total: window.scheduledTasks.length };
            if (command === 'list_todos') return { items: window.todos, total: window.todos.length };
            if (command === 'add_todo_item') {
              const item = { id: 't-' + Date.now(), title: args.title, completed: false };
              window.todos = [item, ...window.todos];
              return { item };
            }
            if (command === 'complete_todo_item') {
              window.todos = window.todos.filter((item) => item.id !== args.id);
              return { item: { id: args.id, completed: true } };
            }
            if (command === 'companion_status') return { quiet_reason: window.quietActive ? 'do_not_disturb' : null, network_connected: true };
            if (command === 'companion_quiet_status') return { active: window.quietActive };
            if (command === 'set_companion_quiet') {
              window.quietActive = Boolean(args.enabled);
              window.dispatchNative('companion:quiet-changed', { active: window.quietActive });
              return { active: window.quietActive, changed: true };
            }
            if (command === 'get_tts_config') return { enabled: window.ttsEnabled };
            if (command === 'set_tts_enabled_all') {
              window.ttsEnabled = Boolean(args.enabled);
              return;
            }
            if (command === 'edge_menu_action') return {};
            if (command === 'get_system_mute') return window.volumeState.muted;
            if (command === 'get_system_volume') return window.volumeState;
            if (command === 'set_system_volume') {
              window.volumeState = { level: args.level, muted: args.level > 0 ? false : window.volumeState.muted };
              window.dispatchNative('system:volume-changed', window.volumeState);
              return window.volumeState;
            }
            if (command === 'set_system_mute') {
              window.volumeState = { ...window.volumeState, muted: Boolean(args.muted) };
              window.dispatchNative('system:volume-changed', window.volumeState);
              return window.volumeState;
            }
            if (command === 'set_config') {
              if (args.key === 'base.theme') window.themeSetting = args.value;
              return;
            }
            if (command === 'save_config') return;
            if (command === 'get_config') {
              if (args?.key === 'base.theme') return window.themeSetting;
              if (args?.key === 'window.smart_positioning_enabled') return true;
              if (args?.key === 'window.desktop_physics_enabled') return false;
              return null;
            }
            if (command === 'list_characters') return { active_id: 'vivian', characters: [{ id: 'vivian', name: 'Vivian', online: true }] };
            if (command === 'list_chat_partners') return { characters: [] };
            if (command === 'get_latest_previews') return { previews: [{ id: 'p1', character_id: 'vivian', character_name: 'Vivian', role: 'assistant', content: '晚上好呀，今天辛苦啦。', timestamp: Date.now(), metadata: { channel: 'wechat' } }], unread: { vivian: 1 } };
            if (command === 'get_chat_history') return [{ id: 'h1', role: 'assistant', content: '刚刚那段代码整理得很清楚呢。', timestamp: Date.now() - 40000, metadata: { channel: 'wechat' } }, { id: 'h2', role: 'user', content: '顺手把系统托盘也升级一下。', timestamp: Date.now() - 10000, metadata: { channel: 'wechat' } }];
            if (command === 'companion_now_playing') return { music: null };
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

  await page.goto('https://phone-smart.test/');
  await page.locator('.phone-home').waitFor();
  await page.mouse.move(320, 300);
  await page.locator('.phone-home.is-awake').waitFor();
  await page.locator('.phone-home-date').click();
  await page.locator('.phone-home.is-home-screen').waitFor();

  // 1. Smart Stack starts on Weather and preserves 2 widget buttons.
  const stack = page.locator('.phone-smart-stack');
  await stack.waitFor();
  assert.equal(await page.locator('.phone-home-widgets button').count(), 2, 'Smart Stack preserves 2 widget button slots');
  assert.equal(await stack.getAttribute('data-stack-face'), 'weather');
  assert.equal(await stack.getAttribute('aria-label'), '天气');
  if (process.env.PHONE_SMART_SCREENSHOTS) {
    await page.waitForTimeout(300);
    await page.locator('.chat-device').screenshot({ path: path.join(process.env.PHONE_SMART_SCREENSHOTS, 'smart-stack-weather.png') });
  }

  // 2. Hover + scroll wheel down switches Weather -> Reminders cleanly.
  const stackBox = await stack.boundingBox();
  await page.mouse.move(stackBox.x + stackBox.width / 2, stackBox.y + stackBox.height / 2);
  await page.mouse.wheel(0, 120);
  await page.waitForFunction(() => document.querySelector('.phone-smart-stack')?.getAttribute('data-stack-face') === 'reminders');
  assert.equal(await stack.getAttribute('aria-label'), '提醒事项');
  assert.ok((await stack.textContent()).includes('喝杯温水'), 'Reminders face shows active reminder preview');

  // Scroll wheel up switches Reminders -> Weather cleanly.
  await page.waitForTimeout(300);
  await page.mouse.wheel(0, -120);
  await page.waitForFunction(() => document.querySelector('.phone-smart-stack')?.getAttribute('data-stack-face') === 'weather');

  // 3. Persistent API quota alert auto-rotates Smart Stack to Reminders and surfaces status bar dot.
  await page.evaluate(() => {
    const nowSec = Math.floor(Date.now() / 1000) - 180;
    window.apiAlerts = [
      {
        id: 'https://api.deepseek.com/v1',
        endpoint: 'https://api.deepseek.com/v1',
        model: 'deepseek-chat',
        error_kind: 'insufficient_balance',
        message_key: 'toast.llm_error_insufficient_balance',
        routes: ['memory', 'reasoning'],
        first_seen_at: nowSec - 600,
        last_seen_at: nowSec,
        occurrences: 2,
      },
    ];
    window.dispatchNative('api:quota-alerts-changed', window.apiAlerts);
  });
  await page.waitForFunction(() => document.querySelector('.phone-smart-stack')?.getAttribute('data-stack-face') === 'reminders');
  assert.ok((await stack.textContent()).includes('DeepSeek'), 'Smart Stack shows vendor name for exhausted API');
  assert.ok((await stack.textContent()).includes('余额不足'), 'Smart Stack shows balance status badge');
  assert.equal(await page.locator('.chat-status-alert-dot').count(), 1, 'status bar shows persistent alert dot');
  const stackCardBox = await stack.boundingBox();
  const dotsBox = await page.locator('.phone-smart-stack-dots').boundingBox();
  assert.ok(dotsBox.x >= stackCardBox.x + stackCardBox.width - 1, 'Smart Stack dots sit cleanly outside the widget card without overlapping text');
  if (process.env.PHONE_SMART_SCREENSHOTS) {
    await page.waitForTimeout(450);
    await page.locator('.chat-device').screenshot({ path: path.join(process.env.PHONE_SMART_SCREENSHOTS, 'smart-stack-reminders-alert.png') });
  }

  // Scrolling back to Weather still keeps the top-right alert indicator dot visible.
  await page.waitForTimeout(300);
  await page.mouse.move(stackBox.x + stackBox.width / 2, stackBox.y + stackBox.height / 2);
  await page.mouse.wheel(0, -120);
  await page.waitForFunction(() => document.querySelector('.phone-smart-stack')?.getAttribute('data-stack-face') === 'weather');
  assert.equal(await page.locator('.phone-smart-stack-alert-dot').count(), 1, 'Weather face retains alert indicator dot while alert is unresolved');

  // Scroll back to Reminders and open the full Reminders page.
  await page.waitForTimeout(300);
  await page.mouse.wheel(0, 120);
  await page.waitForFunction(() => document.querySelector('.phone-smart-stack')?.getAttribute('data-stack-face') === 'reminders');
  await stack.click();
  await page.locator('.phone-reminders-page').waitFor();
  assert.ok((await page.locator('.phone-reminders-alert-card').textContent()).includes('前往控制台'), 'Reminders page offers direct console link');
  const alertActionRects = await page.locator('.phone-reminders-alert-actions button').evaluateAll((nodes) =>
    nodes.map((el) => {
      const r = el.getBoundingClientRect();
      return { text: el.textContent?.trim(), x: r.x, y: r.y, right: r.right, height: r.height };
    }),
  );
  const alertCardBox = await page.locator('.phone-reminders-alert-card').boundingBox();
  assert.equal(alertActionRects.length, 3, 'Alert card renders all 3 action buttons');
  for (const rect of alertActionRects) {
    assert.ok(Math.abs(rect.y - alertActionRects[0].y) <= 2, `Action button "${rect.text}" must remain on the same single row`);
    assert.ok(rect.right <= alertCardBox.x + alertCardBox.width + 1, `Action button "${rect.text}" must fit inside the card`);
  }
  if (process.env.PHONE_SMART_SCREENSHOTS) {
    await page.waitForTimeout(350);
    await page.locator('.chat-device').screenshot({ path: path.join(process.env.PHONE_SMART_SCREENSHOTS, 'reminders-page.png') });
    await page.evaluate(() => { window.themeSetting = 'dark'; window.dispatchNative('config:theme-changed', { theme: 'dark' }); });
    await page.waitForFunction(() => document.documentElement.dataset.theme === 'dark');
    await page.waitForTimeout(200);
    await page.locator('.chat-device').screenshot({ path: path.join(process.env.PHONE_SMART_SCREENSHOTS, 'reminders-page-dark.png') });
    await page.evaluate(() => { window.themeSetting = 'light'; window.dispatchNative('config:theme-changed', { theme: 'light' }); });
    await page.waitForFunction(() => document.documentElement.dataset.theme === 'light');
  }
  await page.getByRole('textbox', { name: '添加新提醒事项' }).fill('检查 OpenAI 额度');
  await page.getByRole('button', { name: '添加', exact: true }).click();
  await page.getByText('检查 OpenAI 额度').waitFor();
  await page.getByRole('button', { name: '返回主屏', exact: true }).click();
  await page.locator('.phone-reminders-page').waitFor({ state: 'detached' });

  // 4. Pull down from top-right status trigger to open Liquid Glass System Tray!
  const trigger = page.locator('.chat-status-tray-trigger');
  const triggerBox = await trigger.boundingBox();
  await page.mouse.move(triggerBox.x + triggerBox.width / 2, triggerBox.y + triggerBox.height / 2);
  await page.mouse.down();
  await page.mouse.move(triggerBox.x + triggerBox.width / 2, triggerBox.y + triggerBox.height / 2 + 120, { steps: 6 });
  await page.locator('.phone-system-tray.is-dragging').waitFor();
  await page.mouse.up();
  await page.locator('.phone-system-tray.is-open').waitFor();

  const trayGlass = await page.locator('.phone-tray-tile').first().evaluate((el) => getComputedStyle(el).backdropFilter);
  assert.ok(trayGlass.includes('blur'), `System tray tiles use Liquid Glass backdrop blur (got: ${trayGlass})`);
  assert.ok((await page.locator('.phone-tray-api-card.is-alert').textContent()).includes('DeepSeek'), 'System tray displays persistent API quota alert');
  if (process.env.PHONE_SMART_SCREENSHOTS) {
    await page.waitForTimeout(400);
    await page.locator('.chat-device').screenshot({ path: path.join(process.env.PHONE_SMART_SCREENSHOTS, 'system-tray-light-alert.png') });
  }

  // Dismiss API alert inside System Tray -> transitions to healthy state and removes status dot.
  await page.getByRole('button', { name: '忽略此告警', exact: true }).click();
  await page.locator('.phone-tray-api-card.is-healthy').waitFor();
  assert.equal(await page.locator('.chat-status-alert-dot').count(), 0, 'dismissing alert clears status bar alert dot');

  // Toggle Quiet, Voice, Movement, Appearance, and System Volume controls inside System Tray.
  await page.getByRole('button', { name: /勿扰模式/ }).click();
  assert.ok(await page.evaluate(() => window.nativeCalls.some((c) => c.command === 'set_companion_quiet' && c.args.enabled === true)));

  await page.getByRole('button', { name: /语音朗读/ }).click();
  assert.ok(await page.evaluate(() => window.nativeCalls.some((c) => c.command === 'set_tts_enabled_all' && c.args.enabled === false)));

  await page.getByRole('button', { name: /桌宠运动/ }).click();
  assert.ok(await page.evaluate(() => window.nativeCalls.some((c) => c.command === 'edge_menu_action' && c.args.action === 'movement_mode')));

  await page.getByRole('button', { name: /界面外观/ }).click();
  await page.waitForFunction(() => document.documentElement.dataset.theme === 'dark');

  await page.getByRole('button', { name: '静音', exact: true }).click();
  assert.ok(await page.evaluate(() => window.nativeCalls.some((c) => c.command === 'set_system_mute' && c.args.muted === true)));

  if (process.env.PHONE_SMART_SCREENSHOTS) {
    await page.waitForTimeout(350);
    await page.locator('.chat-device').screenshot({ path: path.join(process.env.PHONE_SMART_SCREENSHOTS, 'system-tray-dark-healthy.png') });
  }

  // Pressing Escape collapses the tray cleanly.
  await page.keyboard.press('Escape');
  await page.locator('.phone-system-tray').waitFor({ state: 'detached' });

  // Left side of status bar still initiates native window drag.
  await page.locator('.chat-phone-status > span').first().click();
  assert.ok(await page.evaluate(() => window.nativeCalls.some((c) => c.command === 'start_dragging')), 'left status bar still drags window');

  assert.deepEqual(errors, [], 'Smart Stack and Liquid Glass System Tray must run with zero page errors');
  console.log('Smart Stack (Weather/Reminders wheel scroll + API alerts) & Liquid Glass Pull-Down System Tray passed.');
} finally {
  await browser.close();
}
