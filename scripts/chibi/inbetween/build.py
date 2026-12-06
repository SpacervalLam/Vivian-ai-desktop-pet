"""Raise the playback rate of chibi motions by synthesising in-between frames.

The sprite sheets only carry the artist's key poses, so native playback steps
5-18 times per second. This tool infers the missing drawings with a flow-based
frame interpolator and writes the result next to the sheet as
``<character>-<motion>-animated.webp``, which the renderer plays natively.

Alpha needs its own pass: the model only accepts three colour planes, so colour
is interpolated premultiplied (otherwise transparent pixels bleed their leftover
RGB into the silhouette) and alpha is interpolated as a separate grey image.
"""
import argparse
import hashlib
import json
import math
import sys
import types
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
MODEL_DIR = Path(__file__).resolve().parent / '.model'
MODEL_URL = 'https://huggingface.co/hzwer/RIFE/resolve/main/RIFEv4.26_0921.zip'
MODEL_ZIP_SHA256 = '1fa9b9cda3d9b8c3e301359e2595960902f97bf926c08598b0e9957a3f3f760e'
MODEL_WEIGHTS_SHA256 = '45c7f74156704769dc9f85cfcaf8552e1e926f9399dcfa3a553dee88fac6f53f'
ARCHIVE_ROOT = 'RIFEv4.26_0921'
DEVICE_NAMES = ('cuda', 'cpu')

# Master sheets are drawn on a 512 cell; the shipped cell matches the release
# grid used for the sheets themselves, so both surfaces render at the same size.
MASTER_CELL = 512
RELEASE_CELL = 320
TARGET_FPS = 24.0

PACKS_DIR = ROOT / 'character-packs'
_PACKAGES: dict[str, dict | None] = {}


def package(character: str) -> dict | None:
    """The imported package's manifest, or ``None`` for a built-in character."""

    if character not in _PACKAGES:
        path = PACKS_DIR / character / 'character.json'
        _PACKAGES[character] = (json.loads(path.read_text(encoding='utf-8'))
                                if path.exists() else None)
    return _PACKAGES[character]


def asset_root(character: str) -> Path:
    """Where that character's ``/chibi/...`` paths actually live on disk."""

    return PACKS_DIR / character / 'assets' if package(character) else ROOT / 'public'


_DIRTY_PACKAGES: dict[str, int] = {}


def register_package_output(character: str, path: Path) -> None:
    """Record a built clip in the package manifest.

    The runtime only resolves ``/chibi/...`` for an imported character through the
    paths listed in that package's ``files`` map, so a clip that is not registered
    there is invisible however correct its bytes are. Registering it also keeps the
    declared digest honest for the packaging checks.
    """

    manifest = package(character)
    if manifest is None:
        return
    key = 'assets/' + path.relative_to(asset_root(character)).as_posix()
    digest = sha256(path)
    if manifest['files'].get(key) == digest:
        return
    manifest['files'][key] = digest
    manifest['files'] = dict(sorted(manifest['files'].items()))
    _DIRTY_PACKAGES[character] = _DIRTY_PACKAGES.get(character, 0) + 1


def flush_packages() -> None:
    """Write back the package manifests whose ``files`` map gained new clips."""

    for character in sorted(_DIRTY_PACKAGES):
        path = PACKS_DIR / character / 'character.json'
        path.write_text(json.dumps(package(character), indent=2, ensure_ascii=False) + '\n',
                        encoding='utf-8', newline='\n')
        print(f'{character}: {_DIRTY_PACKAGES[character]} clip(s) registered in '
              f'{path.relative_to(ROOT)}')
    _DIRTY_PACKAGES.clear()


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b''):
            digest.update(chunk)
    return digest.hexdigest()


def bootstrap(force: bool = False) -> None:
    """Fetch the model code and weights once, verifying both."""

    archive = MODEL_DIR / 'rife.zip'
    weights = MODEL_DIR / 'flownet.pkl'
    code = MODEL_DIR / 'IFNet_HDv3.py'
    if not force and weights.exists() and code.exists():
        if sha256(weights) != MODEL_WEIGHTS_SHA256:
            raise SystemExit(f'weights checksum mismatch: {weights}')
        return
    MODEL_DIR.mkdir(parents=True, exist_ok=True)
    if force or not archive.exists() or sha256(archive) != MODEL_ZIP_SHA256:
        print(f'downloading {MODEL_URL}', flush=True)
        with urllib.request.urlopen(MODEL_URL) as response, archive.open('wb') as target:
            while chunk := response.read(1 << 20):
                target.write(chunk)
        if sha256(archive) != MODEL_ZIP_SHA256:
            archive.unlink(missing_ok=True)
            raise SystemExit('downloaded model archive failed its checksum')
    from zipfile import ZipFile
    with ZipFile(archive) as bundle:
        for name in ('IFNet_HDv3.py', 'flownet.pkl'):
            data = bundle.read(f'{ARCHIVE_ROOT}/{name}')
            (MODEL_DIR / name).write_bytes(data)
    if sha256(weights) != MODEL_WEIGHTS_SHA256:
        raise SystemExit(f'extracted weights checksum mismatch: {weights}')


def install_warp() -> None:
    """Register the backward-warp helper the model code imports."""

    import torch

    module = types.ModuleType('model.warplayer')
    grids: dict[tuple, 'torch.Tensor'] = {}

    def warp(image: 'torch.Tensor', flow: 'torch.Tensor') -> 'torch.Tensor':
        key = (str(flow.device), tuple(flow.shape))
        if key not in grids:
            horizontal = torch.linspace(-1.0, 1.0, flow.shape[3], device=flow.device).view(
                1, 1, 1, flow.shape[3]).expand(flow.shape[0], -1, flow.shape[2], -1)
            vertical = torch.linspace(-1.0, 1.0, flow.shape[2], device=flow.device).view(
                1, 1, flow.shape[2], 1).expand(flow.shape[0], -1, -1, flow.shape[3])
            grids[key] = torch.cat([horizontal, vertical], 1)
        flow = torch.cat([flow[:, 0:1] / ((image.shape[3] - 1.0) / 2.0),
                          flow[:, 1:2] / ((image.shape[2] - 1.0) / 2.0)], 1)
        grid = (grids[key] + flow).permute(0, 2, 3, 1)
        return torch.nn.functional.grid_sample(image, grid, mode='bilinear',
                                               padding_mode='border', align_corners=True)

    module.warp = warp
    package = types.ModuleType('model')
    package.warplayer = module
    sys.modules['model'] = package
    sys.modules['model.warplayer'] = module


def load_model():
    try:
        import torch
    except ModuleNotFoundError:
        raise SystemExit('torch is required: python -m venv .venv && '
                         '.venv/bin/pip install torch pillow numpy') from None
    bootstrap()
    install_warp()
    sys.path.insert(0, str(MODEL_DIR))
    from IFNet_HDv3 import IFNet

    device = torch.device(next(name for name in DEVICE_NAMES
                               if name != 'cuda' or torch.cuda.is_available()))
    model = IFNet().to(device).eval()
    state = torch.load(MODEL_DIR / 'flownet.pkl', map_location=device, weights_only=True)
    known = model.state_dict()
    state = {k.replace('module.', ''): v for k, v in state.items()
             if k.replace('module.', '') in known}
    model.load_state_dict(state)
    return model, device


def read_spec(character: str, motion: str, direction: str | None = None) -> dict:
    """Describe one motion, whether it lives in the built-in set or in a package.

    Built-in characters read the shared vocabulary in ``src/chibi/animations.json``
    and keep their sheets under ``public``. An imported character package declares
    its own animations and anchors inside ``character-packs/<id>/character.json``
    and keeps every sheet next to that file, so the asset root follows the owner.
    """

    manifest = package(character)
    if manifest is None:
        vocabulary = json.loads((ROOT / 'src/chibi/animations.json').read_text(encoding='utf-8'))
        entry = next((row for row in vocabulary['animations'] if row['name'] == motion), None)
        if entry is None:
            raise SystemExit(f'unknown motion "{motion}"')
        spec = {**entry, **(entry.get('characterOverrides') or {}).get(character, {})}
    else:
        entry = manifest['animations'].get(motion)
        if entry is None:
            raise SystemExit(f'{character}: unknown motion "{motion}"')
        spec = dict(entry)
    spec['directionLabel'] = direction
    facing = direction or 'left'
    template = (spec['sheet'].replace('{character}', character)
                .replace('{direction}', facing))
    spec['runtime_dir'] = template.rsplit('/', 1)[0]
    spec['sheet_path'] = asset_root(character) / template.lstrip('/')
    suffix = f'-{direction}' if direction else ''
    # Named after the motion, not the sheet: a package may declare two motions that
    # share one sheet with different timings (chatgpt `think` and `thinking`), and
    # each needs its own clip.
    spec['output_path'] = spec['sheet_path'].with_name(
        f'{character}-{motion}{suffix}-animated.webp')
    spec['durations'] = [float(value) for value in spec['durations']]
    return spec


def load_calibration(character: str | None = None) -> tuple[dict, dict]:
    """Per-frame anchor and scale tables the sheet renderer applies in CSS."""

    manifest = package(character) if character else None
    if manifest is not None:
        return manifest.get('anchors') or {}, manifest.get('scales') or {}
    anchors = json.loads((ROOT / 'src/chibi/frameAnchors.json').read_text(encoding='utf-8'))
    scales = json.loads((ROOT / 'src/chibi/frameScales.json').read_text(encoding='utf-8'))
    return anchors, scales


def frame_transform(anchors: dict, scales: dict, key: str, index: int,
                    cell: int) -> tuple[float, float, float, float]:
    """One frame's CSS calibration as (scale, originY%, offsetX px, offsetY px)."""

    anchor = (anchors.get(key) or [])
    calibration = (scales.get(key) or [])
    ax, ay = (anchor[index] if index < len(anchor) else (0.0, 0.0))
    factor, origin = (calibration[index] if index < len(calibration) else (1.0, 90.0))
    return (float(factor), float(origin),
            cell * float(ax) / 100.0, cell * float(ay) / 100.0)


def bake_cell(cell, transform, pad: int):
    """Rasterise one frame's anchor/scale into pixels, keeping ``pad`` around it.

    The sheet renderer keeps the drawing inside a fixed cell and nudges each frame
    with ``translate`` (percent of the cell) and ``scale`` about
    ``transform-origin: 50% <calibration>%``. Native playback has no per-frame
    control, so the same transform has to be baked into every frame. The inverse
    affine is fed to PIL, which is why the matrix is written from the destination
    back to the source; ``pad`` grows the canvas so a shifted frame keeps the
    pixels CSS would have shown in the canvas margin instead of losing them.
    """

    from PIL import Image

    factor, origin, offset_x, offset_y = transform
    width, height = cell.size
    origin_y = height * origin / 100.0
    inverse = 1.0 / factor
    matrix = (inverse, 0.0, width / 2.0 - (width / 2.0 + offset_x) * inverse - inverse * pad,
              0.0, inverse, origin_y - (origin_y + offset_y) * inverse - inverse * pad)
    return cell.transform((width + 2 * pad, height + 2 * pad), Image.AFFINE, matrix,
                          resample=Image.BICUBIC)


def frame_overflow(cell, transform) -> float:
    """How far one frame would leave the cell after its shift, in pixels."""

    factor, origin, offset_x, offset_y = transform
    width, height = cell.size
    origin_y = height * origin / 100.0
    box = cell.getchannel('A').getbbox()
    if box is None:
        return 0.0
    xs = [width / 2.0 + offset_x + factor * (x - width / 2.0) for x in (box[0], box[2] - 1)]
    ys = [origin_y + offset_y + factor * (y - origin_y) for y in (box[1], box[3] - 1)]
    return max(0.0, max(0.0 - min(xs), max(xs) - (width - 1),
                       0.0 - min(ys), max(ys) - (height - 1)))


def sheet_cells(spec: dict):
    import numpy as np
    from PIL import Image

    sheet = Image.open(spec['sheet_path']).convert('RGBA')
    if sheet.width % spec['cols'] or sheet.height % spec['rows']:
        raise SystemExit(f'{spec["sheet_path"].name}: grid does not divide the sheet')
    width, height = sheet.width // spec['cols'], sheet.height // spec['rows']
    return [np.array(sheet.crop(((index % spec['cols']) * width,
                                 (index // spec['cols']) * height,
                                 (index % spec['cols'] + 1) * width,
                                 (index // spec['cols'] + 1) * height)))
            for index in range(spec['frames'])]


def interpolate(model, device, first, second, step: float):
    """Synthesise one frame at ``step`` between two RGBA uint8 drawings."""
    import numpy as np
    import torch

    def planes(image):
        alpha = image[:, :, 3:4].astype(np.float32) / 255.0
        premultiplied = image[:, :, :3].astype(np.float32) / 255.0 * alpha
        return premultiplied, alpha

    def pair(planes_first, planes_second):
        stacked = np.concatenate([planes_first, planes_second], axis=2).transpose(2, 0, 1)
        return torch.from_numpy(stacked[None]).to(device)

    premultiplied, alpha = planes(first)
    next_premultiplied, next_alpha = planes(second)
    # The model takes both endpoints concatenated on the channel axis (B, 6, H, W);
    # alpha rides a second pass with the grey plane repeated across channels.
    color = pair(premultiplied, next_premultiplied)
    alpha_pair = pair(np.repeat(alpha, 3, axis=2), np.repeat(next_alpha, 3, axis=2))
    with torch.no_grad():
        # scale_list must cover all five flow blocks, whatever the input size.
        merged_color = model(color, timestep=step, scale_list=[16, 8, 4, 2, 1],
                             fastmode=True)[2][-1]
        merged_alpha = model(alpha_pair, timestep=step, scale_list=[16, 8, 4, 2, 1],
                             fastmode=True)[2][-1]
    color = merged_color.clamp(0, 1).cpu().numpy()[0].transpose(1, 2, 0)
    alpha = merged_alpha.clamp(0, 1).cpu().numpy()[0].transpose(1, 2, 0)[:, :, :1]
    frame = np.concatenate((np.clip(color / np.maximum(alpha, 1 / 255.0), 0, 1), alpha), axis=2)
    frame = np.round(frame * 255).astype(np.uint8)
    frame[frame[:, :, 3] < 8] = 0
    return frame


def plan_steps(durations: list[float], fps: float) -> list[tuple[int, list[int]]]:
    """Per gap: how many frames to emit and the millisecond duration of each.

    Frames land on the nearest ``1/fps`` grid instead of rounding each gap on its own.
    A 60ms key spacing rounded per gap yields one frame per key — 16.7fps, i.e. slower
    than the target — while the grid keeps the running total on the 24fps timeline and
    hands the extra frame to whichever gap crosses a grid point.
    """

    interval = 1000.0 / fps
    plan = []
    elapsed = 0.0
    emitted = 0
    for gap in durations:
        elapsed += gap
        crossing = max(1, int(round(elapsed / interval)))
        count = max(1, crossing - emitted)
        emitted += count
        edges = [round(gap * (index + 1) / count) for index in range(count)]
        lengths = [max(1, edges[0]), *(max(1, edges[index] - edges[index - 1])
                                       for index in range(1, count))]
        plan.append((count, lengths))
    return plan


def build(character: str, motion: str, fps: float, cell: int = RELEASE_CELL,
          force: bool = False, dry_run: bool = False, calibration=None,
          direction: str | None = None) -> dict | None:
    from PIL import Image

    spec = read_spec(character, motion, direction)
    if not spec['sheet_path'].exists():
        print(f'{character}/{motion}: no sheet, skipped')
        return None
    output = spec['output_path']
    plan = plan_steps(spec['durations'], fps)
    total = sum(length for _, lengths in plan for length in lengths)
    # Every gap contributes its own key drawing plus the synthesised in-betweens.
    # A looping clip's last gap bends back towards frame 0; a one-shot's last gap
    # is a single frame, so the clip ends holding the final key pose.
    frames = sum(count for count, _ in plan)
    label = f'{character}/{motion}' + (f'-{spec["directionLabel"]}' if spec['directionLabel'] else '')
    anchors, scales = calibration or load_calibration(character)
    key = fill_sheet(spec, character, spec['directionLabel'] or 'left')
    cells = [Image.fromarray(frame) for frame in sheet_cells(spec)]
    master = cells[0].size[0]
    transforms = [frame_transform(anchors, scales, key, index, master)
                  for index in range(len(cells))]
    # A frame that the CSS translate pushes past its cell is still visible on the
    # screen: the sprite box is smaller than the window canvas. Bake onto a canvas
    # with that margin added so nothing is cropped, and let the renderer offset
    # the image by the same amount.
    spill = max(frame_overflow(cell, transform)
                for cell, transform in zip(cells, transforms))
    # The flow model wants a canvas that divides by 16 (five flow blocks), and
    # symmetric padding on a 512 cell keeps that: every 32px of margin adds 64.
    pad = 0 if spill <= 1.5 else 32 * math.ceil(spill / 32)
    release_pad = round(pad * cell / master)
    canvas = cell + 2 * release_pad
    if dry_run:
        print(f'{label}: {spec["frames"]} keys -> {frames} frames, '
              f'{total}ms, {fps:.0f}fps target, {cell}px cell'
              + (f', {pad}px baked margin' if pad else ''))
        return None
    if output.exists() and not force:
        existing = read_animation(output)
        # 单帧素材写成静态 WebP，量出来是 0 帧 0ms；按「一帧、一个格长」算，
        # 否则每次构建都会认定它过期、重新烤一遍。
        existing_frames = existing['frames'] or 1
        existing_total = existing['total_ms'] or total
        if existing['size'] == (canvas, canvas) and existing_frames >= spec['frames'] \
                and abs(existing_total - total) / total <= 0.02:
            print(f'{label}: up to date ({existing_frames} frames)')
            register_package_output(character, output)
            rows = [catalog_entry(character, motion, spec, output, cell, release_pad)]
            stale_reverse = False
            if motion in REVERSED:
                reverse = output.with_name(output.name.replace('-animated.webp',
                                                               '-reverse-animated.webp'))
                measured = read_animation(reverse) if reverse.exists() else None
                if measured and measured['frames'] == existing['frames'] \
                        and measured['total_ms'] == existing['total_ms']:
                    register_package_output(character, reverse)
                    rows.append(catalog_entry(character, motion, spec, reverse, cell,
                                              release_pad, role='reverse'))
                else:
                    stale_reverse = True
                    print(f'{label}: reverse clip missing or stale, rebuilding')
            if not stale_reverse:
                return rows
            force = True
    model, device = load_model()
    baked = [bake_cell(cell, transform, pad) for cell, transform in zip(cells, transforms)]
    out_frames, out_durations = [], []
    for index, (count, lengths) in enumerate(plan):
        first, second = baked[index], baked[(index + 1) % spec['frames']]
        out_frames.append(np_frame(first))
        # A one-shot clip must not invent motion past its final key pose; it holds
        # that pose for whatever the tail gap still owed.
        if not spec['loop'] and index == len(plan) - 1:
            out_durations.append(sum(lengths))
            continue
        out_durations.extend(lengths)
        for step in range(1, count):
            out_frames.append(interpolate(model, device, np_frame(first),
                                          np_frame(second), step / count))
    images = [Image.fromarray(frame) for frame in out_frames]
    if canvas != baked[0].size[0]:
        images = [image.resize((canvas, canvas), Image.LANCZOS) for image in images]
    # A looping clip must repeat forever; a one-shot clip must stop on its last
    # drawing. WebP's loop count is 0 for "forever", so one-shot clips are told to
    # play exactly once and the browser then holds the final frame — that hold is
    # what keeps a finished turn side-on until the walk takes over.
    images[0].save(output, save_all=True, append_images=images[1:],
                   duration=out_durations, loop=0 if spec['loop'] else 1,
                   lossless=False, quality=90, method=4)
    print(f'{label}: {len(out_frames)} frames ({sum(out_durations)}ms, '
          f'{1000 * len(out_frames) / sum(out_durations):.1f}fps, {cell}px'
          + (f' + {release_pad}px margin' if release_pad else '') + ') -> '
          f'{output.relative_to(ROOT)} ({output.stat().st_size / 1048576:.2f} MiB)')
    register_package_output(character, output)
    rows = [catalog_entry(character, motion, spec, output, cell, release_pad)]
    if motion in REVERSED:
        rows.append(write_reverse(character, motion, spec, output, images,
                                  list(reversed(out_durations)), cell, release_pad))
    return rows


def write_reverse(character: str, motion: str, spec: dict, forward: Path, images: list,
                  durations: list[int], cell: int, pad: int) -> dict:
    """Bake the backwards run so exit playback stays native too."""

    reverse = forward.with_name(forward.name.replace('-animated.webp', '-reverse-animated.webp'))
    # The base image must be the new first frame: Pillow writes `append_images` after it,
    # so keeping the forward frame 0 here would put the start pose back at the head of
    # every reverse clip and make the exit jump before it rewinds.
    backwards = list(reversed(images))
    backwards[0].save(reverse, save_all=True, append_images=backwards[1:],
                      duration=durations, loop=1, lossless=False, quality=90, method=4)
    print(f'{character}/{motion}-reverse: {len(images)} frames -> '
          f'{reverse.relative_to(ROOT)} ({reverse.stat().st_size / 1048576:.2f} MiB)')
    register_package_output(character, reverse)
    return catalog_entry(character, motion, spec, reverse, cell, pad, role='reverse')


def np_frame(image):
    import numpy as np

    return np.array(image)


def fill_sheet(spec: dict, character: str, direction: str = 'left') -> str:
    """Sheet path as the renderer builds it; anchors and scales are keyed by it."""

    return spec['sheet'].replace('{character}', character).replace('{direction}', direction)


def catalog_entry(character: str, motion: str, spec: dict, output: Path, cell: int,
                  pad: int = 0, frames: int | None = None,
                  duration: int | None = None, role: str | None = None) -> dict:
    """One row of the runtime manifest: what the renderer needs plus a digest."""

    measured = read_animation(output)
    path = f'{spec["runtime_dir"]}/{output.name}'
    # 只有一帧时 Pillow 写成静态 WebP（没有 ANMF），帧数与时长都量不到；
    # 但清单是播放端唯一的真源，不能写 0，否则看起来像「零帧素材」。
    still = measured['frames'] == 0
    return {
        'character': character,
        'motion': motion,
        'direction': spec.get('directionLabel'),
        'role': role,
        'path': path,
        'cell': cell,
        'pad': pad,
        'frames': frames or (1 if still else measured['frames']),
        'durationMs': duration or (sum(spec['durations']) if still else measured['total_ms']),
        'loop': bool(spec['loop']),
        'bytes': output.stat().st_size,
        'sha256': sha256(output),
    }


MANIFEST = ROOT / 'src/chibi/nativeMotions.json'


def write_manifest(entries: list[dict]) -> None:
    """Merge freshly built rows into the runtime manifest the renderer imports."""

    existing: list[dict] = []
    if MANIFEST.exists():
        existing = json.loads(MANIFEST.read_text(encoding='utf-8')).get('entries') or []
    merged = {(row['character'], row['motion'], row['direction'], row.get('role')): row
              for row in existing}
    for row in entries:
        merged[(row['character'], row['motion'], row['direction'], row.get('role'))] = row
    # A renamed or deleted clip must not linger in the manifest: the renderer
    # would request a file that is not there any more.
    rows = [row for row in merged.values()
            if (asset_root(row['character']) / row['path'].lstrip('/')).exists()]
    rows = sorted(rows, key=lambda row: (row['character'], row['motion'],
                                         row['direction'] or '', row.get('role') or ''))
    payload = {
        'schema': 1,
        'generatedBy': 'scripts/chibi/inbetween/build.py',
        'cell': max((row['cell'] for row in rows), default=0),
        'entries': rows,
    }
    MANIFEST.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + '\n',
                        encoding='utf-8', newline='\n')
    print(f'manifest: {len(rows)} native motions -> {MANIFEST.relative_to(ROOT)}')


def read_animation(path: Path) -> dict:
    """Read size, frame count and frame durations straight from the RIFF chunks.

    Pillow only surfaces durations through ``info`` for some encodes, so the file
    itself is the authority for what the browser will actually play.
    """

    data = path.read_bytes()
    if data[:4] != b'RIFF' or data[8:12] != b'WEBP':
        raise SystemExit(f'{path.name}: not a WebP container')
    offset, durations, size = 12, [], None
    while offset + 8 <= len(data):
        chunk = data[offset:offset + 4]
        length = int.from_bytes(data[offset + 4:offset + 8], 'little')
        payload = offset + 8
        if chunk == b'VP8X':
            size = (int.from_bytes(data[payload + 4:payload + 7], 'little') + 1,
                    int.from_bytes(data[payload + 7:payload + 10], 'little') + 1)
        elif chunk == b'ANMF':
            durations.append(int.from_bytes(data[payload + 12:payload + 15], 'little'))
        offset = payload + length + (length & 1)
    return {'size': size, 'frames': len(durations), 'total_ms': sum(durations)}


def verify(character: str, motion: str, cell: int = RELEASE_CELL,
           tolerance: float = 0.02, direction: str | None = None) -> None:
    """Check a built file against the requested cell size and the sheet's duration."""

    spec = read_spec(character, motion, direction)
    output = spec['output_path']
    if not output.exists():
        raise SystemExit(f'missing {output.relative_to(ROOT)}')
    animation = read_animation(output)
    expected = sum(spec['durations'])
    actual = animation['total_ms']
    assert animation['size'] == (cell, cell), f'{output.name}: cell {animation["size"]}'
    assert animation['frames'] >= spec['frames'], f'{output.name}: {animation["frames"]} frames'
    assert abs(actual - expected) / expected <= tolerance, \
        f'{output.name}: {actual}ms vs {expected}ms'
    print(f'{character}/{motion}: ok ({animation["frames"]} frames, {actual}ms, '
          f'{1000 * animation["frames"] / actual:.1f}fps)')


# Two motions still cannot hand playback to the browser:
# * `walk` is stepped by the movement clock — the plan picks a frame count and a
#   per-frame delay (58-105ms) so the legs match the distance the window travels;
#   a fixed 24fps clip would either slip or drag depending on the hop length.
# * `lean` shifts the sprite horizontally every frame to keep the hand on the wall,
#   and that offset is computed from the live window geometry, so it has to stay
#   under per-frame control.
# Blinks are drawn over the current pose in ChibiPetCanvas.
NOT_NATIVE = {'walk', 'lean', 'turn', 'busy-in', 'edge', 'edge-bottom', 'blink'}

# Motions the renderer also plays backwards (the exit of a one-shot). A native clip
# cannot be reversed at runtime, so the reverse is baked next to the forward file.
REVERSED = {'busy-in'}


def direction_list(spec: dict) -> list[str | None]:
    directions = spec.get('directions')
    return list(directions) if directions else [None]


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument('--character', default='vivian')
    parser.add_argument('--characters', default='', help='comma separated, e.g. vivian,nana')
    parser.add_argument('--motions', default='', help='comma separated, default: every native motion')
    parser.add_argument('--fps', type=float, default=TARGET_FPS)
    parser.add_argument('--cell', type=int, default=RELEASE_CELL,
                        help='output cell size, 512 keeps the master grid')
    parser.add_argument('--force', action='store_true')
    parser.add_argument('--dry-run', action='store_true')
    parser.add_argument('--verify', action='store_true')
    parser.add_argument('--no-bake', action='store_true',
                        help='skip the per-frame anchor/scale pass (debug only)')
    parser.add_argument('--bootstrap-only', action='store_true')
    args = parser.parse_args()
    if args.bootstrap_only:
        bootstrap(force=args.force)
        return
    vocabulary = json.loads((ROOT / 'src/chibi/animations.json').read_text(encoding='utf-8'))
    characters = [name.strip() for name in args.characters.split(',') if name.strip()] \
        or [args.character]
    chosen = [name.strip() for name in args.motions.split(',') if name.strip()]

    def motions_of(character: str) -> list[str]:
        """Every motion that should become a native clip for that character."""

        manifest = package(character)
        declared = list(manifest['animations']) if manifest else \
            [row['name'] for row in vocabulary['animations']]
        if chosen:
            return [name for name in chosen if name not in NOT_NATIVE and (name in declared or not manifest)]
        return [name for name in declared if name not in NOT_NATIVE]

    if args.verify:
        for character in characters:
            for name in motions_of(character):
                spec = read_spec(character, name)
                for direction in direction_list(spec):
                    verify(character, name, args.cell, direction=direction)
        return
    entries = []
    for character in characters:
        calibration = None if args.no_bake else load_calibration(character)
        for name in motions_of(character):
            spec = read_spec(character, name)
            for direction in direction_list(spec):
                row = build(character, name, args.fps, args.cell, args.force,
                            args.dry_run, calibration, direction)
                if row:
                    entries.extend(row if isinstance(row, list) else [row])
    if entries and not args.dry_run:
        write_manifest(entries)
    if not args.dry_run:
        flush_packages()



if __name__ == '__main__':
    main()
