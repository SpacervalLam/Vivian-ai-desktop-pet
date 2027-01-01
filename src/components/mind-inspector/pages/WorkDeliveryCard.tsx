import React from 'react';
import { useNavigation } from '../NavigationContext';
import { Download, FileCheck2, FileText } from 'lucide-react';
import { useTranslation } from 'react-i18next';

export interface WorkArtifact {
  id: string;
  name: string;
  source: string;
  created_at: number;
  note: string;
}

interface Evidence {
  tool_call_id: string;
  tool: string;
  success: boolean;
}

export interface WorkEvidenceDetail {
  command?: string;
  source?: string;
  receipt?: string;
  images: { media_type: string; data: string; name?: string | null }[];
}

export interface WorkDelivery {
  id: string;
  artifact_ids: string[];
  revision?: number;
  changes?: { path: string; diff: string }[];
  result: {
    summary: string;
    remaining_work: string[];
    evidence: Evidence[];
    verification: Evidence[];
    artifacts: { path: string; exists: boolean }[];
  };
}

export function deliveryReply(messages: { role: string; content: string; timestamp: number; interjected?: boolean | null; guided?: boolean | null }[], artifacts: WorkArtifact[]): number {
  if (!artifacts.length) return -1;
  const deliveredAt = Math.max(...artifacts.map(artifact => artifact.created_at));
  let reply = -1;
  for (let index = 0; index < messages.length; index++) {
    const message = messages[index];
    if (message.timestamp < deliveredAt) continue;
    if (message.role === 'user' && !message.interjected && !message.guided) break;
    if (message.role === 'assistant' && message.content.trim()) reply = index;
  }
  return reply;
}

function relPath(filePath: string, cwd: string): string {
  if (!cwd) return filePath;
  const norm = filePath.replace(/\\/g, '/');
  const cwdNorm = cwd.replace(/\\/g, '/').replace(/\/+$/, '');
  const winDrive = /^[a-z]:\//i.test(norm) && /^[a-z]:\//i.test(cwdNorm);
  const matches = winDrive
    ? norm.toLowerCase().startsWith(cwdNorm.toLowerCase() + '/')
    : norm.startsWith(cwdNorm + '/');
  return matches ? norm.slice(cwdNorm.length + 1) : norm;
}

function normKey(filePath: string): string {
  const norm = filePath.replace(/\\/g, '/');
  return /^[a-z]:\//i.test(norm) ? norm.toLowerCase() : norm;
}

function renderDiffLines(diff: string) {
  return (
    <pre className="codex-isolation-diff codex-delivery-diff">
      {diff.split('\n').map((line, index) => {
        const cls = line.startsWith('+++') || line.startsWith('---')
          ? 'codex-diff-meta'
          : line.startsWith('@@')
            ? 'codex-diff-hunk'
            : line.startsWith('+')
              ? 'codex-diff-add'
              : line.startsWith('-')
                ? 'codex-diff-del'
                : undefined;
        return <span key={index} className={cls}>{line}{'\n'}</span>;
      })}
    </pre>
  );
}

export function WorkDeliveryCard({
  artifacts,
  deliveries,
  evidenceDetails,
  copied = false,
  onSave,
  onShare,
  cwd = '',
  onOpen,
  cardRef,
}: {
  artifacts: WorkArtifact[];
  deliveries: WorkDelivery[];
  evidenceDetails?: (callId: string) => WorkEvidenceDetail;
  copied?: boolean;
  onSave?: (artifact: WorkArtifact) => void;
  onShare?: () => void;
  cwd?: string;
  onOpen?: (path: string) => void;
  cardRef?: React.Ref<HTMLElement>;
}) {
  const navigation = useNavigation();
  const { t, i18n } = useTranslation();
  const label = (zh: string, en: string, ja: string) =>
    i18n.language.startsWith('ja') ? ja : i18n.language.startsWith('en') ? en : zh;
  if (!artifacts.length && !deliveries.length) return null;

  const groups = new Map<string, WorkArtifact[]>();
  for (const artifact of [...artifacts].sort((a, b) => b.created_at - a.created_at)) {
    const key = normKey(artifact.source);
    const group = groups.get(key);
    if (group) group.push(artifact);
    else groups.set(key, [artifact]);
  }

  const version = (artifact: WorkArtifact, latest: boolean) => (
    <div className="codex-delivery-row" key={artifact.id}>
      <div className="codex-delivery-file" title={artifact.source}>
        {latest && <strong>{artifact.name}</strong>}
        <time dateTime={new Date(artifact.created_at).toISOString()}>{new Date(artifact.created_at).toLocaleString()}</time>
        {latest && artifact.note && <span>{artifact.note}</span>}
      </div>
      {onSave && (
        <button
          type="button"
          className="codex-goalplan-btn"
          onClick={() => onSave(artifact)}
          aria-label={`${t('workbench.saveArtifact')} · ${artifact.name} · ${new Date(artifact.created_at).toLocaleString()}`}
        >
          <Download size={13} aria-hidden /> {t('workbench.artifactSaveShort')}
        </button>
      )}
    </div>
  );

  const hasDeliveries = deliveries.length > 0;
  const cardTitle = hasDeliveries
    ? label('交付验收', 'Delivery review', '成果確認')
    : t('workbench.deliveryFiles');

  return (
    <section
      className="codex-info-card codex-delivery-overview"
      aria-label={cardTitle}
      ref={cardRef}
      tabIndex={-1}
    >
      <div className="codex-info-title">
        {hasDeliveries ? <FileCheck2 size={13} aria-hidden /> : <FileText size={13} aria-hidden />}
        <span>{cardTitle}</span>
        <span className="codex-deliverable-count">{hasDeliveries ? deliveries.length : groups.size}</span>
      </div>

      {deliveries.map((delivery, index) => {
        const diffs = (delivery.changes ?? []).filter(change => change.diff);
        const diffKeys = new Set(diffs.map(change => normKey(change.path)));
        const extraFiles = delivery.result.artifacts.filter(file => !diffKeys.has(normKey(file.path)));
        const verificationIds = new Set(delivery.result.verification.map(item => item.tool_call_id));
        const evidenceItems = [
          ...new Map(
            [...delivery.result.verification, ...delivery.result.evidence].map(item => [item.tool_call_id, item]),
          ).values(),
        ];
        const verificationCount = delivery.result.verification.length;
        const extraEvidenceCount = evidenceItems.length - verificationCount;
        const boundArtifacts = deliveries.length > 1
          ? delivery.artifact_ids
              .map(id => artifacts.find(item => item.id === id))
              .filter((item): item is WorkArtifact => !!item)
          : [];

        return (
          <details className="codex-delivery-history" key={delivery.id}>
            <summary className="codex-delivery-summary">
              <span className="codex-delivery-summary-title">
                {index === 0
                  ? label('本次交付验收', 'Latest delivery review', '最新の成果を確認')
                  : label('历史交付验收', 'Previous delivery review', '過去の成果を確認')}
              </span>
              <span className="codex-delivery-summary-rev">
                {delivery.revision ? `v${delivery.revision} · ` : ''}{delivery.id.slice(0, 8)}
              </span>
              {(diffs.length > 0 || verificationCount > 0 || extraEvidenceCount > 0 || delivery.result.remaining_work.length > 0) && (
                <span className="codex-delivery-badges">
                  {diffs.length > 0 && (
                    <span className="codex-delivery-badge">{diffs.length} Diff</span>
                  )}
                  {verificationCount > 0 && (
                    <span className="codex-delivery-badge is-ok">
                      {label(`${verificationCount} 验证`, `${verificationCount} checks`, `${verificationCount} 検証`)}
                    </span>
                  )}
                  {extraEvidenceCount > 0 && (
                    <span className="codex-delivery-badge">
                      {label(`${extraEvidenceCount} 证据`, `${extraEvidenceCount} evidence`, `${extraEvidenceCount} 根拠`)}
                    </span>
                  )}
                  {delivery.result.remaining_work.length > 0 && (
                    <span className="codex-delivery-badge is-warn">
                      {label(
                        `${delivery.result.remaining_work.length} 待办`,
                        `${delivery.result.remaining_work.length} remaining`,
                        `${delivery.result.remaining_work.length} 残り`,
                      )}
                    </span>
                  )}
                </span>
              )}
            </summary>

            <div className="codex-delivery-body">
              {boundArtifacts.length > 0 && (
                <div className="codex-delivery-section">
                  {boundArtifacts.map(artifact => version(artifact, true))}
                </div>
              )}

              {(diffs.length > 0 || extraFiles.length > 0) && (
                <div className="codex-delivery-section">
                  <h4>{label('变更与 Diff', 'Changes & diff', '変更と差分')}</h4>
                  {diffs.map(change => (
                    <details className="codex-delivery-sub" key={change.path}>
                      <summary title={change.path}>
                        <span className="codex-delivery-path">{relPath(change.path, cwd)}</span>
                      </summary>
                      {renderDiffLines(change.diff)}
                    </details>
                  ))}
                  {extraFiles.map(file => {
                    const display = relPath(file.path, cwd);
                    return onOpen && file.exists ? (
                      <button
                        type="button"
                        key={file.path}
                        className="codex-delivery-file-link"
                        title={file.path}
                        onClick={() => onOpen(file.path)}
                      >
                        <FileText size={11} aria-hidden />
                        <span>{display}</span>
                      </button>
                    ) : (
                      <div key={file.path} className="codex-delivery-file-item" title={file.path}>
                        <FileText size={11} aria-hidden />
                        <span>{display}</span>
                        {!file.exists && (
                          <em className="codex-delivery-missing">{label('已移除', 'removed', '削除済み')}</em>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}

              <div className="codex-delivery-section">
                <h4>{label('验证与证据', 'Verification & evidence', '検証と根拠')}</h4>
                {!evidenceItems.length && (
                  <p className="codex-delivery-empty">
                    {label('没有提交验证记录。', 'No verification recorded.', '検証の記録はありません。')}
                  </p>
                )}
                {evidenceItems.map(item => {
                  const detail = evidenceDetails?.(item.tool_call_id) ?? { images: [] };
                  const isVerify = verificationIds.has(item.tool_call_id);
                  const hint = detail.command || (detail.source ? relPath(detail.source, cwd) : '') || item.tool_call_id;
                  return (
                    <details className="codex-delivery-sub" key={item.tool_call_id}>
                      <summary title={detail.command || detail.source || item.tool_call_id}>
                        <span className={`codex-delivery-status ${item.success ? 'ok' : 'fail'}`}>
                          {item.success ? '✓' : '×'}
                        </span>
                        <span className="codex-delivery-tool">{item.tool}</span>
                        <span className="codex-delivery-kind">
                          {isVerify ? label('验证', 'check', '検証') : label('证据', 'evidence', '根拠')}
                        </span>
                        <span className="codex-delivery-hint">{hint}</span>
                      </summary>
                      <div className="codex-delivery-evidence-body">
                        {detail.command && <code className="codex-delivery-cmd">{detail.command}</code>}
                        {detail.source && <p className="codex-delivery-source" title={detail.source}>{detail.source}</p>}
                        {detail.receipt && <pre className="codex-isolation-diff">{detail.receipt}</pre>}
                        {detail.images
                          .filter(image => /^(image\/(?:png|jpeg|webp|gif))$/.test(image.media_type))
                          .map((image, imgIdx) => (
                            <img
                              className="codex-review-image"
                              loading="lazy"
                              key={imgIdx}
                              src={`data:${image.media_type};base64,${image.data}`}
                              alt={image.name || label('验证截图', 'Verification screenshot', '検証画像')}
                            />
                          ))}
                      </div>
                    </details>
                  );
                })}
              </div>

              {delivery.result.remaining_work.length > 0 && (
                <div className="codex-delivery-section">
                  <h4>{label('未完成事项', 'Remaining work', '残りの作業')}</h4>
                  <ul className="codex-delivery-remaining">
                    {delivery.result.remaining_work.map((item, remIdx) => (
                      <li key={remIdx}>
                        <span>{item}</span>
                        {navigation && item.trim() && (
                          <button
                            type="button"
                            className="codex-goalplan-btn ghost"
                            onClick={() => navigation.navigateTo('planner', { sub: 'todo', workFollowUp: item.trim() })}
                          >
                            {t('tool_confirm.todo_add')}
                          </button>
                        )}
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </div>
          </details>
        );
      })}

      {artifacts.length > 0 && (
        <div className={hasDeliveries ? 'codex-delivery-section codex-delivery-artifacts' : 'codex-delivery-artifacts'}>
          {hasDeliveries && <h4>{t('workbench.deliveryFiles')}</h4>}
          {[...groups].map(([key, [latest, ...history]]) => (
            <div className="codex-delivery-group" key={key}>
              {version(latest, true)}
              {history.length > 0 && (
                <details className="codex-delivery-history">
                  <summary>{t('workbench.artifactHistory', { count: history.length })}</summary>
                  {history.map(artifact => version(artifact, false))}
                </details>
              )}
            </div>
          ))}
          {onShare && (
            <footer className="codex-delivery-footer">
              <button type="button" className="codex-goalplan-btn ghost" onClick={onShare}>
                {t('workbench.artifactShareCode')}
              </button>
              {copied && <span role="status">{t('workbench.artifactCodeCopied')}</span>}
            </footer>
          )}
        </div>
      )}
    </section>
  );
}
