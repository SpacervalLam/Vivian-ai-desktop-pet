import assert from 'node:assert/strict';
import path from 'node:path';
import { build } from 'esbuild';
import { chromium } from 'playwright';

// Keep the actual dynamic module boundary so a missing or delayed catalog can be simulated.
const bundle = await build({
  stdin: {
    contents: `
      import { initializeWindowLanguage } from './src/i18n/windows';
      const lite = location.search === '?lite';
      const { default: i18n, changeLanguage, setWindowLanguage } = await initializeWindowLanguage(lite);
      if (!lite) await import('./src/components/mind-inspector/pages/workbenchStrings');
      window.messages = {
        change: changeLanguage,
        read: () => [i18n.language, i18n.t('record_nav_memory')],
        details: () => i18n.t('workbench.details'),
        sync: setWindowLanguage,
      };
    `,
    resolveDir: process.cwd(),
  },
  bundle: true, format: 'esm', splitting: true, write: false, outdir: 'out',
  entryNames: 'main', chunkNames: '[name]-[hash]',
});
const modules = new Map(bundle.outputFiles.map(file => [path.basename(file.path), file.text]));
const browser = await chromium.launch({ channel: 'chrome', headless: true });
const errors = [];

async function open(language, handle, lite = false) {
  const page = await browser.newPage();
  page.setDefaultTimeout(7000);
  page.on('pageerror', error => errors.push(error.message));
  const requests = [];
  await page.route('**/*', async route => {
    const name = new URL(route.request().url()).pathname.slice(1);
    if (!name) {
      return route.fulfill({ contentType: 'text/html', body: '<script type="module" src="/main.js"></script>' });
    }
    if (!modules.has(name)) return route.abort();
    const locale = /^(en|ja)-/.exec(name)?.[1];
    if (locale) {
      requests.push(locale);
      if (await handle?.(locale)) return route.fulfill({ status: 404 });
    }
    return route.fulfill({ contentType: 'text/javascript', body: modules.get(name) });
  });
  await page.addInitScript(value => {
    if (value) localStorage.setItem('vivian-lang', value);
  }, language);
  await page.goto(lite ? 'https://language.test/?lite' : 'https://language.test/');
  await page.waitForFunction(() => window.messages);
  return { page, requests, read: () => page.evaluate(() => window.messages.read()) };
}

try {
  const lite = await open('ja', undefined, true);
  assert.deepEqual(lite.requests, [], 'a lite window never preloads the saved catalog');
  assert.deepEqual(await lite.read(), ['ja', 'record_nav_memory']);
  await lite.page.close();

  let release;
  const pending = new Promise(resolve => { release = resolve; });
  const zh = await open('', locale => locale === 'ja' ? pending : false);
  assert.deepEqual(await zh.read(), ['zh-CN', '对话']);
  assert.equal(await zh.page.evaluate(() => window.messages.details()), '运行详情');
  assert.deepEqual(zh.requests, [], 'first paint does not request unused translations');

  const request = zh.page.waitForRequest(/\/ja-[^/]+\.js$/);
  await zh.page.evaluate(() => { window.first = window.messages.change('ja'); });
  await request;
  await zh.page.evaluate(() => { window.last = window.messages.change('en'); });
  assert.equal(await zh.page.evaluate(() => localStorage.getItem('vivian-lang')), 'en');
  await zh.page.waitForFunction(() => window.messages.read()[0] === 'en');
  assert.deepEqual(await zh.read(), ['en', 'Conversations'], 'a stale request must not block the latest language');
  assert.equal(await zh.page.evaluate(() => window.messages.details()), 'Run details');
  release(false);
  await zh.page.evaluate(() => Promise.all([window.first, window.last]).then(() => null));
  assert.deepEqual(await zh.read(), ['en', 'Conversations']);
  await zh.page.evaluate(async () => {
    await window.messages.change('zh-CN');
    await window.messages.change('ja');
  });
  assert.deepEqual(await zh.read(), ['ja', '会話']);
  assert.equal(await zh.page.evaluate(() => window.messages.details()), '実行の詳細');
  await zh.page.evaluate(async () => { await window.messages.sync('en'); });
  assert.deepEqual(await zh.read(), ['en', 'Conversations']);
  assert.equal(await zh.page.evaluate(() => localStorage.getItem('vivian-lang')), 'ja', 'window sync is local');
  assert.deepEqual(zh.requests.sort(), ['en', 'ja']);
  await zh.page.close();

  for (const [language, text, requested] of [
    ['en-US', 'Conversations', ['en']],
    ['ja-JP', '会話', ['ja']],
    ['fr', '对话', []],
  ]) {
    const saved = await open(language);
    assert.deepEqual(await saved.read(), [language, text]);
    assert.deepEqual(saved.requests, requested);
    await saved.page.close();
  }

  const failure = await open('ja', locale => locale === 'ja');
  assert.deepEqual(await failure.read(), ['ja', '对话'], 'failed chunk falls back to Chinese');
  await failure.page.evaluate(async () => { await window.messages.change('en'); });
  assert.deepEqual(await failure.read(), ['en', 'Conversations']);
  assert.deepEqual(errors, []);
  console.log('Desktop locales: initial bundles, region fallback, delayed switches, cache and missing chunks passed.');
} finally {
  await browser.close();
}
