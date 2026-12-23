import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { RefreshCw, FileDiff as FileDiffIcon, MessageSquare, X, Maximize2, Minimize2, ChevronUp, ChevronDown, Undo2 } from 'lucide-react';
import { useReviewActions } from './useReviewActions';
import { diffLines, readReviewComments, reviewPrompt, reviewStorageKey, reviewActionScope, reviewHunks, turnListing, type TurnReview,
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
  turn?: TurnReview;
  preferTurn?: boolean;
  onApplied?: () => void;
  onOpenGit?: () => void;
  active?: boolean;
  readOnlySource?: boolean;
}

export default function ChangesPanel({ workspace, onOpen, onAddToChat, fallback, turn, preferTurn, onApplied, onOpenGit, active = true, readOnlySource = false }: Props) {
  const { t } = useTranslation();
  const { confirm: confirmAction, dialog: confirmDialog, cancel } = useMindConfirm();
  const editable = active && !readOnlySource;
  useEffect(() => { if (!editable) cancel(); }, [editable, cancel]);
  const [scope, setScope] = useState<DiffScope>(preferTurn && turn ? 'turn' : 'all');
  const [commit, setCommit] = useState('HEAD');
  const [commitInput, setCommitInput] = useState('HEAD');
  const [base, setBase] = useState('');
  const [branches, setBranches] = useState<string[]>([]);
  const [hunkSelection, setHunkSelection] = useState<{ revision: string; index: number } | null>(null);
  const historical = scope === 'commit' || scope === 'base';
  const target = scope === 'commit' ? commit : scope === 'base' ? base : undefined;
  const selectedTurn = scope === 'turn' ? turn : undefined;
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
  const wideDialog = useRef<HTMLDivElement>(null);
  const wideToggle = useRef<HTMLButtonElement>(null);
  const returnToToggle = useRef(false);
  const closeWide = useCallback(() => {
    returnToToggle.current = true;
    setWideOpen(false);
  }, []);
  const listRequest = useRef(0);
  const diffRequest = useRef(0);
  const pendingDiffs = useRef(0);
  const refresh = useCallback(() => setRefreshTick(v => v + 1), []);
  const actions = useReviewActions(workspace, editable, confirmAction, refresh, onApplied);
  const resetSelection = () => {
    setSnapshot(null); setSelected(''); setFilter(''); setDiff(null); setAnchor(null); setBody('');
    setError(''); setDiffError(''); setHunkSelection(null); actions.clearError();
  };
  const changeScope = (value: DiffScope) => {
    if (scope !== value) { resetSelection(); setScope(value); }
  };
  useEffect(() => {
    if (!active) setWideOpen(false);
    if (scope !== 'base' || !workspace || !active) return;
    let disposed = false;
    void invoke<{ local: string[]; remote: string[]; default_base?: string }>('git_list_branches', { workingDirectory: workspace })
      .then(result => {
        if (disposed) return;
        const options = [...new Set([...result.local, ...result.remote])];
        setBranches(options);
        setBase(previous => options.includes(previous) ? previous : result.default_base || options[0] || '');
        if (!options.length) setError(t('changeReview.noBranches'));
      }).catch(e => { if (!disposed) setError(String(e)); });
    return () => { disposed = true; };
  }, [scope, workspace, active, refreshTick]);

  useEffect(() => {
    if (active && (wideOpen || returnToToggle.current)) wideToggle.current?.focus({ preventScroll: true });
    returnToToggle.current = false;
    if (!wideOpen || !active) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || !wideDialog.current) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        closeWide();
      }
      if (event.key !== 'Tab' || event.ctrlKey || event.altKey || event.metaKey) return;
      const nodes = Array.from(wideDialog.current.querySelectorAll<HTMLElement>(
        'button, input, select, textarea, a[href], [tabindex]',
      )).filter(node => !node.matches(':disabled') && node.tabIndex >= 0 && node.getClientRects().length);
      const first = nodes[0], last = nodes[nodes.length - 1];
      if (!first || !last) return;
      if (!wideDialog.current.contains(document.activeElement)
        || document.activeElement === (event.shiftKey ? first : last)) {
        event.preventDefault();
        (event.shiftKey ? last : first).focus();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [wideOpen, active, closeWide]);

  useEffect(() => {
    if (!workspace || !active) return;
    if (selectedTurn) {
      const next = turnListing(workspace, selectedTurn);
      setSnapshot(next); setLoading(false); setError('');
      setSelected(current => next.files.some(f => f.path === current) ? current : next.files[0]?.path ?? '');
      return;
    }
    if (scope === 'turn' || (historical && !target)) {
      setSnapshot(null); setSelected(''); setDiff(null); setLoading(false); return;
    }
    let disposed = false, busy = false;
    const load = async () => {
      if (busy) return;
      busy = true;
      const request = ++listRequest.current;
      setLoading(true);
      try {
        const next = await invoke<ChangesSnapshot>('git_changed_files', { workingDirectory: workspace, scope, target });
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
    const backgroundLoad = () => { if (!actions.pending.current && !pendingDiffs.current && document.visibilityState === 'visible') void load(); };
    const timer = window.setInterval(backgroundLoad, 5000);
    window.addEventListener('focus', backgroundLoad);
    return () => { disposed = true; window.clearInterval(timer); window.removeEventListener('focus', backgroundLoad); };
  }, [workspace, scope, refreshTick, target, selectedTurn, historical, active, actions.pending]);

  useEffect(() => {
    const request = ++diffRequest.current;
    setDiffError('');
    if (!active || !selected || !snapshot?.is_repo || error) { setDiff(null); setDiffLoading(false); return; }
    if (scope === 'turn') {
      const change = selectedTurn?.files.find(f => f.path === selected);
      setDiff(change?.patch != null && change.revision
        ? { patch: change.patch, revision: change.revision, truncated: !!change.truncated, binary: false } : null);
      setDiffLoading(false);
      return;
    }
    let disposed = false;
    setDiffLoading(true);
    pendingDiffs.current++;
    invoke<FileDiff>('git_file_diff', { workingDirectory: workspace, path: selected, scope, target })
      .then(next => { if (!disposed && request === diffRequest.current) setDiff(current => current?.revision === next.revision ? current : next); })
      .catch(e => { if (!disposed && request === diffRequest.current) { setDiff(null); setDiffError(String(e)); } })
      .finally(() => { pendingDiffs.current--; if (!disposed && request === diffRequest.current) setDiffLoading(false); });
    return () => { disposed = true; };
  }, [workspace, selected, scope, target, selectedTurn, revision, snapshot?.is_repo, error, active]);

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
  const actionScope = reviewActionScope(scope, file);
  const writable = Boolean(editable && actionScope && diff?.patch && !diff.truncated && !diff.binary && !diffError && !error);
  const hunks = useMemo(() => diff && writable ? reviewHunks(diff) : [], [diff, writable]);
  const hunkIndex = hunkSelection && diff?.revision === hunkSelection.revision && hunks[hunkSelection.index]
    ? hunkSelection.index : null;
  // A refreshed diff cannot promote a selected hunk into a whole-file operation.
  const staleRange = !!hunkSelection && hunkIndex === null;
  const hunkLabel = (i: number) => {
    const { start, end, oldSide } = hunks[i];
    const side = oldSide ? t('changeReview.old') + ' ' : '';
    return t('changeReview.hunk', { number: i + 1 }) + ' · ' + side + 'L' + start + (end > start ? '–' + end : '');
  };
  const range = hunkIndex === null ? t('changeReview.whole') : hunkLabel(hunkIndex);
  const shownDiff = useMemo(() => !diff || hunkIndex === null ? diff : {
    ...diff, patch: hunks[hunkIndex].patch(), revision: diff.revision + ':' + hunkIndex,
  }, [diff, hunkIndex, hunks]);
  const rows = useMemo(() => shownDiff ? diffLines(shownDiff.patch) : [], [shownDiff]);
  // An excerpt may omit later hunks. The host counts the complete turn before truncating it.
  const turnFile = selectedTurn?.files.find(change => change.path === selected);
  const rowStats = useMemo(() => rows.reduce((counts, row) => {
    if (row.kind === 'add') counts.added++;
    if (row.kind === 'delete') counts.removed++;
    return counts;
  }, { added: 0, removed: 0 }), [rows]);
  const stats = turnFile && turnFile.revision === shownDiff?.revision ? turnFile : rowStats;
  const selectFile = useCallback((path: string) => {
    if (path === selected) return;
    setSelected(path); setDiff(null); setAnchor(null); setBody(''); setHunkSelection(null);
  }, [selected]);
  const beginComment = useCallback((row: DiffLine, side: 'old' | 'new') => {
    if (!diff) return;
    setAnchor({ row, revision: diff.revision, side }); setBody('');
  }, [diff]);
  const saveComment = () => {
    if (!anchor || !diff || !body.trim() || comments.length >= 100) return;
    const line = anchor.side === 'old' ? anchor.row.oldLine : anchor.row.newLine;
    if (!line) return;
    setComments(previous => [...previous, { id: crypto.randomUUID(), path: selected, scope, target: selectedTurn?.label ?? target,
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
    if (!selected || staleRange || !editable || actions.busy || loading || diffLoading) return;
    const options = {
      path: selected,
      scope: actionScope ? t('changeReview.' + actionScope) : t('changeReview.allPending'),
      range: hunkIndex === null ? range : range + ' ' + hunks[hunkIndex].header,
    };
    void confirmAction({
      title: t('changeReview.assistantRevert'),
      message: t('changeReview.revertConfirm', options),
      confirmLabel: t('changeReview.addToChat'),
      danger: false, initialFocus: 'cancel',
    }).then(ok => {
      if (!ok) return;
      onAddToChat(t('changeReview.revertPrompt', options));
      if (wideOpen) setWideOpen(false);
    });
  };

  const apply = (action: 'stage' | 'unstage' | 'discard') => {
    if (!diff || !writable || staleRange || actions.busy || loading || diffLoading) return;
    void actions.apply(action, selected, diff.revision, hunkIndex, range);
  };
  if (!workspace) return <div className="codex-changes-empty">{t('changeReview.noWorkspace')}</div>;
  const wideLabel = t(wideOpen ? 'changeReview.exitWide' : 'changeReview.enterWide');
  const content = <section className={`change-review${wideOpen ? ' is-wide' : ''}`}>
    <div className="change-review-heading"><FileDiffIcon size={14} /><strong>{t('changeReview.title')}</strong>
      {onOpenGit && <button type="button" onClick={() => { setWideOpen(false); onOpenGit(); }}>{t('changeReview.git')}</button>}
      <button ref={wideToggle} type="button" onClick={wideOpen ? closeWide : () => setWideOpen(true)}
        title={wideLabel} aria-label={wideLabel}>
        {wideOpen ? <Minimize2 size={14} /> : <Maximize2 size={14} />}
      </button>
      <button type="button" onClick={refresh} disabled={loading || diffLoading} title={t('changeReview.refresh')} aria-label={t('changeReview.refresh')}><RefreshCw size={14} /></button>
    </div>
    <div className="change-review-scopes" role="group" aria-label={t('changeReview.title')}>
      {(['turn', 'all', 'staged', 'unstaged', 'commit', 'base'] as const).map(value => <button key={value} type="button"
        data-scope={value} aria-pressed={scope === value} disabled={actions.busy || (value === 'turn' && !turn)}
        title={value === 'turn' && !turn ? t('changeReview.noTurn') : undefined}
        onClick={() => changeScope(value)}>{t(`changeReview.${value}`)}</button>)}
    </div>
    {scope === 'commit' && <form className="review-target" onSubmit={event => {
      event.preventDefault();
      const id = commitInput.trim() || 'HEAD';
      if (id !== commit) { resetSelection(); setCommit(id); } else refresh();
    }}>
      <input value={commitInput} aria-label={t('changeReview.commitId')} placeholder={t('changeReview.commitId')}
        onChange={event => setCommitInput(event.target.value)} />
      <button type="submit">{t('changeReview.compare')}</button>
    </form>}
    {scope === 'base' && <select className="review-target" aria-label={t('changeReview.base')} value={base}
      onChange={e => { resetSelection(); setBase(e.target.value); }}>
      {branches.map(branch => <option key={branch}>{branch}</option>)}
    </select>}
    {selectedTurn && <p className="change-review-hint">{selectedTurn.label} · {t('changeReview.turnHint')}</p>}
    {historical && target && <p className="change-review-hint">{t(scope === 'base' ? 'changeReview.baseHint' : 'changeReview.commitHint', { target })}</p>}
    {actions.error && <div className="change-review-error" role="alert">{actions.error}
      <button type="button" onClick={() => { actions.clearError(); refresh(); }}>{t('changeReview.refresh')}</button></div>}
    {readOnlySource && <p className="change-review-hint">{t('changeReview.sourceOnly')}</p>}
    {editable && actions.receipt && <div className="review-receipt" role="status">
      <span>{t('changeReview.discarded', { path: actions.receipt.path })}</span>
      <button type="button" disabled={actions.busy} onClick={() => void actions.restore()}>{t('changeReview.restore')}</button>
    </div>}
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
              <button type="button" onClick={() => stepFile(-1)} title={t('changeReview.prevFile')} aria-label={t('changeReview.prevFile')}><ChevronUp size={13} /></button>
              <small>{selectedIndex + 1}/{files.length}</small>
              <button type="button" onClick={() => stepFile(1)} title={t('changeReview.nextFile')} aria-label={t('changeReview.nextFile')}><ChevronDown size={13} /></button>
            </span>
          )}
          {file?.worktree_status !== 'D' && file?.index_status !== 'D' &&
          <button type="button" onClick={() => onOpen(/^(?:[A-Za-z]:[\\/]|[\\/])/.test(selected) ? selected : `${snapshot.root}/${selected}`)}>{t('changeReview.open')}</button>}</div>
        {scope === 'turn' && !diff && !diffLoading && <p className="change-review-hint">{t('changeReview.missingPatch')}</p>}
        {scope === 'all' && file && !actionScope && !file.conflict && !file.original_path && <p className="change-review-hint">{t('changeReview.mixed')}</p>}
        {editable && !selectedTurn && !historical && <div className="review-actions">
          {writable && diff && <>
            {staleRange && <span role="status">{t('changeReview.rangeChanged')}</span>}
            {(hunks.length > 0 || staleRange) && <select aria-label={t('changeReview.range')} disabled={actions.busy}
              value={staleRange ? 'changed' : hunkIndex ?? ''} onChange={e => setHunkSelection(e.target.value === '' ? null
                : { revision: diff.revision, index: Number(e.target.value) })}>
              {staleRange && <option value="changed" disabled>{t('changeReview.range')}</option>}
              <option value="">{t('changeReview.whole')}</option>
              {hunks.map((_, i) => <option key={i} value={i}>{hunkLabel(i)}</option>)}
            </select>}
            {actionScope === 'unstaged' && <button type="button" data-operation="stage" disabled={staleRange || actions.busy || loading || diffLoading}
              onClick={() => apply('stage')}>{t('changeReview.stage')}</button>}
            {actionScope === 'staged' && <button type="button" data-operation="unstage" disabled={staleRange || actions.busy || loading || diffLoading}
              onClick={() => apply('unstage')}>{t('changeReview.unstage')}</button>}
            {actionScope === 'unstaged' && file?.worktree_status === 'M' && !file.untracked &&
              <button type="button" data-operation="discard" disabled={staleRange || actions.busy || loading || diffLoading}
                onClick={() => apply('discard')}>{t('changeReview.discard')}</button>}
          </>}
          <button type="button" className="change-review-revert-btn" onClick={requestRevertFile}
            disabled={staleRange || actions.busy || loading || diffLoading}
            title={t('changeReview.assistantHint')}><Undo2 size={12} /> {t('changeReview.assistantRevert')}</button>
        </div>}
        {diffLoading && <p role="status">{t('changeReview.loading')}</p>}
        {diffError && <p className="change-review-error" role="alert">{diffError}</p>}
        {shownDiff?.binary ? <p>{t('changeReview.binary')}</p> : shownDiff && <>
          <p className="change-review-hint">{t('changeReview.commentHint')}</p>
          <div className="change-review-stats"><span>+{stats.added}</span><span>−{stats.removed}</span></div>
          {shownDiff.patch ? <ReviewDiffView key={`${workspace}:${scope}:${selected}:${hunkIndex}:${wideOpen ? 'wide' : 'pane'}`} path={selected} diff={shownDiff} rows={rows}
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
        <div><span>{comment.path} · {t(`changeReview.${comment.scope}`)} {comment.target} · {t(`changeReview.${comment.side}`)}:{comment.line}</span>
          <button type="button" title={t('changeReview.remove')} aria-label={t('changeReview.remove')} onClick={() => setComments(previous => previous.filter(c => c.id !== comment.id))}><X size={13} /></button></div>
        <blockquote>{comment.quote}</blockquote><p>{comment.body}</p>
        {selected === comment.path && scope === comment.scope && diff && diff.revision !== comment.revision && <p role="status">{t('changeReview.stale')}</p>}
      </article>)}
      <p className="change-review-hint">{t('changeReview.captured')}</p>
      {storageError && <p role="alert">{t('changeReview.storageError')}</p>}
      <button type="button" onClick={() => onAddToChat(reviewPrompt(snapshot?.root || workspace, comments, t))}>{t('changeReview.addToChat')}</button>
    </div>}
  </section>;

  if (wideOpen && active) {
    return (
      <>
        {createPortal(
          <div className="change-review-wide-backdrop" onMouseDown={e => { if (e.target === e.currentTarget) closeWide(); }}>
            <div ref={wideDialog} className="change-review-wide-dialog" role="dialog" aria-modal="true" aria-label={t('changeReview.title')}>
              {content}
            </div>
          </div>,
          getMindPortalRoot() ?? document.body,
        )}
        {confirmDialog}
      </>
    );
  }
  return <>{content}{editable && confirmDialog}</>;
}
