import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { build } from 'esbuild';
import { packageIds } from './character-asset-path.mjs';

// Exercise the same package resolver that the renderer uses. Only IPC is mocked.
export const ids = packageIds();
assert(ids.length, 'Prepare character-packs before running the artwork checks');
export const packs = await Promise.all(ids.map(async id => ({
  manifest: JSON.parse(await readFile(`character-packs/${id}/character.json`, 'utf8')),
  root: resolve('character-packs', id),
})));
const bundle = await build({
  stdin: { contents: `
    import { initializeCharacterPackages } from './src/characterPackages';
    await initializeCharacterPackages();
    export * from './src/chibi/motionRegistry';
    export * from './src/chibi/defaultSize';
  `, resolveDir: process.cwd() },
  bundle: true, write: false, platform: 'node', format: 'esm',
  plugins: [{ name: 'packages', setup(builder) {
    builder.onResolve({ filter: /^@tauri-apps\/api\/core$/ }, () => ({path:'native', namespace:'native'}));
    builder.onLoad({ filter: /.*/, namespace: 'native' }, () => ({
      contents: `export const invoke=async()=> (${JSON.stringify({active:packs})});
        export const convertFileSrc=p=>p;`,
    }));
  }}],
});
export const registry = await import('data:text/javascript;base64,'+Buffer.from(bundle.outputFiles[0].text).toString('base64'));

export function idleFiles(pack) {
  const { id, files } = pack;
  const paths = [`${id}-idle-animated.webp`, `${id}-idle-sheet.webp`, `${id}-atlas.webp`]
    .flatMap(file => [`/chibi/${file}`, `/chibi/motion/${id}/${file}`])
    .filter(path => `assets${path}` in files);
  assert(paths.length, `${id}: missing idle asset`);
  return paths;
}
