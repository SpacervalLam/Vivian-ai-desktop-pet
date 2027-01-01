// @test-environment live-desktop
// 手机端远程前端取证：气泡分组 / 角色配色 / 贴纸 / 语音 / 眨眼补丁 / 预烤动图通道。
// 自带 mock 服务（page.route），不访问真实模型或用户数据。截图需 MOBILE_SHOTS=1。
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { chromium } from 'playwright-core';
import { mkdirSync } from 'node:fs';
import { characterAssetPath } from './helpers/character-asset-path.mjs';

const root = 'src-tauri/src/remote/frontend/';
const shots = process.env.MOBILE_SHOTS === '1' ? 'tmp/mobile-ui-check' : null;
if (shots) mkdirSync(shots, { recursive: true });
const shot = (page, name) => shots ? page.screenshot({ path: `${shots}/${name}` }) : Promise.resolve();
const html = await readFile(root + 'index.html', 'utf8');
const now = Math.floor(Date.now() / 1000);

const skin = {
  accent: '#FFD60A',
  bubble_theme: {
    background: 'rgba(255, 251, 230, 0.97)',
    textColor: '#5A4515',
    shadow: '0 6px 20px rgba(255, 214, 10, 0.38), inset 0 0 0 2px #FFD60A',
  },
  blink: { x: 170, y: 154, row: 0, rows: 3 },
  motions: { happy: { ms: 1512, loop: false, clip: true }, thinking: { ms: 2060, loop: true, clip: true } },
};
const characters = ['vivian', 'nana'].map((id) => ({ id, name: id === 'vivian' ? 'Vivian' : 'Nana', online: true, presence: 'online', skin }));

const history = [
  { role: 'user', content: '早上好', timestamp: now - 400 },
  { role: 'assistant', content: '早呀', timestamp: now - 380 },
  { role: 'assistant', content: '今天想做什么？', timestamp: now - 370 },
  { role: 'assistant', content: '我陪你', timestamp: now - 360 },
  { role: 'user', content: '', kind: 'image', image_path: 'images/mock.webp', timestamp: now - 300 },
  { role: 'assistant', content: '', kind: 'sticker', timestamp: now - 200, sticker: { id: 's1', character_id: 'vivian', version: 'v1', label: '开心' } },
  { role: 'assistant', content: '', kind: 'voice', audio_path: 'audio/mock.mp3', duration: 4.2, timestamp: now - 100 },
];

const replies = [
  { reply: '', sticker: { id: 's2', character_id: 'vivian', version: 'v1', label: '点头' } },
  { reply: '给你听个东西', voice_message: true, voice_audio_path: 'audio/mock.mp3', voice_duration: 2.4 },
];

const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 430, height: 900 } });
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.route('http://companion.test/**', async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname;
    if (path === '/') return route.fulfill({ contentType: 'text/html', body: html });
    if (path === '/api/characters') return route.fulfill({ json: { active_id: 'vivian', characters } });
    if (path === '/api/chat') {
      const body = route.request().postDataJSON();
      const reply = body.message.includes('语音') ? replies[1] : replies[0];
      return route.fulfill({ json: { character_id: 'vivian', motion: 'happy', expression: 'happy', reply: '', ...reply } });
    }
    if (path.startsWith('/api/characters/') && path.includes('/history')) return route.fulfill({ json: { history } });
    if (path.startsWith('/api/characters/') && path.includes('/stickers/')) {
      return route.fulfill({ body: await readFile(characterAssetPath('public/chibi/vivian-happy-animated.webp')), contentType: 'image/webp' });
    }
    if (path.startsWith('/api/')) return route.fulfill({ json: { messages: [], history: [], toasts: [], confirmations: [], characters: [], tasks: [], entries: [], diaries: [], notes: [], agreements: [], items: [] } });
    if (path.startsWith('/remote/image/')) {
      return route.fulfill({ body: await readFile(characterAssetPath('public/icons/vivian.webp')), contentType: 'image/webp' });
    }
    if (path.startsWith('/remote/model/') || path.startsWith('/remote/audio/')) {
      const relative = path.replace('/remote/model/', '');
      const file = characterAssetPath('public/' + relative);
      try {
        return route.fulfill({ body: await readFile(file), contentType: 'image/webp' });
      } catch {
        return route.fulfill({ body: Buffer.from(''), contentType: 'image/webp' });
      }
    }
    try {
      return route.fulfill({ body: await readFile(root + path.slice(1)), contentType: path.endsWith('.js') ? 'text/javascript' : 'text/css' });
    } catch {
      return route.fulfill({ body: '', contentType: 'text/javascript' });
    }
  });

  await page.goto('http://companion.test/');
  await page.waitForFunction(() => typeof availablePetIds !== 'undefined' && availablePetIds.length === 2);

  // ── 进入与 Vivian 的私聊，检查历史渲染 ──
  const tabs = page.locator('#bottomNav');
  await tabs.getByText('记录').click();
  await page.locator('.page.open .record-nav').getByText('笔记').click();
  assert.equal(await tabs.locator('[aria-current]').innerText(), '记录');
  await tabs.getByText('工作台').click();
  await tabs.getByText('记录').click();
  assert.equal(await page.locator('.page.open').getAttribute('id'), 'pageNotes');
  await tabs.getByText('聊天').click();
  await page.fill('#wxFilter', 'viv');
  await page.locator('.wx-contact:visible').first().click();
  assert.equal(await page.locator('.wx-contact:not([hidden])').count(), 1);
  assert.equal(await tabs.isVisible(), false);
  await page.waitForSelector('#wxMessages .wx-row', { state: 'attached' });
  await page.waitForFunction(() => document.querySelectorAll('#wxMessages .wx-row').length >= 7);

  // 连发的三条 AI 消息并成一组：中间两条没有头像、只有一条 is-group-next
  // 三条 AI 连发：前两条「后面还有同角色消息」→ 藏头像；后两条「前面已有同角色消息」→ 藏名字
  const groupNext = await page.locator('#wxMessages .wx-row.ai.is-group-next').count();
  assert.equal(groupNext, 2, `连发的前两格应标成 is-group-next，实际 ${groupNext}`);
  const groupPrev = await page.locator('#wxMessages .wx-row.ai.is-group-prev').count();
  assert.equal(groupPrev, 2, `连发的后两格应标成 is-group-prev，实际 ${groupPrev}`);
  const avatars = await page.evaluate(() =>
    [...document.querySelectorAll('#wxMessages .wx-row.ai')].map((row) => ({
      next: row.classList.contains('is-group-next'),
      hidden: getComputedStyle(row.querySelector('.wx-avatar')).visibility === 'hidden',
    })));
  assert.deepEqual(avatars.slice(0, 3).map((row) => row.hidden), [true, true, false], '头像只在组尾那格出现');

  // 气泡几何与角色主题配色
  const bubble = page.locator('#wxMessages .wx-row.ai .wx-bubble').first();
  const style = await bubble.evaluate((el) => {
    const css = getComputedStyle(el);
    return { radius: css.borderTopLeftRadius, background: css.backgroundColor, color: css.color, padding: css.padding };
  });
  assert.equal(style.radius, '20px', `气泡圆角应为 20px，实际 ${style.radius}`);
  assert.equal(style.color, 'rgb(90, 69, 21)', `AI 气泡文字应取角色 bubbleTheme.textColor，实际 ${style.color}`);
  assert.ok(style.background.includes('255, 251, 230'), `AI 气泡底色应取角色 bubbleTheme.background，实际 ${style.background}`);

  // 贴纸与语音气泡
  assert.equal(await page.locator('#wxMessages .wx-sticker').count(), 1, '贴纸消息应渲染成裸图');
  const stickerSrc = await page.locator('#wxMessages .wx-sticker').getAttribute('src');
  assert.match(stickerSrc, /\/api\/characters\/vivian\/stickers\/s1\/v1$/);
  const voice = page.locator('#wxMessages .wx-voice').first();
  assert.equal(await voice.count(), 1, '语音消息应渲染成语音气泡');
  const voiceBox = await voice.boundingBox();
  assert.ok(voiceBox.width > 80 && voiceBox.width <= 220, `语音气泡宽度应随时长增长，实际 ${voiceBox && voiceBox.width}`);
  assert.equal((await voice.innerText()).trim().endsWith('″'), true, '语音气泡应带秒数');

  assert.equal(await page.evaluate(() => document.getElementById('pageWechat').classList.contains('open')), true, '微信页应处于打开状态');
  await page.waitForTimeout(420); // 等页面打开动画收尾，截图才是稳态
  await shot(page, 'chat-text-light.png');
  await page.evaluate(() => { const el = document.getElementById('wxMessages'); el.scrollTop = el.scrollHeight; });
  await page.waitForTimeout(200);
  await shot(page, 'chat-light.png');

  // A square image used to leave a 40px blank strip inside its bubble.
  const imageSizes = await page.locator('#wxMessages .wx-img').first().evaluate(async img => {
    await img.decode();
    const frame = img.parentElement.getBoundingClientRect();
    const image = img.getBoundingClientRect();
    return { frame: [frame.width, frame.height], image: [image.width, image.height], ratio: img.naturalWidth / img.naturalHeight };
  });
  assert.deepEqual(imageSizes.frame, imageSizes.image);
  assert.ok(Math.abs(imageSizes.image[0] / imageSizes.image[1] - imageSizes.ratio) < 0.001);

  // ── 眨眼补丁 ──
  const blink = await page.evaluate(async () => {
    setPose('vivian', 'idle', 0);
    playBlink('vivian');
    await new Promise((r) => setTimeout(r, 80));
    const eyes = document.getElementById('petEyes');
    const css = eyes && getComputedStyle(eyes);
    return eyes ? { image: css.backgroundImage, width: parseFloat(css.width), opacity: css.opacity } : null;
  });
  assert.ok(blink, '眨眼补丁图层应存在');
  assert.match(blink.image, /vivian-blink-eyes\.webp/, `眨眼应使用眼区补丁图，实际 ${blink.image}`);
  assert.ok(blink.width > 0, '眨眼补丁应落在图集格位坐标上，宽度不能是 0');

  // ── 预烤动图通道 ──
  const motion = await page.evaluate(async () => {
    const played = await playPetMotion('vivian', 'happy');
    await new Promise((r) => setTimeout(r, 60));
    const layer = document.getElementById('petMotion');
    return { played, shown: layer.classList.contains('show'), image: getComputedStyle(layer).backgroundImage };
  });
  assert.equal(motion.played, true, '角色包里有 clip 的动作应走预烤动图');
  assert.equal(motion.shown, true);
  assert.match(motion.image, /vivian-happy-animated\.webp/);

  // ── 发送一条消息：贴纸回复 + 动图 ──
  await page.setViewportSize({width:360,height:640});
  await page.click('.line-find');
  await page.fill('#wxFindBar input', await bubble.innerText());
  assert.equal(await page.locator('.line-hit').count(), 1);
  await page.click('.line-find');
  assert.equal(await page.locator('.line-hit').count(), 0);
  await page.fill('#wxInput', '点个头');
  const emojiBox = await page.locator('#wxEmojiBtn').boundingBox();
  assert.ok(emojiBox.x + emojiBox.width <= (await page.locator('#wxSendBtn').boundingBox()).x);
  assert.ok((await page.locator('#wxInput').boundingBox()).width >= 240);
  assert.equal(await page.locator('#wxVoiceToggle').isVisible(), false);
  await page.locator('#wxMediaBtn').click();
  assert.equal(await page.locator('#wxMediaDrawer').getByText('表情').isVisible(), true);
  await page.locator('#wxMediaDrawer').getByText('表情').click();
  await page.locator('#wxEmojiGrid button').first().click();
  assert.equal(await page.inputValue('#wxInput'), '点个头😀');
  await page.evaluate(() => openWxChat('nana'));
  assert.equal(await page.inputValue('#wxInput'), '');
  await page.evaluate(() => openWxChat('vivian'));
  assert.equal(await page.inputValue('#wxInput'), '点个头😀');
  await page.waitForSelector('#wxMessages .wx-voice');
  await page.setViewportSize({width:430,height:900});
  await page.click('#wxSendBtn');
  await page.waitForFunction(() => !wxLoading);
  assert.equal(await page.locator('#wxVoiceToggle').isVisible(), true);
  assert.equal(await page.locator('#wxMessages .wx-sticker').count(), 2, '实时回复的贴纸也要渲染');

  // ── 再发一条，触发语音回复 ──
  await page.fill('#wxInput', '语音');
  await page.click('#wxSendBtn');
  await page.waitForFunction(() => !wxLoading);
  assert.equal(await page.locator('#wxMessages .wx-voice').count(), 2, '实时回复的语音要渲染成语音气泡');

  // ── 深色模式 ──
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.waitForTimeout(120);
  const dark = await page.evaluate(() => {
    const bubbleEl = document.querySelector('#wxMessages .wx-row.ai .wx-bubble');
    const css = getComputedStyle(bubbleEl);
    return { bg: getComputedStyle(document.querySelector('.msgs')).backgroundColor, bubble: css.backgroundColor, color: css.color };
  });
  assert.equal(dark.bg, 'rgb(17, 17, 17)', `深色下聊天底色应为 #111111，实际 ${dark.bg}`);
  assert.equal(dark.bubble, 'rgb(61, 61, 61)', `深色下 AI 气泡应为 #3D3D3D，实际 ${dark.bubble}`);
  await shot(page, 'chat-dark.png');

  await page.emulateMedia({ colorScheme: 'light' });
  await page.evaluate(() => navigateMobile('home'));
  await page.waitForTimeout(150);
  await shot(page, 'home-light.png');

  // A plain notice and a confirmation share a glass surface in either theme.
  for (const colorScheme of ['light', 'dark']) {
    await page.emulateMedia({ colorScheme });
    const cards = await page.evaluate(() => {
      toast('笔记已保存');
      showToast({ kind: 'confirmation', body: '确认操作', payload: { request_id: 42 } });
      return [...document.querySelectorAll('#toastContainer .toast-item')].slice(-2).map(el => ({
        blur: getComputedStyle(el).backdropFilter.includes('blur'),
        fits: el.scrollWidth <= el.clientWidth,
        buttons: el.querySelectorAll('button').length,
      }));
    });
    assert.deepEqual(cards, [
      { blur: true, fits: true, buttons: 0 },
      { blur: true, fits: true, buttons: 3 },
    ]);
  }

  assert.deepEqual(errors, []);
  console.log('Mobile chat/stage parity: grouping, character theme, sticker, voice, blink patch and pre-baked motion passed.');
} finally {
  await browser.close();
}
