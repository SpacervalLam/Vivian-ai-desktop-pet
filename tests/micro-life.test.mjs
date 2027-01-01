import assert from 'node:assert/strict';
import { build } from 'esbuild';

const result = await build({
  stdin: {
    contents: `export { MicroLife, lifeSeed, lifeTempo } from './src/chibi/microLife';
      export { PetDirector, profileFor } from './src/chibi/petDirector';`,
    resolveDir: process.cwd(),
  },
  bundle: true,
  write: false,
  platform: 'node',
  format: 'esm',
});
const {
  MicroLife, lifeSeed, lifeTempo, PetDirector, profileFor,
} = await import(`data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString('base64')}`);

const sequence = values => {
  let index = 0;
  return () => values[index++ % values.length];
};
const near = (actual, expected, tolerance = 1e-9) => {
  assert.ok(Math.abs(actual - expected) <= tolerance, `expected ${actual} to be near ${expected}`);
};

// ── 呼吸与重心节律 ──────────────────────────────────────────────────────────

const neutral = lifeTempo();
near(neutral.breathSeconds, 3.96);
near(neutral.swaySeconds, 13);

const energetic = lifeTempo({ energy: 1 });
const tired = lifeTempo({ energy: 0 });
assert.ok(energetic.breathSeconds < tired.breathSeconds, 'more energy breathes faster');
assert.ok(energetic.swaySeconds < tired.swaySeconds, 'more energy shifts weight faster');

const warm = lifeTempo({ warm: true });
assert.ok(warm.breathSeconds < neutral.breathSeconds, 'warm afterglow quickens the rhythm');
assert.ok(warm.swaySeconds < neutral.swaySeconds);

const sullen = lifeTempo({ sullen: true });
assert.ok(sullen.breathSeconds > neutral.breathSeconds, 'sulking slows the rhythm down');
near(sullen.breathSeconds, 5.2);

const clamped = lifeTempo({ energy: Number.NaN, warm: true, sullen: true });
assert.ok(clamped.breathSeconds >= 3 && clamped.breathSeconds <= 6);
assert.ok(clamped.swaySeconds >= 9 && clamped.swaySeconds <= 18);

// 每次挂载的相位与摆幅在安全范围内，且负相位让动画从周期中段开始。
const seedA = lifeSeed(sequence([0, 0]));
near(seedA.phaseSeconds, 0);
near(seedA.swayXPercent, 0.9);
const seedB = lifeSeed(sequence([0.5, 0.5]));
near(seedB.phaseSeconds, -2);
near(seedB.swayXPercent, 1.15);
const seedC = lifeSeed(sequence([1, 1]));
near(seedC.phaseSeconds, -4);
near(seedC.swayXPercent, 1.4);

// ── 空闲视线扫视 ────────────────────────────────────────────────────────────

const life = new MicroLife(0, sequence([0, 0, 0, 0, 0, 0]));
near(life.nextAt, 4260);
assert.equal(life.next(4259, true), null, 'nothing happens before the scheduled beat');
assert.equal(life.next(4260, false), null, 'a busy stage does not consume the saccade');
near(life.nextAt, 4260, 0);
assert.deepEqual(life.next(4260, true), { x: -2.2, y: -1.05 });
near(life.nextAt, 8520);

const warmLife = new MicroLife(0, () => 0.5);
const sullenLife = new MicroLife(0, () => 0.5);
warmLife.next(warmLife.nextAt, true, { warm: true });
sullenLife.next(sullenLife.nextAt, true, { sullen: true });
assert.ok(warmLife.nextAt < sullenLife.nextAt, 'warm pets look around more often');
const sullenTarget = new MicroLife(0, sequence([0, 0, 0, 0]));
sullenTarget.next(sullenTarget.nextAt, true, { sullen: true });
const sullenSaccade = sullenTarget.next(sullenTarget.nextAt + 20_000, true, { sullen: true });
assert.ok(Math.abs(sullenSaccade.x) <= 1.2 && Math.abs(sullenSaccade.y) <= 0.6, 'sulking eyes wander less');

const quieted = new MicroLife(0, () => 0);
quieted.quiet(1000, 5000);
near(quieted.nextAt, 6000);

// ── 角色包可覆盖导演节奏 ────────────────────────────────────────────────────

const base = profileFor('custom-a');
assert.equal(base.glowMotion, 'smug');
assert.deepEqual(profileFor('custom-b'), base, 'all characters share the same neutral baseline without pack overrides');
assert.equal(profileFor('custom-b', { glowMotion: 'happy' }).glowMotion, 'happy');

const custom = profileFor('custom-a', {
  peekDelayMs: 1234,
  patience: 2,
  glowMotion: '  Happy ',
  peekMs: -5,
  calmMotion: '   ',
  warmthHalfLifeMs: Number.NaN,
});
assert.equal(custom.peekDelayMs, 1234, 'valid overrides win');
assert.equal(custom.patience, 2);
assert.equal(custom.glowMotion, 'happy', 'motion names are trimmed and lowercased');
assert.equal(custom.peekMs, base.peekMs, 'non-positive numbers fall back');
assert.equal(custom.calmMotion, base.calmMotion, 'blank motion names fall back');
assert.equal(custom.warmthHalfLifeMs, base.warmthHalfLifeMs, 'non-finite numbers fall back');

const overridden = new PetDirector('custom-c', 0, { peekDelayMs: 1000 });
overridden.notePoke(0, true);
assert.equal(overridden.next(1500, true)?.kind, 'peek', 'director applies pack overrides');
const glowing = new PetDirector('custom-b', 0, { glowMotion: 'happy' });
glowing.notePraise(0, 1);
assert.equal(glowing.next(profileFor('custom-b', { glowMotion: 'happy' }).glowDelayMs, true)?.motion, 'happy', 'pack-level glow motion override is used');

console.log('Micro life: tempo, seed, idle saccades, quieting and pack-level director overrides passed');
