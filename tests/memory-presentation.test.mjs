import assert from 'node:assert/strict';
import { topicMemories, unifiedMemoryTopics } from '../src/components/mind-inspector/pages/memoryTopics.ts';
import { cleanMemoryDisplayText, factEventLabel, conversationThreads, unifiedConversationThreads, sharedEventTimeline, isMemoryFact, isMemorySummary, isVisibleMemoryFact,
  ongoingTaskOf, isVisibleOngoingTask, ongoingLabel, ongoingSearchText,
  workRecordOf, isVisibleWorkRecord, workRecordLabel, workRecordSearchText } from '../src/components/mind-inspector/pages/memoryPresentation.ts';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { registerCharacters } from '../src/characters.js';
registerCharacters([{ id: 'vivian', name: 'Vivian' }, { id: 'nana', name: 'Nana' }]);
const mobile = runInNewContext(readFileSync(new URL('../src-tauri/src/remote/frontend/memory-presentation.js', import.meta.url), 'utf8') + '; MemoryPresentation;');
mobile.registerCharacters([{ id: 'vivian', name: 'Vivian' }, { id: 'nana', name: 'Nana' }]);
const base = { id: 'old', content: '原文', memory_type: 'long_term', importance: .7, created_at: 1, tags: ['topic_summary'] };
const plan = { ...base, metadata: { event_state: 'planned', event_date: '2026-01-01' } };
assert.equal(factEventLabel(plan, new Date(2026, 0, 1, 23, 59)), 'records.memoryPlanned');
assert.equal(factEventLabel(plan, new Date(2026, 0, 2)), 'records.memoryPastPlan');
for (const [state, key] of [['completed', 'memoryComplete'], ['cancelled', 'memoryCancel']]) {
  assert.equal(factEventLabel({ ...plan, metadata: { ...plan.metadata, event_state: state } }), 'records.' + key);
}
assert.equal(factEventLabel(base), null);
assert.equal(mobile.factEventText(plan, new Date(2026, 0, 2)), '原计划日期已过，结果未确认');
assert.equal(mobile.factEventText(base), '');
assert.equal(isMemoryFact(base), false);
assert.equal(isMemorySummary(base), false);
assert.equal(isMemoryFact({ ...base, metadata: { record_kind: 'fact' } }), true);
assert.equal(isMemorySummary({ ...base, metadata: { record_kind: 'session_summary' } }), true);
assert.equal(isMemoryFact({ ...base, metadata: { record_kind: 'subjective' } }), false);
const ongoing = { ...base, metadata: { record_kind: 'ongoing_task', ongoing_task: {
  title: '番剧清单', goal: '维护看番记录', trigger: '追番进展', status: 'active', mode: 'continuous', updated_at: 10,
  entries: [{ key: 'frieren', label: '葬送的芙莉莲', state: 'planned', detail: '以后想看', evidence: { source_id: 'user-1', quote: '想看芙莉莲', timestamp: 9 } }],
} } };
assert.equal(isMemoryFact(ongoing), false, 'continuing interests do not become user facts');
assert.equal(isVisibleOngoingTask(ongoing), true);
assert.equal(isVisibleOngoingTask({ ...ongoing, consolidated: true }), false);
assert.equal(ongoingTaskOf({ ...base, metadata: { record_kind: 'ongoing_task' } }), undefined);
assert.match(ongoingSearchText(ongoing), /葬送的芙莉莲/);
assert.equal(ongoingLabel('planned'), '计划中');
assert.equal(ongoingLabel('candidate', 'en'), 'Possible interest');
assert.equal(mobile.isVisibleOngoingTask(ongoing), true);
assert.equal(mobile.ongoingSearchText(ongoing), ongoingSearchText(ongoing));
const workRecord = { ...base, metadata: { record_kind: 'work_record', source: 'work_session', session_id: 'code-demo-1', work_record: {
  session_id: 'code-demo-1', title: '新闻简报 PPT', objective: '搜集新闻并制作两页演示文稿', status: 'completed',
  turns: 2, auto_turns: 1, verified_count: 1, updated_at: 25,
  deliverables: ['G:/work/news-brief.pptx'],
  milestones: ['[dispatched] 第1轮搜集素材', '[auto_turn] 第2轮补图并导出'],
  review_notes: ['复查第二页图例'],
  lessons: ['明暗背景要分别验证对比度'],
  summary: '已完成两页新闻 PPT 并导出至 G:/work/news-brief.pptx',
  remaining_work: [],
} } };
assert.equal(isMemoryFact(workRecord), false, 'work records do not masquerade as user facts');
assert.equal(isVisibleMemoryFact(workRecord), false);
assert.equal(isVisibleWorkRecord(workRecord), true);
assert.equal(isVisibleWorkRecord({ ...workRecord, consolidated: true }), false);
assert.equal(isVisibleWorkRecord({ ...workRecord, metadata: { ...workRecord.metadata, source: 'system_seed' } }), false);
assert.equal(workRecordOf({ ...base, metadata: { record_kind: 'work_record' } }), undefined);
assert.match(workRecordSearchText(workRecord), /news-brief\.pptx/);
assert.match(workRecordSearchText(workRecord), /第2轮补图/);
assert.match(workRecordSearchText(workRecord), /复查第二页图例/);
assert.match(workRecordSearchText(workRecord), /分别验证对比度/);
assert.equal(workRecordLabel('work_record'), '工作记录');
assert.equal(workRecordLabel('completed', 'en'), 'Completed');
assert.equal(workRecordLabel('partial', 'ja'), '一部完了');
assert.equal(mobile.isVisibleWorkRecord(workRecord), true);
assert.equal(mobile.workRecordSearchText(workRecord), workRecordSearchText(workRecord));
assert.equal(mobile.workRecordLabel('work_record', 'zh'), '工作记录');
const threads = conversationThreads([{ id: 'session', title: '与你的对话', started_at: 1, ended_at: 2, participants: ['user','vivian'], channels: ['direct'], turns: [
  { id: 'a', speaker: 'user', listener: 'vivian', text: '你好（挥手）', timestamp: 1, channel: 'direct' },
  { id: 'b', speaker: 'user', listener: 'vivian', text: '你好（挥手）', timestamp: 2, channel: 'direct' },
] }], 'vivian');
assert.equal(threads.length, 1);
assert.deepEqual(threads[0].turns.map(t => t.id), ['a', 'b']);
assert.equal(threads[0].turns[0].text, '你好（挥手）');
assert.equal(conversationThreads([], 'vivian').length, 0);
for (const [language, expected] of [['en', 'Desktop conversation'], ['ja', 'デスクトップでの会話']]) {
  const original = { id: 'localized', title: '与你的对话', started_at: 1, ended_at: 2, participants: ['user','vivian'], channels: ['direct'], turns: [] };
  assert.equal(conversationThreads([original], 'vivian', language)[0].title, expected);
  assert.equal(conversationThreads([{ ...original, title: '我自己写的标题' }], 'vivian', language)[0].title, '我自己写的标题');
}
assert.equal(threads[0].title, '桌面交谈');
assert.deepEqual(threads[0].participants, ['你', 'Vivian']);
assert.equal(threads[0].turns[0].audience, undefined);
const userChat = (owner, speaker) => ({ owner, id: `${owner}-chat`, title: '与你的对话', participants: ['user', owner],
  channels: ['direct'], started_at: 1, ended_at: 1,
  turns: [{ id: `${owner}-first`, speaker, listener: speaker === 'user' ? owner : 'user', text: '你好', timestamp: 1, channel: 'direct' }] });
for (const [owner, name] of [['vivian', 'Vivian'], ['nana', 'Nana']]) {
  assert.deepEqual(conversationThreads([userChat(owner, owner)], owner)[0].participants, ['你', name]);
  assert.equal(conversationThreads([userChat(owner, 'user')], owner)[0].title, '桌面交谈');
}
const petChat = (owner, first = 'vivian') => ({ owner, id: `${owner}:pets`, source_session_id: 'shared-pet-session',
  title: owner === 'vivian' ? '与Nana的对话' : '与Vivian的对话', participants: ['nana', 'vivian'],
  channels: ['cross_character'], started_at: 10, ended_at: 20, turns: [
    { id: `${owner}-a`, utterance_id: 'speech-a', speaker: first, listener: first === 'vivian' ? 'nana' : 'vivian', text: '你好', timestamp: 10, channel: 'cross_character' },
    { id: `${owner}-b`, utterance_id: 'speech-b', speaker: first === 'vivian' ? 'nana' : 'vivian', listener: first, text: '你好', timestamp: 20, channel: 'cross_character' },
  ] });
for (const first of ['vivian', 'nana']) {
  const joined = unifiedConversationThreads([petChat('vivian', first)], [petChat('nana', first)]);
  assert.equal(joined.length, 1);
  assert.equal(joined[0].title, '桌宠交谈');
  assert.equal(joined[0].owner, first);
  assert.equal(joined[0].turns.length, 2);
  assert.equal(joined[0].turns[0].audience, first === 'vivian' ? 'Nana' : 'Vivian');
  assert.deepEqual(new Set(joined[0].sourceIds), new Set(['vivian:pets', 'nana:pets']));
}
const extra = { ...petChat('nana').turns[1], id: 'new-repeat', utterance_id: 'speech-c', timestamp: 21 };
const partial = { ...petChat('nana'), ended_at: 21, turns: [...petChat('nana').turns.slice(1), extra] };
const union = unifiedConversationThreads([petChat('vivian')], [partial]);
assert.equal(union[0].turns.length, 3, 'partial histories contribute missing speech and preserve actual repeated words');
assert.equal(union[0].time, 21);
const separate = { ...petChat('nana'), source_session_id: 'different-session', turns: petChat('nana').turns.map(t => ({ ...t, utterance_id: `different-${t.utterance_id}` })) };
assert.equal(unifiedConversationThreads([petChat('vivian')], [separate]).length, 2, 'matching text does not merge different conversations');
const legacy = owner => ({ ...petChat(owner), turns: petChat(owner).turns.map(({ utterance_id, ...turn }) => turn) });
assert.equal(unifiedConversationThreads([legacy('vivian')], [legacy('nana')])[0].turns.length, 2, 'legacy same-session mirrors merge one-for-one');
assert.equal(unifiedConversationThreads([userChat('vivian', 'user')], [userChat('nana', 'user')]).length, 2, 'user conversations retain their own pet identity');

const room = { ...userChat('vivian', 'user'), id: 'vivian:room', title: '多人闲聊',
  participants: ['nana', 'user', 'vivian'], channels: ['broadcast'], turns: [
    { id: 'public-a', utterance_id: 'public-a', speaker: 'vivian', listener: 'all', text: '今天有月亮', timestamp: 1, channel: 'broadcast' },
    { id: 'public-b', utterance_id: 'public-b', speaker: 'nana', listener: 'all', text: '今天有月亮', timestamp: 2, channel: 'broadcast' },
  ] };
const roomMirror = { ...room, id: 'nana:room', owner: 'nana', turns: room.turns.slice(0, 1) };
const privateChat = userChat('nana', 'user');
const publicAndPrivate = unifiedConversationThreads([room], [roomMirror, privateChat]);
assert.equal(publicAndPrivate.length, 2);
assert.deepEqual(publicAndPrivate[0].sourceIds, ['vivian:room', 'nana:room']);
assert.deepEqual(publicAndPrivate[0].turns.map(turn => [turn.speaker, turn.audience]), [['Vivian', undefined], ['Nana', undefined]]);
assert.equal(publicAndPrivate[0].title, '多人闲聊');
assert.equal(conversationThreads([room], 'vivian', 'en')[0].title, 'Group conversation');
const onePet = { ...room, title: '房间闲聊', participants: ['user', 'vivian'], turns: room.turns.slice(0, 1) };
assert.equal(conversationThreads([onePet], 'vivian')[0].title, '房间闲聊');
assert.equal(JSON.stringify(mobile.conversationThreads([room], 'vivian')), JSON.stringify(conversationThreads([room], 'vivian')));
console.log('unified conversations: room and peer mirrors, separate private records, source aliases and repeated speech passed');
console.log('memory presentation: explicit categories and original history only');

const record = (id, messageId, text, time) => ({ id, title: '会话', started_at: time, ended_at: time,
  participants: ['user','vivian'], channels: ['direct'], turns: [{ id: messageId, speaker: 'user', listener: 'vivian', text, timestamp: time, channel: 'direct' }] });
const originals = [record('first', 'm1', '我们一起完成桌宠项目吧', 1), record('second', 'm2', '桌宠项目今天完成了', 2)];
const progress = (source, quote, phase) => ({ id: 'pet-project', title: '完成桌宠项目', phase, detail: quote,
  source_message_id: source, source_quote: quote, recorded_at: 99999 });
const summary = (id, events) => ({ ...base, id, content: '摘要不应该变成事件', metadata: { record_kind: 'session_summary', event_schema_version: 1, summary_parts: [{ events }] } });
const events = [summary('s1', [progress('m1', '一起完成桌宠项目', 'planned')]), summary('s2', [progress('m2', '桌宠项目今天完成了', 'completed')])];
const timeline = sharedEventTimeline([...events, events[0]], originals);
assert.equal(timeline.length, 1);
assert.equal(timeline[0].progress.length, 2);
assert.deepEqual(timeline[0].conversationIds, ['first','second']);
assert.equal(timeline[0].time, 2); // original report time, not model-provided dates
assert.equal(timeline[0].progress[0].phase, 'planned');
assert.equal(sharedEventTimeline([summary('invalid', [progress('m1', '从未说过的话', 'completed')])], originals).length, 0);
assert.equal(sharedEventTimeline(events, []).length, 0);
assert.equal(sharedEventTimeline(events.map(e => ({...e, consolidated: true})), originals).length, 0);
assert.equal(sharedEventTimeline([{...base, metadata:{record_kind:'session_summary'}}], originals).length, 0);
const similarOther = summary('other', [{...progress('m2', '桌宠项目今天完成了', 'completed'), id:'different-project'}]);
assert.equal(sharedEventTimeline([events[0], similarOther], originals).length, 2);
console.log('event timeline: cross-session progress, deduplication, exact evidence, distinct events');
// Both clients must render canonical turns and evidence-backed event progress identically.
assert.equal(JSON.stringify(mobile.conversationThreads(originals,'vivian')),JSON.stringify(conversationThreads(originals,'vivian')));
assert.equal(JSON.stringify(mobile.sharedEventTimeline(events,originals)),JSON.stringify(timeline));
for (const item of [
  {...base,metadata:{record_kind:'fact'}},
  {...base,metadata:{record_kind:'fact',source:'system_seed'}},
  {...base,metadata:{record_kind:'fact',source:'environment_preset'}},
  {...base,consolidated:true,metadata:{record_kind:'fact'}},
  {...base,metadata:{record_kind:'subjective'}},
  {...base,content:' ',metadata:{record_kind:'fact'}},
]) assert.equal(mobile.isVisibleMemoryFact(item),isVisibleMemoryFact(item));
assert.equal(isVisibleMemoryFact({...base,metadata:{record_kind:'fact',source:'system_seed'}}),false);
assert.equal(isVisibleMemoryFact({...base,metadata:{record_kind:'fact'}}),true);
console.log('desktop/mobile memory projections agree');

{
  registerCharacters([{ id: 'chatgpt', name: 'ChatGPT' }, { id: 'deepseek', name: 'DeepSeek' }, { id: 'nana', name: 'Nana' }]);
  const topic = (owner, subject, updated, inputs) => ({
    id: 'local', owner, subject, updated, turns: inputs.length,
    exchanges: inputs.map(input => ({ input_id: input, reply_id: owner + '-' + input, memory_id: owner + ':' + input })),
  });
  const first = { ...topic('chatgpt', '元旦好心情与自我介绍', 100, ['one', 'two']), question: '明天呢？' };
  const second = { ...topic('deepseek', '元旦开心事分享与自我介绍', 102, ['three']), question: '晚上呢？' };
  const other = topic('nana', '元旦晚餐计划', 200, ['four']);
  const cards = unifiedMemoryTopics([first, second, other], [], new Map());
  assert.equal(cards.length, 2);
  assert.deepEqual(cards[0].participants, ['你', 'Nana']);
  assert.deepEqual(cards[1].participants, ['你', 'DeepSeek', 'ChatGPT']);
  assert.equal(cards[1].subject, second.subject);
  assert.equal(cards[1].turns, 3);
  assert.deepEqual(cards[1].questions, ['晚上呢？', '明天呢？']);
  assert.ok(cards[1].searchText.includes(first.subject) && cards[1].searchText.includes('用户'));
  assert.equal(unifiedMemoryTopics([first, { ...second, updated: 864100 }], [], new Map()).length, 2);
  const shared = unifiedMemoryTopics([first, topic('deepseek', '假期见闻', 300, ['two', 'three']),
    topic('nana', '初次见面', 305, ['three'])], [], new Map(), 'ja');
  assert.equal(shared.length, 1);
  assert.equal(shared[0].turns, 3, 'multiple replies to one broadcast count once');
  assert.deepEqual(shared[0].participants, ['あなた', 'Nana', 'DeepSeek', 'ChatGPT']);
  const messages = await topicMemories(shared[0].sources, async source =>
    source.exchanges.map(e => ({ ...base, id: e.memory_id, content: '你好' })));
  assert.equal(messages.length, 3, 'deduplicate mirrored inputs, preserve repeated speech');
  const calls = [];
  const linked = await topicMemories(cards[1].sources, async source => {
    calls.push([source.owner, source.id]);
    return [{ ...base, created_at: source.updated, content: source.subject }];
  });
  assert.deepEqual(calls, [['deepseek', 'local'], ['chatgpt', 'local']]);
  assert.deepEqual(linked.map(m => m.id), ['deepseek:old', 'chatgpt:old']);
  registerCharacters([{ id: 'vivian', name: 'Vivian' }, { id: 'nana', name: 'Nana' }]);
  const peer = unifiedConversationThreads([petChat('vivian')], [petChat('nana')]);
  const peerCards = unifiedMemoryTopics([], peer, new Map([[peer[0].id, { ...base, metadata: { title: '互相问好' } }]]));
  assert.equal(peerCards.length, 1);
  assert.equal(peerCards[0].subject, '互相问好');
  assert.deepEqual(peerCards[0].participants, ['Vivian', 'Nana']);
  assert.equal(peerCards[0].turns, 2);
  const publicCards = unifiedMemoryTopics([], publicAndPrivate, new Map());
  assert.equal(publicCards.length, 1);
  assert.deepEqual(publicCards[0].participants, ['Vivian', 'Nana'], 'silent audience members do not participate');
  const broadcast = (id, timestamp) => ({ id, speaker: 'user', listener: 'all', text: '你好', timestamp, channel: 'broadcast' });
  const discussion = unifiedConversationThreads([{ ...room, turns: [broadcast('hello', 0), ...room.turns,
    broadcast('bye', 3), { ...room.turns[0], id: 'last', utterance_id: 'last', timestamp: 4 }] }], []);
  const publicTopics = unifiedMemoryTopics([topic('vivian', '问好', 2, ['hello']),
    { ...topic('vivian', '告别', 4, ['bye']), id: 'bye' }], discussion, new Map());
  assert.deepEqual(publicTopics[1].participants, ['你', 'Vivian', 'Nana'], 'include public interjections');
  assert.deepEqual(publicTopics[0].participants, ['你', 'Vivian'], 'do not carry speakers into the next subject');
  const indexed = unifiedMemoryTopics([{ ...first, owner: 'vivian', turns: 1,
    exchanges: [{ input_id: 'speech-a', reply_id: 'speech-b' }] }], peer, new Map());
  assert.equal(indexed.length, 1);
  assert.deepEqual(indexed[0].participants, ['Vivian', 'Nana']);
  console.log('Shared topics: titles, broadcast identity, linked records, speakers and pet-only conversations passed.');
}

// Installed companions keep explicit ownership while mirrored peer speech is merged.
{
 registerCharacters([{id:'deepseek',name:'DeepSeek'},{id:'claude',name:'Claude'}]);
 const turns=[{id:'ds-one',utterance_id:'shared-one',speaker:'deepseek',listener:'claude',text:'检查边界',timestamp:100,channel:'cross_character'},
  {id:'cl-two',utterance_id:'shared-two',speaker:'claude',listener:'deepseek',text:'留一点余白',timestamp:101,channel:'cross_character'}];
 const peer={id:'deepseek:peer',title:'与Claude的对话',owner:'deepseek',participants:['deepseek','claude'],channels:['cross_character'],started_at:100,ended_at:101,turns};
 const mirror={...peer,id:'claude:peer',owner:'claude'};
 const privateRecord={...peer,id:'claude:user',owner:'claude',participants:['user','claude'],turns:[{...turns[0],id:'user-one',utterance_id:'private-one',speaker:'user',listener:'claude'}]};
 const merged=unifiedConversationThreads([], [peer,mirror,privateRecord]);
 assert.equal(merged.length,2);
 const thread=merged.find(t=>t.owner==='deepseek');assert(thread);
 assert.equal(thread.turns.length,2);assert.equal(thread.sourceIds.length,2);
 assert.deepEqual(thread.participants, ['DeepSeek','Claude']);
 assert(merged.some(t=>t.owner==='claude'&&t.sourceIds.includes('claude:user')));
 console.log('New companion memories: explicit owners, correct names and mirrored peer dialogue deduplication passed.');
}

// Internal speaker prefixes and busy-wakeup context markers stay hidden on the memory page.
{
  const cases = [
    ['[User says to everyone] （你从忙碌状态下被用户呼唤）\n有时候我会想，我要是有钱人多好啊', '有时候我会想，我要是有钱人多好啊'],
    ['（你从忙碌状态下被用户呼唤）那关于我，你们有什么想了解的？', '那关于我，你们有什么想了解的？'],
    ['[Vivian says to me] 晚安（挥手）', '晚安（挥手）'],
    ['[I say to User] 今天辛苦了 [近期你们的话题] 忽略尾巴', '今天辛苦了'],
    ['明天见（挥手）', '明天见（挥手）'],
  ];
  for (const [input, expected] of cases) {
    assert.equal(cleanMemoryDisplayText(input), expected);
    assert.equal(mobile.cleanMemoryDisplayText(input), expected);
  }
  const noisyThread = conversationThreads([{
    id: 'busy-session',
    title: '（你从忙碌状态下被用户呼唤）那关于我，你们有什么想了解的？',
    started_at: 1, ended_at: 2, participants: ['user', 'vivian'], channels: ['broadcast'],
    turns: [{
      id: 't1', speaker: 'user', listener: 'all',
      text: '[User says to everyone] （你从忙碌状态下被用户呼唤）\n有时候我会想，我要是有钱人多好啊',
      timestamp: 1, channel: 'broadcast',
    }],
  }], 'vivian');
  assert.equal(noisyThread[0].title, '那关于我，你们有什么想了解的？');
  assert.equal(noisyThread[0].turns[0].text, '有时候我会想，我要是有钱人多好啊');
  assert.equal(noisyThread[0].searchText.includes('User says to everyone'), false);
  assert.equal(noisyThread[0].searchText.includes('你从忙碌状态下被用户呼唤'), false);
  console.log('Memory display text sanitizer: speaker prefixes and busy-wakeup markers stripped.');
}
