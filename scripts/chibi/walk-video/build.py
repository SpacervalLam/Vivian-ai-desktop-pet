#!/usr/bin/env python
"""Rebuild a character's directional walk sheet from a generated video.

The sheet used to be drawn as a handful of authored poses and then stretched onto
the 24fps grid with RIFE. The gait read as a shuffle: a dozen drawings, mush legs
and no ground contact. This script goes the other way round — take a generated
video of the character walking, cut one gait cycle out of it at 24fps, register
every frame onto the idle/turn cell geometry and pack the result into one sheet.

    python scripts/chibi/walk-video/build.py --source output/vivian-walk-video/frames-right
    python scripts/chibi/walk-video/build.py --source output/vivian-walk-video/frames-right --apply

Without --apply it only prints the plan (cycle, window, scale) and writes nothing.
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
from pathlib import Path

import numpy as np
from PIL import Image, ImageFilter

ROOT = Path(__file__).resolve().parents[3]
CELL = 512
COLUMNS = 4
FPS = 24.0
FLOOR_Y = 460.8  # the shared ground line inside a cell, in source pixels
BACKDROP = 232  # every channel at or above this is backdrop


# ---------------------------------------------------------------- video frames

def load(path: Path) -> list[Image.Image]:
    files = sorted(path.glob("*.png")) or sorted(path.glob("*.webp")) or sorted(path.glob("*.jpg"))
    if not files:
        raise SystemExit(f"{path}: no frames")
    return [Image.open(f).convert("RGB") for f in files]


def key(frame: Image.Image) -> Image.Image:
    """White backdrop out, alpha in.

    Flood from the border instead of keying on brightness: the chibi is drawn with
    white lace and white socks, and a global threshold would eat them. Only backdrop
    connected to the edge is removed, so enclosed white survives.
    """
    rgb = np.asarray(frame).astype(np.int16)
    near_white = (rgb.min(axis=2) >= BACKDROP) & ((rgb.max(axis=2) - rgb.min(axis=2)) <= 24)
    filled = np.zeros_like(near_white)
    filled[0, :] = near_white[0, :]
    filled[-1, :] = near_white[-1, :]
    filled[:, 0] = near_white[:, 0]
    filled[:, -1] = near_white[:, -1]
    while True:  # 4-neighbour flood, grown row-wise to keep the loop count sane
        grown = filled.copy()
        grown[1:, :] |= filled[:-1, :]
        grown[:-1, :] |= filled[1:, :]
        grown[:, 1:] |= filled[:, :-1]
        grown[:, :-1] |= filled[:, 1:]
        grown &= near_white
        if np.array_equal(grown, filled):
            break
        filled = grown

    alpha = np.where(filled, 0, 255).astype(np.uint8)
    out = np.dstack([np.asarray(frame).astype(np.uint8), alpha])
    # One pixel of feather keeps the contour from stair-stepping at 512.
    a = Image.fromarray(alpha).filter(ImageFilter.GaussianBlur(0.8))
    out[:, :, 3] = np.asarray(a)
    return Image.fromarray(out, "RGBA")


def measure(image: Image.Image) -> dict:
    alpha = np.asarray(image)[:, :, 3]
    ys, xs = np.nonzero(alpha > 24)
    y0, y1 = int(ys.min()), int(ys.max())
    height = y1 - y0
    band = alpha[y0:y0 + int(height * 0.30)] > 24
    weights = band.sum(axis=0).astype(np.float64)
    head = float((weights * np.arange(band.shape[1])).sum() / max(weights.sum(), 1))
    return {"x0": int(xs.min()), "x1": int(xs.max()), "y0": y0, "y1": y1,
            "height": height, "head": head, "area": int((alpha > 24).sum()),
            "width": int(xs.max() - xs.min())}


def thumbnail(image: Image.Image, m: dict, size: int = 128) -> np.ndarray:
    side = m["height"] * 1.14
    cx = m["head"]
    box = (cx - side / 2, m["y1"] - side * 0.98, cx + side / 2, m["y1"] + side * 0.02)
    return np.asarray(image.crop(tuple(int(v) for v in box)).resize((size, size), Image.LANCZOS),
                      dtype=np.float32) / 255.0


def choose_window(images: list[Image.Image], measures: list[dict], cycle: int) -> tuple[int, float]:
    """The window that closes on itself best, with the least over-rotation."""
    thumbs = [thumbnail(i, m) for i, m in zip(images, measures)]
    areas = np.array([m["area"] for m in measures], dtype=np.float64)
    best, best_score = 0, float("inf")
    for start in range(0, len(images) - 2 * cycle):
        closure = float(np.abs(np.array(thumbs[start:start + cycle])
                               - np.array(thumbs[start + cycle:start + 2 * cycle])).mean())
        rotation = float(areas[start:start + cycle].std() / areas.mean())
        score = closure + 0.8 * rotation
        if score < best_score:
            best, best_score = start, score
        print(f"  start {start:3d}: closure {closure:.4f}  area-drift {rotation:.4f}  score {score:.4f}")
    return best, best_score


def guess_cycle(images: list[Image.Image], measures: list[dict]) -> int:
    """The lag at which the clip repeats itself: one stride, both legs once.

    A stride closes on itself exactly (same leg forward again); a single step only
    closes once the legs are swapped, which leaves a larger residual.
    """
    thumbs = np.array([thumbnail(i, m) for i, m in zip(images, measures)])
    scored = []
    for lag in range(14, 41):
        diff = float(np.abs(thumbs[:-lag] - thumbs[lag:]).mean())
        scored.append((lag, diff))
        print(f"  lag {lag:2d}: {diff:.4f}")
    scored.sort(key=lambda row: row[1])
    print("closest lags:", [(lag, round(d, 4)) for lag, d in scored[:4]])
    return scored[0][0]


# ------------------------------------------------------------------ cell layout

def place(image: Image.Image, m: dict, scale: float, head_x: float, bottom_y: float) -> Image.Image:
    size = (max(1, round(image.width * scale)), max(1, round(image.height * scale)))
    premultiplied = np.asarray(image, dtype=np.float32)
    premultiplied[:, :, :3] *= premultiplied[:, :, 3:4] / 255.0
    small = Image.fromarray(premultiplied.astype(np.uint8), "RGBA").resize(size, Image.LANCZOS)
    cell = Image.new("RGBA", (CELL, CELL), (0, 0, 0, 0))
    left = round(head_x - m["head"] * scale)
    top = round(bottom_y - m["y1"] * scale)
    cell.alpha_composite(small, (left, top))
    return cell


def unpremultiply(cell: Image.Image) -> Image.Image:
    arr = np.asarray(cell, dtype=np.float32).copy()
    alpha = arr[:, :, 3:4]
    scale = np.where(alpha > 0, 255.0 / np.maximum(alpha, 1e-3), 0.0)
    arr[:, :, :3] = np.clip(arr[:, :, :3] * scale, 0, 255)
    sharp = Image.fromarray(arr.astype(np.uint8), "RGBA").filter(
        ImageFilter.UnsharpMask(radius=1.1, percent=55, threshold=2))
    out = np.asarray(sharp).copy()
    out[:, :, 3] = np.asarray(cell)[:, :, 3]
    out[out[:, :, 3] == 0] = 0
    return Image.fromarray(out, "RGBA")


def pack(cells: list[Image.Image]) -> Image.Image:
    rows = (len(cells) + COLUMNS - 1) // COLUMNS
    sheet = Image.new("RGBA", (COLUMNS * CELL, rows * CELL), (0, 0, 0, 0))
    for index, cell in enumerate(cells):
        sheet.paste(cell, ((index % COLUMNS) * CELL, (index // COLUMNS) * CELL))
    return sheet


def durations_for(count: int) -> list[int]:
    """Whole milliseconds that average exactly one 1/24s step."""
    total = round(count * 1000.0 / FPS)
    base, extra = divmod(total, count)
    return [base + 1] * extra + [base] * (count - extra)


def slice_sheet(path: Path, cols: int, rows: int, index: int) -> np.ndarray:
    sheet = Image.open(path).convert("RGBA")
    cw, ch = sheet.width // cols, sheet.height // rows
    return np.asarray(sheet.crop(((index % cols) * cw, (index // cols) * ch,
                                  (index % cols) * cw + cw, (index // cols) * ch + ch)))


def splice_sheet(path: Path, cols: int, rows: int, index: int, cell: Image.Image) -> None:
    sheet = Image.open(path).convert("RGBA")
    sheet.paste(cell, ((index % cols) * CELL, (index // cols) * CELL))
    sheet.save(path, "WEBP", lossless=True, quality=100, method=6)


# --------------------------------------------------------------------- manifest

def write_spec(character: str, frames: int, rows: int, durations: list[int]) -> None:
    path = ROOT / "src/chibi/animations.json"
    vocab = json.loads(path.read_text(encoding="utf-8"))
    entry = next(row for row in vocab["animations"] if row["name"] == "walk")
    override = entry.setdefault("characterOverrides", {}).setdefault(character, {})
    # 24fps resample changes the frame count without changing what the gait does, so
    # this character declares its own grid; the shared entry keeps the other sheets.
    override["cols"] = COLUMNS
    override["rows"] = rows
    override["frames"] = frames
    override["durations"] = durations
    # Every cell is a real 24fps frame, so there is no key-frame subset to record.
    override.pop("keyFrames", None)
    backup = ROOT / "tmp/walk-video-backup/animations.json"
    if not backup.exists():
        backup.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(path, backup)
    path.write_text(json.dumps(vocab, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")


def write_calibration(urls: dict[str, int], scale_value: float = 1, origin: int = 90) -> None:
    for name, field in (("frameAnchors", "anchors"), ("frameScales", "scales")):
        path = ROOT / f"src/chibi/{name}.json"
        table = json.loads(path.read_text(encoding="utf-8"))
        for url, count in urls.items():
            table[url] = [[0, 0] if field == "anchors" else [scale_value, origin]] * count
        backup = ROOT / f"tmp/walk-video-backup/{name}.json"
        if not backup.exists():
            backup.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, backup)
        path.write_text(json.dumps(table, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")


# ------------------------------------------------------------------------- main

def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", required=True, help="directory of 24fps PNG frames")
    parser.add_argument("--character", default="vivian")
    parser.add_argument("--cycle", type=int, default=0, help="frames in one gait cycle, 0 = detect")
    parser.add_argument("--start", type=int, default=-1, help="window start, -1 = choose")
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()

    source = (ROOT / args.source).resolve() if not Path(args.source).is_absolute() else Path(args.source)
    raw = load(source)
    print(f"{len(raw)} frames from {source}")
    keyed = [key(f) for f in raw]
    measures = [measure(i) for i in keyed]
    heights = [m["height"] for m in measures]
    print(f"height {min(heights)}..{max(heights)}  median {int(np.median(heights))}")

    cycle = args.cycle or guess_cycle(keyed, measures)
    start = args.start
    if start < 0:
        print(f"cycle {cycle}f ({cycle * 1000.0 / FPS:.0f}ms); ranking windows:")
        start, score = choose_window(keyed, measures, cycle)
        print(f"window {start}..{start + cycle - 1} (score {score:.4f})")

    window = list(range(start, start + cycle))
    rest = slice_sheet(ROOT / f"public/chibi/motion/{args.character}/{args.character}-turn-right-sheet.webp",
                       4, 2, 7)
    rest_measure = measure(Image.fromarray(rest))
    height, head_x, bottom_y = rest_measure["height"], rest_measure["head"], rest_measure["y1"]
    scale = height / float(np.median([measures[i]["height"] for i in window]))
    print(f"target: height {height} head_x {head_x:.1f} bottom {bottom_y}; scale {scale:.4f}")

    cells = [unpremultiply(place(keyed[i], measures[i], scale, head_x, bottom_y)) for i in window]
    rows = (len(cells) + COLUMNS - 1) // COLUMNS
    sheet = pack(cells)
    durations = durations_for(len(cells))

    out_dir = ROOT / "output/vivian-walk-video"
    sheet.save(out_dir / f"sheet-{args.character}-walk-right.webp", "WEBP", lossless=True,
               quality=100, method=6)
    print(f"sheet {(out_dir / f'sheet-{args.character}-walk-right.webp').stat().st_size / 1048576:.2f} MiB "
          f"{COLUMNS}x{rows} of {len(cells)} frames")
    if not args.apply:
        print("dry run: nothing written to the app")
        return

    right_path = ROOT / f"public/chibi/walk/{args.character}/{args.character}-walk-right-sheet.webp"
    left_path = ROOT / f"public/chibi/walk/{args.character}/{args.character}-walk-left-sheet.webp"
    backup = ROOT / "tmp/walk-video-backup" / args.character
    backup.mkdir(parents=True, exist_ok=True)
    for path in (right_path, left_path,
                 ROOT / f"public/chibi/motion/{args.character}/{args.character}-turn-right-sheet.webp",
                 ROOT / f"public/chibi/motion/{args.character}/{args.character}-turn-left-sheet.webp"):
        if not (backup / path.name).exists():
            shutil.copy2(path, backup / path.name)

    sheet.save(right_path, "WEBP", lossless=True, quality=100, method=6)
    mirrored = [cell.transpose(Image.FLIP_LEFT_RIGHT) for cell in cells]
    pack(mirrored).save(left_path, "WEBP", lossless=True, quality=100, method=6)

    # turn's last cell is the side stance the walk starts from: keep them identical.
    for side, cell in (("right", cells[0]), ("left", mirrored[0])):
        splice_sheet(ROOT / f"public/chibi/motion/{args.character}/{args.character}-turn-{side}-sheet.webp",
                     4, 2, 7, cell)

    write_spec(args.character, len(cells), rows, durations)
    write_calibration({
        f"/chibi/walk/{args.character}/{args.character}-walk-right-sheet.webp": len(cells),
        f"/chibi/walk/{args.character}/{args.character}-walk-left-sheet.webp": len(cells),
    })
    print(f"applied: {len(cells)} frames @ {1000.0 / FPS:.2f}ms, rows {rows}")


if __name__ == "__main__":
    main()
