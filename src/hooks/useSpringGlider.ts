import { useLayoutEffect, useRef, type RefObject } from 'react';

export interface SpringGliderOptions {
  /** Primary movement axis for elastic stretch & overshoot physics. */
  axis?: 'vertical' | 'horizontal';
  /** CSS selector inside the container that identifies the active tab/item. */
  activeSelector?: string;
  /** Optional extra dependency (e.g. search query or language) that shifts layout without changing activeKey. */
  layoutSignature?: string | number;
}

interface BoxMetrics {
  x: number;
  y: number;
  width: number;
  height: number;
}

function measureRelativeBox(container: HTMLElement, target: HTMLElement): BoxMetrics | null {
  if (typeof container.getBoundingClientRect !== 'function' || typeof target.getBoundingClientRect !== 'function') {
    return null;
  }
  const cRect = container.getBoundingClientRect();
  const tRect = target.getBoundingClientRect();
  if (cRect.width === 0 && cRect.height === 0) return null;
  if (tRect.width === 0 && tRect.height === 0) return null;
  // Counteract any ancestor CSS transform scale (e.g. dock reveal transitioning scale(0.96) -> 1)
  // so local CSS layout coordinates never drift upward or shrink while animating in.
  const rawScaleX = container.offsetWidth > 0 ? cRect.width / container.offsetWidth : 1;
  const rawScaleY = container.offsetHeight > 0 ? cRect.height / container.offsetHeight : 1;
  const scaleX = rawScaleX > 0.01 ? rawScaleX : 1;
  const scaleY = rawScaleY > 0.01 ? rawScaleY : 1;
  return {
    x: (tRect.left - cRect.left) / scaleX - (container.clientLeft || 0) + (container.scrollLeft || 0),
    y: (tRect.top - cRect.top) / scaleY - (container.clientTop || 0) + (container.scrollTop || 0),
    width: tRect.width / scaleX,
    height: tRect.height / scaleY,
  };
}

function applyBoxStyles(el: HTMLElement, box: BoxMetrics, visible: boolean): void {
  el.style.width = `${box.width}px`;
  el.style.height = `${box.height}px`;
  el.style.transform = `translate3d(${box.x}px, ${box.y}px, 0)`;
  el.style.opacity = visible ? '1' : '0';
}

/**
 * Drives a floating highlight pill (and optional accent bar) that elastically glides,
 * stretches mid-flight, and settles with a tactile spring overshoot onto the active tab.
 * Interruptible mid-flight and respectful of `prefers-reduced-motion`.
 */
export function useSpringGlider<C extends HTMLElement = HTMLElement>(
  activeKey: string | number | null | undefined,
  options: SpringGliderOptions = {},
): {
  containerRef: RefObject<C>;
  gliderRef: RefObject<HTMLSpanElement>;
  barRef: RefObject<HTMLSpanElement>;
} {
  const {
    axis = 'vertical',
    activeSelector = '[aria-current="page"], [aria-selected="true"], [aria-pressed="true"], .active, .is-active',
    layoutSignature,
  } = options;

  const containerRef = useRef<C>(null);
  const gliderRef = useRef<HTMLSpanElement>(null);
  const barRef = useRef<HTMLSpanElement>(null);

  const prevBoxRef = useRef<BoxMetrics | null>(null);
  const prevKeyRef = useRef<string | number | null | undefined>(undefined);
  const wasVisibleRef = useRef(false);
  const gliderAnimRef = useRef<Animation | null>(null);
  const barAnimRef = useRef<Animation | null>(null);

  useLayoutEffect(() => {
    const container = containerRef.current;
    const glider = gliderRef.current;
    if (!container || !glider || typeof container.querySelector !== 'function') return;

    const bar = barRef.current;
    const reducedMotion =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches;

    const syncPosition = (allowSpring: boolean) => {
      const target = activeKey == null ? null : container.querySelector<HTMLElement>(activeSelector);
      if (!target) {
        gliderAnimRef.current?.cancel();
        barAnimRef.current?.cancel();
        glider.style.opacity = '0';
        wasVisibleRef.current = false;
        prevKeyRef.current = activeKey;
        return;
      }

      const next = measureRelativeBox(container, target);
      if (!next) {
        glider.style.opacity = '0';
        wasVisibleRef.current = false;
        return;
      }

      // Capture live visual position before cancelling in-flight animation so rapid switches never snap.
      let from = prevBoxRef.current;
      if (gliderAnimRef.current && wasVisibleRef.current) {
        const live = measureRelativeBox(container, glider);
        if (live) from = live;
      }

      gliderAnimRef.current?.cancel();
      gliderAnimRef.current = null;
      barAnimRef.current?.cancel();
      barAnimRef.current = null;

      const keyChanged = prevKeyRef.current !== undefined && prevKeyRef.current !== activeKey;
      const shouldAnimate =
        allowSpring &&
        !reducedMotion &&
        wasVisibleRef.current &&
        keyChanged &&
        from !== null &&
        typeof glider.animate === 'function' &&
        (Math.abs(next.x - from.x) > 0.5 ||
          Math.abs(next.y - from.y) > 0.5 ||
          Math.abs(next.width - from.width) > 0.5 ||
          Math.abs(next.height - from.height) > 0.5);

      applyBoxStyles(glider, next, true);
      prevBoxRef.current = next;
      prevKeyRef.current = activeKey;
      wasVisibleRef.current = true;

      if (!shouldAnimate || !from) return;

      const dx = next.x - from.x;
      const dy = next.y - from.y;

      if (axis === 'vertical') {
        const travel = Math.abs(dy);
        const dir = Math.sign(dy) || 1;
        const stretchY = 1 + Math.min(0.22, (travel / 240) * 0.2);
        const squeezeX = 1 - (stretchY - 1) * 0.14;
        const overshootY = dir * Math.min(4.5, Math.max(1.8, travel * 0.036));
        const settleCompressY = 1 - Math.min(0.045, (stretchY - 1) * 0.22);

        gliderAnimRef.current = glider.animate(
          [
            {
              transform: `translate3d(${from.x}px, ${from.y}px, 0) scale(1, 1)`,
              width: `${from.width}px`,
              height: `${from.height}px`,
            },
            {
              offset: 0.36,
              transform: `translate3d(${from.x + dx * 0.6}px, ${from.y + dy * 0.62}px, 0) scale(${squeezeX.toFixed(3)}, ${stretchY.toFixed(3)})`,
              width: `${(from.width + next.width) / 2}px`,
              height: `${(from.height + next.height) / 2}px`,
            },
            {
              offset: 0.74,
              transform: `translate3d(${next.x}px, ${next.y + overshootY}px, 0) scale(${(2 - squeezeX * 0.5 - 0.5).toFixed(3)}, ${settleCompressY.toFixed(3)})`,
              width: `${next.width}px`,
              height: `${next.height}px`,
            },
            {
              offset: 0.9,
              transform: `translate3d(${next.x}px, ${next.y - overshootY * 0.22}px, 0) scale(1, 1.014)`,
              width: `${next.width}px`,
              height: `${next.height}px`,
            },
            {
              transform: `translate3d(${next.x}px, ${next.y}px, 0) scale(1, 1)`,
              width: `${next.width}px`,
              height: `${next.height}px`,
            },
          ],
          {
            duration: Math.min(430, Math.max(310, 290 + travel * 0.32)),
            easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
          },
        );

        if (bar && typeof bar.animate === 'function') {
          const barStretch = 1 + Math.min(0.62, (travel / 200) * 0.52);
          barAnimRef.current = bar.animate(
            [
              { transform: 'translateY(-50%) scaleY(1)' },
              { offset: 0.34, transform: `translateY(${-50 - dir * 10}%) scaleY(${barStretch.toFixed(3)})` },
              { offset: 0.74, transform: `translateY(${-50 + dir * 6}%) scaleY(0.82)` },
              { offset: 0.9, transform: 'translateY(-50%) scaleY(1.06)' },
              { transform: 'translateY(-50%) scaleY(1)' },
            ],
            {
              duration: Math.min(450, Math.max(330, 310 + travel * 0.32)),
              easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
            },
          );
        }
      } else {
        const travel = Math.abs(dx);
        const dir = Math.sign(dx) || 1;
        const stretchX = 1 + Math.min(0.16, (travel / 200) * 0.15);
        const squeezeY = 1 - (stretchX - 1) * 0.18;
        const overshootX = dir * Math.min(3.8, Math.max(1.5, travel * 0.032));
        const settleCompressX = 1 - Math.min(0.038, (stretchX - 1) * 0.22);

        gliderAnimRef.current = glider.animate(
          [
            {
              transform: `translate3d(${from.x}px, ${from.y}px, 0) scale(1, 1)`,
              width: `${from.width}px`,
              height: `${from.height}px`,
            },
            {
              offset: 0.36,
              transform: `translate3d(${from.x + dx * 0.62}px, ${from.y + dy * 0.6}px, 0) scale(${stretchX.toFixed(3)}, ${squeezeY.toFixed(3)})`,
              width: `${from.width + (next.width - from.width) * 0.65}px`,
              height: `${next.height}px`,
            },
            {
              offset: 0.75,
              transform: `translate3d(${next.x + overshootX}px, ${next.y}px, 0) scale(${settleCompressX.toFixed(3)}, 1.02)`,
              width: `${next.width}px`,
              height: `${next.height}px`,
            },
            {
              offset: 0.9,
              transform: `translate3d(${next.x - overshootX * 0.2}px, ${next.y}px, 0) scale(1.01, 1)`,
              width: `${next.width}px`,
              height: `${next.height}px`,
            },
            {
              transform: `translate3d(${next.x}px, ${next.y}px, 0) scale(1, 1)`,
              width: `${next.width}px`,
              height: `${next.height}px`,
            },
          ],
          {
            duration: Math.min(400, Math.max(290, 275 + travel * 0.3)),
            easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
          },
        );
      }

      // Subtle spring pop on the newly selected icon, if any.
      const icon = target.querySelector<SVGElement>('svg');
      if (icon && typeof icon.animate === 'function') {
        icon.animate(
          [
            { transform: 'scale(0.88)' },
            { offset: 0.55, transform: 'scale(1.16)' },
            { transform: 'scale(1)' },
          ],
          { duration: 320, easing: 'cubic-bezier(0.34, 1.56, 0.64, 1)' },
        );
      }
    };

    syncPosition(true);

    let disposed = false;
    if (typeof document !== 'undefined' && document.fonts && typeof document.fonts.ready?.then === 'function') {
      void document.fonts.ready.then(() => {
        if (!disposed && (!gliderAnimRef.current || gliderAnimRef.current.playState !== 'running')) {
          syncPosition(false);
        }
      });
    }

    if (typeof ResizeObserver === 'undefined') {
      return () => { disposed = true; };
    }
    let rafId = 0;
    const observer = new ResizeObserver(() => {
      cancelAnimationFrame(rafId);
      rafId = requestAnimationFrame(() => {
        if (!disposed && (!gliderAnimRef.current || gliderAnimRef.current.playState !== 'running')) {
          syncPosition(false);
        }
      });
    });
    observer.observe(container);
    const activeTarget = activeKey == null ? null : container.querySelector<HTMLElement>(activeSelector);
    if (activeTarget) observer.observe(activeTarget);

    return () => {
      disposed = true;
      cancelAnimationFrame(rafId);
      observer.disconnect();
    };
  }, [activeKey, activeSelector, axis, layoutSignature]);

  return { containerRef, gliderRef, barRef };
}
