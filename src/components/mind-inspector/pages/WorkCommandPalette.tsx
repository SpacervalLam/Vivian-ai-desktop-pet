import React, { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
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
  onCompactContext: () => void;
}

export default function WorkCommandPalette(props: Props) {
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
        label: '新建任务会话',
        subtitle: '在当前默认工作区创建新会话',
        icon: <Plus size={14} />,
        keywords: 'new session create 新建',
        onSelect: props.onNewSession,
      },
      {
        id: 'act-pick-ws',
        group: 'action',
        label: '选择项目工作区…',
        subtitle: '打开文件夹并在该目录启动任务',
        icon: <FolderOpen size={14} />,
        keywords: 'workspace folder directory project 工作区 目录',
        onSelect: props.onPickWorkspace,
      },
      {
        id: 'act-term',
        group: 'action',
        label: '打开终端',
        subtitle: '在右侧面板打开工作区终端',
        icon: <TerminalIcon size={14} />,
        keywords: 'terminal shell cmd powershell 终端',
        onSelect: props.onOpenTerminal,
      },
      {
        id: 'act-changes',
        group: 'action',
        label: '查看代码变更 (Git Diff)',
        subtitle: '检查未提交改动与行内审查',
        icon: <FileDiff size={14} />,
        keywords: 'git diff changes review 变更 审查',
        onSelect: props.onOpenChanges,
      },
      {
        id: 'act-compact',
        group: 'action',
        label: '压缩当前上下文 (/compact)',
        subtitle: '整理历史对话，释放上下文窗口空间',
        icon: <Sparkles size={14} />,
        keywords: 'compact context token 压缩 上下文',
        onSelect: props.onCompactContext,
      },
      {
        id: 'act-focus',
        group: 'action',
        label: props.focusMode ? '退出专注模式' : '进入专注模式',
        subtitle: '收起侧栏，聚焦当前对话',
        icon: <Maximize2 size={14} />,
        keywords: 'focus zen mode 专注',
        onSelect: props.onToggleFocus,
      },
      {
        id: 'act-pinned',
        group: 'action',
        label: props.pinnedVisible ? '隐藏置顶摘要 (Git / 来源)' : '显示置顶摘要 (Git / 来源)',
        subtitle: '查看分支、提交推送、插件与 MCP 状态',
        icon: <StickyNote size={14} />,
        keywords: 'pinned summary git mcp plugin 摘要',
        onSelect: props.onTogglePinned,
      },
      {
        id: 'act-full-search',
        group: 'action',
        label: '全文搜索历史消息…',
        subtitle: '在所有历史会话消息内容中检索关键词',
        icon: <Search size={14} />,
        keywords: 'search history message 全文 搜索',
        onSelect: props.onOpenFullSearch,
      },
    ];

    const workspaceEntries: PaletteEntry[] = props.workspaces.slice(0, 6).map(path => ({
      id: `ws-${path}`,
      group: 'workspace',
      label: `在「${props.workspaceName(path)}」新建任务`,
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
        label: s.title || '未命名任务',
        subtitle: s.working_directory ? props.workspaceName(s.working_directory) : '未绑定工作区',
        icon: s.status === 'running'
          ? <Loader2 size={14} className="codex-spin" />
          : s.stage === 'blocked'
            ? <CircleAlert size={14} className="wcp-danger" />
            : s.stage === 'answer'
              ? <HelpCircle size={14} className="wcp-accent" />
              : <Command size={13} />,
        badge: s.session_id === props.activeId ? <span className="wcp-pill">当前</span> : undefined,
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
  }, [props, query]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query, open]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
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
    action: '快捷操作',
    workspace: '工作区',
    session: '任务会话',
  };

  let lastGroup: PaletteEntry['group'] | null = null;

  return createPortal(
    <div className="wcp-backdrop" onMouseDown={e => { if (e.target === e.currentTarget) onClose(); }}>
      <div className="wcp-dialog" role="dialog" aria-modal="true" aria-label="命令面板">
        <div className="wcp-input-row">
          <Search size={15} className="wcp-search-icon" />
          <input
            ref={inputRef}
            value={query}
            onChange={e => setQuery(e.target.value)}
            placeholder="输入命令、切换会话或工作区…"
            aria-label="搜索命令或会话"
          />
          <kbd className="wcp-kbd">Esc</kbd>
        </div>
        <div className="wcp-list" ref={listRef}>
          {entries.length === 0 ? (
            <div className="wcp-empty">未找到匹配的命令或会话</div>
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
                  {entry.badge}
                  {idx === activeIndex && <CornerDownLeft size={12} className="wcp-enter-hint" />}
                </button>
              </React.Fragment>
            );
          })}
        </div>
        <div className="wcp-footer">
          <span><kbd>↑↓</kbd> 选择</span>
          <span><kbd>Enter</kbd> 执行</span>
          <span><kbd>Ctrl+K</kbd> 随时唤起</span>
        </div>
      </div>
    </div>,
    document.body,
  );
}
