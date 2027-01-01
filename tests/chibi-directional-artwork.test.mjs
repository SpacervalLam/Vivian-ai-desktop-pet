import { ids, packs, registry } from './helpers/packaged-motions.mjs';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import sharp from 'sharp';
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

for(const {manifest} of packs){
 const { id } = manifest;
 const name='walk';
 const spec=registry.resolveMotion(name,id);
 const mirroredRight=manifest.animations.walk.mirrorRight===true;
 assert.equal(spec.mirrorRight,mirroredRight,`${id}: reflection requires explicit opt-in`);
 const left=registry.sheetUrl(spec,id,'left'),right=registry.sheetUrl(spec,id,'right');
 if(mirroredRight)assert.equal(left,right);
 else assert.notEqual(left,right);
 assert.match(left,/-left-sheet\.webp$/);
 assert.match(right,mirroredRight?/-left-sheet\.webp$/ : /-right-sheet\.webp$/);
 const source=direction=>registry.sheetUrl(spec,id,direction);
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
  if(mirroredRight){assert(a.equals(b));continue;}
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
  const reflected=mirroredRight && direction==='right';
  const xScale=parseFloat(style.scale??'1');
  assert.equal(Math.sign(xScale), reflected?-1:1, `${id}/${name}/${direction}: reflection`);
  const suffix=reflected?'left':direction;
  assert(style.backgroundImage.includes(`-${suffix}-sheet.webp`));
  assert(`assets/chibi/${id}-walk-${suffix}-sheet.webp` in manifest.files);
 }
}
console.log(`Verified walk artwork, directions, transforms and packaged files for ${ids.length} characters.`);
