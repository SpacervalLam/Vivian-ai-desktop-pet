export const CHARACTER_IDS = [];
let names = new Map();

export function registerCharacters(packages) {
  names = new Map();
  for (const { id, name } of packages) {
    if (!names.has(id)) names.set(id, name);
  }
  // Consumers retain references to this exported list across package reloads.
  CHARACTER_IDS.splice(0, CHARACTER_IDS.length, ...names.keys());
}

export function isCharacterId(value) { return names.has(value); }
export function characterName(id) { return names.get(id) || id || ''; }
