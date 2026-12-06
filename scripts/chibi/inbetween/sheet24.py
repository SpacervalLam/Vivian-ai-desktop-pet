"""Resample sheet-driven motions (walk, lean) onto the 24fps grid.

These two stay sprite sheets on purpose: walking has to stay locked to the travelled
distance, and leaning is a hold-pose driven by the window edge. Their authored
cadence, though, is 70-345ms per drawing, i.e. 3-14fps. This script keeps the total
duration and the pose order untouched, inserts RIFE in-betweens on the 1/24s grid,
writes a new sheet, and extends the per-frame anchor/scale tables so the CSS
calibration keeps interpolating the same way.

    python sheet24.py            # dry run: show the per-sheet plan
    python sheet24.py --apply    # write sheets, specs and calibration
"""

import argparse
import hashlib
import json
import math
import shutil
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))
import build as B  # noqa: E402  (shares spec/calibration/RIFE helpers)

FPS = 24.0
BACKUP = B.ROOT / 'tmp' / 'sheet24-backup'

WALK_CHARACTERS = ('vivian', 'nana', 'chatgpt', 'claude', 'deepseek')
LEAN_TARGETS = (('nana', 'left'), ('nana', 'right'), ('chatgpt', None), ('claude', 'left'), ('claude', 'right'))


def targets():
    rows = [(cid, 'walk', side) for cid in WALK_CHARACTERS for side in ('left', 'right')]
    rows += [(cid, 'lean', side) for cid, side in LEAN_TARGETS]
    return rows


def lerp(first, second, step):
    return [a + (b - a) * step for a, b in zip(first, second)]


def already_24fps(spec):
    """Every drawing interval must fit inside one 1/24s step, tail hold excluded."""

    durations = spec['durations']
    if spec['frames'] != len(durations) or len(durations) < 2:
        return False
    moving = durations if spec['loop'] else durations[:-1]
    return max(moving) <= math.ceil(1000.0 / FPS)


def split(gap, count):
    """Integer milliseconds for ``count`` frames inside ``gap``; the sum equals gap."""

    edges = [round(gap * (index + 1) / count) for index in range(count)]
    return [max(1, edges[0]), *(max(1, edges[index] - edges[index - 1])
                                for index in range(1, count))]


def plan_for(spec):
    """Output frames, their durations and the (source index, weight) of each one.

    Each authored gap is subdivided so that no drawing is held longer than one
    1/24s step: rounding the gap onto a global grid (as the native clips do) is
    enough when the keys are 20-60ms apart, but a 68-90ms authored hold would then
    land on a single grid point and keep playing at 12-15fps.
    """

    keys = spec['frames']
    loop = bool(spec['loop'])
    interval = 1000.0 / FPS
    steps = []
    durations = []
    for index, gap in enumerate(spec['durations']):
        last = index == len(spec['durations']) - 1
        steps.append((index, 0.0))
        # A one-shot keeps its final drawing for whatever the tail gap still owed.
        if last and not loop:
            durations.append(round(gap))
            break
        count = max(1, math.ceil(gap / interval - 1e-9))
        lengths = split(gap, count)
        durations.extend(lengths)
        for step in range(1, count):
            steps.append((index, step / count))
    return steps, durations


def static_cut(cells):
    """Height of the band every authored key draws identically (transparent RGB ignored).

    Claude's walk keeps the whole upper body frozen while only the legs move, and the
    ChatGPT walk freezes the portrait. RIFE still warps those pixels by a fraction of a
    pixel per frame, which reads as head chatter at 24fps, so the band is pasted back
    from the authored drawing.
    """

    import numpy as np

    def visible(image):
        return np.where(image[:, :, 3:4] == 0, 0, image)

    base = visible(cells[0])
    differs = np.zeros(base.shape[0], dtype=bool)
    for cell in cells[1:]:
        differs |= (visible(cell) != base).any(axis=(1, 2))
    rows = np.flatnonzero(differs)
    return int(rows[0]) if rows.size else base.shape[0]


def prune_ghosts(image, reach=8, cut=0, base=None):
    """RIFE leaves faint alpha islands where a limb was warped: drop what drifts away.

    The model only guarantees ``alpha < 8 -> 0``; between 8 and 200 it happily keeps a
    ghost of the swinging arm several pixels off the silhouette, which reads as a grey
    smear on a light desktop. Anything translucent that is not within ``reach`` pixels of
    a solid pixel belongs to no drawing, so it goes.
    """

    import numpy as np
    from PIL import Image

    cell = np.array(image)
    alpha = cell[:, :, 3]
    solid = alpha >= 200
    keep = solid.copy()
    for _ in range(reach):
        grown = keep.copy()
        grown[1:, :] |= keep[:-1, :]
        grown[:-1, :] |= keep[1:, :]
        grown[:, 1:] |= keep[:, :-1]
        grown[:, :-1] |= keep[:, 1:]
        keep = grown
    cell[~keep & (alpha < 200)] = 0
    if cut and base is not None:
        cell[:cut] = base[:cut]
    return Image.fromarray(cell)


def repair_dark(image, first, second, weight, reach=3, min_area=30, dark=70, solid=150):
    """Put back colour where the warp smeared a dark shape into a bright body.

    The alpha and colour passes are independent: a background edge can be dragged over
    an arm and painted with whatever dark pixel the flow field happened to sample, which
    reads as a black blob on skin. Dark strokes that legitimately move are thin and stay
    connected to the drawing's own outlines, so only a compact patch (``min_area`` px)
    that neither drawing has anywhere near it is repaired, and only its colour — the
    silhouette is left alone.
    """

    import numpy as np
    from PIL import Image

    cell = np.array(image)
    lum = cell[:, :, :3].astype(np.int16).sum(axis=2)

    def strokes(drawing):
        return (drawing[:, :, :3].astype(np.int16).sum(axis=2) < dark * 3) & (drawing[:, :, 3] > solid)

    support = strokes(first) | strokes(second)
    grown = support.copy()
    for _ in range(reach):
        grown[1:, :] |= support[:-1, :]
        grown[:-1, :] |= support[1:, :]
        grown[:, 1:] |= support[:, :-1]
        grown[:, :-1] |= support[:, 1:]
        support = grown

    candidate = (lum < dark * 3) & (cell[:, :, 3] > solid) & ~support
    if not candidate.any():
        return image

    height, width = candidate.shape
    seen = np.zeros_like(candidate, dtype=bool)
    mixed = (first[:, :, :3].astype(np.float32) * (1 - weight)
             + second[:, :, :3].astype(np.float32) * weight)
    repaired = 0
    for y0 in range(height):
        for x0 in range(width):
            if not candidate[y0, x0] or seen[y0, x0]:
                continue
            stack = [(y0, x0)]
            seen[y0, x0] = True
            patch = []
            while stack:
                y, x = stack.pop()
                patch.append((y, x))
                for ny, nx in ((y - 1, x), (y + 1, x), (y, x - 1), (y, x + 1)):
                    if 0 <= ny < height and 0 <= nx < width and candidate[ny, nx] and not seen[ny, nx]:
                        seen[ny, nx] = True
                        stack.append((ny, nx))
            if len(patch) < min_area:
                continue
            rows = [item[0] for item in patch]
            cols = [item[1] for item in patch]
            cell[rows, cols, :3] = np.clip(mixed[rows, cols], 0, 255)
            repaired += len(patch)
    if repaired:
        cell[:, :, :3] = np.where(cell[:, :, 3:4] == 0, 0, cell[:, :, :3])
    return Image.fromarray(cell)


def drop_colourless(image, first, second, margin=40, floor=0.06):
    """Trim opacity the model invented without any colour behind it.

    RIFE runs the alpha plane as a second, colour-blind pass. Where it decides a region
    is solid although both drawings are empty there, the colour pass has nothing to
    inherit — the premultiplied input was zero — so the pixel comes out pure black
    (ChatGPT's lean grew one such slab beside the wrist). A frame may well put a limb
    where neither neighbour draws it, but then it also carries colour; only the opaque,
    colourless, above-both-neighbours case is a hallucination.
    """

    import numpy as np
    from PIL import Image

    cell = np.array(image)
    ceiling = np.maximum(first[:, :, 3], second[:, :, 3]).astype(np.int16)
    alpha = cell[:, :, 3].astype(np.int16)
    premultiplied = (cell[:, :, :3].astype(np.float32).mean(axis=2) / 255.0) * (alpha / 255.0)
    invented = (alpha > ceiling + margin) & (premultiplied < floor)
    cell[invented] = 0
    return Image.fromarray(cell)


def confine(image, first, second, reach=4, floor=8):
    """An in-between may only bridge its two drawings, never invent geometry.

    The alpha pass occasionally predicts a solid patch where both neighbours are empty
    — the ChatGPT lean pulled a phantom slab of the window edge out beside the wrist,
    and because there is no colour to inherit it came out black, one frame long. Nothing
    outside the union of the two silhouettes (grown by ``reach`` px for sub-pixel drift)
    belongs to any drawing, so it goes.
    """

    import numpy as np
    from PIL import Image

    cell = np.array(image)
    cover = (first[:, :, 3] > floor) | (second[:, :, 3] > floor)
    for _ in range(reach):
        grown = cover.copy()
        grown[1:, :] |= cover[:-1, :]
        grown[:-1, :] |= cover[1:, :]
        grown[:, 1:] |= cover[:, :-1]
        grown[:, :-1] |= cover[:, 1:]
        cover = grown
    cell[~cover] = 0
    return Image.fromarray(cell)


def resample(character, motion, direction, model, device, dry_run):
    B._PACKAGES.pop(character, None)  # always read the spec as authored on disk
    spec = B.read_spec(character, motion, direction)
    sheet = spec['sheet_path']
    label = f'{character}/{motion}' + (f'-{direction}' if direction else '')
    if not sheet.exists():
        print(f'{label}: sheet missing, skipped')
        return None
    if already_24fps(spec):
        print(f'{label}: already on the {FPS:.0f}fps grid, skipped')
        return None

    cells = B.sheet_cells(spec)
    steps, durations = plan_for(spec)
    total = sum(spec['durations'])
    keys = spec['frames']
    cut = static_cut(cells)
    cols = spec['cols']
    rows = math.ceil(len(steps) / cols)
    print(f'{label}: {keys} keys {total:.0f}ms -> {len(steps)} frames {sum(durations):.0f}ms, '
          f'{cols}x{rows} grid ({cols * cells[0].shape[1]}x{rows * cells[0].shape[0]}), '
          f'static band {cut}px')
    if dry_run:
        return None

    anchors, scales = B.load_calibration(character)
    key = B.fill_sheet(spec, character, direction or 'left')
    anchor_src = anchors.get(key) or []
    scale_src = scales.get(key) or []
    contact = spec.get('wallContactFrames')

    from PIL import Image

    BACKUP.mkdir(parents=True, exist_ok=True)
    keep = BACKUP / character
    keep.mkdir(exist_ok=True)
    if not (keep / sheet.name).exists():
        shutil.copy2(sheet, keep / sheet.name)

    frames = []
    for source, weight in steps:
        if weight == 0.0:
            frames.append(Image.fromarray(cells[source]))
            continue
        blended = Image.fromarray(B.interpolate(model, device, cells[source],
                                                cells[(source + 1) % keys], weight))
        frames.append(confine(repair_dark(drop_colourless(prune_ghosts(blended, cut=cut, base=cells[0]),
                                                         cells[source], cells[(source + 1) % keys]),
                                          cells[source], cells[(source + 1) % keys], weight),
                              cells[source], cells[(source + 1) % keys]))

    width, height = frames[0].size
    sheet_image = Image.new('RGBA', (cols * width, rows * height), (0, 0, 0, 0))
    for index, image in enumerate(frames):
        sheet_image.paste(image, ((index % cols) * width, (index // cols) * height))
    sheet_image.save(sheet, 'WEBP', lossless=True, quality=100, method=6)
    print(f'   sheet written {sheet.stat().st_size / 1048576:.2f} MiB')

    digest = hashlib.sha256(sheet.read_bytes()).hexdigest()
    assets = B.PACKS_DIR / character / 'assets'
    packaged = sheet.relative_to(assets).as_posix() if sheet.is_relative_to(assets) else None
    rebuilt_contact = None
    if contact and 'from' in contact:
        first = contact['from']
        rebuilt = {'from': next(index for index, (source, _) in enumerate(steps) if source >= first)}

        def series_of(side):
            values = list(contact[side])
            picked = []
            for source, weight in steps:
                if source < first:
                    continue
                here = values[min(source, len(values) - 1)]
                later = values[min(source + 1, len(values) - 1)]
                picked.append(round(here + (later - here) * weight, 3))
            return picked

        for side in contact:
            if side != 'from':
                rebuilt[side] = series_of(side)
        rebuilt_contact = rebuilt

    return {
        'character': character, 'motion': motion, 'direction': direction,
        'pack': B.package(character) is not None,
        'frames': len(steps), 'rows': rows, 'durations': durations,
        'contact': rebuilt_contact, 'key': key,
        'keyFrames': [index for index, (_, weight) in enumerate(steps) if weight == 0.0],
        'digest': (packaged, digest) if packaged else None,
        'anchors': [lerp(anchor_src[source], anchor_src[(source + 1) % keys], weight)
                    for source, weight in steps] if anchor_src else None,
        'scales': [lerp(scale_src[source], scale_src[(source + 1) % keys], weight)
                   for source, weight in steps] if scale_src else None,
    }


def merge_group(records, label):
    """One spec serves every direction of a sheet family, so the numbers must agree."""

    frames = {record['frames'] for record in records}
    rows = {record['rows'] for record in records}
    durations = {tuple(record['durations']) for record in records}
    if len(frames) != 1 or len(rows) != 1 or len(durations) != 1:
        raise SystemExit(f'{label}: directions disagree on the 24fps plan: {frames} {rows}')
    return records[0]


def apply_specs(records):
    groups = {}
    for record in records:
        groups.setdefault((record['character'], record['motion'], record['pack']), []).append(record)

    for (character, motion, pack), bundle in sorted(groups.items()):
        merged = merge_group(bundle, f'{character}/{motion}')
        if pack:
            path = B.PACKS_DIR / character / 'character.json'
            manifest = json.loads(path.read_text(encoding='utf-8'))
            entry = manifest['animations'][motion]
            entry['frames'] = merged['frames']
            entry['rows'] = merged['rows']
            entry['durations'] = merged['durations']
            entry['keyFrames'] = merged['keyFrames']
            if merged['contact']:
                entry['wallContactFrames'] = merged['contact']
            for record in bundle:
                if record['anchors']:
                    manifest['anchors'][record['key']] = record['anchors']
                if record['scales']:
                    manifest['scales'][record['key']] = record['scales']
                if record['digest']:
                    path_in_zip, digest = record['digest']
                    name = path_in_zip.rsplit('/', 1)[-1]
                    # 清单里同一个文件登记了两套键（zip 内路径与素材根路径），都要跟着换。
                    keys = [key for key in manifest.setdefault('files', {})
                            if key.rsplit('/', 1)[-1] == name]
                    for key in keys or [path_in_zip]:
                        manifest['files'][key] = digest
            if not (BACKUP / f'{character}-character.json').exists():
                shutil.copy2(path, BACKUP / f'{character}-character.json')
            path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + '\n',
                            encoding='utf-8', newline='\n')
            print(f'{character}: manifest updated ({motion} {merged["frames"]} frames)')
            continue

        path = B.ROOT / 'src/chibi/animations.json'
        vocabulary = json.loads(path.read_text(encoding='utf-8'))
        entry = next(row for row in vocabulary['animations'] if row['name'] == motion)
        override = (entry.get('characterOverrides') or {}).get(character)
        target = override if override is not None else entry
        target['frames'] = merged['frames']
        target['rows'] = merged['rows']
        target['durations'] = merged['durations']
        target['keyFrames'] = merged['keyFrames']
        if merged['contact']:
            target['wallContactFrames'] = merged['contact']
        if not (BACKUP / 'animations.json').exists():
            shutil.copy2(path, BACKUP / 'animations.json')
        path.write_text(json.dumps(vocabulary, ensure_ascii=False, indent=2) + '\n',
                        encoding='utf-8', newline='\n')
        print(f'{character}: animations.json updated ({motion} {merged["frames"]} frames)')

    for table_name in ('frameAnchors.json', 'frameScales.json'):
        path = B.ROOT / 'src/chibi' / table_name
        table = json.loads(path.read_text(encoding='utf-8'))
        field = 'anchors' if table_name == 'frameAnchors.json' else 'scales'
        changed = 0
        for record in records:
            if record['pack'] or not record[field]:
                continue
            table[record['key']] = record[field]
            changed += 1
        if not changed:
            continue
        shutil.copy2(path, BACKUP / table_name)
        path.write_text(json.dumps(table, ensure_ascii=False, indent=2) + '\n',
                        encoding='utf-8', newline='\n')
        print(f'{table_name}: {changed} sheets recalculated')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--apply', action='store_true')
    parser.add_argument('--only', default=None, help='limit to one character/motion, e.g. nana/lean')
    args = parser.parse_args()

    rows = targets()
    if args.only:
        rows = [row for row in rows if f'{row[0]}/{row[1]}' == args.only]

    model = device = None
    if args.apply:
        model, device = B.load_model()

    records = []
    for character, motion, direction in rows:
        record = resample(character, motion, direction, model, device, not args.apply)
        if record:
            records.append(record)

    if not args.apply:
        print('\ndry run: add --apply to write sheets, specs and calibration')
        return
    apply_specs(records)
    print(f'\n{len(records)} sheets rewritten, backups in {BACKUP.relative_to(B.ROOT)}')


if __name__ == '__main__':
    main()
