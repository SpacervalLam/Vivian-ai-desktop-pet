import { useEffect, useRef, useState, type RefObject } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { DesktopPhysics, petFootprint, petBody, ceilingDizzyMs, type PetContactResult, type TerrainRect, type TerrainWorld } from '../chibi/desktopPhysics';
import { positioningCoordinator as coordinator } from './positioningCoordinator';

/** A single serialized movement loop; user input and hiding always take precedence. */
export function useDesktopPhysics(enabled: boolean, layer: RefObject<HTMLDivElement>) {
  const [airborne, setAirborne] = useState(false);
  const [jumping, setJumping] = useState(false);
  const [error, setError] = useState(false);
  const releaseRef = useRef<{ vx: number; vy: number; session_id?: string } | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let cancelled = false, held = false, paused = true, frameAt = performance.now(), sampledAt = 0;
    let engine: DesktopPhysics | null = null;
    let contactSession: string | null = null;
    let peers: { label: string; position: [number, number]; size: [number, number] }[] = [];
    let peerBodies: TerrainRect[] = [];
    let windowHeight = 0;
    let pendingJump:
      | { kind: 'roof'; roofId: string; canStart: () => boolean }
      | { kind: 'hop'; supportId: string; targetX: number; heightRatio: number; canStart: () => boolean }
      | null = null;
    let offset = { left: 0, top: 0 };
    let timer: number | undefined;
    const unlisteners: UnlistenFn[] = [];
    let animation: Animation | undefined;
    let lastAirborne = false;
    let lastJumping = false;
    let dragSessionId: string | undefined;
    let lastPosition: { x: number; y: number } | null = null;
    // 同伴碰撞上报去抖：一次接触会连续好几帧，只让角色"知道"一次。
    let lastPeerBumpAt = -Infinity;
    let landed = false;
    const win = getCurrentWindow();
    coordinator.physicsEnabled = true;
    coordinator.abortSmartMove?.();
    const busy = () => cancelled || held || coordinator.gameMode || coordinator.dragInFlight || coordinator.fullscreenHidden ||
      coordinator.fullscreenInFlight || coordinator.fleeInFlight || coordinator.smartPositioningInFlight ||
      coordinator.peerConversationInProgress;
    const clearJumpRequest = () => {
      if (!pendingJump) return;
      pendingJump = null;
      coordinator.physicsInFlight = false;
    };
    coordinator.roamJump = {
      find: () => {
        if (busy() || coordinator.physicsInFlight || releaseRef.current) return null;
        const plan = engine?.planJump(windowHeight, peerBodies);
        return plan ? { roofId: plan.roofId, targetX: plan.targetX - offset.left } : null;
      },
      request: (roofId, canStart) => {
        if (!engine || busy() || coordinator.physicsInFlight || releaseRef.current || !canStart()) return false;
        pendingJump = { kind: 'roof', roofId, canStart };
        coordinator.physicsInFlight = true;
        return true;
      },
      findHop: (direction, inPlace) => {
        if (busy() || coordinator.physicsInFlight || releaseRef.current) return null;
        const heightRatio = 0.14 + Math.random() * 0.12;
        const distanceRatio = 0.45 + Math.random() * 0.55;
        const plan = engine?.planHop(windowHeight, peerBodies, { direction, inPlace, heightRatio, distanceRatio });
        return plan ? { supportId: plan.roofId, targetX: plan.targetX - offset.left, heightRatio } : null;
      },
      requestHop: (hop, canStart) => {
        if (!engine || busy() || coordinator.physicsInFlight || releaseRef.current || !canStart() || engine.support !== hop.supportId) return false;
        pendingJump = { kind: 'hop', ...hop, canStart };
        coordinator.physicsInFlight = true;
        return true;
      },
    };
    const stopContacts = async () => {
      if (!contactSession) return;
      const session = contactSession;
      contactSession = null;
      await invoke('sync_desktop_pet_contacts', { session, frame: null, peers: [] }).catch(() => {});
    };
    const begin = (event: MouseEvent) => {
      if (event.button !== 0 || !event.ctrlKey) return;
      held = true; clearJumpRequest(); dragSessionId = undefined; coordinator.physicsInFlight = false;
    };
    const end = () => { held = false; };
    window.addEventListener('mousedown', begin, true);
    window.addEventListener('mouseup', end, true);
    window.addEventListener('blur', end);
    // Release momentum belongs only to this pet window, never to the other character.
    const watch = (name: string, handler: (payload: unknown) => void) => {
      void win.listen(name, event => handler(event.payload))
        .then(fn => { if (cancelled) fn(); else unlisteners.push(fn); })
        .catch(() => {});
    };
    watch('drag:released', payload => {
      clearJumpRequest();
      const release = payload as { vx: number; vy: number; session_id?: string };
      releaseRef.current = release;
      paused = true;
      held = false;
    });
    // A mouseup that lands outside the transparent WebView never reaches the DOM
    // listener, leaving `held` true forever and silently freezing gravity. Both
    // the native drag watchdog and an edge-dock hand-off are authoritative ends.
    watch('drag:cancelled', () => { held = false; });
    watch('pet:ctrl-released', end);
    watch('pet:cursor-avoided', () => { paused = true; lastPosition = null; });
    watch('dock:changed', () => { held = false; });
    const tick = async () => {
      try {
        if (busy() || !await win.isVisible()) {
          clearJumpRequest();
          if (lastJumping) { lastJumping = false; setJumping(false); }
          if (coordinator.peerConversationInProgress && lastAirborne) {
            lastAirborne = false;
            coordinator.physicsInFlight = false;
            setAirborne(false);
            layer.current?.style.setProperty('--physics-lean', '0deg');
          }
          await stopContacts();
          paused = true; lastPosition = null; frameAt = performance.now(); return;
        }
        const now = performance.now();
        const jumpRequest = pendingJump;
        if (!engine || paused || jumpRequest || now - sampledAt >= 100) {
          const [position, size, scale, raw] = await Promise.all([
            win.outerPosition(), win.outerSize(), win.scaleFactor(), invoke<TerrainWorld>('get_desktop_terrain'),
          ]);
          if (busy()) { clearJumpRequest(); await stopContacts(); paused = true; return; }
          const world: TerrainWorld = {
            floors: raw.floors,
            windows: raw.windows.filter(rect => !rect.pet),
          };
          peerBodies = [];
          peers = raw.windows.flatMap(rect => {
            if (!rect.pet || rect.pet === win.label) return [];
            const body = petBody(rect);
            peerBodies.push(body);
            return [{ label: rect.pet, position: [body.x, body.y], size: [body.width, body.height] }];
          });
          windowHeight = size.height;
          if (!world.floors.length) throw new Error('No desktop work area');
          if (coordinator.ambientMoveInFlight && engine) {
            await stopContacts();
            if (busy()) { paused = true; return; }
            const support = engine.support;
            const old = [...engine.world.windows, ...engine.world.floors].find(rect => rect.id === support);
            const next = [...world.windows, ...world.floors].find(rect => rect.id === support);
            if (!old || !next || old.x !== next.x || old.y !== next.y || old.width !== next.width || old.height !== next.height || !engine.hasVisibleSupport(world, position.x + offset.left)) {
              coordinator.physicsInFlight = true;
            }
            // Cancel walking before taking over a changed platform; never issue competing writes.
            paused = true; frameAt = performance.now(); return;
          }
          const footprint = petFootprint(size.width, size.height);
          offset = footprint;
          const body = { id: win.label, x: position.x + offset.left, y: position.y + offset.top,
            width: footprint.width, height: footprint.height };
          if (!engine || paused || engine.scale !== scale || engine.body.width !== body.width || engine.body.height !== body.height || engine.windowTopOffset !== offset.top) {
            await stopContacts();
            if (busy()) { paused = true; return; }
            const priorEnclosure = engine?.enclosure;
            engine = new DesktopPhysics(body, scale, offset.top);
            engine.updateWorld(world, .1);
            const release = releaseRef.current;
            dragSessionId = release?.session_id;
            if (release) engine.release(release.vx, release.vy);
            else if (priorEnclosure && world.windows.some(rect => rect.id === priorEnclosure && rect.landable !== false && rect.width > body.width + 8 * scale && rect.height > body.height + 8 * scale)) engine.enclosure = priorEnclosure;
            landed = false;
            releaseRef.current = null;
            paused = false;
          } else {
            // Grounded frontend walking is allowed to change x, but never receives a second writer.
            if (!engine.jumping) engine.body.x = body.x;
            engine.updateWorld(world, (now - sampledAt) / 1000);
            if (coordinator.ambientMoveInFlight) {
              if (Math.abs(engine.body.y - body.y) > 3 * scale || !engine.lane) coordinator.physicsInFlight = true;
            }
          }
          sampledAt = performance.now();
          setError(false);
        }
        if (!engine) return;
        if (busy() || releaseRef.current || coordinator.ambientMoveInFlight) {
          clearJumpRequest();
          await stopContacts(); frameAt = performance.now(); paused = true; return;
        }
        const stepAt = performance.now();
        const seconds = (stepAt - frameAt) / 1000;
        const previous: [number, number] = [engine.body.x, engine.body.y];
        const result = engine.step(seconds);
        frameAt = stepAt;
        let contact: PetContactResult | null = null;
        const terrainY = engine.body.y;
        if (peers.length) {
          contactSession ??= crypto.randomUUID();
          contact = await invoke<PetContactResult | null>('sync_desktop_pet_contacts', {
            session: contactSession, frame: engine.contactFrame(previous, seconds), peers,
          });
          if (contact) engine.applyContact(contact);
        } else {
          await stopContacts();
        }
        if (busy() || releaseRef.current || coordinator.ambientMoveInFlight) { clearJumpRequest(); await stopContacts(); paused = true; return; }
        let jumped = false;
        if (jumpRequest && jumpRequest === pendingJump) {
          pendingJump = null;
          const plan = !jumpRequest.canStart() ? null
            : jumpRequest.kind === 'roof'
              ? engine.planJump(windowHeight, peerBodies, jumpRequest.roofId)
              : engine.support === jumpRequest.supportId
                ? engine.planHop(windowHeight, peerBodies, {
                    targetX: jumpRequest.targetX + offset.left,
                    heightRatio: jumpRequest.heightRatio,
                    inPlace: Math.abs(jumpRequest.targetX + offset.left - engine.body.x) <= 0.5,
                  })
                : null;
          if (plan) {
            engine.startJump(plan);
            dragSessionId = undefined;
            jumped = true;
          }
        }
        const isAirborne = engine.airborne;
        coordinator.physicsInFlight = isAirborne || pendingJump !== null;
        const lane = engine.lane;
        coordinator.physicsLane = lane ? { minX: lane.minX - offset.left, maxX: lane.maxX - offset.left } : null;
        if (isAirborne !== lastAirborne) { lastAirborne = isAirborne; setAirborne(isAirborne); }
        if (engine.jumping !== lastJumping) { lastJumping = engine.jumping; setJumping(lastJumping); }
        const peerImpact = contact && contact.impact >= result.impact ? contact : null;
        const bottomHit = peerImpact
          ? peerImpact.bottomImpact && peerImpact.impact > 120 * engine.scale
          : engine.body.y >= terrainY && result.bottomImpact > 120 * engine.scale;
        const wasLanded = landed;
        // Play once on initial contact, including the rebound before settling.
        if (bottomHit && !landed) {
          landed = true;
          void win.emitTo(win.label, 'drag:land', { character_id: win.label }).catch(() => {});
        }
        if (!isAirborne && !bottomHit) landed = false;
        const ceilingImpact = bottomHit || engine.body.y > terrainY ? 0 : result.ceilingImpact;
        const dizzyMs = ceilingDizzyMs(ceilingImpact, engine.scale);
        if (dizzyMs !== null) {
          void win.emitTo(win.label, 'drag:dizzy', {
            duration_ms: dizzyMs, reason: dragSessionId ? 'edge_bounce' : 'physics_bounce',
            impact: ceilingImpact / (1000 * engine.scale),
            session_id: dragSessionId,
          }).catch(() => {});
        }
        if (!isAirborne) dragSessionId = undefined;
        const position = { x: Math.round(engine.body.x - offset.left), y: Math.round(engine.body.y - offset.top) };
        if (!lastPosition || position.x !== lastPosition.x || position.y !== lastPosition.y) {
          await invoke('set_window_position', position);
          if (cancelled) return;
          lastPosition = position;
        }
        layer.current?.style.setProperty('--physics-lean', `${isAirborne ? Math.max(-12, Math.min(12, engine.vx / (100 * engine.scale))) : 0}deg`);
        // Keep the social event for both pets, including the one landing on its peer.
        if (peerImpact?.peer && peerImpact.impact > 120 * engine.scale) {
          const bumpAt = performance.now();
          if (bumpAt - lastPeerBumpAt > 1200) {
            lastPeerBumpAt = bumpAt;
            void invoke('peer_proximity_event', {
              characterId: win.label, peerId: peerImpact.peer, kind: 'bump',
            }).catch(() => {});
            if (!peerImpact.bottomImpact) {
              void win.emitTo(win.label, 'drag:dizzy', {
                duration_ms: 1200,
                reason: 'peer_bump',
                impact: peerImpact.impact / (1000 * engine.scale),
              }).catch(() => {});
            }
          }
        }
        const impact = peerImpact?.impact ?? result.impact;
        const canAnimate = layer.current && !window.matchMedia('(prefers-reduced-motion: reduce)').matches;
        if (jumped && canAnimate) {
          animation?.cancel();
          animation = layer.current!.animate([
            { transform: 'scale(1.06, .91)', offset: 0 },
            { transform: 'scale(.93, 1.07)', offset: .35 },
            { transform: 'scale(1, 1)', offset: 1 },
          ], { duration: 220, easing: 'ease-out' });
        } else if (impact > (peerImpact ? 220 : 180) * engine.scale && canAnimate) {
          animation?.cancel();
          animation = layer.current!.animate(peerImpact ? [
            { transform: 'scale(1, 1)' },
            { transform: peerImpact.horizontal ? 'scale(.94, 1.03)' : 'scale(1.03, .94)', offset: .25 },
            { transform: 'scale(1, 1)' },
          ] : [
            { transform: 'scale(1, 1)' }, { transform: 'scale(1.1, .86)', offset: .2 },
            { transform: 'scale(.96, 1.04)', offset: .6 }, { transform: 'scale(1, 1)' },
          ], { duration: peerImpact ? 200 : 360, easing: 'ease-out' });
        } else if (!peerImpact && bottomHit && !wasLanded && canAnimate) {
          animation?.cancel();
          animation = layer.current!.animate([
            { transform: 'scale(1, 1)' },
            { transform: 'scale(1.06, .92)', offset: .25 },
            { transform: 'scale(1, 1)' },
          ], { duration: 180, easing: 'ease-out' });
        }
      } catch {
        if (cancelled) return;
        clearJumpRequest();
        if (lastJumping) { lastJumping = false; setJumping(false); }
        await stopContacts();
        if (cancelled) return;
        paused = true;
        coordinator.physicsInFlight = false;
        coordinator.physicsLane = null;
        setError(true);
      } finally {
        if (!cancelled) timer = window.setTimeout(() => void tick(), paused ? 150 : 16);
      }
    };
    void tick();
    return () => {
      cancelled = true;
      clearJumpRequest();
      coordinator.roamJump = null;
      void stopContacts();
      if (timer !== undefined) window.clearTimeout(timer);
      unlisteners.forEach(fn => fn()); animation?.cancel(); releaseRef.current = null;
      layer.current?.style.removeProperty('--physics-lean');
      window.removeEventListener('mousedown', begin, true);
      window.removeEventListener('mouseup', end, true);
      window.removeEventListener('blur', end);
      coordinator.physicsEnabled = false; coordinator.physicsInFlight = false; coordinator.physicsLane = null;
      setAirborne(false); setJumping(false); setError(false);
    };
  }, [enabled, layer]);
  return { airborne, jumping, error };
}
