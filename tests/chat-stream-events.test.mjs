import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { build } from 'esbuild';

// Exercise the real window effect with a controlled event bus and timers.
const ref = current => ({ current });
const handlers = new Map();
const timers = new Map();
let id = 0;
let messages = [];
let group = [];
let groupStreaming = false;
const controls = {
  listen: async (name, fn) => {
    handlers.set(name, payload => fn({ payload }));
    return () => handlers.delete(name);
  },
  window: {
    setTimeout: fn => { timers.set(++id, fn); return id; },
    clearTimeout: token => timers.delete(token),
  },
  viewRef: ref('private'), privateCharIdRef: ref('alpha'), tRef: ref(value => value),
  streamBuffersRef: ref(new Map()), streamSegmentIdsRef: ref(new Map()),
  groupStreamBuffersRef: ref(new Map()), groupStreamSegmentIdsRef: ref(new Map()),
  groupStreamCharMapRef: ref(new Map()), hasStreamingRef: ref(false),
  typingDelayTimerRef: ref(null), typingSafetyTimerRef: ref(null), refreshTimerRef: ref(null),
  pendingRefreshRef: ref(false), refreshHistoryRef: ref(() => {}), refreshLastPreviewsRef: ref(() => {}),
  nextId: () => String(++id), companionParagraphId: (sid, part) => `${sid}/${part}`,
  normalizeTimestamp: Number, parseSticker: value => value, stripActions: value => value,
  hasVisibleChatText: value => !!value?.trim(), stickerLabel: () => 'sticker',
  setMessages: fn => { messages = fn(messages); },
  setGroupMessages: fn => { group = fn(group); },
  setPrivateTyping() {}, setLastPreviews() {},
  setGroupStreaming: value => { groupStreaming = value; },
};
const source = await readFile('src/components/ChatWindow.tsx', 'utf8');
const start = source.indexOf('const { on, dispose } = createChatEventScope(listen)');
const end = source.indexOf('}, []);', start);
assert(start > 0 && end > start);
const bundle = await build({
  stdin: { loader: 'ts', resolveDir: process.cwd(), contents: `
    import { createChatEventScope } from './src/utils/chatEvents';
    import { appendUserMessage, settleUserMessage, settleChatStream } from './src/utils/chatStreamSettlement';
    export function mount({ ${Object.keys(controls).join(',')} }) { ${source.slice(start, end)} }
  ` },
  bundle: true, write: false, format: 'esm',
});
const { mount } = await import('data:text/javascript;base64,' + Buffer.from(bundle.outputFiles[0].text).toString('base64'));
const dispose = mount(controls);
await Promise.resolve();
assert.equal(handlers.size, 9);
const send = (name, sid, data = {}) => handlers.get('chat:' + name)({
  channel: 'wechat', stream_id: sid, character_id: 'alpha', ...data,
});
for (const sid of ['A', 'B', 'queued']) {
  send('user_message', sid, { timestamp: '1', content: 'repeat' });
  if (sid !== 'queued') send('start', sid);
}
send('chunk', 'A', { text: 'draft\n' });
send('chunk', 'B', { text: 'unfinished' });
send('cancelled', 'queued');
assert(!messages.some(row => row.pendingStreamId === 'queued'));
assert(controls.hasStreamingRef.current);
send('done', 'B', { character_id: 'beta', text: 'wrong character' });
send('error', 'B', { channel: 'direct' });
assert.equal(controls.streamBuffersRef.current.size, 2);
send('error', 'B');
send('waiting-ended', 'B', { abandoned: true });
assert.equal(messages.filter(row => row.error && row.content === 'unfinished').length, 1);
assert(controls.hasStreamingRef.current, 'a late error must not end the other stream');
send('done', 'A', { text: 'final', assistant_entry_id: 'a1', user_entry_id: 'u1' });
send('done', 'A', { text: 'duplicate', assistant_entry_id: 'a1', user_entry_id: 'u1' });
assert(!controls.hasStreamingRef.current);
assert.equal(messages.filter(row => row.role === 'user').length, 3);
assert.equal(messages.filter(row => row.historyId === 'u1').length, 1);
assert.equal(messages.filter(row => row.historyId === 'a1' && row.content === 'final').length, 1);
assert(!messages.some(row => row.pendingStreamId || row.content === 'draft' || row.content === 'duplicate'));

const room = { channel: 'wechat_group', character_id: 'beta' };
controls.groupStreamCharMapRef.current.set('group', 'beta');
send('start', 'group', room);
send('chunk', 'group', { ...room, text: 'partial' });
send('cancelled', 'group', { ...room, character_id: 'other' });
assert(groupStreaming);
send('waiting-ended', 'group', { ...room, abandoned: true });
assert(!groupStreaming);
assert.deepEqual(group.map(row => row.content), ['partial']);
assert(!controls.groupStreamCharMapRef.current.size);
const stale = handlers.get('chat:start');
dispose();
assert.equal(handlers.size, 0);
stale({ stream_id: 'after-close', character_id: 'alpha' });
assert(!controls.streamBuffersRef.current.size);
console.log('Chat stream events: concurrent turns, queue cancellation, group routing and stale delivery passed.');
