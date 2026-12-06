import { characterAnimation, characterPresentation } from '../characterPackages';
/**
 * 底边贴边姿态（`edge-bottom`）的按角色裁切位置。
 *
 * 动作有接触线时，窗口按保持帧的裁切位置落位，精灵沿用待机变换。
 * 旧配置以舞台中线为屏幕下沿，由角色包的 presentation.bottomDock
 * 或内置校准表平移精灵。
 */

import config from './bottomDock.json';
import { defaultSizeStyle, defaultSizeTransform, DEFAULT_SIZE_ORIGIN_PERCENT } from './defaultSize';

export const BOTTOM_DOCK_ORIGIN_PERCENT = DEFAULT_SIZE_ORIGIN_PERCENT;

interface DockSizeTransform {
  scale: number;
  /** CSS `translate` 的 Y 百分比；1% = 5.12 个格内像素。 */
  translateY: number;
}

const TABLE = config.characters as Record<string, DockSizeTransform>;

/** Project the authored cut line through the same transform used for idle. */
export function bottomDockContactPercent(character: string): number | undefined {
  const contactY = characterAnimation(character, 'edge-bottom')?.bottomContactY;
  if (contactY === undefined || !Number.isFinite(contactY) || contactY <= 0 || contactY >= 512) return undefined;
  const base = defaultSizeTransform(character);
  const origin = BOTTOM_DOCK_ORIGIN_PERCENT;
  return origin + (base?.translateY ?? 0) + (contactY / 512 * 100 - origin) * (base?.scale ?? 1);
}

/**
 * 裁切线在格子高度的 50%。将原贴边变换逆算到默认比例下的同一行，
 * 再平移这一行到裁切线，保留角色包已有的接触位置。
 */
export function bottomDockStyle(character: string): { scale: string; translate: string } {
  if (bottomDockContactPercent(character) !== undefined) return defaultSizeStyle(character);
  const dock = characterPresentation(character, 'bottomDock') ?? TABLE[character];
  const base = defaultSizeTransform(character);
  const cropFromOrigin = 50 - BOTTOM_DOCK_ORIGIN_PERCENT;
  const dockOffset = dock && dock.scale > 0
    ? cropFromOrigin - (cropFromOrigin - dock.translateY) / dock.scale
    : 0;
  const translateY = (base?.translateY ?? 0) + dockOffset;
  return {
    scale: String(base?.scale ?? 1),
    translate: `0% ${+translateY.toFixed(6)}%`,
  };
}
