import assert from 'node:assert/strict';
import { copyFile, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { bounds, cleanMatte, faceBounds, headCenter } from '../scripts/chibi/frame-sheets/registration.mjs';

// Synthetic RGBA cells keep registration testable with an empty package directory.
const frame = new Uint8Array(9 * 10 * 4);
const pixel = (x, y, alpha) => frame.set([41, 42, 43, alpha], (y * 9 + x) * 4);
assert.throws(() => bounds(frame, 9, 10), /Empty/);
for (const dimensions of [[-1, 1], [4, 0], [1.5, 4], [9, 11]]) {
  assert.throws(() => bounds(frame, ...dimensions), /dimensions/);
}
pixel(8, 9, 1);
assert.deepEqual(bounds(frame, 9, 10), { x0: 8, x1: 8, y0: 9, y1: 9, width: 1, height: 1 });
assert.equal(headCenter(frame, 9, 10), 8);
for (let y = 0; y < 10; y++) for (let x = 3; x <= 5; x++) pixel(x, y, 255);
pixel(0, 0, 255); // accessory outside the registration rows
pixel(0, 3, 255); // one asymmetrical row must not pull the median left
pixel(1, 4, 40);  // translucent anti-aliasing, diagonally connected
pixel(8, 9, 130); // detached matte
assert.deepEqual(bounds(frame, 9, 10), { x0: 0, x1: 5, y0: 0, y1: 9, width: 6, height: 10 });
assert.deepEqual(faceBounds(frame, 9, 10), { x0: 0, x1: 5, y0: 2, y1: 5, width: 6, height: 4 });
assert.equal(headCenter(frame, 9, 10), 4);
assert.equal(cleanMatte(frame, 9, 10), frame);
assert.deepEqual([...frame.slice(-4)], [0, 0, 0, 0]);
assert.equal(frame[(4 * 9 + 1) * 4 + 3], 40);
const once = frame.slice();
cleanMatte(frame, 9, 10);
assert.deepEqual(frame, once);

const root = await mkdtemp(join(tmpdir(), 'vivian-art-'));
try {
  const script = join(root, 'scripts', 'character-assets.mjs');
  await mkdir(dirname(script));
  await copyFile('scripts/character-assets.mjs', script);
  const assets = await import(pathToFileURL(script));
  assert.deepEqual(assets.packageIds(), []);
  assert.equal(assets.characterOf('/icons/charaters/'), null);
  assert.equal(assets.characterOf('/chibi/motion/'), null);
  assert.equal(assets.characterAsset('/chibi/shared.webp'), join(root, 'public/chibi/shared.webp'));
  for (const id of ['alpha', 'alpha-beta', 'user']) {
    const pack = join(root, 'character-packs', id);
    await mkdir(join(pack, 'assets/chibi'), { recursive: true });
    await writeFile(join(pack, 'character.json'), JSON.stringify({ id }));
    await writeFile(join(pack, 'assets/chibi/alpha-beta-idle.webp'), id);
  }
  assert.deepEqual(assets.packageIds(), ['alpha', 'alpha-beta']);
  assert.equal(assets.characterOf('/chibi/alpha-beta-idle.webp'), 'alpha-beta');
  assert.equal(assets.characterOf('/icons/charaters/alpha-beta.webp'), 'alpha-beta');
  assert.equal(assets.characterOf('/chibi/motion/alpha-beta/idle.webp'), 'alpha-beta');
  assert.equal(assets.characterAsset('chibi\\alpha-beta-idle.webp'),
    join(root, 'character-packs/alpha-beta/assets/chibi/alpha-beta-idle.webp'));
  assert.equal(assets.characterAsset('/chibi/alpha-beta-missing.webp'),
    join(root, 'public/chibi/alpha-beta-missing.webp'));
  assert.equal(assets.packaged('alpha/../alpha-beta'), false);
  for (const path of ['../data', 'chibi\\..\\data', 'C:\\data', 'chibi/./alpha.webp']) {
    assert.throws(() => assets.characterAsset(path), RangeError);
  }
} finally {
  await rm(root, { recursive: true, force: true });
}
console.log('Character artwork registration, matte, package ownership and fallback passed.');
