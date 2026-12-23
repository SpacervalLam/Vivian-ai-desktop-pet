// @test-environment live-desktop
import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { chromium } from 'playwright-core';

const bundle = await build({
  stdin: { resolveDir: process.cwd(), loader: 'tsx', contents: `
    import { createRoot } from 'react-dom/client';
    import Input from './src/components/InputDialog';
    import Guide from './src/components/DesktopGuideWindow';
    import { useGuideFlight } from './src/hooks/useGuideFlight';
    const pet = {current:{
      startVerticalMove:async()=>{ window.flights++; return ()=>window.stops++; },
      focus:(x,y)=>window.gaze=[x,y],
    }};
    function Pet() { window.flying=useGuideFlight(pet, true); return null; }
    import { registerCharacters } from './src/characters';
    registerCharacters([{id:'vivian', name:'Vivian'}]);
    const root = createRoot(document.querySelector('#root'));
    window.draw = frame => {
      window.__VIVIAN_GUIDE__ = frame;
      root.render(<Guide/>);
    };
    root.render(<><Pet/><Input standalone broadcast characterId="vivian"/></>);
  ` },
  bundle: true, write: false, outfile: 'fixture.js', format: 'esm', jsx: 'automatic',
  plugins: [{ name: 'guide-fixture', setup(b) {
    b.onResolve({ filter: /^@tauri-apps\/api\/|^react-i18next$/ }, args => ({ path: args.path, namespace: 'fixture' }));
    b.onLoad({ filter: /.*/, namespace: 'fixture' }, () => ({ contents: `
      export const useTranslation=()=>({t:key=>key,i18n:{language:'zh'}});
      export const invoke=async (name,args)=>{
        window.calls.push({name,args});
        if(name==='set_window_position') window.position=args;
        return '';
      };
      export const getCurrentWebview=()=>({setFocus:async()=>{}});
      export const getCurrentWindow=()=>({label:'vivian',setFocus:async()=>{},onFocusChanged:async()=>()=>{},
        listen:async(name,callback)=>{window.handlers[name]=callback;return ()=>delete window.handlers[name]},
        isVisible:async()=>true, outerPosition:async()=>window.position,
        outerSize:async()=>({width:200,height:240}),scaleFactor:async()=>1});
      export const listen=async()=>()=>{},emit=async()=>{},convertFileSrc=p=>p;
    ` }));
  } }],
});
const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 960, height: 540 } });
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.setContent('<style>body{margin:0}</style><div id="root"></div><script>window.calls=[];window.handlers={};window.position={x:15,y:60};window.flights=window.stops=0;</script>');
  await page.addStyleTag({content:bundle.outputFiles.find(f=>f.path.endsWith('.css')).text});
  await page.addScriptTag({type:'module',content:bundle.outputFiles.find(f=>f.path.endsWith('.js')).text});
  await page.locator('input').fill('在哪里保存？');
  assert.equal(await page.locator('.quick-compose-guide').count(),0);
  await page.locator('input').press('Enter');
  await page.waitForFunction(()=>window.calls.some(c=>c.name==='send_spoken_message'));
  assert.deepEqual(await page.evaluate(()=>window.calls.find(c=>c.name==='send_spoken_message').args),
    {message:'在哪里保存？'});
  await page.evaluate(()=>{
    window.start=(id,x)=>window.handlers['desktop-guide:start']({payload:{
      id,character:'vivian',screen:{x:0,y:0,width:960,height:540,scale:1},
      target:{x,y:250,control:null},hint:'保存',
    }});
    window.end=id=>window.handlers['desktop-guide:end']({payload:id});
    window.start('first',100);
  });
  await page.waitForFunction(()=>window.gaze?.[0]===-1);
  assert.ok(await page.evaluate(()=>window.position.x>250 && window.stops===1));
  await page.evaluate(()=>{ window.start('second',850); window.end('first'); });
  await page.waitForFunction(()=>window.gaze?.[0]===1);
  await page.evaluate(()=>window.end('second'));
  await page.waitForFunction(()=>!window.flying);
  assert.deepEqual(await page.evaluate(()=>window.position),{x:15,y:60});
  assert.ok(await page.evaluate(()=>window.flights===3 && window.stops===3));
  await page.evaluate(()=>window.start('interrupt',820));
  await page.waitForFunction(()=>window.position.x>40);
  await page.evaluate(()=>window.dispatchEvent(new MouseEvent('mousedown',{ctrlKey:true})));
  await page.waitForFunction(()=>!window.flying);
  assert.ok(await page.evaluate(()=>window.position.x>40 && window.flights===window.stops));
  for (const [x,y] of [[10,10],[950,530],[480,270],[10,530],[950,10]]) {
    const frame = {
      character:'vivian', hint:'点击“保存”按钮。<input> 这是文本。',
      screen:{x:-1920,y:-100,width:1920,height:1080,scale:2},
      target:{x:2*x-1920,y:2*y-100,control:null},
    };
    await page.evaluate(frame=>window.draw(frame),frame);
    await page.waitForFunction(x=>parseFloat(document.querySelector('.guide-target')?.style.left)===x-18,x);
    const box=await page.locator('.guide-target').boundingBox();
    assert.equal(box.y+box.height/2,y);
    const card=await page.locator('.desktop-guide aside').boundingBox();
    assert.ok(card.x>=0 && card.y>=0 && card.x+card.width<=960 && card.y+card.height<=540);
    assert.ok(card.y+card.height<y || card.y>y);
    assert.equal(await page.locator('input').count(),0);
    assert.equal(await page.evaluate(([x,y])=>document.elementFromPoint(x,y)?.closest('.desktop-guide')===null,[x,y]),true);
  }
  await page.evaluate(()=>window.draw({
    character:'vivian', hint:'保存',
    screen:{x:-1920,y:-100,width:1920,height:1080,scale:2},
    target:{x:-1520,y:100,control:{left:-1620,top:70,width:200,height:60}},
  }));
  await page.waitForFunction(()=>document.querySelector('.guide-target').style.width==='110px');
  assert.deepEqual(await page.locator('.guide-target').boundingBox(),{x:145,y:80,width:110,height:40});
  assert.deepEqual(errors,[]);
  console.log('Automatic guide routing, model flight, replacement, return, takeover and overlay geometry passed.');
} finally { await browser.close(); }
