import assert from 'node:assert/strict';
import { build } from 'esbuild';

const result = await build({ stdin: { contents: `export { RoamRhythm } from './src/chibi/roamRhythm'; export { runSustainedPose } from './src/chibi/sustainedPose';`, resolveDir: process.cwd() }, bundle: true, write: false, platform: 'node', format: 'esm' });
const { RoamRhythm, runSustainedPose } = await import(`data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString('base64')}`);

for (const gravity of [true, false]) {
  const idleMin = gravity ? 15_000 : 24_000;
  const idleMax = gravity ? 32_000 : 48_000;
  const activeMin = gravity ? 18_000 : 48_000;
  const rhythm = new RoamRhythm(gravity, 0, () => 0);
  assert.equal(rhythm.ready(gravity ? 4000 : 10000), true);
  rhythm.schedule(10_000);
  rhythm.observeInput(14.99, 11_000);
  assert.equal(rhythm.ready(10_000 + activeMin - 1), false, 'brief input pauses retain the normal cadence');
  rhythm.observeInput(15, 11_000);
  const expectedIdleAt = Math.min(10_000 + activeMin, 11_000 + idleMin);
  assert.equal(rhythm.ready(expectedIdleAt - 1), false);
  assert.equal(rhythm.ready(expectedIdleAt), true, 'becoming idle caps a long pending rest without pacing frantically');
  rhythm.schedule(expectedIdleAt);
  rhythm.observeInput(30, expectedIdleAt + 1_000);
  assert.equal(rhythm.ready(expectedIdleAt + idleMin - 1), false, 'repeated idle pauses still rest calmly between moves');
  assert.equal(rhythm.ready(expectedIdleAt + idleMin), true, 'repeated idle observations never postpone the next action');
  rhythm.schedule(expectedIdleAt + idleMin, true);
  assert.equal(rhythm.ready(expectedIdleAt + idleMin + 1_499), false);
  assert.equal(rhythm.ready(expectedIdleAt + idleMin + 1_500), true, 'blocked actions retry promptly without bypassing admission');
  const resumeAt = expectedIdleAt + idleMin + 2_000;
  rhythm.observeInput(0, resumeAt);
  assert.equal(rhythm.ready(resumeAt + activeMin - 1), false, 'resuming input starts a fresh calm active rest');
  assert.equal(rhythm.ready(resumeAt + activeMin), true);
  rhythm.observeInput(60, 200_000);
  rhythm.observeInput(null, 200_100);
  assert.equal(rhythm.ready(200_100 + idleMin), false, 'unavailable global input must not imply inactivity');
  rhythm.observeInput(NaN, 200_200);
  assert.ok(rhythm.nextCheckMs(200_200) <= 2000);

  const slow = new RoamRhythm(gravity, 0, () => 1);
  slow.observeInput(60, 0);
  slow.schedule(0);
  assert.equal(slow.ready(idleMax - 1), false);
  assert.equal(slow.ready(idleMax), true, 'idle rest stays bounded at the configured ceiling');
}

// Fake time verifies a real held phase, both transition animations, and ownership takeover.
for (const interruptAt of [null, 300, 3000]) {
  let now = 0;
  const phases = [];
  const completed = await runSustainedPose(20_000, {
    enter: async () => { phases.push('enter'); now += 1800; return true; },
    leave: async () => { phases.push('leave'); now += 1800; return true; },
    onHold: () => phases.push('hold'), onLeave: () => phases.push('release'),
    interrupted: () => interruptAt !== null && now >= interruptAt,
    now: () => now, wait: async ms => { now += ms; },
  });
  assert.equal(completed, interruptAt === null);
  if (interruptAt === null) {
    assert.deepEqual(phases, ['enter', 'hold', 'release', 'leave']);
    assert.equal(now, 23_600, 'the held state is in addition to entrance and exit playback');
  } else {
    assert.ok(!phases.includes('leave'), 'takeover must never play the old exit over its successor');
    assert.ok(now <= Math.max(1800, interruptAt + 100), 'a held pose yields within one sample');
  }
}
// 用户专注时拉长巡游节拍；用户离开时不为"别打扰"买单，但仍保持静止为主，且长距离走动后按时长补足冷却。
for (const gravity of [true, false]) {
  const paced = new RoamRhythm(gravity, 0, () => 0);
  paced.setCadence(2);
  paced.schedule(0);
  const normal = gravity ? 18_000 : 48_000;
  const idleMin = gravity ? 15_000 : 24_000;
  assert.equal(paced.ready(normal * 2 - 1), false);
  assert.equal(paced.ready(normal * 2), true, 'cadence scales the idle rest between actions');

  paced.observeInput(60, 100_000);
  paced.schedule(100_000);
  assert.equal(paced.ready(100_000 + idleMin - 1), false, 'a departed user ignores the focus cadence while staying calm');
  assert.equal(paced.ready(100_000 + idleMin), true, 'leaving the desk still lets the pet roam on its idle cadence');

  paced.setCadence(0.5);
  paced.observeInput(0, 200_000);
  paced.schedule(200_000, false, 20_000);
  assert.equal(paced.ready(249_999), false, 'long walks always earn at least 2.5x rest even under a brisk cadence');
  assert.equal(paced.ready(250_000), true);

  paced.setCadence(Number.NaN);
  paced.schedule(300_000);
  assert.equal(paced.ready(300_000 + normal - 1), false);
  assert.equal(paced.ready(300_000 + normal), true, 'an invalid cadence falls back to the normal pace');
}

console.log('Roam cadence: global input idle, pending timers, resume/failure fallback; sustained pose hold and takeover passed');
