// @test-environment live-desktop
import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { chromium } from 'playwright-core';

// Real React and WebCodecs on a synthetic RGBA stream, no devices or network.
const bundle = await build({
  stdin: { resolveDir: process.cwd(), loader: 'tsx', contents: `
    import { createRoot } from 'react-dom/client';
    import Panel from './src/components/RealtimeScreenPanel';
    const root=createRoot(document.getElementById('root'));
    root.render(<Panel characterId="vivian" callId="call" onExpand={()=>{}}/>);
    window.endCall=()=>root.unmount();
  ` },
  bundle: true, write: false, outfile: 'fixture.js', format: 'esm', jsx: 'automatic',
  plugins: [{name:'mock', setup(b){
    b.onResolve({filter:/^@tauri-apps\/api\/core$|^react-i18next$/}, a=>({path:a.path,namespace:'mock'}));
    b.onLoad({filter:/.*/,namespace:'mock'},()=>({contents:`
      export const useTranslation=()=>({i18n:{language:'zh'}});
      export const invoke=(name,args)=>window.rpc(name,args);
    `}));
  }}],
});
const browser=await chromium.launch({channel:'chrome',headless:true});
try {
  const page=await browser.newPage({viewport:{width:340,height:600}});
  page.setDefaultTimeout(15000);
  await page.route('https://fixture.test/**',route=>route.fulfill({contentType:'text/html',body:'<div id="root"></div>'}));
  await page.goto('https://fixture.test/');
  await page.evaluate(()=>{
    let share='', active=false, drive=false, n=0, generation=0;
    window.calls=[];
    window.rpc=async(name,{callId,characterId,input,proposalId,share:ticket})=>{
      if(callId!=='call'||characterId!=='vivian')throw Error('wrong owner');
      if(name==='moss_screen_frame'){
        if(ticket!==share)throw Error('wrong token');
        if(proposalId==='cancelled') {
          window.cancelSeen=true;
          window.proposal=null;
          throw Error('cancelled');
        }
        const header=new Uint32Array([90,160,proposalId?1:++n]);
        const buf=new Uint8Array(12+160*90*4);
        buf.set(new Uint8Array(header.buffer));
        buf.fill(255,12);
        buf[12]=proposalId?30:120;
        return buf.buffer;
      }
      const {action}=input;
      window.calls.push(action);
      if(action==='windows')return [{id:2,pid:3,title:'No UIA'}];
      if(action==='window'||action==='desktop'){
        if(action==='window'&&input.target.pid!==3)throw Error('wrong target');
        share='share'+(++generation); return {share};
      }
      if(input.share!==share)throw Error('stale token');
      if(action==='status')return {side:960,fps:2,bitrate:1000000,active,drive,ready:drive,pending:window.proposal};
      if(action==='publish'){
        const bytes=atob(input.encoded);
        if(bytes.slice(3,6)!==String.fromCharCode(157,1,42)||(bytes.charCodeAt(0)&1))throw Error('not VP8');
        active=true; return;
      }
      if(action==='stop'){share='';active=false;drive=false;return;}
      if(action==='drive'){drive=input.enabled;return;}
      if(action==='approve'||action==='reject'){
        if(input.id!==window.proposal.id)throw Error('wrong proposal');
        window.proposal=null; return {outcome:'changed'};
      }
      throw Error(action);
    };
  });
  await page.addStyleTag({content:bundle.outputFiles.find(f=>f.path.endsWith('.css')).text});
  await page.addScriptTag({type:'module',content:bundle.outputFiles.find(f=>f.path.endsWith('.js')).text});
  const button=name=>page.getByRole('button',{name,exact:true});
  const calls=()=>page.evaluate(()=>window.calls);
  await button('共享屏幕').click();
  assert.deepEqual(await calls(),['windows']);
  assert.ok(await button('开始共享').isDisabled());
  await page.locator('select').selectOption('3/2');
  await button('开始共享').click();
  await button('允许共驾 · 逐次确认').click();
  assert.ok((await calls()).includes('publish'));
  const propose=id=>page.evaluate(id=>{window.proposal={id,serial:1,executing:false,args:{action:'click',x:500,y:400,target:'按钮'}};},id);
  await propose('cancelled');
  await page.waitForFunction(()=>window.cancelSeen);
  assert.equal(await button('仅执行一次').count(),0);
  await propose('one');
  await button('仅执行一次').waitFor();
  assert.ok(!(await calls()).includes('approve'));
  assert.equal(await page.locator('canvas').evaluate(c=>c.getContext('2d').getImageData(0,0,1,1).data[0]),30);
  const center=await page.locator('.screen-frame').evaluate(frame=>{
    const point=frame.querySelector('i').getBoundingClientRect();
    const canvas=frame.querySelector('canvas').getBoundingClientRect();
    return (point.left+point.width/2-canvas.left)/canvas.width;
  });
  assert.ok(Math.abs(center-.5)<.01);
  await button('拒绝').click();
  await propose('two');
  await button('仅执行一次').click();
  assert.equal((await calls()).filter(x=>x==='approve').length,1);
  await button('停止共享').click();
  await page.waitForFunction(()=>window.calls.at(-1)==='stop');
  await button('共享屏幕').click();
  await page.locator('select').selectOption('desktop');
  await button('开始共享').click();
  await page.getByText('正在共享').waitFor();
  assert.equal(await button('允许共驾 · 逐次确认').count(),0);
  await page.evaluate(()=>window.endCall());
  await page.waitForFunction(()=>window.calls.filter(a=>a==='stop').length===2);
  assert.equal((await calls()).filter(x=>x==='drive').length,1);
  console.log('MOSS screen: VP8, frozen approval, consent, desktop view-only and cleanup passed');
} finally {await browser.close();}
