import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { build } from 'esbuild';
import { chromium } from 'playwright';
import { characterAssetPath } from './helpers/character-asset-path.mjs';

const release = process.argv.includes('--release');
const releaseRoot = release ? 'tmp/character-release/vivian' : 'character-packs/vivian';
const releaseReport = release ? JSON.parse(await readFile('tmp/character-vivian-compression.json', 'utf8')) : null;
const packages = [{ manifest: JSON.parse(await readFile(`${releaseRoot}/character.json`, 'utf8')), root: 'vivian' }];
const packageStatus = { active: packages, installed: packages.map(pkg => pkg.manifest) };

// Native playback is a DOM contract, not a file contract: `tests/chibi-native-loops`
// proves the WebPs are self-consistent with the manifest, this proves the canvas
// actually swaps to them, decodes them and restarts the same clip on a re-trigger.
const built = await build({ stdin: { contents: `
import React,{createRef} from 'react';import {createRoot} from 'react-dom/client';
import {initializeCharacterPackages} from './src/characterPackages';import {setCharacterId} from './src/characterContext';
import {ChibiPetCanvas} from './src/components/ChibiPetCanvas';
await initializeCharacterPackages();setCharacterId(new URL(location.href).searchParams.get('id'));
const ref=createRef();window.pet=ref;
createRoot(document.getElementById('root')).render(<ChibiPetCanvas ref={ref} previewMode ambientMotionEnabled={false} mouseFollowMode='off' onReady={()=>window.ready=true}/>);
`, loader: 'tsx', resolveDir: process.cwd() }, bundle: true, write: false, format: 'esm', outfile: 'renderer.js', external: ['/chibi/*'], plugins: [{ name: 'native-fixture', setup(b) {
  b.onResolve({ filter: /^@tauri-apps\/api\// }, args => ({ path: args.path, namespace: 'native' }));
  b.onLoad({ filter: /.*/, namespace: 'native' }, () => ({ contents: `export const invoke=async name=>name==='character_package_status'?${JSON.stringify(packageStatus)}:null;export const convertFileSrc=path=>'http://native-playback.test/'+path;export const listen=async()=>()=>{};export const getCurrentWindow=()=>({label:'test'});export const getAllWindows=async()=>[];export const currentMonitor=async()=>null;` }));
  b.onResolve({ filter: /\/stores\/useAppStore$/ }, () => ({ path: 'store', namespace: 'state' }));
  b.onLoad({ filter: /.*/, namespace: 'state' }, () => ({ contents: `const state={presenceState:'online',dockState:'Off',settledBubbles:[]};export const useAppStore=Object.assign(fn=>fn(state),{getState:()=>state});` }));
  b.onResolve({ filter: /\/hooks\/useDesktopPhysics$/ }, () => ({ path: 'physics', namespace: 'physics' }));
  b.onLoad({ filter: /.*/, namespace: 'physics' }, () => ({ contents: `export const useDesktopPhysics=()=>({airborne:false,error:null});` }));
} }] });
const js = built.outputFiles.find(file => file.path.endsWith('.js')).text;
const css = built.outputFiles.find(file => file.path.endsWith('.css')).text;
const manifest = JSON.parse(await readFile('src/chibi/nativeMotions.json', 'utf8')).entries;
const clip = (motion, direction = '') => manifest.find(row => row.character === 'vivian' && row.motion === motion && (row.direction ?? '') === direction);

const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 512, height: 512 } });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.route('http://native-playback.test/**', async route => {
    const url = new URL(route.request().url());
    if (url.pathname.startsWith('/vivian/assets/')) {
      return route.fulfill({ contentType: 'image/webp', body: await readFile(releaseRoot + url.pathname.slice('/vivian'.length)) });
    }
    if (url.pathname.startsWith('/chibi/')) {
      if (release) return route.fulfill({ status: 404 });
      const body = await readFile(characterAssetPath('public' + url.pathname)).catch(error => {
        if (error.code === 'ENOENT') return null;
        throw error;
      });
      return route.fulfill(body ? { contentType: 'image/webp', body } : { status: 404 });
    }
    return route.fulfill({ contentType: 'text/html', body: `<style>body{margin:0;background:#efedf4}${css}</style><div id="root"></div><script type="module">${js}</script>` });
  });
  await page.goto('http://native-playback.test/?id=vivian');
  await page.waitForFunction(() => window.ready && window.pet.current);

  // Only the continuous rest curves share the low-rate clock. A paused
  // CSS animation must still advance, and honor live reduced-motion changes.
  const restTimes = () => page.evaluate(() => document.getAnimations()
    .filter(a => /^chibi-(life-|shadow-breathe)/.test(a.animationName))
    .map(a => [a.playState, a.currentTime]));
  const before = await restTimes();
  assert.equal(before.length, 3);
  assert.ok(before.every(([state]) => state === 'paused'));
  await page.waitForTimeout(300);
  const after = await restTimes();
  assert.equal(after.length, 3);
  assert.ok(after.every(([, time]) => time > before[0][1] && time === after[0][1]));
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.waitForFunction(() => !document.getAnimations().some(a => /^chibi-(life-|shadow-breathe)/.test(a.animationName)));
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.waitForFunction(() => document.getAnimations().some(a => a.animationName === 'chibi-life-breath' && a.currentTime > 0));

  // Guide flights use the movement handle, including packs with no float atlas.
  await page.evaluate(async () => {
    window.stopFlight = await window.pet.current.startVerticalMove();
    if (!window.stopFlight) throw new Error('Could not start the native float motion');
  });
  await page.waitForFunction(() => {
    const image = document.querySelector('.chibi-pet-native');
    return image?.src.includes('float-animated.webp') && image.naturalWidth > 0;
  }, undefined, { timeout: 5000 });
  await page.evaluate(() => window.stopFlight());
  await page.waitForFunction(() => !document.querySelector('.chibi-pet-native'));

  await page.locator('.chibi-pose-blink[data-artwork-ready="true"]').waitFor({ state: 'attached' });
  const blink = await page.evaluate(() => {
    window.pet.current.previewBlink();
    const overlay = document.querySelector('.chibi-pose-blink');
    const strip = overlay.querySelector('.chibi-pose-blink-strip');
    const [animation] = strip.getAnimations();
    const duration = animation.effect.getComputedTiming().duration;
    animation.pause();
    const samples = [0, 48, 88, 128, 192, 248, 300].map(time => {
      animation.currentTime = time;
      const style = getComputedStyle(strip);
      return {
        visible: style.visibility === 'visible',
        offset: new DOMMatrixReadOnly(style.transform).e,
      };
    });
    animation.play();
    return { duration, samples, artwork: strip.getAttribute('href') };
  });
  assert.equal(blink.duration, 320);
  assert.match(blink.artwork, /vivian-blink-eyes\.webp$/);
  assert.deepEqual(blink.samples.map(sample => sample.visible), [false, true, true, true, true, true, false]);
  assert.deepEqual(blink.samples.map(sample => sample.offset), [0, 0, -168, -336, -504, -672, 0]);
  await page.waitForFunction(() => !document.querySelector('.chibi-pose-blink.is-blinking'), null, { timeout: 1000 });

  const probe = async (expression, waitMs = 260) => {
    await page.evaluate(name => window.pet.current.setExpression(name), expression);
    await page.waitForTimeout(waitMs);
    return page.evaluate(() => {
      const sprite = document.querySelector('.chibi-pet-sprite');
      const native = sprite.querySelector('.chibi-pet-native');
      return {
        background: sprite.style.backgroundImage,
        transform: sprite.style.transform,
        src: native?.getAttribute('src') ?? null,
        loaded: native ? native.complete && native.naturalWidth : 0,
        width: native?.naturalWidth ?? 0,
        tag: native?.dataset.probe ?? null,
      };
    });
  };

  for (const motion of ['happy', 'look']) {
    const row = clip(motion);
    assert.ok(row, `vivian/${motion}: 清单里有原生动图`);
    const state = await probe(motion);
    assert.equal(state.background, 'none', `vivian/${motion}: 原生播放时不再挂图集背景`);
    assert.ok(state.src?.includes(`${motion}-animated.webp`), `vivian/${motion}: 播放的是 ${state.src}`);
    assert.ok(state.loaded > 0, `vivian/${motion}: 浏览器成功解码动图（naturalWidth=${state.width}）`);
    const file = releaseReport?.files.find(file => `/chibi/${file.path}` === row.path);
    const width = file?.compressed ? file.width : row.cell + 2 * (row.pad ?? 0);
    assert.equal(state.width, width, `vivian/${motion}: 解码尺寸等于发布画布`);
  }

  // 同一动作连播：浏览器只在 src 变化时从头播，所以节点必须被重挂（key 自增）。
  const first = await probe('happy');
  await page.evaluate(() => { document.querySelector('.chibi-pet-native').dataset.probe = 'first'; });
  const second = await probe('happy');
  assert.equal(second.src, first.src, 'vivian/happy: 连播仍是同一张动图');
  assert.equal(second.tag, null, 'vivian/happy: 连播重挂了 <img>，动画从头开始而不是停在末帧');

  // 单帧插画：没有帧序列，但仍然是一次原生挂载（静图），不能因为 frames===1 就掉回图集。
  const clipboard = await probe('clipboard', 60);
  assert.ok(clipboard.src?.includes('clipboard-animated.webp'), `vivian/clipboard: 播放的是 ${clipboard.src}`);
  assert.ok(clipboard.loaded > 0, 'vivian/clipboard: 静图解码成功');

  // 入睡是 hold：一次性动图播完停在末帧，超过片段时长后节点必须还在，
  // 不能回落图集、也不能自己从头再播一遍。
  const sleepRow = clip('sleep');
  const sleepState = await probe('sleep');
  assert.ok(sleepState.src?.includes('sleep-animated.webp'), `vivian/sleep: 播放的是 ${sleepState.src}`);
  await page.evaluate(() => { document.querySelector('.chibi-pet-native').dataset.probe = 'sleep'; });
  await page.waitForTimeout(sleepRow.durationMs + 400);
  const held = await page.evaluate(() => {
    const native = document.querySelector('.chibi-pet-native');
    return { tag: native?.dataset.probe ?? null, src: native?.getAttribute('src') ?? null };
  });
  assert.equal(held.tag, 'sleep', 'vivian/sleep: 播完停在末帧（节点没有被重挂，也没有被移除）');

  // 忙碌退场：完整退场走预烤倒放，半途退场没有对应素材只能回图集。
  // 等「掏出手机」整段演完、切到看手机的循环再收，才是 offset===0 的完整退场。
  await page.evaluate(() => window.pet.current.setExpression('idle'));
  await page.waitForTimeout(150);
  const busyIn = await page.evaluate(async () => {
    window.pet.current.startBusy();
    const deadline = Date.now() + 6000;
    let src = null;
    while (Date.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, 50));
      src = document.querySelector('.chibi-pet-native')?.getAttribute('src') ?? null;
      if (src?.includes('busy-loop')) break;
    }
    return src;
  });
  assert.ok(busyIn?.includes('busy-loop-animated.webp'), `vivian/busy: 进场演完切到看手机循环（${busyIn}）`);
  const busyOut = await page.evaluate(async () => {
    window.pet.current.stopBusy();
    const deadline = Date.now() + 3000;
    let src = null;
    while (Date.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, 50));
      const sprite = document.querySelector('.chibi-pet-sprite');
      src = sprite?.style.backgroundImage ?? null;
      if (!document.querySelector('.chibi-pet-native') && src?.includes('busy-in-sheet.webp')) break;
    }
    return src;
  });
  assert.ok(busyOut?.includes('busy-in-sheet.webp'), `vivian/busy-in: 退场倒放共用进场图集（${busyOut}）`);

  await page.waitForFunction(() => !document.querySelector('.chibi-pet-native'), { timeout: 8000 });

  const idle = await page.evaluate(() => {
    const sprite = document.querySelector('.chibi-pet-sprite');
    return { native: Boolean(sprite.querySelector('.chibi-pet-native')),
      background: sprite.style.backgroundImage || getComputedStyle(sprite).backgroundImage };
  });
  assert.equal(idle.native, false, 'vivian: 回到待机后动图节点被移除');
  assert.match(idle.background, /-sheet\.webp|atlas\.webp/, `vivian: 待机回到图集通道（${idle.background}）`);
  assert.deepEqual(errors, [], 'renderer threw no page errors');
  console.log('Chibi playback: measured intermediate blink frames, native clips decode and restart, holds and sheet fallbacks stay intact.');
} finally {
  await browser.close();
}
