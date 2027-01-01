// @test-requires character-packs
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import sharp from 'sharp';
import { build } from 'esbuild';

const bundle = await build({
  stdin: {
    contents: `export * from './src/chibi/poseBlink';
      export { initializeCharacterPackages } from './src/characterPackages';`,
    resolveDir: process.cwd(),
  },
  bundle: true,
  write: false,
  platform: 'node',
  format: 'esm',
});
const mod = await import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`);

const packs = Object.fromEntries(
  await Promise.all(['vivian', 'nana', 'claude', 'deepseek', 'chatgpt'].map(async id => [
    id,
    JSON.parse(await readFile(`character-packs/${id}/character.json`, 'utf8')),
  ])),
);

globalThis.window = { __TAURI_INTERNALS__: { invoke: async () => ({
  active: Object.entries(packs).map(([id, manifest]) => ({root: 'character-packs/' + id, manifest})),
}) } };
try {
  await mod.initializeCharacterPackages();
} finally {
  delete globalThis.window;
}

function sheetInfo(character, motion, direction) {
    const spec = packs[character].animations?.[motion];
    if (!spec?.sheet) return null;
    const url = spec.sheet.replaceAll('{character}', character).replaceAll('{direction}', direction ?? 'left');
    return { path: `character-packs/${character}/assets${url}`, cols: spec.cols, frame: spec.frames - 1 };
}

for (const character of ['deepseek','chatgpt']) {
  assert.equal(mod.poseBlinkSpec(character, 'idle'), null, '烘焙待机不能叠加随机眨眼');
  const idle = packs[character].animations.idle;
  const url = `assets/chibi/${character}-idle-animated.webp`;
  const bytes = await readFile(`character-packs/${character}/${url}`);
  const info = await sharp(bytes, {animated:true}).metadata();
  assert.equal(info.pages, idle.frames);
  assert.deepEqual(info.delay, idle.durations);
  assert.equal(info.loop, 0);
  assert.equal(createHash('sha256').update(bytes).digest('hex'), packs[character].files[url]);
}

// Verify each eye against the actual idle or held drawing.
const cases = [
  ...['vivian','nana','claude'].map(character => [character, 'idle']),
  ['vivian', 'edge', 'left'],
  ['vivian', 'edge', 'right'],
  ['vivian', 'edge-bottom', undefined],
  ['nana', 'edge', 'left'],
  ['nana', 'edge', 'right'],
  ['nana', 'edge-bottom', undefined],
  ['nana', 'lean', 'left'],
  ['nana', 'lean', 'right'],
  ['claude', 'edge', 'left'],
  ['claude', 'edge', 'right'],
  ['claude', 'edge-bottom', undefined],
  ['claude', 'lean', 'left'],
  ['claude', 'lean', 'right'],
  ['deepseek', 'edge', 'left'],
  ['deepseek', 'edge', 'right'],
  ['deepseek', 'edge-bottom', undefined],
  ['deepseek', 'lean', 'left'],
  ['deepseek', 'lean', 'right'],
  ['chatgpt', 'edge', 'left'],
  ['chatgpt', 'edge', 'right'],
  ['chatgpt', 'edge-bottom', undefined],
  ['chatgpt', 'lean', 'left'],
];

const CELL = 512;
const { POSE_BLINK_PATCH_WIDTH: width, POSE_BLINK_PATCH_HEIGHT: height, POSE_BLINK_PATCH_FRAMES: frames } = mod;
const atlases = new Map();
for (const [character, motion, direction] of cases) {
  const spec = mod.poseBlinkSpec(character, motion, direction);
  const label = `${character}:${motion}:${direction ?? ''}`;
  assert.ok(spec, `${label} 必须配置局部眨眼素材`);
  assert.ok(spec.x >= 0 && spec.x + width <= CELL && spec.y >= 0 && spec.y + height <= CELL, label);
  assert.ok(spec.row >= 0 && spec.row < spec.rows, label);
  const root = packs[character] ? `character-packs/${character}/assets` : 'public';
  const url = mod.poseBlinkArtwork(character);
  if (!atlases.has(character)) {
    const artwork = await readFile(root + url);
    const metadata = await sharp(artwork).metadata();
    assert.deepEqual([metadata.width, metadata.height, metadata.hasAlpha], [width * frames, height * spec.rows, true]);
    if (packs[character]) {
      assert.equal(packs[character].files['assets' + url], createHash('sha256').update(artwork).digest('hex'));
    }
    atlases.set(character, await sharp(artwork).raw().toBuffer());
  }
  const art = atlases.get(character);
  const sources = motion === 'idle'
    ? [{ path: `${root}/chibi/${character}-idle-sheet.webp`, cols: 1, frame: 0 }]
    : [sheetInfo(character, motion, direction)];
  for (const info of sources) {
    assert.ok(info, `${character}:${motion}:${direction ?? ''} 缺少对应图集`);
    const pixels = await sharp(info.path)
      .extract({ left: (info.frame % info.cols) * CELL, top: Math.floor(info.frame / info.cols) * CELL, width: CELL, height: CELL })
      .ensureAlpha()
      .raw()
      .toBuffer();
    for (let frame = 0; frame < frames; frame++) {
      let visible = 0;
      for (let y = 0; y < height; y++) {
        for (let x = 0; x < width; x++) {
          const alpha = art[((spec.row * height + y) * width * frames + frame * width + x) * 4 + 3];
          if (alpha <= 8) continue;
          visible++;
          assert.ok(pixels[((spec.y + y) * CELL + spec.x + x) * 4 + 3] > 200, `${label}: overlay paints outside the sprite`);
        }
      }
      assert.ok(visible > 200 && visible < width * height / 3, `${label}: frame ${frame} is a local patch`);
    }
  }
}

// chatgpt:lean:right has both eyes peacefully closed — must not blink closed eyes
assert.equal(mod.poseBlinkSpec('chatgpt', 'lean', 'right'), null, 'chatgpt:lean:right 双眼已闭，不应触发眨眼');
assert.equal(mod.poseBlinkSpec('vivian', 'lean', 'left'), null);
assert.equal(mod.poseBlinkSpec('vivian', 'cast'), null, '未配置局部眨眼的动作应回退');

const tsx = await readFile('src/components/ChibiPetCanvas.tsx', 'utf8');
assert.match(tsx, /\(idleBlink \|\| heldBlink\)\s+\? poseBlinkSpec/);
assert.equal(tsx.match(/<PoseBlinkOverlay\b/g)?.length, 1, 'the renderer mounts a single shared blink layer');
assert.doesNotMatch(tsx, /playFrames\(\s*BLINK_SPEC/, 'blinks never replace the body with a separate clip');
assert.equal(mod.nextPoseBlinkDelayMs(() => 0), 2600);
assert.equal(mod.nextPoseBlinkDelayMs(() => 1), 5200);

console.log(`Pose blink: all 5 characters (${cases.length} idle and held drawings) share the local blink layer.`);
