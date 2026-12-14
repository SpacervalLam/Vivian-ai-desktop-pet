import assert from 'node:assert/strict';
import sharp from 'sharp';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { discoverArtwork, validateReleaseImage, downscaleSource, RELEASE_CELL, MASTER_CELL }
  from '../scripts/compress-chibi.mjs';
import { projectRoot } from '../scripts/character-assets.mjs';

// Catch a regression that changes silhouettes or silently scales the atlas.
const pixels = Buffer.from([220, 204, 237, 255, 242, 232, 245, 127, 0, 0, 0, 0, 45, 30, 60, 255]);
const source = await sharp(pixels, { raw: { width: 2, height: 2, channels: 4 } }).png().toBuffer();
await validateReleaseImage(source, source);
const alphaChanged = Buffer.from(pixels); alphaChanged[7] = 128;
await assert.rejects(validateReleaseImage(source, await sharp(alphaChanged, { raw: { width: 2, height: 2, channels: 4 } }).png().toBuffer()), /alpha changed/);
await assert.rejects(validateReleaseImage(source, await sharp(source).resize(4, 4).png().toBuffer()), /dimensions changed/);
const darker = Buffer.from(pixels); darker[0] -= 20; darker[1] -= 20; darker[2] -= 20;
await assert.rejects(validateReleaseImage(source, await sharp(darker, { raw: { width: 2, height: 2, channels: 4 } }).png().toBuffer()), /colour error/);

// 每个角色的发布压缩语料都来自它自己的角色包：动作图集已经移出仓库，
// 发布语料只剩逐帧推进的走动、倚墙与待机图集。
const packs = ['vivian', 'nana', 'deepseek', 'claude', 'chatgpt'];
const artwork = {};
for (const id of packs) artwork[id] = discoverArtwork(join(projectRoot, 'character-packs', id, 'assets/chibi')).sort();
const all = Object.values(artwork).flat();
const sheets = all.filter(path => path.endsWith('-sheet.webp'));
assert.ok(sheets.length >= 8, `发布语料里的图集不该再缩水（${sheets.length} 张）`);
assert.equal(new Set(all).size, all.length, '每个角色的素材路径必须唯一');
assert.ok(all.every(path => !/-animated\.webp$/.test(path)), '动图不进图集压缩语料');
// Default expression atlases must ride the same release profile as the sheets.
assert.ok(all.some(path => path.endsWith('-atlas.webp')), 'atlases must be part of the release artwork corpus');
assert.ok(all.length > sheets.length, 'atlases must be part of the release artwork corpus');

if (process.argv.includes('--dist')) {
  // `package:characters` stages the release grid in tmp/character-release; compare it
  // against the 512px masters inside each package.
  let before = 0, after = 0, calibratedBefore = 0, calibratedAfter = 0;
  for (const id of packs) {
    const master = join(projectRoot, 'character-packs', id, 'assets/chibi');
    const release = join(projectRoot, 'tmp/character-release', id, 'assets/chibi');
    for (const path of artwork[id]) {
      const original = await readFile(join(master, path));
      const compressed = await readFile(join(release, path));
      // 发布图集按 RELEASE_CELL 降分辨率；画质与透明度契约相对降采样后的基准校验，
      // 母版仍保持 MASTER_CELL，前端逻辑坐标系不变。
      const baseline = await downscaleSource(original);
      const material = /claude|deepseek/.test(id) ? 'cream' : 'lavender';
      await validateReleaseImage(original, compressed, baseline, material);
      const meta = await sharp(compressed).metadata();
      assert.equal(meta.width, baseline.info.width, `${id}/${path}: release grid width`);
      assert.equal(meta.height, baseline.info.height, `${id}/${path}: release grid height`);
      assert.ok(compressed.length <= original.length, `${id}/${path}: no size increase`);
      before += original.length; after += compressed.length;
      if (id === 'nana' && path.startsWith('walk/')) { calibratedBefore += original.length; calibratedAfter += compressed.length; }
    }
  }
  assert.ok(calibratedBefore > 0, 'nana walk sheets must be part of the corpus');
  assert.ok(calibratedAfter < calibratedBefore * .35, 'Calibrated release sheets must save at least 65%');
  assert.ok(after < before, 'Release compression must reduce the overall animation payload');
  console.log(`Release sheets: ${(before/1048576).toFixed(2)} -> ${(after/1048576).toFixed(2)} MiB @ ${RELEASE_CELL}px cells (master ${MASTER_CELL}); dimensions, alpha and colour budget verified.`);
}
console.log('Chibi release compression guards passed.');
