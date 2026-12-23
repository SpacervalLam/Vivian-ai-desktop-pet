/**
 * 情绪余韵账本：把零散互动折算成会随时间衰减的愉悦与戒备。
 *
 * 纯数据类，不碰 DOM、不读系统时钟（`now` 全部由调用方传入），方便在 Node 中确定性验证。
 * 两个维度各自按半衰期指数衰减：
 *   - warmth 愉悦余温 [-1, 1]：聊得开心、被轻轻摸头会升高，被戳烦会降低；缓慢散去。
 *   - guard  戒备/闷气 [0, 1]：被戳烦时迅速拉满，几秒到几十秒内慢慢松下来。
 * 其它模块只消费 `affectBias()` 输出的离散档位与倍率，不直接读内部数值。
 */

export interface AffectSample {
  /** 愉悦余温 -1..1，会随时间向 0 衰减。 */
  warmth: number;
  /** 戒备/闷气 0..1，会随时间向 0 衰减。 */
  guard: number;
}

export interface AffectOptions {
  /** 愉悦余温的半衰期（ms）。 */
  warmthHalfLifeMs?: number;
  /** 戒备的半衰期（ms）。 */
  guardHalfLifeMs?: number;
}

export interface AffectBias extends AffectSample {
  /** 处于开心余韵：更亲近、更宽容、动作更轻快。 */
  warm: boolean;
  /** 仍带着闷气：更敏感、更少凑近。 */
  sullen: boolean;
  /** 被戳容忍度倍率：开心余韵更耐戳，戒备时更容易恼。 */
  pokeTolerance: number;
}

/** 判定为「开心余韵」的余温下限。 */
export const WARM_THRESHOLD = 0.28;
/** 判定为「还带戒备」的闷气下限。 */
export const SULLEN_THRESHOLD = 0.3;

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

function decay(value: number, elapsedMs: number, halfLifeMs: number): number {
  if (!Number.isFinite(value) || value === 0) return 0;
  if (!(halfLifeMs > 0) || elapsedMs <= 0) return value;
  return value * Math.pow(0.5, elapsedMs / halfLifeMs);
}

export class AffectState {
  readonly warmthHalfLifeMs: number;
  readonly guardHalfLifeMs: number;
  private warmthValue = 0;
  private guardValue = 0;
  private updatedAt: number;

  constructor(now = 0, options: AffectOptions = {}) {
    this.updatedAt = now;
    this.warmthHalfLifeMs = options.warmthHalfLifeMs ?? 90_000;
    this.guardHalfLifeMs = options.guardHalfLifeMs ?? 7_000;
  }

  /** 只读采样，不改变内部状态。 */
  sample(now: number): AffectSample {
    const elapsed = Math.max(0, now - this.updatedAt);
    return {
      warmth: decay(this.warmthValue, elapsed, this.warmthHalfLifeMs),
      guard: decay(this.guardValue, elapsed, this.guardHalfLifeMs),
    };
  }

  /** 先把旧值衰减到 `now`，后续增量在新鲜值上叠加。 */
  private settle(now: number): void {
    const { warmth, guard } = this.sample(now);
    this.warmthValue = warmth;
    this.guardValue = guard;
    this.updatedAt = Math.max(this.updatedAt, now);
  }

  /** 被戳烦：愉悦下降、戒备上升。重复戳用较小的 strength 维持戒备。 */
  poke(now: number, strength = 1): AffectSample {
    this.settle(now);
    const amount = Number.isFinite(strength) ? Math.max(0, strength) : 0;
    this.warmthValue = clamp(this.warmthValue - 0.5 * amount, -1, 1);
    this.guardValue = clamp(this.guardValue + 0.95 * amount, 0, 1);
    return this.sample(now);
  }

  /** 被夸 / 聊得开心 / 被顺毛：愉悦上升，戒备被冲淡。 */
  praise(now: number, strength = 1): AffectSample {
    this.settle(now);
    const amount = Number.isFinite(strength) ? Math.max(0, strength) : 0;
    this.warmthValue = clamp(this.warmthValue + 0.55 * amount, -1, 1);
    this.guardValue = clamp(this.guardValue * (1 - Math.min(0.8, 0.45 * amount)), 0, 1);
    return this.sample(now);
  }

  /** 偷瞄之后真正消气：戒备大幅回落，余温略升。 */
  pardon(now: number): AffectSample {
    this.settle(now);
    this.guardValue *= 0.25;
    this.warmthValue = clamp(this.warmthValue + 0.08, -1, 1);
    return this.sample(now);
  }

  /** 把采样折算成导演与巡游可直接消费的档位和倍率。 */
  bias(now: number, patience = 1): AffectBias {
    const sample = this.sample(now);
    const warm = sample.warmth >= WARM_THRESHOLD;
    const sullen = sample.guard >= SULLEN_THRESHOLD;
    const warmLevel = clamp(sample.warmth, 0, 1);
    const base = Number.isFinite(patience) && patience > 0 ? patience : 1;
    const pokeTolerance = clamp(
      base * (1 + 0.6 * warmLevel - 0.35 * sample.guard),
      0.5,
      1.8,
    );
    return { ...sample, warm, sullen, pokeTolerance };
  }
}
