import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { ChevronDown, Loader2, SlidersHorizontal } from 'lucide-react';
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
type Props = { targets: (ProbeTarget & { label: string })[]; testing: boolean };

export function ModelCompatibility({ targets, testing }: Props) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return <div className="model-compat">
    <button type="button" className="model-compat-heading" aria-expanded={open} onClick={() => setOpen(!open)}>
      <SlidersHorizontal size={16} aria-hidden />{t('modelCompatibility.title')}<ChevronDown size={16} aria-hidden />
    </button>
    {open && <CompatibilityPanel targets={targets} testing={testing} />}
  </div>;
}

function CompatibilityPanel({ targets, testing }: Props) {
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
  function row(key: string, name: string) {
    if (!report) return null;
    const { features, sources, expiresAt } = report.profile;
    const status = features[key] ?? 'unknown';
    const source = sources[key];
    const test = report.findings.find(f => f.feature === key);
    const expiry = expiresAt[key];
    return <div className="model-compat-row" key={key}>
      <div><strong>{name}</strong>
        <small title={expiry ? t('modelCompatibility.expires', { date: new Date(expiry * 1000).toLocaleString() }) : undefined}>
          {source && label(source === 'probe' ? 'probeSource' : source)}
          {test && [source && ' · ', test.httpStatus && 'HTTP ' + test.httpStatus + ' · ',
            test.reason && label(test.reason) + ' · ', test.elapsedMs + ' ms'].filter(Boolean).join('')}
        </small>
      </div>
      <span data-state={status}>{label(status)}</span>
      <select aria-label={name} disabled={busy} value={source === 'user' ? status : 'auto'}
        onChange={e => override(key, e.target.value)}>
        {['auto', 'supported', 'unsupported'].map(option => <option key={option} value={option}>{label(option)}</option>)}
      </select>
    </div>;
  }
  return <div className="model-compat-panel">
    {target ? <>
      <select className="model-compat-target" aria-label={label('target')} value={target.key}
        disabled={busy} onChange={e => select(e.target.value)}>
        {routes.map(r => <option key={r.key} value={r.key}>{r.label} · {r.model} ({r.providerType})</option>)}
      </select>
      <p>{label(report && !report.canProbe ? 'unavailable' : 'help')}</p>
      <div className="model-compat-actions">
        <button type="button" className="model-compat-primary" disabled={busy || testing || !report?.canProbe}
          onClick={() => void load('probe')}>{pending === 'probe' ? label('running') : label('probe')}</button>
        <button type="button" disabled={busy || !report || !Object.keys(report.profile.expiresAt).length}
          onClick={() => void load('forget')}>{label('forget')}</button>
        {pending && <Loader2 size={15} className="llm-probe-spin" aria-label={label('inspect')} />}
      </div>
      {error && <p role="alert">{label('failed')}</p>}
      {report && <>
        <p>{label('scope')}</p>
        {!!report.findings.length && <p role="status">{t('modelCompatibility.results', { count: report.findings.length })}</p>}
        {capabilities.map(key => row(key, label('features.' + key)))}
        <details><summary>{label('advanced')}</summary>
          {Object.entries(parameters).map(([key, name]) => row(key, name))}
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
