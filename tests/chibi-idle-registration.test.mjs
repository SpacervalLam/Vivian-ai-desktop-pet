import { packs, registry, idleFiles } from './helpers/packaged-motions.mjs';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import sharp from 'sharp';
import { bounds, faceBounds, headCenter } from '../scripts/chibi/frame-sheets/registration.mjs';

const cell = 512;
const { atlas } = JSON.parse(await readFile('src/chibi/animations.json', 'utf8'));

function readFrame(root, url, cols, index) {
  return sharp(`${root}/assets${url}`)
    .extract({ left: index % cols * cell, top: Math.floor(index / cols) * cell, width: cell, height: cell })
    .ensureAlpha().raw().toBuffer();
}

function displayedChannel(pixels, offset, channel) {
  const alpha = pixels[offset + 3];
  return channel === 3 ? alpha : Math.round(pixels[offset + channel] * alpha / 255);
}

function sameDisplayedPixels(idle, frame, label) {
  for (let i = 0; i < idle.length; i += 4) {
    if (idle[i + 3] !== frame[i + 3]) assert.fail(`${label}: silhouette changed at pixel ${i / 4}`);
    for (let c = 0; c < 3; c++) {
      const delta = displayedChannel(idle, i, c) - displayedChannel(frame, i, c);
      if (Math.abs(delta) > 1) assert.fail(`${label}: visible drawing changed at pixel ${i / 4}`);
    }
  }
}

function nearIdleDrawing(idle, frame, label) {
  let visible = 0;
  let changed = 0;
  let squares = 0;
  for (let i = 0; i < idle.length; i += 4) {
    if (!idle[i + 3] && !frame[i + 3]) continue;
    visible++;
    let largestDelta = 0;
    for (let c = 0; c < 4; c++) {
      const delta = displayedChannel(idle, i, c) - displayedChannel(frame, i, c);
      squares += delta ** 2;
      largestDelta = Math.max(largestDelta, Math.abs(delta));
    }
    if (largestDelta > 20) changed++;
  }
  // A final eyelid in-between or a calibrated antialiased turn may differ locally.
  assert(changed / visible < .02, `${label}: substantial changes stay below 2% of the visible sprite`);
  assert(Math.sqrt(squares / (visible * 4)) < 6.5, `${label}: overall drawing stays close to idle`);
}

function displayedGeometry(pixels, [dx, dy], [scale, origin]) {
  const box = bounds(pixels, cell, cell);
  const face = faceBounds(pixels, cell, cell, box);
  const head = headCenter(pixels, cell, cell, face, box);
  const toPixels = cell / 100;
  const pivot = origin * toPixels;
  const y = value => (value - pivot) * scale + pivot + dy * toPixels;
  return { top: y(box.y0), foot: y(box.y1), head: (head - cell / 2) * scale + cell / 2 + dx * toPixels };
}

function assertStablePose(rest, pose, label) {
  assert(Math.abs(pose.head - rest.head) <= 2, `${label}: stable horizontal registration`);
  assert(Math.abs(pose.foot - rest.foot) <= 1, `${label}: stable foot baseline`);
  assert(Math.abs(pose.top - rest.top) <= 5, `${label}: stable sprite height`);
}

function assertNoDetachedMatte(pixels, label) {
  const count = cell * cell;
  const supported = new Uint8Array(count);
  const queue = new Uint32Array(count);
  let end = 0;
  for (let i = 0; i < count; i++) {
    if (pixels[i * 4 + 3] < 200) continue;
    supported[i] = 1;
    queue[end++] = i;
  }
  // Thin parts of the drawing may reach past the opaque body, but still connect to it.
  for (let start = 0; start < end; start++) {
    const x = queue[start] % cell;
    const y = Math.floor(queue[start] / cell);
    for (let yy = Math.max(0, y - 1); yy <= Math.min(cell - 1, y + 1); yy++) {
      for (let xx = Math.max(0, x - 1); xx <= Math.min(cell - 1, x + 1); xx++) {
        const i = yy * cell + xx;
        if (supported[i] || !pixels[i * 4 + 3]) continue;
        supported[i] = 1;
        queue[end++] = i;
      }
    }
  }
  for (let i = 0; i < count; i++) {
    if (!supported[i] && pixels[i * 4 + 3] > 8) assert.fail(`${label}: detached translucent matte at pixel ${i}`);
  }
}

for (const { manifest: pack, root } of packs) {
  const { id } = pack;
  const [primary, ...fallbacks] = idleFiles(pack);
  const spec = registry.resolveMotion('idle', id);
  const source = registry.nativeMotion(spec, id)?.path ?? registry.frameStyle(spec, 0, id, 'left').backgroundImage;
  assert(source?.includes(primary), `${id}: renderer selects ${primary}`);
  const idle = await readFrame(root, primary, 1, 0);
  const rest = displayedGeometry(idle, [0, 0], [1, 90]);
  assert(rest.head > cell / 4 && rest.head < cell * 3 / 4, `${id}: centered idle`);
  assertNoDetachedMatte(idle, id);
  for (const path of fallbacks) {
    const fallback = await readFrame(root, path, path.endsWith('-atlas.webp') ? atlas.cols : 1, 0);
    const anchor = pack.anchors?.[path]?.[0] ?? [0, 0];
    const scale = pack.scales?.[path]?.[0] ?? [1, 90];
    assertStablePose(rest, displayedGeometry(fallback, anchor, scale), id);
    if (path.endsWith('-atlas.webp')) {
      sameDisplayedPixels(idle, fallback, id);
      assert.deepEqual(anchor, [0, 0]);
      assert.equal(scale[0], 1);
    } else nearIdleDrawing(idle, fallback, id);
  }
}
console.log('Verified the mounted idle assets and all declared fallbacks.');
