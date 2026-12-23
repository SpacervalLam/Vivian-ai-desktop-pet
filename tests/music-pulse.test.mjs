import assert from 'node:assert/strict';
import { build } from 'esbuild';

const result = await build({
  stdin: {
    contents: `export { MusicPulse } from './src/chibi/musicPulse';`,
    resolveDir: process.cwd(),
  },
  bundle: true,
  write: false,
  platform: 'node',
  format: 'esm',
});
const { MusicPulse } = await import(`data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString('base64')}`);

const sine = (amplitude, length = 1024) =>
  Array.from({ length }, (_, index) => amplitude * Math.sin(index * 0.11));

// Silence stays quiet and never beats.
const pulse = new MusicPulse();
let state = pulse.process(new Array(1024).fill(0), 0);
assert.equal(state.level, 0);
assert.equal(state.beat, false);
assert.equal(pulse.process([], 10).beat, false);

// A sudden loud rise registers as a beat once; the cooldown blocks repeats.
const loud = pulse.process(sine(0.6), 20);
assert.ok(loud.level > 0.3, `expected audible level, got ${loud.level}`);
assert.equal(loud.beat, true, 'a sudden rise is a beat');
const repeat = pulse.process(sine(0.6), 80);
assert.equal(repeat.beat, false, 'beat cooldown blocks a quick second beat');
const later = pulse.process(sine(0.6), 400);
assert.equal(later.beat, false, 'steady loud audio is absorbed into the baseline rather than beating forever');

// A fresh swell after quiet triggers another beat once the cooldown passed.
const quietPulse = new MusicPulse();
quietPulse.process(sine(0.1), 0);
quietPulse.process(sine(0.1), 300);
const first = quietPulse.process(sine(0.7), 600);
assert.equal(first.beat, true);
for (let i = 0; i < 30; i += 1) quietPulse.process(sine(0.002), 620 + i * 20);
const swell = quietPulse.process(sine(0.6), 1200);
assert.equal(swell.beat, true, 'a swell after silence beats again');

// Levels are clamped and rounded for DOM consumption.
for (const sample of sine(5)) {
  const next = pulse.process([sample], 1000);
  assert.ok(next.level >= 0 && next.level <= 1);

}
assert.equal(pulse.process([Number.NaN, 0, 0], 2000).beat, false);

pulse.reset();
assert.equal(pulse.process([], 0).level, 0);
console.log('Music pulse: adaptive baseline, beat cooldown, swell detection and level clamping passed');
