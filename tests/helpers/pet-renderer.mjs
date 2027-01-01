import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { resolve } from 'node:path';
import { build } from 'esbuild';

// Run production React code with the installed-package API backed by a local
// catalog. Only declared artwork is served, without browser or CDP byte caching.
export async function petRenderer(ids, contents, release = false) {
  const root = release ? 'tmp/character-release' : 'character-packs';
  const packages = await Promise.all(ids.map(async id => ({
    manifest: JSON.parse(await readFile(`${root}/${id}/character.json`, 'utf8')),
    root: id,
  })));
  const status = JSON.stringify({ active: packages, installed: packages.map(p => p.manifest) });
  const built = await build({
    stdin: { contents, loader: 'tsx', resolveDir: process.cwd() },
    bundle: true, write: false, format: 'esm', outfile: 'renderer.js', external: ['/chibi/*'],
    jsx: 'automatic',
    plugins: [{ name: 'native-pet-fixture', setup(api) {
      function mock(filter, contents) {
        api.onResolve({ filter }, args => ({ path: args.path, namespace: 'fixture', pluginData: contents }));
      }
      api.onLoad({ filter: /.*/, namespace: 'fixture' }, args => ({ contents: args.pluginData }));
      mock(/^@tauri-apps\/api\//, `
        export const invoke = async name => name === 'character_package_status' ? ${status} : null;
        export const convertFileSrc = path => location.origin + '/' + path;
        export const listen = async (name, handler) => window.petWindow?.listen?.(name, handler) ?? (() => {});
        export const getCurrentWindow = () => window.petWindow ?? { label: 'test' };
        export const getAllWindows = async () => [];
        export const currentMonitor = async () => window.petMonitor ?? null;
      `);
      mock(/\/stores\/useAppStore$/, `
        const state = { presenceState: 'online', dockState: 'Off', settledBubbles: [] };
        export const useAppStore = Object.assign(fn => fn(state), { getState: () => state });
      `);
      mock(/\/hooks\/useDesktopPhysics$/, 'export const useDesktopPhysics = () => ({ airborne: false, error: null });');
    } }],
  });
  const js = built.outputFiles.find(f => f.path.endsWith('.js')).text;
  const css = built.outputFiles.find(f => f.path.endsWith('.css')).text;
  const assets = new Map(packages.flatMap(({ manifest, root: id }) => Object.keys(manifest.files)
    .filter(path => /^assets\/chibi\/[\w/-]+\.webp$/.test(path))
    .map(path => [`/${id}/${path}`, resolve(root, id, path)])));
  const server = createServer(async (request, response) => {
    const path = (request.url ?? '').split('?')[0];
    response.setHeader('Cache-Control', 'no-store');
    if (path === '/') {
      response.setHeader('Content-Type', 'text/html; charset=utf-8');
      return response.end(`<style>body{margin:0;background:#efedf4}${css}</style><div id="root"></div><script type="module">${js}</script>`);
    }
    if (!assets.has(path)) return response.writeHead(404).end();
    try {
      const bytes = await readFile(assets.get(path));
      response.writeHead(200, { 'Content-Type': 'image/webp', 'Content-Length': bytes.length }).end(bytes);
    } catch { response.writeHead(500).end(); }
  });
  return {
    packages,
    async listen() {
      server.listen(0, '127.0.0.1');
      await once(server, 'listening');
      return `http://127.0.0.1:${server.address().port}`;
    },
    close: () => server.close(),
  };
}
