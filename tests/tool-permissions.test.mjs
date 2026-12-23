// @test-environment live-desktop
import { build } from "esbuild";
import { chromium } from "playwright";
import assert from "node:assert/strict";

const entry = `
  import React from 'react';
  import { createRoot } from 'react-dom/client';
  import { mockIPC, mockWindows } from '@tauri-apps/api/mocks';
  import './src/i18n';
  import i18next from 'i18next';

  localStorage.setItem('vivian-setup-guide-seen', '1');
  mockWindows('settings');
  window.__TAURI_OS_PLUGIN_INTERNALS__ = { platform: 'windows', type: 'windows' };
  const defaults = {
    category: 'web', scope: 'both', description: 'fixture', risk: 'network',
    companion_locked: false, work_locked: false,
    companion_policy: { 'fs-write': 'allow', 'fs-read': 'ask', 'read-only': 'deny' },
  };
  mockIPC(command => {
    switch (command) {
      case 'take_backup_result': return null;
      case 'is_main_api_configured': return true;
      case 'list_characters': return { characters: [] };
      case 'get_all_config': return { tools: {
        access_level: 'fs-read', disabled_tools: { companion: ['old_web'], work: [] },
      } };
      case 'list_tools': return { tools: [
        { ...defaults, name: 'web_search', disabled_keys: { companion: ['old_web'], work: [] } },
        { ...defaults, name: 'other_web' },
      ] };
      default: return [];
    }
  }, { shouldMockEvents: true });
  await i18next.changeLanguage('en');
  const { default: Settings } = await import('./src/components/ConfigWindow');
  createRoot(document.getElementById('app')).render(<Settings />);
`;

const bundle = await build({
  stdin: { contents: entry, loader: 'tsx', resolveDir: process.cwd() },
  bundle: true, format: 'esm', target: 'es2022', outdir: 'tmp', write: false,
  define: { 'process.env.NODE_ENV': '"production"' },
  loader: { '.svg': 'dataurl', '.png': 'dataurl', '.woff2': 'dataurl' },
});

const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(8000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.route("**/*",route=>route.fulfill({contentType:"text/html",body:'<div id="app"></div>'}));
  await page.goto("http://localhost/?tab=tools");
  await page.addScriptTag({type:"module",content:bundle.outputFiles.find(f=>f.path.endsWith(".js")).text});
  const select = page.getByLabel("Filter by permission");
  await select.selectOption("disabled");
  const card = page.locator(".settings-tool-card");
  await page.locator('input[placeholder*="earch"]').last().fill("web");
  await card.first().waitFor();
  assert.equal(await card.count(), 1);
  assert.match(await card.innerText(), /web_search/);
  await card.getByRole("switch").click();
  await select.selectOption("ask");
  assert.equal(await card.count(), 2);

  await page.getByText("Read · ask for writes, network and system control",{exact:true}).click();
  await page.getByText("Read only · includes files",{exact:true}).click();
  await select.selectOption("deny");
  assert.equal(await card.count(), 2);

  await page.getByText(/Work tools \(2\)/).click();
  assert.equal(await select.inputValue(), "all");
  assert.equal(await card.count(), 2);
  assert.equal(await card.getByText(/Session policy/).count(), 2);
  await page.getByRole('switch',{name:'web_search'}).click();
  await select.selectOption('disabled');
  assert.equal(await card.count(), 1);
  await page.getByText(/Companion tools \(2\)/).click();
  assert.equal(await page.getByRole('switch',{name:'web_search'}).getAttribute('aria-checked'),'true');
  assert.deepEqual(errors, []);
  console.log("tool settings: alias, enabled state, live policy and filters passed");
} finally {
  await browser.close();
}
