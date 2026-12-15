import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

// The toast window renders ConfirmToast / Toast, which resolve strings from the full
// translation catalog. Loading the lite i18n module for it leaves an empty resource
// bundle and sprays raw keys like `tool_confirm.title` onto the confirmation card.
const main = await readFile(new URL('../src/main.tsx', import.meta.url), 'utf8');
const liteBlock = main.match(/const LITE_I18N_VIEWS = new Set\(\[([\s\S]*?)\]\)/);
assert.ok(liteBlock, 'LITE_I18N_VIEWS declaration must exist');
const liteViews = [...liteBlock[1].matchAll(/['"]([^'"]+)['"]/g)].map(match => match[1]);
assert.ok(!liteViews.includes('toast'), 'toast window calls t() and must load the full i18n catalog');

// The toast window is created/destroyed on demand, so it cannot rely on the parent
// window's language state; it must sync language itself once the full catalog is loaded.
const toastWindow = await readFile(new URL('../src/components/ToastWindow.tsx', import.meta.url), 'utf8');
assert.match(toastWindow, /synchronizeWindowLanguage\(/, 'toast window must follow saved UI language');
assert.match(toastWindow, /from '\.\.\/i18n'/, 'toast window must import the full i18n instance');

console.log('Toast i18n bundle: toast window loads full catalog and syncs UI language.');
