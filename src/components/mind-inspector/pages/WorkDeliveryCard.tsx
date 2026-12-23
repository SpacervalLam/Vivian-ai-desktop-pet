import React from 'react';
import { useNavigation } from '../NavigationContext';
import { Download, FileText } from 'lucide-react';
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

export function WorkDeliveryCard({ artifacts, deliveries, evidenceDetails, copied, onSave, onShare, cardRef }: {
  artifacts: WorkArtifact[];
  deliveries: WorkDelivery[];
  evidenceDetails: (callId: string) => { command?: string; source?: string; receipt?: string;
    images: { media_type: string; data: string; name?: string | null }[] };
  copied: boolean;
  onSave: (artifact: WorkArtifact) => void;
  onShare: () => void;
  cardRef: React.Ref<HTMLElement>;
}) {
  const navigation = useNavigation();
  const { t, i18n } = useTranslation();
  const label = (zh: string, en: string, ja: string) =>
    i18n.language.startsWith('ja') ? ja : i18n.language.startsWith('en') ? en : zh;
  if (!artifacts.length && !deliveries.length) return null;
  const groups = new Map<string, WorkArtifact[]>();
  for (const artifact of [...artifacts].sort((a, b) => b.created_at - a.created_at)) {
    const path = artifact.source.replace(/\\/g, '/');
    const key = /^[a-z]:\//i.test(path) ? path.toLowerCase() : path;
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
      <button type="button" className="codex-goalplan-btn" onClick={() => onSave(artifact)}
        aria-label={`${t('workbench.saveArtifact')} · ${artifact.name} · ${new Date(artifact.created_at).toLocaleString()}`}>
        <Download size={13} aria-hidden /> {t('workbench.artifactSaveShort')}
      </button>
    </div>
  );
  return <section className="codex-delivery-card" aria-label={t('workbench.deliveryFiles')} ref={cardRef} tabIndex={-1}>
    <header><FileText size={15} aria-hidden /><h3>{t('workbench.deliveryFiles')}</h3></header>
    {[...groups].map(([key, [latest, ...history]]) => <div className="codex-delivery-group" key={key}>
      {version(latest, true)}
      {history.length > 0 && <details className="codex-delivery-history">
        <summary>{t('workbench.artifactHistory', { count: history.length })}</summary>
        {history.map(artifact => version(artifact, false))}
      </details>}
    </div>)}
    {deliveries.map((delivery, index) => <details className="codex-delivery-history" key={delivery.id}>
      <summary>{index === 0 ? label('本次交付验收', 'Latest delivery review', '最新の成果を確認')
        : label('历史交付验收', 'Previous delivery review', '過去の成果を確認')} · {delivery.revision ? `v${delivery.revision} · ` : ''}{delivery.id.slice(0, 8)}</summary>
      <p>{delivery.result.summary}</p>
      {delivery.artifact_ids.map(id => {
        const artifact = artifacts.find(item => item.id === id);
        return artifact ? version(artifact, true) : null;
      })}
      {delivery.result.artifacts.map(file => <div key={file.path} className="codex-delivery-file">{file.path}</div>)}
      {delivery.changes?.filter(change => change.diff).map(change => <details key={change.path}>
        <summary>{change.path}</summary><pre className="codex-isolation-diff">{change.diff}</pre>
      </details>)}
      <h4>{label('验证', 'Verification', '検証')}</h4>
      {!delivery.result.verification.length && <p>{label('没有提交验证记录。', 'No verification recorded.', '検証の記録はありません。')}</p>}
      {[...new Map([...delivery.result.verification, ...delivery.result.evidence].map(item => [item.tool_call_id, item])).values()].map(item => {
        const detail = evidenceDetails(item.tool_call_id);
        return <details key={item.tool_call_id}>
          <summary>{item.success ? '✓' : '×'} {item.tool} · {item.tool_call_id}</summary>
          {detail.command && <code>{detail.command}</code>}
          {detail.source && <p>{detail.source}</p>}
          {detail.receipt && <pre className="codex-isolation-diff">{detail.receipt}</pre>}
          {detail.images.filter(image => /^(image\/(?:png|jpeg|webp|gif))$/.test(image.media_type)).map((image, index) =>
            <img className="codex-review-image" loading="lazy" key={index} src={`data:${image.media_type};base64,${image.data}`}
              alt={image.name || label('验证截图', 'Verification screenshot', '検証画像')} />)}
        </details>;
      })}
      {delivery.result.remaining_work.length > 0 && <ul>{delivery.result.remaining_work.map((item, index) => <li key={index}>
        {item}{' '}
        {navigation && item.trim() && <button type="button" className="codex-goalplan-btn ghost"
          onClick={() => navigation.navigateTo('planner', { sub: 'todo', workFollowUp: item.trim() })}>
          {t('tool_confirm.todo_add')}
        </button>}
      </li>)}</ul>}
    </details>)}
    {artifacts.length > 0 && <footer><button type="button" className="codex-goalplan-btn ghost" onClick={onShare}>{t('workbench.artifactShareCode')}</button>
      {copied && <span role="status">{t('workbench.artifactCodeCopied')}</span>}
    </footer>}
  </section>;
}
