// 提示词规则同构守卫：三语气块必须拥有相同的 tag 集合与顺序，
// 且每条规则只在一个文件里拥有主权。离线运行，不依赖 cargo/网络。
import { readFile, readdir } from 'node:fs/promises';
import assert from 'node:assert/strict';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const dir = path.join(root, 'src-tauri', 'prompts', 'framework');
const read = async name => (await readFile(path.join(dir, name), 'utf8')).replace(/\r\n/g, '\n');

// 提取 [TAG]...[/TAG] 内每条规则的首个 token（规则名），保持出现顺序。
const ruleNames = (text, tag) => {
  const open = `[${tag}]`;
  const close = `[/${tag}]`;
  const start = text.indexOf(open);
  const end = text.indexOf(close);
  assert.ok(start >= 0 && end > start, `${tag} 缺失或未闭合`);
  return text
    .slice(start + open.length, end)
    .split('\n')
    .map(line => line.trim())
    .filter(Boolean)
    .map(line => line.split(/\s+/)[0]);
};

const BLOCKS = [
  ['CHAT_STYLE_RULES', 'chat_style'],
  ['HUMAN_FEEL_RULES', 'human_feel'],
  ['RHYTHM_RULES', 'conversation_rhythm'],
];

for (const [tag, base] of BLOCKS) {
  const names = {};
  for (const lang of ['zh', 'en', 'ja']) names[lang] = ruleNames(await read(`${base}.${lang}.md`), tag);
  assert.ok(names.zh.length > 0, `${base} 规则为空`);
  assert.deepEqual(names.zh, names.en, `${base}: zh/en 规则集合或顺序不一致`);
  assert.deepEqual(names.ja, names.en, `${base}: ja/en 规则集合或顺序不一致`);
}

// 标题约定：文件首行只能是本地化 `##` 标题或规则标签；`[TAG]` 是运行时段落标识，
// 二者不再混用到同一个「本轮指令」文件里。
const firstLine = text => text.split('\n').find(line => line.trim()) ?? '';
for (const base of ['chat_style', 'human_feel', 'conversation_rhythm', 'banned_phrases', 'conversation_focus']) {
  for (const lang of ['zh', 'en', 'ja']) {
    const first = firstLine(await read(`${base}.${lang}.md`));
    assert.ok(first.startsWith('##') || first.startsWith('['), `${base}.${lang} 首行既不是标题也不是标签: ${first}`);
  }
}
for (const lang of ['zh', 'en', 'ja']) {
  const focus = await read(`conversation_focus.${lang}.md`);
  assert.ok(firstLine(focus).startsWith('[CURRENT COMPANION TURN]'), `conversation_focus.${lang} 应以标签开头`);
  assert.ok(!/^## /m.test(focus), `conversation_focus.${lang} 不应再叠 markdown 标题`);
}
// 禁止裸大写伪标题：它既不是 markdown 标题也不是可检索标签，三套机制并存就来自这里。
for (const name of (await readdir(dir)).filter(name => name.endsWith('.md'))) {
  const bare = (await read(name)).split('\n')
    .map(line => line.trim())
    .filter(line => /^[A-Z][A-Z ]{6,}$/.test(line));
  assert.deepEqual(bare, [], `${name} 使用了裸大写伪标题`);
}

// 沉默协议只能引用运行时格式，不能在语气文件里硬编码某条链路的 JSON 字面量。
for (const lang of ['zh', 'en', 'ja']) {
  const rhythm = await read(`conversation_rhythm.${lang}.md`);
  assert.ok(!rhythm.includes('"no_reply"'), `conversation_rhythm.${lang} 硬编码了聊天链路的沉默 JSON`);
}

// 服务腔/空鼓励只在 banned_phrases 里定义；语气文件不重复。
assert.ok(!(await read('chat_style.zh.md')).includes('客服'), '服务腔规则应只存在于 banned_phrases');
assert.ok(!(await read('chat_style.en.md')).includes('service closer'), '服务腔规则应只存在于 banned_phrases');

// current_thought 拥有 intent/source/evidence 契约；personal_thought 只讲连续性行为。
const personalThought = await read('personal_thought.en.md');
for (const token of ['conversation_intent', 'social_urge', 'ask_peer', 'share_peer', 'follow_up', 'Ordinary weather']) {
  assert.ok(!personalThought.includes(token), `personal_thought.en.md 不应复述 ${token}（真源在 current_thought / schema）`);
}

// 天气关心的具体门槛在 weather_care.*；主动陪伴只保留一个指针。
const proactive = await read('proactive_companionship.en.md');
assert.ok(proactive.includes('user-confirmed upcoming trip'), '主动陪伴需保留天气机会的指针');
assert.ok(!proactive.includes('US AQI'), 'AQI 细节只属于 weather_care.en.md');

console.log('prompt rule parity: ok');
