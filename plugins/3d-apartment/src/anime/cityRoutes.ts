import * as THREE from 'three';
import type { Collider } from './collider';

export type CityRoute={name:string;points:[number,number][];width:number;walk?:boolean};
/** Anchors retain the apartment entrances and level crossing; local streets end in T-junctions. */
export const CITY_ROUTES:CityRoute[]=[
  {name:'station-high-street',points:[[-80,10.1],[-46,10.1],[0,10.1],[43,10.1],[80,10.1]],width:5},
  {name:'apartment-north-street',points:[[-80,-19],[-46,-19],[0,-19],[43,-19],[80,-19]],width:6},
  {name:'west-neighbourhood-avenue',points:[[-46,-78],[-46,-44],[-46,-19],[-46,10],[-47,30],[-44,47],[-46,65],[-46,83]],width:6},
  {name:'east-station-avenue',points:[[43,-78],[43,-44],[43,-19],[43,10],[43,30],[45,46],[42,63],[43,83]],width:6},
  {name:'north-local-west',points:[[-80,-44],[-66,-45],[-54,-44],[-46,-44]],width:4.6},
  {name:'north-local-east',points:[[-46,-44],[-20,-44],[9,-47],[29,-46],[43,-44]],width:4.6},
  {name:'riverside-lane',points:[[-46,-69],[-27,-72],[0,-70],[24,-67],[43,-69]],width:4.4},
  {name:'west-market-lane',points:[[-80,30],[-65,32],[-54,32],[-47,30]],width:4.6},
  {name:'shrine-garden-promenade',points:[[-47,30],[-24,30],[-8,32],[12,32],[30,30],[43,30]],width:4,walk:true},
  {name:'station-garden-link',points:[[43,30],[59,32],[73,30],[78,32]],width:3.6,walk:true},
  {name:'south-residential-lane',points:[[-80,61],[-66,59],[-53,60],[-46,65],[-29,64],[-16,61],[0,60],[19,62]],width:4.6},
  {name:'south-east-promenade',points:[[19,62],[29,60],[42,63],[59,61],[76,64]],width:3.6,walk:true},
];
export const SOUTH_ROUTES:CityRoute[]=[
  {name:'campus-approach',points:[[-46,83],[-43,91],[-38,99],[-34,106]],width:5},
  {name:'campus-gate-walk',points:[[-34,106],[-34,112],[-34,118.8]],width:4,walk:true},
  {name:'mall-boulevard',points:[[43,83],[38,91],[29,96],[24,103],[29,108],[40,109]],width:6},
  {name:'civic-shared-street',points:[[-70,104],[-52,104],[-34,106],[-15,103],[3,98],[15,99],[24,103]],width:4.5},
  {name:'park-campus-greenway',points:[[0,55],[4,63],[3,77],[-1,87],[-15,97],[-27,108],[-34,114]],width:3.2,walk:true},
  {name:'garden-mall-walk',points:[[3,77],[12,85],[16,96],[12,107],[22,113],[40,115]],width:3.4,walk:true},
];

/** Continuous sampled ribbons, with non-overlapping raised sidewalks and clean intersections. */
export function buildCityRoutes(root:THREE.Group,colliders:Collider[],routes:CityRoute[],materials:{road:THREE.Material;paving:THREE.Material;paint:THREE.Material;curb?:THREE.Material},baseY=.008,crossingRoutes?:CityRoute[]){
  const geometries:THREE.BufferGeometry[]=[];
  // Pre-sample vehicle carriageways so sidewalks/edge lines never cut across intersecting roads.
  const allVehicle=(crossingRoutes??routes).filter(r=>!r.walk);
  const roadCarriageways=allVehicle.map(r=>{
    const curve=new THREE.CatmullRomCurve3(r.points.map(([x,z])=>new THREE.Vector3(x,0,z)),false,'centripetal');
    const len=curve.getLength();
    return {name:r.name,half:r.width/2+.12,pts:curve.getSpacedPoints(Math.max(12,Math.ceil(len/1.0)))};
  });
  const inOtherRoad=(x:number,z:number,selfName:string)=>{
    for(const r of roadCarriageways){
      if(r.name===selfName)continue;
      const r2=r.half*r.half;
      for(const p of r.pts){
        const dx=x-p.x,dz=z-p.z;
        if(dx*dx+dz*dz<r2)return true;
      }
    }
    return false;
  };
  const curbMat=materials.curb??materials.paving;
  for(const route of routes){
    const curve=new THREE.CatmullRomCurve3(route.points.map(([x,z])=>new THREE.Vector3(x,0,z)),false,'centripetal');
    const length=curve.getLength(),count=Math.max(12,Math.ceil(length/.9));
    const samples=curve.getSpacedPoints(count),normals=samples.map((_p,i)=>{const v=samples[Math.min(i+1,count)].clone().sub(samples[Math.max(i-1,0)]).normalize();return new THREE.Vector3(-v.z,0,v.x);});
    function ribbon(name:string,left:number,right:number,y:number,mat:THREE.Material,skip?:(i:number)=>boolean){
      const positions:number[]=[],uv:number[]=[],indices:number[]=[];
      for(let i=0;i<=count;i++){
        for(const offset of [left,right]){
          const p=samples[i].clone().addScaledVector(normals[i],offset);
          positions.push(p.x,y,p.z);uv.push(p.x/2,p.z/2);
        }
        if(i<count&&(!skip||!skip(i))){const a=i*2;indices.push(a,a+1,a+2,a+1,a+3,a+2);}
      }
      if(!indices.length)return;
      const geo=new THREE.BufferGeometry();geo.setAttribute('position',new THREE.Float32BufferAttribute(positions,3));geo.setAttribute('uv',new THREE.Float32BufferAttribute(uv,2));geo.setIndex(indices);geo.computeVertexNormals();geometries.push(geo);
      const mesh=new THREE.Mesh(geo,mat);mesh.name=name;mesh.receiveShadow=true;root.add(mesh);
    }
    function curbLip(name:string,offset:number,yLow:number,yHigh:number,facingSign:number,skip?:(i:number)=>boolean){
      const positions:number[]=[],uv:number[]=[],indices:number[]=[];
      for(let i=0;i<=count;i++){
        const p=samples[i].clone().addScaledVector(normals[i],offset);
        positions.push(p.x,yLow,p.z,p.x,yHigh,p.z);
        uv.push(i*.45,0,i*.45,1);
        if(i<count&&(!skip||!skip(i))){
          const a=i*2;
          if(facingSign>0)indices.push(a,a+2,a+1,a+1,a+2,a+3);
          else indices.push(a,a+1,a+2,a+1,a+3,a+2);
        }
      }
      if(!indices.length)return;
      const geo=new THREE.BufferGeometry();geo.setAttribute('position',new THREE.Float32BufferAttribute(positions,3));geo.setAttribute('uv',new THREE.Float32BufferAttribute(uv,2));geo.setIndex(indices);geo.computeVertexNormals();geometries.push(geo);
      const mesh=new THREE.Mesh(geo,curbMat);mesh.name=name;mesh.receiveShadow=true;root.add(mesh);
    }
    const half=route.width/2,outer=half+(route.walk?.35:1.8);
    if(route.walk){
      // Pedestrian walkways skip segments that cross vehicle carriageways so paving never tears through asphalt.
      const skipWalk=(i:number)=>{
        const mid=samples[i].clone().add(samples[i+1]).multiplyScalar(.5);
        return inOtherRoad(mid.x,mid.z,route.name);
      };
      ribbon(route.name+'-walk',-outer,outer,baseY,materials.paving,crossingRoutes?skipWalk:undefined);
    }else{
      // Vehicle roads: asphalt sits exclusively on [-half, half] with NO paving slab underneath (eliminates aerial z-fighting).
      const roadY=baseY+.004,walkY=baseY+.048,curbW=.18;
      ribbon(route.name,-half,half,roadY,materials.road);
      for(const side of [-1,1]){
        const skipSide=(i:number)=>{
          const p0=samples[i].clone().addScaledVector(normals[i],side*(half+.55));
          const p1=samples[i+1].clone().addScaledVector(normals[i+1],side*(half+.55));
          const mx=(p0.x+p1.x)/2,mz=(p0.z+p1.z)/2;
          const q0=samples[i].clone().addScaledVector(normals[i],side*(half+.05));
          const q1=samples[i+1].clone().addScaledVector(normals[i+1],side*(half+.05));
          return inOtherRoad(mx,mz,route.name)||inOtherRoad((q0.x+q1.x)/2,(q0.z+q1.z)/2,route.name);
        };
        const a=side<0?-outer:half+curbW,b=side<0?-half-curbW:outer;
        ribbon(`${route.name}-walk-${side>0?'r':'l'}`,a,b,walkY,materials.paving,skipSide);
        // Raised concrete curb stone top + vertical kerb face
        const ca=side<0?-half-curbW:half,cb=side<0?-half:half+curbW;
        ribbon(`${route.name}-curb-top-${side>0?'r':'l'}`,ca,cb,walkY+.006,curbMat,skipSide);
        curbLip(`${route.name}-curb-face-${side>0?'r':'l'}`,side*half,roadY,walkY+.006,-side,skipSide);
        // Clean road edge paint stripe (offset 12mm above asphalt, skipped across intersections)
        const skipEdge=(i:number)=>{
          const p0=samples[i].clone().addScaledVector(normals[i],side*(half-.14));
          const p1=samples[i+1].clone().addScaledVector(normals[i+1],side*(half-.14));
          return inOtherRoad((p0.x+p1.x)/2,(p0.z+p1.z)/2,route.name);
        };
        ribbon(`${route.name}-edge-${side>0?'r':'l'}`,side*(half-.16)-.04,side*(half-.16)+.04,roadY+.014,materials.paint,skipEdge);
      }
    }
    for(let i=0;i<count;i++){
      const corners=[samples[i].clone().addScaledVector(normals[i],outer),samples[i].clone().addScaledVector(normals[i],-outer),samples[i+1].clone().addScaledVector(normals[i+1],outer),samples[i+1].clone().addScaledVector(normals[i+1],-outer)];
      colliders.push({source:route.name,kind:'floor',min:new THREE.Vector3(Math.min(...corners.map(p=>p.x)),baseY-.02,Math.min(...corners.map(p=>p.z))),max:new THREE.Vector3(Math.max(...corners.map(p=>p.x)),baseY+.008,Math.max(...corners.map(p=>p.z)))});
    }
  }
  return geometries;
}
