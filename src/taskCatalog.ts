import base from '../src-tauri/prompts/routing/task_catalog.json';
import { CHARACTER_IDS, characterName } from './characters';

/** Called after the startup character snapshot is installed. */
export function characterTaskCatalog() {
  const template = base.tasks.find(t => t.id === 'companion')!;
  const available = new Set(CHARACTER_IDS.map(id => `companion_${id}`));
  const tasks = base.tasks.filter(task => !task.id.startsWith('companion_') || available.has(task.id));
  for (const id of CHARACTER_IDS.filter(id => !base.tasks.some(task => task.id === `companion_${id}`))) {
    tasks.push({
      ...template,
      id: `companion_${id}`,
      hidden: false,
      labelKey: 'config.routing_companion_character',
      helpKey: 'config.routing_companion_imported_help',
    } as (typeof base.tasks)[number]);
  }
  return { ...base, tasks };
}

export function formatTaskLabel(
  t: (key: string, options?: Record<string, unknown>) => string,
  taskId: string,
  labelKey: string,
): string {
  if (taskId.startsWith('companion_')) {
    return t('config.routing_companion_character', {
      name: characterName(taskId.slice('companion_'.length)),
    });
  }
  return t(labelKey);
}
