import assert from 'node:assert/strict';
import { build } from 'esbuild';
const result = await build({entryPoints:['src/chibi/desktopPhysics.ts'],bundle:true,write:false,platform:'node',format:'esm'});
const {DesktopPhysics:Physics,petFootprint,petBody,ceilingDizzyMs} = await import(`data:text/javascript;base64,${Buffer.from(result.outputFiles[0].text).toString('base64')}`);
const floor={id:'floor',x:0,y:0,width:1000,height:600};
const roof={id:'roof',x:100,y:250,width:300,height:250};
const create=(body={id:'pet',x:160,y:0,width:40,height:60},windows=[],scale=1)=>{
 const pet=new Physics(body,scale);pet.updateWorld({windows,floors:[floor]},.1);return pet;
};
const advance=(pet,seconds=4)=>{let impacts=[];for(let i=0;i<seconds/.016;i++){const step=pet.step(.016);if(step.impact>180*pet.scale)impacts.push(step.impact);}return impacts;};
let pet=create();assert.ok(advance(pet).length>0,'gravity lands with elastic impact');assert.equal(pet.support,'floor');assert.equal(pet.body.y,540);
pet=create(undefined,[roof]);advance(pet);assert.equal(pet.support,'roof');assert.equal(pet.body.y,190);
pet.updateWorld({windows:[{...roof,x:130,y:280}],floors:[floor]},.1);assert.equal(pet.body.x,190);assert.equal(pet.body.y,220,'moving platforms carry the supported body');
pet.updateWorld({windows:[],floors:[floor]},.1);advance(pet);assert.equal(pet.support,'floor','closed/minimized platform releases support');
pet=create({id:'pet',x:160,y:300,width:40,height:60},[roof]);pet.release(0,0);assert.equal(pet.enclosure,'roof');advance(pet);assert.equal(pet.body.y,436);assert.equal(pet.support,'roof');
pet.updateWorld({windows:[{...roof,x:260}],floors:[floor]},.1);pet.step(.016);assert.ok(pet.body.x>=264);assert.ok(pet.vx>0,'moving enclosure wall transfers momentum');
for(let i=0;i<100;i++){pet.step(.016);assert.ok(pet.body.x>=264&&pet.body.x+40<=556);assert.ok(pet.body.y>=254&&pet.body.y+60<=496);}
pet.updateWorld({windows:[{...roof,width:20,height:20}],floors:[floor]},.1);assert.equal(pet.enclosure,null,'a too-small resized box releases the pet');
pet=create({id:'pet',x:150,y:220,width:40,height:60},[{id:'side',x:0,y:200,width:100,height:200}]);pet.updateWorld({windows:[{id:'side',x:200,y:200,width:100,height:200}],floors:[floor]},.1);assert.ok(pet.vx>0&&pet.vy<0,'right edge sweep knocks the pet airborne');
pet=create({id:'pet',x:320,y:220,width:40,height:60},[{id:'side',x:400,y:200,width:100,height:200}]);pet.updateWorld({windows:[{id:'side',x:250,y:200,width:100,height:200}],floors:[floor]},.1);assert.ok(pet.vx<0&&pet.vy<0,'left edge sweep knocks left');
pet=create({id:'pet',x:130,y:220,width:40,height:60},[{id:'side',x:50,y:200,width:50,height:200}]);pet.updateWorld({windows:[{id:'side',x:50,y:200,width:200,height:200}],floors:[floor]},.1);assert.ok(pet.vx>0,'resizing the right wall also collides');
pet=create({id:'pet',x:150,y:140,width:40,height:60},[{id:'side',x:0,y:200,width:100,height:200}]);pet.updateWorld({windows:[{id:'side',x:200,y:200,width:100,height:200}],floors:[floor]},.1);assert.equal(pet.vx,0,'standing on top cannot become a side hit');
pet=create({id:'pet',x:160,y:350,width:40,height:60});pet.release(0,-500);pet.step(.05);assert.ok(pet.body.y<350,'upward throw rises');advance(pet);assert.equal(pet.support,'floor');
pet=create({id:'pet',x:160,y:350,width:40,height:60});pet.release(500,-500);for(let i=0;i<10;i++)pet.step(.016);assert.ok(pet.body.x>160&&pet.body.y<350,'diagonal throw has both components');
pet=create({id:'pet',x:160,y:350,width:40,height:60});pet.release(500,0);pet.step(.05);assert.ok(pet.body.x>160&&pet.body.y>350,'horizontal throw still falls under gravity');
pet=create();pet.step(10);assert.ok(pet.body.y<10,'sleep/resume does not integrate a huge stale frame');
const front={id:'front',x:80,y:180,width:360,height:400};pet=create(undefined,[front,roof]);advance(pet);assert.equal(pet.support,'front','a covered roof is not a landing surface');
pet=create({id:'pet',x:160,y:130,width:40,height:60},[{...roof,y:240},{...roof,id:'upper',y:210}]);pet.release(0,1000);pet.step(.05);assert.equal(pet.body.y,150,'when a frame crosses two exposed roofs, land on the first crossed roof');
for(const scale of [1,1.25,1.5,2]){
 const scaled=r=>({...r,x:r.x*scale,y:r.y*scale,width:r.width*scale,height:r.height*scale});
 pet=new Physics(scaled({id:'pet',x:-800,y:0,width:40,height:60}),scale);pet.updateWorld({windows:[scaled({...roof,x:-900})],floors:[scaled({...floor,x:-1000})]},.1);advance(pet);assert.equal(pet.support,'roof');assert.ok(Math.abs(pet.body.y/scale-190)<1e-6);
}
for(const [width,height] of [[300,300],[400,300],[200,400]]){const f=petFootprint(width,height);assert.ok(f.left>=0&&f.top>=0&&f.left+f.width<=width&&f.top+f.height<=height);}
pet=create({id:'pet',x:200,y:10,width:40,height:60});pet.release(0,-900);
let hit=pet.step(.016);assert.ok(hit.ceilingImpact>600);assert.ok(pet.vy>0,'top collision still bounces');assert.ok(ceilingDizzyMs(hit.ceilingImpact,1)>=1400);
pet=create({id:'pet',x:200,y:1,width:40,height:60});pet.release(0,-100);hit=pet.step(.016);
assert.ok(hit.ceilingImpact>0);assert.equal(ceilingDizzyMs(hit.ceilingImpact,1),null,'gentle top collision is not dizzy');
for(const [body,vx,vy] of [[{x:1,y:200},-1500,0],[{x:950,y:200},1500,0],[{x:200,y:530},0,1500],[{x:200,y:-10},0,-1500]]){
 pet=create({id:'pet',...body,width:40,height:60});pet.release(vx,vy);hit=pet.step(.016);
 assert.equal(hit.ceilingImpact,0,'side/bottom collision or out-of-bounds correction cannot trigger dizzy');
}
pet=create({id:'pet',x:200,y:260,width:40,height:60},[roof]);pet.release(0,-900);hit=pet.step(.016);
assert.ok(hit.ceilingImpact>600,'an upward collision with an enclosing window ceiling also counts');
for(const scale of [1,1.25,1.5,2]){
 assert.equal(ceilingDizzyMs(599*scale,scale),null);assert.equal(ceilingDizzyMs(600*scale,scale),1400);
 assert.equal(ceilingDizzyMs(1600*scale,scale),2400);
}
for(const bad of [NaN,Infinity,-1])assert.equal(ceilingDizzyMs(bad,1),null);
assert.equal(ceilingDizzyMs(1000,0),null);
// A body fits on these roofs, but its window extends above the screen on the upper one.
for(const scale of [1,1.25,1.5,2]) {
 const scaled=r=>({...r,x:r.x*scale,y:r.y*scale,width:r.width*scale,height:r.height*scale});
 const area=scaled({id:'screen',x:-1000,y:-300,width:1000,height:900});
 const high=scaled({id:'too-high',x:-900,y:-220,width:300,height:30});
 const lower=scaled({id:'lower',x:-900,y:-120,width:300,height:100});
 pet=new Physics(scaled({id:'pet',x:-850,y:-270,width:40,height:60}),scale,30*scale);
 pet.updateWorld({windows:[high,lower],floors:[area]},.1);advance(pet);
 assert.equal(pet.support,'lower','skip the roof that would hide the top of the pet window');
 assert.ok(pet.body.y-pet.windowTopOffset>=area.y,'full window remains on-screen');
 pet.updateWorld({windows:[high,{...lower,y:area.y+70*scale}],floors:[area]},.1);advance(pet);
 assert.equal(pet.support,'screen','a supported window moved too high releases the pet to the next safe floor');
}
pet=new Physics({id:'pet',x:160,y:30,width:40,height:60},1,30);
pet.updateWorld({windows:[{id:'exact',x:100,y:90,width:300,height:100}],floors:[floor]},.1);advance(pet);
assert.equal(pet.support,'exact');assert.equal(pet.body.y-pet.windowTopOffset,0,'exactly flush with the screen top remains a valid roof');
for(const scale of [1,1.25,1.5,2]) {
 const area={id:'screen',x:-1000*scale,y:-300*scale,width:1000*scale,height:900*scale};
 pet=new Physics({id:'pet',x:-850*scale,y:-200*scale,width:40*scale,height:60*scale},scale,30*scale);
 const lowRoof={id:'low-roof',x:-900*scale,y:590*scale,width:300*scale,height:100*scale};
 pet.updateWorld({windows:[lowRoof],floors:[area]},.1);advance(pet);
 assert.equal(pet.support,'low-roof','a roof just above the screen bottom can support the feet');
 assert.equal(pet.body.y+pet.body.height,590*scale);
 pet.updateWorld({windows:[{...lowRoof,id:'offscreen-roof',y:610*scale}],floors:[area]},.1);advance(pet);
 assert.equal(pet.support,'screen');assert.equal(pet.body.y+pet.body.height,600*scale);
 assert.equal(pet.lane.groundY,600*scale,'walking uses the same screen-bottom landing baseline');
}
pet=new Physics({id:'pet',x:160,y:300,width:40,height:60},1,30);
pet.updateWorld({windows:[{id:'container',x:100,y:250,width:300,height:500}],floors:[floor]},.1);pet.release(0,0);advance(pet);
assert.equal(pet.enclosure,'container');
assert.equal(pet.body.y+pet.body.height,600,'the screen bottom limits the feet inside an off-screen container');
assert.equal(pet.lane.groundY,600);
const partial={id:'partial-cover',x:195,y:220,width:100,height:180};
pet=create({id:'pet',x:160,y:0,width:40,height:60},[partial,roof]);advance(pet);
assert.equal(pet.support,'floor','an uncovered center point cannot support feet that overlap a hidden edge');
pet=create({id:'pet',x:120,y:0,width:40,height:60},[partial,roof]);advance(pet);
assert.equal(pet.support,'roof');assert.equal(pet.lane.minX,100);assert.equal(pet.lane.maxX,155,'walking stops before the occluded segment');
const supportedX=pet.body.x;
pet.updateWorld({windows:[roof,partial],floors:[floor]},.1);
assert.equal(pet.body.x,supportedX);assert.equal(pet.lane.maxX,360,'a window behind the support does not occlude its edge');
const cover={id:'cover',x:100,y:220,width:300,height:180};
const lowerEdge={id:'lower-edge',x:100,y:520,width:300,height:70};
pet.updateWorld({windows:[cover,roof,lowerEdge],floors:[floor]},.1);
assert.equal(pet.support,null,'covering a stationary platform releases its support immediately');assert.equal(pet.lane,null);
advance(pet);assert.equal(pet.support,'lower-edge','fall through the hidden roof to the next visible edge');
pet=create({id:'pet',x:120,y:0,width:40,height:60},[roof]);advance(pet);
assert.equal(pet.hasVisibleSupport({windows:[cover,roof],floors:[floor]}),false,'walking detects Z-order occlusion even when the platform geometry is unchanged');
pet=create({id:'pet',x:160,y:0,width:40,height:60},[{...cover,landable:false},roof]);advance(pet);
assert.equal(pet.support,'floor','borderless foreground windows obscure roofs without creating landing platforms');
// The native contact solver uses the visible footprint, excluding transparent window margins.
const windowRect={id:'pet-nana',x:100,y:200,width:213.2,height:246.8,landable:false,pet:'nana'};
const body=petBody(windowRect);
assert.ok(body.x>100&&body.y>200&&body.width<213.2&&body.height<246.8&&body.pet==='nana');

// The transport carries both the full incoming speed and the terrain-clamped pose.
pet=create({id:'pet',x:120,y:530,width:40,height:60});
pet.release(0,1000);
pet.step(.016);
const frame=pet.contactFrame([120,530],.016);
assert.equal(frame.position[1],540);
assert.ok(frame.velocity[1]<0&&frame.incomingVelocity[1]>1000);
pet.applyContact({position:[120,480],velocity:[0,0],impact:0,horizontal:false,supportedByPeer:true});
assert.equal(pet.airborne,false,'light contact on a peer settles without creating a walking lane');
assert.equal(pet.lane,null);
pet.step(.016);
assert.equal(pet.airborne,true,'the pet falls when the peer no longer provides support');

pet=create({id:'pet',x:120,y:0,width:40,height:60},[roof]);
advance(pet);
pet.applyContact({position:[70,190],velocity:[-180,0],impact:300,horizontal:true,supportedByPeer:false});
assert.equal(pet.support,null,'a sideways push beyond the roof releases its support');
assert.equal(pet.airborne,true);

const jumpRoof={id:'jump-roof',x:240,y:520,width:170,height:80};
const standing={id:'jumper',x:150,y:540,width:40,height:60};
for(const frameTimes of [[.016],[.05],[.009,.041,.024]]){
 pet=create(standing,[jumpRoof]);pet.step(.016);
 const jump=pet.planJump(180,[]);
 assert.equal(jump.roofId,jumpRoof.id);
 pet.startJump(jump);
 let highest=pet.body.y;
 for(let i=0;pet.jumping&&i<150;i++){
  pet.step(frameTimes[i%frameTimes.length]);highest=Math.min(highest,pet.body.y);
 }
 assert.ok(highest+pet.body.height<jumpRoof.y,'the arc clears the window edge');
 assert.equal(pet.support,jumpRoof.id,'the descending foot lands on the roof');
 assert.ok(Math.abs(pet.body.x-jump.targetX)<.01,'landing stays within the planned standing span');
 assert.equal(pet.vy,0,'a planned landing settles without a rebound');
 assert.equal(pet.airborne,false);
}
for(const invalid of [
 [{...jumpRoof,y:485}], [{...jumpRoof,y:585}], [{...jumpRoof,x:600}],
 [{...jumpRoof,width:45}], [{...jumpRoof,landable:false}],
 [{...jumpRoof,id:'cover',y:500,landable:false},jumpRoof],
]){
 pet=create(standing,invalid);pet.step(.016);
 assert.equal(pet.planJump(180,[]),null,'unreachable, hidden, or narrow edges are skipped');
}
pet=create(standing,[jumpRoof]);pet.step(.016);
assert.equal(pet.planJump(180,[{id:'peer',x:235,y:460,width:190,height:60}]),null,'an occupied landing is skipped');
assert.equal(pet.planJump(130,[]),null,'rise is relative to the full window height');
const missing=pet.planJump(180,[]);pet.startJump(missing);pet.step(.05);
pet.updateWorld({windows:[],floors:[floor]},.1);advance(pet);
assert.equal(pet.support,'floor','a roof disappearing in flight leads to a normal fall');

const upperRoof={id:'next-roof',x:300,y:430,width:160,height:170};
pet=create({id:'jumper',x:260,y:460,width:40,height:60},[upperRoof,jumpRoof]);pet.step(.016);
assert.equal(pet.support,jumpRoof.id);
assert.equal(pet.planJump(180,[]).roofId,upperRoof.id,'roaming can jump from one platform to a higher one');

// Same-surface horizontal hop on the floor: arcs cleanly and settles without bounce.
for(const frameTimes of [[.016],[.05],[.011,.037,.021]]){
 pet=create(standing,[]);pet.step(.016);
 const hop=pet.planHop(180,[],{direction:'right',heightRatio:.18,distanceRatio:.7});
 assert.ok(hop,'floor hop plans even with no windows nearby');
 assert.equal(hop.roofId,'floor');
 assert.ok(hop.targetX>standing.x+60,'horizontal hop travels forward along the floor');
 pet.startJump(hop);
 let highest=pet.body.y;
 for(let i=0;pet.jumping&&i<150;i++){
  pet.step(frameTimes[i%frameTimes.length]);highest=Math.min(highest,pet.body.y);
 }
 assert.ok(highest<standing.y-20,'hop lifts clearly off the floor');
 assert.equal(pet.support,'floor','hop lands back on the floor');
 assert.ok(Math.abs(pet.body.x-hop.targetX)<.01,'hop lands at the planned x');
 assert.equal(pet.vy,0,'planned floor hop settles without rebounding');
 assert.equal(pet.airborne,false);
}

// In-place hop: lands right where it took off with zero horizontal velocity.
pet=create(standing,[]);pet.step(.016);
const verticalHop=pet.planHop(180,[],{inPlace:true,heightRatio:.2});
assert.ok(verticalHop);
assert.equal(verticalHop.vx,0);
assert.equal(verticalHop.targetX,standing.x);
pet.startJump(verticalHop);
let apex=pet.body.y;
for(let i=0;pet.jumping&&i<150;i++){pet.step(.016);apex=Math.min(apex,pet.body.y);}
assert.ok(apex<standing.y-25);
assert.equal(pet.body.x,standing.x);
assert.equal(pet.support,'floor');
assert.equal(pet.vy,0);

// Tight ceiling headroom cancels hopping instead of bonking the top edge.
pet=create({id:'jumper',x:150,y:10,width:40,height:60},[]);pet.step(.016);
pet.support='floor';
assert.equal(pet.planHop(180,[]),null,'insufficient headroom cancels hop');

// Peer blocking both sides degrades a horizontal hop to an in-place hop, and re-validation rejects moved peers.
pet=create(standing,[]);pet.step(.016);
const peerRight={id:'peer-r',x:210,y:540,width:60,height:60};
const peerLeft={id:'peer-l',x:70,y:540,width:60,height:60};
const boxedHop=pet.planHop(180,[peerLeft,peerRight],{direction:'right'});
assert.ok(boxedHop,'boxed in between peers still allows an in-place hop');
assert.equal(boxedHop.targetX,standing.x);
assert.equal(pet.planHop(180,[peerRight],{targetX:220}),null,'re-validation rejects a hop landing onto a peer');

// Low window intercepting the right arc tries the clear left side, and falls back to in-place if both sides are blocked.
const lowLedge={id:'low-ledge',x:200,y:585,width:140,height:15};
pet=create(standing,[lowLedge]);pet.step(.016);
const avoidRightHop=pet.planHop(180,[],{direction:'right',heightRatio:.2,distanceRatio:.7});
assert.ok(avoidRightHop);
assert.ok(avoidRightHop.targetX<standing.x,'low roof on the right flips to the unobstructed left side');
const lowLeft={id:'low-left',x:0,y:585,width:140,height:15};
pet=create(standing,[lowLeft,lowLedge]);pet.step(.016);
const clearHop=pet.planHop(180,[],{direction:'right',heightRatio:.2,distanceRatio:.7});
assert.ok(clearHop);
assert.equal(clearHop.targetX,standing.x,'low roofs on both sides fall back to an in-place hop');

// Same-surface hop inside an enclosing window stays inside bounds and settles cleanly without bounce.
const container={id:'box',x:100,y:250,width:380,height:260};
pet=create({id:'jumper',x:160,y:446,width:40,height:60},[container]);pet.release(0,0);advance(pet);
assert.equal(pet.enclosure,'box');
const boxHop=pet.planHop(180,[],{direction:'right',heightRatio:.18,distanceRatio:.7});
assert.ok(boxHop);
assert.equal(boxHop.roofId,'box');
pet.startJump(boxHop);
for(let i=0;pet.jumping&&i<150;i++)pet.step(.016);
assert.equal(pet.support,'box');
assert.equal(pet.vy,0,'enclosure hop settles without bouncing');

// Scale invariance on DPI 1.5x.
{
 const scale=1.5;
 const sFloor={id:'floor',x:0,y:0,width:1000*scale,height:600*scale};
 pet=new Physics({id:'jumper',x:150*scale,y:540*scale,width:40*scale,height:60*scale},scale);
 pet.updateWorld({windows:[],floors:[sFloor]},.1);pet.step(.016);
 const sHop=pet.planHop(180*scale,[],{direction:'right',heightRatio:.18,distanceRatio:.7});
 assert.ok(sHop);
 assert.ok(Math.abs(sHop.targetX/scale-276)<1,'hop distance scales cleanly with DPI');
}

console.log('Desktop physics: floor/roof landings, platform motion/removal, container shake/shrink, both moving sides/resize, throw directions, occlusion, resume bounds, native contact frame and support hand-off, negative monitors and DPI passed');
