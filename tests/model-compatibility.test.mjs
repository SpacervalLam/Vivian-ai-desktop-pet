import assert from 'node:assert/strict';
import { build } from 'esbuild';
import { chromium } from 'playwright-core';

const bundle = await build({
  stdin: { resolveDir:process.cwd(), loader:'tsx', contents:`
    import React from 'react';
    import { createRoot } from 'react-dom/client';
    import i18n from 'i18next';
    import { initReactI18next } from 'react-i18next';
    import { modelCompatibilityTranslations as copy } from './src/i18n/modelCompatibility';
    import { ModelCompatibility } from './src/components/settings/ModelCompatibility';
    const resources = Object.fromEntries(Object.entries(copy).map(([k,v])=>[k,{translation:{modelCompatibility:v}}]));
    i18n.use(initReactI18next).init({lng:'zh-CN',resources});
    window.language = lang=>i18n.changeLanguage(lang);
    window.requests = [];
    let manual = {};
    let learned = {};
    let version = 0;
    window.__TAURI_INTERNALS__={invoke:async(command,{action,params,overrides})=>{
      window.requests.push([command,action,params?.model]);
      if (command==='compatibility_updates') {
        if(action==='check')version=2;
        if(action==='rollback')version=0;
        return {version, available:true,automatic:true,canRollback:!!version,outcome:action==='rollback'?'rolledBack':'updated'};
      }
      if (params.api_key!=='mock-secret') throw Error('Wrong target');
      if(action==='override')manual=overrides;
      if(action==='probe')learned={vision:'supported'};
      if(action==='forget')learned={};
      const sources={...Object.fromEntries(Object.keys(learned).map(k=>[k,'probe'])),
        ...Object.fromEntries(Object.keys(manual).map(k=>[k,'user']))};
      return {canProbe:true,profile:{features:{...learned,...manual},sources,expiresAt:learned.vision?{vision:1800000000}:{}},
        findings:action==='probe'?[{feature:'vision',support:'supported',elapsedMs:45}]:[]};
    }};
    const targets=['model-x','model-y',''].map(model=>({model,apiKey:'mock-secret',apiSecret:'never-expose',
      appId:'',providerType:'gemini',key:model,label:model==='model-x'?'主模型':'电脑操作',endpoint:'https://mock.invalid?token=hidden'}));
    createRoot(document.getElementById('root')).render(<ModelCompatibility targets={targets} testing={false}/>);
  ` },
  bundle:true,write:false,format:'iife',jsx:'automatic',
});
const browser=await chromium.launch({channel:'chrome',headless:true});
try {
  const page=await browser.newPage({viewport:{width:335,height:800}});
  page.setDefaultTimeout(8000);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  await page.setContent('<div id="root"></div>');
  await page.addStyleTag({path:'src/components/settings/SettingsWindow.css'});
  await page.addScriptTag({content:bundle.outputFiles[0].text});
  await page.getByText('模型兼容性',{exact:true}).click();
  const target=page.getByLabel('检测目标');
  assert.equal(await target.locator('option').count(),2);
  await target.selectOption('model-y');
  assert.equal(await page.evaluate(()=>window.requests.some(r=>r[1]==='probe')),false);
  await page.getByText('检测兼容性',{exact:true}).click();
  await page.getByText('本次检测 1 项').waitFor();
  assert.deepEqual(await page.evaluate(()=>window.requests.filter(r=>r[1]==='probe')), [['model_compatibility','probe','model-y']]);
  const vision=page.getByLabel('图片理解',{exact:true});
  await vision.selectOption('unsupported');
  await page.getByText('手动设置',{exact:true}).waitFor();
  await page.getByText('清除学习记录').click();
  await page.getByText('检查更新',{exact:true}).click();
  await page.getByText('已应用新规则').waitFor();
  await page.getByText('回滚',{exact:true}).click();
  await page.getByText('已恢复上一版规则').waitFor();
  assert.equal(await vision.inputValue(),'unsupported');
  await vision.selectOption('auto');
  await page.getByText('参数与工具 Schema').click();
  for(const lang of ['zh-CN','en','ja']){
    await page.evaluate(lang=>window.language(lang),lang);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
    assert.doesNotMatch(await page.locator('#root').innerHTML(),/mock-secret|never-expose|token=hidden|modelCompatibility\./);
  }
  assert.deepEqual(errors,[]);
  console.log('Compatibility settings, route selection, explicit probing, manual overrides, update/rollback and narrow layouts passed.');
} finally {await browser.close();}
