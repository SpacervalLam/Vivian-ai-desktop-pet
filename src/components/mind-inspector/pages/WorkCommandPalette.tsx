import React, { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import {
  Command, FolderOpen, Plus, Terminal as TerminalIcon, FileDiff,
  Maximize2, StickyNote, Search, Sparkles, Loader2, CircleAlert, HelpCircle, Folder, CornerDownLeft,
} from 'lucide-react';
import './WorkCommandPalette.css';

export interface PaletteSessionItem {
  session_id: string;
  title: string;
  working_directory: string;
  status: string;
  stage?: string;
  updated_at: number;
}

interface PaletteEntry {
  id: string;
  group: 'action' | 'workspace' | 'session';
  label: string;
  subtitle?: string;
  shortcut?: string;
  icon: React.ReactNode;
  badge?: React.ReactNode;
  keywords?: string;
  onSelect: () => void;
}

interface Props {
  open: boolean;
  onClose: () => void;
  sessions: PaletteSessionItem[];
  activeId: string | null;
  workspaces: string[];
  workspaceName: (path: string) => string;
  focusMode: boolean;
  pinnedVisible: boolean;
  onSelectSession: (id: string) => void;
  onNewSession: () => void;
  onPickWorkspace: () => void;
  onNewInWorkspace: (path: string) => void;
  onOpenTerminal: () => void;
  onOpenChanges: () => void;
  onToggleFocus: () => void;
  onTogglePinned: () => void;
  onOpenFullSearch: () => void;
  onOpenFileSearch: () => void;
  onNextAttention: () => void;
  onCompactContext: () => void;
}

export default function WorkCommandPalette(props: Props) {
  const { t } = useTranslation();
  const { open, onClose } = props;
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    setQuery('');
    setActiveIndex(0);
    const id = window.setTimeout(() => inputRef.current?.focus(), 0);
    return () => window.clearTimeout(id);
  }, [open]);

  const entries = useMemo<PaletteEntry[]>(() => {
    const actions: PaletteEntry[] = [
      {
        id: 'act-new',
        group: 'action',
        label: t('workbench.cmdNew'),
        subtitle: t('workbench.cmdNewHint'),
        shortcut: 'Ctrl+N',
        icon: <Plus size={14} />,
        keywords: 'new session create 新建',
        onSelect: props.onNewSession,
      },
      {
        id: 'act-file', group: 'action', label: t('workbench.openFileMenu'), shortcut: 'Ctrl+P',
        subtitle: t('workbench.cmdFileHint'), keywords: 'file open search 文件 搜索',
        icon: <Search size={14} />, onSelect: props.onOpenFileSearch,
      },
      {
        id: 'act-attention', group: 'action', label: t('workbench.cmdNext'), shortcut: 'Ctrl+Alt+A',
        subtitle: t('workbench.cmdNextHint'), keywords: 'next attention unread 待处理 任务',
        icon: <CircleAlert size={14} />, onSelect: props.onNextAttention,
      },
      {
        id: 'act-pick-ws',
        group: 'action',
        label: t('workbench.cmdPick'),
        subtitle: t('workbench.cmdPickHint'),
        icon: <FolderOpen size={14} />,
        keywords: 'workspace folder directory project 工作区 目录',
        onSelect: props.onPickWorkspace,
      },
      {
        id: 'act-term', shortcut: 'Ctrl+`',
        group: 'action',
        label: t('workbench.cmdTerminal'),
        subtitle: t('workbench.cmdTerminalHint'),
        icon: <TerminalIcon size={14} />,
        keywords: 'terminal shell cmd powershell 终端',
        onSelect: props.onOpenTerminal,
      },
      {
        id: 'act-changes', shortcut: 'Ctrl+Shift+G',
        group: 'action',
        label: t('workbench.cmdReview'),
        subtitle: t('workbench.cmdReviewHint'),
        icon: <FileDiff size={14} />,
        keywords: 'git diff changes review 变更 审查',
        onSelect: props.onOpenChanges,
      },
      {
        id: 'act-compact',
        group: 'action',
        label: t('workbench.cmdCompact'),
        subtitle: t('workbench.cmdCompactHint'),
        icon: <Sparkles size={14} />,
        keywords: 'compact context token 压缩 上下文',
        onSelect: props.onCompactContext,
      },
      {
        id: 'act-focus',
        group: 'action',
        label: props.focusMode ? t('workbench.cmdFocusOff') : t('workbench.cmdFocusOn'),
        subtitle: t('workbench.cmdFocusHint'),
        icon: <Maximize2 size={14} />,
        keywords: 'focus zen mode 专注',
        onSelect: props.onToggleFocus,
      },
      {
        id: 'act-pinned',
        group: 'action',
        label: props.pinnedVisible ? t('workbench.cmdHide') : t('workbench.cmdShow'),
        subtitle: t('workbench.cmdSummaryHint'),
        icon: <StickyNote size={14} />,
        keywords: 'pinned summary git mcp plugin 摘要',
        onSelect: props.onTogglePinned,
      },
      {
        id: 'act-full-search',
        group: 'action',
        label: t('workbench.cmdHistory'),
        subtitle: t('workbench.cmdHistoryHint'),
        icon: <Search size={14} />,
        keywords: 'search history message 全文 搜索',
        onSelect: props.onOpenFullSearch,
      },
    ];

    const workspaceEntries: PaletteEntry[] = props.workspaces.slice(0, 6).map(path => ({
      id: `ws-${path}`,
      group: 'workspace',
      label: t('workbench.cmdProject', { name: props.workspaceName(path) }),
      subtitle: path,
      icon: <Folder size={14} />,
      keywords: `workspace project ${path}`,
      onSelect: () => props.onNewInWorkspace(path),
    }));

    const sessionEntries: PaletteEntry[] = [...props.sessions]
      .sort((a, b) => b.updated_at - a.updated_at)
      .slice(0, 20)
      .map(s => ({
        id: `ses-${s.session_id}`,
        group: 'session',
        label: s.title || t('workbench.cmdUntitled'),
        subtitle: s.working_directory ? props.workspaceName(s.working_directory) : t('workbench.cmdUnbound'),
        icon: s.status === 'running'
          ? <Loader2 size={14} className="codex-spin" />
          : s.stage === 'blocked'
            ? <CircleAlert size={14} className="wcp-danger" />
            : s.stage === 'answer'
              ? <HelpCircle size={14} className="wcp-accent" />
              : <Command size={13} />,
        badge: s.session_id === props.activeId ? <span className="wcp-pill">{t('workbench.cmdCurrent')}</span> : undefined,
        keywords: `${s.title} ${s.working_directory}`,
        onSelect: () => props.onSelectSession(s.session_id),
      }));

    const all = [...actions, ...workspaceEntries, ...sessionEntries];
    const q = query.trim().toLowerCase();
    if (!q) return all;
    return all.filter(item =>
      item.label.toLowerCase().includes(q)
      || (item.subtitle?.toLowerCase().includes(q) ?? false)
      || (item.keywords?.toLowerCase().includes(q) ?? false),
    );
  }, [props, query, t]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query, open]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229 || e.defaultPrevented) return;
      if (e.key === 'Escape' || ((e.ctrlKey || e.metaKey) && (e.key.toLowerCase() === 'k' || (e.shiftKey && e.key.toLowerCase() === 'p')))) {
        e.preventDefault();
        onClose();
      } else if (e.key === 'ArrowDown') {
        e.preventDefault();
        setActiveIndex(i => (entries.length ? (i + 1) % entries.length : 0));
      } else if (e.key === 'ArrowUp') {
        e.preventDefault();
        setActiveIndex(i => (entries.length ? (i - 1 + entries.length) % entries.length : 0));
      } else if (e.key === 'Enter' && !e.isComposing) {
        const picked = entries[activeIndex];
        if (picked) {
          e.preventDefault();
          onClose();
          picked.onSelect();
        }
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open, entries, activeIndex, onClose]);

  useEffect(() => {
    const node = listRef.current?.querySelector(`[data-wcp-idx="${activeIndex}"]`);
    if (node instanceof HTMLElement) node.scrollIntoView({ block: 'nearest' });
  }, [activeIndex]);

  if (!open) return null;

  const groupLabels: Record<PaletteEntry['group'], string> = {
    action: t('workbench.cmdActions'),
    workspace: t('workbench.cmdWorkspaces'),
    session: t('workbench.cmdSessions'),
  };

  let lastGroup: PaletteEntry['group'] | null = null;

  return createPortal(
    <div className="wcp-backdrop" onMouseDown={e => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="wcp-dialog" role="dialog" aria-modal="true" aria-label={t('workbench.cmdPalette')}>
        <div className="wcp-input-row">
          <Search size={15} className="wcp-search-icon" />
          <input
            ref={inputRef}
            value={query}
            onChange={e => setQuery(e.target.value)}
            placeholder={t('workbench.cmdPlaceholder')}
            aria-label={t('workbench.cmdSearch')}
          />
          <kbd className="wcp-kbd">Esc</kbd>
        </div>
        <div className="wcp-list" ref={listRef}>
          {entries.length === 0 ? (
            <div className="wcp-empty">{t('workbench.cmdEmpty')}</div>
          ) : entries.map((entry, idx) => {
            const showGroup = entry.group !== lastGroup;
            lastGroup = entry.group;
            return (
              <React.Fragment key={entry.id}>
                {showGroup && <div className="wcp-group-label">{groupLabels[entry.group]}</div>}
                <button
                  type="button"
                  data-wcp-idx={idx}
                  className={`wcp-item${idx === activeIndex ? ' active' : ''}`}
                  onMouseEnter={() => setActiveIndex(idx)}
                  onClick={() => { onClose(); entry.onSelect(); }}
                >
                  <span className="wcp-item-icon">{entry.icon}</span>
                  <span className="wcp-item-text">
                    <span className="wcp-item-label">{entry.label}</span>
                    {entry.subtitle && <span className="wcp-item-sub">{entry.subtitle}</span>}
                  </span>
                  {entry.shortcut && <kbd className="wcp-kbd">{entry.shortcut}</kbd>}
                  {entry.badge}
                  {idx === activeIndex && <CornerDownLeft size={12} className="wcp-enter-hint" />}
                </button>
              </React.Fragment>
            );
          })}
        </div>
        <div className="wcp-footer">
          <span><kbd>↑↓</kbd> {t('workbench.cmdSelect')}</span>
          <span><kbd>Enter</kbd> {t('workbench.cmdRun')}</span>
          <span><kbd>Ctrl+K</kbd> {t('workbench.cmdOr')} <kbd>Ctrl+Shift+P</kbd> {t('workbench.cmdOpen')}</span>
        </div>
      </div>
    </div>,
    document.body,
  );
}
