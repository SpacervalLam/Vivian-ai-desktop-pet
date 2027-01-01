// @test-environment live-desktop
import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { chromium } from 'playwright-core';

// The real call overlay and bubble with local IPC doubles. No audio devices or providers.
const bundle = await build({
  stdin: { resolveDir: process.cwd(), loader: 'tsx', contents: `
    import { createRoot } from 'react-dom/client';
    import { useState } from 'react';
    import Call from './src/components/RealtimeCallWindow';
    function App() {
      const [small, setSmall] = useState(false);
      const close = () => window.closedCall = true;
      return <Call characterId="vivian" minimized={small} onExpand={() => setSmall(false)}
        onMinimize={() => setSmall(true)} onClose={close}/>;
    }
    createRoot(document.querySelector('#root')).render(<App/>);
  ` },
  bundle: true, write: false, outfile: 'fixture.js', format: 'esm', jsx: 'automatic',
  plugins: [{ name: 'call-fixture', setup(b) {
    b.onResolve({ filter: /^@tauri-apps\/api\/|^react-i18next$|\/(ChatAvatars|characters|workSessionWindow)$/ },
      args => ({ path: args.path, namespace: 'fixture' }));
    b.onLoad({ filter: /.*/, namespace: 'fixture' }, () => ({ contents: `
      const t = key => key;
      export const useTranslation = () => ({ t });
      export const AiAvatar = () => null;
      export const characterName = () => 'Vivian';
      export const openWorkSession = async id => { window.opened = id; };
      export const invoke = (...args) => window.rpc(...args);
      export const listen = async (name, fn) => {
        window.handlers[name] = fn;
        return () => { if (window.handlers[name] === fn) delete window.handlers[name]; };
      };
    ` }));
  } }],
});

const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 375, height: 670 } });
  page.setDefaultTimeout(4500);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.setContent('<style>body{margin:0;font-family:sans-serif}#root{position:relative;height:100vh}</style><div id="root"></div>');
  await page.evaluate(() => {
    window.calls = [];
    window.handlers = {};
    window.call = { state: 'idle', call_id: '', character_id: 'vivian', muted: false, speaker_on: true };
    window.rows = ['a','b'].map(session_id => ({
      session_id, title: 'Task ' + session_id, running: true, stage: 'working', steps: 8, revision: 7,
    }));
    window.rpc = async (name, args) => {
      window.calls.push({ name, args });
      if (name === 'get_realtime_status') return { ...window.call };
      if (name === 'start_realtime_call') {
        if (args.characterId !== 'vivian') throw Error('wrong caller');
        window.call = { ...window.call, state: 'active', call_id: 'abc' };
        window.handlers['realtime:event']({ payload: { type: 'state_changed', character_id: 'vivian', state: 'active' } });
        return;
      }
      if (name === 'stop_realtime_call') {
        if (window.delayStop) {
          window.delayStop = false;
          return new Promise(resolve => { window.releaseStop = resolve; });
        }
        return;
      }
      if (args.characterId !== 'vivian' || args.callId !== 'abc') throw Error('wrong owner');
      if (name === 'realtime_work_items') return structuredClone(window.rows);
      if (name === 'set_realtime_audio') {
        if (window.deny) throw Error('audio unavailable');
        if ('muted' in args) window.call.muted = args.muted;
        if ('speakerOn' in args) window.call.speaker_on = args.speakerOn;
        return { ...window.call };
      }
      if (name === 'control_realtime_work') {
        const row = window.rows.find(r => r.session_id === args.sessionId);
        if (row.revision !== args.revision) throw Error('stale revision');
        if (args.action !== 'steer') {
          row.running = args.action === 'resume';
          row.resumable = !row.running;
          row.stage = row.running ? 'working' : 'idle';
        }
        row.revision++;
        return;
      }
      throw Error('unexpected command ' + name);
    };
  });
  await page.addStyleTag({ content: bundle.outputFiles.find(f => f.path.endsWith('.css')).text });
  await page.addScriptTag({ type: 'module', content: bundle.outputFiles.find(f => f.path.endsWith('.js')).text });
  const button = key => page.getByRole('button', { name: 'realtime.' + key, exact: true });
  const emit = (type, text, character_id = 'vivian') => page.evaluate(payload =>
    window.handlers['realtime:event']({ payload }), { type, text, character_id });
  await button('mute').click();
  await button('unmute').waitFor();
  await button('speaker_off').click();
  await button('speaker_on').waitFor();
  await page.getByTitle('realtime.minimize').click();
  await page.locator('.call-work').waitFor({ state: 'hidden' });
  await button('contact_name').click();
  await button('unmute').waitFor();
  await button('speaker_on').waitFor();
  await page.evaluate(() => { window.deny = true; });
  await button('unmute').click();
  await page.getByText('Error: audio unavailable').waitFor();
  assert.ok(await button('unmute').isVisible());
  await page.evaluate(() => { window.deny = false; });
  await button('unmute').click();
  await button('mute').waitFor();
  await emit('asr_final', 'private', 'other');
  await emit('asr_partial', 'budget 500');
  await page.getByText('budget 500', { exact: false }).waitFor();
  assert.equal(await page.getByText('private', { exact: false }).count(), 0);
  await page.locator('select').selectOption('b');
  await button('steer').click();
  await emit('asr_partial', 'budget 600');
  assert.equal(await page.locator('textarea').inputValue(), 'budget 500');
  assert.equal(await page.evaluate(() => window.calls.filter(c => c.name === 'control_realtime_work').length), 0);
  await page.locator('textarea').fill('budget 450');
  await page.evaluate(() => { window.rows.reverse(); window.handlers['coding:job']({}); });
  await page.waitForFunction(() => document.querySelector('select').options[0].value === 'b');
  await button('send').click();
  await page.getByText('realtime.sent').waitFor();
  await button('view').click();
  await page.waitForFunction(() => window.opened === 'b');
  await button('stop').click();
  await button('resume').click();
  await button('stop').waitFor();
  assert.deepEqual(await page.evaluate(() => window.calls.filter(c => c.name === 'control_realtime_work')
    .map(({ args: a }) => [a.sessionId, a.action, a.revision, a.message ?? null])),
    [['b', 'steer', 7, 'budget 450'], ['b', 'stop', 8, null], ['b', 'resume', 9, null]]);
  await page.evaluate(() => { window.rows.shift(); window.handlers['coding:done']({}); });
  await page.locator('option[value=""]').waitFor({ state: 'attached' });
  assert.equal(await button('stop').count(), 0);
  await page.locator('select').selectOption('a');
  await page.evaluate(() => { window.rows[0].stage = 'answer'; window.handlers['coding:question']({}); });
  await button('reply').waitFor();
  assert.equal(await button('steer').count(), 0);
  await page.setViewportSize({ width: 320, height: 460 });
  assert.ok(await button('hangup').isVisible());
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.evaluate(() => {
    window.delayStop = true;
    window.handlers['realtime:event']({ payload: { type: 'error', character_id: 'vivian', message: 'disconnected' } });
  });
  await button('retry').click();
  await page.waitForFunction(() => !!window.releaseStop);
  await button('hangup').click();
  await page.waitForFunction(() => window.closedCall);
  await page.evaluate(() => window.releaseStop());
  await page.waitForTimeout(350);
  assert.equal(await page.evaluate(() => window.calls.filter(c => c.name === 'start_realtime_call').length), 1);
  assert.deepEqual(errors, []);
  console.log('Realtime call routing, controls, task targeting and explicit guidance passed');
} finally {
  await browser.close();
}
