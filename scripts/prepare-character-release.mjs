import { cp, mkdir, readdir, readFile, rmdir, unlink, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { compressChibi, discoverArtwork, RELEASE_CELL } from './compress-chibi.mjs';

const root = process.cwd();
const originalCharacters = new Set(['vivian', 'nana']);
const readJson = async path => JSON.parse(await readFile(resolve(root, path), 'utf8'));

async function emptyDirectory(directory) {
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) {
      await emptyDirectory(path);
      await rmdir(path);
    } else {
      await unlink(path);
    }
  }
}

async function stageOriginalCharacter(id, stage) {
  const [vocabulary, native, anchors, scales, defaultSize, bottomDock, stickers, app] =
    await Promise.all([
      ...['animations', 'nativeMotions', 'frameAnchors', 'frameScales', 'defaultSize', 'bottomDock']
        .map(name => readJson(`src/chibi/${name}.json`)),
      readJson('public/stickers/catalog.json'),
      readJson('package.json'),
    ]);
  const atlas = `/chibi/${id}-atlas.webp`;
  const sheets = new Map([[atlas, 6]]);
  // These source frames are already aligned and have no runtime calibration table.
  const alignedSheets = new Set([atlas]);
  if (id !== 'nana') {
    const idle = `/chibi/motion/${id}/${id}-idle-sheet.webp`;
    sheets.set(idle, 1);
    alignedSheets.add(idle);
  }
  const animations = {};
  for (const { characters, excludedCharacters, characterOverrides, ...common } of vocabulary.animations) {
    if (characters && !characters.includes(id) || excludedCharacters?.includes(id)) continue;
    const spec = { ...common, ...characterOverrides?.[id] };
    if (spec.sheet) {
      spec.sheet = spec.sheet.replaceAll('{character}', id);
      for (const direction of spec.directions ?? ['left']) {
        const path = spec.sheet.replaceAll('{direction}', direction);
        sheets.set(path, spec.frames);
        if (id === 'nana' && spec.name === 'lean') alignedSheets.add(path);
      }
    }
    animations[spec.name] = spec;
  }
  const frameTable = (table, filename, neutral) => Object.fromEntries([...sheets].map(([path, frames]) => {
    const values = table[path] ?? [];
    if (alignedSheets.has(path) && values.length < frames) {
      return [path, Array.from({ length: frames }, (_, index) => values[index] ?? neutral)];
    }
    if (values.length !== frames) {
      throw new Error(`${id}: ${filename} for ${path}: expected ${frames} entries, found ${values.length}`);
    }
    return [path, values];
  }));
  const releaseAnchors = frameTable(anchors, 'frameAnchors.json', [0, 0]);
  const releaseScales = frameTable(scales, 'frameScales.json', [1, 90]);
  const authoredDiary = { vivian: 'vivian-message-read-v32.webp', nana: 'nana-train-diary-v32.webp' };
  const ownStickers = stickers.filter(row => row.character_id === id);
  const artwork = [
    ...sheets.keys(),
    ...native.entries.filter(entry => entry.character === id).map(entry => entry.path),
    `/chibi/motion/${id}/${id}-blink-eyes.webp`,
    `/icons/charaters/${id}.webp`,
    `/record-art/${authoredDiary[id]}`,
    ...ownStickers.map(row => `/stickers/${row.filename}`),
  ];
  await cp(resolve(root, 'src-tauri/prompts/characters', id), join(stage, 'prompts'), { recursive: true });
  for (const path of artwork) {
    const target = join(stage, 'assets', path);
    await mkdir(dirname(target), { recursive: true });
    await cp(resolve(root, `public${path}`), target);
  }
  await writeFile(join(stage, 'prompts/stickers.json'), JSON.stringify(ownStickers, null, 2) + '\n');
  const authoredPresentation = {
    vivian: {
      accent: '#FFD60A',
      notificationNotes: [880, 1175],
      bubbleTheme: {
        background: 'rgba(255, 251, 230, 0.97)',
        textColor: '#5A4515',
        tailColor: '#FFF6D4',
        shadow: '0 6px 20px rgba(255, 214, 10, 0.38), inset 0 0 0 2px #FFD60A',
        crossBorderColor: 'rgba(255, 214, 10, 0.7)',
      },
    },
    nana: {
      accent: '#C084FC',
      notificationNotes: [740, 988],
      idleRoutine: 'tend',
      thinkingLoopStart: 2,
      walkCycleTravelPx: { right: 100 },
      bubbleTheme: {
        background: 'linear-gradient(135deg, rgba(108, 92, 231, 0.95) 0%, rgba(191, 90, 242, 0.92) 100%)',
        textColor: '#EDEDF7',
        tailColor: '#6c5ce7',
        shadow: '0 6px 20px rgba(108, 92, 231, 0.38)',
        crossBorderColor: 'rgba(192, 132, 252, 0.7)',
      },
    },
  };
  return {
    format: 2,
    id,
    name: id === 'vivian' ? 'Vivian' : 'Nana',
    version: app.version,
    independent_directions: true,
    animations,
    anchors: releaseAnchors,
    scales: releaseScales,
    presentation: {
      defaultSize: defaultSize.characters[id],
      bottomDock: bottomDock.characters[id],
      diaryArt: authoredDiary[id],
      ...authoredPresentation[id],
    },
  };
}

async function prepareCharacter(id) {
  if (!/^[a-z0-9-]+$/.test(id)) throw Error('Invalid character ID');
  const source = resolve(root, 'character-packs', id);
  const stage = resolve(root, 'tmp/character-release', id);
  await mkdir(stage, { recursive: true });
  await emptyDirectory(stage);
  let manifest;
  if (originalCharacters.has(id)) {
    manifest = await stageOriginalCharacter(id, stage);
  } else {
    manifest = await readJson(`character-packs/${id}/character.json`);
    for (const folder of ['assets', 'prompts']) {
      await cp(join(source, folder), join(stage, folder), { recursive: true });
    }
  }
  const artworkDirectory = join(stage, 'assets/chibi');
  manifest.cell_size = RELEASE_CELL;
  await writeFile(join(stage, 'character.json'), JSON.stringify(manifest, null, 2) + '\n');
  await compressChibi(root, {
    sourceDirectory: artworkDirectory,
    outputDirectory: join(stage, 'assets/chibi'),
    artwork: discoverArtwork(artworkDirectory).sort(),
    reportName: `character-${id}-compression.json`,
    requireReleaseGrid: true,
  });
}

for (const id of process.argv.slice(2)) await prepareCharacter(id);
