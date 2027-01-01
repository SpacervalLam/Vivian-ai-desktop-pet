/** Pixel-space registration for raw RGBA character frames. Coordinates are inclusive. */
function extent(rgba, width, height, threshold, start = 0) {
  if (!Number.isInteger(width) || !Number.isInteger(height) || width < 1 || height < 1 ||
      rgba.length < width * height * 4) throw new RangeError('Invalid RGBA frame dimensions');
  let x0 = width, x1 = -1, y0 = height, y1 = -1;
  for (let y = start; y < height; y++) {
    for (let x = 0; x < width; x++) {
      if (rgba[4 * (y * width + x) + 3] < threshold) continue;
      x0 = Math.min(x0, x);
      x1 = Math.max(x1, x);
      y0 = Math.min(y0, y);
      y1 = y;
    }
  }
  return x1 < 0 ? null : { x0, x1, y0, y1, width: x1 - x0 + 1, height: y1 - y0 + 1 };
}

export function bounds(rgba, width, height) {
  const box = extent(rgba, width, height, 200) ?? extent(rgba, width, height, 1);
  if (!box) throw new RangeError('Empty character frame');
  return box;
}

// Use the central rows of the head silhouette; accessories above and arms
// alongside the body must not shift the registration point.
export function faceBounds(rgba, width, height, box = bounds(rgba, width, height)) {
  const top = box.y0 + Math.floor(box.height * 0.22);
  const bottom = box.y0 + Math.ceil(box.height * 0.55);
  return extent(rgba, width, bottom, 200, top) ?? box;
}

export function headCenter(rgba, width, height, face = faceBounds(rgba, width, height)) {
  const centers = [];
  for (let row = face.y0; row <= face.y1; row++) {
    const span = extent(rgba, width, row + 1, 200, row);
    if (span) centers.push((span.x0 + span.x1) / 2);
  }
  centers.sort((a,b) => a - b);
  return centers.length ? centers[Math.floor(centers.length / 2)] : (face.x0 + face.x1) / 2;
}

// Keep translucent edge pixels connected to opaque artwork, including diagonals.
export function cleanMatte(rgba, width, height) {
  bounds(rgba, width, height);
  const count = width * height;
  const seen = new Uint8Array(count);
  const queue = new Uint32Array(count);
  let end = 0;
  for (let i = 0; i < count; i++) {
    if (rgba[4*i+3] >= 200) { seen[i] = 1; queue[end++] = i; }
  }
  if (!end) return rgba;
  for (let pos = 0; pos < end; pos++) {
    const x = queue[pos] % width, y = Math.floor(queue[pos] / width);
    for (let yy = Math.max(0,y-1); yy <= Math.min(height-1,y+1); yy++) {
      for (let xx = Math.max(0,x-1); xx <= Math.min(width-1,x+1); xx++) {
        const i = yy * width + xx;
        if (seen[i] || !rgba[4*i+3]) continue;
        seen[i] = 1;
        queue[end++] = i;
      }
    }
  }
  for (let i = 0; i < count; i++) if (!seen[i]) rgba.fill(0, 4*i, 4*i+4);
  return rgba;
}
