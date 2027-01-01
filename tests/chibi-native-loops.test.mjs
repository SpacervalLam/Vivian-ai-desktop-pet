import { packs, registry as renderer } from './helpers/packaged-motions.mjs';
import { relative } from 'node:path';
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {createHash} from 'node:crypto';
import sharp from 'sharp';

const registry=await readFile('src/chibi/motionRegistry.ts','utf8');
const canvas=await readFile('src/components/ChibiPetCanvas.tsx','utf8');

// 渲染端不再维护「哪些动作能原生播放」的白名单：清单里有条目就整段交给浏览器，
// 所以清单、文件与逐帧时长三者必须自洽，这条测试就是那道闸。
assert.ok(!/NATIVE_LOOP_MOTIONS/.test(canvas),'ChibiPetCanvas 不再硬编码原生动作白名单');
assert.match(registry, /export function nativeMotion\(/, 'motionRegistry 暴露原生动画查询');
assert.match(canvas, /nativeMotion\(activeSpec/, '渲染端按清单查询原生动画');

/**
 * 帧数、格位与总时长直接从 RIFF 块读，浏览器播的就是这些数字。
 *
 * @param {Buffer} buffer
 */
function animationInfo(buffer){
 assert.equal(buffer.toString('ascii',0,4),'RIFF','WebP 容器');
 assert.equal(buffer.toString('ascii',8,12),'WEBP','WebP 负载');
 const durations=[];
 let size=null;
 let loop=null;
 let offset=12;
 while(offset+8<=buffer.length){
  const chunk=buffer.toString('ascii',offset,offset+4);
  const length=buffer.readUInt32LE(offset+4);
  const payload=offset+8;
  if(chunk==='VP8X')size=[buffer.readUIntLE(payload+4,3)+1,buffer.readUIntLE(payload+7,3)+1];
  if(chunk==='ANMF')durations.push(buffer.readUIntLE(payload+12,3));
  // ANIM 段：BGRA 背景色 + 2 字节循环次数，0 表示无限循环。
  if(chunk==='ANIM')loop=buffer.readUInt16LE(payload+4);
  offset=payload+length+(length&1);
 }
 return {size,frames:durations.length,total:durations.reduce((sum,value)=>sum+value,0),loop,durations};
}

const atlasOnly = process.argv.includes('--atlas');
const atlasActions = new Set(['happy', 'dizzy', 'talk', 'listen']);
const walkCycleMs = { chatgpt: 1134, deepseek: 840, claude: 1090, vivian: 1090, nana: 1090 };
const reverseActions = new Set(['turn', 'busy-in', 'edge', 'edge-bottom']);
const total = durations => durations.reduce((sum, value) => sum + value, 0);
let clips = 0, sheets = 0;

// Use the mounted package for lookup, then independently check its files,
// encoded timing and decoded pixels. The old build-time JSON is not loaded by the renderer.
for (const { manifest, root } of packs) {
  const { id, animations, files } = manifest;
  const seen = new Set();
  for (const name of atlasActions) assert.ok(animations[name], `${id}: missing ${name}`);

  async function readAsset(path, tag) {
    const key = relative(root, path).replaceAll('\\', '/');
    assert.ok(files[key], `${tag}: ${path} is not declared in this package`);
    const bytes = await readFile(path);
    assert.equal(createHash('sha256').update(bytes).digest('hex'), files[key], `${tag}: digest`);
    seen.add(key);
    return bytes;
  }

  for (const [name, source] of Object.entries(animations)) {
    if (name === 'blink' || (atlasOnly && !atlasActions.has(name))) continue;
    const spec = renderer.resolveMotion(name, id);
    assert.equal(spec.name, name, `${id}/${name}: unexpected fallback`);
    assert.equal(source.frames, source.durations.length);
    assert(source.durations.every(value => Number.isInteger(value) && value > 0));
    const duration = total(source.durations);
    for (const direction of source.directions ?? ['left']) {
      const tag = `${id}/${name}/${direction}`;
      const forward = renderer.nativeMotion(spec, id, direction);
      const reverse = renderer.nativeMotion(spec, id, direction, 'reverse');
      if (source.sheet) {
        assert.equal(forward, null, tag);
        assert.equal(reverse, null, tag);
        const path = renderer.sheetUrl(spec, id, direction);
        const sheet = await sharp(await readAsset(path, tag)).metadata();
        const side = manifest.cell_size ?? 512;
        assert.deepEqual([sheet.width, sheet.height], [source.cols * side, source.rows * side], tag);
        assert(source.cols * source.rows >= source.frames, `${tag}: missing frames`);
        if (name === 'walk') {
          assert(Math.max(...source.durations) <= 42 && source.frames * 1000 / duration >= 22, tag);
          if (id in walkCycleMs) assert.equal(duration, walkCycleMs[id], `${tag}: walk cycle`);
        }
        sheets++;
        continue;
      }
      assert(!['walk','lean'].includes(name), `${tag}: movement needs a frame clock`);
      assert(forward, `${tag}: native clip missing`);
      if (reverseActions.has(name)) assert(reverse, `${tag}: reverse clip missing`);
      for (const clip of [forward, reverse].filter(Boolean)) {
        const reversed = clip === reverse;
        assert.equal(reversed, clip.path.endsWith('-reverse-animated.webp'), tag);
        const bytes = await readAsset(clip.path, tag);
        assert.equal(bytes.readUInt32LE(4) + 8, bytes.length, `${tag}: RIFF length`);
        const info = animationInfo(bytes);
        const side = clip.cell + 2 * clip.pad;
        assert.equal(clip.pad % 32, 0);
        assert.equal(clip.frames, source.frames);
        assert.equal(clip.durationMs, duration, tag);
        assert.equal(clip.loop, reversed ? false : source.loop, tag);
        const meta = await sharp(bytes).metadata();
        assert.deepEqual([meta.width, meta.height, meta.hasAlpha], [side, side, true], tag);
        if (source.frames === 1 && !info.frames) {
          assert.equal(info.loop, null, tag);
        } else {
          assert.deepEqual(info.size, [side, side], tag);
          assert.equal(info.total, duration, `${tag}: duration`);
          assert.equal(info.loop, clip.loop ? 0 : 1, `${tag}: loop count`);
          assert(info.frames >= source.frames, `${tag}: frames lost`);
          if (info.frames === source.frames) {
            assert.deepEqual(info.durations, reversed ? [...source.durations].reverse() : source.durations, `${tag}: frame timing`);
          } else {
            // Interpolated clips insert frames without changing total playback time.
            const moving = clip.loop ? info.durations : info.durations.slice(0, -1);
            assert(1000 * moving.length / total(moving) >= 20, `${tag}: interpolation rate`);
          }
          if (reversed) assert.equal(info.frames, (await sharp(forward.path).metadata()).pages, tag);
          const decoded = await sharp(bytes, { animated: true }).ensureAlpha().raw().toBuffer({ resolveWithObject: true });
          assert.equal(decoded.info.height, side * info.frames, `${tag}: decoded frames`);
          for (const page of [0, Math.floor(info.frames / 2), info.frames - 1]) {
            let opaque = 0, visible = 0;
            const start = page * side * side * 4;
            for (let i = start + 3; i < start + side * side * 4; i += 4) {
              if (decoded.data[i] > 128) opaque++;
              if (decoded.data[i]) visible++;
            }
            assert(opaque > 1000 && visible < side * side * .8, `${tag}/${page}: content and transparency`);
          }
        }
        clips++;
      }
    }
  }
  if (!atlasOnly) {
    for (const path of Object.keys(files).filter(p => p.endsWith('-animated.webp'))) {
      assert(seen.has(path), `${id}: unused native animation ${path}`);
    }
  }
}
console.log(`Verified ${clips} native clips and ${sheets} directional sheets from ${packs.length} packages.`);
