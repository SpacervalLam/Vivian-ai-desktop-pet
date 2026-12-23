interface Rect { x: number; y: number; width: number; height: number }

/** All inputs use one coordinate system, including monitors with negative origins. */
export function placeBubble(pet: Rect, monitor: Rect, width: number, height: number, occupied: readonly Rect[] = []) {
  const primary = pet.y - monitor.y >= height + 4 ? 'top' : 'bottom';
  const anchor = pet.x + pet.width / 2;
  const clamp = (v: number, origin: number, room: number) =>
    Math.round(Math.max(origin + 4, Math.min(v, origin + room - 4)));
  const center = clamp(anchor - width / 2, monitor.x, monitor.width - width);
  const xs = new Set([center]);
  for (const r of occupied) {
    xs.add(clamp(Math.floor(r.x - width - 8), monitor.x, monitor.width - width));
    xs.add(clamp(Math.ceil(r.x + r.width + 8), monitor.x, monitor.width - width));
  }

  let best = { x: center, y: 0, position: primary as 'top' | 'bottom', anchorX: anchor - center };
  let minArea = Infinity;
  let minCost = Infinity;
  for (const position of [primary, primary === 'top' ? 'bottom' : 'top'] as const) {
    const idealY = position === 'top' ? pet.y - height : pet.y + pet.height;
    const ys = new Set([idealY]);
    for (const r of occupied) {
      const edge = position === 'top' ? Math.floor(r.y - height - 8) : Math.ceil(r.y + r.height + 8);
      if (position === 'top' ? edge < idealY : edge > idealY) ys.add(edge);
    }
    for (const rawY of ys) {
      const y = clamp(rawY, monitor.y, monitor.height - height);
      for (const x of xs) {
        const overlap = (r: Rect) =>
          Math.max(0, Math.min(x + width, r.x + r.width) - Math.max(x, r.x)) *
          Math.max(0, Math.min(y + height, r.y + r.height) - Math.max(y, r.y));
        const area = occupied.reduce((sum, r) => sum + overlap(r), overlap(pet));
        const cost = Math.abs(x - center) + Math.abs(y - idealY) + (position === primary ? 0 : 48);
        if (area < minArea || (area === minArea && cost < minCost)) {
          best = { x, y, position, anchorX: anchor - x };
          minArea = area;
          minCost = cost;
        }
      }
    }
  }
  return best;
}

/** Keep each bubble in its row while aiming its tail at the pet's window center. */
export function placeBubbleContent(anchorX: number, width: number, availableWidth: number) {
  const inset = Math.min(20, width / 2);
  const left = Math.max(0, Math.min(anchorX - width / 2, availableWidth - width));
  return { left, tailX: Math.max(inset, Math.min(anchorX - left, width - inset)) };
}
