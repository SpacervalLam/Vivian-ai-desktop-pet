import { useEffect, useState, type RefObject } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import type { ModelRendererHandle } from '../components/ModelCanvas';
import { runSlide } from '../chibi/slideTrack';
import { guideLanding, type GuideFrame } from '../utils/guideLayout';
import { positioningCoordinator as motion } from './positioningCoordinator';

type Point = { x: number; y: number };
const wait = (ms: number) => new Promise<void>(resolve => window.setTimeout(resolve, ms));

// Fly the existing character window. The overlay owns only the arrow and text.
export function useGuideFlight(pet: RefObject<ModelRendererHandle | null>, available: boolean) {
  const [active, setActive] = useState(false);
  useEffect(() => {
    if (!available) { setActive(false); return; }
    const win = getCurrentWindow();
    let disposed = false;
    let current: GuideFrame | null = null;
    let running = false;
    let takenOver = false;
    const off: Array<() => void> = [];
    const interrupted = () => disposed || takenOver || motion.dragInFlight || motion.fleeInFlight ||
      motion.gameMode || motion.fullscreenHidden || motion.fullscreenInFlight || motion.peerConversationInProgress;
    const cancel = () => { current = null; };
    const fly = async (from: Point, to: Point, changed: () => boolean) => {
      const distance = Math.hypot(to.x - from.x, to.y - from.y);
      if (distance < 2) return;
      const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
      const stop = reduced ? null : await pet.current?.startVerticalMove();
      try {
        await runSlide({
          fromX: from.x, fromY: from.y, toX: to.x, toY: to.y,
          durationMs: reduced ? 0 : Math.min(1150, 410 + distance * .32),
          shouldAbort: () => interrupted() || changed(),
          apply: (x, y) => {
            const progress = Math.min(1, Math.hypot(x - from.x, y - from.y) / distance);
            const lift = Math.sin(progress * Math.PI) * Math.min(distance * .12, 68);
            return invoke('set_window_position', { x, y: Math.round(y - lift) });
          },
        });
      } finally { stop?.(); }
    };
    const run = async () => {
      if (running || interrupted()) return;
      running = true;
      setActive(true);
      motion.abortSmartMove?.();
      try {
        // Let React suspend roaming, gravity and cursor avoidance before sampling.
        await wait(70);
        for (let i = 0; i < 12 && (motion.smartPositioningInFlight || motion.ambientMoveInFlight); i++) await wait(40);
        if (!current || interrupted() || motion.smartPositioningInFlight || motion.ambientMoveInFlight || !await win.isVisible()) return;
        const [home, size, scale] = await Promise.all([win.outerPosition(), win.outerSize(), win.scaleFactor()]);
        const logical = { width: size.width / scale, height: size.height / scale };
        while (!interrupted()) {
          const frame: GuideFrame | null = current;
          const destination = frame ? guideLanding(frame, logical) : home;
          if (!destination) { cancel(); continue; }
          const position = await win.outerPosition();
          if (interrupted()) break;
          await fly(position, destination, () => current !== frame);
          if (!frame && !current) break;
          if (!frame || current !== frame || interrupted()) continue;
          pet.current?.focus(Math.sign(frame.target.x - destination.x - logical.width * frame.screen.scale / 2),
            Math.sign(frame.target.y - destination.y - logical.height * frame.screen.scale / 2));
          // A lost end event must not pin the pet indefinitely.
          const expiry = performance.now() + 16000;
          while (current === frame && !interrupted() && performance.now() < expiry) await wait(60);
          if (current === frame) cancel();
          pet.current?.focus(0, 0);
        }
      } finally {
        running = false;
        takenOver = false;
        current = null;
        if (!disposed) setActive(false);
      }
    };
    const register = (unlisten: () => void) => { if (disposed) unlisten(); else off.push(unlisten); };
    void win.listen<string>('desktop-guide:end', ({ payload }) => {
      if (current?.id === payload) cancel();
    }).then(register).catch(console.warn);
    void win.listen<GuideFrame>('desktop-guide:start', ({ payload }) => {
      if (payload.character !== win.label || interrupted()) return;
      current = payload;
      void run().catch(console.warn);
    }).then(register).catch(console.warn);
    // A user grab owns the current position, including during the return trip.
    const grab = (event: MouseEvent) => {
      if (event.ctrlKey && running) { takenOver = true; cancel(); }
    };
    window.addEventListener('mousedown', grab, true);
    return () => {
      disposed = true;
      cancel();
      window.removeEventListener('mousedown', grab, true);
      off.forEach(unlisten => unlisten());
    };
  }, [available, pet]);
  return active;
}
