/**
 * 媒体律动门控：把后端 `media:classified` 的语义结论与音频特征融合成"能摆多大幅度"。
 *
 * - 确认为音乐 → full：正常幅度的律动，并允许偶尔跟着节拍打一拍；
 * - 未知 / 低置信度 → 音频特征回退：像持续音乐就只给 light 轻律动，否则 off；
 * - 视频 / 语音 / 直播 / 游戏 → off：完全不随音频摆动，也不触发动作。
 *
 * 模式切换带迟滞：开启（off→light/full）需要稳定 2 秒左右，降级约 1 秒，
 * 避免切歌、广告、弹窗等瞬态变化带着桌宠来回抖动。
 */

export type MediaKind = 'music' | 'video' | 'speech' | 'live' | 'game' | 'unknown';
export type MediaBounceMode = 'off' | 'light' | 'full';

export interface MediaVerdictLike {
  kind: MediaKind;
  is_music?: boolean;
  confidence?: number;
}

export interface PulseLike {
  level: number;
  beat: boolean;
}

export interface MediaGateOptions {
  /** 从更安静的模式升级所需稳定时长（毫秒）。 */
  enableMs?: number;
  /** 降级到更安静模式所需稳定时长（毫秒）。 */
  downgradeMs?: number;
  /** 音频特征滚动窗口（毫秒）。 */
  windowMs?: number;
  /** 后端结论被视为可信的最低置信度。 */
  minConfidence?: number;
}

export interface MediaGateResult {
  mode: MediaBounceMode;
  /** 律动幅度倍率：full = 1，light = 0.45，off = 0。 */
  scale: number;
  /** 是否允许触发跟随节拍的动作（只有确认音乐才允许）。 */
  allowAction: boolean;
  /** 当前音频特征是否像持续的音乐（仅用于未知/低置信度回退与调试）。 */
  musicLike: boolean;
}

interface ChunkStat {
  at: number;
  rms: number;
  zcr: number;
  level: number;
}

const MODE_RANK: Record<MediaBounceMode, number> = { off: 0, light: 1, full: 2 };
const MODE_SCALE: Record<MediaBounceMode, number> = { off: 0, light: 0.45, full: 1 };

export class MediaGate {
  private kind: MediaKind = 'unknown';
  private confidence = 0;
  private mode: MediaBounceMode = 'off';
  private candidate: MediaBounceMode | null = null;
  private candidateSince = 0;
  private chunks: ChunkStat[] = [];
  private beats: number[] = [];
  private readonly enableMs: number;
  private readonly downgradeMs: number;
  private readonly windowMs: number;
  private readonly minConfidence: number;

  constructor(options: MediaGateOptions = {}) {
    this.enableMs = options.enableMs ?? 2000;
    this.downgradeMs = options.downgradeMs ?? 900;
    this.windowMs = options.windowMs ?? 2500;
    this.minConfidence = options.minConfidence ?? 0.6;
  }

  /** 后端语义判别更新（事件或启动时查询）。 */
  setVerdict(verdict: MediaVerdictLike | null | undefined, now: number): void {
    if (!verdict || !verdict.kind) return;
    this.kind = verdict.kind;
    const confidence = typeof verdict.confidence === 'number' && Number.isFinite(verdict.confidence)
      ? verdict.confidence
      : 0.5;
    this.confidence = Math.min(1, Math.max(0, confidence));
    this.updateMode(this.desiredMode(), now);
  }

  /** 处理一块 PCM 波形；`pulse` 来自 MusicPulse 的同一块结果。 */
  process(
    samples: ArrayLike<number> | null | undefined,
    pulse: PulseLike | null | undefined,
    now: number,
  ): MediaGateResult {
    this.record(samples, pulse, now);
    this.updateMode(this.desiredMode(), now);
    return {
      mode: this.mode,
      scale: MODE_SCALE[this.mode],
      allowAction: this.mode === 'full',
      musicLike: this.isMusicLike(),
    };
  }

  /** 音频中断或停用时复位特征窗口与迟滞状态（保留最近的语义结论）。 */
  reset(): void {
    this.chunks = [];
    this.beats = [];
    this.mode = 'off';
    this.candidate = null;
    this.candidateSince = 0;
  }

  private desiredMode(): MediaBounceMode {
    const confident = this.confidence >= this.minConfidence;
    if (this.kind === 'music' && confident) return 'full';
    if (this.kind !== 'music' && this.kind !== 'unknown' && confident) return 'off';
    // 未知或低置信度：交给音频特征，最多只给轻律动，不触发动作。
    return this.isMusicLike() ? 'light' : 'off';
  }

  private updateMode(desired: MediaBounceMode, now: number): void {
    if (desired === this.mode) {
      this.candidate = null;
      return;
    }
    if (this.candidate !== desired) {
      this.candidate = desired;
      this.candidateSince = now;
      return;
    }
    const activating = MODE_RANK[desired] > MODE_RANK[this.mode];
    const threshold = activating ? this.enableMs : this.downgradeMs;
    if (now - this.candidateSince >= threshold) {
      this.mode = desired;
      this.candidate = null;
    }
  }

  private record(
    samples: ArrayLike<number> | null | undefined,
    pulse: PulseLike | null | undefined,
    now: number,
  ): void {
    let rms = 0;
    let zcr = 0;
    const length = samples?.length ?? 0;
    if (samples && length > 0) {
      let sum = 0;
      let crossings = 0;
      let previousSign = 0;
      for (let index = 0; index < length; index += 1) {
        const raw = samples[index];
        const value = Number.isFinite(raw) ? raw : 0;
        sum += value * value;
        const sign = value >= 0 ? 1 : -1;
        if (previousSign !== 0 && sign !== previousSign) crossings += 1;
        previousSign = sign;
      }
      rms = Math.sqrt(sum / length);
      zcr = crossings / length;
    }
    const level = pulse && Number.isFinite(pulse.level) ? Math.min(1, Math.max(0, pulse.level)) : 0;
    this.chunks.push({ at: now, rms, zcr, level });
    if (pulse?.beat) this.beats.push(now);
    this.prune(now);
  }

  private prune(now: number): void {
    const cutoff = now - this.windowMs;
    while (this.chunks.length > 0 && this.chunks[0].at < cutoff) this.chunks.shift();
    while (this.beats.length > 0 && this.beats[0] < cutoff) this.beats.shift();
  }

  /** 纯音频特征回退：持续有声 + 少停顿 + 节拍规律（或能量稳定）才认为像音乐。 */
  private isMusicLike(): boolean {
    const count = this.chunks.length;
    if (count < 4) return false;
    const span = this.chunks[count - 1].at - this.chunks[0].at;
    if (span < Math.min(1000, this.windowMs * 0.5)) return false;

    let silent = 0;
    let active = 0;
    let zcrSum = 0;
    let levelSum = 0;
    for (const chunk of this.chunks) {
      if (chunk.rms < 0.008) silent += 1;
      if (chunk.rms >= 0.018) active += 1;
      zcrSum += chunk.zcr;
      levelSum += chunk.level;
    }
    // 讲话/播客式停顿：静音占比过高就不像持续音乐。
    if (silent / count > 0.35) return false;
    if (active / count < 0.5) return false;

    // 节拍规律性：至少 4 拍且间隔变异系数不大。
    if (this.beats.length >= 4) {
      const intervals: number[] = [];
      for (let index = 1; index < this.beats.length; index += 1) {
        intervals.push(this.beats[index] - this.beats[index - 1]);
      }
      const mean = intervals.reduce((sum, value) => sum + value, 0) / intervals.length;
      if (mean >= 220 && mean <= 1500) {
        const variance = intervals.reduce((sum, value) => sum + (value - mean) ** 2, 0) / intervals.length;
        if (Math.sqrt(variance) / mean <= 0.35) return true;
      }
    }

    // 无稳定节拍时：持续有声、能量不低且过零率不像噪声/人声辅音。
    return active / count >= 0.7 && zcrSum / count <= 0.22 && levelSum / count >= 0.08;
  }
}
