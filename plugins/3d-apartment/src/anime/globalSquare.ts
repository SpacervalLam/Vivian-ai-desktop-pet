import * as THREE from 'three';
import type { Collider } from './collider';
import { mergeByMaterial } from './merge';
import { createLeafField } from './foliage';

/**
 * 南区东：世界广场 —— **欧式广场 + 中华街**。
 *
 * 存在的理由是一次配比失衡。整个街区（`sakuraTown` 商店街、`sakuraStation` 駅、
 * `civicQuarter` 的桜ヶ丘高校、`exterior` 的居酒屋/書店/西園寺前地铁口）几乎
 * 全是日本元素；唯一的非日式内容是 `worldStreetLife.ts` 那一小块（x -45…64,
 * z 83…112，意式三家店 + 中式茶市 + 美式餐车）。用户的原话是「地图里还可以增加
 * 一些中国，欧洲的城市元素，避免日本元素过多（但是不要过度删除原本就有的日本
 * 元素）」。
 *
 * 所以这一版**不删任何日本元素**，只在**风格空白的南区东**新开一片。选这块地
 * 有两条硬理由：
 *
 *  1. **它本来就是空的。** `cityDressing` 全模块没有 z>115 的落位（A7 段站东
 *     到 z=112 为止，A8 南带最南也只到 z=112.0），`civicQuarter` 的
 *     `district-ground`（152×80，中心 -4,123）只到 x=72。这块地在
 *     `WALK_BOUNDS`（x[-80,150] z[-78,165]）**之内**、边界墙以内，玩家走得到，
 *     此前只有世界地面。
 *  2. **它紧贴 LUMINA 的停车楼**（x 76…100）。商场 → 停车场 → 世界广场是一条
 *     连续的动线，不需要再造一条街把它们缝起来。
 *
 * 风格分工（西 → 东）：
 *
 *        x102   x109  x123.6 x126.8  x131.6  x144.8  x150
 *   z116  ┌───────┬─────┬──────┬──────────────┬──────┐
 *         │ 排屋  │柱廊 │ 巷   │   中华街      │ 骑楼 │
 *         │ 广场  │喷泉 │      │ 牌坊·灯笼串   │      │
 *   z164  └───────┴─────┴──────┴──────────────┴──────┘
 *
 *  **欧式**（x 102…123.6）：西侧一排坡屋顶排屋（老虎窗 + 烟囱 + 百叶 + 阳台）、
 *           西/北两面柱廊（额枋 + 檐口）、中心圆形喷泉、南端钟楼、露天咖啡座、
 *           街灯。语汇取自地中海/中欧旧城，与 `worldStreetLife` 的意式三家店
 *           同源，不打架。
 *  **中式**（x 126.8…150）：南北两座牌坊（四柱三间 + 琉璃顶 + 匾额）、两侧骑楼
 *           （**底层券柱廊真的让出来了**，见下方 qilou 一节的注释）、朱红檐柱、
 *           檐下一串串红灯笼、跨街灯笼串、中文店招（茶楼/药铺/点心/书店）。
 *
 * 昼夜：`setEnvironment(period)` 把 `litWarm`（欧式窗/咖啡座罩灯/钟面）、
 * `litRed`（中式灯笼）、`litCool`（街灯）三支材质按三档拉起，外加两盏点光。
 * 接线在 `districtArt.setEnvironment`。做法与 `civicQuarter.applyPeriod` 一致。
 *
 * 装配顺序：**必须在 `cityDressing` 之前建**。陈设模块的落位过滤器
 * （`free()` ← `keepOut`）吃的是"到目前为止的全部碰撞盒"，本模块的墙盒进了那份
 * 表，"扫街绿化"那一段才不会往广场中间种树。见 `districtArt.ts:66-70`。
 */

/** 广场铺装 / 建筑用的统一色板。 */
export function createGlobalSquare(scene: THREE.Scene) {
  const root = new THREE.Group();
  root.name = 'global-square';
  root.userData.sceneCollideSkip = true;
  scene.add(root);

  const colliders: Collider[] = [];
  const materials: THREE.Material[] = [];
  const textures: THREE.Texture[] = [];
  const geometries = new Set<THREE.BufferGeometry>();

  let seed = 88412;
  const rnd = () => { seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0; return seed / 4294967296; };
  function mkTex(size: number, draw: (c: CanvasRenderingContext2D, s: number) => void, repX = 1, repY = 1): THREE.CanvasTexture {
    const cv = document.createElement('canvas'); cv.width = cv.height = size;
    draw(cv.getContext('2d')!, size);
    const t = new THREE.CanvasTexture(cv);
    t.colorSpace = THREE.SRGBColorSpace;
    t.wrapS = t.wrapT = THREE.RepeatWrapping;
    t.repeat.set(repX, repY);
    t.anisotropy = 4;
    textures.push(t);
    return t;
  }
  const cobbleTex = mkTex(256, (c, s) => {
    c.fillStyle = '#c4bfb2'; c.fillRect(0, 0, s, s);
    const rows = 8, cols = 8, rw = s / cols, rh = s / rows;
    for (let r = 0; r < rows; r++) for (let col = 0; col < cols; col++) {
      const off = (r % 2) * (rw * .5);
      const v = 186 + Math.round((rnd() - .5) * 28);
      c.fillStyle = `rgb(${v + 4},${v},${v - 10})`;
      c.fillRect(col * rw - off + 2, r * rh + 2, rw - 4, rh - 4);
      if (col === 0 && off > 0) c.fillRect(s - off + 2, r * rh + 2, off - 4, rh - 4);
    }
    c.strokeStyle = 'rgba(72,66,58,.32)'; c.lineWidth = 2;
    for (let r = 0; r <= rows; r++) { c.beginPath(); c.moveTo(0, r * rh); c.lineTo(s, r * rh); c.stroke(); }
    for (let i = 0; i < 1600; i++) {
      c.fillStyle = `rgba(60,54,46,${(.04 + rnd() * .09).toFixed(3)})`;
      c.fillRect(rnd() * s, rnd() * s, 1.5, 1.5);
    }
  }, 10, 10);
  const cnFlagstoneTex = mkTex(256, (c, s) => {
    c.fillStyle = '#9f988c'; c.fillRect(0, 0, s, s);
    const rows = 6, cols = 4, rw = s / cols, rh = s / rows;
    for (let r = 0; r < rows; r++) for (let col = 0; col < cols; col++) {
      const off = (r % 2) * (rw * .5);
      const v = 158 + Math.round((rnd() - .5) * 22);
      c.fillStyle = `rgb(${v},${v - 2},${v - 8})`;
      c.fillRect(col * rw - off + 2, r * rh + 2, rw - 4, rh - 4);
      if (col === 0 && off > 0) c.fillRect(s - off + 2, r * rh + 2, off - 4, rh - 4);
    }
    c.strokeStyle = 'rgba(54,50,44,.36)'; c.lineWidth = 2.2;
    for (let r = 0; r <= rows; r++) { c.beginPath(); c.moveTo(0, r * rh); c.lineTo(s, r * rh); c.stroke(); }
    for (let i = 0; i < 1800; i++) {
      c.fillStyle = `rgba(48,44,38,${(.04 + rnd() * .08).toFixed(3)})`;
      c.fillRect(rnd() * s, rnd() * s, 1.8, 1.8);
    }
  }, 4, 12);
  const stuccoTex = mkTex(256, (c, s) => {
    c.fillStyle = '#eae6dc'; c.fillRect(0, 0, s, s);
    for (let i = 0; i < 24; i++) {
      const x = rnd() * s, y = rnd() * s, r = 18 + rnd() * 54;
      const g = c.createRadialGradient(x, y, 0, x, y, r);
      g.addColorStop(0, rnd() < .5 ? 'rgba(90,78,62,.07)' : 'rgba(255,252,244,.07)');
      g.addColorStop(1, 'rgba(0,0,0,0)');
      c.fillStyle = g; c.beginPath(); c.arc(x, y, r, 0, Math.PI * 2); c.fill();
    }
    for (let i = 0; i < 3200; i++) {
      c.fillStyle = `rgba(74,64,52,${(.03 + rnd() * .07).toFixed(3)})`;
      c.fillRect(rnd() * s, rnd() * s, 1.5, 1.5);
    }
  }, 2, 2);
  const roofTileTex = mkTex(256, (c, s) => {
    c.fillStyle = '#d4d8dc'; c.fillRect(0, 0, s, s);
    for (let x = 0; x < s; x += 16) {
      const g = c.createLinearGradient(x, 0, x + 16, 0);
      g.addColorStop(0, 'rgba(30,36,44,.28)'); g.addColorStop(.5, 'rgba(255,255,255,.14)'); g.addColorStop(1, 'rgba(30,36,44,.28)');
      c.fillStyle = g; c.fillRect(x, 0, 16, s);
    }
    c.strokeStyle = 'rgba(24,30,38,.30)'; c.lineWidth = 1.5;
    for (let y = 0; y <= s; y += 24) { c.beginPath(); c.moveTo(0, y); c.lineTo(s, y); c.stroke(); }
  }, 3, 3);
  const clockDialTex = mkTex(512, (c, s) => {
    c.fillStyle = '#f6eedb'; c.fillRect(0, 0, s, s);
    c.strokeStyle = '#363d48'; c.lineWidth = 12;
    c.beginPath(); c.arc(256, 256, 232, 0, Math.PI * 2); c.stroke();
    c.strokeStyle = '#b99346'; c.lineWidth = 6;
    c.beginPath(); c.arc(256, 256, 212, 0, Math.PI * 2); c.stroke();
    const romans = ['XII', 'I', 'II', 'III', 'IV', 'V', 'VI', 'VII', 'VIII', 'IX', 'X', 'XI'];
    c.fillStyle = '#29303a'; c.textAlign = 'center'; c.textBaseline = 'middle';
    c.font = '700 34px Georgia, serif';
    for (let n = 0; n < 12; n++) {
      const a = n * Math.PI / 6;
      c.fillText(romans[n], 256 + Math.sin(a) * 172, 256 - Math.cos(a) * 172);
    }
    for (let n = 0; n < 60; n++) {
      const a = n * Math.PI / 30, r0 = n % 5 === 0 ? 204 : 212;
      c.strokeStyle = '#39404a'; c.lineWidth = n % 5 === 0 ? 5 : 2;
      c.beginPath(); c.moveTo(256 + Math.sin(a) * r0, 256 - Math.cos(a) * r0);
      c.lineTo(256 + Math.sin(a) * 224, 256 - Math.cos(a) * 224); c.stroke();
    }
    // Hands baked crisp at 10:10
    c.strokeStyle = '#262d36'; c.lineCap = 'round';
    c.lineWidth = 14; c.beginPath(); c.moveTo(256, 256); c.lineTo(182, 198); c.stroke();
    c.lineWidth = 10; c.beginPath(); c.moveTo(256, 256); c.lineTo(352, 182); c.stroke();
    c.fillStyle = '#c89e44'; c.beginPath(); c.arc(256, 256, 16, 0, Math.PI * 2); c.fill();
  }, 1, 1);

  /* 第二参传字符串 = 自发光色 ≠ 基色；传 true = 自发光取基色（与 civicQuarter 同一套约定）。 */
  const material = (color: string, emissive: boolean | string = false, extra: Partial<THREE.MeshStandardMaterialParameters> = {}) => {
    const em = emissive === true ? color : (emissive || null);
    const m = new THREE.MeshStandardMaterial({ color, roughness: .78, ...(em ? { emissive: em, emissiveIntensity: .6 } : {}), ...extra });
    m.userData.outlineWeight = 0;
    materials.push(m);
    return m;
  };

  const M = {
    /* 欧式 */
    stone: material('#dcd6c8', false, { map: stuccoTex, bumpMap: stuccoTex, bumpScale: .004, roughness: .84 }),
    cream: material('#f0e7d6', false, { map: stuccoTex, bumpMap: stuccoTex, bumpScale: .003, roughness: .85 }),
    ochre: material('#c9956b', false, { map: stuccoTex, bumpMap: stuccoTex, bumpScale: .004, roughness: .86 }),
    slate: material('#46525e', false, { map: roofTileTex, bumpMap: roofTileTex, bumpScale: .006, roughness: .72 }),
    terracotta: material('#ad6247', false, { map: stuccoTex, roughness: .84 }),
    iron: material('#323a44', false, { roughness: .42, metalness: .55 }),
    /* 中式 */
    vermilion: material('#b5382a', false, { roughness: .62, metalness: .06 }),
    gold: material('#d4a748', false, { roughness: .36, metalness: .62 }),
    tile: material('#35424c', false, { map: roofTileTex, bumpMap: roofTileTex, bumpScale: .007, roughness: .64 }),
    timber: material('#8e6042', false, { map: stuccoTex, roughness: .84 }),
    jade: material('#7b9d8b', false, { map: stuccoTex, roughness: .85 }),
    /* 通用 */
    paving: material('#cbc7bc', false, { map: cobbleTex, bumpMap: cobbleTex, bumpScale: .004, roughness: .88 }),
    cnPaving: material('#b5ac9c', false, { map: cnFlagstoneTex, bumpMap: cnFlagstoneTex, bumpScale: .004, roughness: .88 }),
    road: material('#586675', false, { roughness: .92 }),
    water: material('#5ba2b8', false, { roughness: .14, metalness: .28, envMapIntensity: 1.4 }),
    waterJet: material('#d6f2f8', '#bce8f5', { transparent: true, opacity: .52, roughness: .15, depthWrite: false }),
    clockDial: material('#ffffff', '#ffe5b2', { map: clockDialTex, emissiveMap: clockDialTex, roughness: .45 }),
    /* 灯（初始 intensity 压到 0，由 applyPeriod 拉起来；白天玻璃偏冷反射） */
    litWarm: material('#668294', '#ffcf92', { roughness: .22, metalness: .32 }),
    litRed: material('#c53425', '#e43818', { roughness: .52 }),
    litCool: material('#d6e7ee', '#ffe7bd', { roughness: .32 }),
  };
  for (const m of [M.litWarm, M.litRed, M.litCool, M.clockDial]) m.emissiveIntensity = 0;

  /* 共享基元 */
  const cube = new THREE.BoxGeometry(1, 1, 1);
  const cylinder = new THREE.CylinderGeometry(1, 1, 1, 16);
  const basin = new THREE.CylinderGeometry(1, 1, 1, 32);
  const ball = new THREE.SphereGeometry(1, 14, 12);
  const cone = new THREE.ConeGeometry(1, 1, 16);
  const spireGeo = new THREE.ConeGeometry(1, 1, 4);
  const torus = new THREE.TorusGeometry(1, .08, 6, 20);
  for (const g of [cube, cylinder, basin, ball, cone, spireGeo, torus]) geometries.add(g);

  let foliageSeed = 31991;
  const folRnd = () => { foliageSeed = (Math.imul(foliageSeed, 1664525) + 1013904223) >>> 0; return foliageSeed / 4294967296; };
  const squareFoliage = createLeafField(folRnd, 1800);

  const box = (x: number, y: number, z: number, w: number, h: number, d: number, m: THREE.Material) => {
    const o = new THREE.Mesh(cube, m); o.position.set(x, y, z); o.scale.set(w, h, d);
    o.castShadow = h > .25; o.receiveShadow = true; root.add(o); return o;
  };
  const block = (name: string, x: number, y: number, z: number, w: number, h: number, d: number, m: THREE.Material, kind: Collider['kind'] = 'wall') => {
    box(x, y, z, w, h, d, m);
    colliders.push({ source: `gs-${name}`, kind, min: new THREE.Vector3(x - w / 2, y - h / 2, z - d / 2), max: new THREE.Vector3(x + w / 2, y + h / 2, z + d / 2) });
  };
  const rod = (a: number[], b: number[], r: number, m: THREE.Material) => {
    const from = new THREE.Vector3(...a), v = new THREE.Vector3(...b).sub(from);
    const o = new THREE.Mesh(cylinder, m); o.position.copy(from.addScaledVector(v, .5));
    o.scale.set(r, v.length(), r);
    o.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), v.normalize());
    o.castShadow = true; root.add(o); return o;
  };
  /**
   * 招牌。`face` = 平面法线朝哪边：'n' → -z、's' → +z、'e' → +x、'w' → -x。
   *
   * 上一版只有 'n'/'s'，于是排屋（面朝 +x）和骑楼（面朝 ±x）的招牌全都只能
   * 横贴在墙上 —— 从广场看过去是一块侧过来的窄条。
   */
  const board = (title: string, subtitle: string, x: number, y: number, z: number, w: number, h: number, style: 'eu' | 'cn', face: 'n' | 's' | 'e' | 'w' = 'n', glow = true) => {
    const cv = document.createElement('canvas'); cv.width = 1024; cv.height = Math.max(256, Math.round(1024 * h / w));
    const c = cv.getContext('2d')!, H = cv.height;
    const g = c.createLinearGradient(0, 0, 0, H);
    if (style === 'cn') { g.addColorStop(0, '#7d1f16'); g.addColorStop(1, '#c2513a'); }
    else { g.addColorStop(0, '#243a56'); g.addColorStop(1, '#5a7392'); }
    c.fillStyle = g; c.fillRect(0, 0, 1024, H);
    c.globalAlpha = .18; c.strokeStyle = '#ffffff'; c.lineWidth = 3;
    for (let n = 0; n < 6; n++) { c.beginPath(); c.arc(880, H * .3, 50 + n * 58, 0, Math.PI * 2); c.stroke(); }
    c.globalAlpha = 1;
    c.fillStyle = '#faf3df';
    c.font = `700 ${Math.min(112, H * .3)}px "Microsoft YaHei",sans-serif`;
    c.fillText(title, 52, H * .48, 920);
    c.font = `${Math.min(40, H * .12)}px sans-serif`;
    c.fillText(subtitle, 55, H * .74, 900);
    c.fillStyle = style === 'cn' ? '#e8c05a' : '#d8b070';
    c.fillRect(55, H * .82, 150, 6);
    const tex = new THREE.CanvasTexture(cv); tex.colorSpace = THREE.SRGBColorSpace; textures.push(tex);
    const m = new THREE.MeshStandardMaterial({ map: tex, roughness: .62, ...(glow ? { emissive: '#ffffff', emissiveMap: tex, emissiveIntensity: .75 } : {}) });
    m.userData.outlineWeight = 0; materials.push(m);
    const geo = new THREE.PlaneGeometry(w, h); geometries.add(geo);
    const mesh = new THREE.Mesh(geo, m);
    mesh.position.set(x, y, z);
    mesh.rotation.y = face === 'n' ? Math.PI : face === 'e' ? Math.PI / 2 : face === 'w' ? -Math.PI / 2 : 0;
    root.add(mesh); return m;
  };

  /* ================================================================
   * 0. 地坪
   * ================================================================
   * 顶面统一压到 **y=0.10**，与 `civicQuarter` 的 `mall-plaza-east` /
   * `mall-east-ground` 同高、并**在 x=102 处对齐拼接**（那两块的地坪东界已收到
   * x=102）。同高 + 只相切不重叠 ⇒ 没有共面 z-fighting，也没有台阶。
   * 上一版这里顶面是 0.05，比商场那边的 0.09/0.10 低 4~5cm，接缝处会露出一条
   * 台阶；而且停车楼南侧那 5 条地面划线（y .02…04）会被新地坪整个埋掉。
   */
  block('ground', 126, .05, 140, 48, .10, 48, M.paving, 'floor');        // x 102..150, z 116..164
  /* 中央巷道（把欧式广场和中华街分开）。西界贴着柱廊额枋 123.55，东界贴着骑楼 126.8。 */
  /* 中华街街面 + 中央巷道：**比广场铺装抬 0.08m**，不是 0.02。
   *
   * 这两条是"铺在广场地坪之上的补丁"，footprint 必然重叠 ⇒ 只能靠高差分开。
   * 第一版给 0.02，核账③直接报 `gs-ground × gs-cn-street 643.2m² Δ=0.02` ——
   * 这个高差**不够**：near=0.1 / far≈400 的 24bit 深度缓冲在 200m 处只能分辨
   * 约 2.4cm，从公寓阳台（离广场 ~160m）看过去就会闪。
   *
   * 判据是「重叠 **且** 高差 < 2cm」，但真正决定闪不闪的是**颜色差**：
   * 场景里本来就有大片共面地板（`mall-boulevard × mall-boulevard` 几十处 Δ=0），
   * 那些是同一材质同一色，闪了也看不出来；这里两边是 #b4b1a6 / #a89e8c 两种
   * 颜色，闪一下就露馅。8cm 在 300m 处仍有裕量，视觉上读作一道铺装压边。 */
  block('lane', 124.9, .14, 140, 2.6, .08, 48, M.cnPaving, 'floor');
  for (const lx of [123.65, 126.15]) box(lx, .185, 140, .16, .04, 48, M.stone);
  block('cn-street', 138, .14, 140, 13.4, .08, 48, M.cnPaving, 'floor');

  /* ================================================================
   * 1. 欧式广场（x 102…123.6，中心 116.4, 140）
   * ================================================================ */
  const EX = 116.4, EZ = 140;

  /* 精雕传统红灯笼（金顶盖 + 肋骨环 + 红灯身 + 金穗），替代单个红球。 */
  const cnLantern = (x: number, y: number, z: number, r = .36) => {
    const body = new THREE.Mesh(ball, M.litRed); body.scale.set(r, r * 1.15, r); body.position.set(x, y, z); body.castShadow = true; root.add(body);
    for (const dy of [-r * 1.12, r * 1.12]) {
      const cap = new THREE.Mesh(cylinder, M.gold); cap.scale.set(r * .58, .08, r * .58); cap.position.set(x, y + dy, z); root.add(cap);
    }
    for (const dy of [-r * .42, 0, r * .42]) {
      const rr = r * (dy === 0 ? 1.02 : .90);
      const rib = new THREE.Mesh(torus, M.gold); rib.scale.set(rr, rr, rr * .45); rib.rotation.x = Math.PI / 2; rib.position.set(x, y + dy, z); root.add(rib);
    }
    rod([x, y - r * 1.16, z], [x, y - r * 1.75, z], .024, M.gold);
  };

  /* 西侧一排排屋：坡屋顶 + 人字老虎窗 + 烟囱 + 细框百叶窗 + 铁艺阳台 + 山墙线脚。四栋，正面朝东。 */
  for (let i = 0; i < 4; i++) {
    const z = 126.5 + i * 9, h = 11 + (i % 2) * 1.6, fx = 109.2;
    block('eu-terrace', 106, h / 2, z, 6.4, h, 8.6, i % 2 ? M.cream : M.ochre);
    // Molded plinth base, mid-floor stringcourse & cornice eaves
    box(106, .55, z, 6.56, 1.1, 8.76, M.stone);
    for (const fy of [3.9, 7.1, h - .15]) box(106, fy, z, 6.58, .18, 8.78, M.cream);
    // Corner rusticated quoins
    for (let qy = 1.4; qy < h - .5; qy += .9) for (const dz of [-4.22, 4.22]) box(fx + .03, qy, z + dz, .16, .42, .26, M.stone);
    // Pitched slate roof + ridge cap
    for (const s of [-1, 1]) { const r = box(106 + s * 1.9, h + .85, z, 3.6, .34, 9.2, M.slate); r.rotation.z = -s * .52; }
    box(106, h + 1.95, z, .5, .35, 9.2, M.slate);
    // Gabled dormer window on east slope + brick chimney with cap
    box(107.7, h + 1.45, z - 2.4, 1.45, 1.25, 1.45, M.cream);
    box(108.45, h + 1.45, z - 2.4, .06, .90, .82, M.litWarm);
    box(108.48, h + 1.45, z - 2.4, .04, .90, .06, M.iron);
    for (const ds of [-1, 1]) { const dr = box(107.7, h + 2.28, z - 2.4 + ds * .44, 1.65, .14, .92, M.slate); dr.rotation.x = ds * .52; }
    box(104.6, h + 2.6, z + 2.8, .9, 2.4, .9, M.terracotta);
    box(104.6, h + 3.88, z + 2.8, 1.08, .18, 1.08, M.stone);
    // Three-story recessed mullioned windows, keystones, shutters & wrought-iron balconies
    for (let f = 0; f < 3; f++) for (let c = 0; c < 3; c++) {
      const pz = z - 2.4 + c * 2.4, py = 2.2 + f * 3.2;
      box(fx + .05, py, pz, .12, 2.15, 1.56, M.stone);          // stone surround
      box(fx + .09, py, pz, .08, 1.96, 1.38, M.litWarm);        // glazing
      box(fx + .13, py, pz, .04, 1.96, .06, M.cream);           // vertical mullion
      box(fx + .13, py + .18, pz, .04, .06, 1.38, M.cream);     // horizontal transom
      box(fx + .12, py - 1.08, pz, .22, .12, 1.72, M.stone);    // projecting sill
      box(fx + .12, py + 1.12, pz, .20, .16, 1.74, M.cream);    // lintel crown
      for (const s of [-1, 1]) box(fx + .14, py, pz + s * .88, .08, 2.08, .26, M.terracotta);
      if (f === 1) {
        box(fx + .34, py - 1.18, pz, .56, .12, 1.94, M.stone);
        box(fx + .58, py - .52, pz, .06, .06, 1.94, M.iron);
        for (let n = 0; n < 7; n++) box(fx + .58, py - .84, pz - .84 + n * .28, .045, .62, .045, M.iron);
      }
    }
    // End-wall accent windows on northmost/southmost gables (prevents blank flat walls!)
    if (i === 0 || i === 3) {
      const ez = i === 0 ? z - 4.34 : z + 4.34;
      for (let f = 1; f < 3; f++) for (const gx of [104.7, 107.3]) {
        const py = 2.2 + f * 3.2;
        box(gx, py, ez, 1.25, 1.85, .10, M.stone);
        box(gx, py, ez + (i === 0 ? -.05 : .05), 1.06, 1.66, .06, M.litWarm);
        box(gx, py, ez + (i === 0 ? -.08 : .08), .05, 1.66, .04, M.cream);
      }
    }
  }

  /* 欧式柱廊（圆石柱 + 柱础 + 柱头 + 装饰券拱 + 额枋檐口）。 */
  const euColumn = (cx: number, cz: number) => {
    block('colonnade', cx, 2.6, cz, .52, 5.2, .52, M.stone);
    root.remove(root.children[root.children.length - 1]); // replace solid block visual with classical column while keeping collider
    box(cx, .30, cz, .74, .60, .74, M.stone); // plinth
    const shaft = new THREE.Mesh(cylinder, M.cream); shaft.scale.set(.25, 4.10, .25); shaft.position.set(cx, 2.65, cz); shaft.castShadow = true; shaft.receiveShadow = true; root.add(shaft);
    box(cx, 4.82, cz, .68, .22, .68, M.stone); // necking
    box(cx, 5.05, cz, .84, .24, .84, M.cream); // capital abacus
  };
  for (let i = 0; i < 6; i++) {
    const cz = 124.5 + i * 6;
    euColumn(110.4, cz);
    if (i < 5) {
      // Semicircular arch ring spanning between columns
      for (let k = 0; k < 7; k++) {
        const a = Math.PI * (k + .5) / 7;
        const arch = box(110.4, 4.35 + Math.sin(a) * .95, cz + 3 - Math.cos(a) * 2.55, .44, .32, .58, M.stone);
        arch.rotation.x = a - Math.PI / 2;
      }
    }
  }
  box(110.4, 5.55, 139.5, 1.15, .70, 34.4, M.stone);
  box(110.4, 6.08, 139.5, 1.68, .38, 35.2, M.cream);
  for (let i = 0; i < 4; i++) {
    const cx = 110.4 + i * 4;
    euColumn(cx, 120.5);
    if (i < 3) {
      for (let k = 0; k < 5; k++) {
        const a = Math.PI * (k + .5) / 5;
        const arch = box(cx + 2 - Math.cos(a) * 1.65, 4.45 + Math.sin(a) * .78, 120.5, .52, .28, .44, M.stone);
        arch.rotation.z = -(a - Math.PI / 2);
      }
    }
  }
  box(116.4, 5.55, 120.5, 13.8, .70, 1.15, M.stone);
  box(116.4, 6.08, 120.5, 14.6, .38, 1.68, M.cream);

  /* 中心喷泉：八边/圆石池 + 雕花压顶 + 双层水盘 + 金色喷水弧线。 */
  const pool = new THREE.Mesh(basin, M.stone); pool.scale.set(4.6, .58, 4.6); pool.position.set(EX, .39, EZ); pool.receiveShadow = true; pool.castShadow = true; root.add(pool);
  const poolRim = new THREE.Mesh(torus, M.cream); poolRim.scale.set(4.55, 4.55, 1.8); poolRim.rotation.x = Math.PI / 2; poolRim.position.set(EX, .68, EZ); root.add(poolRim);
  const water = new THREE.Mesh(basin, M.water); water.scale.set(4.25, .10, 4.25); water.position.set(EX, .66, EZ); root.add(water);
  const pedBase = new THREE.Mesh(basin, M.stone); pedBase.scale.set(1.35, .85, 1.35); pedBase.position.set(EX, 1.05, EZ); root.add(pedBase);
  rod([EX, .62, EZ], [EX, 4.4, EZ], .44, M.cream);
  const bowl = new THREE.Mesh(basin, M.stone); bowl.scale.set(2.45, .34, 2.45); bowl.position.set(EX, 4.5, EZ); bowl.castShadow = true; root.add(bowl);
  const bowlW = new THREE.Mesh(basin, M.water); bowlW.scale.set(2.22, .08, 2.22); bowlW.position.set(EX, 4.68, EZ); root.add(bowlW);
  const bowl2 = new THREE.Mesh(basin, M.cream); bowl2.scale.set(1.35, .26, 1.35); bowl2.position.set(EX, 6.0, EZ); bowl2.castShadow = true; root.add(bowl2);
  rod([EX, 6.1, EZ], [EX, 7.45, EZ], .18, M.stone);
  const finial = new THREE.Mesh(ball, M.gold); finial.scale.setScalar(.42); finial.position.set(EX, 7.75, EZ); root.add(finial);
  // Translucent fountain spray arcs from upper basin & outer rim spouts
  for (let n = 0; n < 8; n++) {
    const a = n * Math.PI / 4;
    rod([EX + Math.cos(a) * 1.15, 6.05, EZ + Math.sin(a) * 1.15], [EX + Math.cos(a) * 2.15, 4.72, EZ + Math.sin(a) * 2.15], .045, M.waterJet);
    rod([EX + Math.cos(a) * 2.25, 4.48, EZ + Math.sin(a) * 2.25], [EX + Math.cos(a) * 3.45, .74, EZ + Math.sin(a) * 3.45], .055, M.waterJet);
  }
  colliders.push({ source: 'gs-fountain', kind: 'wall', min: new THREE.Vector3(EX - 4.6, 0, EZ - 4.6), max: new THREE.Vector3(EX + 4.6, 1.0, EZ + 4.6) });

  /* 广场露天咖啡座（东南角，避开喷泉、柱廊与钟楼）。 */
  for (const [cx, cz] of [[120.5, 148], [118, 151], [122, 145]]) {
    rod([cx, .05, cz], [cx, .76, cz], .05, M.iron);
    const tbl = new THREE.Mesh(cylinder, M.cream); tbl.scale.set(.56, .07, .56); tbl.position.set(cx, .78, cz); tbl.castShadow = true; root.add(tbl);
    for (const d of [[-.82, 0], [.82, 0], [0, -.82], [0, .82]]) block('cafe-chair', cx + d[0], .42, cz + d[1], .42, .84, .42, M.iron);
    rod([cx, .8, cz], [cx, 2.75, cz], .026, M.iron);
    const umb = new THREE.Mesh(cone, M.terracotta); umb.scale.set(1.55, .68, 1.55);
    umb.position.set(cx, 2.95, cz); umb.castShadow = true; root.add(umb);
  }

  /* 广场角落的石砌花坛 + 有机叶簇灌木（替掉硬绿球）。 */
  for (const [px, pz] of [[112.5, 125.5], [121, 125.5], [112.5, 152.5], [121, 152.5]]) {
    block('topiary-planter', px, .45, pz, 1.8, .9, 1.8, M.stone);
    box(px, .93, pz, 1.96, .08, 1.96, M.cream);
    box(px, 1.32, pz, .95, .75, .95, M.jade);
    for (let k = 0; k < 28; k++) {
      squareFoliage.spray(px + (folRnd() - .5) * 1.35, 1.15 + folRnd() * 1.15, pz + (folRnd() - .5) * 1.35, .20 + folRnd() * .16);
    }
  }

  for (const [r0, r1] of [[5.0, 5.6], [6.4, 7.0]]) {
    const ring = new THREE.RingGeometry(r0, r1, 56); geometries.add(ring);
    const m = new THREE.Mesh(ring, M.cream);
    m.rotation.x = -Math.PI / 2; m.position.set(EX, .16, EZ); m.receiveShadow = true; root.add(m);
  }

  /* 欧式复古铁艺街灯（柱座 + 细铁杆 + 弯臂 + 玻璃灯笼罩 + 金顶）。 */
  for (const [lx, lz] of [[111.5, 118], [122.5, 118], [111.5, 156], [122.5, 156]]) {
    block('streetlamp', lx, 2.6, lz, .16, 5.2, .16, M.iron);
    root.remove(root.children[root.children.length - 1]);
    const base = new THREE.Mesh(cylinder, M.iron); base.scale.set(.22, .85, .22); base.position.set(lx, .45, lz); base.castShadow = true; root.add(base);
    rod([lx, .85, lz], [lx, 5.15, lz], .07, M.iron);
    const lanternGlass = new THREE.Mesh(cylinder, M.litCool); lanternGlass.scale.set(.24, .58, .24); lanternGlass.position.set(lx, 5.45, lz); root.add(lanternGlass);
    const cap = new THREE.Mesh(cone, M.iron); cap.scale.set(.38, .28, .38); cap.position.set(lx, 5.88, lz); root.add(cap);
    const tip = new THREE.Mesh(ball, M.gold); tip.scale.setScalar(.07); tip.position.set(lx, 6.06, lz); root.add(tip);
  }

  /* 广场铭牌 */
  for (const dx of [-2.6, 2.6]) block('signpost', 116.4 + dx, 1.6, 117.9, .22, 3.2, .22, M.iron);
  board('PIAZZA  VERDE', 'CAFFÈ  ·  GELATO  ·  FOUNTAIN', 116.4, 3.6, 117.75, 6, 1.7, 'eu', 's');
  board('TRATTORIA', 'CUCINA  ·  VINO', 109.34, 8.6, 126.5, 5.4, 1.6, 'eu', 'e');

  /* 古典钟楼：石砌基座 + 墙角隅石 + 三层水平檐口 + 钟室拱窗 + 四坡尖顶 + 罗马数字表盘。 */
  const TWR = 120.6, TWZ = 159.5;
  block('clocktower', TWR, 9.5, TWZ, 5.2, 19, 5.2, M.stone);
  box(TWR, 1.4, TWZ, 5.6, 2.8, 5.6, M.stone);
  for (const cy of [3.0, 7.6, 12.6, 18.8]) box(TWR, cy, TWZ, 5.7, .34, 5.7, M.cream);
  // Corner stone quoins up the tower shaft
  for (let qy = 3.6; qy < 18.4; qy += 1.2) {
    for (const sx of [-2.55, 2.55]) for (const sz of [-2.55, 2.55]) box(TWR + sx, qy, TWZ + sz, .28, .55, .28, M.cream);
  }
  // Recessed belfry arched windows on north & west faces below the clock
  for (const fy of [5.4, 10.2]) {
    box(TWR, fy, TWZ - 2.62, 1.35, 2.4, .08, M.iron);
    box(TWR, fy, TWZ - 2.66, 1.12, 2.15, .05, M.litWarm);
    box(TWR - 2.62, fy, TWZ, .08, 2.4, 1.35, M.iron);
    box(TWR - 2.66, fy, TWZ, .05, 2.15, 1.12, M.litWarm);
  }
  // Molded top belfry cornice + steep 4-sided pyramid slate spire + gold finial
  box(TWR, 19.45, TWZ, 6.2, .85, 6.2, M.cream);
  const spire = new THREE.Mesh(spireGeo, M.slate);
  spire.scale.set(4.1, 4.8, 4.1); spire.rotation.y = Math.PI / 4; spire.position.set(TWR, 22.25, TWZ); spire.castShadow = true; root.add(spire);
  rod([TWR, 24.5, TWZ], [TWR, 26.1, TWZ], .07, M.gold);
  const spireBall = new THREE.Mesh(ball, M.gold); spireBall.scale.setScalar(.24); spireBall.position.set(TWR, 25.4, TWZ); root.add(spireBall);
  // Roman-numeral clock dial on BOTH north (piazza-facing) & west faces
  const dialGeo = new THREE.CircleGeometry(1.58, 32); geometries.add(dialGeo);
  const ringGeo = new THREE.TorusGeometry(1.66, .13, 8, 32); geometries.add(ringGeo);
  const clockN = new THREE.Mesh(dialGeo, M.clockDial); clockN.position.set(TWR, 15.6, TWZ - 2.64); clockN.rotation.y = Math.PI; root.add(clockN);
  const ringN = new THREE.Mesh(ringGeo, M.gold); ringN.position.set(TWR, 15.6, TWZ - 2.62); root.add(ringN);
  const clockW = new THREE.Mesh(dialGeo, M.clockDial); clockW.position.set(TWR - 2.64, 15.6, TWZ); clockW.rotation.y = -Math.PI / 2; root.add(clockW);
  const ringW = new THREE.Mesh(ringGeo, M.gold); ringW.position.set(TWR - 2.62, 15.6, TWZ); ringW.rotation.y = Math.PI / 2; root.add(ringW);

  /* ================================================================
   * 2. 中华街（x 126.8…150，街心 138）
   * ================================================================ */
  const CX = 138;

  /* 南北两座牌坊：抱鼓石基座 + 朱红圆柱 + 斗拱额枋 + 重檐琉璃瓦飞檐 + 雕花金匾 + 细作红灯笼。 */
  for (const [pz, label, sub] of [[121.5, '中华街', 'CHINATOWN'], [158.5, '长安坊', "CHANG'AN  WARD"]] as const) {
    for (const px of [CX - 5.8, CX - 2.2, CX + 2.2, CX + 5.8]) {
      block('paifang-column', px, 3.8, pz, .62, 7.6, .62, M.vermilion);
      root.remove(root.children[root.children.length - 1]);
      // Stone drum plinth (抱鼓石) + cylindrical vermilion pillar + gold collar
      box(px, .46, pz, .92, .92, 1.38, M.stone);
      box(px, .98, pz, .78, .16, .78, M.cream);
      const col = new THREE.Mesh(cylinder, M.vermilion); col.scale.set(.30, 6.9, .30); col.position.set(px, 4.35, pz); col.castShadow = true; root.add(col);
      box(px, 5.2, pz, .76, .22, .76, M.gold);
    }
    // Layered beams + dougong brackets + glazed tile roofs + upturned flying eaves (飞檐)
    for (const [w, y] of [[8.8, 5.6], [13.8, 7.55]]) {
      box(CX, y, pz, w, .62, .86, M.vermilion);
      box(CX, y - .38, pz, w - .4, .16, .92, M.gold);
      // Dougong bracket teeth along beam
      for (let bx = -w / 2 + .6; bx <= w / 2 - .5; bx += 1.1) box(CX + bx, y + .38, pz, .26, .28, 1.08, M.gold);
      box(CX, y + .62, pz, w + 1.0, .42, 1.62, M.tile);
      box(CX, y + .88, pz, w + .7, .14, .32, M.gold); // golden ridge cap
    }
    for (const s of [-1, 1]) {
      const r = box(CX + s * 7.25, 8.38, pz, 2.5, .24, 1.62, M.tile); r.rotation.z = s * .42;
      const r2 = box(CX + s * 4.75, 6.42, pz, 1.6, .22, 1.56, M.tile); r2.rotation.z = s * .36;
    }
    box(CX, 6.55, pz, 4.35, 1.58, .48, M.gold);
    board(label, sub, CX, 6.55, pz - .27, 3.88, 1.36, 'cn', 'n');
    board(label, sub, CX, 6.55, pz + .27, 3.88, 1.36, 'cn', 's');
    for (const px of [CX - 4.1, CX, CX + 4.1]) {
      rod([px, 5.22, pz], [px, 4.92, pz], .028, M.gold);
      cnLantern(px, 4.46, pz, .38);
    }
  }

  /* 两侧骑楼：实开券廊 + 石柱础 + 木雕格栅窗棂（临街面 & 背面广场侧皆精装）+ 琉璃挑檐 + 脊饰 + 精雕红灯笼。 */
  const qilouWindow = (wx: number, wy: number, wz: number, facingX: number) => {
    box(wx + facingX * .04, wy, wz, .12, 2.26, 1.82, M.timber);       // outer timber casing
    box(wx + facingX * .08, wy, wz, .06, 2.02, 1.58, M.litWarm);      // glowing window pane
    // Traditional Chinese lattice mullions (窗棂)
    for (const dz of [-.48, 0, .48]) box(wx + facingX * .12, wy, wz + dz, .04, 2.02, .055, M.timber);
    for (const dy of [-.56, 0, .56]) box(wx + facingX * .12, wy + dy, wz, .04, .055, 1.58, M.timber);
    box(wx + facingX * .12, wy - 1.16, wz, .22, .12, 1.98, M.stone);  // sill
    box(wx + facingX * .12, wy + 1.18, wz, .20, .16, 1.98, M.tile);   // upper drip molding
  };
  for (const [bx, s] of [[129.2, -1], [147.2, 1]]) {
    const face = bx - s * 2.4;
    const back = bx + s * 2.4;
    for (let i = 0; i < 4; i++) {
      const z = 129 + i * 8, h = 9.4 + (i % 2) * 1.2;
      const body = i % 2 ? M.timber : M.jade;
      block('qilou-back', bx + s * 1.0, 2.18, z, 2.8, 4.35, 7.4, body);
      // Shopfront window + wooden doorway on ground-floor arcade wall
      box(bx - s * .42, 1.85, z - 1.6, .08, 2.4, 2.4, M.litWarm);
      box(bx - s * .46, 1.85, z - 1.6, .04, 2.4, .07, M.timber);
      box(bx - s * .42, 1.45, z + 1.8, .10, 2.7, 1.4, M.vermilion);
      box(bx, (4.35 + h) / 2, z, 4.8, h - 4.35, 7.4, body);
      // Corner vertical timber pilasters
      for (const dz of [-3.65, 3.65]) {
        box(face, (4.35 + h) / 2, z + dz, .18, h - 4.35, .24, M.cream);
        box(back, (4.35 + h) / 2, z + dz, .18, h - 4.35, .24, M.cream);
      }
      // Arcade columns with stone bases, bracket capitals & decorative arch fascia
      for (const dz of [-2.6, 0, 2.6]) {
        block('qilou-column', bx - s * 2.15, 2.05, z + dz, .46, 4.1, .46, M.vermilion);
        box(bx - s * 2.15, .24, z + dz, .66, .48, .66, M.stone);
        box(bx - s * 2.15, 4.02, z + dz, .64, .22, .64, M.gold);
      }
      box(bx - s * 2.15, 4.42, z, .78, .58, 7.4, M.vermilion);
      box(bx - s * 2.15, 4.10, z, .82, .10, 7.4, M.gold);
      // Front upper lattice windows + stone balustrade balcony
      for (let c = 0; c < 2; c++) {
        const wz = z - 1.85 + c * 3.7;
        qilouWindow(face, 6.95, wz, -s);
        box(face - s * .24, 5.42, wz, .48, .12, 2.25, M.stone);
        box(face - s * .42, 5.82, wz, .08, .08, 2.25, M.vermilion);
        for (let b = 0; b < 6; b++) box(face - s * .42, 5.62, wz - .92 + b * .368, .06, .36, .06, M.cream);
      }
      // Back facade (visible from European Piazza!): full framed lattice windows & molded cornice
      for (let c = 0; c < 2; c++) qilouWindow(back, 6.95, z - 1.85 + c * 3.7, s);
      // North/south end-gable decorative lattice windows on end Qilou units so approach angles are richly detailed
      if (i === 0 || i === 3) {
        const gz = z + (i === 0 ? -3.72 : 3.72);
        const gs = i === 0 ? -1 : 1;
        box(bx, 6.95, gz + gs * .04, 2.1, 2.26, .12, M.timber);
        box(bx, 6.95, gz + gs * .08, 1.84, 2.02, .06, M.litWarm);
        for (const dx of [-.54, 0, .54]) box(bx + dx, 6.95, gz + gs * .12, .055, 2.02, .04, M.timber);
        for (const dy of [-.56, 0, .56]) box(bx, 6.95 + dy, gz + gs * .12, 1.84, .055, .04, M.timber);
        box(bx, 5.79, gz + gs * .12, 2.24, .12, .22, M.stone);
        box(bx, 8.13, gz + gs * .12, 2.24, .16, .20, M.tile);
      }
      box(bx, 4.48, z, 5.0, .34, 7.6, M.tile);
      box(bx, h - .12, z, 5.1, .20, 7.6, M.cream);
      // Curved glazed tile roof cornice + upturned ridge trim
      box(bx, h + .32, z, 5.7, .52, 8.2, M.tile);
      box(bx, h + .64, z, .42, .22, 8.3, M.gold);
      const eave = box(bx - s * 3.12, h + .75, z, 1.55, .28, 8.2, M.tile); eave.rotation.z = s * .30;
      const backEave = box(bx + s * 2.85, h + .66, z, .95, .24, 8.2, M.tile); backEave.rotation.z = -s * .24;
      for (const dz of [-2.4, 0, 2.4]) {
        rod([face - s * .45, h + .35, z + dz], [face - s * .45, h - .05, z + dz], .024, M.gold);
        cnLantern(face - s * .45, h - .50, z + dz, .34);
      }
      const names: [string, string][] = [['春和茶楼', 'TEA  HOUSE'], ['广济堂', 'HERBAL  HALL'], ['福记点心', 'DIM  SUM'], ['同仁书店', 'BOOKS']];
      const [t, sub] = names[(i + (s > 0 ? 2 : 0)) % names.length];
      board(t, sub, face - s * .14, 3.4, z, 3.25, 1.12, 'cn', s > 0 ? 'w' : 'e');
    }
  }

  /* 跨街灯笼串（柔和悬链线弧度 + 精雕灯笼）。 */
  for (const z of [129, 141, 153]) {
    const xs = [131.72, 133.6, 136.0, 138.2, 140.4, 142.8, 144.72];
    for (let k = 0; k < xs.length - 1; k++) {
      const t0 = k / (xs.length - 1), t1 = (k + 1) / (xs.length - 1);
      const y0 = 7.85 - Math.sin(t0 * Math.PI) * .68, y1 = 7.85 - Math.sin(t1 * Math.PI) * .68;
      rod([xs[k], y0, z], [xs[k + 1], y1, z], .020, M.gold);
    }
    for (let k = 1; k < xs.length - 1; k++) {
      const t = k / (xs.length - 1), sagY = 7.85 - Math.sin(t * Math.PI) * .68;
      rod([xs[k], sagY, z], [xs[k], sagY - .22, z], .018, M.gold);
      cnLantern(xs[k], sagY - .62, z, .34);
    }
  }

  /* 街心：雕花宫灯柱 + 红木长凳。 */
  for (const z of [133, 141, 149]) {
    block('cn-lamp', CX, 2.2, z, .34, 4.4, .34, M.timber);
    box(CX, .26, z, .66, .52, .66, M.stone);
    box(CX, 4.55, z, .92, .86, .92, M.litRed);
    const roofCap = new THREE.Mesh(spireGeo, M.tile); roofCap.scale.set(1.05, .48, 1.05); roofCap.rotation.y = Math.PI / 4; roofCap.position.set(CX, 5.18, z); root.add(roofCap);
    block('cn-bench', CX - 4.2, .42, z, 1.1, .84, 2.2, M.timber);
    block('cn-bench', CX + 4.2, .42, z, 1.1, .84, 2.2, M.timber);
  }
  for (const dx of [-3.1, 3.1]) {
    box(CX + dx, .30, 117.9, .54, .60, .54, M.stone);
    box(CX + dx, 1.7, 117.9, .26, 3.4, .26, M.vermilion);
  }
  board('世界广场', 'WORLD  SQUARE  ·  LUMINA  EAST', CX, 3.8, 117.75, 6.4, 1.5, 'cn', 's');

  mergeByMaterial(root);
  root.add(squareFoliage.build('global-square-foliage'));

  const lamps = [new THREE.PointLight('#ffd39c', 2, 26, 2), new THREE.PointLight('#ff9a72', 2, 24, 2)];
  lamps[0].position.set(EX, 6, EZ); lamps[1].position.set(CX, 5.5, 141);
  for (const l of lamps) root.add(l);

  function applyPeriod(period: string) {
    const night = period === 'night', dusk = period === 'dusk', isDark = night || dusk;
    M.litWarm.color.set(isDark ? '#f2e0be' : '#5e7c90');
    M.litWarm.roughness = isDark ? .55 : .20;
    M.litWarm.metalness = isDark ? .08 : .35;
    M.litWarm.emissiveIntensity = night ? 1.15 : dusk ? .65 : 0;
    M.litRed.emissiveIntensity = night ? 1.05 : dusk ? .55 : .06;
    M.litCool.emissiveIntensity = night ? 1.2 : dusk ? .60 : .04;
    M.clockDial.emissiveIntensity = night ? .85 : dusk ? .48 : .04;
    for (const l of lamps) l.intensity = night ? 11 : dusk ? 7 : 2;
  }
  applyPeriod('day');

  return {
    colliders,
    setEnvironment(period: string) { applyPeriod(period); },
    dispose() {
      root.removeFromParent();
      root.traverse(o => { if (o instanceof THREE.Mesh) geometries.add(o.geometry); if (o instanceof THREE.InstancedMesh) o.dispose(); });
      for (const g of geometries) g.dispose();
      for (const m of materials) m.dispose();
      for (const t of textures) t.dispose();
      squareFoliage.material.dispose(); squareFoliage.texture.dispose(); squareFoliage.geometry.dispose();
    },
  };
}
