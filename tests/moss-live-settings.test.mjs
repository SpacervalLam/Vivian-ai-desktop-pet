// @test-environment live-desktop
import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { chromium } from 'playwright-core';

const bundle = await build({
  stdin: { loader: 'tsx', resolveDir: process.cwd(), contents: `
    import { createRoot } from 'react-dom/client';
    import { useState } from 'react';
    import Settings from './src/components/settings/MossLiveSettings';
    function App() {
      const [fields, set] = useState({});
      return <Settings get={(path, fallback) => fields[path] ?? fallback}
        setNested={(path, value) => set(prev => ({...prev, [path]:value}))} />;
    }
    createRoot(document.querySelector('#root')).render(<App/>);
  ` },
  bundle: true, format: 'esm', jsx: 'automatic', write: false,
  plugins: [{ name: 'mock-ipc', setup(b) {
    b.onResolve({ filter: /^@tauri-apps\/api\/core$|^react-i18next$/ }, a => ({ path: a.path, namespace: 'test' }));
    b.onLoad({ filter: /.*/, namespace: 'test' }, () => ({ contents: `
      export const useTranslation = () => ({ t: key => key });
      export const invoke = (name, args) => new Promise((resolve, reject) => {
        window.probes.push({name, args});
        window.finish = resolve;
        window.fail = reject;
      });
    ` }));
  } }],
});
const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(4000);
  await page.setContent('<div id="root"></div><script>window.probes=[]</script>');
  await page.addScriptTag({ type: 'module', content: bundle.outputFiles[0].text });
  const test = page.getByRole('button', { name: 'config.moss_test', exact: true });
  const voice = page.getByLabel('config.moss_voice', { exact: true });
  const key = page.getByLabel('MOSS Live API Key', { exact: true });
  assert.equal(await key.getAttribute('type'), 'password');
  assert.ok(await test.isDisabled());
  assert.equal(await page.getByLabel('config.moss_endpoint').inputValue(), 'wss://api.moss.cn/v1/realtime');
  assert.equal(await page.getByLabel('config.moss_model').inputValue(), 'moss-live-1.1');
  await key.fill('dummy');
  await page.getByLabel('config.moss_endpoint').fill('wss://example.invalid/custom');
  await page.getByLabel('config.moss_model').fill('snapshot');
  await page.getByText('config.moss_nuannuan').click();
  assert.equal(await voice.inputValue(), '6c3152b1-1d4f-4e49-ade3-09f447712fec');
  await voice.fill('private');
  await test.click();
  assert.deepEqual(await page.evaluate(() => window.probes), [{ name: 'test_moss_live_connection', args: {
    config: { endpoint: 'wss://example.invalid/custom', model: 'snapshot', api_key: 'dummy', voice: 'private' },
  } }]);
  assert.ok(await page.getByText('config.moss_testing').isDisabled());
  await voice.fill('changed');
  await page.evaluate(() => window.finish());
  await test.waitFor();
  assert.equal(await page.getByRole('status').count(), 0, 'stale success is hidden');
  await test.click();
  await page.evaluate(() => window.fail('HTTP 401'));
  assert.equal(await page.getByRole('alert').innerText(), 'HTTP 401');
  await page.getByText('config.moss_default').click();
  assert.equal(await voice.inputValue(), '');
  await test.click();
  await page.evaluate(() => window.finish());
  await page.getByText('config.moss_success').waitFor();
  assert.equal(await page.getByRole('alert').count(), 0);
  console.log('MOSS Live settings, draft probe, voice selection and stale response guards passed');
} finally {
  await browser.close();
}
