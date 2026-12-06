import assert from 'node:assert/strict';
import {build} from 'esbuild';
const effects=[],timers=new Map(),dom=new Map(),calls=[],coordinator={physicsEnabled:true};let timerId=0,gate=null,busy=false;
let position={x:0,y:100},caret=null,composition=false,beforeSlideWrite;
const oldWindow=globalThis.window;
const oldDocument=globalThis.document;
globalThis.window={setTimeout:(fn,ms)=>{const id=++timerId;timers.set(id,{fn,ms});return id;},clearTimeout:id=>timers.delete(id),addEventListener:(name,fn)=>dom.set(name,fn),removeEventListener:name=>dom.delete(name)};
globalThis.__handoff={effects,coordinator,waitForWrite:()=>beforeSlideWrite,async invoke(name,args){
 calls.push({name,args});
 if(name==='set_window_position')position=args;
 if(name==='get_text_avoidance_area')return caret&&{
  area:caret,composition,workArea:{left:-1920,top:0,width:3840,height:1080},pet:{left:position.x,top:position.y,width:100,height:100},
 };
 if(name==='find_safe_position'){
  if(gate)await gate;
  if(busy)return{busy:true,unchanged:true,region:{x:900,y:500,width:100,height:100}};
  return{unchanged:false,region:{x:position.x+400,y:200,width:100,height:100}};
 }
},win:{isVisible:async()=>true,outerPosition:async()=>position,outerSize:async()=>({width:100,height:100}),onFocusChanged:async()=>()=>{}}};
const flush=async()=>{for(let i=0;i<8;i++)await new Promise(resolve=>setImmediate(resolve));};
const pollCaret=async()=>{
 const entry=[...timers].findLast(([,timer])=>timer.ms===400||timer.ms===1600);
 assert.ok(entry,'one caret timer should be registered');
 const [id,{fn}]=entry;
 timers.delete(id);
 await fn();
};
try{
 const bundle=await build({entryPoints:['src/hooks/useSmartPositioning.ts'],bundle:true,write:false,platform:'node',format:'esm',plugins:[{name:'handoff-fixture',setup(b){
  b.onResolve({filter:/^react$|^@tauri-apps\/api\/|\/positioningCoordinator$|\/characterContext$|\/slideTrack$/},({path})=>({path,namespace:'fixture'}));
  b.onLoad({filter:/.*/,namespace:'fixture'},({path})=>({contents:path==='react'?`export const useEffect=fn=>globalThis.__handoff.effects.push(fn),useRef=value=>({current:value});`:path.endsWith('positioningCoordinator')?`export const positioningCoordinator=globalThis.__handoff.coordinator;`:path.endsWith('characterContext')?`export const getCharacterId=()=> 'vivian';`:path.endsWith('slideTrack')?`export const runSlide=async o=>{await globalThis.__handoff.waitForWrite();if(o.shouldAbort())return false;await o.apply(o.toX,o.toY);return true;};`:path.endsWith('/window')?`export const getCurrentWindow=()=>globalThis.__handoff.win;`:`export const convertFileSrc=p=>p;export const invoke=(...a)=>globalThis.__handoff.invoke(...a);`}));
 }}]});
 const {useSmartPositioning}=await import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`);
 useSmartPositioning({current:{walkWhileMoving:(_direction,_frameDelayMs,move,shouldAbort)=>move(shouldAbort),startVerticalMove:async()=>()=>{}}},true,true);const cleanups=effects.map(fn=>fn());await flush();
 coordinator.triggerSmartCheck();await flush();assert.equal(calls.length,0,'physics blocks even a forced smart check');
 coordinator.physicsEnabled=false;let resume;gate=new Promise(resolve=>resume=resolve);coordinator.triggerSmartCheck();coordinator.triggerSmartCheck();await flush();
 assert.deepEqual(calls.map(c=>c.name),['get_text_avoidance_area','find_safe_position'],'overlapping visibility checks cannot start competing moves');
 coordinator.physicsEnabled=true;resume();await flush();assert.equal(calls.filter(c=>c.name==='set_window_position').length,0,'switching while analysis awaits prevents a stale move');
 coordinator.physicsEnabled=false;gate=null;coordinator.triggerSmartCheck();await flush();assert.equal(calls.filter(c=>c.name==='set_window_position').length,1,'smart positioning resumes after physics is disabled');
 busy=true;coordinator.triggerSmartCheck();await flush();assert.equal(calls.filter(c=>c.name==='set_window_position').length,1,'capture contention must not move the pet or count a stale region');
 busy=false;coordinator.triggerSmartCheck();await flush();assert.equal(calls.filter(c=>c.name==='set_window_position').length,2,'a busy capture must not disable future avoidance');
 coordinator.peerConversationInProgress=true;
 const heldCalls=calls.length;coordinator.triggerSmartCheck();await flush();assert.equal(calls.length,heldCalls,'a peer exchange holds through forced avoidance checks');
 coordinator.peerConversationInProgress=false;coordinator.triggerSmartCheck();await flush();assert.equal(calls.filter(c=>c.name==='set_window_position').length,3,'avoidance returns after the exchange');

 calls.length=0;
 coordinator.physicsEnabled=true;
 await pollCaret();
 assert.equal(calls.length,0,'suspended caret checks perform no IPC');
 coordinator.physicsEnabled=false;
 const scheduledTimers=timers.size;
 for (let i=0;i<25;i++) await pollCaret();
 assert.equal(calls.length,25,'each idle tick issues exactly one request');
 assert(calls.every(c=>c.name==='get_text_avoidance_area'),'idle ticks only request geometry');
 assert.equal(timers.size,scheduledTimers,'idle ticks do not accumulate timers');

 calls.length=0;position={x:-1200,y:400};
 caret={left:-1150,top:450,width:2,height:20};
 globalThis.document={hidden:true};
 await pollCaret();
 assert.deepEqual(calls.map(c=>c.name),['get_text_avoidance_area','set_window_position'],
  'a visible desktop pet honors a native caret even when the WebView reports document.hidden');
 assert.deepEqual(position,{x:-1200,y:298},'the nearest destination leaves a gap from the protected text area');

 caret={left:171,top:257,width:1146,height:65};
 composition=true;
 for (const x of [263,467,676]) {
  calls.length=0;
  position={x,y:100};
  await pollCaret();
  assert.deepEqual(calls.map(c=>c.name),['get_text_avoidance_area','set_window_position'],
   'a wide candidate bar alone protects the composition line above it');
  assert.deepEqual(position,{x,y:61},'pets clear the same input line without converging horizontally');
 }
 composition=false;

 calls.length=0;position={x:400,y:200};
 caret={left:850,top:240,width:2,height:20};
 coordinator.triggerSmartCheck();await flush();
 const capture=calls.find(c=>c.name==='find_safe_position');
 assert.ok(capture.args.avoidArea,'screenshot search rejects candidates in the protected area');
 assert.ok(!calls.some(c=>c.name==='set_window_position'),'the client also vetoes a screenshot destination over the caret');

 calls.length=0;caret=null;
 beforeSlideWrite=new Promise(resolve=>{resume=resolve;});
 coordinator.triggerSmartCheck();await flush();
 assert.equal(calls.filter(c=>c.name==='get_text_avoidance_area').length,2,'the screenshot path checks the caret before and after capture');
 caret={left:450,top:240,width:2,height:20};
 await pollCaret();
 assert.ok(!calls.some(c=>c.name==='set_window_position'),'preemption waits for the previous movement to release the window');
 beforeSlideWrite=null;resume();await flush();
 assert.equal(calls.filter(c=>c.name==='set_window_position').length,1,'a caret move takes over the pending screenshot move exactly once');
 assert.notDeepEqual(position,{x:800,y:200},'the stale screenshot destination never lands');

 cleanups.forEach(fn=>fn?.());assert.equal(timers.size,0);assert.equal(dom.size,0);assert.equal(coordinator.triggerSmartCheck,null);
 console.log('Movement handoff: screenshot fallback, priority caret preemption, idle polling and cleanup passed');
}finally{globalThis.window=oldWindow;globalThis.document=oldDocument;delete globalThis.__handoff;}
