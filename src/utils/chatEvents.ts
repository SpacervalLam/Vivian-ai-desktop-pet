import type { Event, listen, UnlistenFn } from '@tauri-apps/api/event';
import type { StickerRef } from '../types';

export type StreamEvent = { stream_id?: string; character_id?: string; channel?: string };
type ChatEvents = {
  'character:online_changed': unknown;
  'chat:user_message': StreamEvent & { content: string; timestamp: string };
  'chat:user_image': StreamEvent & { data_url: string; image_path: string; timestamp?: number | string };
  'chat:start': StreamEvent & { message: string; stream_id: string; source?: string };
  'chat:chunk': StreamEvent & { text: string };
  'chat:done': StreamEvent & {
    text: string;
    user_entry_id?: string;
    assistant_entry_id?: string;
    voice_message?: boolean;
    voice_audio_path?: string | null;
    voice_duration?: number | null;
    sticker?: StickerRef;
  };
  'chat:error': StreamEvent & { error: string };
  'chat:cancelled': StreamEvent;
  'chat:yielded': StreamEvent;
  'chat:waiting-ended': StreamEvent & { abandoned?: boolean };
};

/** Register in parallel. A failed listener must not disable terminal events,
 * and callbacks captured by an old window must go quiet immediately. */
export function createChatEventScope(register: typeof listen) {
  let disposed = false;
  const stops: UnlistenFn[] = [];
  async function release(stop: UnlistenFn) {
    try { await stop(); }
    catch (error) { console.warn('[ChatWindow] event cleanup failed', error); }
  }
  async function subscribe<T>(name: string, handle: (event: Event<T>) => void) {
    if (disposed) return;
    const stop = await register<T>(name, event => {
      if (!disposed) return handle(event);
    });
    if (disposed) void release(stop);
    else stops.push(stop);
  }
  function on<K extends keyof ChatEvents>(name: K, handle: (payload: ChatEvents[K]) => void) {
    void subscribe<ChatEvents[K]>(name, event => handle(event.payload)).catch(error => {
      if (!disposed) console.warn(`[ChatWindow] registration failed for ${name}`, error);
    });
  }
  function dispose() {
    disposed = true;
    for (const stop of stops.splice(0)) void release(stop);
  }
  return { on, subscribe, dispose };
}

export function watchCharacterChanges(register: typeof listen, refresh: () => void) {
  const scope = createChatEventScope(register);
  scope.on('character:online_changed', refresh);
  return scope.dispose;
}
