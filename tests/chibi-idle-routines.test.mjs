// @test-environment live-desktop
// @test-requires character-packs
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { petRenderer } from './helpers/pet-renderer.mjs';

const server = await petRenderer(['vivian', 'nana'], `
  import { createRoot } from 'react-dom/client';
  import { initializeCharacterPackages } from './src/characterPackages';
  import SkeletalRigPreview from './src/components/SkeletalRigPreview';
  await initializeCharacterPackages();
  createRoot(document.getElementById('root')).render(<SkeletalRigPreview />);
`, process.argv.includes('--release'));
const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const origin = await server.listen();
  const page = await browser.newPage();
  const errors = [];
  const sleepRequests = [];
  page.on('request', request => {
    if (request.url().includes('vivian-sleep-animated.webp')) sleepRequests.push(request.url());
  });
  page.on('pageerror', error => errors.push(error.message));
  page.setDefaultTimeout(10000);
  const open = async character => {
    await page.goto(`${origin}/?view=rig_preview&character=${character}`);
    await page.locator(`.chibi-pet-${character} .pose-idle`).waitFor();
  };
  const press = name => page.getByRole('button', { name, exact: true }).click();
  const motion = async (character, name) => {
    const selector = `.pose-${name} .chibi-pet-native[src$="/${character}-${name}-animated.webp"]`;
    await page.waitForFunction(selector => {
      const image = document.querySelector(selector);
      return image?.complete && image.naturalWidth > 0;
    }, selector);
    return page.locator(selector);
  };
  const wake = async () => {
    await motion('vivian', 'wake');
    await page.locator('.pose-idle').waitFor();
  };
  const spec = server.packages.find(p => p.manifest.id === 'vivian').manifest.animations.sleep;
  assert.equal(spec.hold, true);
  assert.equal(spec.loop, false);
  // The separate ground shadow keeps breathing even when the sprite holds.
  const capture = image => image.screenshot({ style: '.chibi-pet-shadow { visibility: hidden !important; }' });
  const sleep = async () => {
    await press('入睡');
    const image = await motion('vivian', 'sleep');
    const start = await capture(image);
    await page.waitForTimeout(spec.durations.reduce((sum, ms) => sum + ms, 0) + 500);
    assert(!start.equals(await capture(image)), 'sleep must advance beyond its initial frame');
    return image;
  };

  await open('vivian');
  const sleeping = await sleep();
  // Capture the composited WebP, since a canvas can return only the first frame.
  const held = await capture(sleeping);
  await page.waitForTimeout(1100);
  assert(held.equals(await capture(sleeping)), 'sleep must stay on its final frame');
  await press('回到待机');
  await wake();

  await sleep();
  await page.locator('.chibi-pet-sprite').click();
  await wake();

  // Speed up only the five-minute automatic wake timer, retaining real frame timings.
  await page.evaluate(() => {
    const original = window.setTimeout;
    window.setTimeout = (fn, ms, ...args) => original(fn, ms === 300000 ? 120 : ms, ...args);
  });
  await press('入睡');
  await motion('vivian', 'sleep');
  await wake();

  assert.equal(sleepRequests.length, 1, 'warm replays should reuse the loaded clip');
  await open('nana');
  await press('浇花');
  await motion('nana', 'tend');
  await motion('nana', 'tend-out');
  await page.locator('.pose-idle').waitFor();
  assert.deepEqual(errors, []);
  console.log('PASS: held sleep, reset/click/timer wake, Nana tend → tend-out → idle');
} finally {
  server.close();
  await browser.close();
}
