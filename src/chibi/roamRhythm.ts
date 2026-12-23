/** System-wide input inactivity changes the next opportunity, including an already pending rest. */
export class RoamRhythm {
  private inputIdle = false;
  private dueAt: number;
  /** 巡游节拍倍率：用户专注时拉长，休闲时略缩短；1 = 原有节奏。 */
  private cadence = 1;

  constructor(private gravity: boolean, now: number, private random = Math.random) {
    this.dueAt = now + (gravity ? this.between(4_000, 9_000) : this.between(10_000, 25_000));
  }

  private between(min: number, max: number): number {
    return min + this.random() * (max - min);
  }

  /** 调整后续静息间隔。正在等待的那一趟不受影响，避免中途改写已定的节拍。 */
  setCadence(scale: number): void {
    this.cadence = Number.isFinite(scale) ? Math.min(4, Math.max(0.5, scale)) : 1;
  }

  observeInput(idleSeconds: number | null, now: number): void {
    const idle = idleSeconds !== null && Number.isFinite(idleSeconds) && idleSeconds >= 15;
    if (idle === this.inputIdle) return;
    this.inputIdle = idle;
    // No accumulated opportunities: resuming input starts a fresh normal rest.
    const next = now + this.restDelay();
    this.dueAt = idle ? Math.min(this.dueAt, next) : next;
  }

  private restDelay(): number {
    // 用户空闲时略比活跃时轻快，但仍以静止为主，避免读文章/看视频时来回踱步。
    if (this.inputIdle) {
      return this.gravity ? this.between(15_000, 32_000) : this.between(24_000, 48_000);
    }
    const base = this.gravity ? this.between(18_000, 42_000) : this.between(48_000, 120_000);
    return base * this.cadence;
  }

  schedule(now: number, retry = false, moveDurationMs = 0): void {
    if (retry) {
      this.dueAt = now + (this.inputIdle ? this.between(1_500, 3_000) : this.between(8_000, 14_000));
      return;
    }
    const moveMs = Number.isFinite(moveDurationMs) && moveDurationMs > 0 ? moveDurationMs : 0;
    // Ensure resting time comfortably exceeds travel time even on wide / HiDPI screens.
    this.dueAt = now + Math.max(this.restDelay(), moveMs * 2.5);
  }

  ready(now: number): boolean { return now >= this.dueAt; }

  /** Poll cheaply during a long rest so becoming idle takes effect promptly. */
  nextCheckMs(now: number): number { return Math.max(0, Math.min(2_000, this.dueAt - now)); }
}
