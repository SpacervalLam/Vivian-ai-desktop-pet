// @test-environment live-desktop
import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { chromium } from 'playwright-core';

const bundle = await build({
  stdin: { loader: 'tsx', resolveDir: process.cwd(), contents: `
    import { createRoot } from 'react-dom/client';
    import { useState } from 'react';
    import Settings from './src/components/settings/MossTtsSettings';
    function App() {
      const [id, select] = useState('a');
      const [drafts, update] = useState({a:{},b:{}});
      return <><button onClick={() => select(id === 'a' ? 'b' : 'a')}>switch</button>
        <Settings key={id} characterId={id} config={drafts[id]} liveKey="dummy" liveVoice="live"
          change={patch => update({...drafts,[id]:{...drafts[id],...patch}})} /></>;
    }
    createRoot(document.querySelector('#root')).render(<App/>);
  ` },
  bundle: true, format: 'esm', jsx: 'automatic', write: false,
  plugins: [{ name: 'mock', setup(b) {
    b.onResolve({ filter: /^@tauri-apps\/api\/core$|^react-i18next$/ }, a => ({ path: a.path, namespace: 'mock' }));
    b.onLoad({ filter: /.*/, namespace: 'mock' }, () => ({ contents: `
      export const useTranslation = () => ({ t: key => key, i18n:{language:'zh'} });
      export async function invoke(command,args) {
        window.calls.push([command,args.characterId,args.action,args.config?.moss_voice,args.text]);
        if (command==='stop_speaking') return window.done();
        if (args.action==='preview') return new Promise(resolve => window.done=resolve);
        if (args.action==='test') return null;
        return [{id:args.action,name:'Voice',language:'zh'}];
      }
    ` }));
  } }],
});
const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(4000);
  await page.setContent('<div id="root"></div><script>window.calls=[]</script>');
  await page.addScriptTag({ type:'module', content:bundle.outputFiles[0].text });
  const click = name => page.getByRole('button',{ name, exact:true }).click();
  const voice = page.getByLabel('音色 ID', { exact:true });
  for (const [scope, label] of [['public','公开音色'],['private','私有音色']]) {
    assert.equal(await voice.inputValue(), '');
    await click('使用 MOSS Live 的密钥和音色');
    assert.equal(await voice.inputValue(), 'live');
    await click(label);
    await page.getByLabel('选择音色').selectOption(scope);
    await click('测试连接');
    await page.getByText('连接成功，已收到音频').waitFor();
    await click('switch');
  }
  assert.equal(await voice.inputValue(), 'public');
  await page.getByLabel('试听文本').fill('你好');
  await click('试听');
  await click('停止');
  await page.getByRole('button',{name:'试听',exact:true}).waitFor();
  const calls = await page.evaluate(() => window.calls);
  assert.deepEqual(calls.filter(c=>c[2]==='test').map(c=>[c[1],c[3]]), [['a','public'],['b','private']]);
  assert.deepEqual(calls.at(-2),['moss_tts_action','a','preview','public','你好']);
  assert.deepEqual(calls.at(-1).slice(0,2),['stop_speaking','a']);
  assert.ok(calls.every(c=>c[0]!=='set_tts_config'));
  console.log('MOSS TTS character drafts, voice scopes, probe, preview and stop passed');
} finally { await browser.close(); }
