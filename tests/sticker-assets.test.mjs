import { packageIds } from './helpers/character-asset-path.mjs';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import sharp from 'sharp';

const dir = 'public/stickers';
const coreRows = JSON.parse(await fs.readFile(path.join(dir, 'catalog.json'), 'utf8'));
assert.deepEqual(coreRows, [], 'The shared catalog must stay character-free');
const rows = [];
for (const id of packageIds()) {
  const catalog = JSON.parse(await fs.readFile(path.join('character-packs', id, 'prompts/stickers.json'), 'utf8'));
  assert.ok(catalog.every(row => row.character_id === id), id);
  rows.push(...catalog);
}
assert.equal(new Set(rows.map(row => row.id)).size, rows.length);
assert.ok(rows.every(row=>typeof row.category==='string'&&row.category.length>0));
let totalBytes = 0;
const marginViolations = [];
for (const row of rows) {
  assert.equal(row.filename, `${row.id}-v${row.version}.webp`);
  assert.ok(row.id.startsWith(`${row.character_id}_`));
  const file = path.join(`character-packs/${row.character_id}/assets/stickers`, row.filename);
  const {data, info} = await sharp(file).ensureAlpha().raw().toBuffer({resolveWithObject:true});
  assert.deepEqual([info.width, info.height, info.channels], [512, 512, 4]);
  let clearPixels = 0;
  let margin = 512;
  for (let y=0; y<512; y++) for (let x=0; x<512; x++) {
    const alpha = data[(y*512+x)*4+3];
    if (alpha===0) clearPixels++;
    else margin = Math.min(margin, x, y, 511 - x, 511 - y);
  }
  if (margin < 16) marginViolations.push(`${row.id} (${margin}px)`);
  assert.ok(clearPixels>512*512*0.2, `${row.id}: transparent canvas`);
  totalBytes += (await fs.stat(file)).size;
  if (process.argv.includes('--dist')) {
    const staged = path.join('tmp/optional-resources/stickers/stickers', row.filename);
    await assert.rejects(fs.access(staged), {code:'ENOENT'});
    await assert.rejects(fs.access(path.join('dist/stickers', row.filename)), {code:'ENOENT'});
  }
}
assert.deepEqual(await fs.readdir(dir), ['catalog.json'], 'No character stickers remain in public/stickers');
const problems = [];
if (marginViolations.length) problems.push(`16px transparent margin required: ${marginViolations.join(', ')}`);
if (totalBytes >= 6 * 1024 * 1024) problems.push(`6 MiB artwork budget exceeded: ${(totalBytes / 1048576).toFixed(2)} MiB`);
assert.deepEqual(problems, [], 'Sticker artwork checks failed');
console.log(`Sticker assets: ${rows.length} transparent WebPs, ${(totalBytes/1024/1024).toFixed(2)} MB; ${process.argv.includes('--dist')?'production assets verified':'source assets verified'}.`);
