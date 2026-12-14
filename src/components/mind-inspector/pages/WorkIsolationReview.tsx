import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';

interface IsolationPreview {
  revision: string;
  diff: string | null;
  truncated: boolean;
  files: { path: string; revision: string }[];
}

export function WorkIsolationReview({ sessionId, source, running }: {
  sessionId: string;
  source: string;
  running: boolean;
}) {
  const { i18n } = useTranslation();
  const label = (zh: string, en: string, ja: string) =>
    i18n.language.startsWith('ja') ? ja : i18n.language.startsWith('en') ? en : zh;
  const [preview, setPreview] = useState<IsolationPreview | null>(null);
  const [copied, setCopied] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const refresh = async () => {
    setBusy(true);
    setMessage('');
    setPreview(null);
    try {
      setPreview(await invoke<IsolationPreview>('coding_isolation_preview', { sessionId }));
    } catch (error) {
      setMessage(String(error));
    } finally {
      setBusy(false);
    }
  };
  const apply = async (revision: string, file?: string) => {
    setBusy(true);
    setMessage('');
    try {
      await invoke('coding_isolation_apply', { sessionId, revision, file });
      if (file) setCopied(previous => [...previous, `${file}:${revision}`]);
      else setPreview(null);
      setMessage(label('已应用到原目录。', 'Applied to the original directory.', '元のディレクトリに適用しました。'));
    } catch (error) {
      setMessage(String(error));
    } finally {
      setBusy(false);
    }
  };
  return <section className="codex-delivery-card">
    <header><h3>{label('隔离工作区', 'Isolated workspace', '分離ワークスペース')}</h3></header>
    <p className="codex-delivery-file" title={source}>{source}</p>
    <button type="button" className="codex-goalplan-btn" onClick={() => void refresh()} disabled={running || busy}>
      {label('预览待交付改动', 'Preview changes', '変更をプレビュー')}
    </button>
    {preview?.truncated && <p>{label('预览已截断。', 'Preview truncated.', 'プレビューは一部のみ表示しています。')}</p>}
    {preview?.diff && <>
      <pre className="codex-isolation-diff">{preview.diff}</pre>
      <button type="button" className="codex-goalplan-btn" disabled={busy || running} onClick={() => void apply(preview.revision)}>
        {label('将差异应用到原目录', 'Apply diff to original directory', '差分を元のディレクトリに適用')}
      </button>
    </>}
    {preview?.files.map(file => <div className="codex-delivery-row" key={file.path}>
      <span className="codex-delivery-file">{file.path}</span>
      <button type="button" className="codex-goalplan-btn" disabled={busy || running || copied.includes(`${file.path}:${file.revision}`)}
        onClick={() => void apply(file.revision, file.path)}>
        {label('复制到原目录', 'Copy to original directory', '元のディレクトリにコピー')}
      </button>
    </div>)}
    {preview && !preview.diff && !preview.files.length && <p>{label('没有待交付改动。', 'No changes to deliver.', '適用する変更はありません。')}</p>}
    {message && <p role="status">{message}</p>}
  </section>;
}
