/**
 * 系统音频律动：把后端 `audio:pcm` 的波形块折算成柔和的能量值与节拍脉冲。
 *
 * 纯计算，不碰 DOM；不做完整 FFT，用自适应底噪 + 能量跃升检测节拍：
 * 环境噪声、音量大小变化只会被慢慢吸收进 baseline，不会一直误触发。
 */

export interface MusicPulseResult {
  /** 当前能量 0..1（已压缩、平滑），用于驱动轻微的能级起伏。 */
  level: number;
  /** 这一块是否打到一拍（受最小间隔限制，不会连发）。 */
  beat: boolean;
}

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

export class MusicPulse {
  private baseline = 0.02;
  private smoothed = 0;
  private previousRms = 0;
  private lastBeatAt = -Infinity;

  constructor(
    private readonly beatIntervalMs = 220,
    private readonly thresholdRatio = 1.6,
  ) {}

  process(samples: ArrayLike<number> | null | undefined, now: number): MusicPulseResult {
    if (!samples || samples.length === 0) return { level: this.smoothed, beat: false };
    let sum = 0;
    for (let index = 0; index < samples.length; index += 1) {
      const value = samples[index];
      if (Number.isFinite(value)) sum += value * value;
    }
    const rms = Math.sqrt(sum / samples.length);
    // 底噪：噪声上升时缓慢跟上，安静时较快回落，避免把持续音乐一直当节拍。
    const rate = rms > this.baseline ? 0.025 : 0.08;
    this.baseline += (rms - this.baseline) * rate;
    const level = clamp((rms - this.baseline * 0.75) * 3.4, 0, 1);
    this.smoothed += (level - this.smoothed) * 0.35;
    const raised = rms > Math.max(0.03, this.baseline * this.thresholdRatio)
      && rms > this.previousRms * 1.12;
    const beat = raised && now - this.lastBeatAt >= this.beatIntervalMs;
    if (beat) this.lastBeatAt = now;
    this.previousRms = rms;
    return { level: Math.round(clamp(this.smoothed, 0, 1) * 100) / 100, beat };
  }

  reset(): void {
    this.baseline = 0.02;
    this.smoothed = 0;
    this.previousRms = 0;
    this.lastBeatAt = -Infinity;
  }
}
