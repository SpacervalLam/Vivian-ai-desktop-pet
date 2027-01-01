// Render loaded MemoryPage branches with production JSX; no Tauri window or app data needed.
import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { mkdir } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { recordTranslations } from '../src/i18n/records.js';
globalThis.__memoryLanguage = 'zh-CN';
globalThis.__memoryTranslate = (key, options = {}) => {
  const value = recordTranslations[globalThis.__memoryLanguage][key.replace(/^records\./, '')] ?? options.defaultValue ?? key;
  return value.replace(/\{\{(\w+)\}\}/g, (_, name) => String(options[name] ?? ''));
};
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const out = path.join(root, 'tmp', 'memory-page-render');
await mkdir(out, { recursive: true });
await build({
  stdin: { contents: `import React from 'react-original'; import {renderToStaticMarkup} from 'react-dom/server';
    import Page from './src/components/mind-inspector/pages/MemoryPage';
    import {registerCharacters} from './src/characters';
    registerCharacters([{id:'vivian',name:'Vivian'},{id:'nana',name:'Nana'},{id:'deepseek',name:'DeepSeek'},{id:'claude',name:'Claude'}]);
    export function render(states,props={}) {globalThis.__memoryStates=[states[0],states[1],states[1],100,...states.slice(2)]; return renderToStaticMarkup(React.createElement(Page,props));}`,
    resolveDir: root, loader: 'tsx' },
  outfile: path.join(out, 'page.mjs'), bundle: true, platform: 'node', format: 'esm',
  external: ['react-original', 'react-dom/server', 'react/jsx-runtime'], loader: { '.css': 'empty' },
  plugins: [{ name: 'loaded-page-fixtures', setup(b) {
    b.onResolve({ filter: /^react-i18next$/ }, () => ({ path: 'translation', namespace: 'translation' }));
    b.onLoad({ filter: /.*/, namespace: 'translation' }, () => ({ contents: `export const useTranslation=()=>({t:globalThis.__memoryTranslate,i18n:{language:globalThis.__memoryLanguage,resolvedLanguage:globalThis.__memoryLanguage}});` }));
    b.onResolve({ filter: /^react$/ }, () => ({ path: 'react', namespace: 'fixture' }));
    b.onLoad({ filter: /.*/, namespace: 'fixture' }, () => ({ contents: `import original from 'react-original';
      export default original; export const {createElement,Fragment,memo,forwardRef,createContext,useContext,useReducer,useLayoutEffect,useId}=original;
      export const useState=initial=>[globalThis.__memoryStates.length?globalThis.__memoryStates.shift():initial,()=>{}];
      export const useMemo=fn=>fn();export const useCallback=fn=>fn;export const useRef=value=>({current:value});export const useEffect=()=>{};` }));
    b.onResolve({ filter: /^react-original$/ }, () => ({ path: pathToFileURL(path.join(root, 'node_modules/react/index.js')).href, external: true }));
    b.onResolve({ filter: /^@tauri-apps\/api\// }, (args) => ({ path: args.path, namespace: 'tauri' }));
    b.onLoad({ filter: /.*/, namespace: 'tauri' }, () => ({ contents: `export const invoke=()=>Promise.resolve([]);export const listen=()=>Promise.resolve(()=>{});export const convertFileSrc=x=>x;export const emit=()=>{};export const getCurrentWindow=()=>({});` }));
    b.onResolve({ filter: /StickerImage$/ }, () => ({ path: 'sticker', namespace: 'sticker' }));
    b.onLoad({ filter: /.*/, namespace: 'sticker' }, () => ({ contents: 'export default function Sticker(){return null}' }));
  } }],
});
const { render } = await import(pathToFileURL(path.join(out, 'page.mjs')).href);
const records = [{ id: 'conversation-one', title: '与你的对话', started_at: 1000, ended_at: 1010,
  participants: ['user', 'vivian'], channels: ['direct'], turns: [
    { id: 'user-original', speaker: 'user', listener: 'vivian', text: '明天见（挥手）', timestamp: 1000 },
    { id: 'pet-original', speaker: 'vivian', listener: 'user', text: '好呀（点头）', timestamp: 1010 },
  ] }];
const base = { importance: .7, created_at: 1000, tags: [] };
const items = [
  { ...base, id: 'fact', memory_type: 'long_term', content: '用户曾计划于2024-12-31下午见面', metadata: { record_kind: 'fact', event_state: 'planned', event_date: '2024-12-31', source_timestamp: new Date(2024, 11, 30, 10).getTime() / 1000, source_quote: '明天见', conversation_id: 'conversation-one' } },
  { ...base, id: 'summary', memory_type: 'session_summary', content: '约好明天再见（时间待定）', metadata: { record_kind: 'session_summary', conversation_id: 'conversation-one', title: '下次见面', summary_status: 'complete' } },
  { ...base, id: 'legacy', memory_type: 'casual_conversation', tags: ['cross_character', 'dialogue', 'topic_summary'], content: 'Vivian 和我聊天：她说：你好；我回复她：你好', metadata: { record_kind: 'internal' } },
  { ...base, id: 'empty-checkpoint', memory_type: 'session_summary', content: '', metadata: { record_kind: 'session_summary', summary_status: 'no_content' } },
];
const page = (layer) => render([layer, '', items, records, [], new Set(), '', '', '', false, '', new Set()]);
const recent = page('recent');
assert.match(recent, /明天见/); assert.match(recent, /memory-action-text/);
assert.match(recent, /查看会话摘要/); assert.match(recent, /更新摘要/);
assert.equal((recent.match(/class="memory-thread"/g) ?? []).length, 1);
for (const layer of ['facts']) {
  const html = page(layer);
  assert.equal(html.includes('memory-action-text'), false);
  assert.equal(html.includes('Vivian 和我聊天'), false);
  assert.match(html, /查看原始会话/);
  assert.match(html, /原计划日期已过，结果未确认/);
  assert.match(html, /<time>2024\/12\/30/);
  assert.match(html, /用户曾计划于2024-12-31下午见面/);
  assert.match(html, /明天见/);
  assert.equal((html.match(/class="memory-entry memory-entry-/g) ?? []).length, 1);
}
assert.equal(page('episodes').includes('约好明天再见（时间待定）'), false);
console.log('loaded MemoryPage: original dialogue, facts and session summaries render correctly');

const secondRecord = { ...records[0], id: 'conversation-two', turns: [
  { ...records[0].turns[0], id: 'second-original', text: '另一张卡片的原话' },
] };
const secondSummary = { ...items[1], id: 'summary-two', content: '另一张卡片的摘要',
  metadata: { ...items[1].metadata, conversation_id: 'conversation-two' } };
const localView = (layer, key) => render([layer, '', [...items, secondSummary],
  [...records, secondRecord], [], new Set(), '', '', '', false, '', new Set([key])]);
const switchedRecent = localView('recent', 'vivian:thread:conversation-one');
assert.match(switchedRecent, /约好明天再见（时间待定）/);
assert.match(switchedRecent, /另一张卡片的原话/);
assert.equal(switchedRecent.includes('另一张卡片的摘要'), false);
assert.equal(switchedRecent.includes('memory-action-text'), false);
assert.equal((switchedRecent.match(/class="memory-thread"/g) ?? []).length, 2);
const eventItems = [ { ...items[1], metadata: { ...items[1].metadata, event_schema_version: 1, summary_parts: [{ events: [
  { id: 'meeting', title: '约定再见', phase: 'planned', detail: '约好明天见面（地点待定）', source_message_id: 'user-original', source_quote: '明天见（挥手）' },
] }] } }, { ...secondSummary, metadata: { ...secondSummary.metadata, event_schema_version: 1, summary_parts: [{ events: [
  { id: 'meeting', title: '约定再见', phase: 'progressed', detail: '后来确认了见面安排', source_message_id: 'second-original', source_quote: '另一张卡片的原话' },
] }] } } ];
const timeline = render(['episodes', '', eventItems, [...records, secondRecord], [], new Set(), '', '', '', false, '', new Set()]);
assert.equal((timeline.match(/class="memory-event-card"/g) ?? []).length, 1);
assert.match(timeline, /2 次会话 · 2 条进展/);
assert.match(timeline, /约好明天见面（地点待定）/);
assert.match(timeline, /查看来源会话/);
assert.equal(timeline.includes('memory-action-text'), false);
assert.equal(timeline.includes('约好明天再见（时间待定）'), false);
console.log('independent conversation views and cross-conversation event timeline render correctly');

const emptyHistory = render(['recent', '', [...items, { ...base, id: 'obsolete-dialogue', memory_type: 'short_term', content: '旧对白不得回填', tags: ['dialogue_turn'], metadata: { speaker: 'user' } }], [], [], new Set(), '', '', '', false, '', new Set()]);
assert.equal(emptyHistory.includes('旧对白不得回填'), false);
assert.equal(emptyHistory.includes('class="memory-thread"'), false);
const combined = render(['recent', '', items, records,
  [{ ...secondRecord, id: 'nana:conversation-two', title: 'Nana 的对话', ended_at: 2000,
    turns: [{ ...secondRecord.turns[0], speaker: 'nana', text: 'Nana 的原话' }] }],
  new Set(), '', '', '', false, '', new Set()], { embedded: true });
assert.match(combined, /Nana 的原话/);
assert.match(combined, /明天见/);
assert.equal((combined.match(/class="memory-thread"/g) ?? []).length, 2);
assert.ok(combined.indexOf('Nana 的对话') < combined.indexOf('桌面交谈'));
assert.equal(combined.includes('memory-character-switch'), false);
console.log('unified history: both characters render together in time order without a character switch');
for (const [language, label] of [['en', 'View Summary'], ['ja', '会話の要約を見る']]) {
  globalThis.__memoryLanguage = language;
  const localized = page('recent');
  assert(localized.includes(label));
  assert(localized.includes('明天见'), 'original conversation content stays intact');
  assert(!localized.includes('查看会话摘要'), 'built-in memory actions follow the selected language');
  assert(localized.includes(language === 'en' ? 'Desktop conversation' : 'デスクトップでの会話'));
  assert(!localized.includes('与你的对话'), 'server-generated conversation titles are localized too');
}
globalThis.__memoryLanguage = 'zh-CN';
const petRecord = owner => ({ owner, id: `${owner}:pet-session`, source_session_id: 'shared-session',
  title: owner === 'vivian' ? '与Nana的对话' : '与Vivian的对话', participants: ['vivian', 'nana'],
  channels: ['cross_character'], started_at: 1000, ended_at: 1010, turns: [
    { id: `${owner}-opening`, utterance_id: 'opening', speaker: 'nana', listener: 'vivian', text: '一起喝茶吧', timestamp: 1000, channel: 'cross_character' },
    { id: `${owner}-answer`, utterance_id: 'answer', speaker: 'vivian', listener: 'nana', text: '我来准备茶杯', timestamp: 1010, channel: 'cross_character' },
  ] });
const mirrorSummary = { ...items[1], metadata: { ...items[1].metadata, conversation_id: 'vivian:pet-session' } };
const mergedHistory = render(['recent', '', [mirrorSummary], [petRecord('vivian')], [petRecord('nana')],
  new Set(), '', '', '', false, '', new Set()]);
assert.equal((mergedHistory.match(/class="memory-thread"/g) ?? []).length, 1);
assert.match(mergedHistory, /桌宠交谈/);
assert.equal((mergedHistory.match(/一起喝茶吧/g) ?? []).length, 1);
assert.equal((mergedHistory.match(/我来准备茶杯/g) ?? []).length, 1);
assert.match(mergedHistory, /2 条消息/);
assert.match(mergedHistory, /查看会话摘要/, 'summary from the other history remains available');
const mirrorFact = { ...items[0], metadata: { ...items[0].metadata, conversation_id: 'vivian:pet-session' } };
const mergedFacts = render(['facts', '', [mirrorFact], [petRecord('vivian')], [petRecord('nana')],
  new Set(), '', '', '', false, '', new Set()]);
assert.match(mergedFacts, /查看原始会话/, 'evidence keeps its original-history link after merging');
const titleSearch = render(['recent', 'Nana', [], [petRecord('vivian')], [petRecord('nana')],
  new Set(), '', '', '', false, '', new Set()]);
assert.match(titleSearch, /桌宠交谈/);
console.log('merged pet history: neutral title, unique turns, summary aliases, evidence links and participant search passed');

const taskItem = { ...base, id: 'vivian:ongoing', content: '摘要只保留近期项目', memory_type: 'project',
  metadata: { record_kind: 'ongoing_task', ongoing_task: {
    title: '番剧清单', goal: '维护看番记录', trigger: '追番进展', status: 'candidate', mode: 'continuous', updated_at: 2000,
    entries: [{key: 'frieren', label: '葬送的芙莉莲<script>', state: 'planned', detail: '以后想看',
      evidence: {source_id: 'user-original', quote: '想看芙莉莲', timestamp: 1000}}],
  } } };
for (const language of ['zh-CN','en','ja']) {
  globalThis.__memoryLanguage = language;
  const html = render(['facts', '芙莉莲', [taskItem], records, [], new Set(), '', '', '', false, '', new Set()]);
  assert.match(html, /葬送的/);
  assert.match(html, /&lt;script&gt;/);
  assert.equal(html.includes('<script>'), false);
  assert.match(html, /<details/);
  assert.match(html, /想看/);
  assert.match(html, new RegExp(language === 'en' ? 'Possible interest' : language === 'ja' ? '関心の候補' : '候选关注'));
}
globalThis.__memoryLanguage = 'zh-CN';
console.log('ongoing collection: candidate status, full-entry search, localization and safe rendering passed');

const workItem = { ...base, id: 'vivian:work:vivian:code-1', content: '[工作记录] 新闻简报 PPT', memory_type: 'project',
  metadata: { record_kind: 'work_record', source: 'work_session', session_id: 'code-1', title: '新闻简报 PPT', work_record: {
    session_id: 'code-1', title: '新闻简报 PPT<script>', objective: '搜集今日科技新闻并产出两页 PPT', status: 'completed',
    turns: 2, auto_turns: 1, verified_count: 1, updated_at: 2100,
    deliverables: ['G:/work/brief.pptx'],
    milestones: ['[dispatched] 第1轮抓取资讯', '[auto_turn] 第2轮补图与导出'],
    review_notes: ['第1轮缺少来源', '第2轮核对了出处'],
    lessons: ['简报逐页标注来源<script>'],
    summary: '两页科技新闻简报已导出至 brief.pptx。',
    remaining_work: [],
  } } };
for (const language of ['zh-CN', 'en', 'ja']) {
  globalThis.__memoryLanguage = language;
  const html = render(['facts', 'brief.pptx', [workItem], records, [], new Set(), '', '', '', false, '', new Set()]);
  assert.match(html, /新闻简报/);
  assert.match(html, /&lt;script&gt;/);
  assert.equal(html.includes('<script>'), false);
  assert.match(html, /memory-work-record/);
  assert.match(html, /第2轮补图与导出/);
  assert.match(html, /第2轮核对了出处/);
  assert.match(html, /简报逐页标注来源&lt;script&gt;/);
  assert.match(html, new RegExp(language === 'en' ? 'Lessons learned' : language === 'ja' ? '作業の教訓' : '工作经验'));
  assert.equal((html.match(/<h3 class="memory-session-title">/g) ?? []).length, 1, 'work record title renders once without duplication');
  assert.match(html, new RegExp(language === 'en' ? 'Work record' : language === 'ja' ? '作業記録' : '工作记录'));
}
globalThis.__memoryLanguage = 'zh-CN';
console.log('work record: process milestones, deliverables search, localization and safe rendering passed');

const companionFacts=['deepseek','claude'].map(owner=>({...base,id:owner+':fact',memory_type:'long_term',content:owner+' preference',metadata:{record_kind:'fact'}}));
const companionHtml=render(['facts','',companionFacts,[],[],new Set(),'','','',false,'',new Set()]);
assert.match(companionHtml,/DeepSeek/);assert.match(companionHtml,/Claude/);
assert.match(companionHtml,/deepseek preference/);assert.match(companionHtml,/claude preference/);
console.log('New companion facts: original content and correct role attribution render together.');

const topic = { id: 'interview', subject: '（你从忙碌状态下被用户呼唤）面试进展', owner: 'vivian', turns: 3, updated: 1000, muted: true, status: 'closed' };
const topicPage = render(['topics', '', [], [], [], new Set(), '', '', '', false, '', new Set(), null,
  [topic], { interview: [{ id: 'm1', content: '[User says to everyone] （你从忙碌状态下被用户呼唤）\n通过第一轮面试' }] }]);
assert.match(topicPage, /面试进展/);
assert.equal(topicPage.includes('不主动提及'), false);
assert.equal(topicPage.includes('停止主动提及'), false);
assert.equal(topicPage.includes('允许主动提及'), false);
assert.equal(topicPage.includes('已结束'), false);
assert.equal(topicPage.includes('已搁置'), false);
assert.equal(topicPage.includes('进行中'), false);
assert.equal(topicPage.includes('待跟进'), false);
assert.match(topicPage, /通过第一轮面试/);
assert.equal(topicPage.includes('你从忙碌状态下被用户呼唤'), false);
assert.equal(topicPage.includes('User says to everyone'), false);
