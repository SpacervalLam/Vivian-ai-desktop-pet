export interface ScreenRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface CaretSample {
  area: ScreenRect;
  workArea: ScreenRect;
  pet: ScreenRect;
  composition?: boolean;
}

export function protectCaret(area: ScreenRect, composition = false): ScreenRect {
  const horizontal = Math.max(72, Math.min(144, area.height * 3));
  const vertical = Math.max(16, Math.min(36, area.height));
  // The uncommitted text can be in the editor just above the candidate window.
  const above = composition ? Math.max(64, vertical) : vertical;
  return {
    left: area.left - horizontal, top: area.top - above,
    width: area.width + horizontal * 2, height: area.height + above + vertical,
  };
}

// Keep the landing footprint in sync with the native screenshot candidate filter.
export function petObstructs(pet: ScreenRect, area: ScreenRect): boolean {
  const inset = Math.floor(pet.width / 4);
  const left = pet.left + inset;
  return left < area.left + area.width && left + Math.max(1, pet.width - inset * 2) > area.left &&
    pet.top < area.top + area.height && pet.top + pet.height > area.top;
}

export function caretDestination({ pet, area, workArea }: CaretSample): { x: number; y: number } | null {
  const inset = Math.floor(pet.width / 4);
  const gap = 32;
  const clampX = (x: number) => Math.max(workArea.left, Math.min(x, workArea.left + workArea.width - pet.width));
  const clampY = (y: number) => Math.max(workArea.top, Math.min(y, workArea.top + workArea.height - pet.height));
  const candidates = [
    { x: clampX(area.left - gap - (pet.width - inset)), y: clampY(pet.top) },
    { x: clampX(area.left + area.width + gap - inset), y: clampY(pet.top) },
    { x: clampX(pet.left), y: clampY(area.top - gap - pet.height) },
    { x: clampX(pet.left), y: clampY(area.top + area.height + gap) },
  ];
  let best: { x: number; y: number } | null = null;
  let bestDistance = Infinity;
  for (const target of candidates) {
    if (petObstructs({ ...pet, left: target.x, top: target.y }, area)) continue;
    const distance = (target.x - pet.left) ** 2 + (target.y - pet.top) ** 2;
    if (distance < bestDistance) {
      best = target;
      bestDistance = distance;
    }
  }
  return best;
}
