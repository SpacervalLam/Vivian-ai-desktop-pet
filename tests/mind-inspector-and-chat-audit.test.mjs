import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const read = (rel) => fs.readFileSync(path.resolve(process.cwd(), rel), 'utf8');

test('MindInspector: zero window.confirm calls remain across mind-inspector pages', () => {
  const files = [
    'src/components/mind-inspector/pages/BrowserPanel.tsx',
    'src/components/mind-inspector/pages/NotebookPage.tsx',
    'src/components/mind-inspector/pages/SchedulerPage.tsx',
    'src/components/mind-inspector/pages/TodoPage.tsx',
  ];
  for (const file of files) {
    const content = read(file);
    assert.doesNotMatch(content, /\bwindow\.confirm\(/, `${file} should not call window.confirm`);
    assert.match(content, /useMindConfirm/, `${file} should use useMindConfirm`);
  }
});

test('MemoryWindow uses useGlobalTheme, smart context menu, and #mind-portal-root', () => {
  const content = read('src/components/MemoryWindow.tsx');
  assert.match(content, /useGlobalTheme\(\)/);
  assert.match(content, /allowNativeContextMenu/);
  assert.match(content, /MIND_PORTAL_ROOT_ID/);
});

test('MindInspector keeps code & notebook alive, guards memory:navigate, and localizes date seal', () => {
  const content = read('src/components/mind-inspector/MindInspector.tsx');
  assert.match(content, /keepAliveVisited/);
  assert.match(content, /if \(cancelled\)\s*\{\s*stop\(\);/);
  assert.match(content, /aria-label=\{t\('common\.minimize'\)\}/);
  assert.match(content, /aria-label=\{t\('common\.close'\)\}/);
  assert.match(content, /formattedDateSeal/);
  const css = read('src/components/mind-inspector/MindInspector.css');
  assert.match(css, /\.mind-inspector-root \.record-workspace\s*\{[^}]*user-select:\s*text/);
});

test('shared-components fixes Tag CSS color-mix and adds keyboard support to Card', () => {
  const content = read('src/components/mind-inspector/shared-components.tsx');
  assert.doesNotMatch(content, /\$\{tagColor\}1A/);
  assert.match(content, /color-mix\(in srgb, \$\{tagColor\}/);
  assert.match(content, /tabIndex=\{onClick \? 0 : undefined\}/);
  assert.match(content, /event\.key === 'Enter' \|\| event\.key === ' '/);
});

test('BrowserPanel replaces infinite rAF loop with ResizeObserver + MutationObserver', () => {
  const content = read('src/components/mind-inspector/pages/BrowserPanel.tsx');
  assert.doesNotMatch(content, /if \(visible\) frame = requestAnimationFrame\(measure\)/);
  assert.match(content, /new ResizeObserver\(scheduleMeasure\)/);
  assert.match(content, /getMindPortalRoot\(\)/);
});

test('ChangesPanel reloads comments on workspace switch and confirms revert with i18n', () => {
  const content = read('src/components/mind-inspector/pages/ChangesPanel.tsx');
  assert.match(content, /commentsWorkspaceRef/);
  assert.match(content, /changeReview\.revertConfirm/);
  assert.match(content, /changeReview\.revertPrompt/);
  assert.match(content, /getMindPortalRoot\(\)/);
});

test('TerminalPanel supports persisted font size controls, clear, and restart', () => {
  const content = read('src/components/mind-inspector/pages/TerminalPanel.tsx');
  assert.match(content, /TERMINAL_FONT_SIZE_KEY/);
  assert.match(content, /setRestartNonce/);
  assert.match(content, /code_terminal_restart/);
});

test('CodeAgentPageNew isolates TurnElapsedClock and WorkbenchPolish removes !important', () => {
  const content = read('src/components/mind-inspector/pages/CodeAgentPageNew.tsx');
  assert.match(content, /<TurnElapsedClock/);
  assert.doesNotMatch(content, /setTurnElapsed/);
  const polish = read('src/components/mind-inspector/pages/WorkbenchPolish.css');
  assert.doesNotMatch(polish, /!important/);
});

test('Record pages: MemoryPage debounce/pagination, SchedulerPage conditional tick, DiaryCalendar Esc/dialog', () => {
  const memory = read('src/components/mind-inspector/pages/MemoryPage.tsx');
  assert.match(memory, /debouncedQuery/);
  assert.match(memory, /MEMORY_PAGE_SIZE/);
  assert.match(memory, /memory-search-clear/);

  const scheduler = read('src/components/mind-inspector/pages/SchedulerPage.tsx');
  assert.match(scheduler, /if \(tab === 'history' \|\| !hasActiveTasks\) return;/);

  const diary = read('src/components/mind-inspector/pages/DiaryPage.tsx');
  assert.match(diary, /role="dialog"/);
  assert.match(diary, /aria-modal="true"/);
  assert.match(diary, /event\.key === 'Escape'/);
});

test('ChatWindow & Phone subpages: DesktopAssistant confirm/edit/Ctrl+Enter, SnsManager Esc, ChatWindow dead code removed, SnsGroupChat Markdown', () => {
  const assistant = read('src/components/DesktopAssistantPanel.tsx');
  assert.match(assistant, /confirmDeleteId/);
  assert.match(assistant, /ctrlKey \|\| e\.metaKey/);
  const assistantCss = read('src/components/DesktopAssistantPanel.css');
  assert.doesNotMatch(assistantCss, /\.assistant-shortcut-list/);

  const snsManager = read('src/components/SnsManager.tsx');
  assert.match(snsManager, /aria-modal="true"/);
  assert.match(snsManager, /event\.key === 'Escape'/);

  const chatWindow = read('src/components/ChatWindow.tsx');
  assert.match(chatWindow, /\{call && <RealtimeCallOverlay key=\{call\.characterId\} characterId=\{call\.characterId\}/);
  assert.equal((chatWindow.match(/<RealtimeCallOverlay\b/g) ?? []).length, 1);
  assert.doesNotMatch(chatWindow, /callView/);

  const snsGroup = read('src/components/SnsGroupChat.tsx');
  assert.match(snsGroup, /renderChatMarkdown/);
  assert.match(snsGroup, /SNS_QUICK_EMOJIS/);
});
