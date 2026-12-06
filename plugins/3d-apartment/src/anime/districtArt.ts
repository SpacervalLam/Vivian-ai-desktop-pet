import { buildUrbanStreets, CITY_LOTS, CITY_ROADS, CITY_INBLOCK_TOWER_LOTS } from './urbanStreets';
import { asphaltTexture, plazaStoneTexture, sidewalkTexture, curbTexture } from './toon';
import { skyPalette } from './atmosphere';
import type { Collider } from './collider';
import * as THREE from 'three';
import { RoundedBoxGeometry } from 'three/examples/jsm/geometries/RoundedBoxGeometry.js';
import { mergeByMaterial } from './merge';
import { createLeafField } from './foliage';
import { createSakuraTown } from './sakuraTown';
import { createSakuraStation } from './sakuraStation';
import { createCivicQuarter } from './civicQuarter';
import { loadBlenderVehicles } from './blenderVehicles';
import { createGlobalSquare } from './globalSquare';
import { createWorldStreetLife } from './worldStreetLife';
import { createUrbanInfill } from './urbanInfill';
import { createCityDressing } from './cityDressing';
import { createStreetTraffic } from './streetTraffic';
import { createStreetStories } from './streetStories';
/* 公寓的层标高（单点真相，见 exterior.ts 里那个 export 的注释）。 */
import { FLOORS } from './exterior';
/* 北侧小河的 z 范围，远景得让开它。 */
import { RIVER_Z_N, RIVER_Z_S } from './river';

/**
 * 低模楼的层高：**取公寓那一套**，不再自己写一个 2.8。
 *
 * 原版这里是 `floors*2.8` 的一刀切——首层也只有 2.8。而公寓是
 * 「3.4m 首层 + 2.8m 标准层」（exterior.ts 的 F2 / LVL，FLOORS = [3.4, 6.2, 9.0]）。
 * 于是同一条街上两种楼的"一层"对不上：低模楼的首层比公寓矮 0.6m（21%），
 * 窗洞又只有 1.5m（公寓次窗 1.76m、主窗 2.31m）——低模楼的每一层整体
 * 都比公寓矮一截、密一截，远看就是两套层高拼在一起。
 *
 * 这里按 FLOORS 派生而不是各写一份常量：FLOORS 的注释写明它是"单点真相"，
 * 就是为了避免这种标高漂移。派生之后两栋楼不可能再各自跑偏。
 */
const LEVEL0 = FLOORS[0];              // 3.4  首层层高（= 公寓 F2）
const LEVEL = FLOORS[1] - FLOORS[0];   // 2.8  标准层层高（= 公寓 LVL）
/** 第 f 层（f=0 为首层）的楼面标高。 */
const levelY = (f: number) => f === 0 ? 0 : LEVEL0 + (f - 1) * LEVEL;
/** 第 f 层（f=0 为首层）的层高。 */
const levelH = (f: number) => f === 0 ? LEVEL0 : LEVEL;
/**
 * 窗洞尺寸（米）。
 *
 * 原版只有一个 1.5m 高的方洞，占 2.8m 层高的 54%；公寓的次窗 1.76m（63%）、
 * 主窗 2.31m（82%）。在低模体量上，**窗高是"一层多高"最强的视觉代理**：
 * 窗小，层就显矮。这里照公寓的次窗取值——低模楼本来就该比公寓简化一档，
 * 取次窗而不是主窗（落地窗），读起来才还是"普通的楼"而不是住宅精装立面。
 *
 * WIN_HEAD 是窗顶离本层顶面的距离。公寓的窗顶也在这一带（次窗 2.23、
 * 主窗 2.38，都在层顶下 0.4~0.6），所以窗顶对齐层顶而不是对齐楼面——
 * 层高变了（首层 3.4）窗才跟着变，而不是被拉长。
 */
const WIN_H = 1.76, WIN_HEAD = 0.40;
/** 侧墙窗：比正立面窗矮一档，保持原版 1.25/1.5 的比例。 */
const SIDE_WIN_H = 1.46;

/**
 * 铁路走廊的退界（世界 x）。
 *
 * 从函数里提出来是因为**用它的不止远景墙**：riverbank 铺堤岸时也要在这 62m 里让开
 * （那段是桥和路堤的地盘）。取值为什么是 [74,106] 而不是绿化带的 [80,100]，理由写
 * 在 createDistrictArt 里 ringFits 上方那段长注释——"几何不相交"不等于"看起来不在
 * 轨道上"。改这里必须同步改那边。
 */
export const TRACK_GAP = [74, 106] as const;

/** District rendering and authored collision geometry share the same street plan. */
export function createDistrictArt(scene: THREE.Scene) {
  const streets = buildUrbanStreets(scene);
  const sakuraTown = createSakuraTown(scene);
  const sakuraStation = createSakuraStation(scene);
  const civicQuarter = createCivicQuarter(scene);
  /* 南区东：欧式广场 + 中华街（稀释日本元素占比，见 globalSquare.ts 文件头）。
   *
   * **必须建在这里**（在 `colliders` 组装之前、`cityDressing` 之前）：它的墙盒
   * 要进那份表，`cityDressing` 的落位过滤器才认它是禁区，"扫街绿化"那一段才
   * 不会往广场中间、喷泉上、骑楼券廊里种树。 */
  const globalSquare = createGlobalSquare(scene);
  const worldStreetLife = createWorldStreetLife(scene);
  const colliders: Collider[] = [...streets.colliders, ...sakuraTown.colliders, ...sakuraStation.colliders, ...civicQuarter.colliders, ...globalSquare.colliders, ...worldStreetLife.colliders];
  const converted = new Map<THREE.Material, THREE.Material>();
  const bevels = new Map<string, THREE.BufferGeometry>();
  const ownedTextures: THREE.Texture[] = [];
  const ownedGeos: THREE.BufferGeometry[] = [];
  const trackTex = <T extends THREE.Texture>(t: T): T => { ownedTextures.push(t); return t; };

  /* ── 建筑窗玻璃材质（昼夜解耦）──
   * 旧版只有一支 glow 材质且基色写死 #ffe1b0：白天 emissive=0 时 42% 的窗仍像贴了
   * 奶油黄不透明贴纸。现在分成三支室内光色（暖琥珀 / 柔米白 / 办公冷白），白天统一切为
   * 反射天空的冷灰蓝玻璃（低粗糙度 + 金属感），黄昏与深夜才分别亮起多层次窗灯。 */
  const glow = new THREE.MeshStandardMaterial({color:'#5a788b',emissive:'#ffbe72',emissiveIntensity:0,roughness:.22,metalness:.36});
  const glowIvory = new THREE.MeshStandardMaterial({color:'#638092',emissive:'#ffe6bd',emissiveIntensity:0,roughness:.22,metalness:.36});
  const glowCool = new THREE.MeshStandardMaterial({color:'#506f84',emissive:'#b9dcff',emissiveIntensity:0,roughness:.22,metalness:.38});
  const darkGlass = new THREE.MeshStandardMaterial({color:'#2c4657',metalness:.42,roughness:.18,envMapIntensity:1.35});
  const glassBalcony = new THREE.MeshStandardMaterial({color:'#7aa3b3',transparent:true,opacity:.32,roughness:.14,metalness:.25,depthWrite:false});
  const beaconRed = new THREE.MeshStandardMaterial({color:'#d9382e',emissive:'#ff3b2f',emissiveIntensity:1.2,roughness:.4});
  const solarPanel = new THREE.MeshStandardMaterial({color:'#23354c',roughness:.25,metalness:.55});
  const awningStripe = new THREE.MeshStandardMaterial({color:'#8c4b44',roughness:.88});

  /* ── 程序化建筑立面材质贴图库 ──
   * 四种日式都市真实立面肌理（清水混凝土分格 / 日式瓷砖挂板 / 暖陶砖砌 / 铝板幕墙腰带），
   * 用灰度明暗贴图乘以 10 阶建筑色板，消灭纯色积木感，同时保持高合批效率。 */
  function archFacadeTexture(kind: 'concrete' | 'tile' | 'brick' | 'curtain'): THREE.CanvasTexture {
    const cv = document.createElement('canvas'); cv.width = cv.height = 256;
    const c = cv.getContext('2d')!;
    let s = kind === 'concrete' ? 1103 : kind === 'tile' ? 2207 : kind === 'brick' ? 3313 : 4421;
    const rnd = () => { s = (Math.imul(s, 1664525) + 1013904223) >>> 0; return s / 4294967296; };
    c.fillStyle = '#e5e3dc'; c.fillRect(0, 0, 256, 256);
    if (kind === 'concrete') {
      // Architectural fair-faced concrete formwork panels + subtle tie holes
      for (let py = 0; py < 256; py += 64) for (let px = 0; px < 256; px += 128) {
        const v = 224 + Math.round((rnd() - .5) * 14);
        c.fillStyle = `rgb(${v},${v - 1},${v - 3})`;
        c.fillRect(px + 1, py + 1, 126, 62);
        c.fillStyle = 'rgba(72,76,82,.26)';
        for (const tx of [24, 104]) for (const ty of [18, 46]) {
          c.beginPath(); c.arc(px + tx, py + ty, 2.2, 0, Math.PI * 2); c.fill();
        }
      }
      c.strokeStyle = 'rgba(65,70,76,.32)'; c.lineWidth = 1.6;
      for (let y = 0; y <= 256; y += 64) { c.beginPath(); c.moveTo(0, y); c.lineTo(256, y); c.stroke(); }
      for (let x = 0; x <= 256; x += 128) { c.beginPath(); c.moveTo(x, 0); c.lineTo(x, 256); c.stroke(); }
    } else if (kind === 'tile') {
      // Modern Japanese ceramic tile courses
      const rw = 32, rh = 16;
      for (let r = 0; r < 16; r++) for (let col = 0; col < 8; col++) {
        const off = (r % 2) * (rw / 2);
        const v = 222 + Math.round((rnd() - .5) * 20);
        c.fillStyle = `rgb(${v},${v - 2},${v - 6})`;
        c.fillRect(col * rw - off + 1, r * rh + 1, rw - 2, rh - 2);
        if (col === 0 && off > 0) c.fillRect(256 - off + 1, r * rh + 1, off - 2, rh - 2);
      }
      c.strokeStyle = 'rgba(78,76,72,.28)'; c.lineWidth = 1.2;
      for (let r = 0; r <= 16; r++) { c.beginPath(); c.moveTo(0, r * rh); c.lineTo(256, r * rh); c.stroke(); }
    } else if (kind === 'brick') {
      // Staggered warm masonry courses with tonal richness
      const rw = 42.66, rh = 16;
      for (let r = 0; r < 16; r++) for (let col = 0; col < 7; col++) {
        const off = (r % 2) * (rw / 2);
        const v = 214 + Math.round((rnd() - .5) * 30);
        c.fillStyle = `rgb(${v},${Math.round(v * .95)},${Math.round(v * .90)})`;
        c.fillRect(col * rw - off + 1.5, r * rh + 1.5, rw - 3, rh - 3);
      }
      c.strokeStyle = 'rgba(84,74,64,.30)'; c.lineWidth = 1.5;
      for (let r = 0; r <= 16; r++) { c.beginPath(); c.moveTo(0, r * rh); c.lineTo(256, r * rh); c.stroke(); }
    } else {
      // Sleek aluminum/stone spandrel cladding with horizontal architectural grooves
      for (let y = 0; y < 256; y += 32) {
        const v = 226 + Math.round((rnd() - .5) * 12);
        c.fillStyle = `rgb(${v - 2},${v},${v + 3})`;
        c.fillRect(0, y, 256, 30);
        c.fillStyle = 'rgba(55,66,76,.32)';
        c.fillRect(0, y + 30, 256, 2);
      }
      c.strokeStyle = 'rgba(70,82,92,.22)'; c.lineWidth = 1.4;
      for (let x = 0; x <= 256; x += 64) { c.beginPath(); c.moveTo(x, 0); c.lineTo(x, 256); c.stroke(); }
    }
    // Fine grain + soft weathering so surfaces never feel plastic
    for (let i = 0; i < 2400; i++) {
      const v = rnd();
      c.fillStyle = v > .5 ? `rgba(255,253,246,${(v - .5) * .12})` : `rgba(48,46,42,${(.5 - v) * .14})`;
      c.fillRect(rnd() * 256, rnd() * 256, 1.5, 1.5);
    }
    const t = new THREE.CanvasTexture(cv);
    t.colorSpace = THREE.SRGBColorSpace;
    t.wrapS = t.wrapT = THREE.RepeatWrapping;
    t.repeat.set(2, 3);
    t.anisotropy = 4;
    return trackTex(t);
  }
  const facadeTex = {
    concrete: archFacadeTexture('concrete'),
    tile: archFacadeTexture('tile'),
    brick: archFacadeTexture('brick'),
    curtain: archFacadeTexture('curtain'),
  };

  /**
   * 10 阶都市建筑石材/陶砖/幕墙色板：跳出原先清一色冷灰蓝，引入暖米石灰岩、
   * 浅砂陶砖、浅雾混凝土、青石板灰，让街区呈现真实东京/亚洲现代都市层次。
   */
  const stoneSpecs: Array<[string, keyof typeof facadeTex, number]> = [
    ['#c8c2b4', 'tile', .84],     // 暖白日式瓷砖
    ['#9ba8ad', 'concrete', .88], // 清水混凝土灰
    ['#b89e8c', 'brick', .88],    // 暖陶土砖
    ['#7f929b', 'curtain', .68],  // 现代写字楼青灰幕墙
    ['#cfc5b2', 'tile', .85],     // 浅砂石瓷砖
    ['#8d989d', 'concrete', .88], // 冷雾混凝土
    ['#aa8775', 'brick', .87],    // 红褐陶砖
    ['#748994', 'curtain', .66],  // 蓝灰铝板幕墙
    ['#b8b9ae', 'tile', .86],     // 鼠尾草灰石
    ['#9ca29c', 'concrete', .88], // 浅石墨灰
  ];
  const stone = stoneSpecs.map(([color, kind, roughness]) =>
    new THREE.MeshStandardMaterial({
      color, roughness, map: facadeTex[kind], bumpMap: facadeTex[kind], bumpScale: .006,
    })
  );

  /**
   * 远景超高层都市天际线贴图（3 套建筑语言：住宅窗格 / 玻璃幕墙横带 / 现代网格塔楼）。
   * 128×256 精度，带窗框层次与冷暖双色内透，白天切换低自发光反射玻璃，暮色/深夜点亮万家灯火。
   */
  function cityFacadeTextures(variant: 0 | 1 | 2){
    const W=128,H=256;
    const a=document.createElement('canvas');a.width=W;a.height=H;
    const b=document.createElement('canvas');b.width=W;b.height=H;
    const x=a.getContext('2d')!,y=b.getContext('2d')!;
    const wallHex = variant===0?'#d5dde4':variant===1?'#b8c7d4':'#ded9ce';
    x.fillStyle=wallHex;x.fillRect(0,0,W,H);
    // Subtle vertical height shading (darker near base, brighter toward upper sky)
    const grad=x.createLinearGradient(0,H,0,0);
    grad.addColorStop(0,'rgba(24,34,48,.22)');grad.addColorStop(.5,'rgba(24,34,48,.05)');grad.addColorStop(1,'rgba(255,255,255,.08)');
    x.fillStyle=grad;x.fillRect(0,0,W,H);
    y.fillStyle='#000000';y.fillRect(0,0,W,H);
    let s=20261105+variant*9973;
    const rnd=()=>((s=(Math.imul(s,1664525)+1013904223)>>>0)/4294967296);
    if(variant===1){
      // Sleek horizontal glass office ribbon bands
      for(let row=0;row<30;row++){
        const py=4+row*8.3;
        x.fillStyle='#4a6173';x.fillRect(4,py,W-8,5.2);
        const floorActive=rnd()>.32;
        for(let col=0;col<10;col++){
          const px=6+col*11.6;
          const lit=floorActive&&rnd()>.38;
          if(lit){
            const warm=rnd()>.55;
            x.fillStyle=warm?'#a8b9c6':'#89a7be';
            y.fillStyle=warm?'#ffd89c':'#b6d8f8';
            y.fillRect(px,py+.6,9.4,4.0);
          }else{
            x.fillStyle='#3b5163';
          }
          x.fillRect(px,py+.4,9.6,4.4);
        }
      }
    }else{
      // Residential / mixed-use grid with varied lit rooms
      const rows=variant===0?28:24,cols=variant===0?10:8;
      const cw=(W-10)/cols,ch=(H-10)/rows;
      for(let row=0;row<rows;row++)for(let col=0;col<cols;col++){
        const px=5+col*cw,py=5+row*ch;
        const lit=rnd()>.54;
        x.fillStyle=lit?'#6f8699':'#3d4f5f';
        x.fillRect(px,py,cw*.68,ch*.64);
        if(lit){
          const pick=rnd();
          y.fillStyle=pick>.62?'#ffd28c':pick>.28?'#ffe5b5':'#b5d4f2';
          y.fillRect(px,py,cw*.68,ch*.64);
        }
      }
    }
    const mk=(c:HTMLCanvasElement)=>{const t=new THREE.CanvasTexture(c);t.colorSpace=THREE.SRGBColorSpace;t.anisotropy=4;return trackTex(t);};
    return {facade:mk(a),lights:mk(b)};
  }
  const cityFacades = [cityFacadeTextures(0), cityFacadeTextures(1), cityFacadeTextures(2)];
  const outerStone = ['#899ba5','#768c98','#9aa6aa','#6e8490','#a6a8a2','#80929a']
    .map((color, idx)=>{
      const cf = cityFacades[idx % cityFacades.length];
      return new THREE.MeshStandardMaterial({
        color, roughness: idx % 3 === 1 ? .58 : .86, metalness: idx % 3 === 1 ? .24 : .04,
        map: cf.facade, emissive:'#ffffff', emissiveMap: cf.lights, emissiveIntensity:.04,
      });
    });
  const trim = new THREE.MeshStandardMaterial({color:'#3b5059',roughness:.66,metalness:.28});
  const trimLight = new THREE.MeshStandardMaterial({color:'#d8d2c3',roughness:.78,metalness:.06});
  const roof = new THREE.MeshStandardMaterial({color:'#546564',roughness:.94});
  const balconyMetal = new THREE.MeshStandardMaterial({color:'#2c4047',roughness:.52,metalness:.36});
  const cedarWood = new THREE.MeshStandardMaterial({color:'#8b6346',roughness:.84});
  const planterGreen = new THREE.MeshStandardMaterial({color:'#5c7d5c',roughness:.94});

  for(const m of [...stone,trim,trimLight,roof,balconyMetal,cedarWood])m.userData.outlineWeight=2;
  for(const m of [planterGreen,darkGlass,glow,glowIvory,glowCool,glassBalcony,beaconRed,solarPanel,awningStripe])m.userData.outlineWeight=0;
  const district = new THREE.Group(); district.name='authored-city-district'; district.userData.sceneCollideSkip=true;
  scene.add(district);
  let seed=2167; const random=()=>{seed=(Math.imul(seed,1664525)+1013904223)>>>0;return seed/4294967296;};
  const hash=(i:number,salt:number)=>(Math.imul(i+salt,2654435761)>>>8);
  const cube=new THREE.BoxGeometry(1,1,1); ownedGeos.push(cube);
  const detailMaterials:THREE.Material[]=[
    glow,glowIvory,glowCool,darkGlass,glassBalcony,beaconRed,solarPanel,awningStripe,
    trim,trimLight,roof,balconyMetal,cedarWood,planterGreen,...stone,...outerStone,
  ];
  function box(parent:THREE.Group,x:number,y:number,z:number,w:number,h:number,d:number,m:THREE.Material){
    const mesh=new THREE.Mesh(cube,m);mesh.position.set(x,y,z);mesh.scale.set(w,h,d);mesh.castShadow=!m.transparent&&h>.18;mesh.receiveShadow=true;parent.add(mesh);return mesh;
  }
  const pickGlow=()=>random()>.64?glow:random()>.42?glowIvory:glowCool;
  /**
   * 4 类都市建筑体量（日式现代集合住宅 / 玻璃幕墙写字楼 / 暖陶砖商住楼 / 退台绿植公寓），
   * 全部严格落在原有地块占地与高度契约之内。
   */
  function building(parent:THREE.Group,x:number,z:number,w:number,d:number,floors:number,index:number,opts?:{rotY?:number;front?:number;far?:boolean}){
    const pivot=new THREE.Group();pivot.name=`city-block-${index}`;parent.add(pivot);
    pivot.position.set(x,0,z);pivot.rotation.y=opts?.rotY??0;
    const g=new THREE.Group();g.position.set(-x,0,-z);pivot.add(g);
    const far=opts?.far===true;
    const style=hash(index,13)%4;   // 0=Manshon 1=Glass Office 2=Terracotta Mixed-Use 3=Stepped Modern
    const h=levelY(floors);
    // Match palette family to architectural typology
    const matPool = style===0?[0,4,8]:style===1?[3,7,1]:style===2?[2,6,4]:[1,5,9];
    const m=stone[matPool[hash(index,1)%matPool.length]];
    const accentTrim = style===2?trimLight:trim;
    box(g,x,h/2,z,w,h,d,m);
    // Ground-floor architectural base plinth
    box(g,x,.65,z,w+.18,1.3,d+.18,style===2?trimLight:trim);
    // Floor belt courses (rhythm matches 3.4m ground + 2.8m typical)
    for(let f=1;f<=floors;f++) box(g,x,levelY(f)-.06,z,w+.22,style===1?.20:.14,d+.22,style===1?trim:accentTrim);
    // Corner architectural pilasters (gives every tower crisp shadow-catching vertical edges)
    if(!far){
      for(const sx of [-1,1])for(const sz of [-1,1])
        box(g,x+sx*(w/2+.02),h/2,z+sz*(d/2+.02),.24,h,.24,style===1?balconyMetal:accentTrim);
    }
    // Parapet & roof slab
    box(g,x,h+.22,z,w+.46,.44,d+.46,accentTrim);
    box(g,x,h+.46,z,w-.36,.14,d-.36,roof);
    // Typology-specific rooftop crown silhouette (breaks uniform box roofline!)
    const crownH=2.0+random()*2.2;
    if(style===1){
      // Office crown frame + cooling unit + slender spire
      box(g,x,h+crownH*.45,z,w*.76,crownH*.9,d*.74,m);
      box(g,x,h+crownH*.92,z,w*.80,.26,d*.78,trim);
      if(!far){
        box(g,x-w*.22,h+crownH+1.6,z-d*.18,.07,3.2,.07,balconyMetal);
        box(g,x-w*.22,h+crownH+3.25,z-d*.18,.14,.14,.14,beaconRed);
      }
    }else if(style===2){
      // Terracotta mixed-use: stepped attic + sloped skylight monitor
      box(g,x,h+crownH*.42,z,w*.68,crownH*.84,d*.68,m);
      box(g,x,h+crownH*.88,z,w*.74,.22,d*.74,trimLight);
      const skyRoof=box(g,x-w*.12,h+crownH*.95+.25,z+d*.08,w*.34,.36,d*.36,darkGlass);
      skyRoof.rotation.x=.22;
    }else if(style===3){
      // Stepped terrace modern: recessed upper penthouse + timber pergola frame
      box(g,x-w*.12,h+crownH*.52,z-d*.10,w*.56,crownH*1.04,d*.56,m);
      box(g,x-w*.12,h+crownH*1.06,z-d*.10,w*.60,.22,d*.60,trim);
      if(!far){
        for(let b=0;b<4;b++)box(g,x+w*.16,h+2.05,z-d*.22+b*(d*.16),w*.28,.08,.10,cedarWood);
        for(const sx of [w*.04,w*.28])for(const sz of [-d*.22,d*.26])box(g,x+sx,h+1.25,z+sz,.10,1.6,.10,cedarWood);
      }
    }else{
      // Manshon: mechanical penthouse + solar panel rack + water tank
      box(g,x+w*.14,h+crownH/2,z-d*.12,w*.46,crownH,d*.48,m);
      box(g,x+w*.14,h+crownH+.12,z-d*.12,w*.49,.24,d*.51,trim);
      if(!far){
        for(let s=0;s<2;s++){
          const panel=box(g,x-w*.20,h+.78,z-d*.14+s*1.25,w*.34,.06,.92,solarPanel);
          panel.rotation.x=.32;
        }
      }
    }
    // Mechanical rooftop condensers
    for(let k=0;k<3;k++){
      box(g,x-w*.26+k*.88,h+.68,z+d*.26,.64,.48,.76,stone[1]);
      box(g,x-w*.26+k*.88,h+.69,z+d*.26+.39,.44,.24,.025,trim);
    }

    const cols=Math.max(2,Math.floor(w/(style===1?1.85:1.65))),rows=floors;
    const street=[...CITY_ROADS.eastWest].sort((a,b)=>Math.abs(a.z-z)-Math.abs(b.z-z))[0];
    const side=opts?.front??Math.sign(street.z-z),front=z+side*d/2;
    for(let f=0;f<rows;f++)for(let c=0;c<cols;c++){
      const base=levelY(f),py=base+levelH(f)-WIN_HEAD-WIN_H/2;
      const frameBot=py-WIN_H/2;
      const px=x-w/2+(c+.5)*w/cols;
      for(const s of [-1,1]){
        const pz=z+s*(d/2+.025),lit=random()>.55;
        const winW = style===1 ? Math.min(1.42, w/cols - .26) : 1.05;
        box(g,px,py,pz,winW,WIN_H,.07,style===2?trimLight:trim);
        box(g,px,py,pz+s*.046,winW-.18,WIN_H-.22,.025,lit?pickGlow():darkGlass);
        if(!far){
          box(g,px,py,pz+s*.065,.045,WIN_H-.20,.025,trim);
          if(style===1) box(g,px,py+.22,pz+s*.065,winW-.18,.04,.025,balconyMetal);
          if(style===2) box(g,px,py+WIN_H/2+.03,pz+s*.06,winW+.14,.10,.12,trimLight);
        }
        box(g,px,frameBot-.085,pz+s*.12,winW+.12,.09,.24,m);
        if(!far)box(g,px,frameBot-.0175,pz+s*.083,winW-.16,.035,.03,trim);
        // Front facade balconies / fins tailored by typology
        if(Math.abs(pz-front)<.04 && f>0){
          if(style===1){
            // Vertical office sun-shading fins
            if(!far)box(g,px+winW/2+.06,py,pz+s*.18,.06,levelH(f)-.22,.28,balconyMetal);
          }else if(style===3){
            // Contemporary deep balcony with glazed railing + cedar accent screen
            box(g,px,base+1.01,pz+s*.24,winW+.14,.08,.38,trimLight);
            box(g,px,base+1.42,pz+s*.41,winW+.14,.055,.055,balconyMetal);
            if(!far){
              box(g,px,base+1.21,pz+s*.41,winW+.06,.38,.025,glassBalcony);
              if(c%2===0)box(g,px+winW/2+.04,base+1.52,pz+s*.24,.06,1.15,.34,cedarWood);
            }
          }else{
            // Manshon / Mixed-use iron balcony + occasional cedar planter
            box(g,px,base+1.01,pz+s*.22,1.13,.07,.32,balconyMetal);
            box(g,px,base+1.37,pz+s*.36,1.13,.055,.055,balconyMetal);
            if(!far)for(let rail=-4;rail<=4;rail++)box(g,px+rail*.125,base+1.19,pz+s*.36,.035,.36,.04,balconyMetal);
            if((c+f+index)%3===0){
              box(g,px,base+1.11,pz+s*.25,.54,.12,.28,cedarWood);
              if(!far)for(let leaf=0;leaf<3;leaf++)box(g,px-.17+leaf*.17,base+1.26,pz+s*.25,.11,.2,.12,planterGreen);
            }
          }
        }
      }
    }
    // Side walls: condensers + architectural windows
    for(let f=0;f<floors;f++){
      const ay=levelY(f)+.48;
      for(const edge of [-1,1]){
        const ax=x+edge*(w/2+.12),az=z+side*.35;
        if((index+f+edge)%2===0){
          box(g,ax,ay,az,.34,.28,.44,trim);
          if(!far){
            box(g,ax,ay-.13,az+side*.24,.22,.025,.025,balconyMetal);
            for(let vent=0;vent<3;vent++)box(g,ax-.09+vent*.09,ay,az+side*.23,.025,.16,.02,balconyMetal);
          }
        }
      }
      if(!far)box(g,x-w/2-.07,ay,z+side*(d/2+.07),.055,.055,.055,cedarWood);
    }
    // Ground-floor shopfront / lobby portal
    const canopyY=LEVEL0-WIN_HEAD+.10,doorH=canopyY-.36;
    const portalW=style===1?Math.min(w*.52,3.4):1.48;
    box(g,x,doorH/2+.02,front+side*.12,portalW,doorH,.08,darkGlass);
    box(g,x,canopyY,front+side*.46,portalW+.75,.11,.96,style===2?awningStripe:trim);
    box(g,x,canopyY-.07,front+side*.46,portalW+.25,.025,.48,glow);
    box(g,x+portalW*.32,1.24,front+side*.18,.04,.46,.04,trimLight);
    // Side elevation windows
    for(let f=0;f<rows;f++)for(let c=0;c<Math.floor(d/2);c++)for(const s of [-1,1]){
      const swz=z-d/2+1+c*2,swy=levelY(f)+levelH(f)-WIN_HEAD-SIDE_WIN_H/2;
      if(!far)box(g,x+s*(w/2+.02),swy,swz,.06,SIDE_WIN_H+.12,1.02,trim);
      box(g,x+s*(w/2+.045),swy,swz,.035,SIDE_WIN_H,.88,random()>.64?pickGlow():darkGlass);
    }
  }
  /**
   * 玩家的可活动范围（米）。
   *
   * 街区边界环、远景围合墙、navWorld 的 `street` 层都以它为基准，所以先在这里声明。
   * 取值与 navWorld 的 street 层 clip **完全一致**（东扩的车站地坪 x[80,150]
   * z[-45,95] 也在里面）——两边同源，「NPC 走得到的地方玩家也走得到」这条不变量
   * 才成立，不会出现宠物能去、玩家却撞上空气墙的裂缝。
   */
  const WALK_BOUNDS={x0:-80,x1:150,z0:-78,z1:165};
  /**
   * 塔楼 footprint 的内缩量（米）。
   *
   * 地块表里同一排的地块只隔 9m，而地块面宽就是 9m——照地块尺寸直接盖，
   * 相邻两栋的主体墙面**恰好共面**（z-fighting），外挑线脚（+0.45）还会互相插进去。
   * 内缩 0.8m 后相邻面之间留出 0.8m，线脚外挑完还剩 0.35m，读起来就是日式街区里
   * 那种窄巷，两个面也不会打架。远景那批本来 18m 间距，不需要缩。
   */
  const TOWER_INSET=.8;
  /**
   * 街区内高楼的落位记录（与下面的 ringPlan 同一套路）。
   *
   * 合批之后单栋楼不可寻址——mergeByMaterial 会把整组按材质压平，一个网格里装着
   * 几十栋楼的几何。要对着"某一栋的正立面"取证（窗台高度、层高节奏这类），
   * 就只能把落位单独发出来。只读，不参与渲染。
   */
  const towerPlan:{id:string;x:number;z:number;w:number;d:number;floors:number;front:number}[]=[];
  scene.userData.towerPlan=towerPlan;
  CITY_LOTS.forEach((lot,index)=>{
    // Near lots have real shop interiors and explicit wall/doorway colliders.
    if(lot.id.endsWith('-19.6'))return; // Replaced by four furnished, walk-in shops in sakuraTown.
    /**
     * 街区内的高楼：**就地**盖在该地块上（走位/朝向全交给 building() 自己按最近的
     * 东西向马路算 side/front）。哪些地块盖高楼由 urbanStreets 的
     * CITY_INBLOCK_TOWER_LOTS 决定——sakuraTown 读同一份集合、跳过这些地块，
     * 一块地只会有一个主人。
     */
    if(!CITY_INBLOCK_TOWER_LOTS.has(lot.id))return;
    const x=lot.x,z=lot.z,w=lot.w-TOWER_INSET,d=lot.d-TOWER_INSET;
    building(district,x,z,w,d,lot.floors,index);
    const street=[...CITY_ROADS.eastWest].sort((a,b)=>Math.abs(a.z-z)-Math.abs(b.z-z))[0];
    towerPlan.push({id:lot.id,x,z,w,d,floors:lot.floors,front:Math.sign(street.z-z)});
    /* 碰撞盒顶面必须跟主体同高。原来写的是 lot.floors*2.8（= 旧的一刀切层高），
     * 层高改成「3.4 + 2.8×(n-1)」后不改这里，盒顶会比楼顶低 0.6m——
     * 站在楼边抬头，头顶最后 0.6m 是能穿过去的。 */
    colliders.push({source:lot.id,min:new THREE.Vector3(x-w/2-.12,0,z-d/2-.12),max:new THREE.Vector3(x+w/2+.12,levelY(lot.floors),z+d/2+.12)});
  });
  mergeByMaterial(district);
  const urbanInfill=createUrbanInfill(scene,colliders);
  colliders.push(...urbanInfill.colliders);
  /* 站前东区 / 沿街陈设 / 西缘服务带。
   *
   * 放在 urbanInfill 之后是有意的：陈设的落位过滤器吃的是"到目前为止的全部碰撞盒"，
   * 排在最后才能把 infill 那批房子也当成禁区，不会把垃圾桶插进人家院里。 */
  const cityDressing=createCityDressing(scene,colliders);
  colliders.push(...cityDressing.colliders);
  const streetStories=createStreetStories(scene,colliders);
  colliders.push(...streetStories.colliders);

  /* 动态车流。**放在最后建**：车身组每帧都在动，一旦被 `mergeByMaterial` 扫到
   * 就会被把变换烘进顶点、再也挪不动（第 298 行那次合批的对象是 `district`，
   * 而车流挂在 scene 上，所以现在是安全的 —— 但别把它挪到 298 之前去）。
   * 它不落位、不吃 `free()` 判据，所以 `colliders` 也不进（恒为空数组）。 */
  const streetTraffic=createStreetTraffic(scene);
  const disposeBlenderVehicles=loadBlenderVehicles(scene);

  /**
   * 远景低模楼：**四面围合**。
   *
   * 原版只铺北面一行公式：`x = -110+(index%16)*18, z = -112-floor(index/16)*22`。
   * 于是从街区里往北看是三层天际线，往南 / 东 / 西看都是一张空沥青一直铺到地平线，
   * 夜里那三个方向连一盏窗灯都没有（取证见 tmp/ring-shots/R1..R4）。
   *
   * 落位改成「到 WALK_BOUNDS 外扩多少米」，不写死坐标：
   *   行距 34 / 56 / 78m（间隔 22），柱距 18m，每面墙 3 排 × 16 列。
   * 北面代入 WALK_BOUNDS 得 z = -112 / -134 / -156、x = -110 + i·18 —— 与旧坐标
   * **逐位相同**，那一面是验收过的样子，落位一个点都不动。
   *
   * 每面墙**单独成组、单独合批**，两个理由：
   *  1. 四面的包围球互相独立 → 看向北面时南墙整面被视锥剔掉，远景的顶点开销因此
   *     只有"全部铺开"的 1/4 左右（远景本来就大半在雾里）；
   *  2. 可以逐面 `visible=false` 单独核账（见 tmp/_probe-ring.mjs）。
   *
   * 四面的 `front` 一律指向街区：北墙 +z（原样）、南墙 -z、西墙 +x、东墙 -x。
   * 东西两墙的 rotY 就是把"正立面在 +z"转到 ±x（推导见 building 的注释）。
   */
  const RING_ROWS=3,RING_COLS=16,RING_ROW_STEP=22,RING_COL_STEP=18;
  const RING_X0=WALK_BOUNDS.x0-30;   // -110：与旧公式同源
  const RING_Z0=WALK_BOUNDS.z0-34;   // -112
  const ringWalls:[string,number,number,(k:number,i:number)=>[number,number]][]=[
    ['skyline-n',0,1,(k,i)=>[RING_X0+i*RING_COL_STEP,RING_Z0-k*RING_ROW_STEP]],
    ['skyline-s',0,-1,(k,i)=>[RING_X0+i*RING_COL_STEP,WALK_BOUNDS.z1+34+k*RING_ROW_STEP]],
    ['skyline-w',Math.PI/2,1,(k,i)=>[WALK_BOUNDS.x0-34-k*RING_ROW_STEP,RING_Z0+RING_COL_STEP+i*RING_COL_STEP]],
    ['skyline-e',-Math.PI/2,1,(k,i)=>[WALK_BOUNDS.x1+34+k*RING_ROW_STEP,RING_Z0+RING_COL_STEP+i*RING_COL_STEP]],
  ];
  /**
   * 已经落位的远景 footprint（含线脚外挑 0.5m 的余量），用来挡掉四面墙在**转角**处的
   * 互穿。南北墙的列距是 18、东西墙的排距也是 18，但两组网格相位差 4m
   * （x = -110+18i 对 x = -114-22k），角上必然有几栋会插在一起。
   * 与其手工挪坐标，不如按"先到先得"落位——远景只在雾里露个剪影，
   * 角上少一栋，好过两栋互穿。
   */
  /**
   * 铁路走廊：远景围合墙**必须在这里让开**。
   *
   * 轨道从 z=-440 一直铺到 +440（sakuraStation 的 TRACK_HALF），也就是说它从北面
   * 和南面那两圈低模楼里**穿过去**。围合墙是按 18m 柱距排的，格点 x = -110+18i
   * 里 i=11 落在 x=88 —— 楼面宽 9m、footprint 恰好 [83,93]，正骑在两条钢轨
   * （x 85.26~91.74）上，等于在铁路上盖了一栋八层楼。
   *
   * 修法是"让开"，不是"挪一挪"：18m 的柱距配 20m 宽的走廊，无论相位怎么平移都
   * 躲不掉（平移 9m 就换成 x=97 落在走廊里）。
   *
   * **宽度是加过一轮的，这一轮才是对的。**
   * 第一版取 [80,100]，也就是绿化带本身的宽度（sakuraStation 里
   * `box(90,-.045,cz,20,.1,cd,M.grass)` 的 x∈[80,100]）。那版**几何上是干净的**
   * ——四道核账全过（算术交集 0、ringPlan 交集 0、钢轨射线全中 0.51、逐顶点扫
   * 无实体），但**视觉上不干净**：i=12 落在 x=106、footprint [101.5,110.5]，
   * 离走廊边缘只剩 1.5m。从道口贴着轨面朝北看（tmp/track-shots/T3），那栋楼的
   * 剪影直接压进钢轨的透视汇聚线里，读起来就是"楼盖在轨道上"。
   *
   * 教训：**"几何不相交"不等于"看起来不在轨道上"**。20m 的走廊在 100m 外的
   * 透视压缩下只剩十几个像素，贴边的楼一定会和轨道糊在一起。判据得按
   * **铁路用地**来留退界，不能按绿化带的宽度。
   *
   * 所以两侧各退 6m，取 [74,106]。代价是 i=10（x=70，footprint [65.5,74.5]）、
   * i=11（x=88，正骑钢轨）、i=12（x=106）三列全被拿掉，南北两面墙各少 6 栋
   * （原来只少 2 栋），铁路处开一个 62m 的口子；这个口子由更外一圈的
   * `skyline-*2`（见下）在后面补上，正好读成"铁道穿过城市、更远处还有一片市中心"。
   *
   * 核账：tmp/_ring-track-overlap.mjs（纯算术，逐栋算交集；实跑输出 内圈挡掉 12 栋、
   * 剩余压轨 0 栋、豁口 x∈[57.00,119.00] 宽 62.00m）+ tmp/_probe-trackclear.mjs
   * （逐顶点扫走廊，报 y > 8 的实体）+ tmp/_probe-rayid.mjs（从道口反打射线，
   * 报第一个非天空命中落点的 x）。
   *
   * 常量本身提到了模块顶层（见上面的 export），riverbank 也要用它让开河堤。
   */
  /**
   * 让开北侧小河的判据（footprint 是否已探进水面）。
   *
   * `CLEAR = 3m` 是跟着 TRACK_GAP 那条教训来的：**"几何不相交"不等于"看起来不在
   * 水里"**。河道只有 14m 宽，从街区看过去整个夹在远景地带里，透视压缩得非常厉害；
   * 一栋贴着水边 1m 立的楼，从这个距离看上去就是"楼泡在河里"。退 3m 才读得干净。
   */
  const RIVER_CLEAR=3;
  const hitsRiver=(f:{z0:number;z1:number})=>f.z1>RIVER_Z_N-RIVER_CLEAR&&f.z0<RIVER_Z_S+RIVER_CLEAR;
  const ringPlaced:{x0:number;x1:number;z0:number;z1:number}[]=[];
  const ringFits=(x:number,z:number,w:number,d:number,rotY:number)=>{
    const axis=Math.abs(Math.cos(rotY))>.5;   // 未旋转 → 面宽 w 沿 x
    const hw=(axis?w:d)/2+.5,hd=(axis?d:w)/2+.5;
    const f={x0:x-hw,x1:x+hw,z0:z-hd,z1:z+hd};
    /* 让开铁路走廊（见 TRACK_GAP）：轨道从这圈楼里穿过去，楼不能压在上面。 */
    if(f.x1>TRACK_GAP[0]&&f.x0<TRACK_GAP[1])return false;
    /* 让开北侧小河：河的东西两端和世界地面一样铺到雾里，所以这是一条**只看 z** 的
     * 带状判据，四面墙都可能压上去。实际被排掉的是东西两墙 i=1 那一列（z=-94）。 */
    if(hitsRiver(f))return false;
    for(const p of ringPlaced)if(f.x0<p.x1&&f.x1>p.x0&&f.z0<p.z1&&f.z1>p.z0)return false;
    ringPlaced.push(f);return true;
  };
  const skyline:THREE.Group[]=[];
  /* 远景合批之后就再也拆不出一栋栋了，落位记录在这里留一份底，给核账脚本
   * （tmp/_probe-ring.mjs）验"四面墙互相不重叠"。挂 scene.userData 而不是返回值，
   * 是为了不经过 RoomScene 再转一手。 */
  scene.userData.ringPlan=ringPlaced;
  for(const [name,rotY,front,at] of ringWalls){
    const wall=new THREE.Group();wall.name=name;wall.userData.sceneCollideSkip=true;scene.add(wall);
    skyline.push(wall);
    CITY_LOTS.forEach((lot,index)=>{
      if(lot.id.endsWith('-19.6'))return;
      const k=Math.floor(index/RING_COLS),i=index%RING_COLS;
      if(k>=RING_ROWS)return;
      const [x,z]=at(k,i);
      if(!ringFits(x,z,lot.w,lot.d,rotY))return;
      /* 远景不登记碰撞盒：玩家的活动范围被边界环限制在街区里，走过去也碰不到，
       * 留着只是永远命中不了的盒，白白占掉第一人称每帧的遍历和 navWorld 的栅格化。 */
      building(wall,x,z,lot.w,lot.d,lot.floors,index,{rotY,front,far:true});
    });
    mergeByMaterial(wall);
  }

  /**
   * 更外一圈：**只留长方体**的都市剪影。
   *
   * 内圈那三排（离街区 34/56/78m）还是"楼"——有线脚、有窗、有女儿墙，因为它们是
   * 天际线的主体、还在能看清立面的距离上。再往外一排就只剩一个体量了：这个距离上
   * 一扇窗已经小于一个像素，画窗纯属浪费。所以"都市感"只能靠**体量的排布和尺度差**
   * 来给，不能靠立面细节。
   *
   * 三条设计线：
   *
   *  1. **高度差要狠。** 基底 14~28 层，再叠 4 个"市中心核"（按距离线性衰减的加成，
   *     实际最多 +22 层），叠加后封顶 50 层；另有约 1/17 的概率直接起一栋 52~64 层的
   *     地标（146~180m）。天际线的高低差是"像不像城市"的第一因素——等高的盒子排一圈
   *     只会读成货架。**基底为什么是 14 而不是 5，见 outFloors 的注释（取证逼出来的）。**
   *  2. **体量要换形。** 6 种 footprint 按散列取，长宽比在 0.58~1.71 之间；
   *     远近叠在一起，疏密才不匀质。
   *  3. **要留空。** 1/5 的格点直接跳过（当街口 / 公园）。不留空的话四面就是一堵
   *     几十米高的实墙，连"城市的边界"都读不出来。
   *
   * 几何上比内圈简单一档：**不建 pivot、不做 rotY**。长方体没有正立面可言，
   * 东西两面墙只要把面宽/进深对调就行，省掉整层"平移回原点→旋转→平移回去"。
   *
   * 走廊同样让开（见 TRACK_GAP）。轨道铺到 ±440，这几排的 z 全在范围内，
   * 所以这一条对南北两面墙是真的起作用，不是走形式。
   */
  const OUT_ROWS=3,OUT_ROW_STEP=38,OUT_BASE=86,OUT_COL_STEP=30,OUT_COLS=13;
  const OUT_X0=WALK_BOUNDS.x0-30;    // -110，与内圈同源
  const OUT_Z0=WALK_BOUNDS.z0-34;    // -112
  /* 面宽 × 进深候选。上限 24×22，配 30/38 的格距，相邻最小净距 6m —— 网格本身
   * 就保证了不互穿，所以这里**不需要**内圈 ringFits 那套逐对求交。 */
  const OUT_FOOT:readonly[number,number][]=[[22,16],[16,16],[24,14],[14,22],[20,18],[18,12]];
  /* 四个"市中心核"（世界坐标 x,z,半径,层数加成）。只有径向簇的话等高线是同心圆，
   * 从天上看很假；四个偏心核半径不一，天际线才有几个能认出来的高点。
   *
   * 加成值从 28/26/24/28 降到 26/24/22/26 是**算过之后**改的：四个核的圆心
   * （-165,-240 等）并不落在 30/38m 的格点上，最近的格点离圆心 55~69m，
   * 所以实际拿到的是 `boost*(1-d/r)`，名义 28 实际最多只有 22。降下来是为了给
   * 下面的基底腾出空间，不然非地标会被上限削平——一削平就又变成一排等高的盒子。
   * 核实际贡献的加成见 tmp/_out-hist2.mjs 的输出（0,1,2,…,18,20,22）。 */
  const OUT_CORES:readonly[number,number,number,number][]=[
    [-165,-240,125,26],[215,-245,140,24],[-180,250,120,22],[205,240,130,26]];
  /**
   * 外圈层数。
   *
   * **基底从 5~13 抬到 14~28，是被取证逼出来的。** 第一版按"比内圈矮一档"来配，
   * 结果整圈几乎看不见：内圈离街区 34/56/78m、最高 12 层 34m，在最北那条街上
   * 离它只有 43m，34m 就是 38°；而外圈首排 129m，同样 34m 只有 15°——被内圈
   * 挡得严严实实。实测（tmp/skyline-shots/S1-north-street）只有 8 栋地标露得出来，
   * 其余 110 栋白做。换算一下：外圈首排要在 43m 处的内圈屋顶线（约 15~28°）之上
   * 露头，需要 13~25 层。所以基底必须整体抬到 14 层以上。
   *
   * 现在 117 栋里 99% 能露头、89% 明显露头（中位数 26 层 73m）。
   * 核账脚本：tmp/_out-hist2.mjs。
   *
   * 地标单独先判、且**不参与基底/核心叠加**：它们要明显高出一档才有"市中心"的
   * 读感。高度按散列在 52~64 层之间散开——第一版所有地标都写死 50 层，8 栋一模
   * 一样高，从街上看是一排齐头的白柱子，反而不像城市。
   */
  const outFloors=(x:number,z:number,index:number)=>{
    if(hash(index,53)%17===0)return 52+hash(index,29)%13;   // 地标 52~64 层（146~180m）
    let f=14+hash(index,17)%15;                             // 基底 14~28 层（40~79m）
    for(const [cx,cz,r,boost] of OUT_CORES){
      const d=Math.hypot(x-cx,z-cz);
      if(d<r)f+=Math.round(boost*(1-d/r));
    }
    f+=hash(index,23)%5-2;                                  // 逐栋抖动，屋顶线才不会齐平
    return Math.max(6,Math.min(50,f));
  };
  const outerPlaced:{x0:number;x1:number;z0:number;z1:number}[]=[];
  scene.userData.outerRingPlan=outerPlaced;
  /**
   * [组名, 面宽是否沿 x, 散列盐, 取坐标]。东西墙只对调面宽/进深，不旋转。
   *
   * **第三个元素（散列盐）是必须的，不是装饰。** 四面墙的格点公式里 (k,i) 的取值范围
   * 完全一样，如果 index 只由 `k*13+i` 决定，那四面墙的留空格、footprint、地标位置
   * 会**逐格重合**——从天上俯视就是一座旋转对称的城市，而且南北两面会立起同样高的
   * 地标。加一个每面墙不同的常数把散列相位错开，四面的图案就各自独立了。
   */
  const outWalls:[string,boolean,number,(k:number,i:number)=>[number,number]][]=[
    ['skyline-n2',true, 0,   (k,i)=>[OUT_X0+i*OUT_COL_STEP, OUT_Z0-OUT_BASE-k*OUT_ROW_STEP]],
    ['skyline-s2',true, 401, (k,i)=>[OUT_X0+i*OUT_COL_STEP, WALK_BOUNDS.z1+34+OUT_BASE+k*OUT_ROW_STEP]],
    ['skyline-w2',false,823, (k,i)=>[WALK_BOUNDS.x0-34-OUT_BASE-k*OUT_ROW_STEP, OUT_Z0+OUT_COL_STEP+i*OUT_COL_STEP]],
    ['skyline-e2',false,1201,(k,i)=>[WALK_BOUNDS.x1+34+OUT_BASE+k*OUT_ROW_STEP, OUT_Z0+OUT_COL_STEP+i*OUT_COL_STEP]],
  ];
  for(const [name,alongX,wSalt,at] of outWalls){
    const wall=new THREE.Group();wall.name=name;wall.userData.sceneCollideSkip=true;scene.add(wall);
    skyline.push(wall);   // 与内圈一起在卸载时释放几何
    for(let k=0;k<OUT_ROWS;k++)for(let i=0;i<OUT_COLS;i++){
      const [x,z]=at(k,i);
      const index=k*OUT_COLS+i+977+wSalt;         // 977 与内圈错开相位，wSalt 与邻墙错开
      if(hash(index,41)%5===0)continue;           // 留空：街口 / 公园
      const [fw,fd]=OUT_FOOT[hash(index,43)%OUT_FOOT.length];
      const w=alongX?fw:fd,d=alongX?fd:fw;
      const f={x0:x-w/2-.5,x1:x+w/2+.5,z0:z-d/2-.5,z1:z+d/2+.5};
      if(f.x1>TRACK_GAP[0]&&f.x0<TRACK_GAP[1])continue;   // 让开铁路走廊
      if(hitsRiver(f))continue;                           // 让开北侧小河
      outerPlaced.push(f);
      const fl=outFloors(x,z,index);
      const h=levelY(fl);
      const om=outerStone[hash(index,47)%outerStone.length];
      // Multi-tier sculpted skyscraper silhouette instead of flat rectangular slabs
      const crownStyle=hash(index,61)%4;
      if(fl>=26){
        // Stepped base shaft + inset upper tower tier + architectural crown
        const mainH=h*.76, upperH=h-mainH;
        box(wall,x,mainH/2,z,w,mainH,d,om);
        const uw=w*.74,ud=d*.74;
        box(wall,x,mainH+upperH/2,z,uw,upperH,ud,om);
        box(wall,x,h+.7,z,uw+.8,1.4,ud+.8,trim);
        if(fl>=42){
          // Landmark skyscraper crown frame, spire & red aviation beacon
          const spireH=14+(hash(index,73)%14);
          box(wall,x,h+3.2,z,uw*.56,4.2,ud*.56,om);
          box(wall,x,h+5.5+spireH/2,z,.55,spireH,.55,trim);
          box(wall,x,h+5.6+spireH,z,1.15,1.15,1.15,beaconRed);
        }else if(crownStyle===1){
          box(wall,x,h+2.4,z,uw*.52,2.6,ud*.52,om);
        }
      }else{
        box(wall,x,h/2,z,w,h,d,om);
        box(wall,x,h+.55,z,w+.5,1.1,d+.5,trim);
        if(crownStyle===2) box(wall,x+w*.14,h+2.2,z-d*.12,w*.48,2.8,d*.48,om);
      }
    }
    mergeByMaterial(wall);
  }

  /**
   * 街区边界：一圈**不可见**的围墙，把第一人称和 NPC 都关在街区里。
   *
   * 为什么必须有它：第一人称没有任何硬性坐标钳位（fpsControls 里只有碰撞盒，
   * 没有 clamp），而可行走的 `street` 地板只有 x[-80,80] z[-78,83]。走出地板之后
   * supportY 返回 null、玩家退回 floorY=0 继续站在世界地面上——也就是说能一路走到
   * 地平线，甚至走进 z≈-110 那圈远景低模楼里。边界环把这条路堵死。
   *
   * 取值就是上面声明的 `WALK_BOUNDS`（x[-80,150] z[-78,95]）——**刻意与 navWorld 的
   * street 层 clip 完全一致**，东扩的车站地坪 x[80,150] z[-45,95] 也在里面。
   * 两边同源的好处是「NPC 走得到的地方玩家也走得到」这条不变量继续成立，不会出现
   * 宠物能去、玩家却撞上空气墙的裂缝。实测这一圈之外只剩远景低模楼，
   * 街区里的手写内容全在里面。
   *
   * 盒子做成 1m 厚、4m 高、四边互相搭接（角上重叠无所谓，碰撞盒重叠无害）：
   *  - **4m 高**：`collidesAt` 只认与「脚底~头顶」区间有交集的盒，而且自身高度
   *    ≤ STEP_UP(0.45) 且顶面不高于脚底+0.45 的盒子会被当成台阶迈过去。4m 两条
   *    都远远躲开，跳也跳不过；
   *  - **1m 厚**：远厚于 `pickOverheadSlabs` 的 maxThickness(0.35)，不会被误认成
   *    「头顶水平板」拿去给街面积水做遮挡剔除（那会误剔掉整条街的反射）。
   *
   * 环本身没有几何体，纯碰撞盒：玩家撞上去只会停住，看不到任何东西。
   */
  const WALL_T=1,WALL_H=4;
  const boundary:Collider[]=[];
  const boundaryWall=(src:string,x0:number,x1:number,z0:number,z1:number)=>{
    boundary.push({source:src,kind:'wall',min:new THREE.Vector3(x0,0,z0),max:new THREE.Vector3(x1,WALL_H,z1)});
  };
  boundaryWall('block-boundary-w',WALK_BOUNDS.x0-WALL_T,WALK_BOUNDS.x0,WALK_BOUNDS.z0-WALL_T,WALK_BOUNDS.z1+WALL_T);
  boundaryWall('block-boundary-e',WALK_BOUNDS.x1,WALK_BOUNDS.x1+WALL_T,WALK_BOUNDS.z0-WALL_T,WALK_BOUNDS.z1+WALL_T);
  boundaryWall('block-boundary-n',WALK_BOUNDS.x0-WALL_T,WALK_BOUNDS.x1+WALL_T,WALK_BOUNDS.z0-WALL_T,WALK_BOUNDS.z0);
  boundaryWall('block-boundary-s',WALK_BOUNDS.x0-WALL_T,WALK_BOUNDS.x1+WALL_T,WALK_BOUNDS.z1,WALK_BOUNDS.z1+WALL_T);

  const foreground=new THREE.Group();foreground.name='authored-roof-and-garden';foreground.userData.sceneCollideSkip=true;scene.add(foreground);
  const cedar=new THREE.MeshStandardMaterial({color:'#7f664b',roughness:.84});
  const leaves=['#314f47','#426653','#63806a'].map(color=>new THREE.MeshStandardMaterial({color,roughness:.92}));
  detailMaterials.push(cedar,...leaves);
  let fgSeed=8831; const fgRnd=()=>{fgSeed=(Math.imul(fgSeed,1664525)+1013904223)>>>0;return fgSeed/4294967296;};
  const roofFoliage=createLeafField(fgRnd,900);
  // Convenience-store roof: standing-seam deck, screened HVAC units, conduits and lush organic planter foliage.
  box(foreground,1.1,3.88,17.6,10.45,.06,6.4,roof);
  for(let x=-3.8;x<6.2;x+=.8)box(foreground,x,3.925,17.6,.025,.025,6.1,trim);
  for(let x=-3.7;x<-.5;x+=1.1){
    box(foreground,x,4.16,19.3,.8,.47,1.1,stone[1]);
    const fanGeo=new THREE.CylinderGeometry(.27,.27,.045,20); ownedGeos.push(fanGeo);
    const fan=new THREE.Mesh(fanGeo,trim);fan.position.set(x,4.42,19.3);foreground.add(fan);
    for(let k=0;k<6;k++)box(foreground,x,4.01+k*.055,18.74,.67,.022,.025,trim);
  }
  // Refrigerant pipe run along HVAC screen
  box(foreground,-2.1,4.04,18.42,3.4,.07,.07,balconyMetal);
  for(let x=-4;x<.2;x+=.18)box(foreground,x,4.38,20.5,.075,.95,.09,cedar);
  for(let z=18.3;z<20.6;z+=.18)box(foreground,-4,4.38,z,.09,.95,.075,cedar);
  function planter(x:number,y:number,z:number,w:number){
    box(foreground,x,y+.19,z,w,.38,.58,trim);
    box(foreground,x,y+.40,z,w-.09,.06,.49,roof);
    box(foreground,x,y+.50,z,w-.16,.18,.38,leaves[0]);
    for(let n=0;n<Math.ceil(w*26);n++){
      roofFoliage.spray(x+(fgRnd()-.5)*(w-.14),y+.54+fgRnd()*.36,z+(fgRnd()-.5)*.38,.14+fgRnd()*.13);
    }
  }
  for(let x=1.4;x<6;x+=1.3)planter(x,3.92,20.4,1.15);
  mergeByMaterial(foreground);
  foreground.add(roofFoliage.build('store-roof-foliage'));

  const skyMaterial=new THREE.ShaderMaterial({side:THREE.BackSide,depthWrite:false,depthTest:true,
    uniforms:{
      top:{value:new THREE.Color('#091a30')},
      mid:{value:new THREE.Color('#2b3563')},
      horizon:{value:new THREE.Color('#516678')},
      sunDir:{value:new THREE.Vector3(-0.36,0.84,0.41)},
      sunColor:{value:new THREE.Color('#fff8e2')},
      cloudShade:{value:new THREE.Color('#89a8c4')},
      dusk:{value:0},
      night:{value:1},
      cloud:{value:.6},
      time:{value:0},
    },
    vertexShader:`varying vec3 vDirection;void main(){vDirection=position;gl_Position=projectionMatrix*modelViewMatrix*vec4(position,1.);gl_Position.z=gl_Position.w;}`,
    fragmentShader:`varying vec3 vDirection;
    uniform vec3 top;uniform vec3 mid;uniform vec3 horizon;
    uniform vec3 sunDir;uniform vec3 sunColor;uniform vec3 cloudShade;
    uniform float dusk;uniform float night;uniform float cloud;uniform float time;
    float hash(vec2 p){return fract(sin(dot(p,vec2(127.1,311.7)))*43758.5453);}
    float noise(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);return mix(mix(hash(i),hash(i+vec2(1.,0.)),f.x),mix(hash(i+vec2(0.,1.)),hash(i+1.),f.x),f.y);}
    float fbm(vec2 p){return noise(p)*.52+noise(p*2.08+vec2(13.1,7.4))*.28+noise(p*4.35-vec2(5.2,9.8))*.14+noise(p*8.9)*.06;}
    void main(){
      vec3 d=normalize(vDirection);
      float h=max(d.y,0.);
      // 3-stop atmospheric sky gradient
      vec3 c=mix(horizon,top,pow(smoothstep(-.06,.62,d.y),.68));
      float band=smoothstep(.00,.24,d.y)*(1.-smoothstep(.26,.58,d.y));
      c=mix(c,mid,band*.66);
      // Directional Mie solar scattering halo + soft sun disc (morning/noon/dusk)
      vec3 sDir=normalize(sunDir);
      float sDot=max(dot(d,sDir),0.);
      float dayVis=(1.-night)*(1.-cloud*.55);
      float mie=pow(sDot,6.)*.32 + pow(sDot,36.)*.45;
      c+=sunColor*mie*dayVis*(.65+dusk*.75);
      float sunDisc=smoothstep(.9984,.9995,sDot)*dayVis*(1.-cloud*.65);
      c+=sunColor*sunDisc*2.2;
      // Layered drifting anime cumulus clouds with sunlit upper rims
      vec2 drift=vec2(time*.008,time*.003);
      vec2 uv=d.xz/(abs(d.y)+.26)+drift;
      float n1=fbm(uv*1.55);
      float n2=fbm(uv*2.8-drift*1.4+vec2(4.2,1.9));
      float dens=smoothstep(.46,.76,n1*.72+n2*.28)*cloud*smoothstep(.01,.22,h);
      float rimSample=fbm((uv+sDir.xz*.07)*1.55);
      float litEdge=clamp((n1-rimSample)*2.8+.58,0.,1.);
      vec3 cLit=mix(horizon*1.12,sunColor,dusk*.55+.22);
      vec3 cCol=mix(cloudShade,cLit,litEdge*(1.-night*.72));
      c=mix(c,cCol,dens*.78);
      // Night stars + glowing moon disc
      if(night>.01){
        vec2 starCell=floor(d.xz/(max(d.y,.15)+.05)*95.);
        float starRnd=hash(starCell);
        float twinkle=.65+.35*sin(time*2.2+starRnd*40.);
        float star=step(.994,starRnd)*smoothstep(.12,.45,h)*twinkle*(1.-dens*1.4);
        c+=vec3(.78,.86,1.)*star*night*.95;
        float moon=dot(d,normalize(vec3(-.48,.55,-.68)));
        c+=vec3(.45,.62,.85)*pow(max(moon,0.),90.)*night*(1.-cloud*.55)*.7;
        c+=vec3(.92,.96,1.)*smoothstep(.9993,.9997,moon)*night*(1.-cloud*.75)*1.4;
      }
      gl_FragColor=vec4(c,1.);
      #include <tonemapping_fragment>
      #include <colorspace_fragment>
    }`});
  /**
   * 天空球（远景大气）。
   *
   * 这个 shader 每个像素要算 3 个八度的 `fract(sin(dot(...)))` 值噪声 + 月亮高光，
   * 是全屏最贵的一段 ALU。所以绘制顺序必须让它「只画真正露出来的像素」：
   *
   *  - 顶点着色器把 z 顶到 `gl_Position.w`（深度恒等于 1.0），配合默认的
   *    LessEqualDepth：只要该像素已经被任何实体写过深度（深度 < 1.0），
   *    深度测试就把它拒掉——**不进入片元着色器**。
   *  - 因此必须 renderOrder 置大、排在所有不透明实体之后。反过来（排在前面、
   *    或 depthTest 关掉）就没有任何像素能被早剔，室内贴着墙看时整屏噪声白算。
   *  - depthWrite 保持 false：天空不写深度，不会挡住它之后的透明物体（玻璃）。
   *
   * 透明物体（玻璃/水汽）在 three 里一律排在不透明之后，所以天空仍会正确地
   * 出现在它们背后；室外看天时几乎没有遮挡，行为与之前一致。
   */
  const sky=new THREE.Mesh(new THREE.SphereGeometry(140,32,16),skyMaterial);sky.name='district-atmosphere';sky.renderOrder=1000;sky.frustumCulled=false;scene.add(sky);

  // Slow drifting petals above the shrine approach and park path.
  const petalPositions=new Float32Array(96*3);
  for(let i=0;i<96;i++){
    const a=i*2.399;
    petalPositions[i*3]=Math.cos(a)*8.2;
    petalPositions[i*3+1]=.6+((i*37)%71)/10;
    petalPositions[i*3+2]=36+((i*19)%190)/10;
  }
  const petalGeometry=new THREE.BufferGeometry();
  petalGeometry.setAttribute('position',new THREE.BufferAttribute(petalPositions,3));
  const petalMaterial=new THREE.PointsMaterial({color:'#ffd4e1',size:.14,transparent:true,opacity:.88,depthWrite:false,sizeAttenuation:true});
  petalMaterial.userData.outlineWeight=0;
  const petals=new THREE.Points(petalGeometry,petalMaterial);petals.name='sakura-drift';petals.frustumCulled=false;scene.add(petals);

  /* ── 暮色与雨夜路灯柔光晕（单次 Points Draw Call，0 额外 PointLight）──
   * 白天完全隐藏；黄昏/夜晚沿街灯、广场灯柱、唐人街灯笼与滨河路灯亮起暖金光晕，
   * 雨雾天略微放大光晕柔和度，显著提升场景氛围层次感。 */
  const haloCoords: Array<[number, number, number]> = [
    ...cityDressing.lampHeads,
    ...sakuraTown.lampHeads,
    ...sakuraStation.lampHeads,
    // Civic avenue lamps
    [-65, 4.95, 100], [-18, 4.95, 100], [30, 4.95, 100], [65, 4.95, 100],
    // Community green garden lanterns & greenway rest-stop bollards
    [-1.65, .78, 39.5], [1.65, .78, 39.5], [-1.65, .78, 51.2], [1.65, .78, 51.2],
    [19.5, .78, 34.0], [37.0, .78, 33.6], [55.0, .78, 34.4],
    // Main apartment street frontage
    [-26, 4.55, 7.2], [-10, 4.55, 7.2], [10, 4.55, 7.2], [26, 4.55, 7.2],
    [-18, 4.55, 13.0], [18, 4.55, 13.0],
    // Global Square European Piazza lamps & Chinatown lantern canopies
    [110.5, 3.92, 122.5], [127.5, 3.92, 122.5], [110.5, 3.92, 135], [127.5, 3.92, 135], [110.5, 3.92, 147.5], [127.5, 3.92, 147.5],
    [139, 5.45, 121], [139, 5.45, 129], [139, 5.45, 137], [139, 5.45, 145], [139, 5.45, 153],
    [135.2, 3.55, 126], [142.8, 3.55, 126], [135.2, 3.55, 140], [142.8, 3.55, 140], [135.2, 3.55, 152], [142.8, 3.55, 152],
  ];
  // Riverbank promenade lamps (skipping railway TRACK_GAP)
  for(const rz of [RIVER_Z_S + .89, RIVER_Z_N - .89]){
    for(let rx=-124;rx<=208;rx+=34){
      if(rx>TRACK_GAP[0]&&rx<TRACK_GAP[1])continue;
      haloCoords.push([rx, 4.55, rz]);
    }
  }
  const haloPositions = new Float32Array(haloCoords.length * 3);
  for(let i=0;i<haloCoords.length;i++){
    haloPositions[i*3]=haloCoords[i][0];
    haloPositions[i*3+1]=haloCoords[i][1];
    haloPositions[i*3+2]=haloCoords[i][2];
  }
  const haloCanvas = document.createElement('canvas'); haloCanvas.width = haloCanvas.height = 128;
  const hctx = haloCanvas.getContext('2d')!;
  const hGrad = hctx.createRadialGradient(64, 64, 2, 64, 64, 64);
  hGrad.addColorStop(0.0, 'rgba(255, 245, 215, 1.0)');
  hGrad.addColorStop(0.22, 'rgba(255, 212, 140, 0.72)');
  hGrad.addColorStop(0.55, 'rgba(255, 182, 95, 0.24)');
  hGrad.addColorStop(1.0, 'rgba(255, 155, 65, 0.0)');
  hctx.fillStyle = hGrad; hctx.fillRect(0, 0, 128, 128);
  const lampHaloTex = trackTex(new THREE.CanvasTexture(haloCanvas));
  lampHaloTex.colorSpace = THREE.SRGBColorSpace;
  const lampHaloGeo = new THREE.BufferGeometry();
  lampHaloGeo.setAttribute('position', new THREE.BufferAttribute(haloPositions, 3));
  ownedGeos.push(lampHaloGeo);
  const lampHaloMat = new THREE.PointsMaterial({
    color: '#ffd696', map: lampHaloTex, size: 3.6, transparent: true, opacity: 0,
    blending: THREE.AdditiveBlending, depthWrite: false, sizeAttenuation: true, fog: true,
  });
  lampHaloMat.userData.outlineWeight = 0;
  detailMaterials.push(lampHaloMat);
  const lampHalos = new THREE.Points(lampHaloGeo, lampHaloMat);
  lampHalos.name = 'streetlamp-glow-halos';
  lampHalos.visible = false;
  lampHalos.renderOrder = 4;
  lampHalos.frustumCulled = false;
  scene.add(lampHalos);

  function prepare(root:THREE.Object3D){
    root.updateMatrixWorld(true);
    root.traverse(o=>{if(!(o instanceof THREE.Mesh))return;
      const convert=(m:THREE.Material)=>{
        if(!(m instanceof THREE.MeshToonMaterial))return m;
        if(converted.has(m))return converted.get(m)!;
        const next=new THREE.MeshStandardMaterial({color:m.color,map:m.map,transparent:m.transparent,opacity:m.opacity,side:m.side,alphaTest:m.alphaTest,depthWrite:m.depthWrite,emissive:m.emissive,emissiveMap:m.emissiveMap,emissiveIntensity:m.emissiveIntensity,roughness:.82});
        next.userData.outlineWeight=0;converted.set(m,next);return next;
      };
      const source=Array.isArray(o.material)?null:o.material as THREE.MeshToonMaterial;
      const road=source?.map===asphaltTexture()||o.name==='world-ground';
      const walk=source?.map===plazaStoneTexture()||source?.map===sidewalkTexture();
      if(road||walk){
        o.material=road?streets.asphalt:streets.paving;
        const geometry=o.geometry.clone(),pos=geometry.attributes.position,uv=geometry.attributes.uv;
        const v=new THREE.Vector3();
        if(uv)for(let i=0;i<pos.count;i++){v.fromBufferAttribute(pos,i).applyMatrix4(o.matrixWorld);uv.setXY(i,v.x/2,v.z/2);}
        o.geometry=geometry;
      }else if(source?.map===curbTexture())o.material=streets.stone;
      else o.material=Array.isArray(o.material)?o.material.map(convert):convert(o.material);
      o.userData.outlineWeight=0;

      const geo=o.geometry;
      if(geo instanceof THREE.BoxGeometry && !(geo instanceof RoundedBoxGeometry)){
        const {width:w,height:h,depth:d}=geo.parameters;
        if(Math.min(w,h,d)>.075&&Math.max(w,h,d)<8){
          const key=`${w},${h},${d}`;let rounded=bevels.get(key);
          if(!rounded){rounded=new RoundedBoxGeometry(w,h,d,1,Math.min(.045,Math.min(w,h,d)*.12));bevels.set(key,rounded);}
          o.geometry=rounded;
        }
      }
    });
  }
  let elapsed=0;
  /* 动态碰撞盒：电车与车流**各自**维护一份，这里每帧合成一个数组交给 RoomScene。
   * 必须是同一个数组对象、原地改内容 —— RoomScene 每帧读
   * `for(const c of districtArt.dynamicColliders) blockerBuf.push(c)`，
   * 换成每帧新建数组会让它读到上一帧的旧引用。 */
  const dynamicColliders:Collider[]=[];
  return {prepare,colliders,boundary,dynamicColliders,
    setEnvironment(period:string,weather:string){
      streetStories.setEnvironment(period);
      sakuraTown.setEnvironment(period,weather);
      /* LUMINA 的内透（幕墙/中庭穹顶/停车楼灯带）。只吃 period，不看天气 ——
       * 商场夜里开灯与下不下雨无关。 */
      civicQuarter.setEnvironment(period);
      /* 世界广场的灯笼 / 欧式窗 / 街灯。同样只吃 period。 */
      globalSquare.setEnvironment(period);
      cityDressing.setEnvironment(period);
      sakuraStation.setEnvironment(period, weather);
      const sky=skyPalette(period,weather);
      streets.setWet(weather==='drizzle'||weather==='storm');
      skyMaterial.uniforms.top.value.set(sky.top);
      skyMaterial.uniforms.mid.value.set(sky.mid);
      skyMaterial.uniforms.horizon.value.set(sky.horizon);
      skyMaterial.uniforms.sunDir.value.set(sky.sunDir[0], sky.sunDir[1], sky.sunDir[2]);
      skyMaterial.uniforms.sunColor.value.set(sky.sunColor);
      skyMaterial.uniforms.cloudShade.value.set(sky.cloudShade);
      skyMaterial.uniforms.dusk.value=sky.dusk;
      skyMaterial.uniforms.night.value=sky.night;
      skyMaterial.uniforms.cloud.value=sky.cloud;
      const isDark = period==='night' || period==='dusk';
      // Daytime windows look like cool sky-reflective architectural glass; dusk/night light up warmly.
      glow.color.set(isDark ? '#ffe1b0' : '#58788c');
      glowIvory.color.set(isDark ? '#fff0d6' : '#658596');
      glowCool.color.set(isDark ? '#d7ecff' : '#4e6f85');
      for(const m of [glow, glowIvory, glowCool]){
        m.roughness = isDark ? .52 : .20;
        m.metalness = isDark ? .08 : .38;
      }
      glow.emissiveIntensity=sky.glow;
      glowIvory.emissiveIntensity=sky.glow*.86;
      glowCool.emissiveIntensity=sky.glow*.74;
      beaconRed.emissiveIntensity=period==='night'?2.2:period==='dusk'?1.5:.25;
      const outGlow=period==='night'?1.45:period==='dusk'?.95:.04;
      for(const m of outerStone)m.emissiveIntensity=outGlow;
      const wetMist = weather==='drizzle'||weather==='storm';
      lampHalos.visible = isDark;
      lampHaloMat.opacity = period==='night' ? (wetMist ? .86 : .72) : period==='dusk' ? (wetMist ? .52 : .42) : 0;
      lampHaloMat.size = wetMist ? 4.3 : 3.5;
      /* 不再写 scene.fog：雾的距离与颜色由 RoomScene 经 atmosphere.fogFor 统一写入，
       * 这里只负责自己的天空 shader 与各子系统的自发光。见 atmosphere.ts 的说明。 */
    },
    update(camera:THREE.Camera,dt:number){
      sky.position.copy(camera.position);
      elapsed+=dt;
      skyMaterial.uniforms.time.value=elapsed;
      streetStories.update(elapsed);
      sakuraTown.update(elapsed);civicQuarter.update(elapsed);sakuraStation.update(dt,camera);streetTraffic.update(dt,camera);
      dynamicColliders.length=0;
      for(const c of sakuraStation.dynamicColliders)dynamicColliders.push(c);
      for(const c of streetTraffic.dynamicColliders)dynamicColliders.push(c);
      const positions=petalGeometry.attributes.position as THREE.BufferAttribute;
      for(let i=0;i<positions.count;i++){
        const baseY=.6+((i*37)%71)/10;
        const phase=elapsed*.45+i*.71;
        const fall=((baseY-.6-elapsed*(.34+(i%4)*.04))%8.2+8.2)%8.2;
        positions.setY(i,.6+fall);
        positions.setX(i,Math.cos(i*2.399+phase*.13)*8.2+Math.sin(phase)*.48);
        positions.setZ(i,36+((i*19)%190)/10+Math.sin(phase*.7)*.38);
      }
      positions.needsUpdate=true;
    },
    dispose(){disposeBlenderVehicles();streetStories.dispose();urbanInfill.dispose();cityDressing.dispose();streetTraffic.dispose();worldStreetLife.dispose();globalSquare.dispose();civicQuarter.dispose();sakuraStation.dispose();sakuraTown.dispose();streets.dispose();petalGeometry.dispose();petalMaterial.dispose();roofFoliage.material.dispose();roofFoliage.texture.dispose();roofFoliage.geometry.dispose();for(const t of ownedTextures)t.dispose();for(const g of ownedGeos)g.dispose();for(const m of detailMaterials)m.dispose();for(const m of converted.values())m.dispose();for(const g of bevels.values())g.dispose();
      /* 远景四面墙的合批几何是自己 merge 出来的，不在上面任何一处缓存里，要单独放。
       * 材质是共享的（stone/trim/roof…），不能在这里 dispose。 */
      for(const wall of skyline)wall.traverse(o=>{const mesh=o as THREE.Mesh;if(mesh.isMesh)mesh.geometry.dispose();});}
  };
}
