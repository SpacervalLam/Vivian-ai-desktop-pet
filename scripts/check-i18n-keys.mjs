/**
 * Check exact literal keys in the Chinese fallback or each desktop language.
 * Usage: node scripts/check-i18n-keys.mjs [--all-locales] src/components/ChatWindow.tsx [...]
 */
import { readFileSync } from 'node:fs';
import { build } from 'esbuild';
import ts from 'typescript';

const args = process.argv.slice(2);
const languages = args.includes('--all-locales') ? ['zh-CN', 'en', 'ja'] : ['zh-CN'];
const files = args.filter(arg => arg !== '--all-locales');
if (!files.length) {
  console.error('用法: node scripts/check-i18n-keys.mjs [--all-locales] <file...>');
  process.exit(2);
}

// Load the same data and lazy registrations as the app. This also covers
// dictionaries assembled from per-language tables, e.g. records and stickers.
const bundle = await build({
  stdin: {
    contents: `
      import i18n, { languageReady } from './src/i18n';
      import './src/components/mind-inspector/pages/browserStrings';
      import './src/components/mind-inspector/pages/changeReviewStrings';
      import './src/components/mind-inspector/pages/sessionSidebarStrings';
      import './src/components/mind-inspector/pages/workbenchStrings';
      import './src/components/mind-inspector/pages/workflowStrings';
      import './src/components/mind-inspector/pages/workInputStrings';
      await languageReady;
      for (const language of ${JSON.stringify(languages)}) await i18n.changeLanguage(language);
      export function hasMessage(language, key, counted) {
        const exists = path => ['translation', 'workbench'].some(ns =>
          typeof i18n.getResource(language, ns, path) === 'string');
        if (exists(key)) return true;
        // Literal calls without a count must never pass via a plural suffix.
        if (!counted) return false;
        const forms = new Intl.PluralRules(language).resolvedOptions().pluralCategories;
        return forms.every(form => exists(key + '_' + form));
      }
    `,
    resolveDir: process.cwd(),
  },
  bundle: true, write: false, format: 'esm',
});
const { hasMessage } = await import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].contents).toString('base64')}`);

function keysIn(file) {
  const source = ts.createSourceFile(file, readFileSync(file, 'utf8'), ts.ScriptTarget.Latest);
  const keys = new Map();
  function visit(node) {
    if (ts.isCallExpression(node)) {
      const fn = node.expression;
      const literal = node.arguments[0];
      const isT = ts.isIdentifier(fn) ? fn.text === 't'
        : ts.isPropertyAccessExpression(fn) && fn.name.text === 't'
          && ts.isIdentifier(fn.expression) && fn.expression.text === 'i18n';
      if (isT && literal && ts.isStringLiteralLike(literal)) {
        const options = node.arguments[1];
        const counted = !!options && ts.isObjectLiteralExpression(options) && options.properties.some(prop =>
          (ts.isPropertyAssignment(prop) || ts.isShorthandPropertyAssignment(prop))
          && (ts.isIdentifier(prop.name) || ts.isStringLiteral(prop.name)) && prop.name.text === 'count');
        // If both forms occur, require a literal entry and point to that call.
        const previous = keys.get(literal.text);
        if (!previous || (previous.counted && !counted)) {
          const line = source.getLineAndCharacterOfPosition(literal.getStart(source)).line + 1;
          keys.set(literal.text, { line, counted });
        }
      }
    }
    ts.forEachChild(node, visit);
  }
  visit(source);
  return keys;
}

let checked = 0;
let missing = 0;
for (const file of files) {
  const keys = keysIn(file);
  checked += keys.size;
  const before = missing;
  for (const [key, { line, counted }] of keys) {
    for (const language of languages) {
      if (!hasMessage(language, key, counted)) {
        console.log(`  x ${file}:${line}: ${key} (${language})`);
        missing++;
      }
    }
  }
  if (before === missing) console.log(`  ok ${file}`);
}
console.log(`\n检查 ${checked} 个 key，${languages.length} 种语言，缺失 ${missing} 个`);
process.exitCode = missing > 0 ? 1 : 0;
