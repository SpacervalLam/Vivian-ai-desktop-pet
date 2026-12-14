import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {existsSync} from 'node:fs';
import {createHash} from 'node:crypto';
import sharp from 'sharp';

const vocab=JSON.parse(await readFile('src/chibi/animations.json','utf8'));
const manifest=JSON.parse(await readFile('src/chibi/nativeMotions.json','utf8'));
const registry=await readFile('src/chibi/motionRegistry.ts','utf8');
const canvas=await readFile('src/components/ChibiPetCanvas.tsx','utf8');

// 导入包自带动作声明与素材根：内置角色读词汇表、素材在 public 下，导入角色读自己的
// character.json、素材在 character-packs/<id>/assets 下，两张表必须都能对上。
const PACKS=new Map();
for(const id of ['vivian','nana','deepseek','claude','chatgpt']){
 const path=`character-packs/${id}/character.json`;
 if(existsSync(path))PACKS.set(id,JSON.parse(await readFile(path,'utf8')));
}
const assetPath=(character,path)=>PACKS.has(character)
 ?`character-packs/${character}/assets${path}`
 :`public${path}`;
const assetFor=(character,template,direction)=>assetPath(character,
 template.replaceAll('{character}',character).replaceAll('{direction}',direction??'left'));
const ATLAS_LOOPS=new Set(['dizzy','talk','listen']);
function specOf(character,motion){
 if(ATLAS_LOOPS.has(motion)){
  const clip=manifest.entries.find(row=>row.character===character&&row.motion===motion);
  return clip&&{frames:clip.frames,loop:true,durations:Array.from({length:clip.frames},
   (_,i)=>Math.round((i+1)*1000/24)-Math.round(i*1000/24))};
 }
 const packaged=PACKS.get(character)?.animations?.[motion];
 if(packaged)return packaged;
 const entry=vocab.animations.find(animation=>animation.name===motion);
 return entry?{...entry,...entry.characterOverrides?.[character]}:null;
}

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

// 仍由外部时钟逐帧推进的两类：走动（帧数与帧间隔随位移推导，固定 24fps 会让腿和
// 窗口位移脱钩）与倚墙（每帧的横向贴墙偏移由实时窗口几何算出，必须逐帧施加）。
const FRAME_CLOCK_ONLY=new Set(['walk','lean']);
// 需要倒着播的动作：正放和倒放共用一份素材。只有还声明了 sheet 的角色留在图集上
// （浏览器不能倒带动图）；烤出 `role='reverse'` 倒放片段的角色按原生校验。
const REVERSIBLE_SHEETS=new Set(['turn','busy-in','edge','edge-bottom']);
// walkPlan 读取每个角色的步态周期。ChatGPT 的左右图集都是 27 格，每格 42ms。
const WALK_CYCLE_MS={chatgpt:1134,deepseek:Math.round(26*1000/24)};
const appliesTo=(animation,character)=>animation.characters?animation.characters.includes(character)
 :!(animation.excludedCharacters??[]).includes(character);

const rows=new Map(manifest.entries.map(row=>[`${row.character}:${row.motion}:${row.direction??''}:${row.role??''}`,row]));
const atlasOnly=process.argv.includes('--atlas');
const atlasRows=manifest.entries.filter(row=>ATLAS_LOOPS.has(row.motion)||row.motion==='happy');
for(const character of [...PACKS.keys()]){
 for(const motion of ['happy',...ATLAS_LOOPS]){
  assert.ok(rows.has(`${character}:${motion}::`),`${character}/${motion}: complete atlas motion`);
 }
}
const seen=new Set();
for(const row of atlasOnly?atlasRows:manifest.entries){
 assert.notEqual(row.motion,'blink','眨眼由局部眼睑动画渲染');
 const spec=specOf(row.character,row.motion);
 assert.ok(spec,`${row.character}/${row.motion}: 动作在角色自己的表里声明过`);
 // 可逆动作（转身、掏手机、离边）在还没烤出倒放片段的角色上仍共享图集：
 // 声明里带 sheet 就按图集路径校验，旧动图只是给已安装旧包留的备份。
 if(REVERSIBLE_SHEETS.has(row.motion)&&spec.sheet){
  assert.ok(!existsSync(assetPath(row.character,row.path)),`${row.character}/${row.motion}: 旧动图仅供已安装旧包使用`);
  continue;
 }
 assert.ok(!FRAME_CLOCK_ONLY.has(row.motion),`${row.motion}: 逐帧推进的动作不该烤成动图`);
 assert.ok(spec.directions ? spec.directions.includes(row.direction) : row.direction == null,
  `${row.character}/${row.motion}: 方向名与词汇表一致`);
 const animated=assetPath(row.character,row.path);
 assert.ok(existsSync(animated),`${row.character}/${row.motion}: 生成了 ${animated}`);
 const buffer=await readFile(animated);
 const info=animationInfo(buffer);
 if(atlasOnly||row.character==='deepseek'){
  assert.deepEqual(info.durations,Array.from({length:row.frames},
   (_,i)=>Math.round((i+1)*1000/24)-Math.round(i*1000/24)),
  `${row.character}/${row.motion}: exact 24 fps sampling`);
 }
 const side=row.cell+2*(row.pad??0);
 // 单帧素材存成静态 WebP，没有 ANMF 段可量，按「一帧、一个格长」还原它的时间轴。
 const stillClip=spec.frames===1;
 const clipFrames=info.frames||(stillClip?1:0);
 const clipTotal=info.total||(stillClip?spec.durations[0]:0);
 assert.deepEqual(info.size,[side,side],`${row.character}/${row.motion}: 画布含留白`);
 assert.equal(clipFrames,row.frames,`${row.character}/${row.motion}: 帧数与清单一致`);
 assert.equal(clipTotal,row.durationMs,`${row.character}/${row.motion}: 总时长与清单一致`);
 // 循环动作必须无限循环，一次性动作必须只播一遍——浏览器靠这个在播完后停在末帧，
 // 转身收尾的侧身定格就是靠它撑住的（写成无限循环，转身会自己转回去）。
 if(row.role==='reverse'){
  // 预烤倒放：帧数与总时长必须和正向完全一致（只是顺序反过来），并且只播一遍。
  const forward=rows.get(`${row.character}:${row.motion}:${row.direction??''}:`);
  assert.ok(forward,`${row.character}/${row.motion}: 倒放必须有对应的正向动图`);
  assert.equal(info.frames,forward.frames,`${row.character}/${row.motion}/reverse: 帧数与正向一致`);
  assert.equal(info.total,forward.durationMs,`${row.character}/${row.motion}/reverse: 总时长与正向一致`);
  assert.equal(info.loop,1,`${row.character}/${row.motion}/reverse: 只播一遍`);
  assert.match(row.path,/-reverse-animated\.webp$/,`${row.character}/${row.motion}: 倒放文件名可辨`);
 } else {
  // 单帧插画（clipboard）没有节奏可言，要的是稳定定格而不是帧率；它也不会带
  // ANIM 段（没有循环次数可读），只是一个普通静图。
  if(spec.frames===1){
   assert.ok(info.frames===0||info.frames===1,`${row.character}/${row.motion}: 单帧静图`);
   assert.ok(info.loop===null||info.loop===1,`${row.character}/${row.motion}: 单帧不带循环`);
  } else {
  assert.equal(info.loop,spec.loop?0:1,
   `${row.character}/${row.motion}: 循环语义与词汇表一致（${spec.loop?'循环':'单次'}）`);
   const expected=spec.durations.reduce((sum,value)=>sum+value,0);
   assert.ok(Math.abs(info.total-expected)/expected<=.03,
    `${row.character}/${row.motion}: ${info.total}ms vs 图集 ${expected}ms`);
   // 一次性动作的末帧是「播完停在末格」的定格，那一段时长不参与运动节奏：
   // 把它算进平均帧率会把慢收尾的片段误判成掉帧。
   const moving=spec.loop?{frames:info.frames,total:info.total}
    :{frames:Math.max(1,info.frames-1),total:Math.max(1,info.total-(info.durations.at(-1)??0))};
   const fps=1000*moving.frames/moving.total;
   assert.ok(fps>=20,`${row.character}/${row.motion}: ${fps.toFixed(1)}fps`);
   // 原画本身就快于目标帧率的动作（眨眼 30ms 一格）不需要补帧，只需不丢帧。
   assert.ok(info.frames>=spec.frames,`${row.character}/${row.motion}: 不少于原画帧数`);
  }
 }
 if(row.pad)assert.equal(row.pad%32,0,`${row.character}/${row.motion}: 留白按 32px 对齐`);
 assert.equal(buffer.length,row.bytes,`${row.character}/${row.motion}: 字节数与清单一致`);
 assert.equal(createHash('sha256').update(buffer).digest('hex'),row.sha256,
  `${row.character}/${row.motion}: SHA-256 与清单一致`);
if(!row.role)seen.add(`${row.character}:${row.motion}:${row.direction??''}`);
 const meta=await sharp(animated).metadata();
 assert.deepEqual([meta.width,meta.height,meta.hasAlpha],[side,side,true],
  `${row.character}/${row.motion}: 带透明通道的方形画布`);
 // 单帧静图没有帧序列可扫（也没有 ANMF），镜面与透明已经由上面的画布断言覆盖。
 if(info.frames>1){
 const {data,info:raw}=await sharp(animated,{animated:true}).ensureAlpha().raw().toBuffer({resolveWithObject:true});
 const pages=raw.pages??info.frames;
 assert.equal(pages,info.frames,`${row.character}/${row.motion}: 可解码帧数`);
 const pageHeight=raw.height/pages;
 for(const page of [0,Math.floor(info.frames/2),info.frames-1]){
  let opaque=0,visible=0;
  for(let y=0;y<pageHeight;y++)for(let x=0;x<side;x++){
   const alpha=data[((page*pageHeight+y)*side+x)*4+3];
   if(alpha>128)opaque++;if(alpha)visible++;
  }
  assert.ok(opaque>1000,`${row.character}/${row.motion}/${page}: 画面有内容`);
  assert.ok(visible<side*side*.8,`${row.character}/${row.motion}/${page}: 背景透明`);
 }
 }
}

if(atlasOnly){
 console.log(`Verified ${atlasRows.length} new atlas actions at 24 fps.`);
 process.exit(0);
}

// 覆盖面：除逐帧推进的动作外，图集已经全部出仓库，每一个动作都必须真的烤出原生动图，
// 不能再有「声明了却没人画」的缺口。内置角色与导入包各自成组，两边都要点满。
const suites=[...vocab.characters.map(id=>[id,vocab.animations]),
 ...[...PACKS].map(([id,manifest])=>[id,Object.values(manifest.animations)])];
let expected=0;
for(const [character,animations] of suites){
 for(const animation of animations){
  const spec=specOf(character,animation.name);
  if(!spec)continue;
  const tag=`${character}/${animation.name}`;
  if(animation.name==='blink'||FRAME_CLOCK_ONLY.has(animation.name))continue;
  // 可逆动作只有在角色还声明了图集时才走逐帧路径；已经烤出倒放片段的角色按原生校验。
  if(REVERSIBLE_SHEETS.has(animation.name)&&spec.sheet)continue;
  // 条目可以只声明给部分角色（`characters` / `excludedCharacters`），别把不适用的人算成缺口。
  if(!appliesTo(animation,character))continue;
  assert.equal(spec.sheet,undefined,`${tag}: 图集已出仓库，声明里不该再留 sheet`);
  const directions=spec.directions??[null];
  for(const direction of directions){
   expected++;
   assert.ok(seen.has(`${character}:${animation.name}:${direction??''}`),
    `${tag}${direction?`-${direction}`:''}: 缺少原生动图`);
  }
 }
}

const padded=manifest.entries.filter(row=>row.pad).map(row=>`${row.character}/${row.motion}`);
console.log(`Chibi native motions: ${manifest.entries.length} animated WebPs cover ${expected} baked motions; `
 +`${padded.length?`baked margin on ${padded.join(', ')}`:'no baked margin needed'}.`);

// 不烤成动图的走动与倚墙，节奏同样不能掉队：原画之间每段都细分到不超过 1/24 秒，
// 否则 68-90ms 的原画间隔会让整段僵在 12-15fps。总时长必须原样保留——walkPlan 用
// 总时长推地面速度，一改脚就会打滑。
for(const [character,animations] of suites){
 for(const animation of animations){
  if(!FRAME_CLOCK_ONLY.has(animation.name)&&!REVERSIBLE_SHEETS.has(animation.name))continue;
  if(!appliesTo(animation,character))continue;
  const spec=specOf(character,animation.name);
  if(!spec.sheet){
   // 已经烤出正放+倒放片段的角色：可逆动作不再需要图集，改由上面的原生校验负责。
   assert.ok(REVERSIBLE_SHEETS.has(animation.name),`${character}/${animation.name}: 逐帧推进的动作必须留在图集上`);
   continue;
  }
  for(const direction of spec.directions??[null]){
   const sheet=assetFor(character,spec.sheet,direction);
   if(!existsSync(sheet))continue;
   const tag=`${character}/${animation.name}${direction?`-${direction}`:''}`;
   const total=spec.durations.reduce((sum,value)=>sum+value,0);
   assert.equal(spec.durations.length,spec.frames,`${tag}: 每格都有自己的时长`);
   const moving=spec.loop?spec.durations:spec.durations.slice(0,-1);
   if(FRAME_CLOCK_ONLY.has(animation.name)){
    assert.ok(Math.max(...moving)<=42,`${tag}: 没有一格停留超过 1/24 秒（实测 ${Math.max(...moving)}ms）`);
    assert.ok(1000*moving.length/moving.reduce((sum,value)=>sum+value,0)>=22,
     `${tag}: 平均帧率不低于 22fps`);
   }
   if(character==='deepseek'){
    assert.deepEqual(spec.durations,Array.from({length:spec.frames},
      (_,i)=>Math.round((i+1)*1000/24)-Math.round(i*1000/24)),`${tag}: exact 24 fps sheet`);
   }
   if(animation.name==='walk')assert.equal(total,WALK_CYCLE_MS[character]??1090,`${tag}: 走动周期时长与 walkPlan 的地面速度绑定`);
   const meta=await sharp(sheet).metadata();
   assert.deepEqual([meta.width,meta.height],[spec.cols*512,spec.rows*512],`${tag}: 网格与图集尺寸一致`);
   assert.ok(spec.cols*spec.rows>=spec.frames,`${tag}: 格位够放每一帧`);
  }
 }
}
