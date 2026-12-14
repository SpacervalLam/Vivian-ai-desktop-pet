import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { RefreshCw, FileDiff as FileDiffIcon, MessageSquare, X, Maximize2, Minimize2, ChevronUp, ChevronDown, Undo2 } from 'lucide-react';
import { diffLines, readReviewComments, reviewPrompt, reviewStorageKey,
  type ChangesSnapshot, type DiffLine, type DiffScope, type FileDiff, type ReviewComment } from './changeReviewModel';
import ChangesFileTree from './ChangesFileTree';
import ReviewDiffView from './ReviewDiffView';
import './changeReviewStrings';
import './ChangesPanel.css';
import { getMindPortalRoot } from '../mindPortal';
import { useMindConfirm } from '../MindConfirmDialog';

interface Props {
  workspace: string;
  onOpen: (path: string, line?: number) => void;
  onAddToChat: (text: string) => void;
  fallback: React.ReactNode;
}

export default function ChangesPanel({ workspace, onOpen, onAddToChat, fallback }: Props) {
  const { t } = useTranslation();
  const { confirm: confirmAction, dialog: confirmDialog } = useMindConfirm();
  const [scope, setScope] = useState<DiffScope>('all');
  const [snapshot, setSnapshot] = useState<ChangesSnapshot | null>(null);
  const [selected, setSelected] = useState('');
  const [filter, setFilter] = useState('');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const [diff, setDiff] = useState<FileDiff | null>(null);
  const [diffError, setDiffError] = useState('');
  const [diffLoading, setDiffLoading] = useState(false);
  const [revision, setRevision] = useState(0);
  const [refreshTick, setRefreshTick] = useState(0);
  const [anchor, setAnchor] = useState<{ row: DiffLine; revision: string; side: 'old' | 'new' } | null>(null);
  const [body, setBody] = useState('');
  const [comments, setComments] = useState<ReviewComment[]>(() => readReviewComments(workspace));
  const commentsWorkspaceRef = useRef(workspace);
  const [storageError, setStorageError] = useState(false);
  const [wideOpen, setWideOpen] = useState(false);
  const listRequest = useRef(0);
  const diffRequest = useRef(0);
  const pendingDiffs = useRef(0);
  const refresh = useCallback(() => setRefreshTick(v => v + 1), []);

  useEffect(() => {
    if (!wideOpen) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') setWideOpen(false); };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [wideOpen]);

  useEffect(() => {
    if (!workspace) return;
    let disposed = false, busy = false;
    const load = async () => {
      if (busy) return;
      busy = true;
      const request = ++listRequest.current;
      setLoading(true);
      try {
        const next = await invoke<ChangesSnapshot>('git_changed_files', { workingDirectory: workspace, scope });
        if (disposed || request !== listRequest.current) return;
        setSnapshot(next); setError('');
        setSelected(current => next.files.some(file => file.path === current) ? current : '');
        setRevision(value => value + 1);
      } catch (e) {
        if (!disposed && request === listRequest.current) setError(String(e));
      } finally {
        busy = false;
        if (!disposed && request === listRequest.current) setLoading(false);
      }
    };
    void load();
    const backgroundLoad = () => { if (!pendingDiffs.current && document.visibilityState === 'visible') void load(); };
    const timer = window.setInterval(backgroundLoad, 5000);
    window.addEventListener('focus', backgroundLoad);
    return () => { disposed = true; window.clearInterval(timer); window.removeEventListener('focus', backgroundLoad); };
  }, [workspace, scope, refreshTick]);

  useEffect(() => {
    const request = ++diffRequest.current;
    setDiffError('');
    if (!selected || !snapshot?.is_repo || error) { setDiff(null); setDiffLoading(false); return; }
    let disposed = false;
    setDiffLoading(true);
    pendingDiffs.current++;
    invoke<FileDiff>('git_file_diff', { workingDirectory: workspace, path: selected, scope })
      .then(next => { if (!disposed && request === diffRequest.current) setDiff(current => current?.revision === next.revision ? current : next); })
      .catch(e => { if (!disposed && request === diffRequest.current) setDiffError(String(e)); })
      .finally(() => { pendingDiffs.current--; if (!disposed && request === diffRequest.current) setDiffLoading(false); });
    return () => { disposed = true; };
  }, [workspace, selected, scope, revision, snapshot?.is_repo, error]);

  useEffect(() => {
    if (commentsWorkspaceRef.current !== workspace) {
      commentsWorkspaceRef.current = workspace;
      setComments(workspace ? readReviewComments(workspace) : []);
      setAnchor(null);
      setBody('');
      return;
    }
    if (!workspace) return;
    try { localStorage.setItem(reviewStorageKey(workspace), JSON.stringify(comments)); setStorageError(false); }
    catch { setStorageError(true); }
  }, [workspace, comments]);

  const file = snapshot?.files.find(item => item.path === selected);
  const rows = useMemo(() => diff ? diffLines(diff.patch) : [], [diff]);
  const stats = useMemo(() => rows.reduce((counts, row) => {
    if (row.kind === 'add') counts.added++;
    if (row.kind === 'delete') counts.removed++;
    return counts;
  }, { added: 0, removed: 0 }), [rows]);
  const selectFile = useCallback((path: string) => {
    if (path === selected) return;
    setSelected(path); setDiff(null); setAnchor(null); setBody('');
  }, [selected]);
  const beginComment = useCallback((row: DiffLine, side: 'old' | 'new') => {
    if (!diff) return;
    setAnchor({ row, revision: diff.revision, side }); setBody('');
  }, [diff]);
  const saveComment = () => {
    if (!anchor || !diff || !body.trim() || comments.length >= 100) return;
    const line = anchor.side === 'old' ? anchor.row.oldLine : anchor.row.newLine;
    if (!line) return;
    setComments(previous => [...previous, { id: crypto.randomUUID(), path: selected, scope,
      revision: anchor.revision, side: anchor.side, line,
      quote: anchor.row.text.slice(1), body: body.trim() }]);
    setAnchor(null); setBody('');
  };

  const files = snapshot?.files ?? [];
  const selectedIndex = files.findIndex(item => item.path === selected);
  const stepFile = (delta: number) => {
    if (!files.length) return;
    const nextIdx = selectedIndex < 0 ? 0 : (selectedIndex + delta + files.length) % files.length;
    selectFile(files[nextIdx].path);
  };
  const requestRevertFile = () => {
    if (!selected) return;
    const targetFile = selected;
    void confirmAction({
      title: t('changeReview.revertShort', { defaultValue: '撤销' }),
      message: t('changeReview.revertConfirm', {
        path: targetFile,
        defaultValue: `确定让助手撤销并回滚文件「${targetFile}」当前未提交的改动吗？`,
      }),
      danger: true,
    }).then((ok) => {
      if (!ok) return;
      onAddToChat(
        t('changeReview.revertPrompt', {
          path: targetFile,
          defaultValue: `请撤销并回滚文件 \`${targetFile}\` 当前未提交的改动，恢复为改动前的状态。`,
        }),
      );
      if (wideOpen) setWideOpen(false);
    });
  };

  if (!workspace) return <div className="codex-changes-empty">{t('changeReview.noWorkspace')}</div>;
  const content = <section className={`change-review${wideOpen ? ' is-wide' : ''}`}>
    <div className="change-review-heading"><FileDiffIcon size={14} /><strong>{t('changeReview.title')}</strong>
      <button type="button" onClick={() => setWideOpen(v => !v)} title={wideOpen ? t('changeReview.exitWide', { defaultValue: '退出宽屏审查' }) : t('changeReview.enterWide', { defaultValue: '宽屏审查模式' })} aria-label={wideOpen ? t('changeReview.exitWide', { defaultValue: '退出宽屏审查' }) : t('changeReview.enterWide', { defaultValue: '宽屏审查模式' })}>{wideOpen ? <Minimize2 size={14} /> : <Maximize2 size={14} />}</button>
      <button type="button" onClick={refresh} disabled={loading || diffLoading} title={t('changeReview.refresh')} aria-label={t('changeReview.refresh')}><RefreshCw size={14} /></button>
    </div>
    <div className="change-review-scopes" role="group" aria-label={t('changeReview.title')}>
      {(['all', 'staged', 'unstaged'] as const).map(value => <button key={value} type="button" aria-pressed={scope === value}
        onClick={() => { if (scope !== value) { setSnapshot(null); selectFile(''); setScope(value); } }}>{t(`changeReview.${value}`)}</button>)}
    </div>
    {error && <div className="change-review-error" role="alert">{error}<button type="button" onClick={refresh}>{t('changeReview.retry')}</button></div>}
    {loading && !snapshot && <p role="status">{t('changeReview.loading')}</p>}
    {snapshot && !snapshot.is_repo ? <><p>{t('changeReview.notRepo')}</p>{fallback}</> : snapshot && <div className="change-review-body">
      <div className="change-review-tree-col">
        <input className="change-review-filter" value={filter} onChange={e => setFilter(e.target.value)} placeholder={t('changeReview.search')} aria-label={t('changeReview.search')} />
        {snapshot.truncated && <p role="status">{t('changeReview.truncated')}</p>}
        {!snapshot.files.length && <p>{t('changeReview.empty')}</p>}
        <div className="change-review-file-count">{t('changeReview.files', { count: snapshot.files.length })}</div>
        {snapshot.files.length > 0 && <ChangesFileTree files={snapshot.files} selected={selected} filter={filter} onSelect={selectFile} />}
      </div>
      <div className="change-review-diff-col">
      {selected ? <div className="change-review-detail">
        <div className="change-review-path">
          <span>{file?.original_path ? `${file.original_path} → ${selected}` : selected}</span>
          {files.length > 1 && (
            <span className="change-review-file-nav">
              <button type="button" onClick={() => stepFile(-1)} title={t('changeReview.prevFile', { defaultValue: '上一个文件' })} aria-label={t('changeReview.prevFile', { defaultValue: '上一个文件' })}><ChevronUp size={13} /></button>
              <small>{selectedIndex + 1}/{files.length}</small>
              <button type="button" onClick={() => stepFile(1)} title={t('changeReview.nextFile', { defaultValue: '下一个文件' })} aria-label={t('changeReview.nextFile', { defaultValue: '下一个文件' })}><ChevronDown size={13} /></button>
            </span>
          )}
          <button type="button" className="change-review-revert-btn" onClick={requestRevertFile} title={t('changeReview.revertWithAgent', { defaultValue: '让助手撤销此文件改动' })}><Undo2 size={12} /> {t('changeReview.revertShort', { defaultValue: '撤销' })}</button>
          {file?.worktree_status !== 'D' && file?.index_status !== 'D' &&
          <button type="button" onClick={() => onOpen(`${snapshot.root}/${selected}`)}>{t('changeReview.open')}</button>}</div>
        {diffLoading && <p role="status">{t('changeReview.loading')}</p>}
        {diffError && <p className="change-review-error" role="alert">{diffError}</p>}
        {diff?.binary ? <p>{t('changeReview.binary')}</p> : diff && <>
          <p className="change-review-hint">{t('changeReview.commentHint')}</p>
          <div className="change-review-stats"><span>+{stats.added}</span><span>−{stats.removed}</span></div>
          {diff.patch ? <ReviewDiffView key={`${workspace}:${scope}:${selected}:${wideOpen ? 'wide' : 'pane'}`} path={selected} diff={diff} rows={rows}
            maxHeight={wideOpen ? Math.max(420, window.innerHeight - 250) : 440}
            onComment={beginComment} /> : <p>{t('changeReview.noDiff')}</p>}
        </>}
        {diff?.truncated && <p role="status">{t('changeReview.truncated')}</p>}
        {anchor && <div className="change-review-editor">
          <strong>{t(`changeReview.${anchor.side}`)} : {anchor.side === 'old' ? anchor.row.oldLine : anchor.row.newLine}</strong>
          <pre>{anchor.row.text.slice(1)}</pre>
          {diff && diff.revision !== anchor.revision && <p role="status">{t('changeReview.stale')}</p>}
          <textarea autoFocus value={body} onChange={e => setBody(e.target.value)} maxLength={8000} placeholder={t('changeReview.commentPlaceholder')} aria-label={t('changeReview.commentPlaceholder')} />
          <div><button type="button" disabled={!body.trim() || comments.length >= 100} onClick={saveComment}>{t('changeReview.save')}</button>
            <button type="button" onClick={() => { setAnchor(null); setBody(''); }}>{t('changeReview.cancel')}</button></div>
          {comments.length >= 100 && <p>{t('changeReview.limit')}</p>}
        </div>}
      </div> : snapshot.files.length > 0 && <p>{t('changeReview.choose')}</p>}
      </div>
    </div>}
    {comments.length > 0 && <div className="change-review-comments">
      <strong><MessageSquare size={13} /> {t('changeReview.comments', { count: comments.length })}</strong>
      {comments.map(comment => <article key={comment.id}>
        <div><span>{comment.path} · {t(`changeReview.${comment.scope}`)} · {t(`changeReview.${comment.side}`)}:{comment.line}</span>
          <button type="button" title={t('changeReview.remove')} aria-label={t('changeReview.remove')} onClick={() => setComments(previous => previous.filter(c => c.id !== comment.id))}><X size={13} /></button></div>
        <blockquote>{comment.quote}</blockquote><p>{comment.body}</p>
        {selected === comment.path && scope === comment.scope && diff && diff.revision !== comment.revision && <p role="status">{t('changeReview.stale')}</p>}
      </article>)}
      <p className="change-review-hint">{t('changeReview.captured')}</p>
      {storageError && <p role="alert">{t('changeReview.storageError')}</p>}
      <button type="button" onClick={() => onAddToChat(reviewPrompt(snapshot?.root || workspace, comments, t))}>{t('changeReview.addToChat')}</button>
    </div>}
  </section>;

  if (wideOpen) {
    return (
      <>
        {createPortal(
          <div className="change-review-wide-backdrop" onMouseDown={e => { if (e.target === e.currentTarget) setWideOpen(false); }}>
            <div className="change-review-wide-dialog" role="dialog" aria-modal="true" aria-label={t('changeReview.title')}>
              {content}
            </div>
          </div>,
          getMindPortalRoot() ?? document.body,
        )}
        {confirmDialog}
      </>
    );
  }
  return <>{content}{confirmDialog}</>;
}
