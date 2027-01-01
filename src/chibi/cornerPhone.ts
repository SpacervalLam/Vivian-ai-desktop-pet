import { petFootprint } from './desktopPhysics';

export const CORNER_PHONE = ['corner-phone-left', 'corner-phone-right'] as const;
export type CornerPhone = typeof CORNER_PHONE[number];
export const CORNER_PHONE_ENTRY = 'corner-phone-in';

export function isCornerPhone(name: string): name is CornerPhone {
  return name === CORNER_PHONE[0] || name === CORNER_PHONE[1];
}

interface Point { x: number; y: number }
interface Size { width: number; height: number }

// Tauri gives both window and monitor geometry in physical pixels. The feet rest
// on the work area (above the taskbar) even when the transparent margin extends past it.
export function cornerPhoneAt(position: Point, size: Size, area: { position: Point; size: Size }): CornerPhone | null {
  const { width, height } = size;
  if (width <= 0 || height <= 0 || area.size.width < width * 2 || area.size.height < height) return null;
  const body = petFootprint(width, height);
  const gap = area.position.y + area.size.height - (position.y + body.top + body.height);
  if (gap < -height * .1 || gap > height * .24) return null;
  const left = position.x - area.position.x;
  const right = area.size.width - left - width;
  const sideGap = Math.min(left, right);
  if (sideGap < -width * .1 || sideGap > width * .32) return null;
  return left < right ? CORNER_PHONE[0] : CORNER_PHONE[1];
}
