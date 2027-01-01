import { cp, mkdir, readdir, readFile, rmdir, unlink, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { compressChibi, discoverArtwork, RELEASE_CELL } from './compress-chibi.mjs';

const root = process.cwd();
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

async function prepareCharacter(id) {
  if (!/^[a-z0-9-]+$/.test(id)) throw Error('Invalid character ID');
  const source = resolve(root, 'character-packs', id);
  const stage = resolve(root, 'tmp/character-release', id);
  await mkdir(stage, { recursive: true });
  await emptyDirectory(stage);
  // 每个角色（包括最初出场的角色）都从各自的角色包取清单与资源，打包流程完全一致。
  const manifest = await readJson(`character-packs/${id}/character.json`);
  for (const folder of ['assets', 'prompts']) {
    await cp(join(source, folder), join(stage, folder), {
      recursive: true,
      // Keep animation source videos beside the masters, out of the runtime package.
      filter: path => !path.endsWith('-src.mp4'),
    });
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
