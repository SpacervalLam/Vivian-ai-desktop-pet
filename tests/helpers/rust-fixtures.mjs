import { readFileSync } from 'node:fs';

// Mount small production functions in the standalone Rust test crates without
// pulling Tauri or the desktop package loader into their dependency graphs.
export function rustFunction(module, name) {
  const source = readFileSync(new URL(`../../src-tauri/src/${module}.rs`, import.meta.url), 'utf8');
  const signature = new RegExp(`^(?:pub )?fn ${name}\\([\\s\\S]*?\\n\\}`, 'm');
  const result = source.match(signature)?.[0];
  if (!result) throw new Error(`Missing Rust fixture function ${module}::${name}`);
  return result;
}

export const emptyPackageCatalog = `
    pub struct Package { pub id: String, pub name: String }
    pub fn active() -> Vec<Package> { vec![] }
    pub fn id_for_name(name: &str) -> String { name.to_lowercase() }
    pub fn text(_: &str, _: &str) -> std::sync::Arc<str> { "".into() }
`;

export function speakerModule() {
  return `pub mod cross_character {
      ${rustFunction('cross_character', 'strip_memory_anchor')}
      ${rustFunction('cross_character', 'parse_any_speaker_prefix')}
      ${rustFunction('cross_character', 'display_name')}
  }`;
}
