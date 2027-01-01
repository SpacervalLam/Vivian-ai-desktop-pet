import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { build } from 'esbuild';
import { chromium, expect } from '@playwright/test';

const bundle = await build({
  entryPoints: ['tests/fixtures/workbench-host.jsx'], outfile: 'app.js', write: false,
  bundle: true, format: 'esm', target: 'es2022', jsx: 'automatic',
  external: ['/fonts/*', '/record-art/*', '/assets/*'],
  define: { 'import.meta.env.BASE_URL': '"/"', 'process.env.NODE_ENV': '"production"' },
});
const assets = new Map(bundle.outputFiles.map(file => ['/' + path.basename(file.path), file.contents]));
assets.set('/fonts/ma-shan-zheng.woff2', await readFile('public/fonts/ma-shan-zheng.woff2'));
const origin = 'http://127.0.0.1:12788';
async function serve(route) {
  const url = new URL(route.request().url());
  if (url.origin !== origin) return route.abort();
  const file = url.pathname;
  if (file === '/') return route.fulfill({
    contentType: 'text/html',
    body: '<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/app.css"><div id="root"></div><script type="module" src="/app.js"></script>',
  });
  if (!assets.has(file)) return route.fulfill({ status: 204 });
  const contentType = file.endsWith('.js') ? 'text/javascript' : file.endsWith('.css') ? 'text/css' : 'font/woff2';
  return route.fulfill({ body: Buffer.from(assets.get(file)), contentType });
}

const browser = await chromium.launch({ channel: 'chrome', headless: true });
const alpha = 'G:/sample/alpha', beta = 'G:/sample/beta', source = alpha + '/alpha-1.ts';
const send = 'coding_send_message', create = 'coding_new_session', write = 'coding_write_file';
const review = 'git_apply_review', approve = 'confirm_tool_execution', pending = 'get_pending_tool_confirmations';
let passed = 0;
const pixel = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';
async function pasteImage(editor, name) {
  await editor.evaluate((el, { name, data }) => {
    const clipboardData = new DataTransfer();
    clipboardData.items.add(new File([Uint8Array.from(atob(data), c => c.charCodeAt(0))], name, { type: 'image/png' }));
    el.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData }));
  }, { name, data: pixel });
}

async function expectImageCache(page, count) {
  await expect.poll(() => page.evaluate(() => new Promise((resolve, reject) => {
    const r = indexedDB.open('vivian.workbench.images');
    r.onupgradeneeded = () => r.transaction.abort();
    r.onerror = () => resolve(-1);
    r.onsuccess = () => {
      const db = r.result;
      const keys = db.transaction('attachments').objectStore('attachments').count();
      keys.onsuccess = () => resolve(keys.result);
      keys.onerror = () => reject(keys.error);
      db.close();
    };
  }))).toBe(count);
}

async function check(name, query, run) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, locale: 'zh-CN', reducedMotion: 'reduce' });
  try {
    const errors = [];
    page.on('pageerror', e => errors.push(e.message));
    page.setDefaultTimeout(8000);
    await page.route('**/*', serve);
    await page.goto(origin + '/?view=memory&nav=code&' + query);
    const q = selector => page.locator(selector);
    const editor = q('.codex-composer-editor');
    const head = q('.codex-topbar-path');
    const calls = command => page.evaluate(cmd => window.calls.filter(x => x.command === cmd).map(x => x.args), command);
    const called = async (cmd, n = 1) => expect.poll(async () => (await calls(cmd)).length).toBeGreaterThanOrEqual(n);
    const gate = key => page.waitForFunction(k => typeof window[k] === 'function', key);
    const release = async key => { await gate(key); await page.evaluate(k => window[k](), key); };
    const emit = (event, payload) => page.evaluate(([key, data]) => window.emitEvent(key, data), [event, payload]);
    const row = id => q('.codex-session-item[data-session-id="' + id + '"]');
    const tree = name => page.getByRole('treeitem', { name, exact: true });
    const choose = async id => {
      await row(id).click();
      await expect(head).toHaveText(id === 'B' ? beta : alpha);
    };
    const draft = async () => {
      await q('.codex-new-btn').click();
      await q('.ced-dock:not([inert])').waitFor();
    };
    const select = async directory => {
      await q('.ced-ws-chip').click();
      await q('.ced-ws-popover button[title="' + directory + '"]').click();
      await expect(head).toHaveText(directory);
    };
    const submit = async text => { await editor.fill(text); await editor.press('Enter'); };
    const ready = () => q('.codex-composer[aria-busy="false"]').waitFor();
    await ready();
    if (!query.includes('empty')) await expect(head).toHaveText(alpha);
    await run({ page, q, editor, head, calls, called, gate, release, emit, row, tree, choose, draft, select, submit, ready });
    assert.deepEqual(errors, []);
    console.log('  ok', name);
    passed++;
  } catch (error) {
    throw new Error(name + ': ' + error.message, { cause: error });
  } finally {
    await page.context().close();
  }
}

try {
  await check('Rolling and stacking snow leaves the work draft and keyboard focus intact', '',
    async ({ page, q, draft, editor, choose, calls, called }) => {
      await expect(q('.composer-landing .composer-snow-bank')).toBeVisible();
      await draft();
      await expect(q('.composer-snow-bank')).toBeVisible();
      await expect(q('.composer-snowfall')).toBeHidden();
      await page.emulateMedia({ reducedMotion: 'no-preference' });
      await expect(q('.composer-snowfall')).toBeVisible();
      await editor.focus();
      const { x, y, width } = await q('.ced-dock').boundingBox();
      const mouse = page.mouse;
      const start = async (fraction, height = 4) => {
        await mouse.move(x + width * fraction, y - height);
        await mouse.down();
      };
      const bank = q('.composer-snow-bank');
      const fresh = await bank.getAttribute('d');
      await start(.45);
      await mouse.move(x + width * .15, y - 4, { steps: 8 });
      await mouse.up();
      await expect(bank).not.toHaveAttribute('d', fresh);
      await start(.6);
      await mouse.move(x + width * .72, y - 4, { steps: 6 });
      await mouse.up();
      await expect(q('.composer-snow [data-ball]')).toHaveCount(2);
      await start(.72, 8);
      await mouse.move(x + width * .72, y - 60, { steps: 4 });
      await mouse.move(x + width * .15, y - 60, { steps: 12 });
      // Let go without horizontal momentum.
      await page.waitForTimeout(120);
      await mouse.up();
      await expect(q('.composer-snowman')).toBeVisible();
      await expect(q('.composer-snow [data-ball]')).toHaveCount(1);
      await expect(editor).toBeFocused();
      await page.keyboard.insertText('雪人');
      await expect(editor).toHaveText('雪人');
      await expect(q('.composer-snowfall')).toHaveCount(0);
      assert.deepEqual(await calls(send), []);
      const startY = (await q('.codex-composer').boundingBox()).y;
      // Pause the three coordinated animations at the same instant, independent
      // of how long session creation takes on this machine.
      await page.evaluate(() => {
        const animate = Element.prototype.animate;
        Element.prototype.animate = function (...args) {
          const animation = animate.apply(this, args);
          if (this.closest('.composer-landing') && this.matches('.composer-landing, .ced-dock, .composer-snow')) {
            animation.pause();
            animation.currentTime = animation.effect.getTiming().duration / 2;
          }
          return animation;
        };
      });
      await editor.press('Enter');
      await called(send);
      const landing = q('.composer-landing');
      await expect(landing.locator('.ced-dock[inert]')).toHaveCount(1);
      const midY = (await q('.codex-composer').boundingBox()).y;
      const snowY = (await q('.composer-snow').boundingBox()).y;
      assert.ok(midY > startY && midY > snowY && midY - snowY < startY - y);
      assert.ok(Math.abs((await q('.ced-dock').boundingBox()).y - snowY) < 1);
      await landing.evaluate(node => node.getAnimations({ subtree: true }).forEach(a => a.play()));
      await expect(q('.ced-dock')).toHaveCount(0);
      const end = await q('.codex-composer').boundingBox();
      assert.ok(end.y > midY && Math.abs((await q('.composer-snow').boundingBox()).y - end.y) < 1);
      await expect(landing.locator('.composer-snowman')).toBeVisible();
      const cleared = await bank.getAttribute('d');
      await expect(bank).not.toHaveAttribute('d', cleared);
      await mouse.move(end.x + 320, end.y - 4);
      await mouse.down();
      await mouse.move(end.x + 500, end.y - 4, { steps: 6 });
      await mouse.up();
      await expect(landing.locator('[data-ball]')).toHaveCount(2);
      await editor.fill('再来一次');
      await editor.press('Enter');
      await called(send, 2);
      await expect(landing.locator('[data-ball]')).toHaveCount(2);
      await choose('A');
      await expect(q('.composer-snow [data-ball]')).toHaveCount(0);
    });

  await check('Snowballs falling outside the composer leave the window', 'empty&dark',
    async ({ page, q }) => {
      await page.emulateMedia({ reducedMotion: 'no-preference' });
      await expect(q('.composer-snow-bank')).toBeVisible();
      const { x, y } = await q('.ced-dock').boundingBox();
      const mouse = page.mouse;
      await mouse.move(x + 80, y - 4);
      await mouse.down();
      await mouse.move(x + 210, y - 4, { steps: 8 });
      await mouse.move(80, 110, { steps: 10 });
      const outside = q('.composer-snow-window [data-ball]');
      await expect(outside).toBeVisible();
      await page.waitForTimeout(120);
      await mouse.up();
      await expect(outside).toHaveCount(0);
      await expect(q('.composer-snow [data-ball]')).toHaveCount(0);
    });

  await check('A slow first send stays docked and preserves snow on failure', 'empty&fail',
    async ({ page, q, editor, gate, release }) => {
      await page.emulateMedia({ reducedMotion: 'no-preference' });
      await expect(q('.composer-snow-bank')).toBeVisible();
      const { x, y } = await q('.ced-dock').boundingBox();
      await page.mouse.click(x + 100, y - 4);
      await editor.fill('检查转场');
      await editor.press('Enter');
      await gate('failSend');
      await expect(q('.composer-landing .ced-dock')).toHaveCount(0);
      await expect(q('.codex-chat-inner')).toContainText('检查转场');
      await expect(q('.composer-landing [data-ball]')).toHaveCount(1);
      await release('failSend');
      await expect(editor).toHaveText('检查转场');
      await expect(q('.composer-landing [data-ball]')).toHaveCount(1);
    });

  await check('Only the focused card can approve', 'approval', async ({ q, editor, calls, called }) => {
    const once = q('button:has(kbd)').filter({ hasText: 'Alt+Y' });
    await once.waitFor();
    await editor.press('y');
    await editor.press('Alt+y');
    await expect(editor).toHaveText('y');
    await once.press('y');
    assert.deepEqual(await calls(approve), []);
    await once.press('Alt+y');
    await called(approve);
    assert.deepEqual(await calls(approve), [{ requestId: 784, action: 'allow_once' }]);
  });

  await check('No work shortcuts behind the planner', 'approval', async ({ q, page, calls, emit }) => {
    await q('.codex-attention-row button[aria-expanded="true"]').waitFor();
    await emit('memory:navigate', { page: 'planner' });
    await q('.record-planner').waitFor();
    for (const key of ['y', 'Alt+y', 'Control+k', 'Control+p']) await page.keyboard.press(key);
    await expect(q('.wcp-dialog')).toHaveCount(0);
    assert.deepEqual(await calls(approve), []);
  });

  for (const error of [false, true]) {
    await check(error ? 'Approval retries require an explicit action' : 'Dismissal survives refresh',
      error ? 'approval&error' : 'approval', async ({ q, page, calls, called }) => {
        const toggle = q('.codex-attention-row button').first();
        if (error) await expect(q('.codex-page-error')).toContainText('模拟读取确认失败');
        else { await expect(toggle).toHaveAttribute('aria-expanded', 'true'); await toggle.click(); }
        const before = (await calls('coding_list_sessions')).length;
        await page.evaluate(() => window.dispatchEvent(new Event('focus')));
        await called('coding_list_sessions', before + 1);
        await expect(toggle).toHaveAttribute('aria-expanded', 'false');
        assert.equal((await calls(pending)).length, 1);
        await toggle.click();
        await called(pending, 2);
      });
  }

  await check('Picking and copying an attachment never crosses sessions', 'picker',
    async ({ q, choose, editor, gate, release, calls, called, submit }) => {
      await editor.fill('等待 A 的附件');
      await q('.codex-composer-left .codex-icon-btn').first().click();
      await gate('finishPicker');
      await editor.press('Enter');
      await release('finishPicker');
      await gate('finishSharing');
      await choose('B');
      await release('finishSharing');
      await submit('整理 B 的资料');
      await called(send);
      assert.deepEqual(await calls(send), [{ sessionId: 'B', message: '整理 B 的资料' }]);
      await choose('A');
      await expect(q('.codex-fileref-chip')).toContainText('sample-A.txt');
      await expect(editor).toHaveText('等待 A 的附件');
    });

  await check('A late send failure preserves both inputs', 'fail', async ({ submit, gate, release, choose, editor }) => {
    await submit('只在 A 发送');
    await gate('failSend');
    await choose('B');
    await editor.fill('保留 B 的输入');
    await release('failSend');
    await choose('A');
    await expect(editor).toHaveText('只在 A 发送');
    await choose('B');
    await expect(editor).toHaveText('保留 B 的输入');
  });

  await check('New worktree, branch, permissions, mentions and sibling draft survive reload', '',
    async ({ q, draft, select, page, editor, calls, called, ready, head }) => {
      await draft();
      await select(beta);
      await q('.ced-mode button').last().click();
      await q('.ced-branch-pill').click();
      await q('.ced-branch-item').filter({ hasText: 'topic' }).click();
      await q('.codex-permission-dropdown .codex-dropdown-trigger').click();
      await q('.codex-permission-dropdown .codex-dropdown-item').first().click();
      await editor.fill('核对 @beta-1');
      await q('.codex-at-menu button').first().waitFor();
      await editor.press('Enter');
      await expect(q('.codex-fileref-chip')).toHaveText('beta-1.ts');
      assert.deepEqual(await calls(send), []);
      assert.deepEqual(await calls('git_switch_branch'), []);
      await select(alpha);
      await expect(editor).toHaveText('');
      await expect(q('.codex-fileref-chip')).toHaveCount(0);
      await editor.fill('另一份草稿');
      await page.reload();
      await ready();
      await expect(editor).toHaveText('另一份草稿');
      await select(beta);
      await expect(q('.ced-branch-pill')).toContainText('topic');
      await expect(q('.codex-fileref-chip')).toHaveText('beta-1.ts');
      await editor.press('Enter');
      await called(send);
      assert.deepEqual(await calls(create), [{ charId: 'vivian', workingDirectory: beta, isolated: true,
        startBranch: 'topic', permission: 'read_only', reasoningLevel: 'auto' }]);
      assert.deepEqual(await calls(send), [{ sessionId: 'D', message: '核对 @beta-1.ts', fileRefs: [{ path: 'beta-1.ts' }] }]);
      await expect(head).toHaveText(beta + '-worktrees/D');
      await draft();
      await select(alpha);
      await expect(editor).toHaveText('另一份草稿');
    });

  await check('An isolation mismatch never sends to a local session', 'broken',
    async ({ draft, submit, q, calls, editor }) => {
      await draft();
      await q('.ced-mode button').last().click();
      await submit('只允许在工作树内修改');
      await expect(q('.codex-page-error')).toContainText('草稿已保留');
      assert.deepEqual(await calls(send), []);
      await expect(editor).toHaveText('只允许在工作树内修改');
    });

  await check('Reset, duplicate Enter and a late create response', 'createDelay',
    async ({ draft, select, q, submit, editor, gate, choose, release, calls, called, head }) => {
      await draft();
      await select(beta);
      await q('.ced-ws-icon-swap').click();
      await expect(head).toHaveText('G:/sample/default');
      await submit('新建一次');
      await gate('finishCreate');
      await editor.press('Enter');
      await choose('B');
      await release('finishCreate');
      await called(send);
      assert.equal((await calls(create)).length, 1);
      assert.equal((await calls(create))[0].expectedWorkspace, 'G:/sample/default');
      assert.deepEqual(await calls(send), [{ sessionId: 'D', message: '新建一次' }]);
      await expect(head).toHaveText(beta);
    });


  await check('A late save and a missing file preserve the latest buffer', 'writeDelay',
    async ({ tree, q, page, gate, release, choose, calls }) => {
      await tree('alpha-1.ts').press('Enter');
      await q('.codex-src-btn').first().click();
      const area = q('.codex-src-textarea');
      await area.fill('let pending = 1;');
      await area.press('Control+s');
      await gate('finishWrite');
      await tree('alpha-2.ts').press('Enter');
      await q('.codex-preview-tab[title$="1.ts"]').click();
      await expect(area).toHaveValue('let pending = 1;');
      await area.fill('let newer = 2;');
      await release('finishWrite');
      await page.waitForFunction(p => window.disk[p] === 'let pending = 1;', source);
      await expect(q('.codex-dirty')).toHaveCount(1);
      await choose('B');
      await page.evaluate(p => { window.missing = p; }, source);
      await choose('A');
      await expect(q('.codex-recover-preview textarea')).toHaveValue('let newer = 2;');
      assert.equal((await calls(write)).length, 1);
    });

  await check('A stale save compares both versions and cancelling close preserves the draft', '',
    async ({ tree, q, page, calls }) => {
      await tree('alpha-1.ts').press('Enter');
      await q('.codex-src-btn').first().click();
      const area = q('.codex-src-textarea');
      await area.fill('let start = 2;\nlet y = 0;\n');
      await page.evaluate(p => { window.disk[p] = 'let start = 1;\nlet y = 99;\n'; }, source);
      await q('.codex-src-btn-primary').click();
      await expect(q('.codex-src-conflict pre')).toContainText('y = 99');
      await q('.codex-preview-tab-close').click();
      await expect(area).toHaveValue('let start = 2;\nlet y = 0;\n');
      assert.equal(await page.evaluate(p => window.disk[p], source), 'let start = 1;\nlet y = 99;\n');
      assert.equal((await calls(write))[0].expectedRevision, 'rev-let start = 1;\nlet y = 0;\n');
    });

  await check('Markdown serializes saves and uses the preceding revision', 'markdown&writeDelay',
    async ({ tree, q, page, gate, release, called, calls }) => {
      await tree('alpha-1.md').press('Enter');
      const live = q('.md-live[role=textbox]');
      await live.fill('首次编辑');
      await live.press('Control+s');
      await gate('finishWrite');
      await live.fill('第二次编辑');
      await live.press('Control+s');
      await release('finishWrite');
      await called(write, 2);
      assert.equal((await calls(write))[1].expectedRevision, 'rev-首次编辑\n');
      await expect(q('.codex-dirty')).toHaveCount(0);
      assert.equal(await page.evaluate(() => Object.values(window.disk)[0]), '第二次编辑\n');
    });

  await check('Terminal tabs follow the session and actual checkout', '', async ({ q, calls, called, choose, draft, select }) => {
    const open = q('.codex-topbar-actions button:has(svg.lucide-terminal)').first();
    await open.click();
    await called('terminal_create');
    await choose('B');
    await open.click();
    await called('terminal_create', 2);
    await expect(q('.codex-unified-tab.active [role=tab]')).toHaveAttribute('title', beta);
    await draft();
    await select(beta);
    await open.click();
    await called('terminal_create', 3);
    const tabs = await calls('terminal_create');
    assert.deepEqual(tabs.map(t => [t.workingDirectory, t.ownerSessionId]), [[alpha, 'A'], [beta, 'B'], [beta, '']]);
  });

  await check('One file index serves mentions, project search and keyboard navigation', 'attention',
    async ({ editor, q, page, calls, head }) => {
      await editor.pressSequentially('Check @alpha-1');
      await q('.codex-at-menu button').first().waitFor();
      const box = await q('.codex-at-menu').boundingBox();
      assert.ok(box.y >= 0 && box.y + box.height <= page.viewportSize().height);
      await page.keyboard.press('Escape');
      await page.keyboard.press('Control+p');
      const search = q('.codex-project-search input');
      await search.fill('deep-sample');
      await q('.codex-project-search button').first().waitFor();
      await search.press('Enter');
      await q('.codex-src-toolbar').waitFor();
      assert.deepEqual(await calls('coding_read_file'), [{ path: alpha + '/packages/app/src/components/editor/deep-sample.ts' }]);
      assert.deepEqual(await calls('coding_workspace_files'), [{ directory: alpha }]);
      await page.keyboard.press('Control+Alt+a');
      await expect(head).toHaveText(beta);
      await page.keyboard.press('Control+n');
      await q('.ced-dock').waitFor();
      await page.keyboard.press('Control+Shift+p');
      await expect(q('.wcp-dialog')).toContainText('Ctrl+Shift+G');
    });

  await check('Task events and slow list results stay in their session', 'running&jobDelay',
    async ({ q, gate, release, choose, emit }) => {
      await gate('finishList');
      await emit('coding:subagent', { session_id: 'A', run_id: 'r1', depth: 2, phase: 'started', task: '检查报表' });
      await q('.codex-subagent-bar').waitFor();
      await choose('B');
      await release('finishList');
      await expect(q('.work-task-dock-title')).toHaveCount(0);
      await expect(q('.codex-subagent-bar')).toHaveCount(0);
      await emit('coding:subagent', { session_id: 'A', run_id: 'r1', depth: 2, phase: 'finished' });
      await choose('A');
      await expect(q('.codex-subagent-bar')).toHaveCount(0);
    });

  await check('A grouped tool result provides a jump target', 'jobs', async ({ q }) => {
    await q('.work-task-dock-row').waitFor();
    const header = q('.codex-tool-activity-header').first();
    if (await header.getAttribute('aria-expanded') === 'false') await header.click();
    await expect(q('[data-task-id="job_17"]')).toHaveCount(1);
    const chat = q('.codex-chat');
    await chat.evaluate(node => { node.scrollTop = node.scrollHeight; });
    const initial = await chat.evaluate(node => node.scrollTop);
    assert.ok(initial > 100);
    await q('.work-task-dock-act').first().click();
    await expect.poll(() => chat.evaluate(node => node.scrollTop)).toBeLessThan(initial - 100);
  });

  await check('Pinning persists, keeps the project folder, and never duplicates a row', '',
    async ({ row, q, page, ready, called }) => {
      await row('B').click({ button: 'right' });
      await q('.codex-session-context-menu button').filter({ hasText: '置顶' }).click();
      await expect(q('[data-group-id="pinned"] [data-session-id="B"]')).toHaveCount(1);
      await page.reload();
      await ready();
      await expect(row('B')).toHaveCount(1);
      await expect(row('B')).toHaveAttribute('data-pinned', 'true');
      await expect(q('.session-sidebar-project summary').filter({ hasText: 'beta' })).toHaveCount(1);
      await q('.codex-msg-row').last().hover();
      const like = q('.codex-msg-act:has(.lucide-thumbs-up)').first();
      await like.click();
      await called('coding_set_message_feedback');
      await page.evaluate(() => window.dispatchEvent(new Event('focus')));
      await called('coding_list_sessions', 3);
      await expect(like).toHaveClass(/\bactive\b/);
    });

  await check('A reply opens only its own patch, with working tree and history available separately', 'turn',
    async ({ q, page, tree, calls }) => {
      await q('.codex-change-summary-view').click();
      await expect(q('.change-review-file-count')).toContainText('1 个变更文件');
      await expect(q('.change-review-stats')).toContainText('+1');
      await expect(tree('bar.ts')).toHaveCount(0);
      assert.deepEqual(await calls('git_changed_files'), []);
      assert.deepEqual(await calls('git_file_diff'), []);
      await q('[data-scope="all"]').click();
      await tree('bar.ts').waitFor();
      await q('[data-scope="commit"]').click();
      await tree('foo.ts').click();
      await q('.change-review-stats').waitFor();
      await q('[data-scope="base"]').click();
      await q('select.review-target').selectOption('topic');
      await expect.poll(async () => (await calls('git_changed_files')).at(-1)?.target).toBe('topic');
      assert.ok((await calls('git_file_diff')).some(c => c.scope === 'commit' && c.target === 'HEAD'));
      await page.setViewportSize({ width: 1280, height: 800 });
      await q('.codex-topbar-git-pill').click();
      await q('.codex-summary-drawer').waitFor();
      await page.keyboard.press('Escape');
      await expect(q('.codex-summary-drawer')).toHaveCount(0);
      await expect(q('.change-review')).toBeVisible();
    });

  await check('Hunk navigation follows actual lines after wrapping and splitting a patch', '',
    async ({ q, page, tree }) => {
      await page.evaluate(() => {
        const longLines = Array.from({ length: 18 }, (_, i) => ' const line' + i + ' = "' + 'long value '.repeat(15) + '";');
        window.reviewPatch = [
          'diff --git a/foo.ts b/foo.ts', '--- a/foo.ts', '+++ b/foo.ts',
          '@@ -3,19 +3,19 @@', '-first', '+1', ...longLines,
          '@@ -75 +74,0 @@', '-only on the old side',
          '@@ -92,0 +92 @@', '+only on the new side', '',
        ].join('\n');
      });
      await page.keyboard.press('Control+Shift+g');
      await tree('foo.ts').click();
      const toolbar = q('.change-review-diff-toolbar');
      await toolbar.getByText('并排', { exact: true }).click();
      await toolbar.getByText('自动换行', { exact: true }).click();
      const next = q('.change-review-hunk-nav button').last();
      const line = (side, n) => q('diffs-container [data-line-type="change-' + side + '"][data-line="' + n + '"]').first();
      await expect(line('deletion', 3)).toBeInViewport();
      await next.click();
      await expect(line('deletion', 75)).toBeInViewport();
      await next.click();
      await expect(line('addition', 92)).toBeInViewport();
      await next.click();
      await expect(line('deletion', 3)).toBeInViewport();
      await expect(next).toHaveAccessibleName('下一处差异');
      await page.setViewportSize({ width: 1040, height: 520 });
      await q('.change-review-heading [title="宽屏审查模式"]').click();
      await q('.change-review-wide-dialog').waitFor();
      await q('.change-review-hunk-nav button').first().click();
      await expect(line('addition', 92)).toBeInViewport();
      await expect(next).toBeInViewport();
      await next.click();
      await expect(line('deletion', 3)).toBeInViewport();
      await expect(q('diffs-container').getByText(/@@ -3,19 \+3,19 @@/).first()).toBeVisible();
    });

  await check('Wide review keeps discard confirmation visible and traps keyboard focus', '',
    async ({ q, page, tree, calls }) => {
      await page.keyboard.press('Control+Shift+g');
      await tree('foo.ts').click();
      const expand = q('.change-review-heading [title="宽屏审查模式"]');
      await expand.click();
      const modal = q('.change-review-wide-dialog');
      const discard = modal.locator('[data-operation="discard"]');
      await discard.click();
      const dialog = q('.mind-confirm-dialog');
      const cancel = dialog.locator('button').first();
      const allow = dialog.locator('button').last();
      await expect(dialog).toBeVisible();
      assert.ok(await dialog.evaluate(el => {
        const { x, y, width, height } = el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(x + width / 2, y + height / 2));
      }), 'The confirmation must appear above the review');
      await expect(cancel).toBeFocused();
      await page.keyboard.press('Shift+Tab');
      await expect(allow).toBeFocused();
      await page.keyboard.press('Tab');
      await expect(cancel).toBeFocused();
      await page.keyboard.press('Escape');
      await expect(dialog).toHaveCount(0);
      await expect(modal).toBeVisible();
      await discard.click();
      await cancel.click();
      assert.deepEqual(await calls(review), []);
      await page.keyboard.press('Escape');
      await expect(modal).toHaveCount(0);
      await expect(expand).toBeFocused();
    });

  await check('Small reviews keep code and long-path confirmations readable', '',
    async ({ q, page, tree, calls }) => {
      const fileName = '很长的文件名'.repeat(40) + '.ts';
      const longPath = '客户项目导出的历史文件目录/'.repeat(12) + fileName;
      await page.evaluate(path => { window.reviewPaths = ['foo.ts', path]; }, longPath);
      await page.keyboard.press('Control+Shift+g');
      await tree('foo.ts').click();
      await q('.change-review-heading [title="宽屏审查模式"]').click();
      await page.setViewportSize({ width: 560, height: 460 });
      await expect(q('diffs-container [data-line="3"]').first()).toBeInViewport();
      assert.ok((await q('.change-review-code-region').boundingBox()).width >= 300);
      await q('.change-review-file-nav button').last().click();
      await expect(q('.change-review-path')).toContainText(fileName);
      await q('[data-operation="discard"]').click();
      const message = q('.mind-confirm-message');
      await expect(message).toContainText(longPath);
      await expect(q('.mind-confirm-title')).toBeInViewport({ ratio: 1 });
      await expect(q('.mind-confirm-actions')).toBeInViewport({ ratio: 1 });
      await page.keyboard.press('Shift+Tab');
      await expect(message).toBeFocused();
      await message.press('End');
      await expect.poll(() => message.evaluate(node => node.scrollTop)).toBeGreaterThan(0);
      await page.keyboard.press('Escape');
      assert.deepEqual(await calls(review), []);
    });

  await check('An assistant revert drafts only the selected deletion with its original line numbers', '',
    async ({ page, q, tree, editor, calls }) => {
      await page.evaluate(() => {
        window.reviewPatch = [
          'diff --git a/foo.ts b/foo.ts', '--- a/foo.ts', '+++ b/foo.ts',
          '@@ -1,2 +0,0 @@', '-first', '-second',
          '@@ -75 +73,0 @@', '-another deletion', '',
        ].join('\n');
      });
      await editor.fill('保留我的草稿');
      await page.keyboard.press('Control+Shift+g');
      await tree('foo.ts').click();
      const range = q('.review-actions select');
      await range.selectOption('0');
      await expect(range.locator('option:checked')).toHaveText('改动块 1 · 旧版本 L1–2');
      await q('.change-review-revert-btn').click();
      const dialog = q('.mind-confirm-dialog');
      await expect(dialog).toContainText('未暂存 · 改动块 1 · 旧版本 L1–2 @@ -1,2 +0,0 @@');
      await expect(dialog.locator('button').first()).toBeFocused();
      await dialog.getByText('加入输入框', { exact: true }).click();
      await expect(editor).toContainText('保留我的草稿');
      await expect(editor).toContainText('foo.ts');
      await expect(editor).toContainText('未暂存 · 改动块 1 · 旧版本 L1–2 @@ -1,2 +0,0 @@');
      await expect(editor).not.toContainText('整个文件');
      await expect(editor).not.toContainText('another deletion');
      assert.deepEqual(await calls(review), []);
      assert.deepEqual(await calls(send), []);
    });

  await check('A refreshed hunk cannot silently become a whole-file operation', '',
    async ({ q, page, tree, calls, called }) => {
      await page.keyboard.press('Control+Shift+g');
      await tree('foo.ts').click();
      const range = q('.review-actions select');
      await range.selectOption('1');
      await page.evaluate(() => { window.reviewRevision = 'work-3'; window.dispatchEvent(new Event('focus')); });
      await expect(range).toHaveValue('changed');
      await expect(q('.change-review-revert-btn')).toBeDisabled();
      await expect(q('[data-operation=stage]')).toBeDisabled();
      await range.selectOption('0');
      await q('[data-operation=stage]').click();
      await called(review);
      await q('[data-operation=discard]').click();
      const confirm = q('.mind-confirm-dialog');
      await expect(confirm).toContainText('L3');
      await confirm.locator('button').first().click();
      assert.equal((await calls(review)).length, 1);
      await q('[data-operation=discard]').click();
      await confirm.locator('button').last().click();
      await q('.review-receipt button').click();
      await called(review, 3);
      assert.deepEqual((await calls(review)).map(r => [r.action, r.revision, r.hunk, r.confirmed]),
        [['stage', 'work-3', 0, false], ['discard', 'work-3', 0, true], ['restore', 'restore-rev', null, false]]);
    });

  await check('Isolated drafts keep source previews, diffs and Git summary read-only', '',
    async ({ draft, q, tree, page, calls }) => {
      await draft();
      await q('.ced-mode button').last().click();
      await tree('default-1.ts').press('Enter');
      await expect(q('.codex-src-btn').first()).toBeDisabled();
      await page.keyboard.press('Control+Shift+g');
      await tree('foo.ts').click();
      await q('.change-review-stats').waitFor();
      await expect(q('[data-operation]')).toHaveCount(0);
      await q('.codex-topbar-git-pill').click();
      await expect(q('.codex-pinned-inner')).toContainText('源目录仅供查看');
      await expect(q('.codex-pinned-actions')).not.toContainText('切换分支');
      assert.deepEqual(await calls(review), []);
    });

  await check('Image-only drafts survive reload, stay with their owner and are removed on success',
    '', async ({ q, editor, page, ready, choose, called, calls }) => {
      const thumbs = q('.codex-attachment-thumb img');
      await pasteImage(editor, 'A.png');
      await expect(thumbs).toHaveAttribute('alt', 'A.png');
      await choose('B');
      await expect(thumbs).toHaveCount(0);
      await pasteImage(editor, 'B.png');
      await expectImageCache(page, 2);
      await page.reload();
      await ready();
      await expect(thumbs).toHaveCount(1);
      await expect(thumbs).toHaveAttribute('alt', 'B.png');
      await q('.codex-attachment-remove').click();
      await expectImageCache(page, 1);
      await choose('A');
      await expect(thumbs).toHaveAttribute('alt', 'A.png');
      await editor.press('Enter');
      await called(send);
      assert.deepEqual(await calls(send), [{ sessionId: 'A', message: '', images: [
        { media_type: 'image/png', data: pixel, name: 'A.png' },
      ] }]);
      await expectImageCache(page, 0);
      await page.reload();
      await ready();
      await expect(thumbs).toHaveCount(0);
      await choose('B');
      await expect(thumbs).toHaveCount(0);
    });

  await check('An unsent image can be recovered without replacing newer typing after reload',
    'fail', async ({ q, editor, page, gate, release, ready, submit, calls, called }) => {
      await pasteImage(editor, 'recovery.png');
      await submit('第一版');
      await gate('failSend');
      await editor.fill('第二版');
      await release('failSend');
      const merge = q('.codex-recover-send button');
      await expect(merge).toBeVisible();
      await expectImageCache(page, 1);
      await page.reload();
      await ready();
      await expect(editor).toHaveText('第二版');
      await expect(q('.codex-attachment-thumb')).toHaveCount(0);
      await merge.click();
      await expect(editor).toHaveText('第一版 第二版', { useInnerText: true });
      await expect(q('.codex-attachment-thumb img')).toHaveAttribute('alt', 'recovery.png');
      await expect(merge).toHaveCount(0);
      await editor.press('Enter');
      await called(send);
      assert.equal((await calls(send))[0].message, '第一版\n第二版');
      assert.equal((await calls(send))[0].images[0].data, pixel);
      await release('failSend');
    });

  await check('A truncated preview retains the net counts of the complete turn', 'turn&excerpt',
    async ({ q }) => {
      await q('.codex-change-summary-view').click();
      await expect(q('.change-review-stats span')).toHaveText(['+5011', '−10']);
      await expect(q('.change-review')).toContainText('仅显示部分结果');
    });
  await check('A legacy turn never borrows the live working tree diff', 'turn&legacy',
    async ({ q, calls }) => {
      await expect(q('.codex-change-summary-head .codex-change-summary-counts')).toContainText('≈');
      await q('.codex-change-summary-view').click();
      await expect(q('.change-review')).toContainText('没有可靠的本轮补丁');
      assert.deepEqual(await calls('git_file_diff'), []);
      await expect(q('[data-operation]')).toHaveCount(0);
    });
  await check('Dark compact windows keep project menus and search inside the viewport', 'dark',
    async ({ q, page, draft }) => {
      await draft();
      const inside = async selector => {
        await expect(q(selector)).toBeVisible();
        await expect.poll(() => q(selector).evaluate(node => {
          const r = node.getBoundingClientRect();
          return r.left >= 0 && r.top >= 0 && r.bottom <= innerHeight && r.right <= innerWidth
            && document.documentElement.scrollWidth <= innerWidth;
        })).toBe(true);
      };
      for (const [width, height] of [[1024, 680], [720, 560], [560, 460]]) {
        await page.setViewportSize({ width, height });
        await q('.ced-ws-chip').click();
        await inside('.ced-ws-popover');
        await q('.ced-ws-chip').click();
        await q('.ced-branch-pill').click();
        await inside('.ced-branch-popover');
        await page.keyboard.press('Escape');
        await page.keyboard.press('Control+p');
        await q('.codex-project-search input').fill('deep');
        await inside('.codex-project-search');
        await page.keyboard.press('Escape');
      }
    });

  await check('Steering uses one request, consumes the background draft and preserves the current session',
    'running&queueDelay', async ({ q, editor, page, gate, release, ready, choose, calls }) => {
      await editor.fill('检查完先停下');
      await pasteImage(editor, 'steer.png');
      await expectImageCache(page, 1);
      await q('.codex-queue-steer-btn').click();
      await gate('finishSteer');
      await choose('B');
      await editor.fill('继续 B 的任务');
      await release('finishSteer');
      await expectImageCache(page, 0);
      const updates = (await calls('coding_input_queue')).filter(c => c.action !== 'list');
      assert.equal(updates.length, 1);
      assert.equal(updates[0].action, 'add_steering');
      assert.equal(updates[0].sessionId, 'A');
      assert.equal(updates[0].message, '检查完先停下');
      assert.equal(updates[0].images[0].data, pixel);
      await expect(editor).toHaveText('继续 B 的任务');
      await page.reload();
      await ready();
      await expect(editor).toHaveText('继续 B 的任务');
      await choose('A');
      await expect(editor).toHaveText('');
      await expect(q('.codex-attachment-thumb')).toHaveCount(0);
    });

  for (const [language, worktree, search, change] of [
    ['en', 'Worktree', 'Open project file', 'Switch the local checkout'],
    ['ja', 'ワークツリー', 'プロジェクトファイルを開く', 'ローカルブランチ'],
  ]) {
    await check('Localized folder, prompt and palette in a compact window (' + language + ')',
      'language=' + language, async ({ page, q, draft, calls, called }) => {
        await draft();
        await page.setViewportSize({ width: 560, height: 460 });
        await expect(q('.ced-mode button').last()).toHaveText(worktree);
        await q('.ced-branch-pill').click();
        await q('.ced-branch-item').filter({ hasText: 'topic' }).click();
        await called('plugin:dialog|message');
        const prompt = (await calls('plugin:dialog|message'))[0].message;
        assert.ok(prompt.includes(change) && prompt.includes('G:/sample/default') && prompt.includes('topic'));
        assert.equal((await calls('git_switch_branch')).length, 0);
        await page.keyboard.press('Escape');
        await q('.ced-mode button').last().click();
        await expect(q('.codex-git-source-lock')).toBeVisible();
        await expect.poll(() => page.evaluate(() => {
          const fits = node => node.clientWidth >= node.scrollWidth && node.clientHeight >= node.scrollHeight;
          const chat = document.querySelector('.codex-chat').getBoundingClientRect();
          return ['.codex-topbar-path', '.codex-composer-editor', '.codex-topbar-title'].every(s => fits(document.querySelector(s)))
            && [...document.querySelectorAll('.codex-quick-starts button')].every(button => button.getBoundingClientRect().bottom <= chat.bottom);
        })).toBe(true);
        await page.keyboard.press('Control+k');
        await expect(q('.wcp-dialog')).toContainText(search);
        assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
      });
  }

  await check('A quick start appends to the draft and keeps attached files',
    '', async ({ q, page, draft, editor, calls, called }) => {
      await draft();
      await editor.fill('请保留这句');
      await pasteImage(editor, 'issue.png');
      await q('.codex-quick-starts button').last().click();
      await expect(editor).toBeFocused();
      await page.keyboard.insertText('导出空白');
      await expect(editor).toHaveText('请保留这句 请帮我定位并修复这个问题：导出空白', { useInnerText: true });
      assert.deepEqual(await calls(send), []);
      await editor.press('Enter');
      await called(send);
      const [first] = await calls(send);
      assert.equal(first.message, '请保留这句\n请帮我定位并修复这个问题：导出空白');
      assert.equal(first.images[0].name, 'issue.png');
    });

  await check('A photo cannot be restored under a different draft ID', '',
    async ({ q, page, editor, ready, choose }) => {
      await pasteImage(editor, 'private.png');
      await expectImageCache(page, 1);
      await choose('B');
      await editor.fill('B 的草稿');
      await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem('vivian.workbench.snapshot.v1')).input)).toBe('B 的草稿');
      await page.addInitScript(() => {
        const key = 'vivian.workbench.snapshot.v1';
        const snapshot = JSON.parse(localStorage.getItem(key));
        snapshot.composers.find(x => x.id === 'B').imageIds = snapshot.composers.find(x => x.id === 'A').imageIds;
        localStorage.setItem(key, JSON.stringify(snapshot));
      });
      await page.reload();
      await ready();
      await expect(q('.codex-page-error')).toContainText('部分草稿图片无法恢复');
      await expect(q('.codex-attachment-thumb')).toHaveCount(0);
      await expect(editor).toHaveText('B 的草稿');
      await choose('A');
      await expect(q('.codex-attachment-thumb img')).toHaveAttribute('alt', 'private.png');
    });

  await check('Delivery diff and verification evidence live in overview without repeating reply text in chat',
    'delivery', async ({ q, page }) => {
      await expect(q('.codex-chat .codex-delivery-card, .codex-chat .codex-delivery-overview')).toHaveCount(0);
      if (await q('.codex-inspector.collapsed').count()) {
        await q('.codex-topbar-actions button[aria-expanded="false"]').last().click();
      }
      const overview = q('.codex-inspector .codex-delivery-overview');
      await expect(overview).toBeVisible();
      await expect(overview).toContainText('交付验收');
      await expect(overview).toContainText('1 Diff');
      await expect(overview).toContainText('1 验证');
      await expect(overview).toContainText('1 证据');
      await expect(overview).not.toContainText('UNIQUE_SUMMARY_NOT_IN_OVERVIEW');
      await overview.locator('.codex-delivery-summary').first().click();
      await expect(overview).not.toContainText('UNIQUE_SUMMARY_NOT_IN_OVERVIEW');
      await expect(overview).toContainText('变更与 Diff');
      await expect(overview).toContainText('验证与证据');
      await overview.locator('.codex-delivery-sub > summary', { hasText: 'app.py' }).first().click();
      await expect(overview.locator('.codex-diff-add')).toContainText('+new');
      await overview.locator('.codex-delivery-sub > summary', { hasText: 'run_command' }).click();
      await expect(overview.locator('.codex-delivery-cmd')).toContainText('python -m py_compile app.py');
      await expect(overview).toContainText('app.py syntax OK');
      await overview.locator('.codex-delivery-sub > summary', { hasText: 'read_file' }).click();
      await expect(overview).toContainText('G:/sample/alpha/app.py');
    });
} finally {
  await browser.close();
}
console.log('Workbench interactions passed:', passed);
