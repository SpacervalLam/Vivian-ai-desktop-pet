import assert from 'node:assert/strict';
import { build } from 'esbuild';

const result = await build({
  stdin: {
    contents: `export { biasFromCue, roamIdleSeconds, stepAutoDock, MIN_CUE_CONFIDENCE, AUTO_DOCK_CONFIRM_READS, AUTO_DOCK_MAX_MS } from './src/chibi/attentionCue'; export { planRoam, leanHoldMs } from './src/chibi/roamPlan';`,
    resolveDir: process.cwd(),
  },
  bundle: true,
  write: false,
  platform: 'node',
  format: 'esm',
});
const {
  biasFromCue, roamIdleSeconds, stepAutoDock, MIN_CUE_CONFIDENCE, AUTO_DOCK_CONFIRM_READS,
  AUTO_DOCK_MAX_MS, planRoam, leanHoldMs,
} = await import(`data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString('base64')}`);

const cue = overrides => ({
  posture: 'deep_focus',
  meeting: false,
  quiet: 0.95,
  edge_bias: 0.9,
  gesture_scale: 0.08,
  lean_scale: 2.2,
  cadence_scale: 2.6,
  confidence: 0.9,
  summary: '',
  updated_at: 0,
  ...overrides,
});
const sequence = values => {
  let index = 0;
  return () => values[index++ % values.length];
};

// 没有线索 / 置信度不足：不做任何偏好调整，planRoam 继续用原来的固定概率。
assert.equal(biasFromCue(null), null);
assert.equal(biasFromCue(undefined), null);
assert.equal(biasFromCue(cue({ confidence: MIN_CUE_CONFIDENCE - 0.01 })), null);

// 深度专注：贴边权重被放大、闲逛与围观被压到接近零、小动作几乎不允许。
const deep = biasFromCue(cue());
assert.ok(deep.edge > 3, '深度专注应大幅抬高贴边权重');
assert.ok(deep.patrol < 0.4, '深度专注不该满屏巡逻');
assert.ok(deep.stroll < 0.2, '深度专注不该闲逛');
assert.ok(deep.jump < 0.25, '深度专注不该乱跳');
assert.ok(deep.interest < 0.3, '深度专注不该被屏幕色块吸引');
assert.equal(deep.gestureScale, 0.08);
assert.equal(deep.leanScale, 2.2);
assert.equal(deep.cadenceScale, 2.6);

// 倍率会被夹在安全区间，后端换成异常值也不会让桌宠卡死或疯狂抖动。
const clamped = biasFromCue(cue({ lean_scale: 99, cadence_scale: 0.01, gesture_scale: 5 }));
assert.equal(clamped.leanScale, 3);
assert.equal(clamped.cadenceScale, 0.5);
assert.equal(clamped.gestureScale, 1);

// 专注时的短暂停手不是离开：空闲秒数被压到 RoamRhythm 的 15 秒阈值以下。
assert.equal(roamIdleSeconds(30, cue()), 14.9);
assert.equal(roamIdleSeconds(30, cue({ posture: 'working' })), 14.9);
assert.equal(roamIdleSeconds(30, cue({ posture: 'casual' })), 30, '休闲时停顿照常算空闲');
assert.equal(roamIdleSeconds(30, cue({ posture: 'away' })), 30, '离开就该让桌宠出来活动');
assert.equal(roamIdleSeconds(30, null), 30, '拿不到线索时保持旧行为');
assert.equal(roamIdleSeconds(null, cue()), null, '空闲不可用不该被伪装成 0');

// 意图分布：同一套随机扫过一遍，比较"深度专注"与"无线索"时的落点。
const tally = bias => {
  const counts = {};
  for (let roll = 0.001; roll < 1; roll += 0.001) {
    const plan = planRoam({ x: 500, minX: 100, maxX: 900, gravity: true, bias, random: () => roll });
    counts[plan.intent] = (counts[plan.intent] ?? 0) + 1;
  }
  return counts;
};
const neutral = tally(null);
const focused = tally(deep);
assert.ok(focused.edge > neutral.edge * 2, '专注时贴边应成为绝对主旋律');
assert.ok(focused.stroll < 40, '专注时几乎不该闲逛');
assert.ok(!focused.interest, '没有兴趣点时不应出现围观意图');
assert.ok(neutral.patrol > 0 && neutral.stroll > 200, '无线索时的分布仍接近原来的固定概率');

// 专注时即使屏幕上有兴趣点，也几乎不会为了围观跑一趟。
const interest = [{ x: 700, y: 300, width: 120, height: 120, kind: 'image' }];
const focusedWithInterest = {};
const neutralWithInterest = {};
for (let roll = 0.001; roll < 1; roll += 0.001) {
  const plan = planRoam({ x: 500, minX: 100, maxX: 900, gravity: true, interest, bias: deep, random: () => roll });
  focusedWithInterest[plan.intent] = (focusedWithInterest[plan.intent] ?? 0) + 1;
  const base = planRoam({ x: 500, minX: 100, maxX: 900, gravity: true, interest, random: () => roll });
  neutralWithInterest[base.intent] = (neutralWithInterest[base.intent] ?? 0) + 1;
}
assert.ok((neutralWithInterest.interest ?? 0) > 250, '无线索时围观约三成');
assert.ok((focusedWithInterest.interest ?? 0) < 80, '专注时围观应被显著压制');

// 倚靠时长随 leanScale 缩放；默认仍保持 20–120 秒。
assert.equal(leanHoldMs(() => 0), 20_000);
assert.equal(leanHoldMs(() => 0.999), 119_900);
assert.equal(leanHoldMs(() => 0, 2.2), 44_000);
assert.equal(leanHoldMs(() => 0, 0), 10_000, '倍率过小会被夹到 0.5');

// 到达后的收尾动作也被注意力线索约束，且靠墙位移不受影响。
const quietArrival = planRoam({
  x: 500, minX: 100, maxX: 900, gravity: true, bias: deep,
  random: sequence([0.01, 0.1]),
});
assert.equal(quietArrival.intent, 'patrol');
assert.equal(quietArrival.gesture, null, '深度专注时到达后不应做小动作');

const leaning = planRoam({
  x: 500, minX: 100, maxX: 900, gravity: true, bias: deep,
  random: sequence([0.2, 0]),
});
assert.equal(leaning.intent, 'edge');
assert.equal(leaning.edge, true);
assert.equal(leaning.gesture.durationMs, 44_000, '专注时靠墙倚靠更久');

// ── 自主贴边 ─────────────────────────────────────────────────────────────

const idle = { focusReads: 0, relaxReads: 0, suppressed: false };
const off = { docked: false, dockedByUs: false, dockedForMs: 0 };
const dockedByUs = forMs => ({ docked: true, dockedByUs: true, dockedForMs: forMs });
const dockedByUser = { docked: true, dockedByUs: false, dockedForMs: 0 };

/** 连续喂同样的线索，返回第一次出现该动作的步数（没有则 -1）。 */
const stepsTo = (action, cueValue, dock, limit = 10) => {
  let track = idle;
  for (let step = 1; step <= limit; step += 1) {
    const result = stepAutoDock(track, cueValue, dock);
    track = result.track;
    if (result.action === action) return step;
  }
  return -1;
};

assert.equal(stepsTo('dock', cue(), off), AUTO_DOCK_CONFIRM_READS, '深度专注需要连续确认后才贴边');
assert.equal(stepAutoDock(idle, cue(), off).action, 'none', '第一次观测只记账，不立刻动');
assert.equal(stepsTo('dock', cue({ posture: 'working' }), off), -1, '普通工作不贴边，只走到边上靠着');
assert.equal(stepsTo('dock', cue({ posture: 'casual' }), off), -1);
assert.equal(stepsTo('dock', cue({ confidence: MIN_CUE_CONFIDENCE - 0.01 }), off), -1);
assert.equal(stepsTo('dock', cue({ posture: 'away' }), off), -1);
// 会议里可能几乎不敲键盘，姿态未必是深度专注，但仍要贴边。
assert.equal(stepsTo('dock', cue({ posture: 'working', meeting: true, quiet: 1 }), off), AUTO_DOCK_CONFIRM_READS);

// 连续两次"放松了"才收回来；中途回到专注会清零。
let relax = stepAutoDock(idle, cue({ posture: 'casual' }), dockedByUs(60_000));
assert.equal(relax.action, 'none');
assert.equal(relax.track.relaxReads, 1);
const backToWork = stepAutoDock(relax.track, cue(), dockedByUs(90_000));
assert.equal(backToWork.track.relaxReads, 0, '切回工作应清掉放松计数');
assert.equal(stepAutoDock(backToWork.track, cue({ posture: 'casual' }), dockedByUs(120_000)).action, 'none');
const relaxed = stepAutoDock(
  stepAutoDock(backToWork.track, cue({ posture: 'away' }), dockedByUs(150_000)).track,
  cue({ posture: 'away' }),
  dockedByUs(180_000),
);
assert.equal(relaxed.action, 'undock', '用户离开或转入休闲后应自己出来');

// 用户自己贴的边永远不自动收回。
assert.equal(stepsTo('undock', cue({ posture: 'casual' }), dockedByUser), -1);

// 太久了要出来透口气，且本轮专注不再贴回去（专注结束才恢复）。
assert.equal(stepAutoDock(idle, cue(), dockedByUs(AUTO_DOCK_MAX_MS + 1)).action, 'undock');
const afterTimeout = stepAutoDock(idle, cue(), dockedByUs(AUTO_DOCK_MAX_MS + 1));
assert.equal(afterTimeout.track.suppressed, true, '超时退场后本轮不再自动贴边');
let suppressedTrack = afterTimeout.track;
for (let step = 0; step < 5; step += 1) {
  const result = stepAutoDock(suppressedTrack, cue(), off);
  assert.equal(result.action, 'none', '同一轮专注里不再贴回去');
  suppressedTrack = result.track;
}
const focusEnded = stepAutoDock(suppressedTrack, cue({ posture: 'casual' }), off);
assert.equal(focusEnded.track.suppressed, false, '专注结束后解除抑制');
assert.equal(stepsTo('dock', cue(), off), AUTO_DOCK_CONFIRM_READS, '下一轮专注可以重新贴边');

console.log('Attention cue: bias mapping, focus idle cap, intent distribution, lean scaling, gesture gating and auto-dock gating passed');