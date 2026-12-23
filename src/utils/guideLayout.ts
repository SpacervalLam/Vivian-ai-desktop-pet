type Point = { x: number; y: number };
export interface GuideFrame {
  character: string;
  hint: string;
  id: string;
  screen: Point & { width: number; height: number; scale: number };
  target: Point & { control: { left: number; top: number; width: number; height: number } | null };
}

const clamp = (v: number, low: number, high: number) => Math.max(low, Math.min(v, high));

// Coordinates from the native worker are physical virtual-desktop pixels.
// The overlay covers exactly one monitor, including its taskbar.
export function guideLayout(frame: GuideFrame, width: number, height: number) {
  const { screen, target } = frame;
  const sx = width / screen.width, sy = height / screen.height;
  const x = (target.x - screen.x) * sx, y = (target.y - screen.y) * sy;
  const control = target.control;
  const box = control && control.width * sx < width * .5 && control.height * sy < height * .35
    && control.width > 0 && control.height > 0
    ? { left: (control.left - screen.x) * sx - 5, top: (control.top - screen.y) * sy - 5,
        width: control.width * sx + 10, height: control.height * sy + 10 }
    : { left: x - 18, top: y - 18, width: 36, height: 36 };
  const above = y > height / 2;
  const tipY = above ? box.top - 4 : box.top + box.height + 4;
  const cardWidth = Math.min(296, width - 24);
  const cardX = clamp(x - cardWidth / 2, 12, width - cardWidth - 12);
  const cardY = tipY + (above ? -42 : 42);
  return { box, x, y, above, tipY, cardX, cardY, cardWidth };
}

// Plan in target-monitor logical units, then issue physical window positions.
// Keep the actual pet window outside both the highlight and the instruction.
export function guideLanding(frame: GuideFrame, pet: { width: number; height: number }) {
  const { screen } = frame;
  const width = screen.width / screen.scale, height = screen.height / screen.scale;
  const { box, x, y, cardX, cardWidth, above } = guideLayout(frame, width, height);
  const left = Math.min(cardX, box.left), right = Math.max(cardX + cardWidth, box.left + box.width);
  const gap = 10;
  let px = x - pet.width / 2, py = y - pet.height / 2;
  if (Math.max(left, width - right) >= pet.width + gap) {
    px = left > width - right ? left - pet.width - gap : right + gap;
  } else {
    // Narrow display: use the side opposite the instruction.
    py = above ? box.top + box.height + gap : box.top - pet.height - gap;
    if (py < 0 || py + pet.height > height) {
      px = x < width / 2 ? box.left + box.width + gap : box.left - pet.width - gap;
      if (px < 0 || px + pet.width > width) return null;
      py = y - pet.height / 2;
    }
  }
  return {
    x: Math.round(screen.x + clamp(px, 0, width - pet.width) * screen.scale),
    y: Math.round(screen.y + clamp(py, 0, height - pet.height) * screen.scale),
  };
}