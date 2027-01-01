import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { build, transform } from 'esbuild';
import vm from 'node:vm';

const directory = 'src/components/mind-inspector/pages';
const bundle = await build({
  entryPoints: [`${directory}/workSessionEvents.ts`], write: false, format: 'esm',
});
export const workEvents = await import('data:text/javascript;base64,' + Buffer.from(bundle.outputFiles[0].text).toString('base64'));

// Run the complete page effect, including its production filters and cleanup,
// without requiring a WebView or constructing real work sessions.
export async function mountWorkEvents(id, context) {
  const source = await readFile(`${directory}/CodeAgentPageNew.tsx`, 'utf8');
  const start = source.indexOf('const events = workSessionEvents(');
  const end = source.indexOf('return events.dispose;', start);
  assert.ok(start > 0 && end > start);
  const { code } = await transform(`(() => {${source.slice(start, end)}return events.dispose;})()`,
    { loader: 'ts', format: 'cjs' });
  const handlers = new Map();
  const dispose = vm.runInNewContext(code, {
    ...workEvents, activeIdRef: { current: id }, sessionSelection: { current: 0 },
    deletedSessionIds: { current: new Set() }, notifyError: assert.fail,
    listen: async (name, handler) => {
      handlers.set(name, payload => handler({ payload }));
      return () => handlers.delete(name);
    },
    ...context,
  });
  return { handlers, dispose };
}
