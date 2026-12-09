import base from '../src-tauri/prompts/routing/task_catalog.json';
import { CHARACTER_IDS } from './characters';

/** Called after the startup character snapshot is installed. */
export function characterTaskCatalog() {
  const template = base.tasks.find(t => t.id.startsWith('companion_')) ?? base.tasks.find(t => t.id === 'companion')!;
  const available = new Set(CHARACTER_IDS.map(id => `companion_${id}`));
  const tasks = base.tasks.filter(task => !task.id.startsWith('companion_') || available.has(task.id));
  for (const id of CHARACTER_IDS.filter(id => !base.tasks.some(task => task.id === `companion_${id}`))) {
    tasks.push({
      ...template,
      id: `companion_${id}`,
      labelKey: `config.routing_companion_${id}`,
      helpKey: 'config.routing_companion_imported_help',
      instruction: tasks.find(t => t.id === 'companion')!.instruction,
    });
  }
  return { ...base, tasks };
}
