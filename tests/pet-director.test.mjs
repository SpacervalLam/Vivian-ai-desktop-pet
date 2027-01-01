import assert from 'node:assert/strict';
import { build } from 'esbuild';

const result = await build({
  stdin: {
    contents: `export { AffectState, WARM_THRESHOLD, SULLEN_THRESHOLD } from './src/chibi/affectState';
      export { PetDirector, planGlance, profileFor } from './src/chibi/petDirector';
      export { TapAngerLedger, TAP_ANNOY_HOLD_MS } from './src/chibi/tapAnger';
      export { planRoam } from './src/chibi/roamPlan';`,
    resolveDir: process.cwd(),
  },
  bundle: true,
  write: false,
  platform: 'node',
  format: 'esm',
});
const {
  AffectState, PetDirector, planGlance, profileFor, TapAngerLedger, planRoam,
} = await import(`data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString('base64')}`);

const sequence = values => {
  let index = 0;
  return () => values[index++ % values.length];
};
const near = (actual, expected, tolerance = 1e-6) => {
  assert.ok(Math.abs(actual - expected) <= tolerance, `expected ${actual} to be near ${expected}`);
};

// ── 情绪余韵账本 ────────────────────────────────────────────────────────────

const affect = new AffectState(0, { warmthHalfLifeMs: 10_000, guardHalfLifeMs: 10_000 });
let sample = affect.poke(0, 1);
assert.ok(sample.guard > 0.9 && sample.warmth < -0.4, 'a poke raises guard and lowers warmth');
sample = affect.sample(10_000);
near(sample.guard, 0.95 * 0.5, 1e-9);
near(sample.warmth, -0.5 * 0.5, 1e-9);
assert.equal(affect.bias(0).sullen, true, 'a fresh poke reads as sullen');
assert.ok(affect.bias(0).pokeTolerance < 0.9, 'a sulking pet is less tolerant of another poke');

const warmAffect = new AffectState(0, { warmthHalfLifeMs: 100_000 });
warmAffect.praise(0, 1);
const warmBias = warmAffect.bias(0);
assert.equal(warmBias.warm, true);
assert.ok(warmBias.pokeTolerance > 1, 'warmth makes the pet more tolerant');
assert.equal(warmAffect.bias(60_000).warm, true, 'warmth lingers for minutes');
assert.equal(warmAffect.bias(120_000).warm, false, 'warmth fades eventually');

const guardBeforePardon = affect.sample(10_000).guard;
const guardAfterPardon = affect.pardon(10_000).guard;
assert.ok(guardAfterPardon < guardBeforePardon * 0.3, 'pardon drops most of the grudge');

const soothed = new AffectState(0);
soothed.poke(0, 1);
const beforePraise = soothed.sample(100).guard;
const afterPraise = soothed.praise(100, 1).guard;
assert.ok(afterPraise < beforePraise * 0.6, 'praise dilutes the guard');

// ── 角色脾气 ────────────────────────────────────────────────────────────────

assert.deepEqual(profileFor('test-a'), profileFor('test-b'));
const custom = profileFor('test-a', { peekDelayMs: 1200, patience: 1.25, glowMotion: 'happy' });
assert.equal(custom.peekDelayMs, 1200);
assert.equal(custom.patience, 1.25);
assert.equal(custom.glowMotion, 'happy');
assert.deepEqual(profileFor('test-b', { patience: NaN, peekDelayMs: -1 }), profileFor());
assert.equal(profileFor('unknown').peekDelayMs, profileFor(undefined).peekDelayMs, 'unknown characters use the base profile');

// ── 戳后余韵：生闷气 → 偷瞄 → 回正 ─────────────────────────────────────────

{
  const director = new PetDirector('test-a', 0);
  const profile = profileFor('test-a');
  director.notePoke(0, true);
  assert.equal(director.bias(0).sullen, true);
  assert.equal(director.next(profile.peekDelayMs - 1, true), null, 'it does not peek while still fuming');
  const peek = director.next(profile.peekDelayMs, true);
  assert.deepEqual(peek, { kind: 'peek', motion: 'look', durationMs: profile.peekMs });
  assert.equal(director.next(profile.peekDelayMs + 100, true), null, 'the peek plays out before forgiving');
  const calmAt = profile.peekDelayMs + profile.peekMs + profile.forgiveDelayMs;
  const calm = director.next(calmAt, true);
  assert.deepEqual(calm, { kind: 'calm', motion: 'smug', durationMs: 1100 });
  assert.equal(director.bias(calmAt).sullen, false, 'the calm beat clears the grudge');
  assert.equal(director.next(calmAt + 5_000, true), null, 'aftertaste ends after the calm beat');
  assert.equal(director.nextDueAt(), null);
}

// 舞台被占用时偷瞄顺延，而不是丢掉；繁忙期间不偷瞄。
{
  const director = new PetDirector('test-a', 0);
  const profile = profileFor('test-a');
  director.notePoke(0, true);
  assert.equal(director.next(profile.peekDelayMs, false), null, 'busy stage defers the peek');
  assert.equal(director.nextDueAt(), profile.peekDelayMs + 600);
  assert.equal(director.next(profile.peekDelayMs + 600, true)?.kind, 'peek');
}

// 只要还在戳，偷瞄就继续往后推，不会先服软。
{
  const director = new PetDirector('test-a', 0);
  director.notePoke(0, true);
  director.notePoke(2_000, false);
  const profile = profileFor('test-a');
  assert.equal(director.next(profile.peekDelayMs, true), null);
  assert.equal(director.next(2_000 + profile.peekDelayMs, true)?.kind, 'peek');
}

// 被夸时直接顺毛：取消偷瞄余韵，改为安静后的回味（强度不够则不回味）。
{
  const director = new PetDirector('test-b', 0);
  director.notePoke(0, true);
  director.notePraise(1_000, 0.5);
  assert.equal(director.next(6_000, true), null, 'praise cancels the pending sulk aftertaste');

  const glowing = new PetDirector('test-b', 0);
  const profile = profileFor('test-b');
  glowing.notePraise(0, 1);
  assert.equal(glowing.bias(0).warm, true);
  assert.equal(glowing.next(profile.glowDelayMs - 1, true), null);
  assert.deepEqual(glowing.next(profile.glowDelayMs, true), { kind: 'glow', motion: 'smug', durationMs: 1100 });
  assert.equal(glowing.next(profile.glowDelayMs + 10, true), null, 'the afterglow plays once');
}

// 忙碌时回味顺延。
{
  const director = new PetDirector('test-a', 0);
  const profile = profileFor('test-a');
  director.notePraise(0, 1);
  assert.equal(director.next(profile.glowDelayMs, false), null);
  assert.equal(director.next(profile.glowDelayMs + 600, true)?.kind, 'glow');
}

// 生闷气时被轻轻摸头：当作被哄，直接消气且不再偷瞄。
{
  const director = new PetDirector('test-a', 0);
  const profile = profileFor('test-a');
  director.notePoke(0, true);
  assert.equal(director.bias(profile.peekDelayMs).sullen, true);
  director.noteGentleTouch(profile.peekDelayMs + 200, true);
  assert.equal(director.bias(profile.peekDelayMs + 200).sullen, false, 'a gentle pat pardons a sulking pet');
  assert.equal(director.next(profile.peekDelayMs + 5_000, true), null, 'no peek after being soothed');
}

// ── 先看后动 ────────────────────────────────────────────────────────────────

const lookLeft = planGlance('left', () => 0);
assert.equal(lookLeft.x, -4.5);
assert.equal(lookLeft.y, -0.5);
assert.equal(lookLeft.durationMs, 187);
const lookRight = planGlance('right', () => 1);
assert.equal(lookRight.x, 4.5);
assert.equal(lookRight.durationMs, 253);
assert.ok(planGlance('right').durationMs >= 187 && planGlance('right').durationMs <= 253);

// ── 戳烦账本的容忍度 ───────────────────────────────────────────────────────

{
  const ledger = new TapAngerLedger();
  let verdict;
  for (let i = 1; i <= 4; i += 1) verdict = ledger.note(i * 100);
  assert.equal(verdict.onset, true, 'four rapid taps reach the base threshold');
  const patient = new TapAngerLedger();
  let onsetAt = -1;
  for (let i = 1; i <= 8; i += 1) {
    verdict = patient.note(i * 100, 1.6);
    if (verdict.onset) { onsetAt = i; break; }
  }
  assert.equal(onsetAt, 7, 'a tolerant pet needs seven rapid taps instead of four');
}

// ── 开心余韵对巡游的影响 ────────────────────────────────────────────────────

{
  const tally = warm => {
    const counts = {};
    for (let roll = 0.001; roll < 1; roll += 0.001) {
      const plan = planRoam({ x: 500, minX: 100, maxX: 900, gravity: true, warm, random: () => roll });
      counts[plan.intent] = (counts[plan.intent] ?? 0) + 1;
    }
    return counts;
  };
  const neutral = tally(false);
  const warm = tally(true);
  assert.ok(warm.patrol < neutral.patrol * 0.7, 'a warm pet takes fewer long patrols');
  assert.ok(warm.lookout > neutral.lookout * 1.3, 'a warm pet lingers near its spot');
  assert.ok(warm.stroll < neutral.stroll, 'a warm pet takes shorter strolls');
  assert.ok(warm.jump > neutral.jump, 'a warm pet hops more cheerfully');

  const happy = planRoam({ x: 500, minX: 100, maxX: 900, gravity: true, warm: true, random: sequence([0.05, 0.1, 0]) });
  assert.equal(happy.intent, 'patrol');
  assert.equal(happy.gesture?.motion, 'happy', 'warm arrival gestures favour happy over neutral wanderings');
  const neutralPatrol = planRoam({ x: 500, minX: 100, maxX: 900, gravity: true, random: sequence([0.05, 0.1, 0]) });
  assert.equal(neutralPatrol.gesture?.motion, 'look', 'without warmth the original gesture pool is untouched');

  const warmShort = planRoam({ x: 500, minX: 100, maxX: 900, gravity: false, warm: true, random: sequence([0.6, 0.9]) });
  const neutralShort = planRoam({ x: 500, minX: 100, maxX: 900, gravity: false, random: sequence([0.6, 0.9]) });
  assert.ok(Math.abs(warmShort.targetX - 500) < Math.abs(neutralShort.targetX - 500), 'warmth shortens non-gravity strolls');
}

console.log('Pet affect: decay, pardon, temperament, poke aftertaste, warm afterglow, glance plan, tolerance and warm roaming passed');
