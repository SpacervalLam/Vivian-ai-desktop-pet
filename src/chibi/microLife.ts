/**
 * 程序化微生命：没有事件时也让身体保持细微起伏与视线游走。
 *
 * 这里只产出参数与节拍，DOM / CSS 交给舞台层：
 * - `lifeTempo()` 把精力与情绪余韵折算成呼吸、重心摆动的周期（秒），
 *   由舞台写成 `--life-*` 变量驱动 CSS 动画；
 * - `lifeSeed()` 给每次挂载一组随机相位与摆幅，避免多个窗口同拍；
 * - `MicroLife` 安排空闲时的视线扫视（saccade）：精力足、心情好时看得勤，
 *   疲惫或还带着闷气时慢下来，视线也更收敛。
 */

export interface LifeInput {
  /** 精力 0..1（由 MoodState.energy 归一化而来）；缺省按 0.6 处理。 */
  energy?: number;
  /** 开心余韵：节律更轻快。 */
  warm?: boolean;
  /** 还带着闷气：节律更慢、视线更收敛。 */
  sullen?: boolean;
}

export interface LifeTempo {
  /** 一次呼吸的周期（秒）。 */
  breathSeconds: number;
  /** 一次重心左右摆动的周期（秒）。 */
  swaySeconds: number;
}

export interface LifeSeed {
  /** 动画起始相位（负秒，从周期中段开始，避免所有窗口同拍）。 */
  phaseSeconds: number;
  /** 重心偏移幅度（无单位，舞台按 `%` 使用）。 */
  swayXPercent: number;
}

export interface Saccade {
  x: number;
  y: number;
}

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));
const round2 = (value: number) => Math.round(value * 100) / 100;
const roll01 = (value: number) => (Number.isFinite(value) ? clamp(value, 0, 1) : 0.5);
const normalizeEnergy = (value: number | undefined) =>
  typeof value === 'number' && Number.isFinite(value) ? clamp(value, 0, 1) : 0.6;

export function lifeTempo(input: LifeInput = {}): LifeTempo {
  const energy = normalizeEnergy(input.energy);
  const breathBase = (input.sullen ? 5.2 : 4.5 - energy * 0.9) * (input.warm ? 0.88 : 1);
  const swayBase = (11 + (1 - energy) * 5 + (input.sullen ? 2 : 0)) * (input.warm ? 0.9 : 1);
  return {
    breathSeconds: round2(clamp(breathBase, 3, 6)),
    swaySeconds: round2(clamp(swayBase, 9, 18)),
  };
}

export function lifeSeed(random: () => number = Math.random): LifeSeed {
  const a = roll01(random());
  const b = roll01(random());
  return {
    phaseSeconds: -round2(a * 4),
    swayXPercent: round2(0.9 + b * 0.5),
  };
}

const REST_CURVES = new Set(['chibi-life-breath', 'chibi-life-sway', 'chibi-shadow-breathe']);

/** Advance only the subpixel resting motions, without a React render or a continuous vsync loop. */
export function sampleRestMotion(stage: HTMLElement): () => void {
  const reduced = window.matchMedia('(prefers-reduced-motion: reduce)');
  let timer: number | undefined;
  const sync = () => {
    window.clearInterval(timer);
    if (document.hidden || reduced.matches) return;
    const curves = stage.getAnimations({ subtree: true }).filter(
      (a): a is CSSAnimation => a instanceof CSSAnimation && REST_CURVES.has(a.animationName),
    );
    if (!curves.length) return;
    const tick = () => {
      const now = performance.now();
      for (const curve of curves) curve.currentTime = now;
    };
    tick();
    timer = window.setInterval(tick, 1000 / 12);
  };
  sync();
  document.addEventListener('visibilitychange', sync);
  reduced.addEventListener('change', sync);
  return () => {
    window.clearInterval(timer);
    document.removeEventListener('visibilitychange', sync);
    reduced.removeEventListener('change', sync);
  };
}

export class MicroLife {
  private dueAt: number;

  constructor(now: number, private readonly random: () => number = Math.random) {
    this.dueAt = now + this.delay({});
  }

  private delay(input: LifeInput): number {
    const energy = normalizeEnergy(input.energy);
    const base = input.warm ? 4000 : input.sullen ? 9500 : 7000 - energy * 2200;
    const roll = roll01(this.random());
    return Math.max(2600, base * (0.75 + roll * 0.5));
  }

  /** 下一次有扫视要发生的时刻（ms），供测试与调试读取。 */
  get nextAt(): number {
    return this.dueAt;
  }

  /**
   * 到点且舞台空闲时给出一次扫视目标；否则返回 null。
   *
   * 被占用时不推进节拍：等真正空闲下来，该看的还是会看。
   */
  next(now: number, free: boolean, input: LifeInput = {}): Saccade | null {
    if (!free || now < this.dueAt) return null;
    this.dueAt = now + this.delay(input);
    const horizontal = input.sullen ? 1.2 : 2.2;
    const vertical = input.sullen ? 0.45 : 0.9;
    const spread = (value: number) => roll01(value) * 2 - 1;
    return {
      x: round2(spread(this.random()) * horizontal),
      y: round2(spread(this.random()) * vertical - 0.15),
    };
  }

  /** 用户刚有过交互：让下一次扫视晚一点再开始。 */
  quiet(now: number, holdMs = 3000): void {
    this.dueAt = Math.max(this.dueAt, now + holdMs);
  }
}
