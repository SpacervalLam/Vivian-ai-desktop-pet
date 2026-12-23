import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { build } from 'esbuild';
import { chromium } from 'playwright';
import { packageStatus } from './helpers/pet-canvas-entry.mjs';

// Render real character artwork and a normal (non-preview) React canvas, with only
// native window and Tauri transport dependencies replaced. No desktop or network I/O.
const entry = `
  import React from 'react';
  import { createRoot } from 'react-dom/client';
  import { initializeCharacterPackages } from './src/characterPackages';
  import { setCharacterId } from './src/characterContext';
  import { ChibiPetCanvas } from './src/components/ChibiPetCanvas';
  await initializeCharacterPackages();
  setCharacterId(location.search.slice(1));
  const root = createRoot(document.getElementById('root'));
  root.render(<ChibiPetCanvas ambientMotionEnabled={false} mouseFollowMode="off" />);
  window.unmount = () => root.unmount();
`;
const built = await build({
  stdin: { contents: entry, loader: 'tsx', resolveDir: process.cwd() },
  bundle: true, write: false, format: 'esm', outfile: 'pet.js', external: ['/chibi/*'],
  plugins: [{ name: 'desktop', setup(b) {
    b.onResolve({ filter: /^@tauri-apps\/api\/|\/stores\/useAppStore$|\/hooks\/useDesktopPhysics$/ },
      ({ path }) => ({ path, namespace: 'desktop' }));
    b.onLoad({ filter: /.*/, namespace: 'desktop' }, ({ path }) => ({
      contents: path.endsWith('useAppStore') ? `
        const state = {presenceState:'online',dockState:'Off',settledBubbles:[],setDockState(){}};
        export const useAppStore=Object.assign(fn=>fn(state),{getState:()=>state});`
        : path.endsWith('useDesktopPhysics') ? 'export const useDesktopPhysics=()=>({airborne:false,error:null});'
        : `
          window.events ??= new Map();
          export const invoke=async name => name==='character_package_status'? ${packageStatus}:null;
          export const convertFileSrc=path=>'/'+path;
          export const listen=async (name,fn) => {
            window.events.set(name,fn);
            return ()=>window.events.delete(name);
          };
          export const getCurrentWindow=()=>({label:'pet',listen,onMoved:async()=>()=>{}});
          export const getAllWindows=async()=>[], currentMonitor=async()=>null;
        `,
    }));
  } }],
});
const asset = ext => built.outputFiles.find(file => file.path.endsWith(ext)).text;
const html = `<style>${asset('.css')}</style><div id="root"></div><script type="module">${asset('.js')}</script>`;
const files = new Set(JSON.parse(packageStatus).active.flatMap(({ root, manifest }) =>
  Object.keys(manifest.files).map(file => root + '/' + file)));

const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  for (const id of ['nana', 'vivian']) {
    const page = await browser.newPage({ viewport: { width: 512, height: 512 } });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/*', async route => {
      const url = new URL(route.request().url());
      if (url.hostname !== 'focus.test') return route.abort();
      if (url.pathname === '/') return route.fulfill({ contentType: 'text/html', body: html });
      const path = url.pathname.slice(1);
      if (!files.has(path)) return route.fulfill({ status: 404 });
      return route.fulfill({ contentType: 'image/webp', body: await readFile(path) });
    });
    await page.goto('http://focus.test/?' + id);
    await page.waitForFunction(() => window.events?.has('pet:focus'), null, { timeout: 6000 });
    const send = (name, payload) => page.evaluate(([name, payload]) =>
      window.events.get(name)({ payload }), [name, payload]);
    const focus = (character_id, revision, focus) =>
      send('pet:focus', { character_id, revision, since: 1800000000 + revision, focus });
    await focus(id, 1, 'reflecting');
    await focus(id, 0, 'idle');
    await focus(id === 'nana' ? 'vivian' : 'nana', 2, 'rest');
    const clip = page.locator('.pose-think .chibi-pet-native');
    await clip.waitFor({ state: 'attached', timeout: 6000 });
    const result = await clip.evaluate(async img => {
      await img.decode();
      return { src: img.src, width: img.naturalWidth, visible: getComputedStyle(img).visibility };
    });
    assert.ok(result.src.endsWith(id + '-think-animated.webp'));
    assert.ok(result.width > 0);
    assert.equal(result.visible, 'visible');
    await send('chat:waiting', { character_id: id, stream_id: 'live' });
    await focus(id, 2, 'curious');
    await page.locator('.pose-thinking').waitFor({ state: 'attached', timeout: 4000 });
    await send('chat:chunk', { character_id: id, stream_id: 'live', text: 'Hello' });
    await page.locator('.pose-talk').waitFor({ state: 'attached', timeout: 6000 });
    await page.evaluate(() => window.unmount());
    await page.waitForFunction(() => !window.events.has('pet:focus'), null, { timeout: 3000 });
    assert.equal(await page.evaluate(() => window.events.has('pet:attention')), false);
    await page.reload();
    await page.waitForFunction(() => window.events?.has('pet:attention'), null, { timeout: 6000 });
    await send('pet:attention', { posture: 'away', meeting: false });
    await send('pet:attention', { posture: 'casual', meeting: false });
    await page.locator('.pose-happy').waitFor({ state: 'attached', timeout: 5000 });
    await page.evaluate(() => window.unmount());
    await page.waitForFunction(() => !window.events.has('pet:attention'), null, { timeout: 3000 });
    assert.deepEqual(errors, []);
    await page.close();
  }
} finally {
  await browser.close();
}
console.log('Both character canvases decoded private gestures and yielded to conversation.');
