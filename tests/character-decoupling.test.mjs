import { packageIds } from './helpers/character-asset-path.mjs';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';

const ALL_PACKS = packageIds();
const PEER_PATTERNS = {
  vivian: /\bvivian\b|薇薇安|ヴィヴィアン/i,
  nana: /\bnana\b|娜娜|ナナ/i,
  chatgpt: /\bchatgpt\b/i,
  claude: /\bclaude\b|小克|クロード/i,
  deepseek: /\bdeepseek\b|ディープシーク/i,
};
const ANY_FIVE_RE = /\b(vivian|nana|chatgpt|claude|deepseek)\b|薇薇安|娜娜|小克|ヴィヴィアン|ナナ|クロード|ディープシーク/i;

function filterPeerBlocks(text, peerPresent) {
  if (!text.includes('<!-- peer:')) return text;
  let sectionSkip = null;
  let paragraphSkip = null;
  const out = [];
  for (const line of text.split(/\r?\n/)) {
    const tagMatch = line.match(/<!--\s*peer:([a-z0-9-]+)\s*-->/i);
    if (tagMatch) {
      const peerId = tagMatch[1].toLowerCase();
      const plain = line.replace(tagMatch[0], '').trimEnd();
      const keep = peerPresent(peerId);
      if (sectionSkip === true && !plain.trimStart().startsWith('#')) continue;
      if (plain.trim() === '') {
        paragraphSkip = !keep;
        continue;
      }
      if (plain.trimStart().startsWith('#')) {
        sectionSkip = !keep;
        paragraphSkip = null;
        if (keep) out.push(plain);
        continue;
      }
      if (sectionSkip === true || paragraphSkip === true) continue;
      if (keep) out.push(plain);
      continue;
    }
    if (line.trimStart().startsWith('#')) {
      sectionSkip = null;
      paragraphSkip = null;
      out.push(line);
      continue;
    }
    if (line.trim() === '') {
      paragraphSkip = null;
      if (sectionSkip !== true) out.push('');
      continue;
    }
    if (sectionSkip === true || paragraphSkip === true) continue;
    out.push(line);
  }
  return out.join('\n');
}

async function exists(relPath) {
  try {
    await fs.access(relPath);
    return true;
  } catch {
    return false;
  }
}

async function walkFiles(dir) {
  const out = [];
  for (const entry of await fs.readdir(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...(await walkFiles(full)));
    else out.push(full);
  }
  return out;
}

// 1. Zero atlas images anywhere in character-packs or runtime/packaging code.
for (const pack of ALL_PACKS) {
  const chibiDir = path.join('character-packs', pack, 'assets', 'chibi');
  const chibiFiles = await fs.readdir(chibiDir);
  assert.deepEqual(
    chibiFiles.filter(f => f.includes('-atlas')),
    [],
    `${pack} must not contain any atlas file`,
  );
  assert.ok(
    chibiFiles.includes(`${pack}-idle-animated.webp`) || chibiFiles.includes(`${pack}-idle-sheet.webp`),
    `${pack} must provide idle-animated or idle-sheet without atlas`,
  );
  const manifest = JSON.parse(await fs.readFile(path.join('character-packs', pack, 'character.json'), 'utf8'));
  for (const file of Object.keys(manifest.files ?? {})) {
    if (file.startsWith('assets/record-art/') || file === 'prompts/example_revisions.json') {
      assert.ok(await exists(path.join('character-packs', pack, file)), file);
    }
  }
  for (const field of ['files', 'anchors', 'scales']) {
    for (const key of Object.keys(manifest[field] ?? {})) {
      assert.equal(key.includes('-atlas.webp'), false, `${pack}/character.json ${field} still contains ${key}`);
    }
  }
}

const atlasCodeGuards = [
  ['src/chibi/motionRegistry.ts', /-atlas\.webp|ATLAS_COLS|ATLAS_ROWS|vocab\.atlas/],
  ['src/components/ChibiPetCanvas.css', /--atlas-url/],
  ['src/components/settings/CharacterPackageSettings.tsx', /atlas_path|character-pack-atlas|-atlas\.webp/],
  ['src/characterPackages.ts', /atlas_path/],
  ['src-tauri/src/character_packages.rs', /-atlas\.webp|atlas_path/],
  ['src-tauri/src/remote/frontend/index.html', /--atlas-url|-atlas\.webp/],
  ['scripts/package-characters.py', /required.*-atlas\.webp/],
  ['scripts/compress-chibi.mjs', /\(sheet\|atlas\)|endsWith\('-atlas\.webp'\)/],
];
for (const [file, pattern] of atlasCodeGuards) {
  const src = await fs.readFile(file, 'utf8');
  const body = file.endsWith('.rs') ? src.split('#[cfg(test)]')[0] : src;
  assert.equal(pattern.test(body), false, `${file} still references obsolete atlas pattern ${pattern}`);
}

// 2. Character assets, stickers, revisions, and chibi calibration tables are decoupled from core.
assert.equal(await exists('public/record-art'), false, 'public/record-art must stay inside character packs');

assert.deepEqual(await fs.readdir('public/stickers'), ['catalog.json'], 'public/stickers must contain zero character stickers');
assert.deepEqual(JSON.parse(await fs.readFile('public/stickers/catalog.json', 'utf8')), []);
const optionalResources = JSON.parse(await fs.readFile('src/optional-resources.json', 'utf8'));
assert.equal(
  optionalResources.flatMap(row => row.files ?? []).some(f => ANY_FIVE_RE.test(f)),
  false,
  'optional-resources.json files must not reference any character pack',
);

for (const table of [
  'src/chibi/animations.json',
  'src/chibi/defaultSize.json',
  'src/chibi/bottomDock.json',
  'src/chibi/blinkPatches.json',
  'src/chibi/frameAnchors.json',
  'src/chibi/frameScales.json',
]) {
  const raw = await fs.readFile(table, 'utf8');
  assert.equal(ANY_FIVE_RE.test(raw), false, `${table} still embeds character-specific entries`);
  assert.equal(/"atlas"\s*:|-atlas\.webp/.test(raw), false, `${table} still references atlas`);
}

assert.equal(await exists('src-tauri/prompts/characters'), false, 'example_revisions.json should live inside character packs');

for (const lang of ['zh', 'en', 'ja']) {
  const presentation = JSON.parse(await fs.readFile(`src-tauri/prompts/presentation/${lang}.json`, 'utf8'));
  for (const [key, val] of Object.entries(presentation)) {
    assert.equal(ANY_FIVE_RE.test(key) || ANY_FIVE_RE.test(String(val)), false, `${lang}.json still references a character in ${key}`);
  }
  for (const fw of ['banned_phrases', 'safety', 'speaker_prefix']) {
    const content = await fs.readFile(`src-tauri/prompts/framework/${fw}.${lang}.md`, 'utf8');
    assert.equal(ANY_FIVE_RE.test(content), false, `framework/${fw}.${lang}.md still mentions a specific character`);
  }
}

const taskCatalog = JSON.parse(await fs.readFile('src-tauri/prompts/routing/task_catalog.json', 'utf8'));
assert.equal(taskCatalog.tasks.some(t => t.id.startsWith('companion_')), false);

// 3. Core Rust modules must not hardcode persona/prompt/fallback branches for any of the 5 characters.
const rustForbiddenPatterns = [
  ['src-tauri/src/tools/tool_call_manager.rs', /傲娇、嘴硬心软|is_nana/],
  ['src-tauri/src/brain/chat_chain.rs', /Vivian：/],
  ['src-tauri/src/tools/builtin/memory_tools.rs', /Vivian 当前状态|Vivian's current state/],
  ['src-tauri/src/tools/builtin/notebook_tools.rs', /vivian\s*\/\s*nana/i],
  ['src-tauri/src/tools/builtin/scheduler_tools.rs', /Vivian 会发送|Vivian sends|Vivianが/],
  ['src-tauri/src/tools/builtin/cross_character_tools.rs', /薇薇安|娜娜|"vivian"|"nana"|"deepseek"|"claude"/],
  ['src-tauri/src/persona/schemas.rs', /Do not claim to be Vivian|九尾妖狐/],
  ['src-tauri/src/config/manager.rs', /你是Vivian|String::from\("Vivian"\)|"Vivian"\.to_string\(\)|shortcut_(nana|deepseek|claude)/],
  ['src-tauri/src/config/catalog.rs', /Vivian\s*的|Nana\s*的|DeepSeek 文字快捷键|Claude 文字快捷键|base\.shortcut_(nana|deepseek|claude)/],
  ['src-tauri/src/proactive/peer_social.rs', /"(vivian|nana|chatgpt|claude|deepseek)"\s*=>/],
  ['src-tauri/src/proactive/thought_trigger.rs', /"(vivian|nana|chatgpt|claude|deepseek)"\s*\|/i],
  ['src-tauri/src/pipeline/steps/prompt.rs', /"(vivian|nana|chatgpt|claude|deepseek)"\s*=>/],
  ['src-tauri/src/commands/engine.rs', /"(vivian|nana|chatgpt|claude|deepseek)"/],
  ['src-tauri/src/commands/sns.rs', /id\s*==\s*"deepseek"/],
  ['src-tauri/src/chat_partner.rs', /unregister\("deepseek"\)|unregister\("claude"\)/],
  ['src-tauri/src/sns_store.rs', /"deepseek"\s*\|\s*"claude"|\/icons\/deepseek\.webp/],
  ['src-tauri/src/speech/realtime_voice.rs', /character_id\s*!=\s*"vivian"/],
  ['src-tauri/src/emotion/bridge.rs', /Vivian/],
  ['src-tauri/src/stickers.rs', /"vivian_ds_"/],
];
for (const [file, pattern] of rustForbiddenPatterns) {
  const src = await fs.readFile(file, 'utf8');
  const prod = src
    .split('#[cfg(test)]')[0]
    .split(/\r?\n/)
    .filter(line => !line.trimStart().startsWith('//'))
    .join('\n');
  assert.equal(pattern.test(prod), false, `${file} still matches forbidden character pattern ${pattern}`);
}

// 4. Desktop UI, CSS, i18n, and Mobile Web must not hardcode any of the 5 characters.
const uiForbiddenPatterns = [
  ['src/components/ChibiPetCanvas.css', /vivian-atlas|chibi-pet-(vivian|nana|chatgpt|claude|deepseek)/],
  ['src/components/ChibiPetCanvas.tsx', /characterId\s*!==\s*'claude'/],
  ['src/components/ClipboardHint.css', /\.is-(vivian|nana|chatgpt|claude|deepseek)/],
  ['src/components/InputDialog.css', /quick-compose--(vivian|nana|chatgpt|claude|deepseek)/],
  ['src/components/ScreenSelectionWindow.css', /\.avatar-(vivian|nana|chatgpt|claude|deepseek)/],
  ['src/components/SkeletalRigPreview.tsx', /\['deepseek',\s*'claude'\]/],
  ['src/components/mind-inspector/pages/MemoryPage.css', /\.is-(vivian|nana|chatgpt|claude|deepseek)/],
  ['src/components/settings/AboutTab.tsx', /resolveAvatarUrl\('vivian'\)/],
  ['src/components/mind-inspector/pages/CodeAgentPageNew.tsx', /Vivian\s*&\s*Nana/],
  ['src/i18n/records.js', /vivian|nana/i],
  ...['index', 'windows', 'catalogs', 'locales/zh-CN', 'locales/en', 'locales/ja'].map(name => [
    `src/i18n/${name}.ts`,
    /routing_companion_(vivian|nana|chatgpt|claude|deepseek)|field_shortcut_(nana|deepseek|claude)|shortcut_(deepseek|claude)_help|partner_name_deepseek|char_(vivian|nana|deepseek|claude)|\b(vivian|nana)\s*:\s*['"](Vivian|Nana)['"]/,
  ]),
  ['src/chibi/petDirector.ts', /\b(vivian|nana|chatgpt|claude|deepseek)\b/i],
  ['src-tauri/prompts/execution/spoken-assignment.en.md', ANY_FIVE_RE],
  ['scripts/package-characters.py', /SETUP_CHARACTERS|\b(nana|chatgpt|claude|deepseek)\b|['"]vivian['"]/i],
  ['scripts/package-small.mjs', /SETUP_(VIVIAN|NANA|CHATGPT|CLAUDE|DEEPSEEK)_ZIP/],
  ['src-tauri/src/remote/frontend/index.html', /petSlotVivian|border-vivian|characterNames=\{vivian|PET_CHARS\s*=\s*\['vivian'|Vivian\s*&amp;\s*Nana|Vivian&Nana|data-character="nana"/],
  ['src-tauri/src/remote/frontend/manifest.webmanifest', /Vivian\s*&\s*Nana|Vivian&Nana/],
  ['src-tauri/src/remote/frontend/companion-ui.css', /owner-(vivian|nana)/],
  ['src-tauri/src/remote/frontend/companion-ui.js', /owner-(vivian|nana)|===\s*'nana'|'vivian'/],
  ['src-tauri/src/remote/frontend/memory-presentation.js', /diaryVivianCaption|vivianThoughtLabel/],
];
// The optional developer preview is ignored by Git. Check it when present
// without requiring it for a fresh checkout with installed character packs.
const preview = 'src/tauriStubPreview.tsx';
try {
  assert.doesNotMatch(await fs.readFile(preview, 'utf8'), /\b(vivian|nana|chatgpt|claude|deepseek)\b/i, preview);
} catch (error) {
  if (error.code !== 'ENOENT') throw error;
}
for (const [file, pattern] of uiForbiddenPatterns) {
  const src = await fs.readFile(file, 'utf8');
  assert.equal(pattern.test(src), false, `${file} still matches forbidden character UI pattern ${pattern}`);
}

// 5. All packs declare data-driven metadata, and EVERY pack leaves ZERO mentions of ANY
//    uninstalled character among the 5 packs when running solo (peerPresent = id => id === pack).
for (const pack of ALL_PACKS) {
  const vg = JSON.parse(await fs.readFile(`character-packs/${pack}/prompts/voice_guides.json`, 'utf8'));
  assert.ok(vg.physical_residue?.zh && vg.physical_residue?.en && vg.physical_residue?.ja, `${pack} missing physical_residue`);
  const ti = JSON.parse(await fs.readFile(`character-packs/${pack}/prompts/topic_interests.json`, 'utf8'));
  assert.ok(Array.isArray(ti.peer_affinity_keywords) && ti.peer_affinity_keywords.length > 0, `${pack} missing peer_affinity_keywords`);
  const td = JSON.parse(await fs.readFile(`character-packs/${pack}/prompts/thought_directions.json`, 'utf8'));
  assert.ok(td.own_desire?.description && td.own_desire?.hint, `${pack} missing own_desire`);

  const promptDir = path.join('character-packs', pack, 'prompts');
  const entries = await fs.readdir(promptDir);
  for (const name of entries) {
    if (!name.endsWith('.md')) continue;
    const fullPath = path.join(promptDir, name);
    const raw = (await fs.readFile(fullPath, 'utf8')).replaceAll('\r\n', '\n');
    if (name.startsWith('seed_memories')) {
      if (name.includes('.legacy.')) continue;
      const jsonText = raw.trimStart().startsWith('{')
        ? raw
        : raw.split('```json\n')[1].split('\n```')[0];
      const bundle = JSON.parse(jsonText);
      const keptHistory = bundle.history.filter(
        h => (h.metadata?.requires_peers || []).every(p => p === pack),
      );
      const keptHistoryIds = new Set(keptHistory.map(h => h.id));
      let keptMemories = bundle.memories.filter(m => {
        if (!(m.metadata?.requires_peers || []).every(p => p === pack)) return false;
        const srcMsg = m.metadata?.source_message_ids || [];
        return srcMsg.every(id => keptHistoryIds.has(id));
      });
      const keptMemoryIds = new Set(keptMemories.map(m => m.id));
      keptMemories = keptMemories.filter(m =>
        (m.metadata?.source_memory_ids || []).every(id => keptMemoryIds.has(id)),
      );
      assert.ok(keptMemories.length > 0, `${fullPath} lost all solo memories after peer filtering`);
      for (const item of [...keptHistory, ...keptMemories]) {
        const serialized = JSON.stringify(item);
        for (const [peer, pat] of Object.entries(PEER_PATTERNS)) {
          if (peer === pack) continue;
          assert.equal(pat.test(serialized), false, `${fullPath} entry ${item.id} still mentions absent peer ${peer}`);
        }
      }
    } else {
      const filtered = filterPeerBlocks(raw, id => id === pack);
      for (const [peer, pat] of Object.entries(PEER_PATTERNS)) {
        if (peer === pack) continue;
        assert.equal(pat.test(filtered), false, `${fullPath} still mentions absent peer ${peer} after peer filtering`);
      }
    }
  }
}

// 6. Verify built dist/ (if present) contains zero atlas images and zero character stickers.
if (await exists('dist')) {
  const distFiles = await walkFiles('dist');
  assert.deepEqual(distFiles.filter(f => f.includes('-atlas.webp')), [], 'dist must contain zero atlas files');
  assert.deepEqual(distFiles.filter(f => f.includes('record-art')), [], 'dist must contain zero record-art files');
}

console.log('character-decoupling: package discovery and atlas-free assertions passed');
