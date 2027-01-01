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
  root.render(<ChibiPetCanvas ambientMotionEnabled={false} mouseFollowMode={location.hash === '#hover' ? 'window' : 'off'} />);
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
const packs = JSON.parse(packageStatus).active;
const files = new Set(packs.flatMap(({ root, manifest }) =>
  Object.keys(manifest.files).map(file => root + '/' + file)));

const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const roles = ['nana', 'vivian', ...['chatgpt', 'claude', 'deepseek'].filter(id =>
    packs.some(pack => pack.root.endsWith('/' + id)))];
  for (const id of roles) {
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
    // The longest installed thinking exit is a full 6.8-second one-shot.
    await page.locator('.pose-talk').waitFor({ state: 'attached', timeout: 12000 });
    await page.evaluate(() => window.unmount());
    await page.waitForFunction(() => !window.events.has('pet:focus'), null, { timeout: 3000 });
    assert.equal(await page.evaluate(() => window.events.has('pet:attention')), false);
    await page.reload();
    await page.waitForFunction(() => window.events?.has('pet:attention'), null, { timeout: 6000 });
    await send('pet:attention', { posture: 'away', meeting: false });
    await send('pet:attention', { posture: 'casual', meeting: false });
    await page.locator('.pose-happy').waitFor({ state: 'attached', timeout: 5000 });
    // Advance the attention clock through real 20-second heartbeats. The
    // native clips and the canvas timer still run at normal playback speed.
    await page.reload();
    await page.waitForFunction(() => window.events?.has('pet:attention'), null, { timeout: 6000 });
    const settle = posture => page.evaluate(previous => {
      const read = performance.now.bind(performance);
      let offset = 0;
      Object.defineProperty(performance, 'now', { value: () => read() + offset });
      const attention = posture => window.events.get('pet:attention')({ payload: { posture, meeting: false } });
      for (let i = 0; i < 3; i++) {
        attention(previous);
        offset += 20_000;
      }
      attention('casual');
    }, posture);
    await settle('away');
    await page.locator('.pose-look, .pose-listen').waitFor({ state: 'attached', timeout: 5000 });
    await page.locator('.pose-happy').waitFor({ state: 'attached', timeout: 8000 });
    await page.reload();
    await page.waitForFunction(() => window.events?.has('pet:attention'), null, { timeout: 6000 });
    await settle('deep_focus');
    await page.locator('.pose-look, .pose-listen').waitFor({ state: 'attached', timeout: 5000 });
    await page.evaluate(() => window.unmount());
    await page.waitForFunction(() => !window.events.has('pet:attention'), null, { timeout: 3000 });
    // Exercise the React enter/leave handlers separately from the expression
    // unit tests. This uses the real idle timer, pose changes and role artwork.
    await page.evaluate(() => { location.hash = 'hover'; });
    await page.reload();
    await page.waitForFunction(() => window.events?.has('pet:attention'), null, { timeout: 6000 });
    const sprite = page.locator('.chibi-pet-sprite');
    await sprite.dispatchEvent('mouseover');
    await sprite.dispatchEvent('mouseout');
    await page.waitForTimeout(2500);
    assert.equal(await page.locator('.pose-idle').count(), 1, 'a passing pointer stays quiet');
    await send('pet:attention', { posture: 'casual', meeting: true });
    await sprite.dispatchEvent('mouseover');
    await page.waitForTimeout(2500);
    assert.equal(await page.locator('.pose-idle').count(), 1, 'a meeting suppresses hover reactions');
    await sprite.dispatchEvent('mouseout');
    await send('pet:attention', null);
    await sprite.dispatchEvent('mouseover');
    await page.locator('.pose-listen').waitFor({ state: 'attached', timeout: 4000 });
    await send('chat:waiting', { character_id: id, stream_id: 'hover-chat' });
    await page.locator('.pose-thinking').waitFor({ state: 'attached', timeout: 4000 });
    await page.evaluate(() => window.unmount());
    assert.deepEqual(errors, []);
    await page.close();
    console.log(id + ': welcome, focus release, hover, meeting and conversation priority passed.');
  }
} finally {
  await browser.close();
}
