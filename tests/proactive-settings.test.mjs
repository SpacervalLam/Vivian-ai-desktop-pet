// @test-environment live-desktop
import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { chromium } from 'playwright';

// Exercise the real settings form without reading or saving a user's config.
const entry = `
  import React from 'react';
  import { createRoot } from 'react-dom/client';
  import { mockIPC, mockWindows } from '@tauri-apps/api/mocks';
  import './src/i18n';
  import i18next from 'i18next';

  localStorage.setItem('vivian-setup-guide-seen', '1');
  mockWindows('settings');
  window.__TAURI_OS_PLUGIN_INTERNALS__ = { platform: 'windows', type: 'windows' };
  window.writes = [];
  const language = location.hash.slice(1);
  const config = {
    base: { language },
    proactive: { enabled: true, enable_social_urge_gating: true, proactivity: 0.5, enable_idle_trigger: true },
    world: { enable_inner_monologue: true },
  };
  mockIPC((command, args) => {
    switch (command) {
      case 'take_backup_result': return null;
      case 'is_main_api_configured': return true;
      case 'list_characters': return { characters: [] };
      case 'character_package_status': return { active: [], installed: [], pending: [], errors: [], warnings: [] };
      case 'get_all_config': return structuredClone(config);
      case 'list_tools': return { tools: [] };
      case 'set_config': window.writes.push([command, args.key, args.value]); return true;
      case 'save_config':
      case 'update_proactive_config': window.writes.push([command]); return true;
      default: return [];
    }
  }, { shouldMockEvents: true });
  await i18next.changeLanguage(language);
  const { default: Settings } = await import('./src/components/ConfigWindow');
  createRoot(document.getElementById('root')).render(<Settings />);
`;

const bundle = await build({
  stdin: { contents: entry, loader: 'tsx', resolveDir: process.cwd() },
  bundle: true, format: 'esm', target: 'es2022', outdir: 'tmp', write: false,
  define: { 'process.env.NODE_ENV': '"production"' },
  loader: { '.svg': 'dataurl', '.png': 'dataurl', '.woff2': 'dataurl' },
});
const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  for (const [lang, label] of [['zh', '主动度'], ['en', 'Proactivity'], ['ja', '能動度']]) {
    const page = await browser.newPage();
    page.setDefaultTimeout(8000);
    const errors = [];
    page.on('pageerror', e => errors.push(e.message));
    await page.route('**/*', route => route.fulfill({ contentType: 'text/html;charset=utf-8', body: '<div id="root"></div>' }));
    await page.goto('http://settings.test/?tab=companion#' + lang);
    await page.addScriptTag({ type: 'module', content: bundle.outputFiles.find(f => f.path.endsWith('.js')).text });
    const slider = page.getByRole('slider', { name: label, exact: true });
    assert.equal(await slider.inputValue(), '0.5');
    await slider.press('End');
    assert.equal(await slider.inputValue(), '1');
    await slider.press('Home');
    assert.equal(await slider.inputValue(), '0');
    await page.keyboard.press('Control+s');
    await page.waitForFunction(() => window.writes.some(w => w[0] === 'update_proactive_config'));
    const writes = await page.evaluate(() => window.writes);
    const relevant = writes.filter(([name, key]) => name !== 'set_config' || key.startsWith('proactive.'));
    assert.deepEqual(relevant, [
      ['set_config', 'proactive.proactivity', 0], ['save_config'], ['update_proactive_config'],
    ]);
    assert.deepEqual(errors, []);
    await page.close();
  }
  console.log('Proactive settings: three languages, full slider range, zero saved before live refresh.');
} finally {
  await browser.close();
}
