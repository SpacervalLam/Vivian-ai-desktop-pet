/**
 * Plan whole gait cycles for horizontal travel and a hover for near-vertical
 * travel. Avoidance uses a faster cadence and a bounded travel time.
 */

import { animation, type ChibiDirection } from './motionRegistry';
import { characterVisuals } from '../characterPackages';

/** 走满一个图集周期时，角色在屏幕上应有的水平前进距离（px）。 */
// Two short chibi steps, rather than a full character-width glide per cycle.
const CYCLE_TRAVEL_PX = 140;

/** Per-character step travel distance (from character package `presentation.walkCycleTravelPx`). */
export function walkCycleTravelPx(character: string | null | undefined, direction: ChibiDirection): number {
  return (character ? characterVisuals(character).walkCycleTravelPx?.[direction] : undefined) ?? CYCLE_TRAVEL_PX;
}

const WALK = animation('walk');

/**
 * 图集 walk 的固有节奏：帧数与一个周期的总时长。
 *
 * 每个角色可以自带一张网格（`characterOverrides`），帧数和总时长都可能和词表默认值
 * 不同——帧数决定「几帧一个周期」，总时长决定「一个周期多慢」。两者必须一起读，
 * 只取其中一个会让步频和地面速度对不上，脚就会打滑。
 */
function walkCadence(character?: string | null): { frames: number; totalMs: number } {
  const spec = character ? animation('walk', character) : WALK;
  const frames = Math.max(1, spec.kind === 'animation' ? spec.frames : WALK.frames);
  const totalMs = spec.kind === 'animation'
    ? spec.durations.reduce((sum, d) => sum + d, 0)
    : WALK.durations.reduce((sum, d) => sum + d, 0);
  return { frames, totalMs };
}

const DEFAULT_CADENCE = walkCadence();

/**
 * 图集 walk 的固有平均帧间隔（ms）：一个周期的时长之和 ÷ 帧数。
 * 24fps 重采样后帧数变多、总时长不变，所以这个值从 78ms 降到约 35ms——
 * 所有「原生节奏」的判定都以它为基准，不从别处抄常数。
 */
const NATIVE_FRAME_MS = DEFAULT_CADENCE.totalMs / DEFAULT_CADENCE.frames;

/** Frame intervals for ordinary walking, scaled from the authored cadence. */
const A_LO = Math.round(0.75 * NATIVE_FRAME_MS);
const A_HI = Math.round(1.35 * NATIVE_FRAME_MS);

/**
 * 图集自己的地面速度（px/ms）：走满一个周期前进 CYCLE_TRAVEL_PX、耗时整整一个周期。
 * 「腿摆一格、地面就该挪多少」的标准答案，自主漫步直接锚在它上面——按角色取自己的
 * 周期时长（见 `walkCadence`），不同角色的步频不必一致。
 */
function nativeTravelPxPerMs(character?: string | null): number {
  return CYCLE_TRAVEL_PX / walkCadence(character).totalMs;
}

/** Default minimum horizontal distance for a walking pose. */
const MIN_HORIZONTAL_PX = 40;

/**
 * 自主漫步的步速抖动幅度（相对原生步速）。
 *
 * 每一趟换一个略快/略慢的步频：固定步频会让长距离漫步变成节拍器，越远越明显。
 * 抖动幅度压在原生节奏安全带 [A_LO, A_HI] 以内，所以抖动不会触发限幅——
 * 帧间隔始终是「原生节奏本身」，只是每趟的原生节奏略有不同。
 */
export const AMBIENT_SPEED_JITTER = 0.15;

export interface SmartMovePlan {
  /** Whether the displacement uses a directional walk. */
  walking: boolean;
  direction: ChibiDirection;
  /** Whole gait cycles; unused when walking is false. */
  frames: number;
  /** Walking frame interval in ms, unused for hover. */
  frameDelayMs: number;
  /** Planned travel time in ms. */
  durationMs: number;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function composeWalkPlan(dx: number, slideMs: number, cycleTravelPx: number, {
  walking = Math.abs(dx) >= MIN_HORIZONTAL_PX,
  minFrameMs = A_LO,
  maxFrameMs = A_HI,
  cycleFrames = DEFAULT_CADENCE.frames,
}: { walking?: boolean; minFrameMs?: number; maxFrameMs?: number; cycleFrames?: number } = {}): SmartMovePlan {
  const direction: ChibiDirection = dx <= 0 ? 'left' : 'right';
  if (!walking) {
    return { walking: false, direction, frames: 0, frameDelayMs: 0, durationMs: slideMs };
  }

  // Align the planned arrival with the side-facing stance shared by the walk and turn sheets.
  const minCycles = Math.max(1, Math.ceil(slideMs / (cycleFrames * maxFrameMs)));
  const maxCycles = Math.max(minCycles, Math.floor(slideMs / (cycleFrames * minFrameMs)));
  const cycles = clamp(Math.round(Math.abs(dx) / cycleTravelPx), minCycles, maxCycles);
  const frames = cycles * cycleFrames;
  const frameDelayMs = clamp(Math.round(slideMs / frames), minFrameMs, maxFrameMs);
  return {
    walking: true,
    direction,
    frames,
    frameDelayMs,
    durationMs: frames * frameDelayMs,
  };
}

/** Clear the obstruction quickly even when the nearest safe region is far away. */
export function planSmartMove(
  dx: number, dy: number,
  cycleTravelPx = CYCLE_TRAVEL_PX,
  character?: string | null,
): SmartMovePlan {
  const horizontal = Math.abs(dx);
  const walking = horizontal >= MIN_HORIZONTAL_PX || (horizontal > 0 && horizontal >= Math.abs(dy));
  const slideMs = clamp(Math.hypot(dx, dy) / 0.75, 340, 1_050);
  return composeWalkPlan(dx, slideMs, cycleTravelPx, {
    walking, minFrameMs: 24, maxFrameMs: 48, cycleFrames: walkCadence(character).frames,
  });
}

/** Keep travel proportional to the gait when approaching another pet. */
export function planPeerApproach(
  dx: number, dy: number,
  cycleTravelPx = CYCLE_TRAVEL_PX,
  character?: string | null,
): SmartMovePlan {
  const { frames: cycleFrames } = walkCadence(character);
  const slideMs = clamp(Math.hypot(dx, dy) / 0.6, 400, 1_400);
  const walkingMs = Math.abs(dx) / (nativeTravelPxPerMs(character) * cycleTravelPx / CYCLE_TRAVEL_PX * 1.25);
  return composeWalkPlan(dx, Math.max(slideMs, walkingMs), cycleTravelPx, { cycleFrames });
}

/**
 * 把一次自主漫步换算成同样形状的计划。
 *
 * 漫步时长锚在图集原生步速上，按距离分配完整步态周期。
 *
 * `speedScale` 是每趟的步频微抖（见 AMBIENT_SPEED_JITTER）：默认每次调用抽一个
 * [1-jitter, 1+jitter] 的比例，需要确定性时（测试/预览）可以显式传入。
 */
export function planAmbientWalk(
  dx: number,
  speedScale: number = 1 + (Math.random() * 2 - 1) * AMBIENT_SPEED_JITTER,
  cycleTravelPx: number = CYCLE_TRAVEL_PX,
  character?: string | null,
): SmartMovePlan {
  const { frames: cycleFrames } = walkCadence(character);
  const distance = Math.abs(dx);
  const speed = nativeTravelPxPerMs(character) * cycleTravelPx / CYCLE_TRAVEL_PX
    * clamp(speedScale, 1 - AMBIENT_SPEED_JITTER, 1 + AMBIENT_SPEED_JITTER);
  return composeWalkPlan(dx, distance / speed, cycleTravelPx, { cycleFrames });
}
