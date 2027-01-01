import { packs, registry, idleFiles } from './helpers/packaged-motions.mjs';
/**
 * 四个桌宠「默认高度归一」的回归测试。
 *
 * 校验三件事：
 *   1. defaultSize.json 里每个角色的 scale / translateY 确实由当前角色包素材
 *      实测得出，且投影后的 top / foot 全部落在同一个目标上（素材被改过就会失败）。
 *   2. defaultSize.ts 导出的 defaultSizeStyle() 真的把配置变成 CSS 的
 *      scale / translate，未收录的角色回退到恒等变换。
 *   3. 渲染层确实存在 .chibi-pet-default-size 包裹层，并且夹在 tap-feedback
 *      与 .chibi-pet-sprite 之间（否则逐帧 frameScales / frameAnchors 会被覆盖）。
 */
import assert from 'node:assert/strict';
import sharp from 'sharp';
import { readFile } from 'node:fs/promises';
import { build } from 'esbuild';
import { bounds } from '../scripts/chibi/frame-sheets/registration.mjs';
import { assertBottomDockFrame, assertSpriteSeam, characterAssetPath } from './helpers/character-assets.mjs';

const readJson = async path => JSON.parse(await readFile(path, 'utf8'));
const vocab = await readJson('src/chibi/animations.json');
const config = await readJson('src/chibi/defaultSize.json');

const CELL = 512;
const ORIGIN = config.originPercent / 100 * CELL;   // 90% -> 460.8
const PERCENT_PX = CELL / 100;                      // translate 的 1% = 5.12 格内像素
const idleUrl = id => characterAssetPath(id === 'nana'
  ? `public/chibi/${id}-atlas.webp`                 // nana 用 atlas slot 0
  : `public/chibi/${id}-idle-sheet.webp`);

// ---- 1. 配置覆盖全部角色，且 origin 与渲染层一致 -----------------------------
assert.equal(config.originPercent, 90, 'defaultSize.json: originPercent 必须为 90');
assert.deepEqual(
  Object.keys(config.characters).sort(),
  [...vocab.characters].sort(),
  'defaultSize.json: characters 必须覆盖 animations.json 里的每个角色',
);
assert.ok(config.target.foot > config.target.top, 'target: foot 必须低于 top');
assert.ok(
  Math.abs(config.target.foot - config.target.top - config.target.height) <= 0.01,
  'target: height 必须等于 foot - top',
);

// ---- 2. 用真实素材独立复算，检查每个角色的归一投影 ----------------------------
const measuredHeights = [];
const renderedHeights = [];
for (const id of vocab.characters) {
  const pixels = await sharp(idleUrl(id))
    .extract({ left: 0, top: 0, width: CELL, height: CELL })
    .ensureAlpha().raw().toBuffer();
  const box = bounds(pixels, CELL, CELL);
  const height = box.y1 - box.y0;           // 坐标跨度，不是 bounds().height（+1 像素计数）

  // 素材没变：config.measured 记录的实测值必须仍然成立。
  assert.equal(config.measured[id].top, box.y0, `${id}: measured.top 与素材不符，需重跑 calibrate:chibi-default-size`);
  assert.equal(config.measured[id].foot, box.y1, `${id}: measured.foot 与素材不符，需重跑 calibrate:chibi-default-size`);
  assert.equal(config.measured[id].height, height, `${id}: measured.height 与素材不符`);

  // 由目标独立复算期望的变换，避免配置被手改。
  const expectedScale = config.target.height / height;
  const expectedTranslateY =
    (config.target.foot - ORIGIN - expectedScale * (box.y1 - ORIGIN)) / PERCENT_PX;
  const t = config.characters[id];
  assert.ok(
    Math.abs(t.scale - expectedScale) < 1e-5,
    `${id}: scale ${t.scale} 应为 ${expectedScale}`,
  );
  assert.ok(
    Math.abs(t.translateY - expectedTranslateY) < 1e-5,
    `${id}: translateY ${t.translateY} 应为 ${expectedTranslateY}`,
  );

  // CSS 组合矩阵 p' = O + T + S*(p - O)，验证头顶与脚底都落到目标。
  const project = y => ORIGIN + t.translateY * PERCENT_PX + t.scale * (y - ORIGIN);
  const top = project(box.y0);
  const foot = project(box.y1);
  assert.ok(Math.abs(top - config.target.top) <= 0.5, `${id}: 归一后头顶 ${top} 未对齐 ${config.target.top}`);
  assert.ok(Math.abs(foot - config.target.foot) <= 0.5, `${id}: 归一后脚底 ${foot} 未对齐 ${config.target.foot}`);
  assert.ok(Math.abs(config.measured[id].projected.top - top) <= 0.01, `${id}: projected.top 记录错误`);
  assert.ok(Math.abs(config.measured[id].projected.foot - foot) <= 0.01, `${id}: projected.foot 记录错误`);

  measuredHeights.push(height);
  renderedHeights.push(foot - top);
}

// The original display size stays fixed when optional characters are installed or removed.
assert.equal(config.target.height, 439.25, 'installing character packages must not resize the originals');

// 归一后四个角色的屏幕高度必须一致（允许 0.5 格内像素的舍入误差）。
const spread = Math.max(...renderedHeights) - Math.min(...renderedHeights);
assert.ok(spread <= 0.5, `四个默认高度未统一，最大差 ${spread.toFixed(3)} 格内像素`);

// 角色包的独立待机图和图集回退都必须踩在重力碰撞使用的脚底线上。
for (const { manifest, root } of packs) {
  const { id, presentation: { defaultSize } } = manifest;
  const { scale, translateY } = defaultSize;
  assert.deepEqual(registry.defaultSizeTransform(id), defaultSize);
  assert.deepEqual(registry.defaultSizeStyle(id), {scale: String(scale), translate: `0% ${translateY}%`});
  for (const file of idleFiles(manifest)) {
    const pixels = await sharp(`${root}/assets${file}`)
      .extract({ left: 0, top: 0, width: CELL, height: CELL })
      .ensureAlpha().raw().toBuffer();
    const { y1 } = bounds(pixels, CELL, CELL);
    const foot = ORIGIN + translateY * PERCENT_PX + scale * (y1 - ORIGIN);
    assert.ok(Math.abs(foot - config.target.foot) <= 0.5, `${id}/${file}: 脚底未对齐 ${config.target.foot}`);
  }
}

// ---- 3. defaultSize.ts 真的把配置转成 CSS 属性 ------------------------------
const bundle = await build({
  entryPoints: ['src/chibi/defaultSize.ts'],
  bundle: true, write: false, platform: 'node', format: 'esm',
});
const module = await import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`);
assert.equal(module.DEFAULT_SIZE_ORIGIN_PERCENT, 90, 'defaultSize.ts: origin 导出错误');
for (const id of vocab.characters) {
  const t = config.characters[id];
  assert.deepEqual(
    module.defaultSizeStyle(id),
    { scale: String(t.scale), translate: `0% ${t.translateY}%` },
    `${id}: defaultSizeStyle() 输出错误`,
  );
  assert.deepEqual(module.defaultSizeTransform(id), t, `${id}: defaultSizeTransform() 输出错误`);
}
assert.deepEqual(
  module.defaultSizeStyle('unknown-character'),
  { scale: '1', translate: '0% 0%' },
  '未收录角色必须回退到恒等变换',
);

// ---- 3b. 底边贴边校准：两只手之间的脸部贴住下沿，保留 idle 尺寸 --------
const dockConfig = await readJson('src/chibi/bottomDock.json');
const dockBundle = await build({
  stdin: { contents: `
    export * from './src/chibi/dockSize';
    export { dockClip, planScreenDock } from './src/chibi/edgeDock';
    export { initializeCharacterPackages } from './src/characterPackages';
  `, resolveDir: process.cwd() },
  bundle: true, write: false, platform: 'node', format: 'esm', loader: { '.json': 'json' },
});
const dockModule = await import(`data:text/javascript;base64,${Buffer.from(dockBundle.outputFiles[0].text).toString('base64')}`);
assert.deepEqual(
  Object.keys(dockConfig.characters).sort(), [...vocab.characters].sort(),
  'bottomDock.json: characters 必须覆盖 animations.json 里的每个角色',
);
for (const id of vocab.characters) {
  const entry = dockConfig.characters[id];
  const baseTransform = config.characters[id];
  const style = dockModule.bottomDockStyle(id);
  assert.equal(entry.scale, 1, `${id}: 进入贴边时应保留 idle 尺寸`);
  assert.ok(Math.abs(Number(style.scale) - baseTransform.scale) < 1e-5, `${id}: 贴边校准与默认尺寸比例不一致`);
  assert.equal(dockModule.BOTTOM_DOCK_ORIGIN_PERCENT, config.originPercent, '贴边校准必须与默认尺寸共用原点');
}
assert.deepEqual(
  dockModule.bottomDockStyle('unknown-character'),
  { scale: '1', translate: '0% 0%' },
  '未收录角色的贴边校准必须回退到恒等变换',
);

// 角色包的底边贴边保持帧也必须居中且脸部接触线准确落在下沿裁切线附近。
for (const {manifest: {id}} of packs) {
  const root = `character-packs/${id}`;
  const def = await readJson(`${root}/character.json`);
  const motion = def.animations?.['edge-bottom'];
  if (!motion?.sheet) continue;
  const hold = motion.frames - 1;
  const pixels = await sharp(`${root}/assets${motion.sheet}`)
    .extract({ left: (hold % motion.cols) * CELL, top: Math.floor(hold / motion.cols) * CELL, width: CELL, height: CELL })
    .ensureAlpha().raw().toBuffer();
  let contact = -1;
  for (let y = CELL - 1; y >= 0; y--) {
    let opaque = 0;
    for (let x = CELL / 2 - 16; x < CELL / 2 + 16; x++) if (pixels[(y * CELL + x) * 4 + 3] > 200) opaque++;
    if (opaque >= 24) { contact = y; break; }
  }
  assert.ok(contact > 0, `${id}: edge-bottom 保持帧中心区域缺少脸部接触线`);
  const { defaultSize: base, bottomDock: dock } = def.presentation;
  if (motion.bottomContactY !== undefined) {
    const line = motion.bottomContactY;
    assert.ok(line - contact >= 0 && line - contact <= 20, `${id}: 裁切线应贴近下巴`);
    // Hands can be spread wider than the original pose. Check both sides
    // of the chin while excluding the center and the outer background.
    for (const [left, right] of [[112, 230], [280, 400]]) {
      let visible = 0;
      for (let x = left; x < right; x++) if (pixels[((line - 5) * CELL + x) * 4 + 3] > 200) visible++;
      assert.ok(visible >= 20, `${id}: 裁切线以上应看得见两只手`);
    }
    globalThis.window = { __TAURI_INTERNALS__: { invoke: async () => ({ active: [{ manifest: def, root }] }) } };
    try {
      await dockModule.initializeCharacterPackages();
    } finally {
      delete globalThis.window;
    }
    assert.deepEqual(dockModule.bottomDockStyle(id), { scale: String(base.scale), translate: `0% ${base.translateY}%` });
    const cutPercent = dockModule.bottomDockContactPercent(id);
    const stage = { left: 6, top: 19.25, width: 300.5, height: 300.5 };
    const projectedY = stage.top + stage.height / CELL * (ORIGIN + base.translateY * PERCENT_PX + base.scale * (line - ORIGIN));
    for (const scale of [1, 1.25, 2]) {
      const screen = { left: -1920, right: 0, top: -250, bottom: 830, scale };
      const size = { width: Math.round(320 * scale), height: Math.round(320 * scale) };
      const plan = dockModule.planScreenDock({ x: -900, y: screen.bottom - size.height }, size, screen,
        stage, 'bottom', undefined, cutPercent);
      assert.ok(Math.abs(plan.dockY + projectedY * scale - screen.bottom) <= 0.5);
      assert.equal(dockModule.dockClip(plan.dockX, plan, plan.dockY),
        `inset(0px 0px ${(plan.dockY + size.height - screen.bottom) / scale}px 0px)`);
    }
    continue;
  }
  const cropFromOrigin = 50 - config.originPercent;
  const dockOffset = dock && dock.scale > 0 ? cropFromOrigin - (cropFromOrigin - dock.translateY) / dock.scale : 0;
  const projected = ORIGIN + (base.translateY + dockOffset) * PERCENT_PX + base.scale * (contact - ORIGIN);
  assert.ok(Math.abs(projected - dockConfig.target.bottom) <= 7,
    `${id}: 底边贴边投影接触线 ${projected.toFixed(2)} 偏离目标 ${dockConfig.target.bottom}`);
}

// ---- 4. 渲染层接线：包裹层在 tap-feedback 与 sprite 之间 ---------------------
const css = await readFile('src/components/ChibiPetCanvas.css', 'utf8');
const cssRule = css.match(/\.chibi-pet-default-size\s*\{([^}]*)\}/);
assert.ok(cssRule, 'CSS 缺少 .chibi-pet-default-size 规则');
assert.match(cssRule[1], /position:\s*absolute/, '包裹层必须绝对定位，保持与精灵同一坐标系');
assert.match(cssRule[1], /inset:\s*0/, '包裹层必须铺满舞台');
assert.match(cssRule[1], /transform-origin:\s*50%\s*90%/, '包裹层 transform-origin 必须与配置一致');

const tsx = await readFile('src/components/ChibiPetCanvas.tsx', 'utf8');
const tap = tsx.indexOf('className="chibi-pet-tap-feedback"');
const wrapper = tsx.indexOf('className="chibi-pet-default-size"');
const sprite = tsx.indexOf('className="chibi-pet-sprite"');
assert.ok(tap > 0 && wrapper > tap && sprite > wrapper,
  'DOM 层级必须是 tap-feedback > default-size > sprite');
assert.match(tsx, /style=\{bottomDocked \? bottomDockStyle\(characterId\) : defaultSizeStyle\(characterId\)\}/,
  '包裹层必须按贴边状态注入 bottomDockStyle / defaultSizeStyle');
assert.ok(tsx.includes("import { defaultSizeStyle } from '../chibi/defaultSize'"),
  'ChibiPetCanvas.tsx 必须导入 defaultSizeStyle');
assert.ok(tsx.includes("import { bottomDockContactPercent, bottomDockStyle } from '../chibi/dockSize'"),
  'ChibiPetCanvas.tsx 必须导入 bottomDockStyle');

console.log(`Verified idle baseline, default CSS size and docking of ${packs.length} character packages.`);
