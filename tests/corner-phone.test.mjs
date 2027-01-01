// @test-requires character-packs
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { petRenderer } from './helpers/pet-renderer.mjs';

const server = await petRenderer(['deepseek', 'chatgpt', 'vivian'], `
  import React, {createRef} from 'react';
  import {createRoot} from 'react-dom/client';
  import {initializeCharacterPackages} from './src/characterPackages';
  import {setCharacterId} from './src/characterContext';
  import {ChibiPetCanvas} from './src/components/ChibiPetCanvas';
  import SkeletalRigPreview from './src/components/SkeletalRigPreview';
  import {cornerPhoneAt} from './src/chibi/cornerPhone';
  import {resolveMotion} from './src/chibi/motionRegistry';
  await initializeCharacterPackages();
  const id = new URL(location.href).searchParams.get('id');
  setCharacterId(id);
  const listeners = new Set();
  const events = new Map();
  window.send = (name, payload) => events.get(name)({ payload });
  let position = { x: -1600, y: 576 };
  const size = { width: 450, height: 450 };
  const area = { position: { x: -2560, y: -400 }, size: { width: 2560, height: 1400 } };
  window.petMonitor = { workArea: area, scaleFactor: 1.5 };
  window.petWindow = {
    label: id, listen: async (name, handler) => {
      events.set(name, handler);
      return () => events.delete(name);
    },
    outerPosition: async () => position, outerSize: async () => size,
    onMoved: async fn => { listeners.add(fn); return () => listeners.delete(fn); },
  };
  window.movePet = x => {
    position = { x, y: 576 };
    for (const fn of listeners) fn({ payload: position });
  };
  window.pick = (x, y) => cornerPhoneAt({ x, y }, size, area);
  window.resolve = name => resolveMotion(name, id).name;
  const ref = window.pet = createRef();
  createRoot(document.getElementById('root')).render(location.search.includes('character=') ? <SkeletalRigPreview /> :
    <ChibiPetCanvas ref={ref} mouseFollowMode="off" onReady={() => window.ready = true} />
  );
`, process.argv.includes('--release'));

const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const origin = await server.listen();
  const page = await browser.newPage({ viewport: { width: 300, height: 300 } });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  const open = async id => {
    await page.goto(origin + '/?id=' + id);
    await page.waitForFunction(() => window.ready && window.pet.current);
  };
  const expect = async name => {
    if (name === 'thinking') {
      const sprite = page.locator('.pose-thinking .chibi-pet-sprite');
      await page.waitForFunction(() => {
        const params = new URLSearchParams(location.search);
        return document.querySelector('.pose-thinking .chibi-pet-sprite')
          ?.style.backgroundImage.includes((params.get('id') ?? params.get('character')) + '-thinking-stages-sheet.webp');
      }, null, { timeout: 6000 });
      return sprite.evaluate(el => el.style.backgroundImage);
    }
    const clip = page.locator('.pose-' + name + ' .chibi-pet-native');
    await clip.waitFor({ state: 'attached', timeout: 6000 });
    const src = await clip.getAttribute('src');
    const corner = name.startsWith('corner-phone-');
    assert.ok(src.endsWith('-' + (corner ? 'corner-phone' : name) + '-animated.webp'));
    if (corner) assert.equal(await clip.evaluate(el => el.parentElement.style.scale), name.endsWith('right') ? '-1 1' : '');
    return src;
  };
  const transition = async () => {
    const sprite = page.locator('.pose-corner-phone-in .chibi-pet-sprite');
    await sprite.waitFor({ state: 'attached', timeout: 6000 });
    assert.match(await sprite.evaluate(el => el.style.backgroundImage), /-corner-phone-in-sheet\.webp/);
    return sprite;
  };
  await open('deepseek');
  assert.deepEqual(await page.evaluate(() => [
    pick(-2560, 576), pick(-450, 576), pick(-1600, 576), pick(-2560, -400),
    pick(-2560, 120), pick(-400, 576), pick(-2560, 700),
  ]), ['corner-phone-left', 'corner-phone-right', null, null, null, null, null]);
  await page.evaluate(() => movePet(-2560));
  await page.waitForTimeout(1200);
  await expect('idle');
  await transition();
  const left = await expect('corner-phone-left');
  await page.evaluate(() => movePet(-450));
  await transition();
  await expect('idle');
  await transition();
  assert.equal(await expect('corner-phone-right'), left);
  await page.evaluate(() => pet.current.setExpression('drag'));
  await expect('drag');
  await page.evaluate(() => pet.current.resetExpression());
  await page.waitForTimeout(3500);
  await expect('idle');
  await open('vivian');
  assert.equal(await page.evaluate(() => resolve('corner-phone-left')), 'idle');
  await open('chatgpt');
  await page.evaluate(() => pet.current.setExpression('corner-phone-right', 600));
  await transition();
  await expect('corner-phone-right');
  await transition();
  await expect('idle');
  await page.evaluate(() => pet.current.setExpression('corner-phone-left', 8000));
  await expect('corner-phone-left');
  await page.locator('.chibi-pet-sprite').dispatchEvent('mousedown', { button: 0, ctrlKey: true });
  await transition();
  await page.locator('.chibi-pet-sprite').dispatchEvent('mouseup', { button: 0, ctrlKey: true });
  await expect('idle');
  await page.evaluate(() => pet.current.setExpression('corner-phone-right', 8000));
  await expect('corner-phone-right');
  await page.evaluate(() => send('chat:waiting', { character_id: 'chatgpt', stream_id: 'reply' }));
  await expect('thinking');
  await page.evaluate(() => send('chat:chunk', { character_id: 'chatgpt', stream_id: 'reply', text: 'Hello' }));
  await expect('talk');
  // Keep the real waiting state through a deep thought, then interrupt as
  // the tail curls. Read the visible sheet position, not the director's state.
  for (const id of ['chatgpt', 'deepseek']) {
    const whale = id === 'deepseek';
    await open(id);
    await page.evaluate(character_id => send('chat:waiting', { character_id, stream_id: 'long' }), id);
    await expect('thinking');
    await page.evaluate(() => {
      window.cells = [];
      const collect = () => {
        const sprite = document.querySelector('.pose-thinking .chibi-pet-sprite');
        if (!sprite) return;
        const [x, y] = sprite.style.backgroundPosition.split(' ').map(parseFloat);
        const [cols, rows] = sprite.style.backgroundSize.split(' ').map(value => parseFloat(value) / 100);
        const index = Math.round(x * (cols - 1) / 100) + Math.round(y * (rows - 1) / 100) * cols;
        if (window.cells.at(-1) !== index) window.cells.push(index);
        requestAnimationFrame(collect);
      };
      collect();
    });
    await page.waitForFunction(start => window.cells.at(-1) >= start, whale ? 65 : 149, { timeout: 24000 });
    const cells = await page.evaluate(() => window.cells);
    const held = cells.slice(cells.findIndex(f => f >= (whale ? 19 : 76)));
    assert.ok(held.some(f => whale ? f >= 41 && f <= 64 : f >= 121 && f <= 136), 'eyes look around while waiting');
    assert.ok(held.every(f => whale ? f >= 19 && f <= 86 : f >= 61 && (f <= 84 || f >= 121)), 'no repeated lift or outro');
    await page.evaluate(character_id => send('chat:chunk', { character_id, stream_id: 'long', text: 'Hello' }), id);
    await page.locator('.pose-talk').waitFor({ timeout: 1900 });
    assert.ok(await page.evaluate(whale => window.cells.some(f => whale ? f >= 87 : f >= 137 && f < 149), whale));
  }
  const press = name => page.getByRole('button', { name }).click();
  for (const id of ['deepseek', 'chatgpt']) {
    await page.goto(origin + '/?character=' + id);
    await press('等待回复');
    await expect('thinking');
    await expect('idle');
    await press('持续思考');
    await expect('thinking');
    await page.waitForTimeout(520);
    await press('模拟收到回复');
    await expect('talk');
    await press('回到待机');
    await press('左下角刷手机');
    await transition();
    const source = await expect('corner-phone-left');
    await press('回到待机');
    await transition();
    await expect('idle');
    await press('右下角刷手机');
    const entry = await transition();
    // The blanket starts beside the feet and stays on the same side throughout the pull.
    assert.equal(await entry.evaluate(el => el.style.scale), '-1 1');
    assert.equal(await expect('corner-phone-right'), source);
    await press('回到待机');
    const exit = await transition();
    assert.equal(await exit.evaluate(el => el.style.scale), '-1 1');
    await expect('idle');
    // A partial entrance unwinds from its current position, without jumping to the seated frame.
    await press('右下角刷手机');
    await transition();
    await page.waitForTimeout(320);
    await press('回到待机');
    await page.locator('.pose-idle').waitFor({ timeout: 1200 });
  }
  assert.deepEqual(errors, []);
  console.log('Corner phone: geometry, dwell, mirrored clips, entry, full and partial exit, interruption and fallback passed.');
} finally {
  await browser.close();
  server.close();
}
