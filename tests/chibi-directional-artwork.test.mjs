import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import sharp from 'sharp';
import { build } from 'esbuild';
import { characterAssetPath } from './helpers/character-assets.mjs';

const ids=['vivian','nana','deepseek','claude','chatgpt'];
const packs=await Promise.all(ids.slice(2).map(async id=>({manifest:JSON.parse(await readFile(`character-packs/${id}/character.json`,'utf8')),root:resolve('character-packs',id)})));
const bundle=await build({stdin:{contents:`import {initializeCharacterPackages} from './src/characterPackages';await initializeCharacterPackages();export * from './src/chibi/motionRegistry';`,resolveDir:process.cwd()},bundle:true,write:false,platform:'node',format:'esm',plugins:[{name:'packages',setup(b){
 b.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'native'}));
 b.onLoad({filter:/.*/,namespace:'native'},()=>({contents:`export const invoke=async()=>(${JSON.stringify({active:packs})});export const convertFileSrc=p=>p;`}));
}}]});
const registry=await import('data:text/javascript;base64,'+Buffer.from(bundle.outputFiles[0].text).toString('base64'));
const hash=bytes=>createHash('sha256').update(bytes).digest('hex');

function deepSeekFootSpan(cell) {
  const size = 512;
  let left = size;
  let right = -1;
  // The approved profile's hem is above this band, so hair and skirt cannot count as stride.
  for (let y = 446; y < 480; y++) {
    for (let x = 0; x < size; x++) {
      if (cell[(y * size + x) * 4 + 3] <= 128) continue;
      left = Math.min(left, x);
      right = Math.max(right, x);
    }
  }
  return right - left + 1;
}

// 只剩走动还挂在图集上：其余动作都播预烤动图，左右朝向由各自的动图承担。
for(const id of ids)for(const name of ['walk']){
 const spec=registry.resolveMotion(name,id);
 assert.equal(spec.mirrorRight,false,'asymmetric characters must not be reflected');
 const left=registry.sheetUrl(spec,id,'left'),right=registry.sheetUrl(spec,id,'right');
 assert.notEqual(left,right);
 assert.match(left,/-left-sheet\.webp$/);assert.match(right,/-right-sheet\.webp$/);
 const source=direction=>{const url=registry.sheetUrl(spec,id,direction);return url.startsWith('/')?characterAssetPath('public'+url):url;};
 const leftPixels=await sharp(source('left')).ensureAlpha().raw().toBuffer();
 const rightPixels=await sharp(source('right')).ensureAlpha().raw().toBuffer();
 const footSpans = { left: [], right: [] };
 for(let frame=0;frame<spec.frames;frame++){
  const a=Buffer.alloc(512*512*4),b=Buffer.alloc(512*512*4);
  for(let y=0;y<512;y++){
   const at=((Math.floor(frame/spec.cols)*512+y)*spec.cols*512+frame%spec.cols*512)*4;
   leftPixels.copy(a,y*2048,at,at+2048);rightPixels.copy(b,y*2048,at,at+2048);
  }
  if (id === 'deepseek') {
    footSpans.left.push(deepSeekFootSpan(a));
    footSpans.right.push(deepSeekFootSpan(b));
  }
  const mirrored=await sharp(a,{raw:{width:512,height:512,channels:4}}).flop().raw().toBuffer();
  // Compare visible RGBA only; encoder noise beneath alpha zero is immaterial.
  for(const cell of [mirrored,b])for(let k=0;k<cell.length;k+=4)if(!cell[k+3])cell.fill(0,k,k+4);
  assert.notEqual(hash(mirrored),hash(b),`${id}/${name}/${frame}: independently drawn, not a mirrored left cell`);
 }
 if (id === 'deepseek') {
  for (const [direction, spans] of Object.entries(footSpans)) {
   const passing = Math.min(...spans);
   const striding = Math.max(...spans);
   assert(passing > 0 && striding - passing >= 40,
    `deepseek/walk/${direction}: feet must visibly separate and cross (${passing}–${striding}px)`);
  }
 }
 for(const direction of ['left','right'])for(let frame=0;frame<spec.frames;frame++){
  const style=registry.frameStyle(spec,frame,id,direction);
  assert(Number(style.scale)>0,`${id}/${name}/${direction}: no negative horizontal scale`);
  assert(style.backgroundImage.includes(`-${direction}-sheet.webp`));
 }
 if(ids.indexOf(id)<2){
  // 发布压缩语料现在逐角色取自各自角色包，包清单必须真的登记这两张走动图。
  const manifest=JSON.parse(await readFile(`character-packs/${id}/character.json`,'utf8'));
  for(const direction of ['left','right'])assert.ok(
   `assets/chibi/${id}-walk-${direction}-sheet.webp` in manifest.files,
   `${id}: packed walk ${direction} sheet`);
 } else assert(packs.find(p=>p.manifest.id===id).manifest.independent_directions);
}
console.log('Five characters: independent left/right walk sheets, positive transforms, distinct art and release coverage passed.');
