import assert from 'node:assert/strict';
import { build } from 'esbuild';

const result = await build({
  entryPoints: ['src/chibi/wallLean.ts'], bundle: true, write: false, format: 'esm',
  plugins: [{ name: 'geometry', setup(b) {
    b.onResolve({ filter: /\/(motionRegistry|defaultSize)$/ }, ({ path }) => ({ path, namespace: 'fixture' }));
    b.onLoad({ filter: /.*/, namespace: 'fixture' }, () => ({ contents: `
      export const defaultSizeTransform = () => ({ scale: 0.5 });
      export const frameStyle = (spec, frame, character, side) => ({
        scale: spec.mirrorRight && side === 'right' ? '-1 1' : '1',
        translate: frame === 1 ? '10% 0%' : '0% 0%'
      });
    ` }));
  } }],
});
const { wallLeanOffsets } = await import('data:text/javascript;base64,' + Buffer.from(result.outputFiles[0].text).toString('base64'));
const image = { naturalWidth: 20, naturalHeight: 2 };
const spec = { cols: 2, rows: 2, frames: 3, wallContact: { left: [100, 0], right: [400, 0] } };
let frame, reads = 0;
const context = {
  drawImage(_, x, y) { frame = y * 2 + x / 10; },
  getImageData() {
    reads++;
    const data = new Uint8ClampedArray(40);
    data[3] = 1;
    for (const x of [[1, 6], [3, 7], [2, 8]][frame]) data[x * 4 + 3] = 255;
    return { data };
  },
};
globalThis.document = { createElement: () => ({ getContext: () => context }) };
assert.deepEqual(wallLeanOffsets(spec, 'test', 'left', 0, image), [-30, -45, -35]);
assert.deepEqual(wallLeanOffsets(spec, 'test', 'right', 100, image), [40, 30, 30]);
assert.deepEqual(wallLeanOffsets({ ...spec, mirrorRight: true }, 'test', 'right', 100, image), [30, 35, 35]);
assert.equal(reads, 3);
