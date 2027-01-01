// @test-requires character-packs
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { build } from 'esbuild';

const bundled = await build({ stdin: { contents: `export { initializeCharacterPackages, characterAnimation } from './src/characterPackages';export * from './src/chibi/movementPlayback';export * from './src/chibi/walkPlan';export * from './src/chibi/slideTrack';`, resolveDir:process.cwd() }, bundle:true, write:false, platform:'node', format:'esm' });
const { initializeCharacterPackages, characterAnimation, quickTurnPlayback, playWalkingFrames, planSmartMove, planAmbientWalk, planPeerApproach, runSlide, walkCycleTravelPx } = await import('data:text/javascript;base64,'+Buffer.from(bundled.outputFiles[0].text).toString('base64'));
// 走路仍按图集自己的周期排帧：24fps 重采样后周期从 14 帧变 31 帧，但总时长没变，
// 所以每帧的时长下限也跟着收紧，planAmbientWalk 的夹取区间必须跟着走。
const walk = JSON.parse(await readFile('src/chibi/animations.json', 'utf8')).animations.find(spec => spec.name === 'walk');
const cycle = walk.frames, cycleMs = walk.durations.reduce((a, b) => a + b, 0);
const nativeMs = cycleMs / cycle;
const minMs = Math.round(0.75 * nativeMs), maxMs = Math.round(1.35 * nativeMs);
const turn = quickTurnPlayback(8);
assert.deepEqual(turn.frames,[0,1,2,3,4,5,6,7]);
assert.equal(turn.durations.reduce((a,b)=>a+b,0),160);
assert(turn.durations.every(ms=>ms>=20),'GIF players must not clamp short turn frames to 100ms');
for (const distance of [40,80,140,300,540,850,2000,4000]) {
  const stroll=planAmbientWalk(distance,1), avoiding=planSmartMove(distance,10);
  for (const plan of [stroll, avoiding]) {
    assert.equal(plan.frames%cycle,0,'the planned duration covers whole gait cycles');
    assert.equal(plan.durationMs,plan.frames*plan.frameDelayMs);
  }
  assert(stroll.frameDelayMs>=minMs&&stroll.frameDelayMs<=maxMs,
    `ambient frame delay ${stroll.frameDelayMs}ms stays inside the ${minMs}-${maxMs}ms window around the authored ${nativeMs.toFixed(1)}ms`);
  assert(avoiding.frameDelayMs>=24&&avoiding.frameDelayMs<=48);
  // 24fps 密度下一个完整周期本身就要 31 帧，最短的闪避也就是「一个快周期」：
  // 24ms×31≈744ms，所以拿「半个漫步」当上限对小距离已经没有意义。
  const fastestCycle = cycle * 24;
  assert(avoiding.durationMs <= Math.max(fastestCycle + 1, Math.round(stroll.durationMs / 2)),
    'avoidance stays inside one fast cycle and well under a stroll');
}
assert.equal(planSmartMove(-24,0).walking,true,'short horizontal avoidance still animates a walk');
assert.equal(planSmartMove(5,400).walking,false);
assert.equal(planSmartMove(0,-4000).durationMs,1_050,'long vertical avoidance also has bounded travel time');
const stroll = planAmbientWalk(560, 1);
assert.equal(stroll.frames%cycle, 0, 'four-short-stride travel still lands on whole gait cycles');
assert(Math.abs(560 / stroll.durationMs - 140 / cycleMs) < 0.004, 'ambient travel matches the authored cadence');
// Load package settings before checking per-character stride lengths.
const active = await Promise.all(['nana', 'deepseek', 'vivian'].map(async id => ({
  manifest: JSON.parse(await readFile(`character-packs/${id}/character.json`, 'utf8')),
  root: `character-packs/${id}`,
})));
globalThis.window = { __TAURI_INTERNALS__: { invoke: async () => ({ active }) } };
try {
  await initializeCharacterPackages();
} finally {
  delete globalThis.window;
}
const gait = characterAnimation('deepseek', 'walk');
assert.equal(gait.durations.length, gait.frames);
assert.equal(gait.frames, gait.cols * gait.rows);
if (gait.blink?.offsetY) assert.equal(gait.blink.offsetY.length, gait.frames);
for (const { manifest } of active) {
  const spec = characterAnimation(manifest.id, 'turn');
  const entry = quickTurnPlayback(spec.frames);
  assert.equal(entry.frames.at(-1), spec.frames - 1);
  assert.equal(spec.durations.length, spec.frames);
}
const stride = walkCycleTravelPx('deepseek', 'left');
const left = planAmbientWalk(-stride, 1, stride, 'deepseek');
assert.equal(left.frames, gait.frames);
assert.equal(left.durationMs, gait.durations.reduce((a, b) => a + b, 0));
const smallStride=walkCycleTravelPx('nana','right');
assert.equal(smallStride,100);
assert.equal(walkCycleTravelPx('nana','left'),140);
assert.equal(walkCycleTravelPx('vivian','right'),140);
const smallWalk=planAmbientWalk(400,1,smallStride);
assert.equal(smallWalk.frames%cycle,0,'Nana measured gait cycles over 400px');
assert(Math.abs(400 / smallWalk.durationMs - 100 / cycleMs) < 0.004, 'the shorter stride keeps its own cadence');
const peer=planPeerApproach(400,0,smallStride);
assert.equal(peer.frames%cycle,0,'peer approaches retain the measured stride profile');
assert(Math.abs(400 / peer.durationMs - 100 / cycleMs) < 0.05, 'peer approach lands on the same ground speed');
let now=0;const shown=[];
const clock={now:()=>now,wait:async ms=>{now+=ms;}};
assert.equal(await playWalkingFrames({frames:28,frameDelayMs:80,cycleFrames:14,show:frame=>shown.push(frame),interrupted:()=>false},clock),true);
assert.deepEqual(shown,[...Array.from({length:28},(_,i)=>i%14),0]);
assert.equal(now,2240);
now=0;const late=[];let waits=0;
await playWalkingFrames({frames:14,frameDelayMs:80,cycleFrames:14,show:frame=>late.push(frame),interrupted:()=>false},{now:()=>now,wait:async ms=>{now+=ms+(waits++===2?150:0);}});
assert.equal(now,1120,'late callbacks skip missed poses instead of extending the walk');
assert.equal(late.at(-1),0);
assert(late.length<15);
now=0;const cancelled=[];
assert.equal(await playWalkingFrames({frames:14,frameDelayMs:80,cycleFrames:14,show:frame=>cancelled.push(frame),interrupted:()=>now>=240},clock),false);
assert.deepEqual(cancelled,[0,1,2],'interruption cannot paint another frame');
const savedWindow=globalThis.window,savedPerformance=globalThis.performance;
try {
  now=0;
  globalThis.performance={now:()=>now};
  globalThis.window={setTimeout:(callback,ms)=>{now+=ms;queueMicrotask(callback);}};
  for(const direction of [-1,1]) {
    now=0;const positions=[];
    await runSlide({fromX:0,fromY:0,toX:direction*560,toY:0,durationMs:stroll.durationMs,linear:true,
      apply:(x,y)=>positions.push({x,y,at:now})});
    for(const {x,y,at} of positions) {
      assert(Math.abs(x-direction*560*at/stroll.durationMs)<=0.5,
        'constant foot cadence needs constant travel, including the first and last step');
      assert.equal(y,0);
    }
    assert.equal(positions.at(-1).x,direction*560);
    assert.equal(now,stroll.durationMs);
  }
} finally {
  if(savedWindow===undefined)delete globalThis.window;else globalThis.window=savedWindow;
  globalThis.performance=savedPerformance;
}
console.log('Walking: 160ms GIF-safe turns, complete gait cycles, shared timing, late callbacks and interruption passed.');
