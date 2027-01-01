import assert from 'node:assert/strict';
import { readFile, mkdir } from 'node:fs/promises';
import { resolve } from 'node:path';
import { build } from 'esbuild';
import { chromium } from 'playwright';
import sharp from 'sharp';
import { CHARACTER_IDS, registerCharacters } from '../src/characters.js';

assert.deepEqual(CHARACTER_IDS, []);
const manifest = {
  schema_version: 1,
  id: 'custom-pet',
  name: 'CustomPet',
  version: '1.0.0',
  description: 'Synthetic character package for UI tests',
  cell_size: 512,
  files: {
    'assets/icons/custom-pet.webp': '0'.repeat(64),
    'assets/chibi/custom-pet-idle-animated.webp': '0'.repeat(64),
    'assets/chibi/custom-pet-happy-animated.webp': '0'.repeat(64),
    'assets/chibi/walk/custom-pet/custom-pet-walk-left-sheet.webp': '0'.repeat(64),
  },
  animations: {
    walk: {
      name: 'walk',
      label: 'Walk',
      category: 'motion',
      promptable: false,
      sheet: '/chibi/walk/{character}/{character}-walk-{direction}-sheet.webp',
      playback: 'sheet',
      directions: ['left'],
      mirrorRight: true,
      cols: 4,
      rows: 1,
      frames: 4,
      loop: true,
      durations: [42, 42, 42, 42],
    },
    happy: {
      name: 'happy',
      label: 'Happy',
      category: 'expression',
      promptable: true,
      directions: null,
      frames: 4,
      loop: false,
      durations: [42, 42, 42, 42],
    },
  },
  anchors: {
    '/chibi/walk/custom-pet/custom-pet-walk-left-sheet.webp': [[0, 0], [0.02, -0.01], [0, 0], [0, 0]],
  },
  scales: {
    '/chibi/walk/custom-pet/custom-pet-walk-left-sheet.webp': [1, 1.01, 1, 1],
  },
};
registerCharacters([manifest]);
assert.deepEqual(CHARACTER_IDS, ['custom-pet']);
registerCharacters([{ id: 'custom-two', name: 'CustomTwo' }]);
assert.deepEqual(CHARACTER_IDS, ['custom-two']);
registerCharacters([manifest, { id: 'custom-one', name: 'CustomOne' }, { id: 'custom-two', name: 'CustomTwo' }]);
assert.deepEqual(CHARACTER_IDS, ['custom-pet', 'custom-one', 'custom-two']);
registerCharacters([]);
assert.deepEqual(CHARACTER_IDS, []);
const core = JSON.parse(await readFile('src/chibi/animations.json', 'utf8'));
assert.deepEqual(core.characters, []);
const built = await build({
  stdin: {
    contents: `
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
window.lineAvatarSources=async id=>[await resolveAvatarUrl(id),optionalAssetSource('/icons/'+id+'.webp')];
window.routingTasks=()=>ROUTING_TASKS.map(task=>task.taskType);
window.motionPreview=()=>frameStyle(resolveMotion('walk','custom-pet'),1,'custom-pet');
window.nativePreview=()=>{const spec=resolveMotion('happy','custom-pet');return {native:!!nativeMotion(spec,'custom-pet'),sheeted:!!spec.sheet};};
window.activateForTest=async()=>{window.nativeActivate();await initializeCharacterPackages();window.dispatchEvent(new Event('character-packages:changed'));};
createRoot(document.getElementById('root')).render(<main style={{maxWidth:1040,margin:'0 auto'}}><h3 style={sectionTitleStyle}>角色与资源</h3><CharacterPackageSettings autoUpdate={false} onAutoUpdateChange={enabled=>{window.autoUpdate=enabled;}}/><div style={sectionTitleStyle}>常规</div><ToggleField label='开机自动启动' help='登录 Windows 后自动启动（当前用户启动项，无需管理员权限）' value={false} onChange={()=>{}}/><Settings/><div style={sectionTitleStyle}>快捷键</div></main>);
`,
    resolveDir: process.cwd(),
    loader: 'tsx',
  },
  bundle: true,
  write: false,
  outfile: 'test.js',
  format: 'esm',
  plugins: [{
    name: 'character-native',
    setup(b) {
      b.onResolve({ filter: /^@tauri-apps\// }, () => ({ path: 'native', namespace: 'native' }));
      b.onLoad({ filter: /.*/, namespace: 'native' }, () => ({
        contents: `
const manifest=${JSON.stringify(manifest)};
const state={active:[],installed:[],pending_cleanup:[]};
window.removals=[];
window.cleanupRequests=[];
const listeners=new Map();
const emit=(name,payload)=>listeners.get(name)?.forEach(fn=>fn({payload}));
window.nativeActivate=()=>{state.installed.forEach(p=>delete p.pending_update);state.active=state.installed.map(manifest=>({manifest,root:'C:/characters/'+manifest.id}));emit('character-package:changed',{phase:'loaded',id:'custom-pet'});};
window.addUpdateTarget=()=>{state.installed.push({...state.installed[0],id:'custom-second',name:'CustomSecond'});window.nativeActivate();};
window.autoBatch=()=>emit('character-package:auto-update',[{source:'CustomSecond',id:'custom-second',error:null}]);
export const invoke=async(command,args)=>{
 if(command==='character_package_status')return structuredClone(state);
 if(command==='uninstall_character_package'){
   window.removals.push(args);
   if(window.busyCharacter)throw Error('角色正在对话，请稍后再卸载');
   if(state.installed.length<=1)throw Error('Cannot remove the last character');
   state.installed=state.installed.filter(p=>p.id!==args.id);
   state.active=state.active.filter(p=>p.manifest.id!==args.id);
   if(!args.keepData)state.pending_cleanup=[{id:args.id,ticket:'purge-1',error:'记忆历史文件占用'}];
   emit('character-package:changed',{phase:'removed',id:args.id,keep_data:args.keepData});
   return {cleanup_pending:!args.keepData,warning:args.keepData?null:'模型路由更新失败，请重启应用'};
 }
 if(command==='retry_character_cleanup'){
   window.cleanupRequests.push(args);
   if(window.cleanupRequests.length===1)throw Error('会话文件仍在占用');
   state.pending_cleanup=[];
   emit('character-package:changed',{phase:'cleaned',id:args.id});
   return;
 }
 if(command==='get_avatar_url')return '/icons/'+args.characterId+'.webp';
 if(command==='import_character_packages'){
   window.importedSources=args.sources;
   state.installed=[{...structuredClone(manifest),avatar_path:'C:/characters/custom-pet/assets/icons/custom-pet.webp',...(state.active.length?{version:'1.0.1',pending_update:true}:{})}];
   return [{source:'character.zip',id:'custom-pet',error:null},{source:'broken.zip',id:null,error:'Invalid ZIP'}];
 }
 if(command==='check_character_package_updates')return state.installed.map(p=>({id:p.id,name:p.name,current_version:p.version,version:'99.0.0'}));
 if(command==='update_character_packages'){
   window.requestedUpdates=args.updates;
   return args.updates.map(p=>p.id==='custom-second'?{source:'CustomSecond',id:null,error:'Invalid checksum'}:{source:p.id,id:p.id,error:null});
 }
 throw Error('Unexpected command '+command);
};
export const convertFileSrc=path=>'http://asset.test/'+path;
export const open=async(options)=>{if(!options.multiple)throw Error('Multiselect required');return ['/selected/character.zip','/selected/broken.zip'];};
export const listen=async(name,fn)=>{if(!listeners.has(name))listeners.set(name,new Set());listeners.get(name).add(fn);return()=>listeners.get(name).delete(fn);};
`,
      }));
      b.onResolve({ filter: /^react-i18next$/ }, () => ({ path: 'translation', namespace: 'translation' }));
      b.onLoad({ filter: /.*/, namespace: 'translation' }, () => ({ contents: `export const useTranslation=()=>({i18n:{language:'zh-CN'},t:k=>k});` }));
    },
  }],
});
const js = built.outputFiles.find(f => f.path.endsWith('.js')).text;
const css = (await readFile('src/styles/global.css', 'utf8')) + '\n' + (await readFile('src/components/settings/SettingsWindow.css', 'utf8')) + '\n' + built.outputFiles.find(f => f.path.endsWith('.css')).text;
const tinyWebp = await sharp({ create: { width: 4, height: 4, channels: 4, background: { r: 120, g: 160, b: 220, alpha: 1 } } }).webp().toBuffer();
const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.route('http://character-package.test/**', route => route.fulfill({ contentType: 'text/html', body: `<html data-theme="light"><head><style>body{background:#f8f7f5;font:14px system-ui,sans-serif;padding:20px;margin:0}${css}</style></head><body><div id="root"></div><script type="module">${js}</script></body></html>` }));
  await page.route('**/*.webp', route => route.fulfill({ contentType: 'image/webp', body: tinyWebp }));
  await page.goto('http://character-package.test/');
  await page.getByRole('button', { name: '导入角色包 ZIP' }).waitFor();
  await page.getByRole('heading', { name: '角色与资源', exact: true }).waitFor();
  await page.getByRole('heading', { name: '可选资源包', exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.characterIds()), []);
  assert.equal(await page.evaluate(() => window.routingTasks().includes('companion_custom-pet')), false);
  await page.getByRole('button', { name: '导入角色包 ZIP' }).click();
  await page.getByText('正在准备入住', { exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.importedSources), ['/selected/character.zip', '/selected/broken.zip']);
  await page.getByText('已提交 1 个角色包，失败 1 个。', { exact: true }).waitFor();
  await page.getByRole('alert').filter({ hasText: 'broken.zip' }).waitFor();
  const portraits = page.locator('.character-pack-portrait');
  assert.deepEqual(await portraits.evaluateAll(async images => Promise.all(images.map(async img => {
    await img.decode();
    return img.getAttribute('src');
  }))), ['http://asset.test/C:/characters/custom-pet/assets/icons/custom-pet.webp'], 'the pending resident preview comes from its imported package');
  assert.deepEqual(await page.evaluate(() => window.characterIds()), [], 'import does not activate a character in the running window');
  await page.evaluate(() => window.activateForTest());
  await page.getByText('已入住', { exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.characterIds()), ['custom-pet']);
  const packagedPortrait = 'http://asset.test/C:/characters/custom-pet/assets/icons/custom-pet.webp';
  assert.deepEqual(await page.evaluate(() => window.lineAvatarSources('custom-pet')), [packagedPortrait, packagedPortrait]);
  assert.equal(await page.evaluate(() => window.routingTasks().includes('companion_custom-pet')), true, 'new model routes appear without reopening settings');
  const routing = await page.evaluate(() => window.routingTasks());
  const firstCompanion = routing.findIndex(id => id.startsWith('companion_'));
  assert.ok(firstCompanion > 0 && routing.slice(firstCompanion).every(id => id.startsWith('companion_')),
    '角色陪伴回复路由统一排在任务列表末尾');
  const style = await page.evaluate(() => window.motionPreview());
  assert.match(style.backgroundImage, /characters\/custom-pet\/assets\/chibi\/walk\/custom-pet\/custom-pet-walk-left-sheet\.webp/);
  assert.ok(style.translate && style.scale, 'installed per-frame registration is used');
  assert.deepEqual(await page.evaluate(() => window.nativePreview()), { native: true, sheeted: false },
    'imported clips play from the baked WebP, not from a sheet');
  const lastCharacter = page.getByRole('button', { name: '至少需要保留 1 个角色，无法卸载最后一个角色' });
  assert(await lastCharacter.isDisabled(), 'the last character cannot be uninstalled');
  await page.getByRole('button', { name: '导入角色包 ZIP' }).click();
  await page.getByText('等待空闲更新', { exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.characterIds()), ['custom-pet'], 'staged update keeps the running registry');
  const output = process.env.VIVIAN_SCREENSHOT_DIR;
  if (output) await mkdir(output, { recursive: true });
  const capture = async name => {
    if (output) await page.screenshot({ path: resolve(output, name) });
  };
  await capture('settings.png');
  await page.setViewportSize({ width: 1250, height: 650 }); await capture('resources-light.png');
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; document.body.style.setProperty('background', 'var(--panel-bg)', 'important'); document.body.style.setProperty('color', 'var(--panel-text)'); });
  await page.waitForTimeout(250);
  await capture('resources-dark.png');
  await page.setViewportSize({ width: 390, height: 850 }); assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'narrow settings module does not overflow');
  await capture('resources-narrow.png');
  await page.evaluate(() => window.activateForTest());
  assert.deepEqual(await page.evaluate(() => window.characterIds()), ['custom-pet']);
  await page.getByRole('switch', { name: '自动更新角色包' }).click();
  assert.equal(await page.evaluate(() => window.autoUpdate), true);
  await page.evaluate(() => window.addUpdateTarget());
  await page.getByRole('button', { name: '检查角色包更新' }).click();
  const updateAll = page.getByRole('button', { name: '更新所选（2）' });
  await updateAll.waitFor();
  await page.getByRole('checkbox', { name: '全选' }).uncheck();
  assert.equal(await page.getByRole('button', { name: '更新所选（0）' }).isDisabled(), true);
  await page.getByRole('checkbox', { name: '全选' }).check();
  await updateAll.click();
  assert.deepEqual(await page.evaluate(() => window.requestedUpdates), [
    { id: 'custom-pet', version: '99.0.0' }, { id: 'custom-second', version: '99.0.0' },
  ]);
  await page.getByRole('alert').filter({ hasText: 'Invalid checksum' }).waitFor();
  await page.getByRole('button', { name: '更新所选（1）' }).waitFor();
  await page.evaluate(() => window.autoBatch());
  await page.getByText('已提交 1 个角色包，失败 0 个。', { exact: true }).waitFor();
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'update choices fit a narrow settings window');
  const uninstall = page.getByRole('button', { name: '卸载 CustomSecond', exact: true });
  const dialog = page.getByRole('alertdialog');
  const purge = dialog.getByRole('checkbox', { name: '同时删除该角色的聊天记录与记忆数据' });
  const confirm = dialog.getByRole('button', { name: '确认卸载' });
  await uninstall.click();
  assert.equal(await purge.isChecked(), false);
  await purge.check();
  await dialog.getByRole('button', { name: '取消' }).click();
  assert.deepEqual(await page.evaluate(() => window.removals), []);

  // Cancelling an earlier purge must never change the next dialog's default.
  await uninstall.click();
  assert.equal(await purge.isChecked(), false);
  await page.evaluate(() => { window.busyCharacter = true; });
  await confirm.click();
  await page.getByRole('alert').filter({ hasText: '角色正在对话' }).waitFor();
  await page.evaluate(() => { window.busyCharacter = false; });
  await uninstall.click();
  await confirm.click();
  await page.getByRole('status').filter({ hasText: '已保留聊天与记忆数据' }).waitFor();
  assert(await lastCharacter.isDisabled());
  const retry = page.getByRole('button', { name: '重试清理' });
  assert.equal(await retry.count(), 0);

  await page.evaluate(() => window.addUpdateTarget());
  await uninstall.click();
  await purge.check();
  await confirm.click();
  await page.getByRole('alert').filter({ hasText: '记忆历史文件占用' }).waitFor();
  await page.getByRole('alert').filter({ hasText: '模型路由更新失败' }).waitFor();
  const deleted = page.getByRole('status').filter({ hasText: '并删除其聊天与记忆数据' });
  assert.equal(await deleted.count(), 0, 'pending removal must not claim data was deleted');
  assert(await lastCharacter.isDisabled());
  assert.deepEqual(await page.evaluate(() => window.removals), [
    { id: 'custom-second', keepData: true },
    { id: 'custom-second', keepData: true },
    { id: 'custom-second', keepData: false },
  ]);
  await retry.click();
  await page.getByRole('alert').filter({ hasText: '会话文件仍在占用' }).waitFor();
  assert.equal(await deleted.count(), 0, 'retry failure must not claim success');
  await retry.click();
  await deleted.waitFor();
  assert.equal(await retry.count(), 0);
  assert.deepEqual(await page.evaluate(() => window.cleanupRequests), [
    { id: 'custom-second', ticket: 'purge-1' },
    { id: 'custom-second', ticket: 'purge-1' },
  ]);
  assert.deepEqual(errors, []);
  console.log('Character package import, activation, updates, uninstall, retained data and partial cleanup retries verified.');
} finally { await browser.close(); }
