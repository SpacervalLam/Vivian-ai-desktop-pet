// @test-requires character-packs
import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { readFile } from 'node:fs/promises';

const root = process.argv.includes('--release') ? 'tmp/character-release' : 'character-packs';
const pack = JSON.parse(await readFile(root + '/chatgpt/character.json', 'utf8'));
const sheet = pack.animations['thinking-stages'];
assert.equal(sheet.frames, 156);
assert.equal(sheet.cols * sheet.rows, sheet.frames);
assert.equal(sheet.durations.length, sheet.frames);
const result = await build({ entryPoints: ['src/chibi/stagedThinking.ts'], bundle: true, write: false, platform: 'node', format: 'esm' });
const { createThoughtPlayback } = await import('data:text/javascript;base64,' + Buffer.from(result.outputFiles[0].contents).toString('base64'));
const make = (r = .25) => createThoughtPlayback(sheet, () => r);
function advance(track, time, signal) {
  const step = track.next(time, signal);
  if (step) {
    assert.ok(step.frame >= 0 && step.frame < sheet.frames, 'valid sheet cell');
    assert.ok(step.ms > 0 && Number.isFinite(step.ms));
  }
  return step;
}
function finish(track, now, signal) {
  const frames = [];
  let ms = 0;
  for (let s; (s = advance(track, now + ms, signal));) {
    frames.push(s.frame);
    ms += s.ms;
    assert.ok(ms < 1200, 'bounded exit even in a long closed-eye pause');
  }
  return frames;
}
const spark = f => f >= 137 && f < 149;
const sequences = [];
for (const r of [0, .28, .82, .99999]) {
  const t = make(r);
  let now = 0, last = -1;
  const trace = [], seen = new Set();
  while (now < 90000) {
    const { frame: f, ms } = advance(t, now, 'wait');
    if (last < 76 && now < 3000) assert.equal(f, last + 1, 'continuous entrance');
    if (now >= 3200) assert.ok((f >= 61 && f <= 84) || f >= 121 && !spark(f), 'hand never comes down while waiting');
    if (f >= 121 && now < 5000) assert.fail('no early distraction');
    if (f >= 149 && now < 12000) assert.fail('no early deep thought');
    if (f === 121 || f === 129) {
      if (last === 76) trace.push(f);
      else assert.equal(last, f + 1, 'expression returns to contact');
    }
    seen.add(f);
    last = f;
    now += ms;
  }
  for (const f of [61, 76, 128, 136, 155]) assert.ok(seen.has(f), 'missing pose ' + f);
  sequences.push(trace);
}
assert.notDeepEqual(sequences[0], sequences.at(-1), 'random choice changes the performance');
for (const target of [1, 16, 26, 37, 55, 61, 76, 81, 128, 136, 155]) {
  for (const signal of ['cancel', 'reply']) {
    const t = make();
    let now = 0;
    for (;;) {
      const step = advance(t, now, 'wait');
      if (step.frame === target) break;
      now += step.ms;
      assert.ok(now < 60000, 'unreachable ' + target);
    }
    const frames = finish(t, now, signal);
    if (target < 27) assert.deepEqual(frames, Array.from({length:target}, (_,i)=>target-1-i));
    assert.equal(frames.some(spark), target >= 55 && signal === 'reply');
    assert.ok([0,120].includes(frames.at(-1)));
  }
}
// A new stream may reclaim a thought in either direction, even mid-sparkle.
for (const at of [141, 101, 115]) {
  const t = make();
  for (let i = 0; i <= 76; i++) advance(t, i * 42, 'wait');
  let f;
  for (let i = 0; i < 60 && f !== at; i++) f = advance(t, 4000, 'reply')?.frame;
  assert.equal(f, at);
  assert.equal(advance(t, 4100, 'wait').frame, at);
  assert.ok(finish(t, 4110, 'reply').length < 50);
}
const whale = JSON.parse(await readFile(root + '/deepseek/character.json', 'utf8')).animations['thinking-stages'];
assert.equal(whale.thoughtTrack, 'whale-v1');
assert.equal(whale.frames, 100);
assert.equal(whale.frames, whale.durations.length);
const makeWhale = (r = .99) => createThoughtPlayback(whale, () => r);
for (const probability of [0, .4, .99]) {
  const track = makeWhale(probability);
  const seen = new Set();
  let time = 0, last = -1;
  while (time < 90_000) {
    const { frame: f, ms } = advance(track, time, 'wait');
    if (last < 19) assert.equal(f, last + 1);
    else assert.ok(f >= 19 && f < 87, 'hold the chin until the reply');
    if (f >= 65) assert.ok(time >= 12000, 'no early bubbles');
    if (last >= 65 && last < 86) assert.equal(f, last + 1, 'bubbles rise continuously');
    if ([20, 28, 36, 41, 53].includes(f)) assert.ok(last === 19 || last === f + 1);
    last = f;
    seen.add(f);
    time += ms;
  }
  for (const f of [20, 28, 40, 41, 53, 65, 86]) assert.ok(seen.has(f), 'missing whale pose ' + f);
}
for (const target of [1, 8, 18, 19, 25, 35, 40, 52, 64, 65, 76, 86]) {
  for (const signal of ['cancel', 'reply']) {
    const track = makeWhale();
    let now = 0;
    for (;;) {
      const step = advance(track, now, 'wait');
      if (step.frame === target) break;
      now += step.ms;
      assert.ok(now < 60000, 'unreachable whale pose ' + target);
    }
    const frames = finish(track, now, signal);
    assert.equal(frames.at(-1), 0);
    assert.equal(frames.includes(93), signal === 'reply' && target >= 19);
    if (target < 19) assert.deepEqual(frames, Array.from({ length: target }, (_, i) => target - 1 - i));
    if (target >= 65) {
      const rising = frames.filter(f => f >= 65 && f <= 86);
      assert.deepEqual(rising, [...rising].sort((a, b) => a - b));
      assert.ok(frames.includes(40), 'open the eyes before leaving');
    }
  }
}
for (const target of [93, 11]) {
  const track = makeWhale();
  for (let i = 0; i <= 19; i++) advance(track, i * 50, 'wait');
  let step;
  do { step = advance(track, 1200, 'reply'); } while (step.frame !== target);
  const restored = advance(track, 1400, 'wait');
  assert.ok(Math.abs(restored.frame - target) <= 1);
  assert.equal(finish(track, 1500, 'cancel').at(-1), 0);
}
console.log('ChatGPT and DeepSeek: motion choices, 90s waiting, short replies, natural exit, interruption and resumption passed.');
