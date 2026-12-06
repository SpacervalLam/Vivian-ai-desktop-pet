import assert from 'node:assert/strict';
import { build } from 'esbuild';

let effects = [];
let slots = [];
let cursor = 0;
let reducedMotion = false;

const prevWindow = globalThis.window;
globalThis.window = {
  matchMedia: () => ({ matches: reducedMotion }),
};
globalThis.__springTest = {
  ref(initial) {
    const i = cursor++;
    return (slots[i] ??= { current: initial });
  },
  layoutEffect(fn, deps) {
    const i = cursor++;
    const prev = effects[i];
    const changed = !prev || prev.deps.length !== deps.length || prev.deps.some((d, idx) => !Object.is(d, deps[idx]));
    if (changed) effects[i] = { fn, deps, pending: true, cleanup: prev?.cleanup };
  },
};

try {
  const bundled = await build({
    entryPoints: ['src/hooks/useSpringGlider.ts'],
    bundle: true,
    write: false,
    platform: 'node',
    format: 'esm',
    plugins: [
      {
        name: 'react-fixture',
        setup(b) {
          b.onResolve({ filter: /^react$/ }, () => ({ path: 'react', namespace: 'fixture' }));
          b.onLoad({ filter: /.*/, namespace: 'fixture' }, () => ({
            contents: `export const useRef = globalThis.__springTest.ref; export const useLayoutEffect = globalThis.__springTest.layoutEffect;`,
          }));
        },
      },
    ],
  });

  const { useSpringGlider } = await import(
    `data:text/javascript;base64,${Buffer.from(bundled.outputFiles[0].text).toString('base64')}`
  );

  const gliderAnims = [];
  const barAnims = [];
  let activeRect = { left: 10, top: 20, width: 200, height: 36 };
  let liveGliderRect = { left: 10, top: 20, width: 200, height: 36 };
  let hasActive = true;

  const gliderEl = {
    style: {},
    getBoundingClientRect: () => liveGliderRect,
    animate(keyframes, options) {
      const anim = { keyframes, options, playState: 'running', cancelled: false, cancel() { this.cancelled = true; this.playState = 'idle'; } };
      gliderAnims.push(anim);
      return anim;
    },
  };
  const barEl = {
    style: {},
    animate(keyframes, options) {
      const anim = { keyframes, options, cancelled: false, cancel() { this.cancelled = true; } };
      barAnims.push(anim);
      return anim;
    },
  };
  const containerEl = {
    clientLeft: 0,
    clientTop: 0,
    scrollLeft: 0,
    scrollTop: 0,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 236, height: 500 }),
    querySelector: () =>
      hasActive
        ? {
            getBoundingClientRect: () => activeRect,
            querySelector: () => null,
          }
        : null,
  };

  function runRender(activeKey, options) {
    cursor = 0;
    const refs = useSpringGlider(activeKey, options);
    refs.containerRef.current = containerEl;
    refs.gliderRef.current = gliderEl;
    refs.barRef.current = barEl;
    for (const eff of effects.filter(Boolean)) {
      if (eff.pending) {
        eff.pending = false;
        eff.cleanup?.();
        eff.cleanup = eff.fn();
      }
    }
    return refs;
  }

  // 1. Initial mount snaps into place without flying in from (0,0)
  runRender('general', { axis: 'vertical' });
  assert.equal(gliderEl.style.opacity, '1');
  assert.equal(gliderEl.style.transform, 'translate3d(10px, 20px, 0)');
  assert.equal(gliderAnims.length, 0, 'Initial mount should not animate');

  // 2. Switching tabs triggers elastic stretch + overshoot keyframes on glider and left bar
  activeRect = { left: 10, top: 140, width: 200, height: 36 };
  runRender('memory', { axis: 'vertical' });
  assert.equal(gliderAnims.length, 1, 'Tab switch animates glider');
  assert.equal(barAnims.length, 1, 'Tab switch animates accent bar');
  assert.ok(gliderAnims[0].keyframes[1].transform.includes('scale('), 'Mid-flight stretches pill');
  assert.ok(gliderAnims[0].keyframes[2].transform.includes('translate3d(10px, 14'), 'Overshoots destination slightly before settling');
  assert.equal(gliderEl.style.transform, 'translate3d(10px, 140px, 0)');

  // 3. Mid-flight interruption starts from live glider rect rather than snapping
  liveGliderRect = { left: 10, top: 88, width: 200, height: 36 };
  activeRect = { left: 10, top: 220, width: 200, height: 36 };
  runRender('plugins', { axis: 'vertical' });
  assert.equal(gliderAnims[0].cancelled, true, 'Cancels previous in-flight animation');
  assert.equal(gliderAnims.length, 2);
  assert.ok(gliderAnims[1].keyframes[0].transform.startsWith('translate3d(10px, 88px, 0)'), 'Starts smoothly from interrupted mid-flight coordinates');

  // 4. Hides cleanly when search filters hide active tab, and reappears without stray animation
  hasActive = false;
  runRender('plugins', { axis: 'vertical', layoutSignature: 'xyz' });
  assert.equal(gliderEl.style.opacity, '0');
  hasActive = true;
  runRender('plugins', { axis: 'vertical', layoutSignature: '' });
  assert.equal(gliderEl.style.opacity, '1');
  assert.equal(gliderAnims.length, 2, 'Reappearing on same tab snaps cleanly');

  // 5. Respects prefers-reduced-motion
  reducedMotion = true;
  activeRect = { left: 10, top: 60, width: 200, height: 36 };
  runRender('ai', { axis: 'vertical' });
  assert.equal(gliderAnims.length, 2, 'No animation under prefers-reduced-motion');
  assert.equal(gliderEl.style.transform, 'translate3d(10px, 60px, 0)');

  console.log('Spring glider: initial snap, elastic stretch/overshoot, mid-flight interruption, search hide/restore, and reduced-motion checks passed.');
} finally {
  if (prevWindow === undefined) delete globalThis.window;
  else globalThis.window = prevWindow;
  delete globalThis.__springTest;
}
