import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

const capability = JSON.parse(await readFile('src-tauri/capabilities/default.json', 'utf8'));
const source = await readFile('src-tauri/src/lib.rs', 'utf8');
const register = source.slice(source.indexOf('fn ensure_character_capability'), source.indexOf('fn create_character_windows_early'));
assert.ok(register.includes('handle.add_capability('));
assert.ok(register.includes('capability["windows"] = json!(['));
for (const suffix of ['_status', '_bubble', '_toast']) {
  assert.ok(register.includes('format!("{id}' + suffix + '")'));
}
assert.ok(source.includes('ensure_character_capability(handle, &entry.id)'));
assert.ok(source.includes('ensure_character_capability(handle, &label)'));
assert.ok(capability.permissions.includes('core:event:default'));
assert.ok(!capability.windows.includes('*'), 'character permissions must not grant access to every window');
console.log('Runtime character windows use exact scoped capabilities');
