import { invoke } from '@tauri-apps/api/core';
import { emit } from '@tauri-apps/api/event';

/** Serialize the settings window's writes and publish only the latest saved choice. */
export function createLanguagePreference() {
  let revision = 0;
  let pending = Promise.resolve();

  function save(language: string) {
    const ticket = ++revision;
    const write = pending.then(async () => {
      if (ticket !== revision) return;
      await invoke('set_config', { key: 'base.language', value: language });
      if (ticket !== revision) return;
      await invoke('save_config');
      if (ticket === revision) await emit('config:language-changed', { language });
    });
    // The caller handles this failure. A later choice must still reach disk.
    pending = write.catch(() => {});
    return write;
  }

  return { save, flush: () => pending };
}
