import { characterName, isCharacterId } from '../../../characters.js';
import { recordText } from '../../../i18n/records.js';
import { cleanMemoryDisplayText, type Character, type MemoryRecord, type UnifiedThread } from './memoryPresentation.ts';

export type TopicSource = {
  id: string; owner: Character; subject: string; question?: string | null; updated: number; turns: number;
  exchanges?: Array<{ input_id: string; reply_id: string; memory_id?: string | null }>;
};

type TopicCard = {
  id: string; subject: string; updated: number; turns: number; participants: string[];
  sources: TopicSource[]; questions: string[]; searchText: string; peerThread?: UnifiedThread;
};

// The same broadcast input can have different replies and independently generated titles.
// For separate exchanges, only join matching titles from different character indexes.
function groupTopics(sources: TopicSource[]) {
  const parents = sources.map((_, i) => i);
  const root = (i: number) => {
    while (parents[i] !== i) {
      parents[i] = parents[parents[i]];
      i = parents[i];
    }
    return i;
  };
  const speech = new Map<string, number>();
  const titles = new Map<string, number>();
  sources.forEach((source, i) => {
    for (const { input_id: input } of source.exchanges ?? []) {
      if (!input) continue;
      const previous = speech.get(input);
      if (previous !== undefined) parents[root(i)] = root(previous);
      speech.set(input, i);
    }
    const title = cleanMemoryDisplayText(source.subject).normalize('NFKC').toLowerCase().replace(/[\s\p{P}]/gu, '');
    if (!title) return;
    const day = new Date(source.updated * 1000).toDateString();
    const keys = [title.length < 4 ? day + ':' + title : title];
    // Two compound titles can paraphrase the first part. Require the same opening,
    // a complete shared second subject, and the same day, not just one keyword.
    const compound = /^(\p{Script=Han}{2}).*[与和及](.{4,})$/u.exec(title);
    if (compound && !/\d/.test(title)) keys.push([day, compound[1], compound[2]].join(':'));
    for (const key of keys) {
      const previous = titles.get(key);
      if (previous === undefined) titles.set(key, i);
      else if (sources[previous].owner !== source.owner) parents[root(i)] = root(previous);
    }
  });
  const groups = new Map<number, TopicSource[]>();
  sources.forEach((source, i) => {
    const key = root(i);
    const group = groups.get(key) ?? [];
    group.push(source);
    groups.set(key, group);
  });
  return [...groups.values()];
}

export function unifiedMemoryTopics(sources: TopicSource[], threads: UnifiedThread[],
  summaries: Map<string, MemoryRecord>, language = 'zh-CN'): TopicCard[] {
  const speakers = new Map<string, string>();
  const roomReplies = new Map<string, Set<string>>();
  for (const thread of threads) {
    let replies: Set<string> | undefined;
    for (const turn of thread.sourceTurns) {
      speakers.set(turn.id, turn.speaker);
      if (turn.utterance_id) speakers.set(turn.utterance_id, turn.speaker);
      // A pet can chime in without creating its own indexed exchange. Scope these
      // speakers to this public input, never to the audience or the whole session.
      if (turn.channel !== 'broadcast') replies = undefined;
      else if (turn.speaker === 'user') {
        replies = new Set();
        roomReplies.set(turn.utterance_id ?? turn.id, replies);
      } else if (isCharacterId(turn.speaker)) replies?.add(turn.speaker);
    }
  }
  const indexed = new Set<string>();
  const cards = groupTopics(sources).map((group): TopicCard => {
    group.sort((a, b) => b.updated - a.updated);
    const names = new Set<string>();
    const inputs = new Set<string>();
    let missing = 0;
    for (const source of group) {
      // Legacy topic indexes only recorded user inputs with direct or public replies.
      const pairs = source.exchanges ?? [];
      if (!pairs.length) { names.add('user'); names.add(source.owner); }
      missing += Math.max(0, source.turns - pairs.length);
      for (const { input_id: input, reply_id: reply } of pairs) {
        if (input) { inputs.add(input); indexed.add(input); } else missing++;
        if (reply) indexed.add(reply);
        names.add(speakers.get(input) ?? 'user');
        names.add(speakers.get(reply) ?? source.owner);
        roomReplies.get(input)?.forEach(speaker => names.add(speaker));
      }
    }
    const hasUser = names.delete('user');
    const participants = [...names].map(characterName);
    if (hasUser) participants.unshift(recordText('conversationYou', language));
    const subjects = group.map(s => cleanMemoryDisplayText(s.subject));
    const questions = [...new Set(group.map(s => cleanMemoryDisplayText(s.question ?? '')).filter(Boolean))];
    return {
      id: JSON.stringify(group.map(s => [s.owner, s.id])), subject: subjects[0], updated: group[0].updated,
      turns: inputs.size + missing, participants, sources: group, questions,
      searchText: [...subjects, ...questions, ...participants, hasUser ? recordText('user', language) : ''].join(' '),
    };
  });

  // Pet exchanges live in canonical dialogue, outside the user's recall/follow-up index.
  // A room's audience includes silent listeners, so only use speakers from the merged turns.
  for (const thread of threads) {
    if (!thread.sourceTurns.every(turn => (turn.channel === 'cross_character' || turn.channel === 'broadcast')
      && isCharacterId(turn.speaker) && !indexed.has(turn.utterance_id ?? turn.id))) continue;
    const participants = [...new Set(thread.sourceTurns.map(turn => turn.speaker))].map(characterName);
    if (participants.length < 2) continue;
    const summary = summaries.get(thread.id);
    const title = summary?.content && summary.metadata?.title;
    const opening = thread.turns.find(turn => turn.text)?.text ?? '';
    const subject = cleanMemoryDisplayText(typeof title === 'string' ? title : '')
      || (opening.length > 32 ? opening.slice(0, 32) + '…' : opening) || thread.title;
    cards.push({
      id: 'peer:' + thread.id, subject, updated: thread.time, turns: thread.turns.length, participants,
      questions: [], sources: [], peerThread: thread, searchText: [subject, ...participants].join(' '),
    });
  }
  return cards.sort((a, b) => b.updated - a.updated);
}

export async function topicMemories(sources: TopicSource[], load: (source: TopicSource) => Promise<MemoryRecord[]>) {
  const records = new Map<string, MemoryRecord>();
  const batches = await Promise.all(sources.map(load));
  batches.forEach((entries, i) => {
    const inputs = new Map(sources[i].exchanges?.map(e => [e.memory_id, e.input_id]));
    for (const entry of entries) {
      const id = sources[i].owner + ':' + entry.id;
      // One raw broadcast can have several local memory IDs. Keep distinct facts
      // derived from it, and repeated messages with different utterance IDs.
      const input = inputs.get(entry.id);
      const evidence = entry.metadata?.source_message_ids;
      const key = input ? 'input:' + input : Array.isArray(evidence) && evidence.length
        ? JSON.stringify([evidence, cleanMemoryDisplayText(entry.content)]) : id;
      if (!records.has(key)) records.set(key, { ...entry, id });
    }
  });
  return [...records.values()].sort((a, b) => b.created_at - a.created_at);
}
