import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

/** A language event takes precedence over any pending initial preference read. */
export function synchronizeWindowLanguage(
  changeLanguage: (language: string) => Promise<unknown>,
  { readInitial = true } = {},
) {
  let disposed = false;
  let received = false;
  let unlisten: (() => void) | undefined;
  const ready = (async () => {
    try {
      const cleanup = await listen<{ language: string }>('config:language-changed', event => {
        const language = event.payload?.language;
        if (disposed || typeof language !== 'string' || !language) return;
        received = true;
        void changeLanguage(language).catch(console.warn);
      });
      if (disposed) { cleanup(); return; }
      unlisten = cleanup;
    } catch (error) {
      console.warn(error);
    }
    if (disposed || received || !readInitial) return;
    const language = await invoke<string | null>('get_config', { key: 'base.language' });
    if (!disposed && !received && typeof language === 'string' && language) await changeLanguage(language);
  })().catch(console.warn);
  return {
    ready,
    dispose: () => { disposed = true; unlisten?.(); unlisten = undefined; },
  };
}
