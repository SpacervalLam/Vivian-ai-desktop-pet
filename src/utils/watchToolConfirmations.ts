import type { listen, emit } from '@tauri-apps/api/event';
import type { invoke } from '@tauri-apps/api/core';

/** 后端 tool:confirmation_request 事件载荷（原样转发给 toast 子窗口渲染三按钮确认卡片） */
export interface ToolConfirmPayload {
  request_id: number;
  tool: string;
  arguments: unknown;
  reason: string;
  risk_level: 'low' | 'medium' | 'high';
  char_id: string;
  allow_always_scope: 'persistent' | 'session' | 'task' | 'once';
}

interface ConfirmationOptions {
  listen: typeof listen;
  emit: typeof emit;
  invoke: typeof invoke;
  getCharacterId: () => string | null;
  safeUnlisten: (unlisten?: () => void) => void;
  ensureToastWindow: () => Promise<void>;
  pendingConfirmRef: { current: ToolConfirmPayload[] };
  completedConfirmRef: { current: Set<number> };
  toastReadyRef: { current: boolean };
  timers: Pick<Window, 'setInterval' | 'clearInterval'>;
}

/** The backend owns pending requests, including during toast window reloads. */
export function watchToolConfirmations({
  listen, emit, invoke, getCharacterId, safeUnlisten, ensureToastWindow,
  pendingConfirmRef, completedConfirmRef, toastReadyRef, timers,
}: ConfirmationOptions) {
  let disposed = false;
  let busy = false;
  const stops: Array<() => void> = [];
  const track = (stop: () => void) => {
    if (disposed) safeUnlisten(stop);
    else stops.push(stop);
  };
  const pending = (request: ToolConfirmPayload) => !disposed
    && (!request.char_id || request.char_id === getCharacterId())
    && !completedConfirmRef.current.has(request.request_id);

  async function register() {
    track(await listen<{ request_id: number }>('toast:confirm_done', ({ payload }) => {
      if (disposed) return;
      completedConfirmRef.current.add(payload.request_id);
      pendingConfirmRef.current = pendingConfirmRef.current.filter(p => p.request_id !== payload.request_id);
    }));
    if (disposed) return;
    track(await listen<ToolConfirmPayload>('tool:confirmation_request', ({ payload }) => {
      if (!pending(payload)) return;
      if (toastReadyRef.current) {
        void emit('toast:confirm', payload).catch(console.warn);
      } else {
        if (!pendingConfirmRef.current.some(p => p.request_id === payload.request_id)) {
          pendingConfirmRef.current.push(payload);
        }
        void ensureToastWindow().catch(console.warn);
      }
    }));
  }
  async function recover() {
    if (busy || disposed) return;
    busy = true;
    try {
      const requests = await invoke<ToolConfirmPayload[]>('get_pending_tool_confirmations');
      if (disposed) return;
      const mine = requests.filter(pending);
      pendingConfirmRef.current = mine;
      if (!mine.length) return;
      await ensureToastWindow();
      // toast:ready may already have drained the queue while the window opened.
      if (disposed || !toastReadyRef.current || pendingConfirmRef.current !== mine) return;
      pendingConfirmRef.current = [];
      for (const request of mine) {
        if (pending(request)) await emit('toast:confirm', request);
      }
    } catch (error) {
      console.warn('[ToolConfirm] pending request recovery failed', error);
    } finally {
      busy = false;
    }
  }

  void register().catch(console.warn);
  void recover();
  const timer = timers.setInterval(recover, 2000);
  return () => {
    disposed = true;
    timers.clearInterval(timer);
    for (const stop of stops.splice(0)) safeUnlisten(stop);
  };
}
