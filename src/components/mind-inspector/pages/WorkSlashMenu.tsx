import { useLayoutEffect, useRef, type RefObject } from 'react';
import { useComposerPopup } from './useComposerPopup';
import {
  BookOpen, Brain, ClipboardList, Cpu, Download, FileDiff, GitFork, Globe,
  Goal, History, Maximize2, MessageSquare, Pencil, Plug, Plus, Search, Shield, Terminal, Activity,
} from 'lucide-react';
import { slashLabel, type SlashGroup, type SlashOption } from './workSlash';

const icons = {
  goal: Goal, plan: ClipboardList, status: Activity, new: Plus, fork: GitFork, rename: Pencil,
  compact: History, memory: Brain, permissions: Shield, model: Cpu, mcp: Plug, search: Search,
  changes: FileDiff, browser: Globe, terminal: Terminal, focus: Maximize2,
  export: Download, feedback: MessageSquare, help: BookOpen,
};

export const WORK_SLASH_LIST_ID = 'work-slash-options';
export const workSlashOptionId = (index: number) => `${WORK_SLASH_LIST_ID}-${index}`;

interface Props {
  anchor: RefObject<HTMLDivElement>;
  trigger: RefObject<HTMLButtonElement>;
  options: SlashOption[];
  selected: number;
  query: string;
  language: string;
  onHover: (index: number) => void;
  onSelect: (option: SlashOption) => void;
  onClose: () => void;
}

export default function WorkSlashMenu({ anchor, trigger, options, selected, query, language, onHover, onSelect, onClose }: Props) {
  const panel = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const layout = useComposerPopup(anchor, list);

  useLayoutEffect(() => {
    const closeOutside = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node) || panel.current?.contains(target) || anchor.current?.contains(target) || trigger.current?.contains(target)) return;
      onClose();
    };
    window.addEventListener('pointerdown', closeOutside);
    return () => window.removeEventListener('pointerdown', closeOutside);
  }, [anchor, trigger, onClose]);

  useLayoutEffect(() => {
    const option = document.getElementById(workSlashOptionId(selected));
    const scroll = list.current;
    if (!option || !scroll) return;
    const row = option.getBoundingClientRect();
    const area = scroll.getBoundingClientRect();
    if (row.top < area.top) scroll.scrollTop -= area.top - row.top;
    if (row.bottom > area.bottom) scroll.scrollTop += row.bottom - area.bottom;
  }, [selected, options, layout?.height]);

  if (!layout) return null;
  const action = /\s/u.test(query);
  const label = (key: Parameters<typeof slashLabel>[0]) => slashLabel(key, language);
  return (
    <div ref={panel} className="codex-slash-panel"
      style={{ left: layout.left, [layout.above ? 'bottom' : 'top']: layout.edge, width: layout.width, maxHeight: layout.height }}>
      {action && <header><span>{label('action')}</span><code>{query.split(/\s/u)[0]}</code></header>}
      <div className="codex-slash-list" id={WORK_SLASH_LIST_ID} role="listbox" aria-label={label('menu')} ref={list}>
        {options.map((option, index) => {
          const Icon = icons[option.command.name as keyof typeof icons];
          const category = option.command.group as SlashGroup;
          return (
            <div role="presentation" key={option.value}>
              {query === '/' && (index === 0 || options[index - 1].command.group !== category) &&
                <div className="codex-slash-group" aria-hidden="true">{label(category)}</div>}
              <div id={workSlashOptionId(index)} role="option" aria-selected={index === selected}
                onPointerMove={event => { if (event.pointerType === 'mouse') onHover(index); }}
                onMouseDown={event => event.preventDefault()} onClick={() => onSelect(option)}
                className={`codex-slash-item${index === selected ? ' selected' : ''}`}>
                <span className="codex-slash-icon" aria-hidden="true"><Icon size={16} /></span>
                <span className="codex-slash-main">
                  <span className="codex-slash-title">{action ? option.value : option.title}</span>
                  <span className="codex-slash-desc">{option.detail}</span>
                </span>
                {!action && <code className="codex-slash-cmd">{option.value}</code>}
              </div>
            </div>
          );
        })}
        {!options.length && <div className="codex-slash-empty" role="status">{label('empty')}</div>}
      </div>
      <footer>
        <span><kbd>↑</kbd><kbd>↓</kbd> {label('navigate')}</span>
        <span><kbd>Tab</kbd> {label('complete')}</span>
        <span><kbd>Esc</kbd> {label('close')}</span>
      </footer>
    </div>
  );
}
