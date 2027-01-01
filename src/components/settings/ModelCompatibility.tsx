import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { AlertTriangle, CheckCircle2, ChevronDown, HelpCircle, Loader2, SlidersHorizontal, Wrench, XCircle } from 'lucide-react';
import { probeParams, type ProbeTarget } from './llmProbe';

const capabilities = ['chat', 'system', 'streaming', 'tools', 'streamingTools', 'parallelTools',
  'vision', 'structuredOutput', 'jsonMode', 'reasoning'] as const;
const parameters = {
  temperature: 'temperature', maxTokens: 'max_tokens', topP: 'top_p', presencePenalty: 'presence_penalty',
  frequencyPenalty: 'frequency_penalty', streamOptions: 'stream_options',
  additionalProperties: 'additionalProperties', schemaDefault: 'default', schemaTitle: 'title',
  schemaExamples: 'examples', schemaDialect: '$schema',
};
type Support = 'supported' | 'unsupported' | 'unknown';
type Features = Record<string, Support>;
type Finding = { feature: string; support: Support; elapsedMs: number; httpStatus?: number; reason?: string };
type Report = {
  profile: { features: Features; sources: Record<string, string>; expiresAt: Record<string, number> };
  findings: Finding[]; canProbe: boolean;
};
type Update = { available: boolean; automatic: boolean; version: number; canRollback: boolean; outcome: string };
export type RouteFixPatch = {
  send_temperature?: boolean;
  send_max_tokens?: boolean;
  reasoning?: null;
};
type RouteFix = {
  id: string;
  targetKey: string;
  targetLabel: string;
  descriptionKey: string;
  patch: RouteFixPatch;
};
type Props = {
  targets: (ProbeTarget & { label: string })[];
  testing: boolean;
  onFixRoute?: (key: string, patch: RouteFixPatch) => void;
};

function sameModel(a: ProbeTarget, b: ProbeTarget): boolean {
  return a.providerType === b.providerType
    && a.endpoint.trim().replace(/\/+$/, '') === b.endpoint.trim().replace(/\/+$/, '')
    && a.model.trim() === b.model.trim();
}

function collectFixes(
  selected: ProbeTarget & { label: string },
  routes: (ProbeTarget & { label: string })[],
  features: Features,
): RouteFix[] {
  const fixes: RouteFix[] = [];
  for (const route of routes) {
    if (!sameModel(selected, route)) continue;
    if (features.temperature === 'unsupported' && route.sendTemperature !== false) {
      fixes.push({
        id: `${route.key}:temperature`,
        targetKey: route.key,
        targetLabel: route.label,
        descriptionKey: 'fixTemperature',
        patch: { send_temperature: false },
      });
    }
    if (features.maxTokens === 'unsupported' && route.sendMaxTokens !== false) {
      fixes.push({
        id: `${route.key}:maxTokens`,
        targetKey: route.key,
        targetLabel: route.label,
        descriptionKey: 'fixMaxTokens',
        patch: { send_max_tokens: false },
      });
    }
    if (features.reasoning === 'unsupported' && route.reasoning?.mode === 'on') {
      fixes.push({
        id: `${route.key}:reasoning`,
        targetKey: route.key,
        targetLabel: route.label,
        descriptionKey: 'fixReasoning',
        patch: { reasoning: null },
      });
    }
  }
  return fixes;
}

export function ModelCompatibility({ targets, testing, onFixRoute }: Props) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return <div className="model-compat">
    <button type="button" className="model-compat-heading" aria-expanded={open} onClick={() => setOpen(!open)}>
      <SlidersHorizontal size={16} aria-hidden />{t('modelCompatibility.title')}<ChevronDown size={16} aria-hidden />
    </button>
    {open && <CompatibilityPanel targets={targets} testing={testing} onFixRoute={onFixRoute} />}
  </div>;
}

function StatusIcon({ state }: { state: Support }) {
  if (state === 'supported') return <CheckCircle2 size={13} aria-hidden />;
  if (state === 'unsupported') return <XCircle size={13} aria-hidden />;
  return <HelpCircle size={13} aria-hidden />;
}

function CompatibilityPanel({ targets, testing, onFixRoute }: Props) {
  const { t } = useTranslation();
  const label = (key: string) => t('modelCompatibility.' + key);
  const routes = targets.filter(tg => tg.endpoint && tg.model && tg.providerType !== 'jev');
  const [selected, select] = useState('');
  const target = routes.find(r => r.key === selected) ?? routes[0];
  const [report, setReport] = useState<Report>();
  const [pending, setPending] = useState('');
  const [error, setError] = useState(false);
  const [update, setUpdate] = useState<Update>();
  const [updateMessage, setUpdateMessage] = useState('');
  const [fixMessage, setFixMessage] = useState('');
  const [updating, setUpdating] = useState(false);
  const [revision, bump] = useState(0);
  const request = useRef(0);
  // This string is an in-memory dependency only. Never expose keys in DOM attributes or errors.
  const params = target && JSON.stringify(probeParams(target));
  const busy = !!pending || updating;
  const load = async (action: string, overrides?: Features) => {
    const id = ++request.current;
    setError(false);
    setPending(action);
    try {
      const data = await invoke<Report>('model_compatibility', { action, params: JSON.parse(params), overrides });
      if (request.current === id) setReport(data);
    } catch {
      if (request.current === id) setError(true);
    } finally {
      if (request.current === id) setPending('');
    }
  };
  useEffect(() => {
    setReport(undefined);
    setPending('');
    setError(false);
    setFixMessage('');
    if (params) void load('inspect');
    return () => { ++request.current; };
  }, [params, revision]);

  const rules = async (action: string) => {
    setUpdating(true);
    setUpdateMessage('');
    try {
      const next = await invoke<Update>('compatibility_updates', { action });
      setUpdate(next);
      if (action === 'check' || action === 'rollback') {
        setUpdateMessage(next.outcome);
        bump(n => n + 1);
      }
    } catch { setUpdateMessage('updateFailed'); }
    finally { setUpdating(false); }
  };
  useEffect(() => { void rules('status'); }, []);

  function override(key: string, value: string) {
    if (!report) return;
    const { sources, features } = report.profile;
    const manual = Object.fromEntries(Object.entries(features).filter(([k]) => sources[k] === 'user'));
    if (value === 'auto') delete manual[key];
    else manual[key] = value as Support;
    void load('override', manual);
  }
  function applyFixes(items: RouteFix[]) {
    if (!onFixRoute || !items.length) return;
    for (const item of items) onFixRoute(item.targetKey, item.patch);
    setFixMessage(t('modelCompatibility.fixApplied', { count: items.length }));
  }
  function row(key: string, name: string) {
    if (!report) return null;
    const { features, sources, expiresAt } = report.profile;
    const status = features[key] ?? 'unknown';
    const source = sources[key];
    const test = report.findings.find(f => f.feature === key);
    const expiry = expiresAt[key];
    const meta = [
      source && label(source === 'probe' ? 'probeSource' : source),
      test?.httpStatus && `HTTP ${test.httpStatus}`,
      test?.reason && label(test.reason),
      test && `${test.elapsedMs} ms`,
    ].filter(Boolean).join(' · ');
    return <div className="model-compat-row" key={key}>
      <div className="model-compat-meta">
        <strong>{name}</strong>
        {meta && <small title={expiry ? t('modelCompatibility.expires', { date: new Date(expiry * 1000).toLocaleString() }) : undefined}>{meta}</small>}
      </div>
      <span className="model-compat-pill" data-state={status}>
        <StatusIcon state={status} />
        {label(status)}
      </span>
      <select aria-label={name} disabled={busy} value={source === 'user' ? status : 'auto'}
        onChange={e => override(key, e.target.value)}>
        {['auto', 'supported', 'unsupported'].map(option => <option key={option} value={option}>{label(option)}</option>)}
      </select>
    </div>;
  }

  const summary = report
    ? capabilities.reduce((acc, key) => {
        const st = report.profile.features[key] ?? 'unknown';
        acc[st] += 1;
        return acc;
      }, { supported: 0, unsupported: 0, unknown: 0 })
    : null;
  const fixes = report && target && onFixRoute ? collectFixes(target, routes, report.profile.features) : [];

  return <div className="model-compat-panel">
    {target ? <>
      <select className="model-compat-target" aria-label={label('target')} value={target.key}
        disabled={busy} onChange={e => select(e.target.value)}>
        {routes.map(r => <option key={r.key} value={r.key}>{r.label} · {r.model} ({r.providerType})</option>)}
      </select>
      <p className="model-compat-help">{label(report && !report.canProbe ? 'unavailable' : 'help')}</p>
      <div className="model-compat-actions">
        <button type="button" className="model-compat-primary" disabled={busy || testing || !report?.canProbe}
          onClick={() => void load('probe')}>
          {pending === 'probe' && <Loader2 size={14} className="llm-probe-spin" aria-hidden />}
          {pending === 'probe' ? label('running') : label('probe')}
        </button>
        <button type="button" disabled={busy || !report || !Object.keys(report.profile.expiresAt).length}
          onClick={() => void load('forget')}>{label('forget')}</button>
        {pending && pending !== 'probe' && <Loader2 size={15} className="llm-probe-spin" aria-label={label('inspect')} />}
      </div>
      {error && <p role="alert">{label('failed')}</p>}
      {fixMessage && <p className="model-compat-fix-status" role="status">{fixMessage}</p>}
      {report && <>
        <div className="model-compat-summary">
          {summary && <>
            <span className="model-compat-pill" data-state="supported"><StatusIcon state="supported" />{t('modelCompatibility.summarySupported', { count: summary.supported })}</span>
            <span className="model-compat-pill" data-state="unsupported"><StatusIcon state="unsupported" />{t('modelCompatibility.summaryUnsupported', { count: summary.unsupported })}</span>
            <span className="model-compat-pill" data-state="unknown"><StatusIcon state="unknown" />{t('modelCompatibility.summaryUnknown', { count: summary.unknown })}</span>
          </>}
          {!!report.findings.length && <span className="model-compat-count" role="status">{t('modelCompatibility.results', { count: report.findings.length })}</span>}
        </div>
        {fixes.length > 0 && (
          <div className="model-compat-fixes" role="region" aria-label={label('fixesTitle')}>
            <div className="model-compat-fixes-head">
              <strong><AlertTriangle size={14} aria-hidden />{label('fixesTitle')}</strong>
              {fixes.length > 1 && (
                <button type="button" className="model-compat-fix-btn" onClick={() => applyFixes(fixes)}>
                  <Wrench size={13} aria-hidden />{label('fixApplyAll')}
                </button>
              )}
            </div>
            <p>{label('fixesHelp')}</p>
            {fixes.map(fix => (
              <div className="model-compat-fix-row" key={fix.id}>
                <div>
                  <strong>{fix.targetLabel}</strong>
                  <small>{label(fix.descriptionKey)}</small>
                </div>
                <button type="button" className="model-compat-fix-btn" onClick={() => applyFixes([fix])}>
                  <Wrench size={13} aria-hidden />{label('fixApply')}
                </button>
              </div>
            ))}
          </div>
        )}
        <p className="model-compat-scope">{label('scope')}</p>
        <div className="model-compat-grid">
          {capabilities.map(key => row(key, label('features.' + key)))}
        </div>
        <details className="model-compat-details"><summary>{label('advanced')}</summary>
          <div className="model-compat-grid">
            {Object.entries(parameters).map(([key, name]) => row(key, name))}
          </div>
        </details>
      </>}
    </> : <p>{label('empty')}</p>}
    <footer>
      <strong>{label('rules')} · {update?.version ? 'v' + update.version : label('builtin')}</strong>
      {update?.available ? <>
        <label><input type="checkbox" disabled={busy} checked={update.automatic}
          onChange={e => void rules(e.target.checked ? 'resume' : 'pause')} />{label('automatic')}</label>
        <div className="model-compat-actions">
          <button type="button" disabled={busy} onClick={() => void rules('check')}>{label('check')}</button>
          {update.canRollback && <button type="button" disabled={busy} onClick={() => void rules('rollback')}>{label('rollback')}</button>}
          {updating && <Loader2 size={15} className="llm-probe-spin" aria-label={label('inspect')} />}
        </div>
      </> : update && <p>{label('missingKey')}</p>}
      {updateMessage && <p role={updateMessage === 'updateFailed' ? 'alert' : 'status'}>{label(updateMessage)}</p>}
    </footer>
  </div>;
}
