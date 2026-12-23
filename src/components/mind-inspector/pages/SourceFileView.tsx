/**
 * 源码查看 / 编辑视图（右侧预览面板的文本文件分支）
 *
 * - 只读：highlight.js 语法高亮 + 行号 gutter
 * - 编辑：等宽 textarea + 行号，保存走 `coding_write_file`
 * - 超大文件：初始只收首段，`coding_read_file_lines` 分页续读「加载更多」
 * - markdown 另有两种模式：源码（高亮）与渲染（块级就地编辑），工具栏可切换
 *
 * 高亮产物经 DOMPurify 白名单过滤后再注入，与 WidgetCard 同一套安全链路。
 *
 * 渲染态编辑刻意不碰渲染结果：点某一块的铅笔后，按块记的源码行区间取出那几行原文
 * 交给 textarea，提交时替换回同一区间。于是不存在「把 DOM 反推回 markdown」这一步
 * —— 那条路在嵌套列表缩进、转义字符、行尾空格换行上都是有损的。
 */

import React, { useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { confirm as confirmDialog } from '@tauri-apps/plugin-dialog';
import { Loader2, Pencil, Save, X, Eye, Code2 } from 'lucide-react';
import DOMPurify from 'dompurify';
import { useTranslation } from 'react-i18next';
import hljs from 'highlight.js/lib/core';
import { MarkdownFileContext, renderMarkdownBlocks } from './codeMarkdown';
import MarkdownLiveEditor from './MarkdownLiveEditor';
// 语言按需注册（各语言体积 2~8KB，静态引入避免运行时异步加载）
import javascript from 'highlight.js/lib/languages/javascript';
import typescript from 'highlight.js/lib/languages/typescript';
import xml from 'highlight.js/lib/languages/xml';
import css from 'highlight.js/lib/languages/css';
import scss from 'highlight.js/lib/languages/scss';
import less from 'highlight.js/lib/languages/less';
import json from 'highlight.js/lib/languages/json';
import yaml from 'highlight.js/lib/languages/yaml';
import markdown from 'highlight.js/lib/languages/markdown';
import rust from 'highlight.js/lib/languages/rust';
import python from 'highlight.js/lib/languages/python';
import bash from 'highlight.js/lib/languages/bash';
import c from 'highlight.js/lib/languages/c';
import cpp from 'highlight.js/lib/languages/cpp';
import java from 'highlight.js/lib/languages/java';
import go from 'highlight.js/lib/languages/go';
import sql from 'highlight.js/lib/languages/sql';
import ini from 'highlight.js/lib/languages/ini';
import diff from 'highlight.js/lib/languages/diff';

// typescript 内嵌 JSX，依赖 xml + javascript，须先注册
hljs.registerLanguage('xml', xml);
hljs.registerLanguage('javascript', javascript);
hljs.registerLanguage('typescript', typescript);
hljs.registerLanguage('css', css);
hljs.registerLanguage('scss', scss);
hljs.registerLanguage('less', less);
hljs.registerLanguage('json', json);
hljs.registerLanguage('yaml', yaml);
hljs.registerLanguage('markdown', markdown);
hljs.registerLanguage('rust', rust);
hljs.registerLanguage('python', python);
hljs.registerLanguage('bash', bash);
hljs.registerLanguage('c', c);
hljs.registerLanguage('cpp', cpp);
hljs.registerLanguage('java', java);
hljs.registerLanguage('go', go);
hljs.registerLanguage('sql', sql);
hljs.registerLanguage('ini', ini);
hljs.registerLanguage('diff', diff);

/** 扩展名 → hljs 语言名 */
const EXT_LANG: Record<string, string> = {
  ts: 'typescript', tsx: 'typescript', js: 'javascript', jsx: 'javascript', mjs: 'javascript', cjs: 'javascript',
  css: 'css', scss: 'scss', less: 'less', sass: 'scss',
  json: 'json', yaml: 'yaml', yml: 'yaml', toml: 'toml', ini: 'ini', env: 'ini',
  html: 'xml', htm: 'xml', xml: 'xml', svg: 'xml', vue: 'xml',
  md: 'markdown', markdown: 'markdown', mdx: 'markdown',
  rs: 'rust', py: 'python', sh: 'bash', bash: 'bash', zsh: 'bash', ps1: 'bash', bat: 'bash', cmd: 'bash',
  c: 'c', h: 'c', cc: 'cpp', cpp: 'cpp', hpp: 'cpp', cxx: 'cpp',
  java: 'java', go: 'go', sql: 'sql', diff: 'diff', patch: 'diff',
};

const langForPath = (path: string): string => {
  const ext = (path.split('.').pop() ?? '').toLowerCase();
  return EXT_LANG[ext] ?? '';
};

const escapeHtml = (s: string): string =>
  s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

/** 高亮整段文本，返回 DOMPurify 过滤后的 HTML；未知语言退化为转义纯文本 */
function highlightHtml(code: string, lang: string): string {
  let html: string;
  if (lang && hljs.getLanguage(lang)) {
    try {
      html = hljs.highlight(code, { language: lang, ignoreIllegals: true }).value;
    } catch {
      html = escapeHtml(code);
    }
  } else {
    html = escapeHtml(code);
  }
  return DOMPurify.sanitize(html, { ALLOWED_TAGS: ['span'], ALLOWED_ATTR: ['class'] });
}

export interface PreviewDraft {
  text: string;
  revision: string;
}

export interface SourceFileData {
  path: string;
  revision?: string | null;
  content?: string | null;
  total_lines?: number | null;
  truncated?: boolean;
}

/** 每页续读的行数（与后端 `coding_read_file_lines` 的 count 上限对齐） */
const CHUNK_LINES = 3000;

export const SourceFileView: React.FC<{
  data: SourceFileData;
  targetLine?: number;
  navigationRevision?: number;
  /** markdown 预览页默认展示渲染态；源码预览仍默认展示源码态。 */
  initialMode?: 'source' | 'rendered';
  /** 宿主同步缓存，避免切换页签后重新挂载丢失刚刚手动保存的内容。 */
  onContentSaved: (content: string, revision: string) => void;
  readOnlySource?: boolean;
  pendingDraft?: PreviewDraft;
  onDraft: (draft: PreviewDraft | null, expected?: PreviewDraft) => void;
  onReload: () => void;
}> = ({ data, targetLine, navigationRevision, initialMode = 'source', onContentSaved, readOnlySource, pendingDraft, onDraft, onReload }) => {
  const { t } = useTranslation();
  const [lines, setLines] = useState<string[]>(() => (data.content ?? '').split('\n'));
  const [totalLines, setTotalLines] = useState<number>(data.total_lines ?? (data.content ?? '').split('\n').length);
  const [loadingMore, setLoadingMore] = useState(false);
  const [moreError, setMoreError] = useState<string | null>(null);

  const [editing, setEditing] = useState(!!pendingDraft);
  const [draft, setDraft] = useState(pendingDraft?.text ?? '');
  const revision = useRef(pendingDraft?.revision ?? data.revision ?? '');
  const latest = useRef<PreviewDraft | null>(pendingDraft ?? null);
  const mounted = useRef(false);
  const flashTimer = useRef<number>();
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; window.clearTimeout(flashTimer.current); };
  }, []);
  const [conflict, setConflict] = useState<SourceFileData | null>(() =>
    pendingDraft && pendingDraft.revision !== data.revision ? data : null);
  const remember = useCallback((text: string) => {
    latest.current = { text, revision: revision.current };
    onDraft(latest.current);
  }, [onDraft]);
  const [saving, setSaving] = useState(false);
  const [savedFlash, setSavedFlash] = useState(false);
  const [editError, setEditError] = useState<string | null>(null);

  // markdown 的两种模式：源码（语法高亮）与渲染（所见即所得就地编辑）
  const [mode, setMode] = useState<'source' | 'rendered'>(pendingDraft ? 'source' : initialMode);

  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const gutterRef = useRef<HTMLDivElement | null>(null);
  const editHighlightRef = useRef<HTMLPreElement | null>(null);
  const readonlyScrollRef = useRef<HTMLDivElement | null>(null);
  const parentMdCtx = useContext(MarkdownFileContext);
  const mdCtx = useMemo(() => ({ ...parentMdCtx, documentPath: data.path }), [parentMdCtx, data.path]);

  const lang = useMemo(() => langForPath(data.path), [data.path]);
  const isMarkdown = lang === 'markdown';

  /** 原文。渲染态直接用它；源码态另外走高亮后的 codeLines。 */
  const content = useMemo(() => lines.join('\n'), [lines]);

  /**
   * 渲染态的块序列（每项带源码行区间）。只在 markdown + 渲染模式 + 分页未完时计算：
   * 那时不给编辑（写盘会截断没加载的部分），退化成只读的块视图。
   */
  const mdBlocks = useMemo(
    () => (isMarkdown && mode === 'rendered' && !editing
      ? renderMarkdownBlocks(content, 'srcmd', mdCtx)
      : []),
    [isMarkdown, mode, editing, content, mdCtx],
  );

  // 只读态：高亮整段并拆成行（hljs 的 span 不跨行，拆分安全）
  const codeLines = useMemo(() => highlightHtml(lines.join('\n'), lang).split('\n'), [lines, lang]);
  // 编辑态：textarea 负责输入，其下方的 pre 负责实时语法着色。
  const draftHtml = useMemo(() => highlightHtml(draft, lang), [draft, lang]);

  const startEdit = useCallback(() => {
    setDraft(lines.join('\n'));
    setEditError(null);
    setEditing(true);
  }, [lines]);

  const cancelEdit = async () => {
    if (saving) return;
    const original = latest.current;
    if (original && !await confirmDialog(t('workbench.discardEdits'), { kind: 'warning' }).catch(() => false)) return;
    if (!mounted.current || latest.current !== original) return;
    latest.current = null;
    if (original) onDraft(null, original);
    if (conflict || editError) onReload();
    setEditing(false);
    setDraft('');
    setConflict(null);
    setEditError(null);
  };

  const persist = useCallback(async (next: string, expected = revision.current) => {
    if (!expected) throw new Error(t('workbench.missingVersion'));
    const submitted = latest.current;
    const saved = await invoke<string>('coding_write_file', { path: data.path, content: next, expectedRevision: expected });
    onContentSaved(next, saved);
    // The same file may have been reopened and edited while IPC was in flight.
    // Only the exact buffer that produced this write can be retired.
    if (!mounted.current) {
      if (submitted?.text === next) onDraft(null, submitted);
      return;
    }
    revision.current = saved;
    const nextLines = next.split('\n');
    setLines(nextLines);
    setTotalLines(nextLines.length);
    if (latest.current === submitted) {
      latest.current = null;
      if (submitted) onDraft(null, submitted);
      setSavedFlash(true);
      window.clearTimeout(flashTimer.current);
      flashTimer.current = window.setTimeout(() => setSavedFlash(false), 1800);
    } else if (latest.current) {
      const previous = latest.current;
      latest.current = { ...previous, revision: saved };
      onDraft(latest.current, previous);
    }
  }, [data.path, onDraft, onContentSaved, t]);

  const showFailure = useCallback(async (error: unknown) => {
    if (String(error) !== 'PREVIEW_CONFLICT') { setEditError(String(error)); return; }
    setEditError(t('workbench.externalEdit'));
    try {
      setConflict(await invoke<SourceFileData>('coding_read_file', { path: data.path }));
    } catch {
      setEditError(t('workbench.externalMissing'));
    }
  }, [data.path, t]);

  const save = async () => {
    if (saving || readOnlySource || invalidConflict) return;
    const original = latest.current;
    if (conflict && !await confirmDialog(t('workbench.confirmMerge'), { kind: 'warning' }).catch(() => false)) return;
    if (!mounted.current || latest.current !== original) return;
    setSaving(true);
    setEditError(null);
    try {
      await persist(draft, conflict?.revision ?? revision.current);
      if (!mounted.current || latest.current) return;
      setConflict(null);
      setEditing(false);
      setDraft('');
    } catch (error) {
      if (!mounted.current) return;
      if (!latest.current) remember(draft);
      await showFailure(error);
    } finally { setSaving(false); }
  };

  const saveRenderedContent = useCallback(async (next: string) => {
    if (!mounted.current || readOnlySource || latest.current?.text !== next) return;
    try {
      await persist(next);
    } catch (error) {
      if (!mounted.current) return;
      const text = latest.current?.text ?? next;
      if (!latest.current) remember(text);
      setDraft(text);
      setMode('source');
      setEditing(true);
      await showFailure(error);
      throw error;
    }
  }, [persist, remember, showFailure, readOnlySource]);

  const loadMore = useCallback(async () => {
    if (loadingMore) return;
    setLoadingMore(true);
    setMoreError(null);
    try {
      const chunk = await invoke<string[]>('coding_read_file_lines', {
        path: data.path, start: lines.length, count: CHUNK_LINES, expectedRevision: data.revision,
      });
      setLines((prev) => [...prev, ...chunk]);
    } catch (e) {
      setMoreError(String(e) === 'PREVIEW_CONFLICT' ? t('workbench.reloadChanged') : String(e));
    } finally {
      setLoadingMore(false);
    }
  }, [loadingMore, lines.length, data.path, data.revision, t]);

  const syncGutter = useCallback(() => {
    const textarea = textareaRef.current;
    if (!textarea) return;
    if (gutterRef.current) gutterRef.current.scrollTop = textarea.scrollTop;
    if (editHighlightRef.current) {
      editHighlightRef.current.scrollTop = textarea.scrollTop;
      editHighlightRef.current.scrollLeft = textarea.scrollLeft;
    }
  }, []);

  const hasMore = lines.length < totalLines;
  const invalidConflict = !!conflict && (conflict.truncated || !conflict.revision || typeof conflict.content !== 'string');

  useEffect(() => {
    if (!targetLine || targetLine < 1 || editing) return;
    const frame = window.requestAnimationFrame(() => {
      const scroller = readonlyScrollRef.current;
      const row = scroller?.querySelector<HTMLElement>(`[data-source-line="${targetLine}"]`);
      if (!scroller || !row) return;
      const top = Math.max(0, row.offsetTop - (scroller.clientHeight - row.offsetHeight) / 2);
      scroller.scrollTo({ top, behavior: 'smooth' });
    });
    return () => window.cancelAnimationFrame(frame);
  }, [targetLine, navigationRevision, codeLines.length, editing]);

  return (
    <div className="codex-src">
      <div className="codex-src-toolbar">
        <span className="codex-src-lang">{lang || 'text'}</span>
        <span className="codex-src-meta">
          {totalLines.toLocaleString()} {totalLines === 1 ? 'line' : 'lines'}
          {hasMore ? ` · ${lines.length.toLocaleString()} loaded` : ''}
        </span>
        <span className="codex-src-spacer" />
        {savedFlash && <span className="codex-src-saved">已保存</span>}
        {isMarkdown && !editing && (
          <button
            type="button"
            className="codex-src-btn"
            onClick={() => {
              if (mode === 'rendered' && latest.current) {
                setDraft(latest.current.text);
                setEditing(true);
              }
              setMode(m => m === 'rendered' ? 'source' : 'rendered');
            }}
            title={mode === 'rendered' ? t('mind_inspector.code_src_view_source') : t('mind_inspector.code_src_view_rendered')}
          >
            {mode === 'rendered' ? <Code2 size={13} /> : <Eye size={13} />}
          </button>
        )}
        {editing ? (
          <>
            <button type="button" className="codex-src-btn" onClick={() => void cancelEdit()} disabled={saving} title={t('common.cancel')}>
              <X size={13} />
            </button>
            <button type="button" className="codex-src-btn codex-src-btn-primary" onClick={() => void save()} disabled={saving || readOnlySource || invalidConflict} title={conflict ? t('workbench.saveMerged') : t('common.save')}>
              {saving ? <Loader2 size={13} className="codex-spin" /> : <Save size={13} />}
            </button>
          </>
        ) : mode === 'source' ? (
          <button
            type="button"
            className="codex-src-btn"
            onClick={startEdit}
            disabled={hasMore || readOnlySource}
            title={readOnlySource ? t('workbench.previewOnly') : hasMore ? t('mind_inspector.code_src_edit_blocked') : t('common.edit')}
          >
            <Pencil size={13} />
          </button>
        ) : null}
      </div>

      {readOnlySource && <div className="codex-src-more">{t('workbench.previewOnly')}</div>}
      {editError && <div role="alert" className="codex-src-error">{editError}</div>}
      {conflict && <details open className="codex-src-conflict">
        <summary>{t('workbench.diskUpdated')} · {invalidConflict ? t('workbench.copyThenReload') : t('workbench.checkMerge')}</summary>
        <pre>{conflict.content}</pre>
      </details>}

      {editing ? (
        <div className="codex-src-scroll codex-src-editor">
          <div className="codex-src-gutter" ref={gutterRef} aria-hidden="true">
            {draft.split('\n').map((_, i) => (
              <div key={i} className="codex-src-ln">{i + 1}</div>
            ))}
          </div>
          <div className="codex-src-editor-stage">
            <pre
              ref={editHighlightRef}
              className="codex-src-edit-highlight"
              aria-hidden="true"
              dangerouslySetInnerHTML={{ __html: draftHtml || ' ' }}
            />
            <textarea
              ref={textareaRef}
              className="codex-src-textarea"
              value={draft}
              readOnly={saving || readOnlySource}
              onChange={(e) => { setDraft(e.target.value); remember(e.target.value); setSavedFlash(false); }}
              onKeyDown={event => {
                if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's') {
                  event.preventDefault();
                  if (!event.repeat && !event.nativeEvent.isComposing) void save();
                }
              }}
              onScroll={syncGutter}
              spellCheck={false}
              autoCapitalize="off"
              autoComplete="off"
              autoCorrect="off"
              wrap="off"
              aria-label={`Edit ${data.path}`}
            />
          </div>
        </div>
      ) : mode === 'rendered' ? (
        hasMore || readOnlySource ? (
          /* 分页未完：不给编辑，写盘会把还没加载的部分截断。退化成只读块视图。 */
          <div className="codex-src-scroll">
            {hasMore && <div className="codex-src-more">{t('workbench.loadForEdit')}</div>}
            <div className="codex-md codex-src-md">
              {mdBlocks.map((b, i) => <div key={b.key} className="codex-src-mdblock" data-md-block={i}>{b.node}</div>)}
            </div>
          </div>
        ) : (
          /* 渲染态直接就是编辑区：没有铅笔按钮，点进去就能打字 */
          <MarkdownFileContext.Provider value={mdCtx}>
            <MarkdownLiveEditor content={content} onSave={saveRenderedContent} onDraft={remember} />
          </MarkdownFileContext.Provider>
        )
      ) : (
        <div className="codex-src-scroll" ref={readonlyScrollRef}>
          <div className="codex-src-code">
            {codeLines.map((html, i) => (
              <div
                key={i}
                className={`codex-src-row${targetLine === i + 1 ? ' is-target-line' : ''}`}
                data-source-line={i + 1}
              >
                <span className="codex-src-ln">{i + 1}</span>
                <span className="codex-src-cell" dangerouslySetInnerHTML={{ __html: html }} />
              </div>
            ))}
          </div>
        </div>
      )}

      {!editing && hasMore && (
        <div className="codex-src-more">
          {moreError ? (
            <button type="button" className="codex-src-more-error" onClick={onReload}>{moreError} · {t('workbench.reloadFile')}</button>
          ) : (
            <button type="button" className="codex-src-more-btn" onClick={loadMore} disabled={loadingMore}>
              {loadingMore ? <Loader2 size={13} className="codex-spin" /> : null}
              加载更多（已加载 {lines.length.toLocaleString()} / 共 {totalLines.toLocaleString()} 行）
            </button>
          )}
        </div>
      )}
    </div>
  );
};

export default SourceFileView;
