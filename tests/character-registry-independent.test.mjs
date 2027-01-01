import assert from 'node:assert/strict';
import { readFile, readdir } from 'node:fs/promises';
import { CHARACTER_IDS, registerCharacters, characterName, isCharacterId } from '../src/characters.js';

const ids = CHARACTER_IDS;
for (const list of [[], ['custom-one'], ['custom-two', 'custom-one'], ['custom-two'], []]) {
  registerCharacters(list.map(id => ({ id, name: 'Display ' + id })));
  assert.deepEqual(ids, list);
  for (const id of ['custom-one', 'custom-two']) {
    assert.equal(isCharacterId(id), list.includes(id));
    assert.equal(characterName(id), list.includes(id) ? 'Display ' + id : id);
  }
}

// A clean checkout has no character-packs folder. Even test builds must compile.
for (const file of await readdir('src-tauri/src', { recursive: true })) {
  if (!file.endsWith('.rs')) continue;
  const rust = await readFile('src-tauri/src/' + file, 'utf8');
  assert.doesNotMatch(rust, /include_(?:bytes|str)!\s*\([^)]*character-packs\//, file);
}
const core = JSON.parse(await readFile('src/chibi/animations.json', 'utf8'));
assert.deepEqual(core.characters, []);
console.log('Empty, custom, reordered and removed character registries passed');
