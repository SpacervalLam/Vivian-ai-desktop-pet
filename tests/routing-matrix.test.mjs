import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { build } from 'esbuild';
import { chromium } from 'playwright-core';

const bundle = await build({
  stdin: {
    resolveDir: process.cwd(), loader: 'tsx',
    contents: `
      import React from 'react';
      import { createRoot } from 'react-dom/client';
      import { RoutingMatrix, previewTask } from './src/components/settings/RoutingMatrix';
      import { ROUTING_TASKS } from './src/components/settings/ModelSettings';
      const data = { 'ai.model': 'main' };
      for (const [prefix, model] of Object.entries({
        'routing_matrix.memory': 'memory-task',
        'routing_tiers.memory': 'memory-tier',
        'routing_matrix.reasoning': 'executor',
        'routing_tiers.computer_use': 'desktop',
        'routing_matrix.work_agent': 'configured-work',
      })) {
        data[prefix + '.model'] = model;
        data[prefix + '.endpoint'] = 'https://example.invalid';
      }
      const props = {
        t: key => key.replace('config.routing_', ''),
        read: path => data[path] ?? '', enabled: true, status: {},
        activeWork: {model: 'selected-work', endpoint: 'https://example.invalid'},
        fields: path => <output>{path}</output>
      };
      window.preview = (id, enabled) => previewTask(ROUTING_TASKS.find(t => t.taskType === id), {...props, enabled}).model;
      createRoot(document.getElementById('root')).render(<RoutingMatrix {...props}/>);
    `,
  },
  bundle: true, write: false, format: 'iife',
});
const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 340, height: 760 } });
  await page.setContent('<div id="root"></div>');
  await page.addStyleTag({ path: 'src/components/settings/SettingsWindow.css' });
  await page.addScriptTag({ content: bundle.outputFiles[0].text });
  const search = page.getByRole('searchbox');
  await search.waitFor();
  const catalog = JSON.parse(readFileSync('src-tauri/prompts/routing/task_catalog.json', 'utf8'));
  assert.equal(await page.locator('section .settings-routing-group').count(), catalog.tiers.length);
  assert.deepEqual(await page.evaluate(() => [
    preview('query_rewrite', true), preview('consolidation', true), preview('work_agent', true),
    preview('computer_use', true), preview('computer_use', false), preview('work_agent', false),
    preview('persona_evolution', true),
  ]), ['memory-task', 'memory-tier', 'selected-work', 'desktop', 'main', 'selected-work', 'executor']);
  await search.fill('desktop');
  await page.getByRole('button', { name: /tier_computer_use/ }).click();
  assert.equal(await page.locator('output').innerText(), 'routing_tiers.computer_use');
  await search.fill('query_rewrite');
  await page.getByRole('button', { name: /query_rewrite/ }).click();
  assert.equal(await page.locator('output').innerText(), 'routing_matrix.query_rewrite');
  await search.fill('');
  await page.getByRole('checkbox').check();
  assert.equal(await page.locator('.route-editor').count(), 3);
  await page.getByRole('button', { name: /tier_execution/ }).click();
  assert.equal(await page.locator('output').innerText(), 'routing_matrix.reasoning');
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  await search.fill('no-matches');
  await page.getByRole('status').waitFor();
  console.log('Routing matrix preview, legacy overrides, search, filters and narrow layout passed.');
} finally {
  await browser.close();
}
