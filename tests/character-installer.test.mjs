import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const work = mkdtempSync(join(tmpdir(), 'character-installer-'));
const compiler = process.env.MAKENSIS || join(process.env.LOCALAPPDATA || '', 'tauri', 'NSIS', 'makensis.exe');
const template = readFileSync('src-tauri/windows/character-installer.nsh', 'utf8');
const generate = rows => execFileSync('python', ['-c',
  "import json,runpy,sys;sys.stdout.reconfigure(encoding='utf8');print(runpy.run_path('scripts/package-characters.py')['installer_macros'](json.loads(sys.argv[1])))",
  JSON.stringify(rows)], { encoding: 'utf8' });
for (const count of [0, 1, 8]) {
  const rows = Array.from({ length: count }, (_, i) => ({ id: 'custom-' + i, filename: 'custom-' + i + '.zip' }));
  const macros = generate(rows);
  assert.equal(macros.match(/!insertmacro StarterPage /g)?.length ?? 0, Math.ceil(count / 6));
  for (const { id, filename } of rows) {
    assert.ok(macros.includes(' ' + id + ' "' + filename + '"'));
    assert.ok(macros.includes(' ' + id.toUpperCase() + ' "' + filename + '"'));
  }
  if (existsSync(compiler)) {
    const script = [
      'Unicode true', 'Name "Fixture"', 'OutFile "fixture.exe"', 'RequestExecutionLevel user',
      '!include "LogicLib.nsh"', '!include "FileFunc.nsh"', '!include "nsDialogs.nsh"',
      macros, template.slice(template.indexOf('!define STARTER_CHARACTER_DIR')),
      'Page instfiles', 'Section', '!insertmacro PrepareStarterCharacters',
      '!insertmacro InstallStarterCharacters', 'SectionEnd',
    ].join('\n');
    writeFileSync(join(work, 'fixture.nsi'), '\uFEFF' + script);
    execFileSync(compiler, ['/V2', 'fixture.nsi'], { cwd: work, stdio: 'inherit' });
  }
}
console.log('Starter catalogs passed (zero, single, multiple pages), NSIS compiled:', existsSync(compiler));
