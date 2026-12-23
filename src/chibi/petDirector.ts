/**
 * 桌宠行为导演：把「情绪余韵」翻译成可执行的小拍子。
 *
 * P0 负责三件事：
 *   1. 先看后动：动身前给出一次短暂的注视计划（`planGlance`）；
 *   2. 戳后余韵：被戳烦之后排「偷瞄 → 回正」，而不是气头一过立刻恢复原样；
 *   3. 开心余韵：聊得开心会被记成余温，除了影响巡游/反应池，还会在安静下来后
 *      补一拍「回味」动作。
 *
 * 与 `AffectState` 一样不碰 DOM、不读时钟，所有方法由调用方传入 `now`（ms），
 * 因此整个行为序列可以在 Node 中按时间点精确验证。
 */

import { AffectState, type AffectBias } from './affectState';

export type GlanceDirection = 'left' | 'right';

export interface DirectorProfile {
  /** 最后一次被戳之后，隔多久偷瞄一眼（ms）。 */
  peekDelayMs: number;
  /** 偷瞄动作持续多久（ms）。 */
  peekMs: number;
  /** 偷瞄结束到「回正」的间隔（ms）。 */
  forgiveDelayMs: number;
  /** 聊得开心 / 被夸之后，隔多久补一拍「回味」（ms）。 */
  glowDelayMs: number;
  /** 被戳容忍度基准倍率（>1 更好脾气）。 */
  patience: number;
  /** 愉悦余温半衰期（ms）。 */
  warmthHalfLifeMs: number;
  /** 偷瞄时播放的动作名。 */
  peekMotion: string;
  /** 消气回正时播放的动作名。 */
  calmMotion: string;
  /** 开心余韵的「回味」动作名。 */
  glowMotion: string;
}

const BASE_PROFILE: DirectorProfile = {
  peekDelayMs: 3200,
  peekMs: 1400,
  forgiveDelayMs: 1800,
  glowDelayMs: 2600,
  patience: 1,
  warmthHalfLifeMs: 90_000,
  peekMotion: 'look',
  calmMotion: 'smug',
  glowMotion: 'smug',
};

/** 各角色被哄好的节奏不同：好哄的偷瞄来得早，慢热的要晾久一点。 */
const PROFILES: Record<string, Partial<DirectorProfile>> = {
  vivian: { peekDelayMs: 2800, forgiveDelayMs: 1500, glowDelayMs: 2300, patience: 1.15, warmthHalfLifeMs: 110_000 },
  nana: { peekDelayMs: 3300, forgiveDelayMs: 1800, glowDelayMs: 2800, patience: 1.1, warmthHalfLifeMs: 95_000, glowMotion: 'happy' },
  deepseek: { peekDelayMs: 4200, forgiveDelayMs: 2500, glowDelayMs: 3000, patience: 0.9, warmthHalfLifeMs: 80_000 },
  claude: { peekDelayMs: 4600, forgiveDelayMs: 2600, glowDelayMs: 3200, patience: 0.85, warmthHalfLifeMs: 75_000 },
  chatgpt: { peekDelayMs: 3200, forgiveDelayMs: 1900, glowDelayMs: 2600, patience: 1.05, warmthHalfLifeMs: 90_000, glowMotion: 'happy' },
};

const NUMERIC_PROFILE_FIELDS = [
  'peekDelayMs', 'peekMs', 'forgiveDelayMs', 'glowDelayMs', 'patience', 'warmthHalfLifeMs',
] as const;
const MOTION_PROFILE_FIELDS = ['peekMotion', 'calmMotion', 'glowMotion'] as const;

/**
 * 解析一个角色的导演节奏。
 *
 * `overrides` 来自角色包 `presentation.companion`（可选），只接受合法正数与
 * 非空动作名；异常字段被忽略并回落内置值，坏配置不会让节奏变成 NaN。
 */
export function profileFor(
  characterId?: string | null,
  overrides?: Partial<DirectorProfile>,
): DirectorProfile {
  const id = (characterId ?? '').trim().toLowerCase();
  const profile: DirectorProfile = { ...BASE_PROFILE, ...(PROFILES[id] ?? {}) };
  if (!overrides) return profile;
  const mutable = profile as unknown as Record<string, number | string>;
  for (const field of NUMERIC_PROFILE_FIELDS) {
    const value = overrides[field];
    if (typeof value === 'number' && Number.isFinite(value) && value > 0) mutable[field] = value;
  }
  for (const field of MOTION_PROFILE_FIELDS) {
    const value = overrides[field];
    if (typeof value === 'string' && value.trim()) mutable[field] = value.trim().toLowerCase();
  }
  return profile;
}

export interface GlancePlan {
  /** 注视偏移，直接喂给舞台的 `--gaze-x`（px）。 */
  x: number;
  /** 注视偏移，直接喂给舞台的 `--gaze-y`（px）。 */
  y: number;
  /** 看多久再动身（ms）。 */
  durationMs: number;
}

/** 先看后动：动身前朝目标方向看一小拍，时长带轻微抖动避免机械感。 */
export function planGlance(
  direction: GlanceDirection,
  random: () => number = Math.random,
): GlancePlan {
  const roll = random();
  const jitter = Number.isFinite(roll) ? 0.85 + Math.min(1, Math.max(0, roll)) * 0.3 : 1;
  return {
    x: direction === 'left' ? -4.5 : 4.5,
    y: -0.5,
    durationMs: Math.round(220 * jitter),
  };
}

export interface DirectorBeat {
  kind: 'peek' | 'calm' | 'glow';
  /** 交给舞台播放的动作名。 */
  motion: string;
  /** 持续时长（ms）；循环类动作据此定时收尾。 */
  durationMs: number;
}

interface SulkTrack {
  peekAt: number;
  peekPlayed: boolean;
  calmAt: number | null;
  expiresAt: number;
}

interface GlowTrack {
  at: number;
  expiresAt: number;
}

const RETRY_MS = 600;
const SULK_TTL_MS = 45_000;
const GLOW_TTL_MS = 20_000;
const SETTLE_BEAT_MS = 1100;

export class PetDirector {
  readonly profile: DirectorProfile;
  readonly affect: AffectState;
  private sulk: SulkTrack | null = null;
  private glow: GlowTrack | null = null;

  constructor(characterId?: string | null, now = 0, overrides?: Partial<DirectorProfile>) {
    this.profile = profileFor(characterId, overrides);
    this.affect = new AffectState(now, { warmthHalfLifeMs: this.profile.warmthHalfLifeMs });
  }

  /** 当前情绪余韵的档位与倍率，供巡游、反应池、容忍度消费。 */
  bias(now: number): AffectBias {
    return this.affect.bias(now, this.profile.patience);
  }

  /** 传给戳烦账本的容忍度倍率。 */
  pokeTolerance(now: number): number {
    return this.bias(now).pokeTolerance;
  }

  /**
   * 记一次戳烦。
   *
   * `onset` 为真表示这一下刚把气头点着（全额计入）；否则是气头上又戳了一下
   * （只维持戒备，并把偷瞄继续往后推——只要手不停，它就不会先服软）。
   */
  notePoke(now: number, onset: boolean): void {
    this.affect.poke(now, onset ? 1 : 0.35);
    this.glow = null;
    this.sulk = {
      peekAt: now + this.profile.peekDelayMs,
      peekPlayed: false,
      calmAt: null,
      expiresAt: now + this.profile.peekDelayMs + SULK_TTL_MS,
    };
  }

  /**
   * 记一次真心的开心（聊完一轮、被夸）。
   *
   * 暖意停留几分钟；正在闹别扭时会被直接顺毛（取消偷瞄余韵），
   * 强度足够时安静下来后补一拍「回味」。
   */
  notePraise(now: number, strength = 1): void {
    const amount = Number.isFinite(strength) ? Math.max(0, strength) : 0;
    this.affect.praise(now, amount);
    if (this.sulk) this.sulk = null;
    if (amount >= 0.75) {
      this.glow = { at: now + this.profile.glowDelayMs, expiresAt: now + this.profile.glowDelayMs + GLOW_TTL_MS };
    }
  }

  /**
   * 记一次轻轻摸头（单击）。
   *
   * 温和的暖意；若它还在生闷气（`soothing`），就当作被哄，直接消气并取消余韵。
   */
  noteGentleTouch(now: number, soothing = false): void {
    this.affect.praise(now, 0.6);
    if (soothing) {
      this.affect.pardon(now);
      this.sulk = null;
    }
    this.glow = null;
  }

  /** 下一次有拍子要响的时刻（ms）；没有待办返回 null，供组件按需定时。 */
  nextDueAt(): number | null {
    let due: number | null = null;
    if (this.sulk) {
      if (!this.sulk.peekPlayed) due = this.sulk.peekAt;
      else if (this.sulk.calmAt !== null) due = this.sulk.calmAt;
    }
    if (this.glow) due = due === null ? this.glow.at : Math.min(due, this.glow.at);
    return due;
  }

  /**
   * 取出到点该演的下一拍。
   *
   * `free` 为假（说话、被按住、贴边、拖动、等待回复等）时顺延而不是丢弃；
   * 舞台空闲后由调用方继续轮询即可。没有到期拍子返回 null。
   */
  next(now: number, free: boolean): DirectorBeat | null {
    if (this.sulk) {
      const track = this.sulk;
      if (now > track.expiresAt) {
        this.sulk = null;
      } else if (!track.peekPlayed && now >= track.peekAt) {
        if (!free) {
          track.peekAt = now + RETRY_MS;
          return null;
        }
        track.peekPlayed = true;
        track.calmAt = now + this.profile.peekMs + this.profile.forgiveDelayMs;
        return { kind: 'peek', motion: this.profile.peekMotion, durationMs: this.profile.peekMs };
      } else if (track.peekPlayed && track.calmAt !== null && now >= track.calmAt) {
        if (!free) {
          track.calmAt = now + RETRY_MS;
          return null;
        }
        this.affect.pardon(now);
        this.sulk = null;
        return { kind: 'calm', motion: this.profile.calmMotion, durationMs: SETTLE_BEAT_MS };
      } else {
        return null;
      }
    }
    if (this.glow) {
      if (now > this.glow.expiresAt) {
        this.glow = null;
      } else if (now >= this.glow.at) {
        if (!free) {
          this.glow.at = now + RETRY_MS;
          return null;
        }
        this.glow = null;
        return { kind: 'glow', motion: this.profile.glowMotion, durationMs: SETTLE_BEAT_MS };
      }
    }
    return null;
  }
}
