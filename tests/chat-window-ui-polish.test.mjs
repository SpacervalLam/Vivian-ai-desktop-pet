import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { build } from 'esbuild';

// 1. Markdown rendering & search highlight unit checks
const mdBuilt = await build({
  entryPoints: ['src/components/chat/chatMarkdown.ts'],
  bundle: true,
  write: false,
  format: 'esm',
  platform: 'neutral',
  external: ['dompurify'],
});
const mdCode = mdBuilt.outputFiles[0].text.replace(
  /import\s+DOMPurify\s+from\s+["']dompurify["'];/,
  'const DOMPurify = { sanitize: (html) => html.replace(/<script[\\s\\S]*?<\\/script>/gi, "").replace(/\\son\\w+="[^"]*"/gi, "") };',
);
const { renderChatMarkdown, splitHighlightSegments } = await import(`data:text/javascript;base64,${Buffer.from(mdCode).toString('base64')}`);

const mdHtml = renderChatMarkdown('Hello **bold** and *italic* https://example.com/a\n```ts\nconst x = 1;\n```', 'Copy');
assert.match(mdHtml, /<strong>bold<\/strong>/, 'bold text is preserved');
assert.match(mdHtml, /<em>italic<\/em>/, 'italic text is preserved');
assert.match(mdHtml, /data-external-url="https:\/\/example\.com\/a"/, 'URLs are clickable');
assert.match(mdHtml, /data-copy-code="1"/, 'code blocks include a copy button');
assert.match(mdHtml, /md-code-lang">ts<\/span>/, 'code blocks preserve language label');
assert.doesNotMatch(renderChatMarkdown('<script>alert(1)</script>'), /<script>/, 'HTML is escaped/sanitized');

const segs = splitHighlightSegments('Hello World hello', 'hello');
assert.deepEqual(segs, [
  { text: 'Hello', match: true },
  { text: ' World ', match: false },
  { text: 'hello', match: true },
]);

// 2. Voice playback mutual exclusion
const voiceBuilt = await build({
  entryPoints: ['src/components/chat/voicePlayback.ts'],
  bundle: true,
  write: false,
  format: 'esm',
});
const audioInstances = [];
globalThis.Audio = class FakeAudio {
  constructor(src) {
    this.src = src;
    this.paused = true;
    this.duration = 10;
    this.currentTime = 0;
    this.listeners = {};
    audioInstances.push(this);
  }
  addEventListener(name, fn) { (this.listeners[name] ??= []).push(fn); }
  async play() { this.paused = false; }
  pause() { this.paused = true; }
};
const { toggleVoicePlayback, getVoicePlaybackState, stopVoicePlayback } = await import(
  `data:text/javascript;base64,${Buffer.from(voiceBuilt.outputFiles[0].text).toString('base64')}`
);
toggleVoicePlayback('v1', 'data:audio/webm;base64,AAA');
await Promise.resolve();
assert.equal(getVoicePlaybackState().activeId, 'v1');
assert.equal(getVoicePlaybackState().playing, true);
toggleVoicePlayback('v2', 'data:audio/webm;base64,BBB');
await Promise.resolve();
assert.equal(audioInstances[0].paused, true, 'starting a second voice pauses the first');
assert.equal(getVoicePlaybackState().activeId, 'v2');
stopVoicePlayback();
assert.equal(getVoicePlaybackState().activeId, null);
delete globalThis.Audio;

// 3. Structural & regression contracts across ChatWindow UI files
const [chatWindow, chatCss, glassCss, imageViewer, cameraCapture, modelSheet, dynamicIsland, snsGroupChat] = await Promise.all([
  readFile('src/components/ChatWindow.tsx', 'utf8'),
  readFile('src/components/ChatWindow.css', 'utf8'),
  readFile('src/components/PhoneLiquidGlass.css', 'utf8'),
  readFile('src/components/ImageViewer.tsx', 'utf8'),
  readFile('src/components/chat/CameraCapture.tsx', 'utf8'),
  readFile('src/components/ChatPartnerModelSheet.tsx', 'utf8'),
  readFile('src/components/DynamicIsland.tsx', 'utf8'),
  readFile('src/components/SnsGroupChat.tsx', 'utf8'),
]);

assert.match(chatCss, /\.chat-thread-bubble[\s\S]*?user-select:\s*text/, 'chat bubbles allow text selection');
assert.match(chatWindow, /const resumeFromLockScreen = \(\) => \{\s*setPhonePage\('home'\);/, 'unlocking from lock screen preserves active view');
assert.match(chatWindow, /data-bottom-panel-trigger="1"[\s\S]*?togglePanel\('emoji'\)/, 'emoji button is exempted from outside-click close race');
assert.match(chatWindow, /voiceRecording \?[\s\S]*?cleanupVoiceRecording[\s\S]*?handleVoiceStop/, 'active voice recording renders stop + cancel without being displaced by text');
assert.match(chatWindow, /handleStopGeneration/, 'streaming view exposes stop generation control');
assert.doesNotMatch(chatWindow, /voice_call_disabled/, 'disabled voice call placeholder buttons are removed');
assert.doesNotMatch(glassCss, /\.chat-app-navigation|\.chat-composer/, 'system glass stays out of LINE');
assert.match(chatCss, /\.chat-device-screen \.chat-app-navigation\s*\{[\s\S]*?display:\s*grid;/, 'header uses 3-column grid to prevent overlap');
assert.match(chatWindow, /new ResizeObserver\(update\)/, 'composer dock height is measured dynamically via ResizeObserver');
assert.match(chatWindow, /pointerRafRef\.current = window\.requestAnimationFrame/, 'pointer move updates are rAF throttled');
assert.match(chatCss, /\.chat-camera-topbar[\s\S]*?padding:\s*60px/, 'camera modal respects top safe area');
assert.match(imageViewer, /top:\s*60/, 'ImageViewer close button respects top safe area');
assert.match(modelSheet, /if \(e\.key === 'Escape'\) onClose\(\)/, 'ChatPartnerModelSheet closes on Escape');
assert.match(modelSheet, /showApiKey/, 'ChatPartnerModelSheet supports API key visibility toggle');
assert.match(dynamicIsland, /document\.hidden/, 'DynamicIsland skips polling when document is hidden');
assert.match(snsGroupChat, /onOpenImage/, 'SnsGroupChat opens shared images in ImageViewer');

console.log('ChatWindow UI polish: markdown, voice exclusion, lock resume, emoji toggle, narrow layout, rAF & a11y passed.');
