import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { buildSync } from 'esbuild';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

const { outputFiles } = buildSync({
  entryPoints: ['src/components/chat/ImageResults.tsx'],
  jsx: 'automatic', format: 'cjs', platform: 'node', write: false,
});
const mod = { exports: {} };
new Function('require', 'module', outputFiles[0].text)(createRequire(import.meta.url), mod);
const hit = { original: 'https://img.example/a', url: 'https://example.org/page', title: '雪景' };
const render = pictures => renderToStaticMarkup(createElement(mod.exports.ImageResults, {
  pictures, open() {}, original: '原图', source: '来源',
}));

test('image gallery retains original and source controls without a thumbnail', () => {
  const html = render([hit, { ...hit, preview: 'https://img.deepseek.com/preview' }]);
  assert.equal(html.match(/<button/g)?.length, 4);
  assert.equal(html.match(/<img/g)?.length, 1);
  assert.match(html, /雪景/);
  assert.match(html, /来源 · example.org/);
  assert.match(html, /no-referrer/);
});

test('image gallery excludes unsafe links from history', () => {
  const html = render([{ ...hit, original: 'file:///private' }, { ...hit, url: 'javascript:bad' },
    { ...hit, preview: 'file:///private' }]);
  assert.equal(html.match(/<button/g)?.length, 2);
  assert.doesNotMatch(html, /<img|private|javascript/);
});
