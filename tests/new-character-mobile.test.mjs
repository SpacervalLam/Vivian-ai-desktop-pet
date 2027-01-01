import { characterAssetPath } from './helpers/character-assets.mjs';
// @test-environment live-desktop
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {chromium} from 'playwright-core';
const root='src-tauri/src/remote/frontend/';
const html=await readFile(root+'index.html','utf8');
// Match the server's installed-package selection, including native-only idle assets.
const characters = await Promise.all(['vivian','nana','deepseek','claude','chatgpt'].map(async id => {
 const {name, files} = JSON.parse(await readFile(`character-packs/${id}/character.json`, 'utf8'));
 const idle = ['animated','sheet'].map(kind => `chibi/${id}-idle-${kind}.webp`)
  .find(path => Object.hasOwn(files, 'assets/'+path));
 assert(idle, `${id}: missing declared idle artwork`);
 return {id,name,online:true,skin:{idle_asset:'/remote/model/'+idle}};
}));
const browser=await chromium.launch({channel:'chrome',headless:true});
try {
 const page=await browser.newPage({viewport:{width:430,height:900},isMobile:true,hasTouch:true}),requests=[],errors=[];
 page.setDefaultTimeout(5000);
 const loadedSprites = new Set();
 page.on('pageerror',e=>errors.push(e.message));
 await page.route('http://companion.test/**',async route=>{
  const u=new URL(route.request().url()),path=u.pathname;
  if(path==='/')return route.fulfill({contentType:'text/html',body:html});
  if(path==='/api/characters')return route.fulfill({json:{active_id:'claude',characters}});
  if(path==='/api/chat'){const body=route.request().postDataJSON();requests.push(body);return route.fulfill({json:{replies:[{character_id:'claude',reply:'A voluntary reply',expression:'happy'},{character_id:'deepseek',reply:'',expression:'neutral'}]}});}
  if(path.startsWith('/api/'))return route.fulfill({json:{messages:[],history:[],toasts:[],confirmations:[],characters:[],tasks:[],entries:[]}});
  if(path.startsWith('/remote/model/chibi/'))loadedSprites.add(path);
  if(path.startsWith('/remote/model/icons/test-'))return route.fulfill({status:404,body:''});
  if(path.startsWith('/remote/model/'))return route.fulfill({body:await readFile(characterAssetPath('public/'+path.slice('/remote/model/'.length))),contentType:'image/webp'});
  try{return await route.fulfill({body:await readFile(root+path.slice(1)),contentType:path.endsWith('.js')?'text/javascript':'text/css'});}catch{return route.fulfill({body:'',contentType:path.endsWith('.js')?'text/javascript':'text/css'});}
 });
 await page.goto('http://companion.test/');await page.waitForFunction(()=>typeof availablePetIds!=='undefined' && availablePetIds.length===5);
 for (const width of [320, 360, 390, 430]) {
  await page.setViewportSize({width, height: 720});
  const layout = await page.evaluate(() => {
   const header = document.getElementById('stageSelect');
   return {
    figures: document.querySelectorAll('.pet-figure').length,
    selected: document.getElementById('petFigure').dataset.characterId,
    fits: header.getBoundingClientRect().right <= document.getElementById('stagePrivate').getBoundingClientRect().left,
    overlap: document.getElementById('directPanel').getBoundingClientRect().bottom > document.getElementById('bottomNav').getBoundingClientRect().top
   };
  });
  assert.deepEqual(layout, {figures:1, selected:'claude', fits:true, overlap:false}, 'layout at '+width);
 }
 const grip = page.locator('.panel-grip');
 const before = await page.locator('#directPanel').boundingBox();
 await grip.click();
 assert.ok((await page.locator('#directPanel').boundingBox()).height > before.height);
 const handle = await grip.boundingBox();
 await page.mouse.move(handle.x+100,handle.y+12);
 await page.mouse.down();
 await page.mouse.move(handle.x+100,handle.y+102,{steps:6});
 await page.mouse.up();
 assert.ok((await grip.boundingBox()).y > handle.y+70);
 assert.equal(loadedSprites.size,1,'only the active idle animation is loaded');
 assert.match([...loadedSprites][0], /claude-idle/);
 for(const id of ['deepseek','claude','chatgpt']){
  await page.locator('#stageSelect').tap();
  await page.locator('[data-character="'+id+'"]').tap();
  assert.equal(await page.locator('#petFigure').getAttribute('data-character-id'),id);
  assert.equal(await page.locator('.pet-sprite').count(),1);
  await page.locator('#directInput').fill('hello');await page.locator('#directSendBtn').click();await page.waitForFunction(()=>!directLoading);
  assert.equal(requests.at(-1).channel,'broadcast');assert.equal(requests.at(-1).character_id,undefined);
  assert.equal(await page.locator('#petBubble').textContent(),id==='claude'?'A voluntary reply':'');
  assert.equal(await page.locator('#directMessages .direct-row.ai').count(),1);
 }
 await page.locator('#stagePrivate').tap();
 assert.equal(await page.locator('#wxChatTitle').textContent(),'ChatGPT');
 await page.locator("#wxChatWrap .back-btn").tap();
 await page.locator('[data-tab="home"]').tap();

 // Large libraries, including duplicate names, should not create one sprite per character.
 characters.push(...Array.from({length:1000},(_,i)=>({id:'test-'+i,name:'同名角色',skin:characters[0].skin})));
 await page.evaluate(()=>loadCharacters());
 assert.equal(await page.locator('#mindOwners button, #diaryOwners button, #noteOwners button, #workCharacter option').count(),0);
 const choose=page.locator('#stageSelect');
 await choose.tap();
 assert.equal(await page.locator('#pickerResults button').count(),24);
 await page.locator('#pickerNext').tap();
 assert.equal(await page.locator('#pickerCount').innerText(),'2 / 42');
 await page.locator('#pickerSearch').fill('同名');
 assert.equal(await page.locator('#pickerCount').innerText(),'1 / 42');
 await page.locator('#pickerSearch').fill('不存在的角色');
 assert.equal(await page.locator('#pickerResults button').count(),0);
 await page.locator('#pickerSearch').fill('TEST-999');
 assert.equal(await page.locator('#pickerResults small').innerText(),'test-999');
 await page.locator('[data-character="test-999"]').tap();
 assert.equal(await page.locator('#petFigure').getAttribute('data-character-id'),'test-999');
 assert.equal(await page.locator('.pet-figure').count(),1);
 await choose.tap();
 assert.equal(await page.locator('#pickerCount').innerText(),'42 / 42');
 await page.keyboard.press('Escape');
 await page.locator('#characterPicker').waitFor({state:'hidden'});
 assert.equal(await page.locator('#petFigure').getAttribute('data-character-id'),'test-999');
 characters.splice(1);
 await page.evaluate(()=>loadCharacters());
 assert.equal(await page.locator('#petFigure').getAttribute('data-character-id'),'vivian');
 assert.ok(await choose.isDisabled());
 characters.length=0;
 await page.evaluate(()=>loadCharacters());
 assert.ok(await page.locator('#petFigure').isHidden());
 assert.ok(await page.locator('#directSendBtn').isDisabled());
 assert.deepEqual(errors,[]);console.log('Mobile stage: single sprite, public speech, private shortcut and 1,005 searchable characters passed.');
}finally{await browser.close();}
