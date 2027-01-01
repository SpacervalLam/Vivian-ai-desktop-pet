import assert from 'node:assert/strict';
import { desktopCommands } from './helpers/desktop-commands.mjs';

const { files, commands, calls, dynamic } = await desktopCommands();
// A stale import in a lazy window is still part of the desktop build.
assert.deepEqual(files.filter(file => /\/(UserProfilePage|apartmentLoader|roomWindow)\.tsx?$/.test(file)), []);
const names = new Set(calls.map(row => row.command));
assert(names.has('send_message_stream'), 'chat entry must be covered');
assert(names.has('retry_character_cleanup'), 'settings entry must be covered');
for (const command of ['sns_delete_contact', 'sns_delete_group', 'work_task_provide_input', 'get_desktop_settings']) {
  assert(names.has(command), `Missing dynamic command coverage for ${command}`);
}
// Only SchemaSettings forwards a command. Its JSX call sites are checked above.
assert.deepEqual(dynamic.map(({ file, expression }) => [file, expression]), [
  ['src/components/settings/SchemaSettings.tsx', 'command'],
], 'unresolved desktop command source');
assert.deepEqual(calls.filter(row => !commands.has(row.command)), [], 'unregistered desktop calls');
console.log(`Desktop IPC: ${files.length} modules, ${calls.length} static references to ${names.size} registered names, ${dynamic.length} forwarded or dynamic calls.`);
