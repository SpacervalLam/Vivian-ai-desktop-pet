import React, { useState } from 'react';
import { formatTaskLabel } from '../../taskCatalog';
import { NON_LLM_TASKS, ROUTING_TASKS, ROUTING_TIERS } from './ModelSettings';

type Task = typeof ROUTING_TASKS[number];
type Props = {
  t: (key: string, options?: Record<string, unknown>) => string;
  enabled: boolean;
  read: (path: string) => string;
  activeWork?: { model: string; endpoint: string };
  status: Record<string, 'ok' | 'error'>;
  fields: (prefix: string) => React.ReactNode;
};

const sections = [
  ['routing_interaction', ['dialogue', 'vision', 'textops']],
  ['routing_actions', ['execution', 'computer_use', 'work']],
  ['routing_background', ['memory', 'cognition', 'judge']],
] as const;

// Preview the unsaved form. Provider validation and runtime failover remain in Rust.
export function previewTask(task: Task, { enabled, read, activeWork }: Pick<Props, 'enabled' | 'read' | 'activeWork'>) {
  if (task.taskType === 'work_agent' && activeWork?.model?.trim() && activeWork.endpoint?.trim()) {
    return { source: 'work', model: activeWork.model };
  }
  if (enabled) {
    const seen = new Set<string>();
    let id: string | null | undefined = task.taskType;
    while (id && !seen.has(id)) {
      seen.add(id);
      const prefix = `routing_matrix.${id}`;
      const model = read(`${prefix}.model`);
      if (model && read(`${prefix}.endpoint`)) return { source: prefix, model };
      id = ROUTING_TASKS.find(item => item.taskType === id)?.fallback;
    }
    const prefix = `routing_tiers.${task.tier}`;
    const model = read(`${prefix}.model`);
    if (model && read(`${prefix}.endpoint`)) return { source: prefix, model };
  }
  return { source: 'main', model: read('ai.model') };
}

function Editor({ title, summary, help, children, status }: {
  title: string; summary: string; help: string; children: () => React.ReactNode; status?: string;
}) {
  const [open, setOpen] = useState(false);
  return <div className="route-editor">
    <button type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
      <strong>{title}</strong>
      <span data-status={status} title={summary}>{summary}</span>
    </button>
    {open && <div className="route-fields"><p>{help}</p>{children()}</div>}
  </div>;
}

export function RoutingMatrix(props: Props) {
  const { t, read, enabled, fields, status } = props;
  const [query, setQuery] = useState('');
  const [overridesOnly, setOverridesOnly] = useState(false);
  const search = query.trim().toLowerCase();
  const matches = (...values: string[]) => values.join(' ').toLowerCase().includes(search);
  const main = t('config.llm_test_main_label');
  const label = (task: Task) => formatTaskLabel(t, task.taskType, task.labelKey);
  const configured = (task: Task) => read(`routing_matrix.${task.taskType}.model`);
  const unknown = t('config.routing_unset');
  const sourceName = (source: string) => {
    if (source === 'main') return main;
    if (source === 'work') return t('config.section_work_models');
    if (source.startsWith('routing_tiers.')) return t('config.routing_default');
    const id = source.slice('routing_matrix.'.length);
    const parent = ROUTING_TASKS.find(item => item.taskType === id);
    return parent ? label(parent) : id;
  };
  const groups = ROUTING_TIERS.map(tier => {
    const id = tier.tierType;
    const prefix = `routing_tiers.${id}`;
    const title = t(tier.labelKey);
    const model = read(`${prefix}.model`);
    const tasks = ROUTING_TASKS.filter(task => task.tier === id);
    const overrides = tasks.filter(configured);
    const all = matches(id, title, model);
    const visible = tasks.filter(task =>
      (!overridesOnly || configured(task)) &&
      (all || matches(task.taskType, label(task), configured(task), previewTask(task, props).model)));
    if (!visible.length && (overridesOnly || !all)) return null;
    const defaultText = model || `${main} · ${read('ai.model') || unknown}`;
    const single = tier.singleTask && tasks.length === 1;
    // Edit legacy single-task bindings in place. Never silently move credentials
    // between the two config maps, or hide a second populated binding.
    const legacy = single ? `routing_matrix.${tasks[0].taskType}` : '';
    const populated = (path: string) => ['model', 'endpoint', 'api_key'].some(key => read(`${path}.${key}`));
    const hasLegacy = single && populated(legacy);
    if (single && (!hasLegacy || !populated(prefix))) {
      const task = tasks[0];
      const binding = hasLegacy ? legacy : prefix;
      const display = overrides.length ? `${t('config.routing_override')} · ${configured(task)}` : defaultText;
      return { id, content: (
        <div className="settings-routing-group" key={id}>
          <Editor title={title} summary={display} status={status[task.taskType]}
            help={`${task.taskType} · ${t(tier.helpKey)}`}>
            {() => fields(binding)}
          </Editor>
        </div>
      ) };
    }
    const summary = tasks.length === 1 && enabled
      ? previewTask(tasks[0], props).model || unknown
      : model ? `${t('config.routing_default')} · ${model}` : defaultText;
    return { id, content: (
      <details key={id} className="settings-routing-group" open={search || overridesOnly ? true : undefined}>
        <summary>
          <strong>{title}</strong>
          <span className="route-model" title={summary}>{summary}</span>
          {overrides.length > 0 && <span className="settings-routing-group-count">
            {t('config.routing_override')} {overrides.length}
          </span>}
        </summary>
        <div className="settings-routing-group-body">
          <p>{t(tier.helpKey)}</p>
          {!overridesOnly && <Editor title={t('config.routing_default')} summary={defaultText} help={id}>
            {() => fields(prefix)}
          </Editor>}
          {visible.map(task => {
            const path = `routing_matrix.${task.taskType}`;
            const own = configured(task);
            const route = previewTask(task, props);
            const effective = route.source === path ? t('config.routing_override') : sourceName(route.source);
            const detail = own && route.source !== path ? `${own} → ` : '';
            return <Editor key={path} title={label(task)} status={status[task.taskType]}
              summary={`${detail}${effective} · ${route.model || unknown}`}
              help={`${task.taskType} · ${t(task.helpKey)}`}>
              {() => fields(path)}
            </Editor>;
          })}
        </div>
      </details>
    ) };
  }).filter(group => group !== null);

  const independent = NON_LLM_TASKS.filter(task => !overridesOnly &&
    matches(task.taskType, t(task.labelKey), read(`routing_matrix.${task.taskType}.model`)));
  return <div className="route-matrix">
    <div className="route-filters">
      <input type="search" aria-label={t('config.routing_search')} placeholder={t('config.routing_search')}
        value={query} onChange={e => setQuery(e.target.value)} />
      <label><input type="checkbox" checked={overridesOnly} onChange={e => setOverridesOnly(e.target.checked)} />
        {t('config.routing_overrides_only')}</label>
    </div>
    <p>{enabled ? t('config.routing_preview') : t('config.routing_disabled')}</p>
    {!groups.length && !independent.length && <p role="status">{t('config.routing_no_matches')}</p>}
    {sections.map(([key, ids]) => {
      const rows = ids.map(id => groups.find(group => group.id === id)?.content).filter(Boolean);
      return rows.length ? <section key={key}><h4>{t(`config.${key}`)}</h4>{rows}</section> : null;
    })}
    {independent.map(task => {
      const prefix = `routing_matrix.${task.taskType}`;
      return <div className="settings-routing-group" key={prefix}>
        <Editor title={t(task.labelKey)} summary={read(`${prefix}.model`) || unknown}
          help={t(task.helpKey)} status={status[task.taskType]}>
          {() => fields(prefix)}
        </Editor>
      </div>;
    })}
  </div>;
}
