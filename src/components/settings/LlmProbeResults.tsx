import { useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Activity,
  Check,
  CheckCircle2,
  ChevronRight,
  CircleAlert,
  Copy,
  Info,
  Loader2,
  MinusCircle,
  RotateCw,
  X,
} from 'lucide-react';
import { probeIdentity, type ProbeResult, type ProbeTarget } from './llmProbe';

type FilterMode = 'all' | ProbeResult['state'];
type LabeledTarget = ProbeTarget & { label: string };

const MAX_VISIBLE_ROUTES = 4;

function latencyTier(ms: number): 'fast' | 'medium' | 'slow' {
  if (ms < 1200) return 'fast';
  if (ms < 3000) return 'medium';
  return 'slow';
}

function statePriority(state: ProbeResult['state']): number {
  if (state === 'error') return 0;
  if (state === 'testing') return 1;
  if (state === 'ok') return 2;
  return 3;
}

function ProbeRow({
  group,
  result,
  expandedRoutes,
  onToggleRoutes,
  onCopyError,
  copiedKey,
}: {
  group: LabeledTarget[];
  result: ProbeResult;
  expandedRoutes: boolean;
  onToggleRoutes: () => void;
  onCopyError: (key: string, text: string) => void;
  copiedKey: string | null;
}) {
  const { t } = useTranslation();
  const target = group[0];
  const Icon =
    result.state === 'ok'
      ? CheckCircle2
      : result.state === 'error'
        ? CircleAlert
        : result.state === 'testing'
          ? Loader2
          : MinusCircle;

  const stateLabel = t(
    `config.llm_test_${
      result.state === 'error'
        ? 'failed'
        : result.state === 'testing'
          ? 'testing'
          : result.state === 'ok'
            ? 'ok'
            : 'skipped'
    }`,
  );

  const errorMessage =
    result.errorKind === 'region'
      ? t('config.llm_test_region')
      : result.errorKind === 'quota'
        ? t('config.llm_test_quota', { seconds: result.retrySeconds })
        : t('config.llm_probe_failed_hint');

  const visibleRoutes = expandedRoutes ? group : group.slice(0, MAX_VISIBLE_ROUTES);
  const hiddenCount = group.length - MAX_VISIBLE_ROUTES;
  const endpointHost = useMemo(() => {
    const raw = target.endpoint?.trim();
    if (!raw) return '';
    try {
      return new URL(raw).host;
    } catch {
      return raw.replace(/^https?:\/\//i, '').split('/')[0] ?? '';
    }
  }, [target.endpoint]);

  return (
    <article className="llm-probe-item" data-state={result.state}>
      <div className="llm-probe-item-main">
        <div className="llm-probe-item-head">
          <div className="llm-probe-status-icon" data-state={result.state} aria-hidden="true">
            <Icon size={15} className={result.state === 'testing' ? 'llm-probe-spin' : undefined} />
          </div>
          <div className="llm-probe-model">
            <div className="llm-probe-model-line">
              <strong title={target.model || undefined}>{target.model || '—'}</strong>
              <span className="llm-probe-provider">{target.providerType}</span>
              {endpointHost && <span className="llm-probe-host" title={target.endpoint}>{endpointHost}</span>}
            </div>
            <div className="llm-probe-routes">
              {visibleRoutes.map((item) => (
                <span key={item.key}>{item.label}</span>
              ))}
              {hiddenCount > 0 && (
                <button
                  type="button"
                  className="llm-probe-routes-toggle"
                  aria-expanded={expandedRoutes}
                  onClick={onToggleRoutes}
                >
                  {expandedRoutes ? t('config.llm_probe_collapse_routes') : `+${hiddenCount}`}
                </button>
              )}
            </div>
          </div>
          <div className="llm-probe-item-meta">
            {typeof result.elapsedMs === 'number' && (
              <span className="llm-probe-latency" data-tier={latencyTier(result.elapsedMs)}>
                {result.elapsedMs} ms
              </span>
            )}
            <span className="llm-probe-badge" data-state={result.state}>
              {stateLabel}
            </span>
          </div>
        </div>

        {result.state === 'ok' && result.reply && (
          <p className="llm-probe-reply" title={result.reply}>
            {result.reply}
          </p>
        )}

        {result.state === 'skipped' && (
          <p className="llm-probe-muted">{t('config.llm_probe_missing')}</p>
        )}

        {result.state === 'error' && (
          <div className="llm-probe-error-box">
            <p className="llm-probe-error">{errorMessage}</p>
            {result.error && (
              <details className="llm-probe-details">
                <summary>
                  <ChevronRight size={13} aria-hidden="true" />
                  <span>{t('config.llm_test_details')}</span>
                </summary>
                <div className="llm-probe-pre-wrap">
                  <button
                    type="button"
                    className="llm-probe-copy-btn"
                    onClick={() => onCopyError(target.key, result.error ?? '')}
                  >
                    {copiedKey === target.key ? <Check size={12} aria-hidden="true" /> : <Copy size={12} aria-hidden="true" />}
                    <span>{copiedKey === target.key ? t('config.llm_probe_copied') : t('config.llm_probe_copy')}</span>
                  </button>
                  <pre>{result.error}</pre>
                </div>
              </details>
            )}
          </div>
        )}
      </div>
    </article>
  );
}

export default function LlmProbeResults({
  targets,
  results,
  testing,
  onClear,
  onRerun,
}: {
  targets: LabeledTarget[];
  results: Record<string, ProbeResult>;
  testing: boolean;
  onClear?: () => void;
  onRerun?: () => void;
}) {
  const { t } = useTranslation();
  const [filter, setFilter] = useState<FilterMode>('all');
  const [expandedMap, setExpandedMap] = useState<Record<string, boolean>>({});
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const entries = useMemo(() => {
    const groups = new Map<string, LabeledTarget[]>();
    for (const target of targets) {
      if (!results[target.key]) continue;
      const id = probeIdentity(target);
      const list = groups.get(id);
      if (list) list.push(target);
      else groups.set(id, [target]);
    }
    return [...groups.values()].sort(
      (a, b) => statePriority(results[a[0].key].state) - statePriority(results[b[0].key].state),
    );
  }, [targets, results]);

  const count = (state: ProbeResult['state']) =>
    entries.filter((g) => results[g[0].key].state === state).length;

  const okCount = count('ok');
  const errorCount = count('error');
  const skippedCount = count('skipped');
  const testingCount = count('testing');
  const total = entries.length;
  const done = okCount + errorCount + skippedCount;

  const activeFilter: FilterMode =
    filter !== 'all' && count(filter) === 0 ? 'all' : filter;

  const summaryState: 'testing' | 'error' | 'ok' | 'neutral' = testing
    ? 'testing'
    : errorCount > 0
      ? 'error'
      : okCount > 0
        ? 'ok'
        : 'neutral';

  const HeaderIcon =
    summaryState === 'ok'
      ? CheckCircle2
      : summaryState === 'error'
        ? CircleAlert
        : summaryState === 'testing'
          ? Loader2
          : Activity;

  const probedEntries = entries.filter((g) => results[g[0].key].state !== 'skipped');
  const skippedEntries = entries.filter((g) => results[g[0].key].state === 'skipped');
  const filteredEntries =
    activeFilter === 'all'
      ? probedEntries
      : entries.filter((g) => results[g[0].key].state === activeFilter);

  const toggleRoutes = (key: string) =>
    setExpandedMap((prev) => ({ ...prev, [key]: !prev[key] }));

  const handleCopyError = (key: string, text: string) => {
    void navigator.clipboard?.writeText(text).then(() => {
      setCopiedKey(key);
      window.setTimeout(() => {
        setCopiedKey((current) => (current === key ? null : current));
      }, 1600);
    }).catch(() => {});
  };

  const toggleFilter = (mode: FilterMode) =>
    setFilter((prev) => (prev === mode ? 'all' : mode));

  const pct = (n: number) => (total > 0 ? `${(n / total) * 100}%` : '0%');
  const activeTotal = okCount + errorCount + testingCount;

  return (
    <section
      className="llm-probe-results"
      data-summary={summaryState}
      aria-label={t('config.llm_probe_title')}
    >
      <header className="llm-probe-header">
        <div className="llm-probe-heading">
          <span className="llm-probe-heading-icon" data-state={summaryState} aria-hidden="true">
            <HeaderIcon size={17} className={summaryState === 'testing' ? 'llm-probe-spin' : undefined} />
          </span>
          <div className="llm-probe-heading-copy">
            <h3>{t('config.llm_probe_title')}</h3>
            <p role="status">
              {testing
                ? t('config.llm_probe_progress_label', { done, total })
                : t('config.llm_test_summary', { ok: okCount, total: activeTotal || total })}
            </p>
          </div>
        </div>

        <div className="llm-probe-controls">
          <div className="llm-probe-counts" role="group" aria-label={t('config.llm_probe_title')}>
            <button
              type="button"
              className="llm-probe-filter"
              data-state="all"
              aria-pressed={activeFilter === 'all'}
              onClick={() => setFilter('all')}
            >
              {t('config.llm_probe_filter_all')}
              <b>{total}</b>
            </button>
            <button
              type="button"
              className="llm-probe-filter"
              data-state="ok"
              aria-pressed={activeFilter === 'ok'}
              onClick={() => toggleFilter('ok')}
            >
              <span className="llm-probe-dot" aria-hidden="true" />
              {t('config.llm_test_ok')}
              <b>{okCount}</b>
            </button>
            <button
              type="button"
              className="llm-probe-filter"
              data-state="error"
              aria-pressed={activeFilter === 'error'}
              onClick={() => toggleFilter('error')}
            >
              <span className="llm-probe-dot" aria-hidden="true" />
              {t('config.llm_test_failed')}
              <b>{errorCount}</b>
            </button>
            {skippedCount > 0 && (
              <button
                type="button"
                className="llm-probe-filter"
                data-state="skipped"
                aria-pressed={activeFilter === 'skipped'}
                onClick={() => toggleFilter('skipped')}
              >
                <span className="llm-probe-dot" aria-hidden="true" />
                {t('config.llm_test_skipped')}
                <b>{skippedCount}</b>
              </button>
            )}
          </div>

          {(onRerun || onClear) && !testing && (
            <div className="llm-probe-header-actions">
              {onRerun && (
                <button
                  type="button"
                  className="llm-probe-icon-btn"
                  title={t('config.llm_probe_rerun')}
                  aria-label={t('config.llm_probe_rerun')}
                  onClick={onRerun}
                >
                  <RotateCw size={14} aria-hidden="true" />
                </button>
              )}
              {onClear && (
                <button
                  type="button"
                  className="llm-probe-icon-btn"
                  title={t('config.llm_probe_clear')}
                  aria-label={t('config.llm_probe_clear')}
                  onClick={onClear}
                >
                  <X size={14} aria-hidden="true" />
                </button>
              )}
            </div>
          )}
        </div>
      </header>

      <div
        className="llm-probe-progress"
        role="progressbar"
        aria-label={t('config.llm_probe_title')}
        aria-valuemin={0}
        aria-valuemax={total}
        aria-valuenow={done}
      >
        <span className="llm-probe-seg" data-state="ok" style={{ width: pct(okCount) }} />
        <span className="llm-probe-seg" data-state="error" style={{ width: pct(errorCount) }} />
        <span className="llm-probe-seg" data-state="skipped" style={{ width: pct(skippedCount) }} />
        {testing && <span className="llm-probe-seg" data-state="testing" style={{ width: pct(testingCount) }} />}
      </div>

      {filteredEntries.length > 0 ? (
        <div className="llm-probe-list">
          {filteredEntries.map((group) => {
            const key = group[0].key;
            return (
              <ProbeRow
                key={key}
                group={group}
                result={results[key]}
                expandedRoutes={Boolean(expandedMap[key])}
                onToggleRoutes={() => toggleRoutes(key)}
                onCopyError={handleCopyError}
                copiedKey={copiedKey}
              />
            );
          })}
        </div>
      ) : (
        activeFilter === 'all' &&
        skippedEntries.length === 0 && (
          <p className="llm-probe-empty">{t('config.llm_probe_empty_connections')}</p>
        )
      )}

      {activeFilter === 'all' && skippedEntries.length > 0 && (
        <details className="llm-probe-skipped-drawer" open={probedEntries.length === 0}>
          <summary>
            <ChevronRight size={14} aria-hidden="true" />
            <MinusCircle size={13} aria-hidden="true" />
            <span>{t('config.llm_probe_skipped_group', { count: skippedEntries.length })}</span>
          </summary>
          <div className="llm-probe-list llm-probe-list-skipped">
            {skippedEntries.map((group) => {
              const key = group[0].key;
              return (
                <ProbeRow
                  key={key}
                  group={group}
                  result={results[key]}
                  expandedRoutes={Boolean(expandedMap[key])}
                  onToggleRoutes={() => toggleRoutes(key)}
                  onCopyError={handleCopyError}
                  copiedKey={copiedKey}
                />
              );
            })}
          </div>
        </details>
      )}

      <footer className="llm-probe-footnote">
        <Info size={12} aria-hidden="true" />
        <span>{t('config.llm_probe_shared')}</span>
      </footer>
    </section>
  );
}
