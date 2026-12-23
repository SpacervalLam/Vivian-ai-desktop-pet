import assert from 'node:assert/strict';
import { build } from 'esbuild';

const result = await build({
  stdin: {
    contents: `export { MediaGate } from './src/chibi/mediaGate';`,
    resolveDir: process.cwd(),
  },
  bundle: true,
  write: false,
  platform: 'node',
  format: 'esm',
});
const { MediaGate } = await import(`data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString('base64')}`);

const sine = (amplitude, length = 1024) =>
  Array.from({ length }, (_, index) => amplitude * Math.sin(index * 0.11));

// 按 100ms 步进喂一块音频；`sampleAt(t)` 可切出停顿/讲话节奏，`beatEvery` 模拟规律节拍。
const feed = (gate, startMs, durationMs, sampleAt, options = {}) => {
  let last;
  for (let elapsed = 0; elapsed <= durationMs; elapsed += 100) {
    const t = startMs + elapsed;
    const samples = sampleAt(elapsed);
    const beat = options.beatEvery ? elapsed % options.beatEvery === 0 : false;
    last = gate.process(samples, { level: options.level ?? 0.6, beat }, t);
  }
  return last;
};

// 1) 确认为音乐：需要约 2 秒稳定才进入 full，并可触发打拍动作。
{
  const gate = new MediaGate({ enableMs: 2000, downgradeMs: 900 });
  gate.setVerdict({ kind: 'music', is_music: true, confidence: 0.92 }, 0);
  const early = feed(gate, 0, 1000, () => sine(0.4));
  assert.equal(early.mode, 'off', 'music verdict alone should not switch instantly');
  assert.equal(early.allowAction, false);
  const steady = feed(gate, 1100, 1200, () => sine(0.4));
  assert.equal(steady.mode, 'full');
  assert.equal(steady.scale, 1);
  assert.equal(steady.allowAction, true);

  // 2) 切到视频：约 1 秒降级到 off，不再允许动作。
  gate.setVerdict({ kind: 'video', is_music: false, confidence: 0.9 }, 2400);
  const stillFull = gate.process(sine(0.4), { level: 0.6, beat: false }, 2800);
  assert.equal(stillFull.mode, 'full', 'downgrade waits for hysteresis before taking effect');
  const off = gate.process(sine(0.4), { level: 0.6, beat: false }, 3300);
  assert.equal(off.mode, 'off');
  assert.equal(off.scale, 0);
  assert.equal(off.allowAction, false);
}

// 3) 未知结论 + 讲话式停顿：音频特征判为不像音乐，始终不走律动。
{
  const gate = new MediaGate();
  gate.setVerdict({ kind: 'unknown', confidence: 0.3 }, 0);
  const speech = feed(gate, 0, 8000, elapsed => (elapsed % 600 < 300 ? sine(0.35) : new Array(1024).fill(0)));
  assert.equal(speech.mode, 'off');
  assert.equal(speech.allowAction, false);
  assert.equal(speech.musicLike, false);
}

// 4) 未知结论 + 持续有声且节拍规律：回退到 light（轻律动），仍不允许触发动作。
{
  const gate = new MediaGate();
  gate.setVerdict({ kind: 'unknown', confidence: 0 }, 0);
  const fallback = feed(gate, 0, 6000, () => sine(0.3), { beatEvery: 500, level: 0.55 });
  assert.equal(fallback.musicLike, true);
  assert.equal(fallback.mode, 'light');
  assert.ok(Math.abs(fallback.scale - 0.45) < 1e-9);
  assert.equal(fallback.allowAction, false);
}

// 5) 低置信度音乐同样只给轻律动，不因为 kind=music 就放开动作。
{
  const gate = new MediaGate();
  gate.setVerdict({ kind: 'music', is_music: true, confidence: 0.4 }, 0);
  const result = feed(gate, 0, 6000, () => sine(0.3), { beatEvery: 500, level: 0.55 });
  assert.equal(result.mode, 'light');
  assert.equal(result.allowAction, false);
}

// 6) 确认为视频时，即使音频再像音乐也完全不摆动。
{
  const gate = new MediaGate();
  gate.setVerdict({ kind: 'video', is_music: false, confidence: 0.95 }, 0);
  const result = feed(gate, 0, 6000, () => sine(0.4), { beatEvery: 500, level: 0.7 });
  assert.equal(result.mode, 'off');
  assert.equal(result.scale, 0);
}

// 7) reset 收回律动状态，保留语义结论但需重新累积迟滞。
{
  const gate = new MediaGate();
  gate.setVerdict({ kind: 'music', confidence: 0.9 }, 0);
  assert.equal(feed(gate, 0, 2200, () => sine(0.4)).mode, 'full');
  gate.reset();
  const afterReset = gate.process(sine(0.4), { level: 0.6, beat: false }, 2300);
  assert.equal(afterReset.mode, 'off');
}

console.log('Media gate: verdict gating, hysteresis, audio-feature fallback and reset passed');
