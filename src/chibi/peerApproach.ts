import type { PetRect } from './ambientLane';
import { petFootprint } from './desktopPhysics';

export interface PeerWorkArea {
  x: number;
  y: number;
  width: number;
  height: number;
  scale: number;
}

/** Place the moving pet beside the listener's visible body, with both feet aligned. */
export function peerApproachPosition(source: PetRect, target: PetRect, peers: readonly PetRect[], area: PeerWorkArea) {
  const own = petFootprint(source.width, source.height);
  const other = petFootprint(target.width, target.height);
  const gap = 12 * area.scale;
  const minX = area.x;
  const maxX = area.x + area.width - source.width;
  const minY = area.y;
  // 脚底之上还有一段透明留白：物理模式把它留在工作区外，整窗夹位会把整只桌宠抬高。
  const maxY = area.y + area.height - own.top - own.height;
  if (minX > maxX || minY > maxY) return null;

  const targetLeft = target.x + other.left;
  const baseline = target.y + other.top + other.height;
  const y = Math.round(Math.max(minY, Math.min(maxY, baseline - own.top - own.height)));
  const left = Math.floor(targetLeft - gap - own.width - own.left);
  const right = Math.ceil(targetLeft + other.width + gap - own.left);
  const choices = [left, right]
    .filter(x => x >= minX && x <= maxX)
    .filter(x => peers.every(peer => {
      if (peer.id === source.id || peer.id === target.id) return true;
      const body = petFootprint(peer.width, peer.height);
      const peerX = peer.x + body.left;
      const peerY = peer.y + body.top;
      return x + own.left + own.width <= peerX || peerX + body.width <= x + own.left
        || y + own.top + own.height <= peerY || peerY + body.height <= y + own.top;
    }))
    .sort((a, b) => Math.abs(a - source.x) - Math.abs(b - source.x));
  return choices.length ? { x: choices[0], y } : null;
}

/** 一只桌宠可见身体在物理屏幕上的矩形（整窗矩形含透明留白，不能直接用来判断相遇）。 */
export function touchesBottom(pet: PetRect, peer: PetRect): boolean {
  const a = visibleBody(pet), b = visibleBody(peer);
  const horizontalDepth = Math.min(a.right - b.left, b.right - a.left);
  return a.top < b.top && a.bottom >= b.top && a.bottom - b.top < horizontalDepth;
}

function visibleBody(pet: PetRect) {
  const footprint = petFootprint(pet.width, pet.height);
  return {
    left: pet.x + footprint.left,
    top: pet.y + footprint.top,
    right: pet.x + footprint.left + footprint.width,
    bottom: pet.y + footprint.top + footprint.height,
  };
}

/** 竖直方向重叠超过较矮一方的一半，才算站在同一层；窗台上和地上不算遇见。 */
function sameBand(a: ReturnType<typeof visibleBody>, b: ReturnType<typeof visibleBody>) {
  const overlap = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
  return overlap >= Math.min(a.bottom - a.top, b.bottom - b.top) * 0.5;
}

/**
 * 巡游时"身边有室友可以打个招呼"的判断。
 *
 * 返回水平间隙最小的那位室友；`reachPx` 内即视为走到了彼此身边。
 * 只做几何判断，是否真的开口由后端按冷却与心情决定。
 */
export function greetablePeer(
  pet: PetRect,
  peers: readonly PetRect[],
  reachPx: number,
): PetRect | null {
  const own = visibleBody(pet);
  let best: { peer: PetRect; gap: number } | null = null;
  for (const peer of peers) {
    if (peer.id === pet.id) continue;
    const body = visibleBody(peer);
    if (!sameBand(own, body)) continue;
    const gap = own.left >= body.right
      ? own.left - body.right
      : body.left >= own.right ? body.left - own.right : 0;
    if (gap > reachPx) continue;
    if (!best || gap < best.gap || (gap === best.gap && peer.id < best.peer.id)) {
      best = { peer, gap };
    }
  }
  return best?.peer ?? null;
}

/**
 * 走完一趟后确认"是不是已经和谁撞上了"。
 *
 * 巡游路线本身会绕开同伴，但两只桌宠同时在动时仍可能挤到一起；
 * `slackPx` 允许一点点身体穿插，避免边缘擦过也被当成撞击。
 */
export function touchingPeer(
  pet: PetRect,
  peers: readonly PetRect[],
  slackPx: number,
): PetRect | null {
  const own = visibleBody(pet);
  let best: { peer: PetRect; depth: number } | null = null;
  for (const peer of peers) {
    if (peer.id === pet.id) continue;
    const body = visibleBody(peer);
    const depth = Math.min(own.right, body.right) - Math.max(own.left, body.left);
    const overlapY = Math.min(own.bottom, body.bottom) - Math.max(own.top, body.top);
    if (depth <= slackPx || overlapY <= slackPx) continue;
    if (!best || depth > best.depth || (depth === best.depth && peer.id < best.peer.id)) {
      best = { peer, depth };
    }
  }
  return best?.peer ?? null;
}
