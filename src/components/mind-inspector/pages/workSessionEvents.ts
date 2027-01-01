type Current = () => boolean;
type Listen = (name: string, callback: (payload: unknown) => void) => Promise<() => void>;
type SessionEvent = { session_id: string; [key: string]: unknown };
type SessionHandler = (event: SessionEvent, current: Current) => void;

export function workSessionEvents(
  listen: Listen,
  owner: { active: () => string | null; selection: () => number; deleted: (id: string) => boolean },
  report: (error: string) => void,
) {
  let disposed = false;
  let inputEpoch = 0;
  const subscriptions: Array<() => void> = [];
  function remove(off: () => void) {
    try { off(); } catch (error) { console.warn('工作台事件退订失败', error); }
  }
  function on(name: string, handler: (payload: unknown) => void) {
    // Start all registrations independently. One unavailable event must not
    // prevent turn completion, permissions or tool feedback from being wired.
    void (async () => {
      try {
        const off = await listen(name, payload => { if (!disposed) handler(payload); });
        if (disposed) remove(off);
        else subscriptions.push(off);
      } catch (error) {
        if (!disposed) report(`${name}: ${error}`);
      }
    })();
  }
  function session(name: string, handler: SessionHandler) {
    on(name, payload => {
      if (!payload || typeof payload !== 'object') return;
      const event = payload as SessionEvent;
      const id = event.session_id;
      if (typeof id !== 'string' || !id || owner.deleted(id)) return;
      if (name === 'coding:companion_instruction' && (typeof event.content !== 'string' || !event.content.trim())) return;
      if (name === 'coding:thinking' || name === 'coding:user_message' || name === 'coding:turn_done') {
        if (id === owner.active()) inputEpoch++;
      }
      const epoch = inputEpoch;
      const selection = owner.selection();
      handler(event, () => !disposed && id === owner.active() && !owner.deleted(id)
        && selection === owner.selection() && epoch === inputEpoch);
    });
  }
  function active(name: string, handler: SessionHandler) {
    session(name, (event, current) => { if (current()) handler(event, current); });
  }
  function dispose() {
    disposed = true;
    subscriptions.splice(0).forEach(remove);
  }
  return { on, session, active, dispose, live: () => !disposed };
}

export async function refreshCompletedTurn<T extends { session_id: string }>(
  sessionId: string, current: Current,
  refresh: () => Promise<unknown>, load: (id: string) => Promise<T[]>,
  apply: (row: T) => void,
) {
  await refresh();
  if (!current()) return;
  const [session] = await load(sessionId);
  if (current() && session?.session_id === sessionId) apply(session);
}

export type SubagentRun = { sessionId: string; depth: number; task: string };

export function updateSubagents(runs: Map<string, SubagentRun>, event: SessionEvent) {
  const depth = typeof event.depth === 'number' ? event.depth : 1;
  const run = typeof event.run_id === 'string' && event.run_id ? event.run_id : depth;
  const key = JSON.stringify([event.session_id, run]);
  if (event.phase === 'started') {
    const task = typeof event.task === 'string' ? event.task : '';
    return new Map(runs).set(key, { sessionId: event.session_id, depth, task });
  }
  if ((event.phase !== 'finished' && event.phase !== 'interrupted') || !runs.has(key)) return runs;
  const next = new Map(runs);
  next.delete(key);
  return next;
}
