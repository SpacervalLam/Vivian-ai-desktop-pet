import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { chromium, expect } from '@playwright/test';

const { outputFiles } = await build({
  stdin: {
    resolveDir: process.cwd(), loader: 'jsx', contents: `
      import React from 'react';
      import { createRoot } from 'react-dom/client';
      import Camera from './src/components/chat/CameraCapture';
      const root = createRoot(document.getElementById('test'));
      window.show = open => root.render(<Camera open={open}
        onClose={() => window.show(false)} onCaptured={() => {}} />);
      window.show(true);
    `,
  },
  bundle: true, write: false, format: 'iife', define: { 'process.env.NODE_ENV': '"production"' },
  plugins: [{ name: 'test-language', setup(api) {
    api.onResolve({ filter: /^react-i18next$/ }, () => ({ path: 'i18n', namespace: 'fixture' }));
    api.onLoad({ filter: /.*/, namespace: 'fixture' }, () => ({
      contents: 'const t = key => key; export const useTranslation = () => ({t});',
    }));
  } }],
});
const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(4000);
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));
  await page.setContent('<div id="test"></div>');
  await page.evaluate(() => {
    window.requests = [];
    window.stopped = [];
    // No device access. Every permission grant and track is controlled by the test.
    Object.defineProperty(navigator, 'mediaDevices', { value: {
      getUserMedia: constraints => new Promise(resolve => {
        const id = requests.length;
        const stream = { id, getTracks: () => [{ stop: () => stopped.push(id) }] };
        requests.push({ constraints, grant: () => resolve(stream) });
      }),
    } });
    Object.defineProperties(HTMLVideoElement.prototype, {
      srcObject: { writable: true, value: null },
      videoWidth: { get: () => 2 }, videoHeight: { get: () => 2 },
      play: { value: async () => {} },
    });
    CanvasRenderingContext2D.prototype.drawImage = () => {};
  });
  await page.addScriptTag({ content: outputFiles[0].text });
  const grant = id => page.evaluate(i => window.requests[i].grant(), id);
  const waitCount = count => page.waitForFunction(n => window.requests.length === n, count);
  const shutter = page.locator('.chat-camera-shutter');

  await waitCount(1);
  await page.keyboard.press('Escape');
  await expect(shutter).toHaveCount(0);
  await grant(0);
  await page.waitForFunction(() => window.stopped.includes(0));

  await page.evaluate(() => window.show(true));
  await waitCount(2);
  await page.locator('.chat-camera-icon-btn').last().click();
  await waitCount(3);
  await grant(2);
  await expect(shutter).toBeEnabled();
  await grant(1);
  await page.waitForFunction(() => window.stopped.includes(1));
  assert.equal(await page.locator('video').evaluate(video => video.srcObject.id), 2);
  await shutter.click();
  await page.waitForFunction(() => window.stopped.includes(2));
  await page.locator('.chat-camera-retake-btn').click();
  await waitCount(4);
  await grant(3);
  await expect(shutter).toBeEnabled();
  assert.equal(await page.locator('video').evaluate(video => video.srcObject.id), 3);
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => window.stopped.includes(3));
  assert.deepEqual(await page.evaluate(() => window.stopped), [0, 1, 2, 3]);
  assert.deepEqual(errors, []);
  console.log('Camera preview: late grants, switching, retake and close release each simulated stream once.');
} finally {
  await browser.close();
}
