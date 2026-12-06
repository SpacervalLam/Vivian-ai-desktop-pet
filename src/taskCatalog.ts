import base from '../src-tauri/prompts/routing/task_catalog.json';
import { CHARACTER_IDS, BUILTIN_CHARACTER_IDS, characterName } from './characters';

const localizedCompanionIds = new Set(['chatgpt', 'claude', 'deepseek']);

/** Called after the startup character snapshot is installed. */
export function characterTaskCatalog() {
  const template = base.tasks.find(t => t.id === 'companion_vivian')!;
  const available = new Set(CHARACTER_IDS.map(id => `companion_${id}`));
  const tasks = base.tasks.filter(task => !task.id.startsWith('companion_') || available.has(task.id));
  for (const id of CHARACTER_IDS.filter(id => !BUILTIN_CHARACTER_IDS.some(b => b === id))) {
    const name = characterName(id);
    const localized = localizedCompanionIds.has(id);
    tasks.push({
      ...template,
      id: `companion_${id}`,
      labelKey: localized ? `config.routing_companion_${id}` : name,
      helpKey: localized ? 'config.routing_companion_imported_help' : `${name} · model override`,
      instruction: tasks.find(t => t.id === 'companion')!.instruction,
    });
  }
  return { ...base, tasks };
}
