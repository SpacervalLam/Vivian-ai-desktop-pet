import { characterVisuals } from '../characterPackages';
import type { ChibiDirection } from './motionRegistry';
import patches from './blinkPatches.json';

export interface PoseBlinkSpec {
  readonly x: number;
  readonly y: number;
  readonly row: number;
  readonly rows: number;
  readonly offsetY?: readonly number[];
}

/** Each row in a character's blink strip holds five registered, transparent eye-region redraws. */
export const POSE_BLINK_PATCH_WIDTH = 168;
export const POSE_BLINK_PATCH_HEIGHT = 112;
export const POSE_BLINK_PATCH_FRAMES = 5;

const POSE_BLINK_SPECS: Readonly<Record<string, PoseBlinkSpec>> = patches;

export function poseBlinkSpec(
  character: string,
  motion: string,
  direction?: ChibiDirection,
): PoseBlinkSpec | null {
  const packaged = characterVisuals(character).blinkPatches;
  if (packaged) {
    const hit = (direction ? packaged[`${motion}:${direction}`] : undefined) ?? packaged[motion];
    if (hit) return hit;
  }
  return (direction ? POSE_BLINK_SPECS[`${character}:${motion}:${direction}`] : null)
    ?? POSE_BLINK_SPECS[`${character}:${motion}`] ?? null;
}

export function poseBlinkArtwork(character: string): string {
  return `/chibi/${character}-blink-eyes.webp`;
}

export const POSE_BLINK_DURATION_MS = 320;
export const POSE_BLINK_DOUBLE_GAP_MS = 165;
export const POSE_BLINK_DOUBLE_CHANCE = 0.16;

export function nextPoseBlinkDelayMs(random: () => number = Math.random): number {
  return Math.round(2600 + random() * 2600);
}
