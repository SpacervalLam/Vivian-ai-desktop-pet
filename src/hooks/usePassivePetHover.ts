import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { positioningCoordinator as coordinator } from './positioningCoordinator';

type HoverPhase = 'idle' | 'hovered' | 'ready';

export function usePassivePetHover(canMove: boolean): boolean {
  const [hovered, setHovered] = useState(false);
  const canMoveRef = useRef(canMove);
  useEffect(() => { canMoveRef.current = canMove; }, [canMove]);

  useEffect(() => {
    const win = getCurrentWindow();
    let disposed = false;
    let phase: HoverPhase = 'idle';
    let receivedEvent = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    let unlisten: (() => void) | undefined;

    const tryMove = async () => {
      retry = undefined;
      if (disposed || phase !== 'ready') return;
      if (canMoveRef.current && !coordinator.dragInFlight && !coordinator.fullscreenInFlight &&
          !coordinator.fullscreenHidden && !coordinator.ambientMoveInFlight && !coordinator.fleeInFlight &&
          !coordinator.physicsInFlight && !coordinator.smartPositioningInFlight) {
        coordinator.smartPositioningInFlight = true;
        try {
          if (await invoke<boolean>('move_pet_away_from_cursor')) return;
        } catch {
          // 窗口可能正在关闭。
        } finally {
          coordinator.smartPositioningInFlight = false;
        }
      }
      if (!disposed && phase === 'ready') retry = setTimeout(() => void tryMove(), 200);
    };

    const apply = (next: HoverPhase) => {
      if (phase === next) return;
      phase = next;
      setHovered(next !== 'idle');
      clearTimeout(retry);
      if (next === 'ready') void tryMove();
    };

    void win.listen<HoverPhase>('pet:passive-hover', event => {
      if (disposed) return;
      receivedEvent = true;
      apply(event.payload);
    }).then(off => {
      if (disposed) { off(); return; }
      unlisten = off;
      return invoke<HoverPhase>('pet_passive_hover').then(current => {
        if (!disposed && !receivedEvent) apply(current);
      });
    }).catch(() => {});

    return () => {
      disposed = true;
      clearTimeout(retry);
      unlisten?.();
    };
  }, []);

  return hovered;
}
