import type { ChatMessage } from '../components/chat/ChatBubble';

/** A locally queued or transcribed message can receive its own IPC echo. */
export function appendUserMessage(previous: ChatMessage[], row: ChatMessage): ChatMessage[] {
  if (!row.pendingStreamId) return [...previous, row];
  const index = previous.findIndex(m => m.role === 'user' && m.pendingStreamId === row.pendingStreamId);
  if (index < 0) return [...previous, row];
  if (!previous[index].queued) return previous;
  return previous.map((message, i) => i === index ? { ...message, queued: false } : message);
}

/** Attach a server receipt only to the bubble that submitted this stream.
 * History can already contain the row, e.g. after a refresh during slow speech. */
export function settleUserMessage(
  previous: ChatMessage[], streamId: string, historyId?: string,
): ChatMessage[] {
  if (!streamId) return previous;
  const owns = (row: ChatMessage) => row.role === 'user' && row.pendingStreamId === streamId;
  if (!previous.some(owns)) return previous;
  if (historyId && previous.some(row => row.historyId === historyId)) {
    return previous.filter(row => !owns(row));
  }
  return previous.map(row => owns(row) ? {
    ...row, pendingStreamId: undefined, queued: false, historyId, awaitingHistory: !!historyId,
  } : row);
}

/** History owns acknowledged entries, including all paragraphs and stickers in
 * the same row. Timestamps and text are only a fallback for older events. */
export function mergeChatHistory(
  previous: ChatMessage[], history: ChatMessage[], historyIds: ReadonlySet<string>,
): ChatMessage[] {
  const lastTime = history[history.length - 1]?.timestamp ?? 0;
  const pending = previous.filter(row => {
    if (row.historyId) return !!row.awaitingHistory && !historyIds.has(row.historyId);
    if (row.pendingStreamId || row.queued) return true;
    if (row.timestamp <= lastTime) return false;
    if (row.sticker) {
      const sticker = row.sticker;
      return !history.some(h => h.sticker?.id === sticker.id && h.sticker.version === sticker.version
        && h.sticker.character_id === sticker.character_id && Math.abs(h.timestamp - row.timestamp) < 5000);
    }
    if (!row.content) return true;
    return !history.some(h => h.role === row.role && h.content && h.content === row.content
      && Math.abs(h.timestamp - row.timestamp) < 5000);
  });
  return pending.length ? [...history, ...pending] : history;
}

/** Replace only this stream's provisional paragraphs, keeping other turns in place. */
export function settleChatStream<T extends { id: string; historyId?: string }>(
  previous: T[], paragraphIds: readonly string[], finalMessages: T[], historyId?: string,
): T[] {
  const owned = new Set(paragraphIds);
  if (historyId) {
    if (previous.some(message => message.historyId === historyId)) {
      return previous.filter(message => !owned.has(message.id));
    }
    finalMessages = finalMessages.map(message => ({ ...message, historyId, awaitingHistory: true }));
  }
  const first = previous.findIndex(message => owned.has(message.id));
  if (first < 0) return [...previous, ...finalMessages];
  const provisional = previous.filter(message => owned.has(message.id));
  const settled = finalMessages.map((message, index) => ({
    ...message, id: provisional[index]?.id ?? message.id,
  }));
  return [
    ...previous.slice(0, first), ...settled,
    ...previous.slice(first).filter(message => !owned.has(message.id)),
  ];
}

/** The most recent producer wins when an earlier response is waiting for voice.
 * Before the first chunk, the oldest admitted stream owns the stop button. */
export function currentChatStream(buffers: ReadonlyMap<string, string>): string | undefined {
  let oldest: string | undefined;
  let producing: string | undefined;
  for (const [id, text] of buffers) {
    oldest ??= id;
    if (text) producing = id;
  }
  return producing ?? oldest;
}
