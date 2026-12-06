import assert from 'node:assert/strict';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { build } from 'esbuild';
import { chromium } from 'playwright';
import { CHARACTER_IDS, BUILTIN_CHARACTER_IDS, registerCharacters } from '../src/characters.js';

assert.deepEqual(BUILTIN_CHARACTER_IDS, ['vivian', 'nana']);
assert.deepEqual(CHARACTER_IDS, []);
const manifest=JSON.parse(await readFile('character-packs/chatgpt/character.json','utf8'));
registerCharacters([manifest]);
assert.deepEqual(CHARACTER_IDS,['chatgpt']);
registerCharacters([{id:'nana',name:'Nana'}]);
assert.deepEqual(CHARACTER_IDS,['nana']);
registerCharacters([manifest], ['vivian', 'nana']);
assert.deepEqual(CHARACTER_IDS,['vivian','nana','chatgpt']);
registerCharacters([]);
const core=JSON.parse(await readFile('src/chibi/animations.json','utf8'));
assert.deepEqual(core.characters,['vivian','nana']);
const built=await build({stdin:{contents:`
import React from 'react'; import {createRoot} from 'react-dom/client';
import Settings from './src/components/settings/ResourceLibrarySettings';
import CharacterPackageSettings from './src/components/settings/CharacterPackageSettings';
import {ToggleField,sectionTitleStyle} from './src/components/settings/SettingsFields';
import {initializeCharacterPackages} from './src/characterPackages';
import {resolveAvatarUrl} from './src/characterContext';
import {optionalAssetSource} from './src/utils/optionalResources';
import {CHARACTER_IDS} from './src/characters';
import {ROUTING_TASKS} from './src/components/settings/ModelSettings';
import {resolveMotion,frameStyle,nativeMotion} from './src/chibi/motionRegistry';
await initializeCharacterPackages();
window.characterIds=()=>[...CHARACTER_IDS];
window.lineAvatarSources=async id=>[await resolveAvatarUrl(id),optionalAssetSource('/icons/charaters/'+id+'.webp')];
window.routingTasks=()=>ROUTING_TASKS.map(task=>task.taskType);
window.motionPreview=()=>frameStyle(resolveMotion('walk','chatgpt'),1,'chatgpt');
window.nativePreview=()=>{const spec=resolveMotion('happy','chatgpt');return {native:!!nativeMotion(spec,'chatgpt'),sheeted:!!spec.sheet};};
window.activateForTest=async()=>{window.nativeActivate();await initializeCharacterPackages();window.dispatchEvent(new Event('character-packages:changed'));};
createRoot(document.getElementById('root')).render(<main style={{maxWidth:1040,margin:'0 auto'}}><h3 style={sectionTitleStyle}>角色与资源</h3><CharacterPackageSettings autoUpdate={false} onAutoUpdateChange={enabled=>{window.autoUpdate=enabled;}}/><div style={sectionTitleStyle}>常规</div><ToggleField label='开机自动启动' help='登录 Windows 后自动启动（当前用户启动项，无需管理员权限）' value={false} onChange={()=>{}}/><Settings/><div style={sectionTitleStyle}>快捷键</div></main>);
`,resolveDir:process.cwd(),loader:'tsx'},bundle:true,write:false,outfile:'test.js',format:'esm',plugins:[{name:'character-native',setup(b){
  b.onResolve({filter:/^@tauri-apps\//},()=>({path:'native',namespace:'native'}));
  b.onLoad({filter:/.*/,namespace:'native'},()=>({contents:`
const manifest=${JSON.stringify(manifest)};
const state={active:[],installed:[],development_builtins:['vivian','nana']};
const listeners=new Map();
const emit=(name,payload)=>listeners.get(name)?.forEach(fn=>fn({payload}));
window.nativeActivate=()=>{state.installed.forEach(p=>delete p.pending_update);state.active=state.installed.map(manifest=>({manifest,root:'C:/characters/chatgpt'}));emit('character-package:changed',{phase:'loaded',id:'chatgpt'});};
window.addUpdateTarget=()=>{state.installed.push({...state.installed[0],id:'claude',name:'Claude'});window.nativeActivate();};
window.autoBatch=()=>emit('character-package:auto-update',[{source:'Claude',id:'claude',error:null}]);
export const invoke=async(command,args)=>{
 if(command==='character_package_status')return structuredClone(state);
 if(command==='get_avatar_url')return '/icons/charaters/'+args.characterId+'.webp';
 if(command==='import_character_packages'){
   window.importedSources=args.sources;
   state.installed=[{...structuredClone(manifest),atlas_path:'C:/characters/chatgpt/assets/chibi/chatgpt-atlas.webp',avatar_path:'C:/characters/chatgpt/assets/icons/charaters/chatgpt.webp',...(state.active.length?{version:'1.0.1',pending_update:true}:{})}];
   return [{source:'character.zip',id:'chatgpt',error:null},{source:'broken.zip',id:null,error:'Invalid ZIP'}];
 }
 if(command==='check_character_package_updates')return state.installed.map(p=>({id:p.id,name:p.name,current_version:p.version,version:'99.0.0'}));
 if(command==='update_character_packages'){
   window.requestedUpdates=args.updates;
   return args.updates.map(p=>p.id==='claude'?{source:'Claude',id:null,error:'Invalid checksum'}:{source:p.id,id:p.id,error:null});
 }
 throw Error('Unexpected command '+command);
};
export const convertFileSrc=path=>'http://asset.test/'+path;
export const open=async(options)=>{if(!options.multiple)throw Error('Multiselect required');return ['/selected/character.zip','/selected/broken.zip'];};
export const listen=async(name,fn)=>{if(!listeners.has(name))listeners.set(name,new Set());listeners.get(name).add(fn);return()=>listeners.get(name).delete(fn);};
`}));
  b.onResolve({filter:/^react-i18next$/},()=>({path:'translation',namespace:'translation'}));
  b.onLoad({filter:/.*/,namespace:'translation'},()=>({contents:`export const useTranslation=()=>({i18n:{language:'zh-CN'},t:k=>k});`}));
}}]});
const js=built.outputFiles.find(f=>f.path.endsWith('.js')).text;
const css=(await readFile('src/styles/global.css','utf8'))+'\n'+(await readFile('src/components/settings/SettingsWindow.css','utf8'))+'\n'+built.outputFiles.find(f=>f.path.endsWith('.css')).text;
const browser=await chromium.launch({channel:'chrome',headless:true});
try {
 const page=await browser.newPage({viewport:{width:800,height:600}});const errors=[];
 page.on('pageerror',e=>errors.push(e.message));
 await page.route('http://character-package.test/**',route=>route.fulfill({contentType:'text/html',body:`<html data-theme="light"><head><style>body{background:#f8f7f5;font:14px system-ui,sans-serif;padding:20px;margin:0}${css}</style></head><body><div id="root"></div><script type="module">${js}</script></body></html>`}));
 await page.route('**/icons/charaters/*.webp',async route=>{
  const url=new URL(route.request().url());
  const file=url.hostname==='asset.test'
    ? 'character-packs/chatgpt/assets/icons/charaters/chatgpt.webp'
    : 'public'+url.pathname;
  await route.fulfill({contentType:'image/webp',body:await readFile(file)});
 });
 await page.route('**/chibi/*-atlas.webp',async route=>{
  const file=route.request().url().includes('chatgpt')?'character-packs/chatgpt/assets/chibi/chatgpt-atlas.webp':'public'+new URL(route.request().url()).pathname;
  await route.fulfill({contentType:'image/webp',body:await readFile(file)});
 });
 await page.goto('http://character-package.test/');
 await page.getByRole('button',{name:'导入角色包 ZIP'}).waitFor();
 await page.getByRole('heading',{name:'角色与资源',exact:true}).waitFor();
 await page.getByRole('heading',{name:'可选资源包',exact:true}).waitFor();
 assert.deepEqual(await page.evaluate(()=>window.characterIds()),['vivian','nana']);
 assert.equal(await page.evaluate(()=>window.routingTasks().includes('companion_chatgpt')),false);
 await page.getByRole('button',{name:'导入角色包 ZIP'}).click();
 await page.getByText('正在准备入住',{exact:true}).waitFor();
 assert.deepEqual(await page.evaluate(()=>window.importedSources),['/selected/character.zip','/selected/broken.zip']);
 await page.getByText('已提交 1 个角色包，失败 1 个。',{exact:true}).waitFor();
 await page.getByRole('alert').filter({hasText:'broken.zip'}).waitFor();
 const portraits=page.locator('.character-pack-portrait');
 assert.deepEqual(await portraits.evaluateAll(async images=>Promise.all(images.map(async img=>{
  await img.decode();
  return img.getAttribute('src');
 }))),['/icons/charaters/vivian.webp','/icons/charaters/nana.webp','http://asset.test/C:/characters/chatgpt/assets/icons/charaters/chatgpt.webp'],'the pending resident preview comes from its imported package');
 assert.deepEqual(await page.evaluate(()=>window.characterIds()),['vivian','nana'],'import does not activate a character in the running window');
 await page.evaluate(()=>window.activateForTest());
 await page.getByText('已入住',{exact:true}).waitFor();
 assert.deepEqual(await page.evaluate(()=>window.characterIds()),['vivian','nana','chatgpt']);
 for(const id of ['vivian','nana']){
  const portrait=`/icons/charaters/${id}.webp`;
  assert.deepEqual(await page.evaluate(id=>window.lineAvatarSources(id),id),[portrait,portrait]);
 }
 const packagedPortrait='http://asset.test/C:/characters/chatgpt/assets/icons/charaters/chatgpt.webp';
 assert.deepEqual(await page.evaluate(()=>window.lineAvatarSources('chatgpt')),[packagedPortrait,packagedPortrait]);
 assert.equal(await page.evaluate(()=>window.routingTasks().includes('companion_chatgpt')),true,'new model routes appear without reopening settings');
 const style=await page.evaluate(()=>window.motionPreview());
 assert.match(style.backgroundImage,/characters\/chatgpt\/assets\/chibi\/walk\/chatgpt\/chatgpt-walk-left-sheet\.webp/);
 assert.ok(style.translate && style.scale,'installed per-frame registration is used');
 assert.deepEqual(await page.evaluate(()=>window.nativePreview()),{native:true,sheeted:false},
  'imported clips play from the baked WebP, not from a sheet');
 assert.equal(await page.getByRole('button',{name:'卸载',exact:true}).count(),0,'no uninstall action is exposed');
 await page.getByRole('button',{name:'导入角色包 ZIP'}).click();
 await page.getByText('等待空闲更新',{exact:true}).waitFor();
 assert.deepEqual(await page.evaluate(()=>window.characterIds()),['vivian','nana','chatgpt'],'staged update keeps the running registry');
 const output = process.env.VIVIAN_SCREENSHOT_DIR;
 if (output) await mkdir(output, {recursive:true});
 const capture = async name => {
   if (output) await page.screenshot({path:resolve(output, name)});
 };
 await capture('settings.png');
 await page.setViewportSize({width:1250,height:650});await capture('resources-light.png');
 await page.evaluate(()=>{document.documentElement.dataset.theme='dark';document.body.style.setProperty('background','var(--panel-bg)','important');document.body.style.setProperty('color','var(--panel-text)');});
 await page.waitForTimeout(250);
 await capture('resources-dark.png');
 await page.setViewportSize({width:390,height:850});assert(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),'narrow settings module does not overflow');
 await capture('resources-narrow.png');
 await page.evaluate(()=>window.activateForTest());
 assert.deepEqual(await page.evaluate(()=>window.characterIds()),['vivian','nana','chatgpt']);
 await page.getByRole('switch',{name:'自动更新角色包'}).click();
 assert.equal(await page.evaluate(()=>window.autoUpdate), true);
 await page.evaluate(()=>window.addUpdateTarget());
 await page.getByRole('button',{name:'检查角色包更新'}).click();
 const updateAll = page.getByRole('button',{name:'更新所选（2）'});
 await updateAll.waitFor();
 await page.getByRole('checkbox',{name:'全选'}).uncheck();
 assert.equal(await page.getByRole('button',{name:'更新所选（0）'}).isDisabled(),true);
 await page.getByRole('checkbox',{name:'全选'}).check();
 await updateAll.click();
 assert.deepEqual(await page.evaluate(()=>window.requestedUpdates),[
   {id:'chatgpt',version:'99.0.0'}, {id:'claude',version:'99.0.0'},
 ]);
 await page.getByRole('alert').filter({hasText:'Invalid checksum'}).waitFor();
 await page.getByRole('button',{name:'更新所选（1）'}).waitFor();
 await page.evaluate(()=>window.autoBatch());
 await page.getByText('已提交 1 个角色包，失败 0 个。',{exact:true}).waitFor();
 assert(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),'update choices fit a narrow settings window');
 assert.deepEqual(errors,[]);
 console.log('Character package batch import, live activation, update selection and automatic results verified.');
} finally {await browser.close();}
