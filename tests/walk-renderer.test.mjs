import assert from 'node:assert/strict';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { build } from 'esbuild';
import { chromium } from 'playwright';
import { characterAssetPath } from './helpers/character-asset-path.mjs';

const release = process.argv.includes('--release');
const packageRoot = release ? 'tmp/character-release' : 'character-packs';
const packageIds = ['vivian', 'nana', 'deepseek', 'claude', 'chatgpt'];
const packages = await Promise.all(packageIds.map(async id => ({
  manifest: JSON.parse(await readFile(`${packageRoot}/${id}/character.json`, 'utf8')),
  root: id,
})));
const built=await build({stdin:{contents:`
import React,{createRef} from 'react';import {createRoot} from 'react-dom/client';
import {initializeCharacterPackages} from './src/characterPackages';import {setCharacterId} from './src/characterContext';
import {ChibiPetCanvas} from './src/components/ChibiPetCanvas';
import {runSlide} from './src/chibi/slideTrack';
await initializeCharacterPackages();setCharacterId(new URL(location.href).searchParams.get('id'));
const ref=createRef();window.pet=ref;window.runSlide=runSlide;
createRoot(document.getElementById('root')).render(<ChibiPetCanvas ref={ref} previewMode ambientMotionEnabled={false} mouseFollowMode='off' onReady={()=>window.ready=true}/>);
`,loader:'tsx',resolveDir:process.cwd()},bundle:true,write:false,format:'esm',outfile:'renderer.js',external:['/chibi/*'],plugins:[{name:'native-walk-fixture',setup(b){
 b.onResolve({filter:/^@tauri-apps\/api\//},args=>({path:args.path,namespace:'native'}));
 b.onLoad({filter:/.*/,namespace:'native'},()=>({contents:`export const invoke=async name=>name==='character_package_status'?${JSON.stringify({active:packages,installed:packages.map(p=>p.manifest)})}:null;export const convertFileSrc=path=>'http://walk-render.test/'+path;export const listen=async()=>()=>{};export const getCurrentWindow=()=>({label:'test'});export const getAllWindows=async()=>[];export const currentMonitor=async()=>null;`}));
 b.onResolve({filter:/\/stores\/useAppStore$/},()=>({path:'store',namespace:'state'}));
 b.onLoad({filter:/.*/,namespace:'state'},()=>({contents:`const state={presenceState:'online',dockState:'Off',settledBubbles:[]};export const useAppStore=Object.assign(fn=>fn(state),{getState:()=>state});`}));
 b.onResolve({filter:/\/hooks\/useDesktopPhysics$/},()=>({path:'physics',namespace:'physics'}));
 b.onLoad({filter:/.*/,namespace:'physics'},()=>({contents:`export const useDesktopPhysics=()=>({airborne:false,error:null});`}));
}}]});
const js=built.outputFiles.find(f=>f.path.endsWith('.js')).text;
const css=built.outputFiles.find(f=>f.path.endsWith('.css')).text;
const browser=await chromium.launch({channel:'chrome',headless:true});
try{
 const page=await browser.newPage({viewport:{width:512,height:512}});const errors=[];
 page.on('pageerror',e=>errors.push(e.message));
 await page.route('http://walk-render.test/**',async route=>{
  const url=new URL(route.request().url());
  const match=url.pathname.match(/^\/(vivian|nana|deepseek|claude|chatgpt)\/assets\/(.+)$/);
  if(match)return route.fulfill({contentType:'image/webp',body:await readFile(resolve(packageRoot,match[1],'assets',match[2]))});
  if(url.pathname.startsWith('/chibi/')){
   if(release)return route.fulfill({status:404});
   try { return await route.fulfill({contentType:'image/webp',body:await readFile(characterAssetPath('public'+url.pathname))}); }
   catch(error){ if(error.code !== 'ENOENT')throw error; return route.fulfill({status:404}); }
  }
  return route.fulfill({contentType:'text/html',body:`<style>body{margin:0;background:#efedf4}${css}</style><div id="root"></div><script type="module">${js}</script>`});
 });
 const builtin = JSON.parse(await readFile('src/chibi/animations.json', 'utf8')).animations.find(spec => spec.name === 'walk');
 // 内置角色可以自带网格（characterOverrides），和词表默认值不同——渲染器本身按角色取规格，
 // 这里的断言也必须按角色取，否则会把「合法的自有帧数」当成越界。
 const walkSpec = id => {
  const packaged = packages.find(p => p.manifest.id === id)?.manifest.animations.walk;
  return packaged ?? { ...builtin, ...(builtin.characterOverrides?.[id] ?? {}) };
 };
 const traces=[];
 for(const id of ['vivian','nana','deepseek','claude','chatgpt'])for(const direction of ['left','right']){
  await page.goto(`http://walk-render.test/?id=${id}`);await page.waitForFunction(()=>window.ready&&window.pet.current);
  const trace=await page.evaluate(async direction=>{
   const samples=[];let recording=true;
   const sprite=document.querySelector('.chibi-pet-sprite');
   // 动作只要有原生动图就走 <img> 播放，图集定位与背景图都不再出现在 sprite 上，
   // 所以取样要把「当前画的是哪张图」一并记下来，否则分不清是原生还是图集。
   const view=()=>({scale:sprite.style.scale,sheet:sprite.style.backgroundImage,position:sprite.style.backgroundPosition,
     native:sprite.querySelector('.chibi-pet-native')?.getAttribute('src')??null});
   const sample=()=>{samples.push({at:performance.now(),...view(),scale:sprite.style.scale});if(recording)requestAnimationFrame(sample);};
   requestAnimationFrame(sample);
   const start=performance.now();const turned=await window.pet.current.playTurn(direction);const turnEnd=performance.now();
   await new Promise(requestAnimationFrame);
   const tail=view();
   const walking=window.pet.current.playWalk(direction,28,78);
   await new Promise(requestAnimationFrame);
   const entry=view();
   const walked=await walking;const walkEnd=performance.now();
   const returned=await window.pet.current.playTurnBack();
   await new Promise(requestAnimationFrame);recording=false;
   return {turned,walked,returned,tail,entry,turnMs:turnEnd-start,walkMs:walkEnd-turnEnd,samples};
  },direction);
  assert(trace.turned&&trace.walked&&trace.returned,
    `${id}/${direction}: turn=${trace.turned}, walk=${trace.walked}, return=${trace.returned}`);
  assert(trace.turnMs<450,`${id}/${direction}: turn stays brisk including first load (${trace.turnMs.toFixed(1)}ms)`);
  assert(Math.abs(trace.walkMs-2184)<120,`${id}/${direction}: walking shares the requested movement duration`);
  // 转身的收尾必须停在侧身那一格：原生播放时末帧由动图自己撑住（单次播放的 WebP
  // 播完停在最后一帧），图集路径仍靠 background-position 定位到末格。
  if(trace.tail.native)assert(trace.tail.native.includes(`-turn-${direction}-animated.webp`),
    `${id}/${direction}: 转身收尾停在本方向的单次播放动图`);
  else assert.equal(trace.tail.position,'100% 100%');
  assert.equal(trace.entry.position,'0% 0%');
  const turnSpec = packages.find(p => p.manifest.id === id).manifest.animations.turn;
  const sheetName = spec => spec.sheet.replace('{direction}', direction).split('/').at(-1);
  const mirrored = spec => direction === 'right' ? !!spec.mirrorRight : !!spec.mirrorLeft;
  if (!trace.tail.native) {
   assert(trace.tail.sheet.includes(sheetName(turnSpec)), id + '/' + direction + ': turn artwork');
   assert.equal(parseFloat(trace.tail.scale || '1') < 0, mirrored(turnSpec));
  }
  const walkingSheet = sheetName(walkSpec(id));
  assert(trace.entry.sheet.includes(walkingSheet), id + '/' + direction + ': walk artwork');
  assert.equal(trace.entry.native,null);
  const walk=trace.samples.filter(s=>s.sheet.includes(walkingSheet));
  assert(walk.every(s=>(parseFloat(s.scale || '1') < 0) === mirrored(walkSpec(id))), id + '/' + direction + ': walk orientation');
  assert(walk.length>50);
  const changes=walk.filter((s,i)=>i===0||s.position!==walk[i-1].position);
  const { cols, rows, frames } = walkSpec(id);
  const indices = changes.map(({ position }) => {
   const [x, y] = position.split(' ').map(parseFloat);
   return Math.round(y / 100 * (rows - 1)) * cols + Math.round(x / 100 * (cols - 1));
  });
  assert(indices.every(index => index >= 0 && index < frames), 'every visible cell belongs to the authored cycle');
  assert.equal(indices[0],0);
  for(let i=1;i<indices.length;i++){
   const advanced=(indices[i]-indices[i-1]+frames)%frames;
   const elapsed=changes[i].at-changes[i-1].at;
   assert(advanced>=1&&advanced<=Math.ceil(elapsed/78)+1,`${id}/${direction}: frame progress follows elapsed time without stale resets`);
  }
  if(direction==='right'||!['vivian','nana'].includes(id))assert(new Set(walk.map(s=>s.scale)).size===1,'new walking art keeps a fixed head scale');
  traces.push({id,direction,...trace});
 }
 await page.goto('http://walk-render.test/?id=vivian');
 await page.waitForFunction(()=>window.ready&&window.pet.current);
 const avoidance = await page.evaluate(async () => {
  const pet = window.pet.current;
  const stage = document.querySelector('.chibi-pet-stage');
  const sprite = document.querySelector('.chibi-pet-sprite');
  const nextFrame = () => new Promise(requestAnimationFrame);
  let signalFinalWrite, finishFinalWrite;
  const finalWriteStarted = new Promise(resolve => { signalFinalWrite = resolve; });
  const finalWritePending = new Promise(resolve => { finishFinalWrite = resolve; });
  const slide = {
   fromX:0,fromY:0,toX:400,toY:0,durationMs:350,linear:true,
  };
  const moving = pet.walkWhileMoving('right',25,shouldAbort => window.runSlide({
   ...slide,shouldAbort,apply(x) {
    if (x !== slide.toX) return;
    signalFinalWrite();
    return finalWritePending;
   },
  }),() => false);
  await Promise.race([finalWriteStarted, moving.then(() => { throw new Error('Walk ended before the final write'); })]);
  const sheets = [], frames = [];
  for (let i = 0; i < 12; i++) {
   await nextFrame();
   sheets.push(sprite.style.backgroundImage);
   frames.push(sprite.style.backgroundPosition);
  }
  finishFinalWrite();
  await moving;
  await nextFrame();
  const arrivalPose = stage.className;

  // An imprecise landing is not an interruption. Observe the return turn
  // after the movement callback ends, excluding the initial turn.
  let turnedBack = false;
  const observer = new MutationObserver(() => {
   if (stage.classList.contains('pose-turn')) turnedBack = true;
  });
  await pet.walkWhileMoving('right', 25, async () => {
   await nextFrame();
   await nextFrame();
   observer.observe(stage, { attributes: true, attributeFilter: ['class'] });
   return false;
  }, () => false);
  observer.disconnect();
  await nextFrame();
  const imprecisePose = stage.className;

  let writes = 0;
  await pet.walkWhileMoving('left',25,shouldAbort => window.runSlide({
   ...slide,shouldAbort,apply() {
    writes++;
    pet.setExpression('dizzy',1_000);
   },
  }),() => false);
  await nextFrame();
  return {sheets,frames,arrivalPose,turnedBack,imprecisePose,writes,interruptionPose:stage.className};
 });
 assert(avoidance.sheets.every(sheet=>sheet.includes('-walk-right-sheet')),'pending native movement keeps the directional walk visible');
 assert(new Set(avoidance.frames).size>=3,'the gait keeps advancing past the planned end while the final write is pending');
 assert.match(avoidance.arrivalPose,/pose-idle/,'confirmed arrival finishes the walk and turn');
 assert(avoidance.turnedBack, 'imprecise landing still plays the return turn');
 assert.match(avoidance.imprecisePose,/pose-idle/);
 assert.equal(avoidance.writes,1,'a new pose cancels remaining avoidance writes');
 assert.match(avoidance.interruptionPose,/pose-dizzy/,'avoidance cleanup preserves the new pose');

 const walkSheet = '**/vivian-walk-left-sheet.webp';
 let releaseWalkSheet;
 const walkSheetReady = new Promise(resolve => { releaseWalkSheet = resolve; });
 await page.route(walkSheet, async route => {
  await walkSheetReady;
  await route.fallback();
 });
 await page.goto('http://walk-render.test/?id=vivian');
 await page.waitForFunction(()=>window.ready&&window.pet.current);
 await page.evaluate(() => { window.firstTurn = window.pet.current.playTurn('left'); });
 try {
  await page.waitForFunction(() => document.querySelector('.chibi-pet-stage')?.classList.contains('pose-turn'), null, { timeout: 2000 });
 } finally {
  releaseWalkSheet();
 }
 assert.equal(await page.evaluate(() => window.firstTurn), true, 'turn starts before the walk sheet finishes loading');
 await page.unroute(walkSheet);

 await page.route(walkSheet,route=>route.abort());
 await page.goto('http://walk-render.test/?id=vivian');
 await page.waitForFunction(()=>window.ready&&window.pet.current);
 const movedWithoutArtwork = await page.evaluate(async () => {
  let moved = false;
  await window.pet.current.walkWhileMoving('left',25,async () => { moved = true; return true; },() => false);
  return moved;
 });
 assert.equal(movedWithoutArtwork,false,'missing directional art prevents movement without a walking pose');

 assert.deepEqual(errors,[]);await mkdir('output/directional-walk-workflow',{recursive:true});
 await writeFile('output/directional-walk-workflow/renderer-trace.json',JSON.stringify(traces,null,2)+'\n');
 console.log('React renderer: five characters, authored directions, gait, return turns and interruption passed.');
}finally{await browser.close();}
