import assert from 'node:assert/strict';
import { readFile, mkdtemp, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
const source = await readFile('src-tauri/src/presence/mod.rs','utf8');
const start = source.indexOf('pub enum PresenceState');
const end = source.indexOf('impl Default for PresenceState',start);
const dir = await mkdtemp(path.join(tmpdir(),'pet-presence-'));
try {
 await writeFile(path.join(dir,'main.rs'), '#[derive(Debug,Clone,Copy,PartialEq)]\n'+source.slice(start,end).replace(/#\[serde\([^\n]+\)\]/g,'')+`fn main(){
  let edge=PresenceState::from_str("edge");assert_eq!(edge,PresenceState::Busy);assert_eq!(edge.as_str(),"edge");
  assert!(edge.is_in_presence());assert!(edge.can_direct());
  assert!(!PresenceState::Rest.is_in_presence());assert!(!PresenceState::Rest.can_direct());
  assert_eq!(PresenceState::Rest.message_channel("direct"),"wechat");
  assert_eq!(PresenceState::from_str("busy"),edge);
 }`);
 const exe=path.join(dir,'presence.exe');
 const compiled=spawnSync('rustc',['--edition=2021',path.join(dir,'main.rs'),'-o',exe],{encoding:'utf8'});
 assert.equal(compiled.status,0,compiled.stderr);
 assert.equal(spawnSync(exe).status,0);
 console.log('Presence: resting cannot hear, edge can hear, legacy busy maps to edge.');
}finally{await rm(dir,{recursive:true,force:true});}
