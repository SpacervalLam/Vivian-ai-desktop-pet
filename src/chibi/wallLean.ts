import { defaultSizeTransform } from './defaultSize';
import { frameStyle, type ChibiAnimationSpec, type ChibiDirection } from './motionRegistry';

export function leanWallPositions(monitor: { position: { x: number }; size: { width: number } }, width: number) {
  return { left: monitor.position.x, right: monitor.position.x + monitor.size.width - width };
}

/** Project the marked contact through the same reflection, scale and registration as the sprite. */
export function leanContactX(spec: ChibiAnimationSpec, character: string, side: ChibiDirection): number | null {
  const point = (spec.wallContact ?? spec.palmContact)?.[side];
  if (!Array.isArray(point)) return null;
  const [x, y] = point;
  if (!(x >= 0 && x <= 512 && y >= 0 && y <= 512)) return null;
  return projectContactX(spec, character, side, spec.frames - 1, x);
}

function projectContactX(spec: ChibiAnimationSpec, character: string, side: ChibiDirection, frame: number, x: number) {
  const style = frameStyle(spec, frame, character, side);
  const scale = Number.parseFloat(style.scale ?? '1');
  const offset = Number.parseFloat(style.translate ?? '0');
  return 50 + (offset + (x * 100 / 512 - 50) * scale) * (defaultSizeTransform(character)?.scale ?? 1);
}

type Bounds = [number, number] | null;
const boundsCache = new WeakMap<HTMLImageElement, Bounds[]>();

function frameBounds(image: HTMLImageElement, spec: ChibiAnimationSpec): Bounds[] {
  const cached = boundsCache.get(image);
  if (cached) return cached;
  const cols = spec.cols ?? 1;
  const width = image.naturalWidth / cols;
  const height = image.naturalHeight / (spec.rows ?? 1);
  if (!width || !height || typeof document === 'undefined') return [];
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  if (!ctx) return [];
  ctx.globalCompositeOperation = 'copy';
  try {
    const bounds = Array.from({ length: spec.frames }, (_, frame): Bounds => {
      ctx.drawImage(image, frame % cols * width, Math.floor(frame / cols) * height,
        width, height, 0, 0, width, height);
      const { data } = ctx.getImageData(0, 0, width, height);
      let left = width, right = 0;
      // Ignore faint compression residue. The right edge lies after the last pixel.
      for (let i = 3; i < data.length; i += 4) {
        if (data[i] < 128) continue;
        const x = (i >> 2) % width;
        left = Math.min(left, x);
        right = Math.max(right, x + 1);
      }
      return right ? [left * 512 / width, right * 512 / width] : null;
    });
    boundsCache.set(image, bounds);
    return bounds;
  } catch {
    // An unreadable sheet can still use the pack's contact marks.
    return [];
  }
}

export function wallLeanOffsets(spec: ChibiAnimationSpec, character: string, side: ChibiDirection,
  target: number, image?: HTMLImageElement): number[] | null {
  const fallback = markedOffsets(spec, character, side, target);
  if (!image || !fallback) return fallback;
  const bounds = frameBounds(image, spec);
  return fallback.map((offset, frame) => {
    const pair = bounds[frame];
    if (!pair) return offset;
    const mirrored = Number.parseFloat(frameStyle(spec, frame, character, side).scale ?? '1') < 0;
    const x = pair[(side === 'left') !== mirrored ? 0 : 1];
    return target - projectContactX(spec, character, side, frame, x);
  });
}

function markedOffsets(spec: ChibiAnimationSpec, character: string, side: ChibiDirection, target: number): number[] | null {
  const final = leanContactX(spec, character, side);
  if (final === null) return null;
  const marks = spec.wallContactFrames;
  const from = marks?.from ?? spec.frames - 1;
  const xs = marks?.[side] ?? (spec.directions === null ? marks?.right ?? marks?.left : undefined);
  if (!Array.isArray(xs) || !Number.isInteger(from) || from < 0 || from >= spec.frames
    || xs.length !== spec.frames - from || !xs.every(x => Number.isFinite(x) && x >= 0 && x <= 512)) {
    return Array.from({length: spec.frames}, (_, frame) =>
      (target - final) * (spec.frames === 1 ? 1 : frame / (spec.frames - 1)));
  }
  const firstOffset = target - projectContactX(spec, character, side, from, xs[0]);
  return Array.from({length: spec.frames}, (_, frame) => frame < from
    ? firstOffset * frame / from
    : target - projectContactX(spec, character, side, frame, xs[frame - from]));
}
