import { useLayoutEffect, useState, type RefObject } from 'react';

/** Anchor suggestion lists to the editor, even inside a narrow or scrolled workbench. */
export function useComposerPopup(anchor: RefObject<HTMLDivElement>, list: RefObject<HTMLDivElement>, widthHint?: number, enabled = true) {
  const [layout, setLayout] = useState<{ left: number; edge: number; width: number; height: number; above: boolean }>();

  useLayoutEffect(() => {
    const editor = anchor.current;
    if (!enabled || !editor) return;
    const place = () => {
      const rect = editor.getBoundingClientRect();
      const margin = 8;
      const width = Math.max(0, Math.min(widthHint ?? Math.min(480, Math.max(300, rect.width)), window.innerWidth - margin * 2));
      const aboveSpace = rect.top - margin * 2;
      const belowSpace = window.innerHeight - rect.bottom - margin * 2;
      const above = aboveSpace >= Math.min(360, belowSpace);
      const next = {
        left: Math.max(margin, Math.min(widthHint ? rect.left + (rect.width - width) / 2 : rect.left, window.innerWidth - width - margin)),
        edge: above ? window.innerHeight - rect.top + margin : rect.bottom + margin,
        width,
        height: Math.max(0, Math.min(420, above ? aboveSpace : belowSpace)),
        above,
      };
      setLayout(previous => previous && previous.left === next.left && previous.edge === next.edge &&
        previous.width === next.width && previous.height === next.height && previous.above === next.above ? previous : next);
    };
    place();
    const observer = new ResizeObserver(place);
    observer.observe(editor);
    window.addEventListener('resize', place);
    const onScroll = (event: Event) => {
      if (!(event.target instanceof Node && list.current?.contains(event.target))) place();
    };
    window.addEventListener('scroll', onScroll, true);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', onScroll, true);
    };
  }, [anchor, list, widthHint, enabled]);

  return layout;
}
