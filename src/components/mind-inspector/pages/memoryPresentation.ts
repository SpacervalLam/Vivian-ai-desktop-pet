import { CHARACTER_IDS, characterName, isCharacterId, type CharacterId } from '../../../characters.js';
import { recordText } from '../../../i18n/records.js';

const SPEAKER_PREFIX_RE = /^\[[^\]\r\n]{1,40}\s+says?\s+to\s+[^\]\r\n]{1,40}\]\s*/i;
const INTERNAL_CONTEXT_PREFIX_RE = /^[（(]\s*你从忙碌状态下被用户呼唤\s*[）)]\s*/;
const MEMORY_ANCHOR_MARKERS = [
  '[近期你们的话题]',
  '[请基于上述记忆自然地回应]',
  '[Current conversation thread:',
  '[交接上下文：',
  '[共同观察]',
  '[Peer exchange]',
  '[Natural closing]',
  '[Conversation rhythm]',
];

/** 剥离仅用于模型上下文的说话者路由前缀、忙碌呼唤提示和尾部记忆锚点，不展示在记忆页。 */
export function cleanMemoryDisplayText(text: string): string {
  if (!text) return '';
  let result = text.trimStart();
  let changed = true;
  while (changed) {
    changed = false;
    const withoutSpeaker = result.replace(SPEAKER_PREFIX_RE, '');
    if (withoutSpeaker !== result) {
      result = withoutSpeaker;
      changed = true;
    }
    const withoutContext = result.replace(INTERNAL_CONTEXT_PREFIX_RE, '');
    if (withoutContext !== result) {
      result = withoutContext;
      changed = true;
    }
  }
  let end = result.length;
  for (const marker of MEMORY_ANCHOR_MARKERS) {
    const pos = result.indexOf(marker);
    if (pos >= 0 && pos < end) end = pos;
  }
  return result.slice(0, end).trim();
}

export type MemoryRecord = {
  id: string;
  content: string;
  memory_type: string;
  importance: number;
  created_at: number;
  tags: string[];
  metadata?: Record<string, unknown>;
  consolidated?: boolean;
  open_hooks?: Array<{ type?: string; condition: string; closed_at?: number | null }>;
};

export type Character = CharacterId;

export function factEventLabel(item: MemoryRecord, now = new Date()) {
  const state = item.metadata?.event_state;
  if (state === 'completed') return 'records.memoryComplete';
  if (state === 'cancelled') return 'records.memoryCancel';
  if (state !== 'planned') return null;
  const date = item.metadata?.event_date;
  const today = [now.getFullYear(), String(now.getMonth() + 1).padStart(2, '0'),
    String(now.getDate()).padStart(2, '0')].join('-');
  return typeof date === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(date) && date < today
    ? 'records.memoryPastPlan' : 'records.memoryPlanned';
}
import type { StickerRef } from '../../../types';
/** 图片消息的展示信息：相对 `<user_data_dir>` 的路径 + 识图结果文本 */
export type MemoryImage = { path?: string; description?: string };
export type MemoryTurn = { id?: string; speaker: string; audience?: string; text: string; timestamp?: number; sticker?: StickerRef; image?: MemoryImage };
export type ConversationRecord = {
  owner?: Character; // Assigned by the history loader; not part of canonical speech identity.
  id: string; source_session_id?: string; title: string; participants: string[]; channels: string[];
  started_at: number; ended_at: number;
  turns: Array<{ id: string; utterance_id?: string; speaker: string; listener: string; text: string; timestamp: number; channel: string; sticker?: StickerRef; image_path?: string; visual_description?: string }>;
};
export type RecentThread = {
  id: string;
  title: string;
  participants: string[];
  time: number;
  turns: MemoryTurn[];
  items: MemoryRecord[];
  searchText: string;
  canonical?: boolean;
  startedAt?: number;
};

const speakerName = (value: string, character: Character) => {
  const key = value.trim().toLowerCase();
  if (key === 'i' || key === 'me') return characterName(character);
  if (key === 'user') return '用户';
  if (isCharacterId(key)) return characterName(key);
  return value.trim();
};

export const isMemoryFact = (item: MemoryRecord): boolean => item.metadata?.record_kind === 'fact';
export const isMemorySummary = (item: MemoryRecord): boolean => item.metadata?.record_kind === 'session_summary';
export type OngoingTask = {
  title: string; goal: string; trigger: string; mode: 'once' | 'continuous';
  status: 'candidate' | 'active' | 'paused' | 'completed' | 'cancelled'; updated_at: number;
  entries: Array<{ key: string; label: string; state: string; detail: string;
    evidence: { source_id: string; quote: string; timestamp: number } }>;
};
export const ongoingTaskOf = (item: MemoryRecord): OngoingTask | undefined => {
  const value = item.metadata?.ongoing_task as OngoingTask | undefined;
  return item.metadata?.record_kind === 'ongoing_task' && value && Array.isArray(value.entries)
    && typeof value.title === 'string' && typeof value.goal === 'string'
    && ['candidate', 'active', 'paused', 'completed', 'cancelled'].includes(value.status) ? value : undefined;
};
export const isVisibleOngoingTask = (item: MemoryRecord): boolean => !!ongoingTaskOf(item)
  && !item.consolidated && !['system_seed', 'environment_preset'].includes(String(item.metadata?.source ?? ''));
export const ongoingLabel = (value: string, language = 'zh'): string => {
  const labels: Record<string, [string, string, string]> = {
    ongoing: ['关注与约定', 'Interest & agreement', '関心と約束'],
    candidate: ['候选关注', 'Possible interest', '関心の候補'], active: ['维护中', 'Active', '継続中'],
    paused: ['已暂停', 'Paused', '一時停止'], completed: ['已完成', 'Completed', '完了'],
    cancelled: ['已取消', 'Cancelled', '取り消し'], planned: ['计划中', 'Planned', '予定'],
    in_progress: ['进行中', 'In progress', '進行中'], dropped: ['已放下', 'Dropped', '中止'],
    recorded: ['已记录', 'Recorded', '記録済み'], collection: ['完整清单', 'Full collection', '全リスト'],
  };
  return labels[value]?.[language.startsWith('en') ? 1 : language.startsWith('ja') ? 2 : 0] ?? value;
};
export const ongoingSearchText = (item: MemoryRecord): string => {
  const task = ongoingTaskOf(item);
  return task ? [cleanMemoryDisplayText(task.title), cleanMemoryDisplayText(task.goal), cleanMemoryDisplayText(task.trigger),
    ...task.entries.flatMap(entry => [entry.label, cleanMemoryDisplayText(entry.detail), cleanMemoryDisplayText(entry.evidence.quote)])].join(' ') : '';
};

export type WorkRecordView = {
  session_id: string;
  title: string;
  objective: string;
  status: 'completed' | 'dropped' | 'partial' | 'blocked' | 'canceled' | 'running';
  working_directory?: string;
  turns?: number;
  auto_turns?: number;
  deliverables: string[];
  milestones: string[];
  review_notes: string[];
  lessons: string[];
  summary: string;
  remaining_work: string[];
  verified_count?: number;
  updated_at: number;
};

const WORK_RECORD_STATUSES = new Set(['completed', 'dropped', 'partial', 'blocked', 'canceled', 'running']);

export const workRecordOf = (item: MemoryRecord): WorkRecordView | undefined => {
  if (item.metadata?.record_kind !== 'work_record') return undefined;
  const raw = item.metadata?.work_record as Record<string, unknown> | undefined;
  if (!raw || typeof raw !== 'object') return undefined;
  const title = typeof raw.title === 'string' ? raw.title.trim() : '';
  const status = typeof raw.status === 'string' && WORK_RECORD_STATUSES.has(raw.status)
    ? (raw.status as WorkRecordView['status'])
    : undefined;
  if (!title || !status) return undefined;
  const toStrings = (value: unknown) =>
    Array.isArray(value) ? value.filter((entry): entry is string => typeof entry === 'string' && !!entry.trim()) : [];
  return {
    session_id: typeof raw.session_id === 'string' ? raw.session_id : String(item.metadata?.session_id ?? ''),
    title,
    objective: typeof raw.objective === 'string' ? raw.objective : '',
    status,
    working_directory: typeof raw.working_directory === 'string' ? raw.working_directory : undefined,
    turns: typeof raw.turns === 'number' ? raw.turns : undefined,
    auto_turns: typeof raw.auto_turns === 'number' ? raw.auto_turns : undefined,
    deliverables: toStrings(raw.deliverables),
    milestones: toStrings(raw.milestones),
    review_notes: toStrings(raw.review_notes),
    lessons: toStrings(raw.lessons),
    summary: typeof raw.summary === 'string' ? raw.summary : '',
    remaining_work: toStrings(raw.remaining_work),
    verified_count: typeof raw.verified_count === 'number' ? raw.verified_count : undefined,
    updated_at: typeof raw.updated_at === 'number' ? raw.updated_at : item.created_at,
  };
};

export const isVisibleWorkRecord = (item: MemoryRecord): boolean => !!workRecordOf(item)
  && !item.consolidated && !['system_seed', 'environment_preset', 'quiet_control'].includes(String(item.metadata?.source ?? ''));

export const workRecordLabel = (value: string, language = 'zh'): string => {
  const labels: Record<string, [string, string, string]> = {
    work_record: ['工作记录', 'Work record', '作業記録'],
    completed: ['已完成', 'Completed', '完了'],
    dropped: ['无需改动', 'No change needed', '変更不要'],
    partial: ['部分完成', 'Partial', '一部完了'],
    blocked: ['待处理', 'Blocked', '保留中'],
    canceled: ['已取消', 'Canceled', 'キャンセル'],
    running: ['进行中', 'Running', '進行中'],
    process: ['过程与产物', 'Process & deliverables', '経過と成果物'],
    objective: ['目标', 'Objective', '目標'],
    deliverables: ['产物', 'Deliverables', '成果物'],
    milestones: ['执行过程', 'Milestones', '実行経過'],
    review_notes: ['验收记录', 'Review history', '検収履歴'],
    lessons: ['工作经验', 'Lessons learned', '作業の教訓'],
    remaining: ['待继续', 'Remaining', '残課題'],
    verified: ['已核验', 'Verified', '検証済み'],
  };
  return labels[value]?.[language.startsWith('en') ? 1 : language.startsWith('ja') ? 2 : 0] ?? value;
};

export const workRecordSearchText = (item: MemoryRecord): string => {
  const record = workRecordOf(item);
  return record ? [
    cleanMemoryDisplayText(record.title),
    cleanMemoryDisplayText(record.objective),
    cleanMemoryDisplayText(record.summary),
    record.session_id,
    ...record.deliverables,
    ...record.milestones.map(cleanMemoryDisplayText),
    ...record.review_notes.map(cleanMemoryDisplayText),
    ...record.lessons.map(cleanMemoryDisplayText),
    ...record.remaining_work.map(cleanMemoryDisplayText),
  ].join(' ') : '';
};
/** 识图结果是「对这一张图的观察」，不是关于用户的事实：无论落在哪层都不进事实卡。 */
const isImageObservation = (item: MemoryRecord): boolean => item.metadata?.kind === 'image';
export const isVisibleMemoryFact = (item: MemoryRecord): boolean =>
  !['system_seed', 'environment_preset'].includes(String(item.metadata?.source ?? ''))
  && !!cleanMemoryDisplayText(item.content) && !item.consolidated && !isImageObservation(item)
  && !['subjective', 'observation', 'internal'].includes(String(item.metadata?.record_kind ?? ''))
  && isMemoryFact(item);

export type EventProgress = {
  id: string; title: string; phase: 'planned' | 'started' | 'progressed' | 'completed' | 'cancelled';
  detail: string; source_message_id: string; source_quote: string; recorded_at: number;
  conversationId: string;
};
export type SharedEventTimeline = { id: string; title: string; progress: EventProgress[]; conversationIds: string[]; time: number; searchText: string };

/** Derived view of evidence-backed event progress; summaries themselves are never event cards. */
export const sharedEventTimeline = (items: MemoryRecord[], records: ConversationRecord[]): SharedEventTimeline[] => {
  const originals = new Map(records.flatMap((record) => record.turns.map((turn) => [turn.id, { turn, conversationId: record.id }] as const)));
  const groups = new Map<string, SharedEventTimeline>();
  for (const item of items) {
    if (!isMemorySummary(item) || item.consolidated || item.metadata?.index_active === false || item.metadata?.event_schema_version !== 1) continue;
    const parts = item.metadata?.summary_parts;
    if (!Array.isArray(parts)) continue;
    for (const part of parts) {
      if (!Array.isArray(part?.events)) continue;
      for (const event of part.events) {
        if (!event || typeof event.id !== 'string' || typeof event.title !== 'string' || typeof event.detail !== 'string'
          || typeof event.source_quote !== 'string' || !event.source_quote.trim()
          || !['planned', 'started', 'progressed', 'completed', 'cancelled'].includes(event.phase)) continue;
        const source = originals.get(event.source_message_id);
        const cleanQuote = cleanMemoryDisplayText(event.source_quote);
        if (!source || source.turn.speaker !== 'user' || !cleanQuote
          || (!source.turn.text.includes(event.source_quote) && !cleanMemoryDisplayText(source.turn.text).includes(cleanQuote))) continue;
        let group = groups.get(event.id);
        if (!group) {
          group = { id: event.id, title: cleanMemoryDisplayText(event.title), progress: [], conversationIds: [], time: 0, searchText: '' };
          groups.set(event.id, group);
        }
        if (group.progress.some((p) => p.source_message_id === event.source_message_id)) continue;
        group.progress.push({
          ...event,
          title: cleanMemoryDisplayText(event.title),
          detail: cleanMemoryDisplayText(event.detail),
          source_quote: cleanQuote,
          recorded_at: source.turn.timestamp,
          conversationId: source.conversationId,
        });
      }
    }
  }
  for (const group of groups.values()) {
    group.progress.sort((a, b) => a.recorded_at - b.recorded_at || a.source_message_id.localeCompare(b.source_message_id));
    group.conversationIds = [...new Set(group.progress.map((p) => p.conversationId))];
    group.time = group.progress[group.progress.length - 1]?.recorded_at ?? 0;
    group.searchText = `${group.title} ${group.progress.map((p) => `${p.detail} ${p.source_quote}`).join(' ')}`;
  }
  return [...groups.values()].sort((a, b) => b.time - a.time || a.id.localeCompare(b.id));
};

/** Canonical original history has stable message IDs; never deduplicate repeated speech by content. */
const isPublicTurn = (turn: ConversationRecord['turns'][number]) =>
  turn.listener === 'all' || turn.listener === 'everyone';
const isRoomConversation = (record: ConversationRecord) => record.turns.length > 0
  && record.turns.every(isPublicTurn);

export function conversationTitle(record: ConversationRecord, character: Character, language = 'zh-CN'): string {
  const others = record.participants.filter(name => name !== character);
  const originalNames = others.map(name => name === 'user' ? '你' : characterName(name));
  // Only the server-generated default is localized; custom titles remain original.
  const room = isRoomConversation(record);
  if (record.title !== `与${originalNames.join('、')}的对话` && !(room && ['房间闲聊', '多人闲聊'].includes(record.title))) return cleanMemoryDisplayText(record.title);
  if (room) return recordText(record.participants.length > 2 ? 'gatheringConversation' : 'roomConversation', language);
  if (record.channels.length > 0 && record.channels.every(channel => channel.startsWith('wechat'))) {
    return recordText(record.channels.some(channel => channel.startsWith('wechat_group')) ? 'gatheringConversation' : 'wechatConversation', language);
  }
  return recordText(privatePetConversation(record) ? 'peerConversation' : 'desktopConversation', language);
}
/** 图片消息用识图结果当正文，`📷 [图片]` 只是没有描述时的兜底占位。 */
const turnImage = (turn: ConversationRecord['turns'][number]): MemoryImage | undefined => {
  const description = turn.visual_description?.trim();
  if (!description && !turn.image_path) return undefined;
  return { path: turn.image_path, description: description || undefined };
};
const turnText = (turn: ConversationRecord['turns'][number]): string =>
  cleanMemoryDisplayText(turn.visual_description?.trim() || turn.text);

export const conversationThreads = (records: ConversationRecord[], character: Character, language = 'zh-CN'): RecentThread[] => records.map((record) => {
  const title = conversationTitle(record, character, language);
  const participants = record.participants.map(person => person === 'user' ? recordText('conversationYou', language) : speakerName(person, character));
  return {
    id: record.id, title, participants, time: record.ended_at, startedAt: record.started_at, canonical: true,
    turns: record.turns.map(turn => ({ id: turn.id, speaker: speakerName(turn.speaker, character),
      audience: turn.channel === 'cross_character' && !isPublicTurn(turn) ? speakerName(turn.listener, character) : undefined,
      text: turnText(turn), timestamp: turn.timestamp, sticker: turn.sticker, image: turnImage(turn) })),
    items: [], searchText: [title, cleanMemoryDisplayText(record.title), ...participants, ...record.turns.map(turnText)].join(' '),
  };
}).sort((a, b) => b.time - a.time);

export type UnifiedThread = RecentThread & {
  owner: Character; sourceIds: string[]; sourceTurns: ConversationRecord['turns'];
};
type OwnedConversation = { record: ConversationRecord; owner: Character };
const privatePetConversation = (record: ConversationRecord) => record.participants.length === 2
  && record.participants.every(participant => isCharacterId(participant));
const sameSpeech = (a: ConversationRecord['turns'][number], b: ConversationRecord['turns'][number]) =>
  a.speaker === b.speaker && a.listener === b.listener && a.text === b.text
  && JSON.stringify(a.sticker) === JSON.stringify(b.sticker);
const mirroredTurn = (a: ConversationRecord['turns'][number], b: ConversationRecord['turns'][number], sameSession: boolean) => {
  if (a.utterance_id && b.utterance_id) return a.utterance_id === b.utterance_id;
  return a.id === b.id || (sameSession && sameSpeech(a, b) && Math.abs(a.timestamp - b.timestamp) <= 30);
};

/** Merge owned histories by speech identity, keeping each original source addressable. */
export function unifiedConversationThreads(primary: ConversationRecord[], others: ConversationRecord[], language = 'zh-CN'): UnifiedThread[] {
  const groups: OwnedConversation[][] = [];
  const fallbackOwner = CHARACTER_IDS[0] ?? '';
  for (const entry of [...primary, ...others].map(record => ({ record, owner: record.owner ?? fallbackOwner }))) {
    const room = isRoomConversation(entry.record);
    if (!room && !privatePetConversation(entry.record)) {
      groups.push([entry]);
      continue;
    }
    const publicIds = new Set(room ? entry.record.turns.flatMap(turn => turn.utterance_id ? [turn.utterance_id] : []) : []);
    const matches = groups.filter(group => group.some(peer => {
      if (peer.owner === entry.owner) return false;
      if (room) return isRoomConversation(peer.record) && peer.record.turns.some(turn => turn.utterance_id && publicIds.has(turn.utterance_id));
      return privatePetConversation(peer.record) && !isRoomConversation(peer.record)
        && peer.record.turns.some(a => entry.record.turns.some(b => mirroredTurn(a, b,
          !!entry.record.source_session_id && entry.record.source_session_id === peer.record.source_session_id)));
    }));
    if (!matches.length) groups.push([entry]);
    else {
      matches[0].push(entry);
      for (const group of matches.slice(1)) { matches[0].push(...group); groups.splice(groups.indexOf(group), 1); }
    }
  }
  return groups.map(group => {
    // A mirror can be saved later than the original. Earliest occurrence owns timing.
    const occurrences = group.flatMap(({ record, owner }) => record.turns.map(turn => ({ turn, record, owner })))
      .sort((a, b) => a.turn.timestamp - b.turn.timestamp);
    const kept: typeof occurrences = [];
    const paired = new Set<string>();
    for (const occurrence of occurrences) {
      const mirror = kept.findIndex((peer, index) => {
        if (peer.turn.utterance_id && occurrence.turn.utterance_id) return peer.turn.utterance_id === occurrence.turn.utterance_id;
        // Match legacy mirrors one-for-one; repeated speech in one history is retained.
        return !isPublicTurn(peer.turn) && !isPublicTurn(occurrence.turn)
          && peer.owner !== occurrence.owner && !paired.has(`${index}:${occurrence.owner}`)
          && mirroredTurn(peer.turn, occurrence.turn, !!peer.record.source_session_id
            && peer.record.source_session_id === occurrence.record.source_session_id);
      });
      if (mirror < 0) kept.push(occurrence);
      else paired.add(`${mirror}:${occurrence.owner}`);
    }
    const initiator = kept[0]?.turn.speaker;
    const primary = group.find(entry => entry.owner === initiator) ?? group[0];
    const merged = { ...primary.record, turns: kept.map(entry => entry.turn),
      participants: [...new Set(group.flatMap(entry => entry.record.participants))],
      started_at: Math.min(...group.map(entry => entry.record.started_at)),
      ended_at: Math.max(...group.map(entry => entry.record.ended_at)) };
    return { ...conversationThreads([merged], primary.owner, language)[0], owner: primary.owner,
      sourceIds: group.map(entry => entry.record.id), sourceTurns: merged.turns };
  }).sort((a, b) => b.time - a.time);
}
