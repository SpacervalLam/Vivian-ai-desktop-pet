"""Package the native motion clips the way the reference art drop is packaged.

The runtime only reads ``src/chibi/nativeMotions.json``; this tool produces the
human-facing side of the same release: a catalogue with per-file checksums, a
zip whose members keep their runtime paths, an extracted tree, a size report and
a couple of preview GIFs. Everything is verified again after writing, so the
catalogue can be trusted as a manifest of the archive.
"""
import argparse
import gzip
import hashlib
import json
import shutil
import zipfile
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[3]
MANIFEST = ROOT / 'src/chibi/nativeMotions.json'
PACKS_DIR = ROOT / 'character-packs'


def source_path(entry: dict) -> Path:
    """Where that clip lives: the built-in tree, or the owning character package."""

    if (PACKS_DIR / entry['character'] / 'character.json').exists():
        return PACKS_DIR / entry['character'] / 'assets' / entry['path'].lstrip('/')
    return ROOT / 'public' / entry['path'].lstrip('/')


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b''):
            digest.update(chunk)
    return digest.hexdigest()


def preview(source: Path, target: Path, size: int = 256, fps_cap: int = 20) -> dict:
    """Write a compact GIF preview and report what it cost."""

    animation = Image.open(source)
    frames, durations = [], []
    for index in range(getattr(animation, 'n_frames', 1)):
        animation.seek(index)
        durations.append(animation.info.get('duration', 42))
        frames.append(animation.convert('RGBA').resize((size, size), Image.LANCZOS))
    # Keep previews snappy without lying about the loop length: drop frames, and
    # hand their duration to the frame that stays.
    step = max(1, round((1000 / fps_cap) / max(1, sum(durations) / len(durations))))
    kept, kept_durations = [], []
    for index in range(0, len(frames), step):
        kept.append(frames[index])
        kept_durations.append(sum(durations[index:index + step]))
    target.parent.mkdir(parents=True, exist_ok=True)
    kept[0].save(target, save_all=True, append_images=kept[1:], duration=kept_durations,
                 loop=0, disposal=2, optimize=True)
    return {'path': str(target.relative_to(target.parents[2])).replace('\\', '/'),
            'bytes': target.stat().st_size, 'frames': len(kept), 'size': size,
            'durationMs': sum(kept_durations)}


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument('--out', default='output/chibi-motion')
    parser.add_argument('--archive', default='chibi-motion.zip')
    parser.add_argument('--characters', default='', help='comma separated, default: every character')
    args = parser.parse_args()
    wanted = {name.strip() for name in args.characters.split(',') if name.strip()}

    out = (ROOT / args.out).resolve()
    app = out / 'app'
    report = out / 'docs' / 'report'
    extracted = out / 'motion'
    app.mkdir(parents=True, exist_ok=True)
    report.mkdir(parents=True, exist_ok=True)
    if extracted.exists():
        shutil.rmtree(extracted)
    extracted.mkdir(parents=True)

    entries = json.loads(MANIFEST.read_text(encoding='utf-8'))['entries']
    files = []
    for entry in sorted(entries, key=lambda row: (row['character'], row['motion'],
                                                 row['direction'] or '', row.get('role') or '')):
        if wanted and entry['character'] not in wanted:
            continue
        source = source_path(entry)
        member = entry['path'].lstrip('/')
        target = extracted / member
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)
        files.append({
            'path': member,
            'bytes': target.stat().st_size,
            'sha256': sha256(target),
            'character': entry['character'],
            'motion': entry['motion'],
            'direction': entry['direction'],
            'role': entry.get('role'),
            'cell': entry['cell'],
            'pad': entry['pad'],
            'frames': entry['frames'],
            'durationMs': entry['durationMs'],
            'loop': entry['loop'],
        })

    archive = app / args.archive
    with zipfile.ZipFile(archive, 'w', zipfile.ZIP_DEFLATED, compresslevel=6) as bundle:
        for item in files:
            bundle.write(extracted / item['path'], item['path'])
    archive_bytes = archive.stat().st_size
    archive_sha = sha256(archive)

    # Re-open the archive and compare every member against the catalogue.
    with zipfile.ZipFile(archive) as bundle:
        names = set(bundle.namelist())
        for item in files:
            if item['path'] not in names:
                raise SystemExit(f'missing from archive: {item["path"]}')
            digest = hashlib.sha256(bundle.read(item['path'])).hexdigest()
            if digest != item['sha256']:
                raise SystemExit(f'checksum drift inside archive: {item["path"]}')

    # One preview per character, preferring the most expressive motion it ships.
    previews = []
    seen_characters = []
    for item in files:
        if item['character'] in seen_characters:
            continue
        seen_characters.append(item['character'])
    for character in seen_characters[:3]:
        for motion in ('happy', 'look', 'turn'):
            row = next((item for item in files
                        if item['character'] == character and item['motion'] == motion
                        and not item.get('role') and (item['direction'] or None) is None), None)
            if row:
                slug = f'{character}-{motion}'
                previews.append(preview(extracted / row['path'], report / 'assets' / f'{slug}.gif'))
                break

    total_bytes = sum(item['bytes'] for item in files)
    motions = {}
    for item in files:
        motions.setdefault(item['character'], set()).add(item['motion'])
    catalog = {
        'schema': 2,
        'default': 'motion',
        'runtimeManifest': 'src/chibi/nativeMotions.json',
        'tiers': {
            'motion': {
                'id': 'motion',
                'format': 'animated-webp',
                'resolution': 512,
                'fpsTarget': 24,
                'clips': len(files),
                'motions': {character: sorted(names) for character, names in sorted(motions.items())},
                'bytes': total_bytes,
                'files': [{key: item[key] for key in
                           ('path', 'bytes', 'sha256', 'character', 'motion', 'direction', 'role',
                            'cell', 'pad', 'frames', 'durationMs', 'loop')} for item in files],
                'archive': f'app/{args.archive}',
                'archiveBytes': archive_bytes,
                'archiveSha256': archive_sha,
                'previews': previews,
            }
        },
    }
    (app / 'material_catalog.json').write_text(
        json.dumps(catalog, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')

    rows = ['| 角色 | 动作 | 方向 | 播放 | 帧数 | 时长 | 有效帧率 | 留白 | 体积 |',
            '| --- | --- | --- | --- | --- | --- | --- | --- | --- |']
    for item in files:
        # 单帧素材是静帧，别拿「一帧 / 一格时长」算出 8.3 fps 这种没意义的数字。
        rate = '静帧' if item['frames'] <= 1 else f"{item['frames'] / (item['durationMs'] / 1000):.1f} fps"
        rows.append(f"| {item['character']} | {item['motion']} | {item['direction'] or '—'} | "
                    f"{'倒放' if item.get('role') == 'reverse' else '正放'} | "
                    f"{item['frames']} | {item['durationMs']} ms | {rate} | "
                    f"{item['pad']} px | {item['bytes'] / 1024 / 1024:.2f} MB |")
    (report / 'motion-report.md').write_text('\n'.join([
        '# 原生动图素材报告', '',
        f"- 片段：{len(files)} 段，覆盖 {', '.join(sorted(motions))}",
        f"- 分辨率：512 × 512（含留白片段另加 pad），alpha 保留",
        f"- 总字节：{total_bytes / 1024 / 1024:.1f} MB（解包）/ {archive_bytes / 1024 / 1024:.1f} MB（zip）",
        f"- zip SHA-256：`{archive_sha}`",
        '- 生成方式：`scripts/chibi/inbetween/build.py`（RIFE 中割，逐帧烘焙 CSS 变换）',
        '', '## 片段明细', '', *rows, '',
    ]), encoding='utf-8')

    print(f'catalog: {len(files)} clips, {total_bytes / 1024 / 1024:.1f} MB -> '
          f'{app / "material_catalog.json"}')
    print(f'archive: {archive_bytes / 1024 / 1024:.1f} MB, sha256 {archive_sha}')
    print(f'previews: {len(previews)}')


if __name__ == '__main__':
    main()
