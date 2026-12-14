import { useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';

let pending = Promise.resolve();
let desired = false;
let sent: boolean | undefined;

function publish(active: boolean, renew = false) {
  desired = active;
  pending = pending.then(async () => {
    const next = desired;
    if (sent === next && !(renew && next)) return;
    await invoke('set_companion_chat_input', { active: next });
    sent = next;
  }).catch(() => { sent = undefined; });
}

export function useCompanionChatInput(editing: boolean, recording: boolean) {
  useEffect(() => {
    const active = () => recording || (editing && !document.hidden && document.hasFocus());
    const sync = () => publish(active());
    sync();
    const timer = window.setInterval(() => publish(active(), true), 2500);
    window.addEventListener('focus', sync);
    window.addEventListener('blur', sync);
    document.addEventListener('visibilitychange', sync);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener('focus', sync);
      window.removeEventListener('blur', sync);
      document.removeEventListener('visibilitychange', sync);
      publish(false);
    };
  }, [editing, recording]);
}
