// @test-environment live-desktop
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { basename } from 'node:path';
import { chromium, expect } from '@playwright/test';

const root = new URL('../src-tauri/src/remote/frontend/', import.meta.url);
const createdAt = Date.now();
const session = { session_id: 'delivery-fixture', char_id: 'vivian', title: '交付界面', status: 'idle', updated_at: createdAt };
const files = [
  { id: 'latest', name: '报告.txt', source: 'G:/project/报告.txt', created_at: createdAt },
  { id: 'older', name: '报告.txt', source: 'g:\\project\\报告.txt', created_at: createdAt - 1000 },
];
let followup = false;
let approvalPending = false;
let reviewPending = false;
const attempts = [];
const resolved = [];
const reviewed = [];
const server = createServer(async (request, response) => {
  const url = new URL(request.url, 'http://localhost');
  const json = value => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value));
  const prefix = `/api/work/sessions/${session.session_id}`;
  if (url.pathname === '/api/work/sessions') return json({ sessions: [session] });
  if (url.pathname === prefix) {
    const cursor = url.searchParams.get('cursor');
    const messages = !cursor ? [{ role: 'assistant', content: '文件已交付。', timestamp: createdAt + 10 }]
      : followup && cursor === '1.first' ? [{ role: 'notice', content: '收到新的状态更新。', timestamp: createdAt + 20 }] : [];
    return json({ ...session, messages, reset: !cursor, cursor: followup ? '2.second' : '1.first', artifacts: files,
      work_todos: [], pending_approvals: approvalPending ? [{ request_id: 31, tool: 'write_file' }] : [],
      resume_available: true, pending_effects: [{ active: false, tool: 'run_command', call_id: 'legacy' }],
      deliveries: [{ id: 'delivery-version-2', artifact_ids: ['latest'], result: { summary: '报告第二版', remaining_work: [],
        verification: [{ tool: 'run_command', tool_call_id: 'verified-check-2' }] } }],
      jobs: reviewPending ? [{ job_id: 'job_1', task: '整理报告', label: '待验收', bucket: 'needs_review', needs_you: true, result_revision: 2 }] : [],
    });
  }
  if (url.pathname === `${prefix}/jobs/job_1`) {
    let body = '';
    for await (const chunk of request) body += chunk;
    reviewed.push(JSON.parse(body));
    reviewPending = false;
    return json({ resolved: true });
  }
  if (url.pathname.startsWith(`${prefix}/artifacts/`)) {
    attempts.push(request.headers.authorization);
    if (request.headers.authorization !== 'Bearer fixture-valid-code') return response.writeHead(401).end();
    return response.writeHead(200, { 'content-type': 'application/octet-stream' }).end(basename(url.pathname));
  }
  if (url.pathname === '/api/confirmations') return json({ confirmations: approvalPending ? [{
    request_id: 31, tool: 'write_file', reason: '更新报告', risk_level: 'high', arguments: { path: '报告.txt' },
  }] : [] });
  if (url.pathname === '/api/confirmations/31') {
    let body = '';
    for await (const chunk of request) body += chunk;
    resolved.push(JSON.parse(body).action);
    approvalPending = false;
    return json({ resolved: true });
  }
  if (url.pathname === '/api/characters') return json({ characters: [] });
  if (url.pathname.startsWith('/api/')) return json({});
  const filename = url.pathname === '/' ? 'index.html' : basename(url.pathname);
  const mime = filename.endsWith('.js') ? 'text/javascript' : filename.endsWith('.css') ? 'text/css' : 'text/html';
  try {
    const bytes = await readFile(new URL(encodeURIComponent(filename), root));
    response.writeHead(200, { 'content-type': `${mime}; charset=utf-8` }).end(bytes);
  } catch { response.writeHead(404).end(); }
});

await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
let browser;
try {
  browser = await chromium.launch({ channel: 'chrome', headless: true });
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, acceptDownloads: true });
  await page.addInitScript(() => {
    const interval = window.setInterval.bind(window);
    window.setInterval = (callback, ...args) => callback.name === 'pollConfirmations' ? 0 : interval(callback, ...args);
  });
  const origin = `http://127.0.0.1:${server.address().port}`;
  await page.route('**/*', route => route.request().url().startsWith(origin) ? route.continue() : route.abort());
  await page.goto(`${origin}/#work`);
  await page.locator(`[data-work-id="${session.session_id}"]`).click();
  const auth = page.locator('#workArtifactAuth');
  const code = page.getByLabel('本会话下载码');
  const latest = page.getByRole('button', { name: '下载 报告.txt', exact: true });
  await expect(page.locator('#workTranscript')).toHaveText(/文件已交付/);
  await expect(page.locator('#workMeta [data-mobile-action="resume-work"]')).toBeVisible();
  await expect(page.locator('#workAttention')).toBeHidden();
  await expect(page.getByText('历史版本（1）')).toBeVisible();
  await expect(auth).toBeHidden();
  await latest.click();
  await expect(code).toBeFocused();
  assert.deepEqual(attempts, []);
  await code.fill('wrong');
  await page.getByRole('button', { name: '验证并下载' }).click();
  const error = page.locator('#workArtifactError');
  await expect(error).toHaveText(/下载码无效或已过期/);

  await code.focus();
  followup = true;
  await expect(page.locator('#workAfterArtifacts')).toHaveText(/收到新的状态更新/);
  await expect(error).toHaveText(/下载码无效或已过期/);
  await expect(code).toBeFocused();
  await expect(code).toHaveValue('wrong');

  await code.fill('fixture-valid-code');
  const downloadEvent = page.waitForEvent('download');
  await page.getByRole('button', { name: '验证并下载' }).click();
  assert.equal(await readFile(await (await downloadEvent).path(), 'utf8'), 'latest');
  await expect(auth).toBeHidden();
  await page.getByText('历史版本（1）').click();
  const olderDownload = page.waitForEvent('download');
  await page.getByRole('button', { name: '下载 报告.txt 的此历史版本' }).click();
  assert.equal(await readFile(await (await olderDownload).path(), 'utf8'), 'older');
  await expect(auth).toBeHidden();
  assert.deepEqual(attempts, ['Bearer wrong', 'Bearer fixture-valid-code', 'Bearer fixture-valid-code']);

  const delivery = page.getByText('交付验收 · delivery');
  await delivery.click();
  await expect(page.getByText('verified-check-2')).toBeVisible();
  await delivery.click();

  approvalPending = true;
  await page.getByRole('button', { name: '审阅操作' }).click();
  await page.getByText('操作参数', { exact: true }).click();
  await expect(page.locator('#confirmArguments')).toHaveText(/报告.txt/);
  await page.locator('#confirmModal').getByRole('button', { name: '允许一次' }).click();
  await expect(page.locator('#workAttention')).toBeHidden();
  assert.deepEqual(resolved, ['allow_once']);
  reviewPending = true;
  await page.getByText('待验收 · 整理报告').click();
  await page.getByLabel('补充信息或修改意见').fill('核对第二节的数字');
  await page.getByRole('button', { name: '打回修改' }).click();
  await expect(page.locator('#workAttention')).toBeHidden();
  assert.deepEqual(reviewed, [{ action: 'revise', note: '核对第二节的数字', revision: 2 }]);
  await page.evaluate(() => window.showConfirmModal({
    request_id: 99, tool: 'plan_task', reason: '复核交付', arguments: {
      steps: [{ description: '核对第二节', tool_hint: 'read_file' }, { description: '整理结论' }],
    },
  }));
  await expect(page.locator('#confirmArguments')).toBeVisible();
  await expect(page.locator('#confirmArguments')).toHaveText(/1. 核对第二节 · read_file\s+2. 整理结论/);
  await expect(page.locator('#confirmAlways')).toBeHidden();
  await expect(page.locator('#confirmModal .actions button:visible')).toHaveCount(2);
  await page.evaluate(() => window.showConfirmModal({
    request_id: 100, tool: 'computer_action', arguments: { action: 'scroll' }, allow_always_scope: 'session',
  }));
  await expect(page.locator('#confirmAlways')).toBeVisible();
  await expect(page.locator('#confirmAlways')).toHaveText('本会话允许此窗口滚动');
  for (const scope of ['task', 'once']) {
    await page.evaluate(scope => window.showConfirmModal({
      request_id: 102, tool: 'computer_action', arguments: { action: 'click' }, allow_always_scope: scope,
    }), scope);
    if (scope === 'task') {
      await expect(page.locator('#confirmAlways')).toHaveText('本任务允许此窗口常规点击和输入');
    } else {
      await expect(page.locator('#confirmAlways')).toBeHidden();
    }
  }
  await page.evaluate(() => window.showConfirmModal({
    request_id: 101, tool: 'take_screenshot', arguments: { save: true }, allow_always_scope: 'session',
  }));
  await expect(page.locator('#confirmAlways')).toHaveText('本会话允许');
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  console.log('Mobile work UI: versions, periodic updates, download codes and scoped approval passed.');
} finally {
  await browser?.close();
  await new Promise(resolve => server.close(resolve));
}
