import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
const read=name=>readFile(name,'utf8');
const installer=await read('src-tauri/windows/apartment-installer.nsh');
assert.doesNotMatch(installer,/APARTMENT|3D 公寓|install-apartment|ApartmentPlugin/);
assert.doesNotMatch(installer,/^\s*File\b.*vivian\.bundle\.enc/im,
  'NSIS must not include a second copy of the embedded chibi artwork');
for(const component of ['FontsChoice'])assert.ok(installer.includes(component));
assert.ok(!installer.includes('StickersChoice'), 'Stickers live inside character packs');
const starter=await read('src-tauri/windows/character-installer.nsh');
assert.doesNotMatch(starter,/^\s*File\s/im, 'Setup must leave role archives as separate downloads');
assert.ok(starter.includes('$EXEDIR\\${Archive}'), 'Setup reads role archives beside the installer');
const windowBoot = await read('src/main.tsx');
const inspector = await read('src/components/mind-inspector/MindInspector.tsx');
const commands = await read('src-tauri/src/lib.rs');
assert.doesNotMatch(windowBoot, /mountApartment|apartmentLoader/);
assert.doesNotMatch(inspector, /UserProfilePage|openRoomWindow|apartment_plugin_status/);
assert.doesNotMatch(commands, /commands::apartment(?:_host)?::/);
const app=JSON.parse(await read('package.json'));
assert.equal(JSON.parse(await read('src-tauri/tauri.conf.json')).version,app.version);
assert.match(await read('src-tauri/Cargo.toml'),new RegExp(`version = "${app.version.replaceAll('.','\\.')}"`));
const lock=JSON.parse(await read('package-lock.json'));
assert.equal(lock.version, app.version);
assert.doesNotMatch(JSON.stringify([app.scripts, app.workspaces]), /3d-apartment|apartment-plugin/);
assert(!Object.keys(lock.packages).some(name => name.endsWith('/3d-apartment')));
for (const [name, info] of Object.entries(lock.packages)) {
  if (info.resolved?.startsWith('https://registry.npmmirror.com/') && info.resolved.endsWith('.tgz')) {
    assert(info.resolved.endsWith('-'+info.version+'.tgz'), name+' must match its locked archive version');
  }
}
assert.ok(!Object.keys(JSON.parse(await read('src-tauri/tauri.conf.json')).bundle.resources).some(s=>/3d-apartment|room\//.test(s)));
console.log('Release scope: aligned versions, active window and command entries, installer and resource boundaries verified.');
