import { readdir, readFile } from 'node:fs/promises';
import path from 'node:path';

export const groups = ['logic', 'native', 'assets', 'renderer'];

// Keep the engine and the input requirements separate: a Rust fixture or a
// Chromium integration can itself need unpublished character packages.
export function testRequirements(source) {
  const live = source.includes('@test-environment live-desktop');
  const rust = /\b(?:spawn|execFile)(?:Sync)?\s*\(\s*['"](?:cargo|rustc)['"]/.test(source);
  const browser = /\b(?:chromium|firefox|webkit)\s*\.\s*launch\s*\(/.test(source);
  const packs = /@test-requires character-packs\b|from ['"]\.\/helpers\/(?:character-assets?|character-asset-path|packaged-motions|pet-canvas-entry)\.mjs['"]/.test(source);
  const assets = packs || source.includes('@test-requires assets');
  const group = browser ? 'renderer' : rust ? 'native' : assets ? 'assets' : 'logic';
  return { group, live, rust, packs };
}

export async function discoverTests(root) {
  const files = [];
  for (const directory of ['tests', 'scripts']) {
    for (const name of await readdir(path.join(root, directory))) {
      if (!/\.test\.(mjs|ts)$/.test(name)) continue;
      const file = `${directory}/${name}`;
      const source = await readFile(path.join(root, file), 'utf8');
      files.push({ file, ...testRequirements(source) });
    }
  }
  return files.sort((a, b) => a.file < b.file ? -1 : a.file > b.file ? 1 : 0);
}

export function selectedTests(files, flags) {
  const allowed = new Set(['--frontend', '--list', '--live', '--without-packs', ...groups.map(name => `--${name}`)]);
  const unknown = flags.filter(arg => arg.startsWith('--') && !allowed.has(arg));
  if (unknown.length) throw new Error(`Unknown test option: ${unknown.join(' ')}`);
  const filter = flags.find(arg => !arg.startsWith('--')) ?? '';
  const selected = groups.filter(group => flags.includes(`--${group}`));
  return files.filter(({ file, live, group, rust }) =>
    file.includes(filter) && live === flags.includes('--live')
      && (!flags.includes('--frontend') || !rust)
      && (!selected.length || selected.includes(group)));
}
