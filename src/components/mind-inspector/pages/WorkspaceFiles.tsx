import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import { FileText, Search } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { getMindPortalRoot } from '../mindPortal';
import { useComposerPopup } from './useComposerPopup';

type FileOption = { path: string; label: string; name: string; search: string };
type Index = { key: string; files: FileOption[]; error: string };
type Picker = { key: string; mode: 'mention' | 'search'; query: string; selected: number };
const listId = 'work-file-options';
const optionId = (i: number) => listId + '-' + i;

async function indexFiles(key: string, roots: string[]): Promise<Index> {
  const groups = await Promise.allSettled(roots.map(async (directory, index) => {
    const relative = await invoke<string[]>('coding_workspace_files', { directory });
    const root = directory.replace(/\\/g, '/').replace(/\/+$/, '');
    const prefix = index ? root.split('/').pop() + '/' : '';
    return relative.map(file => ({
      path: root + '/' + file, label: prefix + file,
      name: file.slice(file.lastIndexOf('/') + 1), search: (prefix + file).toLowerCase(),
    }));
  }));
  const files = groups.flatMap(group => group.status === 'fulfilled' ? group.value : []);
  const error = groups.flatMap(group => group.status === 'rejected' ? [String(group.reason)] : []).join(' · ');
  return { key, files, error };
}

function matches(files: FileOption[], query: string) {
  const q = query.trim().replace(/\\/g, '/').toLowerCase();
  if (!q) return files.slice(0, 80);
  const exact: FileOption[] = [], prefix: FileOption[] = [], partial: FileOption[] = [];
  for (const file of files) {
    if (!file.search.includes(q)) continue;
    const name = file.name.toLowerCase();
    const bucket = name === q ? exact : name.startsWith(q) ? prefix : partial;
    if (bucket.length < 80) bucket.push(file);
  }
  return [...exact, ...prefix, ...partial].slice(0, 80);
}

export function useWorkspaceFiles(
  enabled: boolean, owner: string, directories: string[],
  onMention: (file: FileOption, query: string) => void, onOpen: (path: string) => void,
) {
  const key = JSON.stringify([owner, ...new Set(directories.filter(Boolean))]);
  const [picker, setPicker] = useState<Picker | null>(null);
  const [index, setIndex] = useState<Index>();
  const cache = useRef<{ key: string; time: number; promise: Promise<Index> }>();
  const close = useCallback(() => setPicker(null), []);
  const show = useCallback((mode: Picker['mode'], query = '') => {
    setPicker({ key, mode, query, selected: 0 });
  }, [key]);
  const visible = enabled && picker?.key === key ? picker : null;
  const active = visible !== null;
  useEffect(() => {
    if (!enabled || picker && picker.key !== key) close();
  }, [enabled, key, picker, close]);
  useEffect(() => {
    if (!active) {
      if (cache.current?.key !== key) { cache.current = undefined; setIndex(undefined); }
      return;
    }
    let cancelled = false;
    if (cache.current?.key !== key || Date.now() - cache.current.time > 10000) {
      setIndex(undefined);
      const [, ...roots] = JSON.parse(key) as string[];
      cache.current = { key, time: Date.now(), promise: indexFiles(key, roots) };
    }
    void cache.current.promise.then(result => {
      if (cancelled) return;
      if (result.error) cache.current = undefined;
      setIndex(result);
    });
    return () => { cancelled = true; };
  }, [active, key]);

  const query = visible?.query ?? '';
  const rows = useMemo(() => active && index?.key === key ? matches(index.files, query) : [], [active, index, key, query]);
  const selected = Math.max(0, Math.min(visible?.selected ?? 0, rows.length - 1));
  const select = (i: number) => {
    const file = rows[i];
    if (!visible || !file) return;
    close();
    if (visible.mode === 'mention') onMention(file, query);
    else onOpen(file.path);
  };
  const highlight = (i: number) => setPicker(prev => prev && prev.selected !== i ? { ...prev, selected: i } : prev);
  const handleKey = (event: KeyboardEvent) => {
    if (!visible || event.nativeEvent.isComposing || event.keyCode === 229) return false;
    if (event.key === 'Escape') close();
    else if (event.shiftKey || event.ctrlKey || event.altKey || event.metaKey) return false;
    else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      if (rows.length) highlight((selected + (event.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length);
    } else if (event.key === 'Enter' || event.key === 'Tab') {
      // A slow or empty result must never turn selection into an accidental send.
      select(selected);
    } else return false;
    return true;
  };
  return { visible, show, close, rows, selected, select, highlight, handleKey,
    loading: index?.key !== key, error: index?.key === key ? index.error : '',
    listId, optionId: rows.length ? optionId(selected) : undefined };
}

type Controller = ReturnType<typeof useWorkspaceFiles>;

export function WorkspaceFiles({ files, anchor }: { files: Controller; anchor: RefObject<HTMLDivElement> }) {
  const { t } = useTranslation();
  const { visible, close, selected, rows } = files;
  const panel = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const layout = useComposerPopup(anchor, list);
  const mention = visible?.mode === 'mention';
  const [previous] = useState(() => document.activeElement);

  useLayoutEffect(() => {
    if (!mention) return;
    const outside = (e: PointerEvent) => {
      if (e.target instanceof Node && !panel.current?.contains(e.target)) close();
    };
    window.addEventListener('pointerdown', outside);
    return () => window.removeEventListener('pointerdown', outside);
  }, [mention, close]);
  useLayoutEffect(() => {
    if (mention) return;
    return () => { if (previous instanceof HTMLElement && previous.isConnected) previous.focus({ preventScroll: true }); };
  }, [mention, previous]);

  useLayoutEffect(() => {
    const row = document.getElementById(optionId(selected));
    if (row && list.current) row.scrollIntoView({ block: 'nearest' });
  }, [selected, rows, layout?.height]);

  const contents = <div id={listId} ref={list} className="codex-slash-list" role="listbox" aria-label={t('workbench.fileMenu')}>
    {files.loading ? <div role="status" className="codex-slash-empty">{t('workbench.findingFiles')}</div>
      : files.error ? <div role="alert" className="codex-slash-empty">{files.error}</div>
      : !rows.length && <div className="codex-slash-empty">{t('mind_inspector.code_at_no_match')}</div>}
    {rows.map((f, index) => (
      <button key={f.path} type="button" id={optionId(index)} role="option" tabIndex={-1}
        aria-selected={selected === index} title={f.path} onMouseDown={e => e.preventDefault()}
        onClick={() => files.select(index)} onMouseMove={() => files.highlight(index)}
        className={'codex-slash-item' + (index === selected ? ' selected' : '')}>
        <FileText size={14} />
        <span className="codex-slash-main">
          <span className="codex-slash-title">{f.name}</span>
          <span className="codex-slash-desc">{f.label}</span>
        </span>
      </button>
    ))}
  </div>;
  if (mention) return layout && <div ref={panel} className="codex-slash-panel codex-at-menu"
    style={{ left: layout.left, [layout.above ? 'bottom' : 'top']: layout.edge, width: layout.width, maxHeight: layout.height }}>
    <header>{t('mind_inspector.code_at_header')}</header>{contents}
  </div>;
  return createPortal(<div className="wcp-backdrop" onMouseDown={e => { if (e.target === e.currentTarget) close(); }}>
    <div role="dialog" aria-modal="true" aria-label={t('workbench.openFileMenu')} className="wcp-dialog codex-project-search">
      <div className="wcp-input-row">
        <Search size={15} />
        <input role="combobox" autoFocus aria-label={t('workbench.searchProject')} aria-autocomplete="list" aria-expanded
          aria-controls={listId} aria-activedescendant={files.optionId} placeholder={t('workbench.fileSearchHint')}
          value={visible?.query ?? ''} onChange={e => files.show('search', e.target.value)}
          onKeyDown={e => { if (files.handleKey(e)) { e.preventDefault(); e.stopPropagation(); } }} />
        <kbd className="wcp-kbd">Esc</kbd>
      </div>
      {contents}
    </div>
  </div>, getMindPortalRoot() ?? document.body);
}
