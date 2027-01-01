// @test-requires assets
import assert from 'node:assert/strict';
import { readFile, readdir } from 'node:fs/promises';
import sharp from 'sharp';
import { build } from 'esbuild';
const manifest = JSON.parse(await readFile('src/chibi/animations.json', 'utf8'));
const clips = JSON.parse(await readFile('src/chibi/nativeMotions.json', 'utf8')).entries;
const clipOf = (character, name) => clips.find(row => row.character === character && row.motion === name && !row.role);
const groups = [['nana', 'sleep',24], ['nana','wake',16], ['vivian','remind',12], ['nana','remind',12], ['vivian','tired',16], ['nana','tired',16], ['vivian','music',16], ['nana','music',16], ['vivian','clipboard',1], ['nana','clipboard',1], ['vivian','look',16], ['nana','look',16]];
for (const [character, name, count] of groups) {
  const spec = manifest.animations.find(s => s.name === name);
  assert.ok(spec && (!spec.characters || spec.characters.includes(character)));
  assert.equal(spec.frames, count);
  assert.equal(spec.durations.length, count);
  assert.ok(spec.durations.every(ms => Number.isFinite(ms) && ms > 0));
  // 图集已经出仓库：这些动作只剩预烤动图，帧时长、循环与总长都要跟声明对得上。
  assert.equal(spec.sheet, undefined, `${character}/${name}: 不该再声明图集`);
  const clip = clipOf(character, name);
  assert.ok(clip, `${character}/${name}: 缺少原生动图`);
  assert.ok(clip.frames >= count, `${character}/${name}: 动图帧数不短于原画`);
  assert.equal(clip.loop, spec.loop, `${character}/${name}: 循环标记`);
  assert.ok(clip.durationMs >= spec.durations.reduce((sum, ms) => sum + ms, 0), `${character}/${name}: 动图覆盖整段时长`);
  const dir = `public/chibi/motion/${character}/${name}`;
  const source = await readdir(dir).catch(error => { if (error.code === 'ENOENT') return null; throw error; });
  if (source === null) continue; // Raw source frames are optional; runtime always loads the sheet.
  const frames = source.filter(n => /\.png$/.test(n)).sort();
  assert.equal(frames.length, count);
  for (let index = 0; index < count; index++) {
    assert.equal(frames[index], `${String(index + 1).padStart(3,'0')}.png`);
    const frame = await sharp(`${dir}/${frames[index]}`).metadata();
    assert.equal(frame.width, 512); assert.equal(frame.height, 512); assert.equal(frame.hasAlpha, true);
  }
}
assert.equal(manifest.animations.find(s => s.name === 'sleep').hold, true);
assert.equal(manifest.animations.find(s => s.name === 'wake').loop, false);
assert.equal(manifest.animations.find(s => s.name === 'remind').loop, false);
assert.equal(manifest.animations.find(s => s.name === 'tired').loop, true);
assert.equal(manifest.animations.find(s => s.name === 'music').loop, true);
assert.equal(manifest.animations.find(s => s.name === 'clipboard').loop, false);
assert.equal(manifest.animations.find(s => s.name === 'gift'), undefined);
assert.equal(manifest.expression_aliases.sweat, 'dizzy');
const bundle = await build({ entryPoints: ['src/chibi/motionRegistry.ts'], bundle: true, write: false, platform: 'node', format: 'esm' });
const { resolveMotion } = await import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`);
assert.equal(resolveMotion('gift', 'nana').name, 'idle');
assert.equal(resolveMotion('gift', 'vivian').name, 'idle');
assert.equal(resolveMotion('tend', 'vivian').name, 'tend');
// nana 没有 happy 帧序列，但图集里画过同名格位：角色门应回落到那张神态，而不是抹成 idle。
assert.equal(resolveMotion('happy', 'nana').name, 'happy');
assert.equal(resolveMotion('happy', 'vivian').name, 'happy');
for (const character of ['nana', 'vivian']) assert.equal(resolveMotion('look', character).name, 'look');
for (const character of ['nana', 'vivian']) {
  for (const name of ['music', 'clipboard']) assert.equal(resolveMotion(name, character).name, name);
}
console.log('Companion animation groups: runtime grids, transparency, playback, character availability passed.');
