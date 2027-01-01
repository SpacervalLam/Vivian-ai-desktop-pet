import { useCallback, useLayoutEffect, useRef, useState } from 'react';
import { SnowShelf } from './composerSnowPhysics';

interface Departure {
  session: string;
  card: DOMRect;
  dock?: HTMLElement;
  dockHeight: number;
  bankWidth: number;
}

// The empty view scrolls with the welcome page. After the first send, the
// composer lives outside that scroll port. Measure both in viewport coordinates.
export function useComposerLanding(session: string | null, visible: boolean) {
  const [shelf, setShelf] = useState(() => new SnowShelf());
  const cardRef = useRef<HTMLDivElement>(null);
  const [departure, setDeparture] = useState<Departure>();

  const resetSnow = useCallback(() => {
    setDeparture(undefined);
    setShelf(new SnowShelf());
  }, []);

  const prepareLanding = useCallback((id: string) => {
    const card = cardRef.current;
    if (!card?.closest('.codex-empty') || !card.offsetWidth ||
        window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    const dock = card.parentElement?.querySelector<HTMLElement>('.ced-dock');
    setDeparture({
      session: id, card: card.getBoundingClientRect(),
      dock: dock?.cloneNode(true) as HTMLElement | undefined,
      dockHeight: dock?.getBoundingClientRect().height ?? 0,
      bankWidth: card.parentElement?.querySelector('.composer-snow-bank')?.getBoundingClientRect().width ?? 0,
    });
  }, []);

  useLayoutEffect(() => {
    const from = departure;
    if (!from) return;
    const card = cardRef.current;
    const group = card?.closest<HTMLElement>('.composer-landing');
    if (!visible || session !== from.session || !card || !group || !card.offsetWidth) {
      setDeparture(undefined);
      return;
    }
    const to = card.getBoundingClientRect();
    const dx = from.card.left + from.card.width / 2 - to.left - to.width / 2;
    const dy = from.card.top - to.top;
    const duration = 540;
    const slide = group.animate([
      { transform: `translate(${dx}px, ${dy}px) scaleX(${from.card.width / to.width})` },
      { transform: 'none' },
    ], { duration, easing: 'cubic-bezier(.36,.08,.2,1)' });
    slide.onfinish = () => setDeparture(undefined);

    const dock = from.dock;
    const snow = group.querySelector<HTMLElement>('.composer-snow');
    const animations = [slide];
    if (dock && snow) {
      // Keep just the old bar's appearance. The live menus and event handlers
      // have already unmounted, and the card clips the bar as it slides under.
      dock.inert = true;
      dock.setAttribute('aria-hidden', 'true');
      dock.querySelectorAll('.ced-popover').forEach(node => node.remove());
      group.prepend(dock);
      const raised = `translateY(-${from.dockHeight}px)`;
      const retract = { duration, easing: 'cubic-bezier(.45,0,.24,1)' };
      const bar = dock.animate([{ transform: raised }, { transform: 'none' }], retract);
      // Follow the dock without widening in mid-air. Let the ends spread
      // only when the bank reaches the rounded shoulders of the card.
      const width = snow.clientWidth - 24; // SVG has 12px of padding at either end.
      const initial = width && from.bankWidth ? from.bankWidth * to.width / (width * from.card.width) : 1;
      animations.push(bar, snow.animate([
        { transform: raised }, { transform: 'none' },
      ], retract), snow.animate([
        { scale: `${initial} 1` }, { scale: '1 1' },
      ], { delay: 300, duration: duration - 300, fill: 'backwards', easing: 'ease-in-out' }));
    }
    return () => {
      slide.onfinish = null;
      animations.forEach(animation => animation.cancel());
      dock?.remove();
    };
  }, [session, departure, visible]);

  return { shelf, cardRef, prepareLanding, resetSnow, landing: departure?.session === session };
}
