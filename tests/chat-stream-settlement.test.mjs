import assert from 'node:assert/strict';
import { build } from 'esbuild';

const bundle = await build({ entryPoints: ['src/utils/chatStreamSettlement.ts'], bundle: true,
  platform: 'node', format: 'esm', write: false });
const { appendUserMessage, settleUserMessage, mergeChatHistory, settleChatStream, currentChatStream } = await import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`);
const row = (id, content) => ({ id, content });
const previous = [row('user', 'question'), row('a', 'old paragraph'), row('other', 'other character'), row('b', 'old tail'), row('next', 'next user turn')];
assert.deepEqual(settleChatStream(previous, ['a', 'b'], [row('new', 'corrected')]), [
  previous[0], row('a', 'corrected'), previous[2], previous[4],
]);
assert.deepEqual(settleChatStream(previous, ['a', 'b'], []), [previous[0], previous[2], previous[4]], 'silence removes this stream only');
assert.deepEqual(settleChatStream(previous, [], [row('done-only', 'complete')]), [...previous, row('done-only', 'complete')]);
assert.equal(settleChatStream(previous, ['a', 'b'], [{ id: 'voice', content: '', voice: { audioPath: 'voice.wav' } }])[1].voice.audioPath, 'voice.wav');
assert.equal(previous[1].content, 'old paragraph', 'settlement must not mutate existing state');
console.log('Stream settlement: corrections, silence, final-only, voice and interleaved characters preserved.');

const observed = { ...row('A#0', 'same'), historyId: 'A' };
const duplicates = settleChatStream([observed, row('tmp','same')], ['tmp'], [row('reply','same')], 'A');
assert.deepEqual(duplicates, [observed], 'history arriving before done wins');
const repeated = settleChatStream([observed], [], [row('reply','same')], 'B');
assert.equal(repeated.length, 2, 'same text in a different turn survives');
assert.equal(repeated[1].historyId, 'B');
assert.equal(settleChatStream(repeated, [], [row('reply2','same')], 'B').length, 2);

const streams = new Map([['A', ''], ['B', '']]);
assert.equal(currentChatStream(streams), 'A');
streams.set('A', 'ready for voice');
streams.set('B', 'responding');
assert.equal(currentChatStream(streams), 'B');
streams.clear();
assert.equal(currentChatStream(streams), undefined);

const submit = (stream, timestamp, extra = {}) => ({
  id: stream, pendingStreamId: stream, role: 'user', content: 'same', timestamp, ...extra,
});
const history = { id: 'old', role: 'user', content: 'same', timestamp: 101, historyId: 'one' };
const a = submit('a', 100, { queued: true });
const b = submit('b', 100);
const voice = submit('voice', 102, { voice: { audioPath: 'v.wav' }, content: '' });
const live = appendUserMessage([a, b, voice], submit('a', 200));
assert.equal(live[0].queued, false);
assert.equal(live[0].timestamp, 100);
assert.equal(live.length, 3);
assert.equal(appendUserMessage(live, submit('voice', 200))[2].voice.audioPath, 'v.wav');
const acknowledged = settleUserMessage(live, 'a', 'one');
const merged = mergeChatHistory(acknowledged, [history], new Set(['one']));
assert.deepEqual(merged.map(m => m.id), ['old', 'b', 'voice'], 'a repeated pending message survives the first receipt');
const second = settleUserMessage(merged, 'b', 'two');
assert.equal(mergeChatHistory(second, [history], new Set(['one'])).length, 3);
const written = { ...history, id: 'written', historyId: 'two' };
assert.deepEqual(mergeChatHistory(second, [history, written], new Set(['one', 'two'])), [history, written, voice]);
assert.deepEqual(settleUserMessage([b, written], 'b', 'two'), [written], 'history wins when already observed');
assert.equal(settleUserMessage(merged, 'late', 'two'), merged);
assert.equal(settleUserMessage(merged, 'voice')[2].pendingStreamId, undefined, 'a failed send releases its pending ID');
const assistant = { ...history, role: 'assistant', content: 'whole paragraph' };
const other = { ...assistant, id: 'other', content: 'paragraph', historyId: 'different', awaitingHistory: true };
assert.deepEqual(mergeChatHistory([other], [assistant], new Set(['one'])), [assistant, other]);
assert.deepEqual(mergeChatHistory([history], [], new Set()), [], 'an empty authoritative history removes old rows');
console.log('User stream acknowledgements, pending voice, identical submissions and late history passed.');
