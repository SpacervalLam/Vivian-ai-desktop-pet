export const BUILTIN_CHARACTER_IDS = ['vivian', 'nana'];
export const CHARACTER_IDS = [];
const originalNames = new Map([['vivian', 'Vivian'], ['nana', 'Nana']]);
let builtinNames = new Map();
let names = new Map();

export function registerCharacters(packages, developmentBuiltins = []) {
  const packagedIds = new Set(packages.map(({ id }) => id));
  builtinNames = new Map(developmentBuiltins
    .filter(id => originalNames.has(id) && !packagedIds.has(id))
    .map(id => [id, originalNames.get(id)]));
  names = new Map(builtinNames);
  for (const { id, name } of packages) {
    if (!names.has(id)) names.set(id, name);
  }
  // Consumers retain references to this exported list across package reloads.
  CHARACTER_IDS.splice(0, CHARACTER_IDS.length, ...names.keys());
}

export function isBuiltinCharacterId(value) { return builtinNames.has(value); }
export function isCharacterId(value) { return names.has(value); }
/** 原始角色（vivian / nana）：注册前也可用于展示名称与主题色，不表示当前可用。 */
export function isOriginalCharacterId(value) { return originalNames.has(value); }
// 注册前（移动端记忆页等独立入口）也要显示原角色的规范名，但这不代表它已可用：
// 是否可交互一律看 `isCharacterId` / `CHARACTER_IDS`。
export function characterName(id) { return names.get(id) || originalNames.get(id) || id || 'Vivian'; }
