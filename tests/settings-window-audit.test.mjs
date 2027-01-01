import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const read = (rel) => fs.readFileSync(path.resolve(process.cwd(), rel), 'utf8');

test('Zero window.confirm calls remain across ConfigWindow, ConfigTransferSettings, StorageSettings', () => {
  for (const rel of [
    'src/components/ConfigWindow.tsx',
    'src/components/settings/ConfigTransferSettings.tsx',
    'src/components/settings/StorageSettings.tsx',
  ]) {
    const content = read(rel);
    assert.doesNotMatch(content, /\bwindow\.confirm\(/, `${rel} should not call window.confirm`);
    assert.match(content, /useSettingsConfirm/, `${rel} should use useSettingsConfirm`);
  }
  const mcp = read('src/components/connections/McpConnections.tsx');
  assert.match(mcp, /useSettingsConfirm/);
  assert.match(mcp, /confirmAction\(/);
});

test('ConfigWindow fixes ttsDrafts multi-character save, incremental diff save, dirty state, and shortcuts', () => {
  const cw = read('src/components/ConfigWindow.tsx');
  assert.match(cw, /diffConfigEntries\(savedConfigRef\.current/);
  assert.match(cw, /await saveTtsDrafts\(\)/);
  assert.match(cw, /hasUnsavedChanges/);
  assert.match(cw, /closeAfter\?: boolean/);
  assert.match(cw, /key === 's' && !event\.shiftKey/);
  assert.match(cw, /key === 'f' \|\| key === 'k'/);
  assert.match(cw, /settings-search-match/);
  assert.match(cw, /isMainLlmConfigured\(config\)/);
  assert.match(cw, /Promise\.all\(/);
  assert.doesNotMatch(cw, /<style>\{`/);
  assert.match(cw, /<footer className="settings-footer">/);
  assert.match(cw, /role="alert" title=\{saveError\}/);
});

test('All 6 polling intervals check visibilityState and ConfigWindow avoids [config] dependency storms', () => {
  const cw = read('src/components/ConfigWindow.tsx');
  assert.match(cw, /\[activeTab, embeddingSource, refreshOllamaService, refreshOllamaModels\]/);
  assert.match(cw, /\[activeTab, asrEngine, refreshWhisperService\]/);
  assert.match(cw, /activeTab !== 'speech' \|\| ttsConfig\?\.engine !== 'gptsovits'/);
  assert.match(cw, /activeTab !== 'speech' \|\| ttsConfig\?\.engine !== 'fishspeech'/);

  const conn = read('src/components/ConnectionsPanel.tsx');
  assert.match(conn, /document\.visibilityState === 'visible'/);

  const mcp = read('src/components/connections/McpConnections.tsx');
  assert.match(mcp, /document\.visibilityState === 'visible'/);
});

test('SettingsFields adds password visibility toggle, smooth NumberField, accessible SelectField, and htmlFor labels', () => {
  const sf = read('src/components/settings/SettingsFields.tsx');
  assert.match(sf, /showPassword/);
  assert.match(sf, /settings-password-toggle/);
  assert.match(sf, /htmlFor=\{fieldId\}/);
  assert.match(sf, /role="listbox"/);
  assert.match(sf, /role="option"/);
  assert.match(sf, /aria-selected=\{selected\}/);
  assert.match(sf, /e\.key === 'ArrowDown'/);
  assert.match(sf, /dropdownRef\.current\.contains\(e\.target\)/);
});

test('Settings dialogs have role/aria-modal/Escape and SetupGuideModal follows i18n.language', () => {
  const clear = read('src/components/ClearConfirmDialog.tsx');
  assert.match(clear, /role="alertdialog"/);
  assert.match(clear, /aria-modal="true"/);
  assert.match(clear, /event\.key === 'Escape'/);

  const guide = read('src/components/SetupGuideModal.tsx');
  assert.match(guide, /role="dialog"/);
  assert.match(guide, /aria-modal="true"/);
  assert.match(guide, /i18n\.language/);
  assert.doesNotMatch(guide, /setTimeout\(\(\) => onClose\(\)/);

  const diag = read('src/components/NetworkDiagnosisDialog.tsx');
  assert.match(diag, /role="dialog"/);
  assert.match(diag, /aria-modal="true"/);
});

test('AboutTab uses openShell and SettingsSections supports explicit data-settings-section', () => {
  const about = read('src/components/settings/AboutTab.tsx');
  assert.match(about, /openShell\(PROJECT_URL\)/);
  assert.match(about, /data-settings-section="true"/);

  const sections = read('src/components/settings/SettingsSections.tsx');
  assert.match(sections, /data-settings-section/);

  const css = read('src/components/settings/SettingsWindow.css');
  assert.match(css, /@keyframes gptsovits-spin/);
  assert.match(css, /\.settings-about-meta[\s\S]*user-select:\s*text/);
});
