import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { chromium } from 'playwright';

const source = 'src/components/mind-inspector/pages';
const out = 'tmp/work-slash-test';
await mkdir(out, { recursive: true });
await build({
  stdin: {
    contents: `
      import React from 'react';
      import { createRoot } from 'react-dom/client';
      import { mockIPC, mockWindows } from '@tauri-apps/api/mocks';
      import { emit } from '@tauri-apps/api/event';
      import './src/i18n';
      import i18next from 'i18next';
      import './${source}/WorkbenchPolish.css';

      const started = Date.now();
      window.sent = [];
      const todos = [];
      window.approvals = [];
      window.calls = [];
      const queue = { revision: 0, paused: false, items: [], recent_ids: [] };
      let session;
      let selectedModel;
      const showModels = new URLSearchParams(location.search).has("models");
      const commandState = () => ({
        goal: session.goal ?? null, goal_status: session.goal_status ?? null, plan: session.plan ?? null,
        plan_mode: session.plan_mode ?? false, plan_draft_index: session.plan_draft_index ?? null,
      });
      function emitTurnDone() {
        return emit('coding:turn_done', { session_id: 's1', status: session.status, command_state: commandState(),
          resume_available: session.goal_status === 'paused' });
      }
      window.finishTestGoal = () => {
        session.status = 'idle';
        session.goal_status = 'complete';
        return emitTurnDone();
      };
      mockWindows('mind-inspector');
      mockIPC((command, args) => {
        window.calls.push(command);
        switch (command) {
          case 'list_todos': return { items: [...todos] };
          case 'add_todo_item': todos.push({ ...args, completed: false, id: 'todo-1' }); return emit('todo:changed', {});
          case 'confirm_tool_execution': window.approvals.push(args.action); return true;
          case 'coding_list_sessions': return session ? [session] : [];
          case 'coding_list_available_models': return showModels ? [
            { id: 'mock-model', name: 'Orion', reasoning: { levels: ['off', 'low', 'medium', 'high', 'xhigh'], default_level: 'medium' } },
            { id: 'other-model', name: 'Atlas', reasoning: { levels: ['low', 'medium', 'high'], default_level: 'medium' } },
            { id: 'third-model', name: 'Nova', reasoning: { levels: ['low', 'medium', 'high', 'xhigh', 'max'], default_level: 'medium' } },
            { id: 'toggle', name: 'Switch', reasoning: { levels: ['off', 'on'] } },
            { id: 'fixed', name: 'Fixed', reasoning: { levels: ['on'] } },
            { id: 'unknown', name: 'Server', reasoning: { levels: [] } },
          ] : [];
          case 'select_work_model': selectedModel = args.modelId; return;
          case 'coding_set_model':
            session.model_id = args.modelId;
            return session.reasoning_level;
          case 'coding_set_reasoning_level':
            session.reasoning_level = args.level;
            return args.level;
          case 'coding_default_workspace': return 'G:/fixture';
          case 'get_work_models': return { active_id: selectedModel ?? (window.enableTestModel || showModels ? 'mock-model' : null) };
          case 'get_active_character': return { character_id: 'vivian' };
          case 'coding_new_session':
            session = { session_id: 's1', title: '', working_directory: 'G:/fixture', updated_at: started, status: 'idle',
              model_id: selectedModel, reasoning_level: args.reasoningLevel,
              permission: 'workspace_write', mode: 'standard', messages: [], history_loaded: true };
            window.readModelState = () => [selectedModel, session.model_id, session.reasoning_level];
            return session;
          case 'coding_send_message': {
            const text = args.message;
            window.sent.push(text);
            session.messages = [...session.messages, { role: 'user', content: text, timestamp: Date.now() }];
            if (text === '/goal pause') {
              session.goal_status = 'paused';
            } else if (text === '/goal resume' || text === '/goal Verify the ledger') {
              session.goal = 'Verify the ledger';
              session.goal_status = 'active';
              session.status = 'running';
              setTimeout(() => void emit('coding:user_message', { session_id: 's1', command_state: commandState() }), 0);
              return;
            } else if (text === '/plan Draft a report') {
              session.plan_mode = true;
              session.plan_draft_index = session.messages.length;
            } else if (text === '/plan approve') {
              session.plan_mode = false;
              session.plan_draft_index = null;
              session.plan = 'Review the data and draft the report.';
            }
            session.messages.push({ role: 'assistant', content: 'Command result', timestamp: Date.now() });
            session.status = 'idle';
            setTimeout(() => void emitTurnDone(), 0);
            return;
          }
          case 'coding_input_queue': return queue;
          case 'coding_session_update': return { messages: session?.messages ?? [], cursor: 0, reset: true,
            status: session?.status ?? 'idle', resume_available: session?.goal_status === 'paused',
            stats: null, pending_question: null, deliverables: [], artifacts: [],
            deliveries: [], pending_effects: [], pending_approvals: [] };
          case 'git_repo_status': return { is_repo: false };
          case 'get_pending_tool_confirmations': return [];
          default: return [];
        }
      }, { shouldMockEvents: true });
      const params = new URLSearchParams(location.search);
      await i18next.changeLanguage(params.get('language') ?? 'en');
      if (params.has('dark')) document.documentElement.dataset.theme = 'dark';
      const { default: CodeAgentPage } = await import('./${source}/CodeAgentPageNew');
      const { NavigationProvider } = await import('./${source}/../NavigationContext');
      const { WorkDeliveryCard } = await import('./${source}/WorkDeliveryCard');
      const { default: PlannerPage } = await import('./${source}/PlannerPage');
      const { default: ConfirmToast } = await import('./src/components/ConfirmToast');
      function Handoff() {
        const [route, navigate] = React.useState({ activePage: 'delivery', pageParams: {} });
        const value = React.useMemo(() => ({ ...route,
          navigateTo: (activePage, pageParams) => navigate({activePage, pageParams}),
          clearPageParams: () => navigate({ ...route, pageParams: {} }),
          setHeaderExtra: () => {},
        }), [route]);
        return <NavigationProvider value={value}>
          {route.activePage === 'code' ? <CodeAgentPage /> : route.activePage === 'planner' ? <PlannerPage /> :
            <WorkDeliveryCard artifacts={[]} deliveries={[{ id: 'result', artifact_ids: [], result: {
              summary: 'Test', artifacts: [], evidence: [], verification: [], remaining_work: ['Review changes'],
            }}]} />}
        </NavigationProvider>;
      }
      createRoot(document.getElementById('app')).render(<div className="mind-inspector-root is-work-page">
        {params.has('scroll') ?
          <ConfirmToast inline requestId={2} tool="computer_action" reason="Scroll" riskLevel="high"
            allowAlwaysScope={params.get('scope') ?? 'session'} args={{action:params.has('scope')?'click':'scroll'}} onDone={() => {}} />
          : params.has('handoff') ? <Handoff /> : params.has('review') ?
          <ConfirmToast inline requestId={1} tool="plan_task" reason="Review" riskLevel="low"
            args={{steps:[{description:'Inspect',tool_hint:'read_file'},{description:'Check'}]}} onDone={() => {}} />
          : <CodeAgentPage />}
      </div>);
    `,
    resolveDir: process.cwd(), loader: 'tsx',
  },
  outdir: out, entryNames: 'app', bundle: true, format: 'esm', target: 'es2022',
  define: { 'process.env.NODE_ENV': '"production"' }, logLevel: 'warning',
});
await writeFile(`${out}/index.html`, '<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/app.css"><style>html,body,#app,.mind-inspector-root{margin:0;width:100%;height:100%;font:14px system-ui;--scrapbook-font:system-ui}</style><div id="app"></div><script type="module" src="/app.js"></script>');
const assets = new Map(await Promise.all(['index.html', 'app.js', 'app.css']
  .map(async file => [file, await readFile(`${out}/${file}`)])));
const server = createServer((request, response) => {
  const path = new URL(request.url, 'http://localhost').pathname;
  const file = path === '/' ? 'index.html' : path.slice(1);
  const value = assets.get(file);
  if (!value) { response.writeHead(404).end(); return; }
  response.setHeader('content-type', file.endsWith('.js') ? 'text/javascript' : file.endsWith('.css') ? 'text/css' : 'text/html; charset=utf-8');
  response.end(value);
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
let browser;
try {
  browser = await chromium.launch({ channel: 'chrome', headless: true });
  const page = await browser.newPage({ viewport: { width: 1280, height: 850 } });
  page.setDefaultTimeout(8000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const origin = `http://127.0.0.1:${server.address().port}`;
  await page.goto(origin + '?review');
  const approve = page.getByRole('button', { name: /Approve plan/ });
  await approve.focus();
  assert.deepEqual((await page.locator('ol li').allTextContents()).map(text => text.trim()), ['Inspect read_file', 'Check']);
  assert.equal(await page.getByRole('button').count(), 2);
  await approve.press('Alt+a');
  assert.deepEqual(await page.evaluate(() => window.approvals), []);
  await approve.click();
  await page.waitForFunction(() => window.approvals[0] === 'allow_once');

  await page.goto(origin + '?scroll');
  await page.getByText(/Allow scrolling in this window/).waitFor();
  await page.getByRole('button', { name: /Allow for This Session/ }).click();
  await page.waitForFunction(() => window.approvals[0] === 'allow_always');

  await page.goto(origin + '?scroll&scope=task');
  await page.getByRole('button', { name: /Allow for task/ }).click();
  await page.waitForFunction(() => window.approvals[0] === 'allow_always');

  await page.goto(origin + '?scroll&scope=once');
  const singleInput = page.getByRole('button', { name: /Allow Once/i });
  await singleInput.focus();
  assert.equal(await page.getByRole('button').count(), 2);
  await singleInput.press('Alt+a');
  assert.deepEqual(await page.evaluate(() => window.approvals), []);
  await singleInput.click();
  await page.waitForFunction(() => window.approvals[0] === 'allow_once');

  await page.goto(origin + '?handoff');
  await page.locator('summary').first().click();
  await page.getByRole('button', { name: 'Add to to-dos' }).click();
  assert.equal(await page.locator('[role=dialog] input').first().inputValue(), 'Review changes');
  assert.equal(await page.evaluate(() => window.calls.includes('add_todo_item')), false);
  await page.locator('.rec-dialog-foot .is-primary').click();
  await page.getByRole('button', { name: 'Plan in workbench' }).click();
  const insert = page.getByRole('button', { name: 'Insert plan draft' });
  const draft = page.locator('.codex-composer-editor');
  await draft.fill('Keep this draft');
  assert.equal(await insert.isDisabled(), true);
  await draft.fill('');
  await insert.click();
  await page.waitForFunction(() => document.querySelector('.codex-composer-editor').textContent.includes('/plan “Review changes”'));
  assert.deepEqual(await page.evaluate(() => window.sent), []);
  await draft.fill('');
  await page.goto(origin);
  const editor = page.locator('.codex-composer-editor');
  const menu = page.locator('.codex-slash-panel');
  await page.getByRole('button', { name: 'Slash commands', exact: true }).click();
  await menu.waitFor();
  assert.equal(await menu.locator('header').count(), 0);
  assert.equal(await menu.getByRole('option').count(), 19);
  assert.equal(await editor.getAttribute('aria-activedescendant'), 'work-slash-options-0');
  await editor.press('ArrowDown');
  assert.equal(await editor.getAttribute('aria-activedescendant'), 'work-slash-options-1');
  await editor.press('Tab');
  await menu.waitFor({ state: 'hidden' });
  await page.waitForFunction(() => document.querySelector('.codex-composer-editor').textContent.startsWith('/plan'));
  assert.deepEqual(await page.evaluate(() => window.sent), []);

  const beforeSearch = await page.evaluate(() => window.calls.filter(call => call === 'get_work_models' || call === 'coding_send_message').length);
  for (const search of ['/g', '/fo', '/perm', '/mcp', '/reasoning']) {
    await editor.fill(search);
    await menu.getByRole('option').first().waitFor({ timeout: 3500 }).catch(async error => {
      throw new Error(`Filtering ${search}: editor=${await editor.innerText()} menu=${await menu.count()} errors=${errors.join(', ')}`, { cause: error });
    });
  }
  assert.equal(await page.evaluate(() => window.calls.filter(call => call === 'get_work_models' || call === 'coding_send_message').length), beforeSearch);

  // IME Enter ends composition without selecting a command or submitting the draft.
  await editor.fill('/goal');
  await menu.waitFor();
  await editor.dispatchEvent('compositionstart');
  await editor.dispatchEvent('keydown', { key: 'Enter', isComposing: true });
  assert.deepEqual(await page.evaluate(() => window.sent), []);
  await editor.dispatchEvent('compositionend');
  await editor.press('Space');
  await menu.getByRole('option', { name: /\/goal pause/ }).waitFor();
  await menu.getByRole('option', { name: /\/goal status/ }).click();
  await editor.press('Enter');
  await page.waitForFunction(() => window.sent.length === 1);
  assert.deepEqual(await page.evaluate(() => window.sent), ['/goal status']);
  await page.getByRole('button', { name: 'Slash commands', exact: true }).waitFor();

  const model = page.locator('.codex-model-dropdown button').first();
  await editor.fill('/reasoning');
  await editor.press('Enter');
  assert.equal(await model.getAttribute('aria-expanded'), 'true');
  assert.deepEqual(await page.evaluate(() => window.sent), ['/goal status']);

  await editor.fill('/gozzz');
  await menu.getByRole('status').waitFor();
  await editor.press('Escape');
  await menu.waitFor({ state: 'hidden' });
  assert.equal(await editor.innerText(), '/gozzz');

  await page.evaluate(() => { window.enableTestModel = true; });
  await editor.fill('/goal Verify the ledger');
  await editor.press('Enter');
  const goalRow = page.locator('.codex-goalplan-bar');
  await goalRow.getByText('Verify the ledger', { exact: true }).waitFor();
  await goalRow.getByRole('button', { name: 'Pause', exact: true }).click();
  await goalRow.getByText('Paused', { exact: true }).waitFor();
  await goalRow.getByRole('button', { name: 'Resume goal', exact: true }).click();
  await goalRow.getByRole('button', { name: 'Pause', exact: true }).waitFor();
  await page.evaluate(() => window.finishTestGoal());
  await goalRow.getByText('Completed', { exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.sent.slice(-3)), ['/goal Verify the ledger', '/goal pause', '/goal resume']);

  await editor.fill('/plan Draft a report');
  await editor.press('Enter');
  await goalRow.getByText('Ready for approval', { exact: true }).waitFor();
  await goalRow.getByRole('button', { name: /approve/i }).click();
  await goalRow.getByText(/Review the data and draft the report/).waitFor();
  assert.deepEqual(await page.evaluate(() => window.sent.slice(-2)), ['/plan Draft a report', '/plan approve']);

  await page.setViewportSize({ width: 400, height: 600 });
  await page.goto(`${origin}/?language=ja&dark`);
  await editor.fill('/');
  await menu.waitFor();
  assert.equal(await menu.getByRole('option').count(), 19);
  const bounds = await menu.boundingBox();
  assert.ok(bounds.x >= 0 && bounds.y >= 0 && bounds.x + bounds.width <= 400 && bounds.y + bounds.height <= 600,
    JSON.stringify(bounds));
  await editor.press('ArrowUp');
  assert.ok(await menu.locator('.codex-slash-list').evaluate(element => element.scrollTop > 0));
  await page.locator('body').click({ position: { x: 1, y: 1 } });
  await menu.waitFor({ state: 'hidden' });
  await page.goto(`${origin}/?dark&models`);
  const modelTrigger = page.getByRole('button', { name: 'Model', exact: true });
  await modelTrigger.click();
  const reasoning = page.getByRole('dialog', { name: 'Reasoning level' });
  await reasoning.waitFor();
  const slider = reasoning.getByRole('slider', { name: 'Reasoning level' });
  assert.equal(await slider.getAttribute('aria-valuetext'), 'Auto');
  assert.equal(await slider.inputValue(), '2');
  await slider.press('ArrowRight');
  assert.equal(await slider.getAttribute('aria-valuetext'), 'High');
  await slider.press('ArrowLeft');
  assert.equal(await slider.getAttribute('aria-valuetext'), 'Medium');
  await reasoning.getByRole('button', { name: 'Reset reasoning level' }).click();
  assert.equal(await slider.getAttribute('aria-valuetext'), 'Auto');
  assert.equal(await slider.inputValue(), '2');
  await slider.fill('2');
  assert.equal(await slider.inputValue(), '2');
  await slider.fill('3');
  assert.equal(await slider.getAttribute('aria-valuetext'), 'High');
  if (process.env.VIVIAN_SLASH_SCREENSHOTS) {
    await page.screenshot({ path: `${process.env.VIVIAN_SLASH_SCREENSHOTS}/work-reasoning-picker.png` });
  }
  await reasoning.getByRole('button', { name: 'Orion' }).click();
  const models = page.getByRole('dialog', { name: 'Choose model' });
  assert.equal(await models.getByRole('button', { name: 'Orion' }).getAttribute('aria-pressed'), 'true');
  const modelBounds = await models.boundingBox();
  assert.ok(modelBounds.x >= 0 && modelBounds.y >= 0 && modelBounds.x + modelBounds.width <= 400);
  if (process.env.VIVIAN_SLASH_SCREENSHOTS) {
    await page.screenshot({ path: `${process.env.VIVIAN_SLASH_SCREENSHOTS}/work-model-picker.png` });
  }
  await models.getByRole('button', { name: 'Atlas' }).click();
  await reasoning.getByRole('button', { name: 'Atlas' }).waitFor();
  assert.equal(await slider.getAttribute('aria-valuetext'), 'High');
  assert.equal(await slider.getAttribute('max'), '2');
  const selectModel = async (from, to) => {
    await reasoning.getByRole('button', { name: from }).click();
    await models.getByRole('button', { name: to }).click();
    await reasoning.getByRole('button', { name: to }).waitFor();
  };
  await selectModel('Atlas', 'Nova');
  assert.equal(await slider.getAttribute('max'), '4');
  await slider.press('Home');
  assert.equal(await slider.getAttribute('aria-valuetext'), 'Low');
  await slider.press('End');
  assert.equal(await slider.getAttribute('aria-valuetext'), 'Max');
  await selectModel('Nova', 'Atlas');
  assert.equal(await slider.getAttribute('aria-valuetext'), 'Auto');
  await selectModel('Atlas', 'Switch');
  await slider.press('Home');
  assert.equal(await slider.getAttribute('aria-valuetext'), 'Off');
  await slider.press('End');
  assert.equal(await slider.getAttribute('aria-valuetext'), 'On');
  await selectModel('Switch', 'Fixed');
  assert.equal(await slider.count(), 0);
  assert.equal(await reasoning.locator('.codex-model-picker-level').innerText(), 'On');
  await selectModel('Fixed', 'Server');
  assert.equal(await slider.count(), 0);
  assert.equal(await reasoning.locator('.codex-model-picker-level').innerText(), 'Auto');
  await reasoning.getByRole('button', { name: 'Server' }).press('Escape');
  assert.equal(await modelTrigger.getAttribute('aria-expanded'), 'false');
  await modelTrigger.click();
  await selectModel('Server', 'Nova');
  await slider.press('Home');
  await slider.press('Escape');
  await editor.fill('/goal status');
  await editor.press('Enter');
  await page.waitForFunction(() => window.sent.length === 1);
  assert.deepEqual(await page.evaluate(() => window.readModelState()), ['third-model', 'third-model', 'low']);
  await modelTrigger.click();
  await slider.press('ArrowRight');
  await selectModel('Nova', 'Atlas');
  assert.deepEqual(await page.evaluate(() => window.readModelState()), ['third-model', 'other-model', 'medium']);
  await slider.press('Escape');
  assert.deepEqual(errors, []);
  console.log('Work slash menu passed in desktop light and narrow dark layouts, including IME, keyboard, arguments and no-model routing.');
  if (process.env.VIVIAN_SLASH_SCREENSHOTS) {
    await editor.fill('/'); await menu.waitFor();
    await page.screenshot({ path: `${process.env.VIVIAN_SLASH_SCREENSHOTS}/work-slash-narrow.png` });
    await page.setViewportSize({ width: 1280, height: 850 });
    await page.goto(`${origin}/?language=zh&dark&models`);
    const zhTrigger = page.getByRole('button', { name: '模型', exact: true });
    await zhTrigger.click();
    const zhReasoning = page.getByRole('dialog', { name: '推理等级' });
    await zhReasoning.waitFor();
    await zhReasoning.getByRole('slider', { name: '推理等级' }).fill('1');
    await zhReasoning.getByRole('slider', { name: '推理等级' }).fill('2');
    await page.screenshot({ path: `${process.env.VIVIAN_SLASH_SCREENSHOTS}/work-reasoning-desktop-dark.png` });
    await zhReasoning.getByRole('button', { name: 'Orion' }).click();
    await page.getByRole('dialog', { name: '选择模型' }).waitFor();
    await page.screenshot({ path: `${process.env.VIVIAN_SLASH_SCREENSHOTS}/work-models-desktop-dark.png` });
    await page.goto(`${origin}/?language=zh&models`);
    await page.getByRole('button', { name: '模型', exact: true }).click();
    const zhLightReasoning = page.getByRole('dialog', { name: '推理等级' });
    await zhLightReasoning.waitFor();
    await zhLightReasoning.getByRole('slider', { name: '推理等级' }).fill('1');
    await zhLightReasoning.getByRole('slider', { name: '推理等级' }).fill('2');
    await page.screenshot({ path: `${process.env.VIVIAN_SLASH_SCREENSHOTS}/work-reasoning-desktop-light.png` });
    await zhLightReasoning.getByRole('button', { name: 'Orion' }).click();
    await page.getByRole('dialog', { name: '选择模型' }).waitFor();
    await page.screenshot({ path: `${process.env.VIVIAN_SLASH_SCREENSHOTS}/work-models-desktop-light.png` });
  }
} finally {
  await browser?.close();
  server.close();
}
