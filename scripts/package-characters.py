"""Build deterministic data-only character ZIPs, separate from the application."""
import argparse
import hashlib
import json
import subprocess
from contextlib import contextmanager
from pathlib import Path
from tempfile import NamedTemporaryFile
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

ROOT = Path(__file__).resolve().parents[1]
import re
RELEASE_DIRECTORY = ROOT / 'release' / 'characters'


@contextmanager
def atomic_output(target: Path):
    """Keep the previous release readable until its replacement is complete."""
    with NamedTemporaryFile(dir=target.parent, suffix='.tmp', delete=False) as handle:
        temporary = Path(handle.name)
    try:
        yield temporary
        temporary.replace(target)
    finally:
        temporary.unlink(missing_ok=True)


def file_digest(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


TEXT_SUFFIXES = {'.md', '.txt', '.json', '.yml', '.yaml', '.toml', '.csv'}


def canonical_bytes(path: Path) -> bytes:
    """Hash and store text payloads as LF so a CRLF checkout cannot change identity."""
    data = path.read_bytes()
    if path.suffix.lower() in TEXT_SUFFIXES:
        data = data.replace(b'\r\n', b'\n')
    return data


def payload_digest(path: Path) -> str:
    return hashlib.sha256(canonical_bytes(path)).hexdigest()


def build(character: str, destination: Path) -> dict:
    source = ROOT / 'tmp' / 'character-release' / character
    definition = json.loads((source / 'character.json').read_text(encoding='utf-8'))
    files = {}
    for folder in ('assets', 'prompts'):
        for path in sorted((source / folder).rglob('*')):
            if path.is_file():
                if path.is_symlink():
                    raise ValueError(f'Symlinks are not supported: {path}')
                files[path.relative_to(source).as_posix()] = payload_digest(path)
    if not any(f'assets/chibi/{character}-{suffix}.webp' in files for suffix in ('idle-animated', 'idle-sheet')):
        raise ValueError(f'{character}: missing assets/chibi/{character}-idle-animated.webp or {character}-idle-sheet.webp')
    if f'assets/chibi/{character}-atlas.webp' in files:
        raise ValueError(f'{character}: obsolete atlas file should not be packaged')
    for required in ('prompts/identity.md', 'prompts/personality.md'):
        if required not in files:
            raise ValueError(f'{character}: missing {required}')
    manifest = {**definition, 'files': files}
    manifest_bytes = (json.dumps(manifest, ensure_ascii=False, indent=2) + '\n').encode()
    destination.mkdir(parents=True, exist_ok=True)
    filename = f'Vivian-character-{character}-{manifest["version"]}.zip'
    target = destination / filename
    with atomic_output(target) as temporary:
        with ZipFile(temporary, 'w', ZIP_DEFLATED, compresslevel=9) as archive:
            for name in ('character.json', *files):
                data = manifest_bytes if name == 'character.json' else canonical_bytes(source / name)
                if name in files and hashlib.sha256(data).hexdigest() != files[name]:
                    raise ValueError(f'{character}: {name} changed during packaging')
                info = ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
                info.external_attr = 0o644 << 16
                archive.writestr(info, data, compress_type=ZIP_DEFLATED, compresslevel=9)
        with atomic_output(source / 'character.json') as staged_manifest:
            staged_manifest.write_bytes(manifest_bytes)
        checksum = file_digest(temporary)
        size = temporary.stat().st_size
    return {'id': character, 'name': manifest['name'], 'version': manifest['version'],
            'filename': filename, 'bytes': size, 'sha256': checksum}


def installer_macros(rows):
    """Use numeric NSIS symbols so package IDs never become variable names."""
    groups = {key: [] for key in ('StarterDeclarations', 'StarterPages', 'StarterSwitches',
              'StarterChecks', 'StarterCopies', 'RequireStarterCharacter')}
    require = groups['RequireStarterCharacter']
    for i, row in enumerate(rows):
        cid, archive = row['id'], row['filename']
        if not re.fullmatch(r'[a-z0-9-]+', cid) or not re.fullmatch(r'[A-Za-z0-9_.+-]+\.zip', archive):
            raise ValueError('Unsafe installer character ID or filename')
        var = f'Pack{i}'
        page, slot = divmod(i, 6)
        if not slot:
            groups['StarterPages'].append(f'!insertmacro StarterPage {page}')
            groups[f'StarterRows{page}'] = []
            groups[f'StarterStates{page}'] = []
        declarations = groups['StarterDeclarations']
        declarations.extend(f'Var {var}{field}' for field in ('Choice', 'Checkbox', 'ArchivePath'))
        declarations.append(f'!insertmacro StarterBrowse {var} "{archive}"')
        groups[f'StarterRows{page}'].append(f'!insertmacro StarterRow {var} "{archive}" {39+17*slot} "{cid}"')
        groups[f'StarterStates{page}'].append(f'${{NSD_GetState}} ${var}Checkbox ${var}Choice')
        groups['StarterSwitches'].append(f'!insertmacro StarterSwitch {var} {cid.upper()} "{archive}"')
        groups['StarterChecks'].append(f'!insertmacro RequireSelectedArchive {var} "{archive}"')
        groups['StarterCopies'].append(f'!insertmacro CopyStarterCharacter {var} {cid} "{archive}"')
        require.append(('${If}' if not i else '${AndIf}') + f' ${var}Choice != ${{BST_CHECKED}}')
    if rows:
        require.extend(['MessageBox MB_OK|MB_ICONEXCLAMATION "请至少选择一个桌宠。" /SD IDOK',
                        'Abort', '${EndIf}'])
        groups[f'StarterStates{page}'].append('!insertmacro RequireStarterCharacter')
    return ''.join(f'!macro {key}\n' + ''.join(f'  {line}\n' for line in lines) + '!macroend\n'
                   for key, lines in groups.items())


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('characters', nargs='*')
    parser.add_argument('--output', type=Path, default=RELEASE_DIRECTORY)
    args = parser.parse_args()
    characters = args.characters or sorted(
        {p.parent.name for p in (ROOT / 'character-packs').glob('*/character.json')}
    )
    if characters:
        subprocess.run(['node', str(ROOT / 'scripts' / 'prepare-character-release.mjs'), *characters], cwd=ROOT, check=True)
    rows = [build(character, args.output) for character in characters]
    if args.characters and (args.output / 'catalog.json').exists():
        previous = json.loads((args.output / 'catalog.json').read_text(encoding='utf-8'))
        rows += [row for row in previous if row['id'] not in characters and (args.output / row['filename']).exists()]
    rows.sort(key=lambda row: row['id'])
    args.output.mkdir(parents=True, exist_ok=True)
    with atomic_output(args.output / 'catalog.json') as catalog:
        catalog.write_text(json.dumps(rows, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    if not args.characters and args.output.resolve() == RELEASE_DIRECTORY:
        setup = ROOT / 'tmp' / 'setup-character-packages.nsh'
        setup.parent.mkdir(parents=True, exist_ok=True)
        with atomic_output(setup) as temporary:
            temporary.write_text(installer_macros(rows), encoding='utf-8')
    for row in rows:
        print(f'{row["name"]}: {row["filename"]} ({row["bytes"] / 1048576:.1f} MiB)')
