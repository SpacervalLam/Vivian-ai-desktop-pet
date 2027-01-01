import test from 'node:test';
import { mountWorkEvents } from './helpers/work-session-events.mjs';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const read = (rel) => fs.readFileSync(path.resolve(process.cwd(), rel), 'utf8');

test('Backend work_next_step module enforces non-forced high-value prompt generation', () => {
  const rust = read('src-tauri/src/brain/work_next_step.rs');
  assert.match(rust, /has_suggestion/);
  assert.match(rust, /should_evaluate/);
  assert.match(rust, /parse_suggestion/);
  assert.match(rust, /is_generic_fluff/);

  const agent = read('src-tauri/src/brain/coding_agent.rs');
  assert.match(agent, /pub next_step_suggestion: Option<String>/);
  assert.match(agent, /self\.spawn_next_step_suggestion\(&app, session_id\)/);
  assert.match(agent, /"coding:next_step_suggestion"/);
  assert.match(agent, /session\.messages\.len\(\) != expected_message_count/);

  const view = read('src-tauri/src/brain/work_session_view.rs');
  assert.match(view, /"next_step_suggestion":session\.next_step_suggestion/);
});

test('ComposerEditor renders ghost suggestion when empty and accepts on Tab key', () => {
  const editor = read('src/components/mind-inspector/pages/ComposerEditor.tsx');
  assert.match(editor, /ghostSuggestion\?: string/);
  assert.match(editor, /onAcceptGhost\?: \(text: string\) => void/);
  assert.match(editor, /e\.key === 'Tab'/);
  assert.match(editor, /readMarkdown\(\)\.trim\(\) === ''/);
  assert.match(editor, /restoreCaretRef\.current = true/);
  assert.match(editor, /className="codex-composer-ghost"/);
  assert.match(editor, /className="codex-composer-ghost-kbd">Tab<\/kbd>/);

  const css = read('src/components/mind-inspector/pages/CodeAgentPage.css');
  assert.match(css, /\.codex-composer-editor-wrap\[data-empty='true'\]\[data-has-ghost='true'\] > \.codex-composer-ghost/);
  assert.match(css, /\.codex-composer-editor-wrap\[data-has-ghost='true'\] \.codex-composer-editor\[data-empty='true'\]::before\s*\{\s*content:\s*none;/);
});

test('CodeAgentPageNew wires coding:next_step_suggestion event, session view sync, and Tab accept', async () => {
  const page = read('src/components/mind-inspector/pages/CodeAgentPageNew.tsx');
  assert.match(page, /next_step_suggestion\?: string \| null/);
  let suggestions = {};
  const { handlers, dispose } = await mountWorkEvents('a', {
    dismissedSuggestionsRef: { current: new Map() },
    deletedSessionIds: { current: new Set(['gone']) },
    setNextStepSuggestions: update => { suggestions = update(suggestions); },
  });
  const suggest = handlers.get('coding:next_step_suggestion');
  suggest({ session_id: 'a', suggestion: '  next task ' });
  suggest({ session_id: 'b', suggestion: 'other task' });
  suggest({ session_id: 'gone', suggestion: 'late event' });
  assert.equal(suggestions.a, 'next task');
  assert.equal(suggestions.b, 'other task');
  assert.equal(suggestions.gone, undefined);
  suggest({ session_id: 'a', suggestion: null });
  assert.equal(suggestions.a, undefined);
  dispose();
  assert.match(page, /ghostSuggestion=\{/);
  assert.match(page, /onAcceptGhost=\{\(text\) =>/);
  assert.match(page, /onDismissGhost=\{\(\) =>/);
  assert.match(page, /dismissedSuggestionsRef/);
});
