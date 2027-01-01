import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { relative } from 'node:path';
import sharp from 'sharp';
import { packs, registry, idleFiles } from './helpers/packaged-motions.mjs';
import { assertSpriteSeam } from './helpers/character-assets.mjs';

function firstFrame(input, size) {
  return sharp(input).extract({ left: 0, top: 0, width: size, height: size }).ensureAlpha().raw().toBuffer();
}

function checkEntry(idle, entry, samePose, tag) {
  assert.equal(idle.length, entry.length);
  let intersection = 0, union = 0, visible = 0, squaredError = 0;
  const tint = [0, 0, 0];
  for (let i = 0; i < idle.length; i += 4) {
    const a = idle[i + 3], b = entry[i + 3];
    if (samePose && a !== b) assert.fail(`${tag}: entry silhouette changed at pixel ${i / 4}`);
    intersection += Math.min(a, b);
    union += Math.max(a, b);
    if (a <= 200 || b <= 200) continue;
    visible++;
    for (let c = 0; c < 3; c++) {
      const delta = idle[i + c] - entry[i + c];
      tint[c] += delta;
      squaredError += delta * delta;
    }
  }
  assert(visible > 0, `${tag}: empty entry`);
  if (samePose) {
    // Package sheets are encoded separately. Retain pixel-exact alpha and
    // measure RGB over visible pixels without treating codec noise as motion.
    const psnr = 10 * Math.log10(255 ** 2 * visible * 3 / squaredError);
    assert(psnr >= 34, `${tag}: idle/entry PSNR ${psnr} dB`);
  } else {
    // An animated idle has no shared keyframe. Compare footprint and colour.
    assert(intersection / union >= 0.8, `${tag}: idle and entry silhouettes diverge`);
    assert(tint.every(delta => Math.abs(delta) / visible < 16), `${tag}: entry changes palette`);
  }
}

let checked = 0;
for (const { manifest, root } of packs) {
  const { id, files } = manifest;
  const size = manifest.cell_size ?? 512;
  const sheet = registry.idleSheetSource(id);
  const idle = await firstFrame(sheet ?? root + '/assets' + idleFiles(manifest)[0], size);
  for (const name of ['edge', 'edge-bottom']) {
    const spec = registry.getMotion(name, id);
    assert(spec?.sheet, `${id}: missing ${name} sheet`);
    for (const facing of spec.directions ?? ['left']) {
      const tag = `${id}/${name}/${facing}`;
      const path = registry.sheetUrl(spec, id, facing);
      const bytes = await readFile(path);
      const key = relative(root, path).replaceAll('\\', '/');
      assert.equal(createHash('sha256').update(bytes).digest('hex'), files[key], tag);
      const meta = await sharp(bytes).metadata();
      assert.deepEqual([meta.width, meta.height, meta.hasAlpha], [spec.cols * size, spec.rows * size, true], tag);
      const entry = await firstFrame(bytes, size);
      if (key.endsWith('-edge-peek-sheet.webp')) assertSpriteSeam(idle, entry, tag);
      checkEntry(idle, entry, Boolean(sheet), tag);
      checked++;
    }
  }
}
console.log(`Edge artwork: ${checked} mounted sheets across ${packs.length} packages passed.`);
