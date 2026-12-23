import { useEffect, useLayoutEffect, useRef } from 'react';

type Shortcut = 'sidebar' | 'palette' | 'file' | 'create' | 'review' | 'attention' | 'terminal';

function shortcut(event: KeyboardEvent): Shortcut | undefined {
  if (event.defaultPrevented || event.isComposing || event.keyCode === 229
    || !(event.ctrlKey || event.metaKey) || event.getModifierState('AltGraph')) return;
  const target = event.target;
  if (target instanceof Element && target.closest('.codex-terminal-pane,.xterm,.codex-preview-body,.cm-editor,.monaco-editor,dialog,[role="dialog"],[role="alertdialog"]')) return;
  if (document.querySelector('dialog[open],[aria-modal="true"]:not([aria-hidden="true"])')) return;
  const key = event.key.toLowerCase();
  if (event.altKey) return !event.shiftKey && key === 'a' ? 'attention' : undefined;
  if (event.shiftKey) return key === 'g' ? 'review' : key === 'p' ? 'palette' : undefined;
  switch (key) {
    case 'b': return 'sidebar';
    case 'k': return 'palette';
    case 'p': return 'file';
    case 'n': return 'create';
    case '`': return 'terminal';
  }
}

export function useWorkShortcuts(enabled: boolean, actions: Record<Shortcut, () => void>) {
  const latest = useRef(actions);
  useLayoutEffect(() => { latest.current = actions; });
  useEffect(() => {
    if (!enabled) return;
    const onKey = (event: KeyboardEvent) => {
      const action = shortcut(event);
      if (!action) return;
      event.preventDefault();
      if (!event.repeat) latest.current[action]();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [enabled]);
}
