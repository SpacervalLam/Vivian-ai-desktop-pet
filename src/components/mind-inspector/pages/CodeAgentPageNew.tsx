import { useNavigation } from '../NavigationContext';
import { getMindPortalRoot } from '../mindPortal';
import { TurnElapsedClock } from './TurnElapsedClock';
/**
 * CodeAgentPage — Codex 布局 + 手账风格
 *
 * - 布局仿 Codex：左侧任务会话栏 / 中央对话流 / 右侧检查器（概览 + 终端）
 * - 视觉：暖纸 + 点阵底纹 + 纸胶带 + 便签 + 线格输入区
 * - 后端连接保持 coding_* 命令与 coding:* 事件流（发送/取消/模式/权限/模型/推理/工作区）
 */

import React, { useState, useEffect, useLayoutEffect, useRef, useCallback, useMemo, useContext, lazy, Suspense } from 'react';
import { createPortal } from 'react-dom';
import { useVirtualizer } from '@tanstack/react-virtual';
import { useTranslation } from 'react-i18next';
import type { TFunction } from 'i18next';
import { listen, emit, type UnlistenFn } from '@tauri-apps/api/event';
import { invoke, convertFileSrc } from '@tauri-apps/api/core';
import { WebviewWindow } from '@tauri-apps/api/webviewWindow';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { saveSharedFile } from '../../../utils/sharedFiles';
import { open as openDialog, save as saveDialog, confirm as confirmDialog } from '@tauri-apps/plugin-dialog';
import { raiseWindow } from '../../../utils/windowRaiser';
import { reportInspectorSession } from '../../../utils/inspectorAttention';
import {
  Plus, ChevronDown, ChevronRight, Loader2,
  FileText, FilePlus, FileEdit, Terminal as TerminalIcon, Search, FolderTree,
  Wrench, FolderOpen, Braces, XCircle, X, Globe,
  Folder, Lock, Shield, Sparkles, Check, Code2,
  Activity, Send, Square, Play, List,
  PanelLeftClose, PanelLeftOpen, PanelRightClose, PanelRightOpen,
  Goal, ClipboardList, Copy, ThumbsUp, ThumbsDown, GitFork, Mic, Brain,
  HelpCircle, FileDiff, Settings, File as FileIcon, Info, StickyNote, Maximize2, Minimize2,
  ArrowUp, GitBranch, RotateCcw,
  Monitor, ListChecks, MousePointerClick, Keyboard, Camera, AppWindow,
} from 'lucide-react';
import './CodeAgentPage.css';
import './workbenchStrings';
import ImageLightbox from './ImageLightbox';
import { collectWorkActivity, formatWorkActivity, workPhaseOf, type WorkPhase } from './workActivitySummary';
import './workflowStrings';
import './browserStrings';
import SessionSearch from './SessionSearch';
import WorkCommandPalette from './WorkCommandPalette';
import { useWorkShortcuts } from './useWorkShortcuts';
import type { TurnChange as CodingFileChangeView, TurnReview } from './changeReviewModel';
import { WorkspaceFiles, useWorkspaceFiles } from './WorkspaceFiles';
import WorkSlashMenu, { WORK_SLASH_LIST_ID, workSlashOptionId } from './WorkSlashMenu';
import { parseSlashInput, slashCompletion, slashLabel, slashNeedsModel, slashOptions, slashQuery, type SlashOption } from './workSlash';
import ComposerEnvDock from './ComposerEnvDock';
import useWorkInputQueue from './useWorkInputQueue';
import WorkInputQueue from './WorkInputQueue';
import { useWorkTasks, WorkAttentionBar, WorkTaskDock, WorkTaskInlineCard, WorkTaskRail } from './WorkTaskPanel';
import WorkMemoryPanel from './WorkMemoryPanel';
import SessionSidebar from './SessionSidebar';
import { mergeSidebarSessions } from './sessionSidebarModel';
import WebEvidenceCard from './WebEvidenceCard';
import { parseWebEvidence } from './webEvidence';
import DesktopToolCard from './DesktopToolCard';
import {
  formatDesktopArgSummary,
  formatDesktopResultSummary,
  isDesktopTool,
} from '../../../utils/desktopToolFormat';
import { workSessionEvents, refreshCompletedTurn, updateSubagents, type SubagentRun } from './workSessionEvents';
import { workbenchLayout, revealWorkbenchTab, groupWorkMessages as groupChatMessages, stripToolCallAnnotations, WORKBENCH_READING_WIDTH } from './workbenchLayout';
import TurnRail, { buildTurns } from './TurnRail';
import ComposerEditor, { type ComposerEditorHandle } from './ComposerEditor';
import { ComposerSnow, Snowfall } from './ComposerSnow';
import { useComposerLanding } from './useComposerLanding';
import PinnedSummary from './PinnedSummary';
import { MarkdownFileContext, MarkdownText, renderMarkdownBlocks } from './codeMarkdown';
import { StreamFadeContext, StreamFadeText } from './StreamFadeText';
import { readWorkbenchSnapshot, WORKBENCH_SNAPSHOT_KEY, SNAPSHOT_SCROLL_SELECTORS,
  DRAFT_VIEW_KEY, draftViewKey, type DraftSettings, type SavedContent, type WorkbenchSnapshot } from './workbenchSnapshot';
import { imageKey, loadDraftImages, saveDraftImages } from './workbenchImages';
import ConfirmToast, { type ConfirmRiskLevel, type AllowAlwaysScope } from '../../ConfirmToast';
import { WorkDeliveryCard, type WorkArtifact, type WorkDelivery } from './WorkDeliveryCard';
import { WorkIsolationReview } from './WorkIsolationReview';
import { SourceFileView, type PreviewDraft } from './SourceFileView';
import OfficePreview from './OfficePreview';
import { PreviewEditCard, SelectionBubble, resolveSelectionTarget, type PendingEdit, type SelectionTarget } from './PreviewSelectionEdit';
import DOMPurify from 'dompurify';

const TerminalPanel = lazy(() => import('./TerminalPanel'));
const WorkflowPanel = lazy(() => import('./WorkflowPanel'));
const ChangesPanel = lazy(() => import('./ChangesPanel'));
const WorkspaceFileTree = lazy(() => import('./WorkspaceFileTree'));
const WorkDiffBlock = lazy(() => import('./WorkDiffBlock'));
const BrowserPanel = lazy(() => import('./BrowserPanel'));

/**
 * 把 markdown 文件链接补成绝对路径。
 *
 * 绝对路径（盘符 / UNC / 以 / 开头）原样返回；相对路径拼到会话工作区下。
 * 没有工作区时只能原样返回，交由预览面板报错——比静默丢弃更容易排查。
 */
function resolveWorkspacePath(path: string, cwd?: string): string {
  const p = path.trim();
  if (/^[A-Za-z]:[\\/]/.test(p) || p.startsWith('\\\\') || p.startsWith('/')) return p;
  if (!cwd) return p;
  const base = cwd.replace(/[\\/]+$/, '');
  return `${base}/${p.replace(/^\.\//, '')}`;
}

/**
 * 工作区内的绝对路径折成相对路径后展示。
 * 工具行目标若是根目录起点的绝对路径，会把文件名挤到省略号后面；
 * 折成相对路径后先看到文件名，完整路径仍保留在 title / 详情里。
 */
function relativizeWorkspacePath(path: string, cwd?: string): string {
  if (!cwd) return path;
  const normalizedPath = path.replace(/\\/g, '/');
  const normalizedCwd = cwd.replace(/\\/g, '/').replace(/\/$/, '');
  if (!normalizedCwd) return path;
  return normalizedPath.toLowerCase().startsWith(`${normalizedCwd.toLowerCase()}/`)
    ? normalizedPath.slice(normalizedCwd.length + 1)
    : path;
}

// ============ 类型 ============

/** 拖拽手柄宽度，与 `.codex-resize-handle` 的 width 保持一致（算右侧栏拖动上限用） */
const RESIZE_HANDLE_W = 6;

/** 左侧边栏的默认（初始）宽度。改这里会同时影响两处：侧栏的初始值、
 *  以及右侧栏的拖动上限（见 `WORKSPACE_MIN_W`）—— 所以只定义一次。 */
const LEFT_DEFAULT_W = 268;

/** Minimum reading space when panels are docked; narrow windows use drawers. */
const WORKSPACE_MIN_W = WORKBENCH_READING_WIDTH;

const LAYOUT_STORAGE_KEY = 'vivian-workbench-layout-v1';
function savedLayout() {
  try {
    const value = JSON.parse(localStorage.getItem(LAYOUT_STORAGE_KEY) || '{}');
    return {
      leftCollapsed: value.leftCollapsed === true,
      rightCollapsed: value.rightCollapsed !== false,
      focus: value.focus === true,
      leftWidth: typeof value.leftWidth === 'number' && Number.isFinite(value.leftWidth) ? Math.max(180, Math.min(460, value.leftWidth)) : LEFT_DEFAULT_W,
      rightWidth: typeof value.rightWidth === 'number' && Number.isFinite(value.rightWidth) ? Math.max(260, Math.min(720, value.rightWidth)) : 360,
    };
  } catch {
    return { leftCollapsed: false, rightCollapsed: true, focus: false, leftWidth: LEFT_DEFAULT_W, rightWidth: 360 };
  }
}

/**
 * 消息角色。
 *
 * `notice` 是宿主自己产生的**中性状态消息**（上下文压缩等），与 `error` 分开：
 * 后者代表执行失败、渲染成红色警示，前者只是提示，混用会把正常状态读成故障。
 */
type CodingRole = 'user' | 'assistant' | 'tool_use' | 'tool_result' | 'error' | 'notice' | 'commentary' | 'thinking';

/**
 * `coding:error` 事件的结构化分类，与后端 `CodingErrorKind` 一一对应。
 *
 * 前端一律按它分支，不要去匹配 message 文案——文案是给人看的展示值，
 * 会随措辞调整（且未来要本地化），拿它当协议用，改一个标点就会静默断线。
 */
type CodingErrorKind =
  | 'budget_exhausted'
  | 'budget_extended'
  | 'low_output_stop'
  | 'canceled'
  | 'tool_stream_lost'
  | 'llm_failure'
  | 'command_failed';

interface CodingMessage {
  role: CodingRole;
  content: string;
  images?: CodingImageView[] | null;
  file_refs?: CodingFileRef[] | null;
  /** show_widget 工具渲染的可视化组件（原始 SVG，随消息持久化） */
  widgets?: CodingWidget[] | null;
  /** 任务执行期间排队的插话（后端构建 LLM 上下文时加插话标注） */
  interjected?: boolean | null;
  /** 任务执行期间用户给出的引导（后端构建 LLM 上下文时加引导标注） */
  guided?: boolean | null;
  tool_name?: string | null;
  tool_arguments?: unknown;
  tool_success?: boolean | null;
  tool_call_id?: string | null;
  tool_duration_ms?: number | null;
  timestamp: number;
}

/** 用户消息附带的文件引用（@-mention 注入上下文）。 */
interface CodingFileRef {
  path: string;
  content?: string | null;
  error?: string | null;
}

interface CodingTokenUsage {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
}

interface CodingStats {
  turns: number;
  steps: number;
  llm_ms: number;
  tool_ms: number;
  usage: CodingTokenUsage;
  first_token_ms?: number;
  first_token_calls?: number;
}

/** 会话内一条文件变更（按文件聚合：累计增删行数 + 最近一次变更的 unified diff）。 */
interface FileChange {
  path: string;
  added: number;
  removed: number;
  diff: string;
}

/** 会话的附加工作区（主工作区之外额外授权的目录）。 */
interface ExtraWorkspace {
  path: string;
  /** 只读：拒绝写入与删除，读取不受影响 */
  read_only: boolean;
}

interface CodingSession {
  history_loaded?: boolean;
  stored_message_count?: number;
  session_id: string;
  char_id: string;
  /** 主工作区：决定相对路径、项目记忆、终端 cwd 与提示词环境块；空串表示无工作区模式 */
  working_directory: string;
  isolation?: { source: string; directory: string; base?: string | null };
  /** 附加工作区：主工作区之外可访问的目录（旧会话可能没有该字段） */
  extra_workspaces?: ExtraWorkspace[];
  title: string;
  mode: string;
  permission?: 'read_only' | 'workspace_write' | 'full_access' | string;
  model_id?: string | null;
  reasoning_level?: string;
  messages: CodingMessage[];
  status: 'idle' | 'running' | 'canceled';
  /**
   * 宿主算出的「在等谁」：`idle` / `working` / `queued` / `answer` / `blocked`。
   *
   * 与 `status` 互补而非重复——`status` 说 agent 在不在跑，它说这个会话此刻
   * 停在哪一步、需不需要人。`blocked` 的会话 `status` 同样是 `idle`。
   * 只在会话列表头下发，不存在于会话存档。
   */
  stage?: 'idle' | 'working' | 'queued' | 'answer' | 'blocked' | string;
  resume_available?: boolean;
  updated_at: number;
  /** 会话目标（/goal 设置） */
  goal?: string | null;
  goal_status?: GoalStatus | null;
  plan_draft_index?: number | null;
  /** 计划模式开关（/plan） */
  plan_mode?: boolean;
  /** 已批准执行方案（/plan approve 固化） */
  plan?: string | null;
  /** 单条消息级反馈（消息下标 → "up" / "down"） */
  message_feedback?: Record<number, string>;
  /**
   * 单条助手回复由宿主记录的本轮改动清单（消息下标 → 改动项）。
   *
   * 与 `content` 分开存放：这是界面元数据，不进 LLM 上下文；也不依赖模型在
   * 正文里自述「修改文件」小节——工具执行成功的那一刻宿主就知道改了什么。
   */
  message_changes?: Record<number, CodingFileChangeView[]>;
  stats?: CodingStats | null;
  /** 会话产物文件（write_file / edit_file 成功写入的路径） */
  deliverables?: string[];
  /** 会话内文件变更清单（变更页展示） */
  file_changes?: FileChange[];
  /** 上下文窗口（tokens，自动压缩阈值基准） */
  context_window?: number;
  /** 最近一次 LLM 请求的真实上下文规模（输入侧 token：input + cache_read + cache_write） */
  last_context_tokens?: number;
  /** 最近一次请求的上下文构成估算（[system, 工具定义, 对话消息] tokens） */
  last_context_breakdown?: [number, number, number];
}

// ============ 工具 Hook ============

/**
 * 横向滚动容器滚轮转水平滚动：把滚轮的纵向 deltaY 折算到 scrollLeft，
 * 并阻止页面纵向滚动（方便横向页签栏用滚轮左右滑动）。
 */
function useWheelHorizontalScroll<T extends HTMLElement>(): React.RefObject<T> {
  const ref = useRef<T>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (Math.abs(e.deltaY) <= 0 && Math.abs(e.deltaX) <= 0) return;
      const dx = e.deltaX || e.deltaY;
      const max = el.scrollWidth - el.clientWidth;
      if (max <= 0) return;
      const next = Math.min(Math.max(el.scrollLeft + dx, 0), max);
      if (next !== el.scrollLeft) {
        el.scrollLeft = next;
        e.preventDefault();
      }
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, []);
  return ref;
}

// ============ 常量 ============

/** 置顶摘要显隐的落盘键：'0' = 用户主动关过，其余（含未设置）= 默认展开 */
const PINNED_VISIBLE_KEY = 'vivian.code_agent.pinned_summary_visible';

/**
 * 置顶摘要的宽度策略。
 *
 * 它是**贴在主工作区右缘的一条信息列**（绝对定位，紧贴对话滚动条的左边），
 * 自己不参与 flex 分配——对话区靠 CSS 变量 `--codex-pinned-reserve` 留出的
 * 右内边距让位，这样滚动条才能留在整条工作区的最右侧。
 * 三个常量构成一条优先级：先保证对话区至少 CHAT_MIN_W（按对话区的 border-box
 * 宽度算，即「整条工作区宽度 − 面板宽度」），剩下的才给面板；面板自己也不低于
 * PINNED_W_MIN（再窄「提交或推送」这排按钮就会换行，很难看）。
 * 窗口够宽时面板恒为 PINNED_W_IDEAL，宽度一动不动，不会有任何多余动画。
 */
const PINNED_W_IDEAL = 250;
const PINNED_W_MIN = 186;
const CHAT_MIN_W = WORKBENCH_READING_WIDTH;
/**
 * 面板与正文之间的呼吸缝（px），随 `--codex-pinned-reserve` 一起给出去。
 *
 * 因为让位用的是 `max(基准内边距, 面板宽 + 呼吸缝)`（见 CodeAgentPage.css），
 * 展开时正文右缘恰好停在面板左侧这么宽的位置——「刚好不遮挡」。
 * 面板收起时整条留白一起归零，正文立刻回到左右对称的内边距。
 */
const PINNED_GAP_W = 18;

/** 输入框草稿：切换视图（正式会话 ↔ 预备会话）时整份存取。 */
type ComposerDraft = {
  text: string;
  images: DraftAttachment[];
  refs: { path: string; label: string }[];
};

// Composer container queries progressively wrap controls; the editor stays available.

const PERMISSIONS: Array<{ key: 'read_only' | 'workspace_write' | 'full_access'; label: string; icon: React.ReactNode; hint: string }> = [
  { key: 'read_only', label: 'Read Only', icon: <Lock size={14} />, hint: '只读权限' },
  { key: 'workspace_write', label: 'Auto', icon: <Shield size={14} />, hint: '普通读取与任务范围内的命令自动执行；运行中可切换' },
  { key: 'full_access', label: 'Full access', icon: <Sparkles size={14} />, hint: '完全访问' },
];

interface WorkModelChoice {
  id: string;
  name: string;
  /** 该模型可选的推理档位，由服务端能力表给出。 */
  reasoning: {
    /** 有序滑轨停点；空表示推理强度由服务端决定，只显示「自动」。 */
    levels: string[];
    /** 处在「自动」时滑轨的视觉落点（模型默认档）。 */
    default_level?: string | null;
  };
}


/**
 * 工具图标表。**只放图标**：展示名一律走 i18n 的 `code_tool_<工具名>`
 * （三语齐全），未收录的工具回退原始工具名——所以这里不能再放中文 label，
 * 否则调用方会不小心直接把写死的中文渲染出去。
 */
const TOOL_META: Record<string, { icon: React.ReactNode }> = {
  read_file: { icon: <FileText size={14} /> },
  write_file: { icon: <FilePlus size={14} /> },
  edit_file: { icon: <FileEdit size={14} /> },
  run_command: { icon: <TerminalIcon size={14} /> },
  grep_search: { icon: <Search size={14} /> },
  glob: { icon: <Search size={14} /> },
  list_dir: { icon: <FolderTree size={14} /> },
  compose_program: { icon: <Braces size={14} /> },
  computer_state: { icon: <Monitor size={14} /> },
  computer_plan: { icon: <ListChecks size={14} /> },
  computer_action: { icon: <MousePointerClick size={14} /> },
  global_input: { icon: <Keyboard size={14} /> },
  take_screenshot: { icon: <Camera size={14} /> },
  open_application: { icon: <AppWindow size={14} /> },
  close_application: { icon: <AppWindow size={14} /> },
};

function toolMeta(name: string): { icon: React.ReactNode } {
  return TOOL_META[name] ?? { icon: <Wrench size={14} /> };
}

/** 工具展示名。key 缺失（未收录的新工具）时 t 会回显 defaultValue，即原始工具名。 */
function toolLabel(name: string, t: TFunction): string {
  return t(`mind_inspector.code_tool_${name}`, { defaultValue: name });
}

// ============ 格式化 ============

function formatTokens(n: number): string {
  const scaled = (v: number): string =>
    v >= 100 ? String(Math.round(v)) : String(Math.round(v * 10) / 10);
  if (n < 1_000) return String(n);
  if (n < 1_000_000) return `${scaled(n / 1_000)}K`;
  return `${scaled(n / 1_000_000)}M`;
}

function formatDuration(ms: number): string {
  const s = ms / 1_000;
  if (s < 60) return `${Math.round(s * 10) / 10}s`;
  const whole = Math.round(s);
  return `${Math.floor(whole / 60)}m${whole % 60}s`;
}

function cacheHitPercent(u: CodingTokenUsage): number | null {
  const denom = u.input_tokens + u.cache_read_tokens + u.cache_write_tokens;
  return denom === 0 ? null : Math.round((u.cache_read_tokens / denom) * 100);
}

function diffStats(text: string): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const l of text.split('\n')) {
    if (l.startsWith('+++')) continue;
    if (l.startsWith('---')) continue;
    if (l.startsWith('+')) added += 1;
    else if (l.startsWith('-')) removed += 1;
  }
  return { added, removed };
}

// ============ 会话统计行 ============

const StatsLine: React.FC<{ stats?: CodingStats | null }> = ({ stats }) => {
  const { t } = useTranslation();
  if (!stats) return null;
  const groups: string[] = [];
  if (stats.steps > 0) {
    groups.push(t('mind_inspector.code_stats_turns', { turns: stats.turns, steps: stats.steps }));
    const durations: string[] = [];
    if (stats.llm_ms > 0) durations.push(`LLM ${formatDuration(stats.llm_ms)}`);
    if (stats.tool_ms > 0) durations.push(t('mind_inspector.code_stats_tool_time', { d: formatDuration(stats.tool_ms) }));
    if (durations.length > 0) groups.push(durations.join(' · '));
  }
  const fTokenMs = stats.first_token_ms ?? 0;
  const fTokenCalls = stats.first_token_calls ?? 0;
  if (fTokenCalls > 0 && fTokenMs > 0) {
    const avgFirst = fTokenMs / fTokenCalls / 1000;
    const streamMs = Math.max(0, stats.llm_ms - fTokenMs);
    const tokPerSec = streamMs > 0 ? stats.usage.output_tokens / (streamMs / 1000) : 0;
    groups.push(t('mind_inspector.code_stats_first_token', { avg: avgFirst.toFixed(1), tps: Math.round(tokPerSec) }));
  }
  const u = stats.usage;
  if (u && (u.input_tokens + u.cache_read_tokens + u.cache_write_tokens > 0 || u.output_tokens > 0)) {
    const hit = cacheHitPercent(u);
    if (hit !== null) groups.push(t('mind_inspector.code_stats_cache_hit', { p: hit }));
    const billed = u.input_tokens + u.cache_read_tokens + u.cache_write_tokens;
    groups.push(t('mind_inspector.code_stats_tokens', { in: formatTokens(billed), out: formatTokens(u.output_tokens) }));
  }
  if (groups.length === 0) return null;
  return (
    <div className="codex-stats-disclosure">
      <span className="codex-stats-hover-label" tabIndex={0}>{t('workbench.details')}<span>{formatDuration(stats.llm_ms + stats.tool_ms)}</span></span>
      <div className="codex-stats-line" title={groups.join(' | ')}>
      {groups.map((g, i) => (
        <React.Fragment key={g}>
          {i > 0 && <span style={{ margin: '0 10px' }} aria-hidden>|</span>}
          <span>{g}</span>
        </React.Fragment>
      ))}
      </div>
    </div>
  );
};

// ============ 图片附件 ============

const IMAGE_MIME_TYPES = new Set(['image/png', 'image/jpeg', 'image/webp', 'image/gif']);

interface DraftAttachment {
  id: string;
  file: File;
  previewUrl: string;
}

interface CodingImageView {
  media_type: string;
  data: string;
  name?: string | null;
}

/** show_widget 工具渲染的可视化组件（原始 SVG，前端经 dompurify 白名单渲染）。 */
interface CodingWidget {
  title: string;
  kind: string;
  code: string;
}

function snapshotContent(owner: string, draft: ComposerDraft, files: Map<string, File>): SavedContent {
  for (const image of draft.images) files.set(imageKey(owner, image.id), image.file);
  return { text: draft.text, refs: draft.refs, imageIds: draft.images.map(image => image.id) };
}

function restoreContent(owner: string, saved: SavedContent, files: Map<string, File>): ComposerDraft {
  const images = (saved.imageIds ?? []).flatMap(id => {
    const file = files.get(imageKey(owner, id));
    return file && IMAGE_MIME_TYPES.has(file.type) ? [{ id, file, previewUrl: URL.createObjectURL(file) }] : [];
  });
  return { text: saved.text, refs: saved.refs, images };
}

function mergeDrafts(first: ComposerDraft, second: ComposerDraft): ComposerDraft {
  return {
    text: [first.text, second.text].filter(Boolean).join('\n'),
    images: [...first.images, ...second.images], refs: [...first.refs, ...second.refs],
  };
}

function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result ?? '');
      resolve(result.slice(result.indexOf(',') + 1));
    };
    reader.onerror = () => reject(new Error('读取图片失败'));
    reader.readAsDataURL(file);
  });
}

const AttachmentRail: React.FC<{
  items: DraftAttachment[];
  onOpen: (item: DraftAttachment, origin: HTMLButtonElement) => void;
  onRemove: (item: DraftAttachment) => void;
}> = ({ items, onOpen, onRemove }) => {
  const railRef = useRef<HTMLDivElement | null>(null);
  const countRef = useRef<number | null>(null);
  const [edges, setEdges] = useState({ left: false, right: false });

  const updateEdges = useCallback(() => {
    const el = railRef.current;
    if (!el) return;
    const left = el.scrollLeft > 1;
    const right = el.scrollLeft < el.scrollWidth - el.clientWidth - 1;
    setEdges((prev) => (prev.left === left && prev.right === right ? prev : { left, right }));
  }, []);

  useLayoutEffect(() => {
    const grew = countRef.current !== null && items.length > countRef.current;
    countRef.current = items.length;
    const el = railRef.current;
    if (!el) return;
    if (grew) el.scrollLeft = el.scrollWidth - el.clientWidth;
    updateEdges();
  }, [items.length, updateEdges]);

  useEffect(() => {
    const el = railRef.current;
    if (!el) return;
    let disconnect = () => {};
    if (typeof ResizeObserver !== 'undefined') {
      const observer = new ResizeObserver(updateEdges);
      observer.observe(el);
      disconnect = () => observer.disconnect();
    }
    const onWheel = (event: WheelEvent) => {
      if (event.deltaY === 0) return;
      event.preventDefault();
      el.scrollBy({
        left: event.deltaX !== 0
          ? event.deltaX
          : Math.sign(event.deltaY) * Math.min(Math.abs(event.deltaY), 60),
        behavior: 'auto',
      });
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => {
      disconnect();
      el.removeEventListener('wheel', onWheel);
    };
  }, [updateEdges]);

  const page = (direction: -1 | 1) => {
    const el = railRef.current;
    if (!el) return;
    el.scrollBy({ left: direction * Math.max(el.clientWidth - 64, 200), behavior: 'smooth' });
  };

  const { t } = useTranslation();

  return (
    <div style={{ position: 'relative', minWidth: 0 }}>
      <div ref={railRef} onScroll={updateEdges} className="codex-attachment-rail">
        {items.map((item) => (
          <div key={item.id} className="codex-attachment-item">
            <button
              type="button"
              title={item.file.name || t('mind_inspector.code_attach_image')}
              onClick={(event) => onOpen(item, event.currentTarget)}
              className="codex-attachment-thumb"
            >
              <img src={item.previewUrl} alt={item.file.name || t('mind_inspector.code_attach_image')} />
            </button>
            <button
              type="button"
              title={t('mind_inspector.code_attach_remove')}
              onClick={() => onRemove(item)}
              className="codex-attachment-remove"
            >
              <X size={9} />
            </button>
          </div>
        ))}
      </div>
      {edges.left && (
        <button
          type="button"
          onClick={() => page(-1)}
          className="codex-icon-btn"
          style={{ position: 'absolute', left: 2, top: '50%', transform: 'translateY(-50%)', zIndex: 2, width: 24, height: 24 }}
        >
          <ChevronRight size={12} style={{ transform: 'rotate(180deg)' }} />
        </button>
      )}
      {edges.right && (
        <button
          type="button"
          onClick={() => page(1)}
          className="codex-icon-btn"
          style={{ position: 'absolute', right: 2, top: '50%', transform: 'translateY(-50%)', zIndex: 2, width: 24, height: 24 }}
        >
          <ChevronRight size={12} />
        </button>
      )}
    </div>
  );
};

const DropOverlay: React.FC<{ disabled?: boolean }> = ({ disabled }) => {
  const { t } = useTranslation();
  return (
  <div role="status" className="codex-drop-overlay">
    <div className="codex-drop-overlay-inner">
      <FileIcon size={40} strokeWidth={1.4} style={{ color: 'var(--codex-ink-soft)' }} />
      <div style={{ marginTop: 16, fontSize: 20, fontWeight: 600, lineHeight: 28 }}>
        {disabled ? t('mind_inspector.code_attach_unsupported') : t('workbench.dropFiles')}
      </div>
      {!disabled && (
        <div style={{ marginTop: 12, fontSize: 13, color: 'var(--codex-ink-faint)' }}>
          {t('workbench.dropFilesHint')}
        </div>
      )}
    </div>
  </div>
  );
};

// ============ 代码块 / 文件工具卡片 ============

const FILE_TOOLS = new Set(['read_file', 'write_file', 'edit_file']);

function isFileTool(name: string): boolean {
  return FILE_TOOLS.has(name);
}

function filePathFromArgs(argsJson: string): string {
  if (!argsJson) return '';
  try {
    const o = JSON.parse(argsJson);
    const v = o?.path ?? o?.file_path ?? o?.file ?? o?.target;
    return typeof v === 'string' ? v : '';
  } catch {
    return '';
  }
}

function looksLikeDiff(text: string): boolean {
  if (!text) return false;
  return /^\+\+\+/m.test(text) || /^---/m.test(text) || /^@@/m.test(text);
}

const DiffCodeBlock: React.FC<{ text: string; maxHeight?: number }> = ({ text, maxHeight }) => {
  if (!looksLikeDiff(text)) {
    return <pre className="codex-pre" style={{ maxHeight }}>{text}</pre>;
  }
  return <Suspense fallback={<pre className="codex-pre" style={{ maxHeight }}>{text}</pre>}>
    <WorkDiffBlock text={text} maxHeight={maxHeight} />
  </Suspense>;
};

const HEAD_TAIL_MAX_LINES = 40;
const HEAD_TAIL_HEAD = 24;
const HEAD_TAIL_TAIL = 12;

const FoldButton: React.FC<{ label: string; onClick: () => void }> = ({ label, onClick }) => (
  <button type="button" onClick={onClick} className="codex-fold-btn">
    {label}
  </button>
);

const HeadTailText: React.FC<{ text: string }> = ({ text }) => {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const lines = text.split('\n');
  if (lines.length <= HEAD_TAIL_MAX_LINES || expanded) {
    return (
      <div>
        <pre className="codex-pre" style={{ maxHeight: expanded ? 480 : 360 }}>{text}</pre>
        {expanded && lines.length > HEAD_TAIL_MAX_LINES && (
          <FoldButton label={t('mind_inspector.code_fold_collapse', { n: lines.length })} onClick={() => setExpanded(false)} />
        )}
      </div>
    );
  }
  const head = lines.slice(0, HEAD_TAIL_HEAD).join('\n');
  const tail = lines.slice(-HEAD_TAIL_TAIL).join('\n');
  const hidden = lines.length - HEAD_TAIL_HEAD - HEAD_TAIL_TAIL;
  return (
    <div>
      <pre className="codex-pre" style={{ margin: 0, borderBottomLeftRadius: 0, borderBottomRightRadius: 0 }}>{head}</pre>
      <FoldButton label={t('mind_inspector.code_fold_expand', { n: hidden })} onClick={() => setExpanded(true)} />
      <pre className="codex-pre" style={{ marginTop: 0, borderTopLeftRadius: 0, borderTopRightRadius: 0 }}>{tail}</pre>
    </div>
  );
};

const NumberedFileBody: React.FC<{ text: string }> = ({ text }) => {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const lines = (text || t('mind_inspector.code_empty_text')).split('\n');
  const renderLines = (from: number, slice: string[]) =>
    slice.map((l, i) => (
      <div key={from + i} className="codex-numbered-line">
        <span className="codex-numbered-gutter">{from + i + 1}</span>
        <span style={{ color: 'var(--codex-ink)' }}>{l === '' ? '\u00A0' : l}</span>
      </div>
    ));
  if (lines.length <= HEAD_TAIL_MAX_LINES || expanded) {
    return (
      <div>
        <div className="codex-pre" style={{ padding: '12px 14px 12px 0', maxHeight: expanded ? 480 : 360 }}>
          {renderLines(0, lines)}
        </div>
        {expanded && lines.length > HEAD_TAIL_MAX_LINES && (
          <FoldButton label={t('mind_inspector.code_fold_collapse', { n: lines.length })} onClick={() => setExpanded(false)} />
        )}
      </div>
    );
  }
  const head = lines.slice(0, HEAD_TAIL_HEAD);
  const tail = lines.slice(-HEAD_TAIL_TAIL);
  const hidden = lines.length - HEAD_TAIL_HEAD - HEAD_TAIL_TAIL;
  return (
    <div>
      <div className="codex-pre" style={{ padding: '12px 14px 12px 0' }}>{renderLines(0, head)}</div>
      <FoldButton label={t('mind_inspector.code_fold_expand', { n: hidden })} onClick={() => setExpanded(true)} />
      <div className="codex-pre" style={{ padding: '12px 14px 12px 0', marginTop: 0 }}>
        {renderLines(lines.length - tail.length, tail)}
      </div>
    </div>
  );
};

const FileToolBody: React.FC<{ path: string; result?: string; name: string }> = ({ path, result, name }) => {
  const { t } = useTranslation();
  // edit_file 的结果 JSON 内嵌后端生成的 unified diff，优先取出渲染；
  // 其余工具（或 JSON 解析失败）回退到对结果文本本身做 diff 探测
  const editDiff = (() => {
    if (name !== 'edit_file') return '';
    const o = tryParseJsonObject(result || '');
    const d = o && typeof o.diff === 'string' ? o.diff : '';
    return d.trim() ? d : '';
  })();
  const diffText = editDiff || (looksLikeDiff(result || '') ? (result || '') : '');
  const isDiff = !!diffText;
  const ds = isDiff ? diffStats(diffText) : null;
  return (
    <div style={{ borderTop: '1px dashed var(--codex-line-light)' }}>
      <div className="codex-file-banner">
        <FileText size={12} style={{ flexShrink: 0, color: 'var(--codex-ink-faint)' }} />
        <span className="codex-file-banner-path">{path || t('mind_inspector.code_file_no_path')}</span>
        <span className="codex-file-banner-tag">{isDiff ? 'diff' : name === 'read_file' ? t('mind_inspector.code_tool_content_tag') : name}</span>
      </div>
      {result !== undefined ? (
        <div className="codex-tool-body">
          {isDiff ? (
            <>
              <DiffCodeBlock text={diffText} maxHeight={360} />
              {ds && (ds.added > 0 || ds.removed > 0) && (
                <div style={{
                  display: 'flex', alignItems: 'center', gap: 8, marginTop: 6, padding: '2px 10px',
                  fontSize: 12, color: 'var(--codex-ink-faint)', userSelect: 'none',
                }}>
                  <span style={{ color: 'var(--codex-success)' }}>+{ds.added}</span>
                  <span style={{ color: 'var(--codex-danger)' }}>−{ds.removed}</span>
                  <span style={{ color: 'var(--codex-ink-faint)' }}>·</span>
                  <span>{t('mind_inspector.code_changes_count', { n: ds.added + ds.removed })}</span>
                </div>
              )}
            </>
          ) : name === 'read_file' ? (
            <NumberedFileBody text={result} />
          ) : (
            <HeadTailText text={result || t('mind_inspector.code_empty_text')} />
          )}
        </div>
      ) : (
        <div className="codex-tool-body" style={{ fontSize: 13, color: 'var(--codex-ink-faint)' }}>{t('mind_inspector.code_wait_result')}</div>
      )}
    </div>
  );
};

/** show_widget 组件卡片：受控渲染（dompurify 白名单）+ 失败降级 + 源码展开。 */
const WidgetCard: React.FC<{ widget: CodingWidget }> = ({ widget }) => {
  const { t } = useTranslation();
  const [showSource, setShowSource] = useState(false);
  const sanitized = useMemo(() => {
    try {
      return DOMPurify.sanitize(widget.code);
    } catch {
      return '';
    }
  }, [widget.code]);
  const ok = sanitized.includes('<svg');

  return (
    <div className="codex-widget-card">
      <div className="codex-widget-card-head">
        <span className="codex-widget-card-title">{widget.title}</span>
        <button
          type="button"
          className="codex-widget-card-toggle"
          onClick={() => setShowSource((s) => !s)}
        >
          {showSource ? t('mind_inspector.code_hide_source') : t('mind_inspector.code_show_source')}
        </button>
      </div>
      {ok ? (
        <div className="codex-widget-card-body" dangerouslySetInnerHTML={{ __html: sanitized }} />
      ) : (
        <div className="codex-widget-card-error">
          <XCircle size={14} style={{ flexShrink: 0 }} />
          <span>{t('mind_inspector.code_sanitize_blocked')}</span>
        </div>
      )}
      {showSource && (
        <pre className="codex-pre codex-widget-source">{widget.code}</pre>
      )}
    </div>
  );
};

// ============ 工具卡片紧凑摘要 ============
// 目标：非文件工具不再统一渲染"大 IN/OUT 框"，而是按工具类型给出一行关键信息
// （参数中的命令/模式/路径、结果中的匹配数/退出码/条目数等），
// 详情（完整 IN/OUT）留在展开态；空参数/空结果不再制造大片空白。

function tryParseJsonObject(s: string): Record<string, unknown> | null {
  if (!s) return null;
  try {
    const v = JSON.parse(s);
    return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

/** 兼容 {data:{...}} 包装（部分工具结果外层带 data 键） */
function unwrapToolData(o: Record<string, unknown>): Record<string, unknown> {
  return o.data && typeof o.data === 'object' && !Array.isArray(o.data)
    ? (o.data as Record<string, unknown>)
    : o;
}

function compactValue(v: unknown, max = 60): string {
  if (v === null || v === undefined) return 'null';
  const s = typeof v === 'string' ? v : JSON.stringify(v);
  if (!s) return '';
  return s.length > max ? s.slice(0, max) + '…' : s;
}

const TOOL_ARG_KEY_ORDER = ['description', 'url', 'command', 'pattern', 'query', 'path', 'file_path', 'file', 'target', 'directory'];
const TOOL_ARG_PATH_KEYS = new Set(['path', 'file_path', 'file', 'target', 'directory', 'dir']);

/** 参数摘要：优先取关键字段（命令/模式/路径等）；空参数返回 ''（区别于"有参数但为空"） */
function toolArgSummary(argsJson: string, tr?: (key: string, opts?: Record<string, unknown>) => string, cwd?: string): string {
  const o = tryParseJsonObject(argsJson);
  if (o) {
    for (const k of TOOL_ARG_KEY_ORDER) {
      const v = o[k];
      if (typeof v === 'string' && (v as string).trim()) {
        const value = (v as string).trim();
        return `${k}: ${compactValue(TOOL_ARG_PATH_KEYS.has(k) ? relativizeWorkspacePath(value, cwd) : value, 80)}`;
      }
      if (typeof v === 'number') return `${k}: ${v}`;
    }
    const entries = Object.entries(o).filter(([, v]) => v !== null && v !== undefined && v !== '');
    if (entries.length === 0) return '';
    if (entries.length <= 2) return entries.map(([k, v]) => `${k}: ${compactValue(v)}`).join(' · ');
    return tr ? tr('mind_inspector.code_args_count', { n: entries.length }) : `${entries.length} 个参数`;
  }
  const t = (argsJson || '').trim();
  return t ? compactValue(t, 80) : '';
}

/** 结果摘要：按工具类型提取关键信息（一行）；无结果返回 '' */
function toolResultSummary(name: string, result: string | undefined, success: boolean | null | undefined, tr?: (key: string, opts?: Record<string, unknown>) => string): string {
  if (result === undefined) return '';
  const t = (result || '').trim();
  if (!t) return success === false
    ? (tr ? tr('mind_inspector.code_tool_failed_no_out') : '执行失败（无输出）')
    : (tr ? tr('mind_inspector.code_empty_text') : '（无返回内容）');
  const o = tryParseJsonObject(t);
  if (o) {
    const d = unwrapToolData(o);
    if (name === 'grep_search') {
      const m = Array.isArray(d.matches) ? d.matches.length : typeof d.matches === 'number' ? d.matches : null;
      const fs = typeof d.files_scanned === 'number' ? d.files_scanned : null;
      if (m !== null) {
        const hit = m > 0
          ? (tr ? tr('mind_inspector.code_grep_found', { n: m }) : `找到 ${m} 处匹配`)
          : (tr ? tr('mind_inspector.code_grep_not_found') : '未找到匹配');
        return `${hit}${fs !== null ? ` · ${tr ? tr('mind_inspector.code_scan_files', { n: fs }) : `扫描 ${fs} 个文件`}` : ''}`;
      }
    }
    if (name === 'glob' || name === 'find') {
      const n = typeof d.count === 'number' ? d.count : Array.isArray(d.files) ? d.files.length : null;
      if (n !== null) {
        return n > 0
          ? (tr ? tr('mind_inspector.code_glob_found', { n }) : `找到 ${n} 个文件`)
          : (tr ? tr('mind_inspector.code_glob_not_found') : '未找到文件');
      }
    }
    if (name === 'list_dir') {
      const n = typeof d.entries === 'number' ? d.entries : Array.isArray(d.entries) ? d.entries.length : null;
      if (n !== null) return tr ? tr('mind_inspector.code_entries_count', { n }) : `${n} 个条目`;
    }
    if (name === 'run_command') {
      const code = typeof d.exit_code === 'number' ? d.exit_code : null;
      const err = typeof d.stderr === 'string' ? d.stderr.trim() : '';
      const out = typeof d.output === 'string' ? d.output.trim() : typeof d.stdout === 'string' ? d.stdout.trim() : '';
      const head = (err || out).split('\n')[0] || '';
      const status = code !== null
        ? (code === 0
          ? (tr ? tr('mind_inspector.code_exit_success') : '✓ 成功')
          : (tr ? tr('mind_inspector.code_exit_code', { n: code }) : `✕ 退出码 ${code}`))
        : success === false
          ? (tr ? tr('mind_inspector.code_run_failed') : '✕ 失败')
          : (tr ? tr('mind_inspector.code_done') : '完成');
      return `${status}${head ? ` · ${compactValue(head, 80)}` : ''}`;
    }
    if (name === 'edit_file' || name === 'write_file') {
      if (typeof d.matches === 'number') return tr ? tr('mind_inspector.code_edit_changes', { n: d.matches }) : `改动 ${d.matches} 处`;
      // edit_file 结果内嵌 unified diff → 摘要行直接给 +新增/−删除 行数
      if (typeof d.diff === 'string' && d.diff.trim()) {
        const st = diffStats(d.diff);
        if (st.added > 0 || st.removed > 0) return `+${st.added} −${st.removed}`;
      }
      if (typeof d.path === 'string') return `${tr ? tr('mind_inspector.code_path_label') : '路径'} ${compactValue(d.path, 60)}`;
      if (d.ok === true) return tr ? tr('mind_inspector.code_written') : '已写入';
    }
    // 通用对象：取前两个非空键（数组只报数量）
    const pairs = Object.entries(d).filter(
      ([, v]) => v !== null && v !== undefined && v !== '' && !(Array.isArray(v) && v.length === 0),
    );
    if (pairs.length > 0) {
      return pairs.slice(0, 2).map(([k, v]) => `${k}: ${compactValue(Array.isArray(v) ? (tr ? tr('mind_inspector.code_items_count', { n: v.length }) : `${v.length} 项`) : v)}`).join(' · ');
    }
  }
  // 纯文本：取首行截断
  return compactValue(t.split('\n')[0], 100);
}

// ============ 工具调用 IN/OUT 展示（全新实现） ============
// 结构：IN/OUT 各占一行，左侧标签、右侧内容；内容用 <pre> 渲染，
// 合法 JSON 自动美化缩进并分色高亮，超长内容头/尾截断 + 展开。

/** 输入/输出文本：可解析为 JSON 时按 2 空格缩进美化；否则原样返回 */
function formatInOut(text: string): string {
  if (!text) return text;
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}

/** 超长截断阈值（按行） */
const IN_OUT_MAX_LINES = 40;
const IN_OUT_HEAD = 24;
const IN_OUT_TAIL = 12;

/** IN/OUT 内容是否视为"空"：空白、空字符串、空对象 {}、空数组 []、null 都算空，空则不渲染该栏 */
function isInOutEmpty(text: string): boolean {
  const t = text.trim();
  return !t || t === '{}' || t === '[]' || t === 'null';
}

/**
 * JSON 语法高亮：对文本做轻量 tokenize 后返回带色 span 序列。
 * 键/冒号 → 紫；字符串 → 棕；数字 → 青；true/false/null → 琥珀；其余原样文本。
 */
function highlightJson(text: string): React.ReactNode[] {
  const re = /("(?:[^"\\]|\\.)*")(\s*:)?|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|true|false|null/g;
  const nodes: React.ReactNode[] = [];
  let last = 0;
  let k = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text)) !== null) {
    if (m.index > last) nodes.push(text.slice(last, m.index));
    const [full, str, colon] = m;
    if (str !== undefined) {
      if (colon !== undefined) {
        nodes.push(
          <span key={k++} className="codex-inout-k">{str}</span>,
          <span key={k++} className="codex-inout-c">{colon}</span>,
        );
      } else {
        nodes.push(<span key={k++} className="codex-inout-s">{str}</span>);
      }
    } else if (full === 'true' || full === 'false' || full === 'null') {
      nodes.push(<span key={k++} className="codex-inout-w">{full}</span>);
    } else {
      nodes.push(<span key={k++} className="codex-inout-n">{full}</span>);
    }
    last = m.index + full.length;
  }
  if (last < text.length) nodes.push(text.slice(last));
  return nodes;
}

/** 单条 IN/OUT 内容块：<pre> 渲染 + 超长截断 + 展开按钮 */
const InOutBlock: React.FC<{ text: string; failed?: boolean }> = ({ text, failed }) => {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const body = useMemo(() => formatInOut(text), [text]);
  const lines = body.split('\n');
  const tooLong = lines.length > IN_OUT_MAX_LINES;
  const renderPre = (chunk: string) => (
    <pre className={`codex-inout-pre${failed ? ' codex-inout-pre-err' : ''}`}>
      {highlightJson(chunk)}
    </pre>
  );
  if (!tooLong || expanded) {
    return (
      <div className="codex-inout-body">
        {renderPre(body)}
        {expanded && tooLong && (
          <FoldButton label={t('mind_inspector.code_fold_collapse', { n: lines.length })} onClick={() => setExpanded(false)} />
        )}
      </div>
    );
  }
  const head = lines.slice(0, IN_OUT_HEAD).join('\n');
  const tail = lines.slice(-IN_OUT_TAIL).join('\n');
  const hidden = lines.length - IN_OUT_HEAD - IN_OUT_TAIL;
  return (
    <div className="codex-inout-body">
      {renderPre(head)}
      <FoldButton label={t('mind_inspector.code_fold_expand', { n: hidden })} onClick={() => setExpanded(true)} />
      {renderPre(tail)}
    </div>
  );
};

/** IN/OUT 行：内容占主列，右上角徽章标注「输入/输出」 */
const InOutRow: React.FC<{ label: string; text: string; failed?: boolean }> = ({ label, text, failed }) => (
  <div className="codex-inout-row">
    <div className="codex-inout-cell"><InOutBlock text={text} failed={failed} /></div>
    <span className="codex-inout-badge">{label}</span>
  </div>
);

interface ToolCallRowProps {
  name: string;
  argumentsJson: string;
  result?: string;
  success?: boolean | null;
  running?: boolean;
  stopped?: boolean;
  durationMs?: number | null;
  cwd?: string;
}

const ToolCallRow = React.memo(function ToolCallRow({ name, argumentsJson, result, success, running, stopped, durationMs, cwd }: ToolCallRowProps) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const meta = toolMeta(name);
  const label = toolLabel(name, t);
  const tr = (key: string, opts?: Record<string, unknown>) => t(key, { ...opts, defaultValue: '' });
  // 完成态保持中性，只有运行中/失败才着色——否则整组工具行会被绿色淹没。
  const statusColor = running
    ? 'var(--codex-accent)'
    : success === false
      ? 'var(--codex-danger)'
      : 'var(--codex-ink-soft)';

  const argSum = isDesktopTool(name)
    ? (formatDesktopArgSummary(name, argumentsJson, tr) || toolArgSummary(argumentsJson, tr, cwd))
    : toolArgSummary(argumentsJson, tr, cwd);
  const resSum = isDesktopTool(name)
    ? (formatDesktopResultSummary(name, result, tr) || toolResultSummary(name, result, success, tr))
    : toolResultSummary(name, result, success, tr);

  return (
    <div className={`codex-tool-row${expanded ? ' expanded' : ''}${success === false ? ' failed' : ''}`}>
      <button type="button" onClick={() => setExpanded((v) => !v)} className="codex-tool-header" aria-expanded={expanded} title={`${label} · ${name}${argSum ? ` · ${argSum}` : ''}`}>
        <span style={{ color: statusColor, display: 'inline-flex', flexShrink: 0 }}>{meta.icon}</span>
        <span className="codex-tool-label">{label}</span>
        <span className="codex-tool-target">{argSum || name}</span>
        {durationMs != null && !running && (
          <span className="codex-tool-duration">{formatDuration(durationMs)}</span>
        )}
        {running ? (
          <span className="codex-tool-status codex-tool-status-run">
            <Loader2 size={12} className="codex-spin" />
            {t('mind_inspector.code_tool_running')}
          </span>
        ) : success === true ? (
          <span className="codex-tool-status codex-tool-status-ok">{t('mind_inspector.code_tool_done')}</span>
        ) : success === false ? (
          <span className="codex-tool-status codex-tool-status-err">{t('mind_inspector.code_tool_failed')}</span>
        ) : result === undefined ? <span className="codex-tool-status">{t(stopped ? 'workbench.stopped' : 'workbench.pending')}</span> : null}
        <span className="codex-tool-chevron">
          {expanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        </span>
      </button>
      {isFileTool(name) ? (
        expanded && <FileToolBody path={filePathFromArgs(argumentsJson)} result={result} name={name} />
      ) : ((name === 'web_search' || name === 'read_content' || name === 'web_fetch') && parseWebEvidence(result)) ? (
        expanded && <WebEvidenceCard result={result} />
      ) : isDesktopTool(name) ? (
        <>
          {!expanded && resSum && (
            <div className="codex-tool-summary" title={resSum}>
              <span className={`codex-tool-summary-res${success === false ? ' codex-tool-summary-err' : ''}`}>
                {resSum}
              </span>
            </div>
          )}
          {expanded && <DesktopToolCard name={name} argumentsJson={argumentsJson} result={result} />}
        </>
      ) : (
        <>
          {/* Errors remain visible even when their details are collapsed. */}
          {!expanded && success === false && resSum && (
            <div className="codex-tool-summary" title={resSum}>
                <span className={`codex-tool-summary-res${success === false ? ' codex-tool-summary-err' : ''}`}>
                  {resSum}
                </span>
            </div>
          )}
          {/* 展开后的完整详情：IN/OUT（内容为空则该栏不显示；都空则整个详情不渲染） */}
          {expanded && (
            <div className="codex-tool-detail">
              {!isInOutEmpty(argumentsJson) || (result !== undefined && !isInOutEmpty(result)) ? (
                <div className="codex-tool-io">
                  {!isInOutEmpty(argumentsJson) && (
                    <InOutRow label={t('mind_inspector.code_inout_in')} text={argumentsJson.trim()} />
                  )}
                  {!isInOutEmpty(argumentsJson) && result !== undefined && !isInOutEmpty(result) && (
                    <div className="codex-inout-divider" />
                  )}
                  {result !== undefined && !isInOutEmpty(result) && (
                    <InOutRow label={t('mind_inspector.code_inout_out')} text={result.trim()} failed={success === false} />
                  )}
                </div>
              ) : null}
            </div>
          )}
        </>
      )}
    </div>
  );
});

// ============ 思考（默认只给预览，展开后阅读全文） ============

const THOUGHT_PREVIEW_CHARS = 96;
const THOUGHT_LONG_LINES = 3;

/** 工作思考块：折叠态保留首行预览，避免整段推理把操作流冲散。 */
const ThinkingNote = React.memo(function ThinkingNote({ content }: { content: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const text = content.trim();
  if (!text) return null;
  const plain = text.replace(/\s+/g, ' ');
  const long = text.length > 280 || text.split('\n').length > THOUGHT_LONG_LINES;
  return (
    <div className={`codex-thought${long && !open ? ' compact' : ''}`}>
      <div className="codex-thought-head">
        <Brain size={12} aria-hidden />
        <span className="codex-thought-label">{t('workbench.thinking')}</span>
        {long && !open && (
          <span className="codex-thought-preview" title={plain}>
            {plain.slice(0, THOUGHT_PREVIEW_CHARS)}
          </span>
        )}
        {long && (
          <button
            type="button"
            className="codex-thought-toggle"
            aria-expanded={open}
            onClick={() => setOpen((value) => !value)}
          >
            {t(open ? 'workbench.thinkingShowLess' : 'workbench.thinkingShowAll')}
          </button>
        )}
      </div>
      {(!long || open) && (
        <div className="codex-thought-body">
          <MarkdownText text={text} keyPrefix="thought" />
        </div>
      )}
    </div>
  );
});

// ============ 工作过程阶段（探索 / 编辑 / 验证） ============

interface ActivityPhaseInfo {
  phase: WorkPhase;
  /** 该连续阶段内的工具调用数 */
  count: number;
  /** 编辑/读取涉及的不重复文件数 */
  files: number;
  failed: number;
}

/** 按“连续同类工具”切阶段：思考/旁白不打断阶段，只在阶段首条工具行前插入标题。 */
function buildActivityPhases(msgs: CodingMessage[], weights?: readonly number[]): Map<number, ActivityPhaseInfo> {
  const headers = new Map<number, ActivityPhaseInfo>();
  let current: { start: number; info: ActivityPhaseInfo; files: Set<string> } | null = null;
  const flush = () => {
    if (current === null) return;
    current.info.files = current.files.size;
    headers.set(current.start, current.info);
  };
  msgs.forEach((msg, index) => {
    const name = msg.tool_name;
    if (!name) return;
    const phase = workPhaseOf(name);
    if (current !== null && current.info.phase === phase) {
      current.info.count += weights?.[index] ?? 1;
      if (isFileTool(name)) {
        const path = filePathFromArgs(typeof msg.tool_arguments === 'string' ? msg.tool_arguments : JSON.stringify(msg.tool_arguments ?? ''));
        if (path) current.files.add(path);
      }
      if (msg.tool_success === false) current.info.failed += 1;
      return;
    }
    flush();
    const files = new Set<string>();
    if (isFileTool(name)) {
      const path = filePathFromArgs(typeof msg.tool_arguments === 'string' ? msg.tool_arguments : JSON.stringify(msg.tool_arguments ?? ''));
      if (path) files.add(path);
    }
    current = {
      start: index,
      info: { phase, count: weights?.[index] ?? 1, files: 0, failed: msg.tool_success === false ? 1 : 0 },
      files,
    };
  });
  flush();
  return headers;
}

/** 连续的空搜索结果合并成一行，避免“未找到匹配”刷屏。 */
function isEmptySearchResult(msg: CodingMessage): boolean {
  const name = msg.tool_name ?? '';
  if (msg.role !== 'tool_result' || msg.tool_success === false) return false;
  if (!/search|grep|glob|find/.test(name)) return false;
  const parsed = tryParseJsonObject(msg.content || '');
  if (!parsed) return false;
  const data = unwrapToolData(parsed);
  if (Array.isArray(data.matches)) return data.matches.length === 0;
  if (Array.isArray(data.results)) return data.results.length === 0;
  if (Array.isArray(data.files)) return data.files.length === 0;
  if (typeof data.matches === 'number') return data.matches === 0;
  if (typeof data.count === 'number') return data.count === 0;
  return false;
}

const NoResultRow: React.FC<{ count: number }> = ({ count }) => {
  const { t } = useTranslation();
  return (
    <div className="codex-no-result-row">
      <Search size={13} aria-hidden />
      <span>{t('workbench.noResultGroup', { n: count })}</span>
    </div>
  );
};

const ActivityPhaseRow: React.FC<{ info: ActivityPhaseInfo }> = ({ info }) => {
  const { t } = useTranslation();
  const name = t(`workbench.phase_${info.phase}`);
  const meta = info.phase === 'edit' && info.files > 0
    ? t('workbench.phase_files', { n: info.files })
    : t('workbench.phase_steps', { n: info.count });
  return (
    <div className="codex-activity-phase" data-phase={info.phase}>
      <span className="codex-activity-phase-dot" aria-hidden />
      <span className="codex-activity-phase-name">{name}</span>
      <span className="codex-activity-phase-meta">{meta}</span>
      {info.failed > 0 && (
        <span className="codex-activity-phase-fail">
          <XCircle size={10} aria-hidden />
          {t('workbench.activity_failed', { n: info.failed })}
        </span>
      )}
      <span className="codex-activity-phase-rule" aria-hidden />
    </div>
  );
};

type ActivityFilter = 'all' | 'failed' | 'files' | 'thinking';

type ActivityProcessItem =
  | { kind: 'phase'; key: string; info: ActivityPhaseInfo }
  | { kind: 'msg'; key: string; msg: CodingMessage; index: number; noResultCount?: number };

// ============ 工作过程（连续工具调用行） ============

/** 工具活动列表：摘要行展开后显示调用记录。 */
const ToolActivity: React.FC<{
  msgs: CodingMessage[];
  settled: boolean;
  completed: boolean;
  sessionRunning: boolean;
  cwd: string;
}> = ({ msgs, settled, completed, sessionRunning, cwd }) => {
  const { t } = useTranslation();
  // Finish once into a drawer; users can reopen it without subsequent renders closing it.
  const [expanded, setExpanded] = useState(false);
  useLayoutEffect(() => { if (completed) setExpanded(false); }, [completed]);

  // 组统计：总耗时 / 未返回步骤；类别计数交给 workActivitySummary，避免重复计算。
  const stats = useMemo(() => {
    let ms = 0;
    let started = 0;
    for (const m of msgs) {
      if (m.role === 'tool_result') ms += m.tool_duration_ms ?? 0;
      else if (m.role === 'tool_use' && m.tool_name) started += 1;
    }
    return { ms, pending: started };
  }, [msgs]);

  const summary = useMemo(() => collectWorkActivity(msgs), [msgs]);
  const facts = useMemo(() => formatWorkActivity(summary, t), [summary, t]);
  const [filter, setFilter] = useState<ActivityFilter>('all');
  const headerRef = useRef<HTMLButtonElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const filterCounts = useMemo(() => {
    let failed = 0;
    let files = 0;
    let thinking = 0;
    for (const m of msgs) {
      if (m.role === 'thinking') thinking += 1;
      if (m.role === 'tool_result' && m.tool_success === false) failed += 1;
      if (isFileTool(m.tool_name ?? '')) files += 1;
    }
    return { failed, files, thinking };
  }, [msgs]);

  // 数据变化后若当前筛选已无内容，自动回到“全部”，避免停在空白列表。
  useEffect(() => {
    setFilter((current) => {
      if (current === 'failed' && filterCounts.failed === 0) return 'all';
      if (current === 'files' && filterCounts.files === 0) return 'all';
      if (current === 'thinking' && filterCounts.thinking === 0) return 'all';
      return current;
    });
  }, [filterCounts]);

  const visibleMsgs = useMemo(() => {
    if (filter === 'thinking') return msgs.filter((m) => m.role === 'thinking');
    if (filter === 'failed') return msgs.filter((m) => m.role === 'tool_result' && m.tool_success === false);
    if (filter === 'files') return msgs.filter((m) => isFileTool(m.tool_name ?? ''));
    return msgs;
  }, [msgs, filter]);

  const processItems = useMemo<ActivityProcessItem[]>(() => {
    // 连续空结果先合并，避免一长串「未找到匹配」占满阅读区。
    const merged: { msg: CodingMessage; noResultCount?: number }[] = [];
    for (const msg of visibleMsgs) {
      if (isEmptySearchResult(msg)) {
        const last = merged[merged.length - 1];
        if (last && last.noResultCount !== undefined) {
          last.noResultCount += 1;
          continue;
        }
        merged.push({ msg, noResultCount: 1 });
        continue;
      }
      merged.push({ msg });
    }
    const displayMsgs = merged.map((entry) => entry.msg);
    const toolRows = displayMsgs.filter((m) => m.tool_name).length;
    // 少量工具行不插入阶段标题，避免标题比内容还多。
    const headers = toolRows >= 4
      ? buildActivityPhases(displayMsgs, merged.map((entry) => entry.noResultCount ?? 1))
      : new Map<number, ActivityPhaseInfo>();
    const items: ActivityProcessItem[] = [];
    merged.forEach((entry, index) => {
      const info = headers.get(index);
      if (info) items.push({ kind: 'phase', key: `phase-${index}-${info.phase}`, info });
      items.push({ kind: 'msg', key: `msg-${index}`, msg: entry.msg, index, noResultCount: entry.noResultCount });
    });
    return items;
  }, [visibleMsgs]);

  const renderProcessMessage = (msg: CodingMessage, i: number): React.ReactNode => {
    if (msg.role === 'thinking') return <ThinkingNote content={msg.content} />;
    if (msg.role === 'commentary' || msg.role === 'notice') {
      return <div className="codex-msg-assistant" role={msg.role === 'notice' ? 'status' : undefined}>
        <MarkdownText text={msg.content} keyPrefix={`process-${i}`} />
      </div>;
    }
    // 聚合落库的"工具调用意图"桩消息：参数与结果已由 tool_result 承载，跳过
    if (msg.role === 'tool_use' && !msg.tool_name) return null;
    const wfRun =
      msg.role === 'tool_result' &&
      msg.tool_name === 'run_workflow' &&
      tryParseWorkflowRun(msg.content);
    if (wfRun) return <WorkflowVizCard run={wfRun} />;
    const lsp =
      msg.role === 'tool_result' && msg.tool_name === 'lsp_query'
        ? parseLspResult(msg.content)
        : null;
    if (lsp) return <LspVizCard parsed={lsp} cwd={cwd} />;
    return (
      <ToolCallRow
        name={msg.tool_name ?? ''}
        argumentsJson={
          msg.tool_arguments
            ? typeof msg.tool_arguments === 'string'
              ? msg.tool_arguments
              : JSON.stringify(msg.tool_arguments)
            : ''
        }
        result={msg.role === 'tool_result' ? msg.content : undefined}
        success={msg.tool_success ?? null}
        running={msg.role === 'tool_use' && sessionRunning && !settled}
        stopped={msg.role === 'tool_use' && settled}
        durationMs={msg.tool_duration_ms ?? null}
        cwd={cwd}
      />
    );
  };

  // 长过程虚拟化：只在展开且条目超过阈值时启用，短组保持普通文档流。
  const virtualEnabled = expanded && processItems.length > 50;
  const virtualizer = useVirtualizer({
    count: virtualEnabled ? processItems.length : 0,
    getScrollElement: () => listRef.current,
    estimateSize: () => 34,
    overscan: 8,
    getItemKey: (index) => processItems[index]?.key ?? index,
  });

  const renderItem = (item: ActivityProcessItem): React.ReactNode => {
    if (item.kind === 'phase') return <ActivityPhaseRow info={item.info} />;
    if (item.noResultCount !== undefined && item.noResultCount > 1) {
      return <NoResultRow count={item.noResultCount} />;
    }
    return renderProcessMessage(item.msg, item.index);
  };

  // 方向键在工具行之间移动，Esc 收起整组并把焦点还给摘要行。
  const onListKeyDown = useCallback((event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      setExpanded(false);
      headerRef.current?.focus();
      return;
    }
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp' && event.key !== 'Home' && event.key !== 'End') return;
    const rows = [...event.currentTarget.querySelectorAll<HTMLElement>('.codex-tool-header')];
    if (rows.length === 0) return;
    const current = event.target instanceof HTMLElement
      ? event.target.closest<HTMLElement>('.codex-tool-header')
      : null;
    if (current === null) return;
    const index = rows.indexOf(current);
    if (index < 0) return;
    const next = event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? rows.length - 1
        : event.key === 'ArrowDown'
          ? Math.min(rows.length - 1, index + 1)
          : Math.max(0, index - 1);
    if (next !== index) {
      event.preventDefault();
      rows[next]?.focus();
    }
  }, []);

  // 切换筛选后回到列表顶部，避免停在上一组结果的中段。
  useEffect(() => {
    if (listRef.current) listRef.current.scrollTop = 0;
  }, [filter]);

  const metaParts: string[] = [];
  if (stats.pending > 0) metaParts.push(t(settled ? 'workbench.toolsUnreturned' : 'mind_inspector.code_tool_group_pending', { n: stats.pending }));
  if (stats.ms > 0) metaParts.push(formatDuration(stats.ms));

  return (
    <div className={`codex-tool-activity${expanded ? ' expanded' : ''}`}>
      <button ref={headerRef} type="button" className="codex-tool-activity-header" aria-expanded={expanded} onClick={() => { setExpanded((v) => !v); }}>
        <List size={13} style={{ color: 'var(--codex-ink-faint)', flexShrink: 0 }} />
        <span className="codex-tool-activity-label codex-activity-summary">
          {facts.length === 0 ? (
            <span className="codex-activity-fact">{t('workbench.workProcess')}</span>
          ) : facts.map((label, index) => (
            <React.Fragment key={`${index}-${label}`}>
              {index > 0 && <span className="codex-activity-sep" aria-hidden>·</span>}
              <span className="codex-activity-fact">{label}</span>
            </React.Fragment>
          ))}
        </span>
        {metaParts.length > 0 && (
          <span className="codex-tool-activity-meta">{metaParts.join(' · ')}</span>
        )}
        {summary.total === 0 ? null : settled ? (
          <span className="codex-tool-activity-status codex-tool-activity-status-ok">
            {stats.pending > 0 ? t('workbench.stopped') : t('workbench.toolsReturned')}
          </span>
        ) : (
          <span className="codex-tool-activity-status codex-tool-activity-status-run">
            <Loader2 size={12} className="codex-spin" />
            {t('mind_inspector.code_tool_group_running', { defaultValue: '进行中…' })}
          </span>
        )}
        <span
          className="codex-tool-activity-chevron"
          style={{ color: 'var(--codex-ink-soft)', display: 'inline-flex', flexShrink: 0 }}
        >
          <ChevronDown size={14} />
        </span>
      </button>
      {!expanded && !settled && stats.pending > 0 && (
        <div className="codex-tool-activity-current">
          {t('workbench.currentTool', { tool: toolLabel(msgs.find((m) => m.role === 'tool_use')?.tool_name || msgs[msgs.length - 1]?.tool_name || '', t) })}
        </div>
      )}
      <div className={`codex-tool-activity-reveal${expanded ? ' open' : ''}`} {...(!expanded ? { inert: '' } : {})}>
        <div className="codex-tool-activity-body">
          {msgs.length >= 4 && (filterCounts.failed > 0 || filterCounts.files > 0 || filterCounts.thinking > 0) && (
            <div className="codex-activity-filters" role="group" aria-label={t('workbench.filterAll')}>
              <button
                type="button"
                className={`codex-activity-filter${filter === 'all' ? ' active' : ''}`}
                aria-pressed={filter === 'all'}
                onClick={() => setFilter('all')}
              >
                {t('workbench.filterAll')}
              </button>
              {filterCounts.failed > 0 && (
                <button
                  type="button"
                  className={`codex-activity-filter${filter === 'failed' ? ' active' : ''}`}
                  aria-pressed={filter === 'failed'}
                  onClick={() => setFilter(filter === 'failed' ? 'all' : 'failed')}
                >
                  {t('workbench.filterFailed', { n: filterCounts.failed })}
                </button>
              )}
              {filterCounts.files > 0 && (
                <button
                  type="button"
                  className={`codex-activity-filter${filter === 'files' ? ' active' : ''}`}
                  aria-pressed={filter === 'files'}
                  onClick={() => setFilter(filter === 'files' ? 'all' : 'files')}
                >
                  {t('workbench.filterFiles', { n: filterCounts.files })}
                </button>
              )}
              {filterCounts.thinking > 0 && (
                <button
                  type="button"
                  className={`codex-activity-filter${filter === 'thinking' ? ' active' : ''}`}
                  aria-pressed={filter === 'thinking'}
                  onClick={() => setFilter(filter === 'thinking' ? 'all' : 'thinking')}
                >
                  {t('workbench.filterThinking', { n: filterCounts.thinking })}
                </button>
              )}
            </div>
          )}
          {visibleMsgs.length === 0 ? (
            <div className="codex-activity-filter-empty">{t('workbench.filterEmpty')}</div>
          ) : (
            <div
              ref={listRef}
              className={`codex-activity-list${virtualEnabled ? ' virtual' : ''}`}
              role="group"
              aria-label={t('workbench.workProcess')}
              onKeyDown={onListKeyDown}
            >
              {virtualEnabled ? (
                <div style={{ height: virtualizer.getTotalSize(), position: 'relative' }}>
                  {virtualizer.getVirtualItems().map((virtualRow) => {
                    const item = processItems[virtualRow.index];
                    if (item === undefined) return null;
                    return (
                      <div
                        key={item.key}
                        data-index={virtualRow.index}
                        ref={virtualizer.measureElement}
                        className="codex-activity-vrow"
                        style={{
                          position: 'absolute',
                          top: 0,
                          left: 0,
                          width: '100%',
                          transform: `translateY(${virtualRow.start}px)`,
                        }}
                      >
                        {renderItem(item)}
                      </div>
                    );
                  })}
                </div>
              ) : processItems.map((item) => (
                <React.Fragment key={item.key}>{renderItem(item)}</React.Fragment>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
};

// ============ 工作流可视化（run_workflow 结果卡片） ============

interface WorkflowStepViz {
  index: number;
  tool: string;
  success: boolean;
  parallel?: boolean;
  summary: string;
}

interface WorkflowRunViz {
  name: string;
  total: number;
  succeeded: number;
  failed: number;
  steps: WorkflowStepViz[];
}

/** 尝试把 run_workflow 的工具结果字符串解析为结构化运行数据；不是工作流结果时返回 null。 */
function tryParseWorkflowRun(raw: string | undefined): WorkflowRunViz | null {
  if (!raw) return null;
  try {
    const v = JSON.parse(raw);
    if (
      v && typeof v === 'object' &&
      typeof v.name === 'string' &&
      typeof v.total === 'number' &&
      Array.isArray(v.steps)
    ) {
      return v as WorkflowRunViz;
    }
    return null;
  } catch {
    return null;
  }
}

/** 工作流运行可视化卡片：名称/成败计数/进度条 + 步骤按「顺序 / 并行组」分组展示。 */
const WorkflowVizCard: React.FC<{ run: WorkflowRunViz }> = ({ run }) => {
  const { t } = useTranslation();
  const [open, setOpen] = useState(true);
  const pct = run.total > 0 ? Math.round((run.succeeded / run.total) * 100) : 0;
  const allOk = run.failed === 0;

  // 连续 parallel 步骤聚为一组，其余为顺序步骤
  const clusters: { parallel: boolean; steps: WorkflowStepViz[] }[] = [];
  for (const s of run.steps.slice().sort((a, b) => a.index - b.index)) {
    const last = clusters[clusters.length - 1];
    const isPar = !!s.parallel;
    if (last && last.parallel === isPar) {
      last.steps.push(s);
    } else {
      clusters.push({ parallel: isPar, steps: [s] });
    }
  }

  return (
    <div className="codex-wf-card">
      <button type="button" className="codex-wf-header" onClick={() => setOpen((v) => !v)}>
        <span className="codex-wf-seed" style={{ color: allOk ? 'var(--codex-success)' : 'var(--codex-danger)' }}>
          <GitFork size={14} />
        </span>
        <span className="codex-wf-name" style={{ fontWeight: 600, color: 'var(--codex-ink)' }}>
          {t('mind_inspector.code_workflow', { name: run.name || t('mind_inspector.code_workflow_unnamed') })}
        </span>
        <span className="codex-wf-count">
          {t('mind_inspector.code_workflow_success', { succeeded: run.succeeded, total: run.total })}
        </span>
        <span className="codex-wf-chips">
          {allOk ? (
            <span className="codex-wf-chip ok">{t('mind_inspector.code_workflow_all_ok')}</span>
          ) : (
            <span className="codex-wf-chip fail">{t('mind_inspector.code_workflow_failed_steps', { n: run.failed })}</span>
          )}
        </span>
        <span style={{ color: 'var(--codex-ink-soft)', display: 'inline-flex', flexShrink: 0 }}>
          {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        </span>
      </button>
      <div className="codex-wf-progress">
        <div className="codex-wf-progress-bar" style={{ width: `${pct}%`, background: allOk ? 'var(--codex-success)' : 'var(--codex-danger-soft)' }} />
      </div>
      {open && (
        <div className="codex-wf-body">
          {clusters.map((c, ci) => (
            <div key={ci} className="codex-wf-cluster">
              {c.parallel && <div className="codex-wf-cluster-tag">{t('mind_inspector.code_workflow_parallel', { n: c.steps.length })}</div>}
              {c.steps.map((s) => (
                <div key={s.index} className="codex-wf-step" title={s.summary}>
                  <span className="codex-wf-step-idx">{s.index + 1}</span>
                  <span className="codex-wf-step-tool">{s.tool}</span>
                  <span className="codex-wf-step-status" style={{ color: s.success ? 'var(--codex-success)' : 'var(--codex-danger)' }}>
                    {s.success ? '✓' : '✕'}
                  </span>
                  <span className="codex-wf-step-summary">{s.summary}</span>
                </div>
              ))}
            </div>
          ))}
        </div>
      )}
    </div>
  );
};

// ============ LSP 语义导航（lsp_query 结果卡片） ============

interface LspLocation {
  path: string;
  line: number;
  column: number;
}

interface LspParsed {
  kind: string;
  locations: LspLocation[];
  hover: string | null;
}

/** 从 LSP hover 结果中提取可读文本（兼容字符串 / 数组 / {value} / markdown）。 */
function extractHoverText(result: unknown): string {
  const contents = (result as { contents?: unknown })?.contents ?? result;
  const flatten = (c: unknown): string =>
    typeof c === 'string' ? c : c && typeof c === 'object' && 'value' in (c as object)
      ? String((c as { value: unknown }).value)
      : '';
  if (typeof contents === 'string') return contents;
  if (Array.isArray(contents)) return contents.map(flatten).filter(Boolean).join('\n\n');
  if (contents && typeof contents === 'object') {
    const vals = (contents as { value?: unknown }).value;
    if (typeof vals === 'string') return vals;
    if (Array.isArray(vals)) return vals.map(flatten).filter(Boolean).join('\n\n');
  }
  return flatten(contents) || JSON.stringify(result).slice(0, 2000);
}

/** 把 lsp_query 工具结果解析为结构化导航数据；不是 LSP 结果时返回 null。 */
function parseLspResult(raw: string | undefined): LspParsed | null {
  if (!raw) return null;
  try {
    const v = JSON.parse(raw);
    if (!v || typeof v !== 'object' || typeof v.kind !== 'string') return null;
    const kind: string = v.kind;
    const result = (v as { result?: unknown }).result;
    if (kind === 'hover') {
      return { kind, locations: [], hover: extractHoverText(result) || null };
    }
    if (!Array.isArray(result)) {
      return { kind, locations: [], hover: null };
    }
    const locations: LspLocation[] = [];
    for (const loc of result as { uri?: string; range?: { start?: { line?: number; character?: number } } }[]) {
      const uri = loc?.uri;
      if (!uri) continue;
      const start = loc?.range?.start ?? {};
      // file:///C:/path → C:\path（本工程为 Windows 目标）
      const path = uri.replace(/^file:\/\//, '').replace(/\//g, '\\');
      locations.push({
        path,
        line: (start.line ?? 0) + 1,
        column: (start.character ?? 0) + 1,
      });
    }
    return { kind, locations, hover: null };
  } catch {
    return null;
  }
}

const LSP_KIND_LABEL: Record<string, string> = {
  go_to_definition: 'mind_inspector.code_lsp_go_to_definition',
  find_references: 'mind_inspector.code_lsp_find_references',
  go_to_implementation: 'mind_inspector.code_lsp_go_to_implementation',
  hover: 'mind_inspector.code_lsp_hover',
};

/** LSP 语义查询结果卡片：locations 按文件分组为可点击的 `path:line:column` 导航行；hover 渲染文本。 */
const LspVizCard: React.FC<{ parsed: LspParsed; cwd: string }> = ({ parsed, cwd }) => {
  const { t } = useTranslation();
  const [open, setOpen] = useState(true);
  const labelKey = LSP_KIND_LABEL[parsed.kind];
  const label = labelKey ? t(labelKey, { defaultValue: parsed.kind }) : parsed.kind;

  // 按文件分组（相对工作目录展示）
  const groups = new Map<string, LspLocation[]>();
  for (const loc of parsed.locations) groups.set(loc.path, [...(groups.get(loc.path) ?? []), loc]);

  const relative = (p: string): string => {
    if (cwd && p.toLowerCase().startsWith(cwd.toLowerCase())) {
      return p.slice(cwd.length).replace(/^[\\/]/, '') || p;
    }
    if (p.startsWith('\\')) return p.slice(1);
    return p;
  };

  const openFile = (p: string) => {
    void import('@tauri-apps/plugin-shell').then((m) => m.open(p));
  };

  return (
    <div className="codex-lsp-card">
      <button type="button" className="codex-lsp-header" onClick={() => setOpen((v) => !v)}>
        <span className="codex-lsp-seed">
          <Search size={13} />
        </span>
        <span style={{ fontWeight: 600, color: 'var(--codex-ink)' }}>LSP · {label}</span>
        <span className="codex-lsp-count">
          {parsed.hover != null ? t('mind_inspector.code_lsp_hover') : t('mind_inspector.code_lsp_locations', { n: parsed.locations.length })}
        </span>
        <span style={{ color: 'var(--codex-ink-soft)', display: 'inline-flex', flexShrink: 0 }}>
          {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        </span>
      </button>
      {open && (
        <div className="codex-lsp-body">
          {parsed.hover != null ? (
            <div className="codex-lsp-hover">{parsed.hover || t('mind_inspector.code_lsp_hover_empty')}</div>
          ) : groups.size === 0 ? (
            <div className="codex-lsp-empty">{t('mind_inspector.code_lsp_no_match')}</div>
          ) : (
            [...groups.entries()].map(([path, locs]) => (
              <div key={path} className="codex-lsp-group">
                <div className="codex-lsp-file" title={path}>
                  {relative(path) || path}
                </div>
                {locs.map((l, i) => (
                  <button
                    key={`${l.line}-${l.column}-${i}`}
                    type="button"
                    className="codex-lsp-loc"
                    title={t('mind_inspector.code_lsp_open_title', { path: `${l.path}:${l.line}:${l.column}` })}
                    onClick={() => openFile(l.path)}
                  >
                    <span className="codex-lsp-loc-pos">
                      :{l.line}:{l.column}
                    </span>
                    <span className="codex-lsp-loc-hint">{t('mind_inspector.code_lsp_open')}</span>
                  </button>
                ))}
              </div>
            ))
          )}
        </div>
      )}
    </div>
  );
};

// ============ 工具轮次预算耗尽提示 ============

interface TurnProgress {
  rounds: number;
  failed: number;
  /** 只统计工具名与次数：展示名在渲染时由 i18n 决定，数据层不掺文案 */
  tools: { name: string; count: number }[];
  files: string[];
}

/** 从当前会话消息统计本轮（最后一次用户消息之后）的工具调用进展 */
function computeTurnProgress(messages: CodingMessage[]): TurnProgress {
  const lastUserIdx = [...messages].reverse().findIndex((m) => m.role === 'user');
  const start = lastUserIdx < 0 ? 0 : messages.length - 1 - lastUserIdx;
  const toolCounts = new Map<string, number>();
  const files = new Set<string>();
  let rounds = 0;
  let failed = 0;
  for (let i = start; i < messages.length; i++) {
    const m = messages[i];
    if (m.role !== 'tool_result') continue;
    rounds += 1;
    const name = m.tool_name ?? '?';
    toolCounts.set(name, (toolCounts.get(name) ?? 0) + 1);
    if (m.tool_success === false) failed += 1;
    if (isFileTool(name)) {
      const raw = typeof m.tool_arguments === 'string' ? m.tool_arguments : JSON.stringify(m.tool_arguments ?? {});
      const p = filePathFromArgs(raw);
      if (p) files.add(p);
    }
  }
  const tools = [...toolCounts.entries()]
    .sort((a, b) => b[1] - a[1])
    .map(([name, count]) => ({ name, count }));
  return { rounds, failed, tools, files: [...files].slice(0, 5) };
}

/** 预算耗尽后的去向选择条：展示进展 + 继续 / 补充说明后继续 / 停止 */
const BudgetStopBanner: React.FC<{
  progress: TurnProgress;
  hint: boolean;
  onContinue: () => void;
  onRefine: () => void;
  onStop: () => void;
}> = ({ progress, hint, onContinue, onRefine, onStop }) => {
  const { t } = useTranslation();
  return (
  <div className="codex-budget-banner">
    <div className="codex-budget-head">
      <span className="codex-budget-title">{t('mind_inspector.code_budget_title')}</span>
      <span className="codex-budget-sub">
        {t('mind_inspector.code_budget_rounds', { n: progress.rounds })}
        {progress.failed > 0 ? t('mind_inspector.code_budget_failed', { n: progress.failed }) : ''}
      </span>
    </div>
    {(progress.tools.length > 0 || progress.files.length > 0) && (
      <div className="codex-budget-body">
        {progress.tools.length > 0 && (
          <div className="codex-budget-chips">
            {progress.tools.map((tl) => (
              <span key={tl.name} className="codex-budget-chip" title={tl.name}>
                {toolLabel(tl.name, t)} ×{tl.count}
              </span>
            ))}
          </div>
        )}
        {progress.files.length > 0 && (
          <div className="codex-budget-files">
            {progress.files.map((f) => (
              <span key={f} className="codex-budget-file">{f}</span>
            ))}
          </div>
        )}
      </div>
    )}
    {hint && <div className="codex-budget-hint">{t('mind_inspector.code_budget_hint')}</div>}
    <div className="codex-budget-actions">
      <button type="button" onClick={onContinue} className="codex-budget-btn primary">{t('mind_inspector.code_budget_continue')}</button>
      <button type="button" onClick={onRefine} className="codex-budget-btn">{t('mind_inspector.code_budget_refine')}</button>
      <button type="button" onClick={onStop} className="codex-budget-btn ghost">{t('mind_inspector.code_budget_stop')}</button>
    </div>
  </div>
  );
};

type GoalStatus = 'active' | 'paused' | 'blocked' | 'complete';
type CommandState = Pick<CodingSession, 'goal' | 'goal_status' | 'plan' | 'plan_mode' | 'plan_draft_index'>;

const GoalPlanBar: React.FC<{
  goal?: string | null;
  goalStatus?: GoalStatus | null;
  plan?: string | null;
  planMode: boolean;
  canApprove: boolean;
  running: boolean;
  onRun: (text: string) => void;
}> = ({ goal, goalStatus, plan, planMode, canApprove, running, onRun }) => {
  const { t, i18n } = useTranslation();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState('');
  const label = (key: Parameters<typeof slashLabel>[0]) => slashLabel(key, i18n.language);
  const valid = draft.trim().length > 0 && Array.from(draft.trim()).length <= 4000;
  const save = () => {
    if (!valid || running) return;
    onRun(`/goal edit ${draft.trim()}`);
    setEditing(false);
  };
  if (!goal && !planMode && !plan) return null;
  return (
    <div className="codex-goalplan-bar">
      {goal && (
        <div className="codex-goalplan-row">
          <span className="codex-goalplan-seed"><Goal size={14} /></span>
          {editing ? (
            <>
              <input autoFocus className="codex-goalplan-input" value={draft}
                aria-label={t('mind_inspector.code_goal_placeholder')}
                placeholder={t('mind_inspector.code_goal_placeholder')}
                onChange={event => setDraft(event.target.value)}
                onKeyDown={event => {
                  if (event.nativeEvent.isComposing) return;
                  if (event.key === 'Enter') { event.preventDefault(); save(); }
                  if (event.key === 'Escape') setEditing(false);
                }} />
              <button type="button" className="codex-goalplan-btn" disabled={!valid || running}
                title={valid ? undefined : label('goalTooLong')} onClick={save}>{t('mind_inspector.code_goal_save')}</button>
            </>
          ) : (
            <>
              {goalStatus && <span className="codex-goalplan-tag" data-state={goalStatus}>
                {label(goalStatus === 'complete' ? 'completeGoal' : goalStatus)}
              </span>}
              <span className="codex-goalplan-text" title={goal}>{goal}</span>
              {running && goalStatus === 'active' && (
                <button type="button" className="codex-goalplan-btn" onClick={() => onRun('/goal pause')}>{label('pauseGoal')}</button>
              )}
              {!running && (goalStatus === 'paused' || goalStatus === 'blocked') && !planMode && (
                <button type="button" className="codex-goalplan-btn primary" onClick={() => onRun('/goal resume')}>{label('resumeGoal')}</button>
              )}
              <button type="button" className="codex-goalplan-btn" disabled={running}
                onClick={() => { setDraft(goal); setEditing(true); }}>{t('mind_inspector.code_goal_edit')}</button>
              <button type="button" className="codex-goalplan-btn ghost" disabled={running}
                onClick={() => onRun('/goal clear')}>{t('mind_inspector.code_goal_clear')}</button>
            </>
          )}
        </div>
      )}
      {(planMode || plan) && (
        <div className="codex-goalplan-row">
          <span className="codex-goalplan-seed"><ClipboardList size={14} /></span>
          <span className="codex-goalplan-tag">
            {!planMode ? label('planApproved') : canApprove ? label('planPending') : t('mind_inspector.code_plan_mode')}
          </span>
          {plan && !planMode ? (
            <span className="codex-goalplan-text" title={plan}>{plan}</span>
          ) : (
            <span className="codex-goalplan-muted">{planMode && !canApprove && !running ? t('mind_inspector.code_plan_muted') : ''}</span>
          )}
          {planMode && canApprove && (
            <button type="button" disabled={running} className="codex-goalplan-btn primary" onClick={() => onRun('/plan approve')}>{t('mind_inspector.code_plan_approve')}</button>
          )}
          <button type="button" disabled={running} className="codex-goalplan-btn ghost" onClick={() => onRun('/plan off')}>
            {planMode ? t('mind_inspector.code_plan_exit') : label('clearPlan')}
          </button>
        </div>
      )}
    </div>
  );
};

const MessageBubble: React.FC<{
  msg: CodingMessage;
  onOpenImage?: (src: string, alt: string) => void;
  onRetry?: () => void;
  retryDisabled?: boolean;
}> = ({ msg, onOpenImage, onRetry, retryDisabled }) => {
  const { t } = useTranslation();
  const [errorDetailsOpen, setErrorDetailsOpen] = useState(false);
  const errorDetailsId = React.useId();
  if (msg.role === 'thinking') {
    return <ThinkingNote content={msg.content} />;
  }
  if (msg.role === 'commentary') {
    return (
      <div className="codex-msg-assistant codex-msg-process">
        <MarkdownText text={msg.content} />
      </div>
    );
  }
  if (msg.role === 'user') {
    const imgs = msg.images ?? [];
    const refs = msg.file_refs ?? [];
    return (
      <div className="codex-msg-user">
        {refs.length > 0 && (
          <div className="codex-msg-refs">
            {refs.map((r, i) => (
              <span key={i} className="codex-msg-ref" title={r.error ? r.error : r.path}>
                <FileText size={11} />
                {r.error ? (
                  <span className="codex-msg-ref-error">{t('mind_inspector.code_ref_error', { path: r.path, error: r.error })}</span>
                ) : (
                  r.path
                )}
              </span>
            ))}
          </div>
        )}
        {imgs.length > 0 && (
          <div className="codex-msg-images">
            {imgs.map((img, i) => (
              <button
                key={i}
                type="button"
                title={img.name || t('mind_inspector.code_attach_image')}
                onClick={() => onOpenImage?.(`data:${img.media_type};base64,${img.data}`, img.name || t('mind_inspector.code_attach_image'))}
                className="codex-msg-img-btn"
              >
                <img src={`data:${img.media_type};base64,${img.data}`} alt={img.name || t('mind_inspector.code_attach_image')} />
              </button>
            ))}
          </div>
        )}
        <div className="codex-msg-user-bubble">{msg.content}</div>
      </div>
    );
  }
  if (msg.role === 'assistant') {
    // 智能体图片消息（send_image 工具）：渲染图片缩略图 + 可选说明文本
    // 可视化组件消息（show_widget 工具）：渲染受控 SVG 卡片 + 可选说明文本
    const imgs = msg.images ?? [];
    const widgets = msg.widgets ?? [];
    if (imgs.length > 0 || widgets.length > 0) {
      return (
        <div className="codex-msg-assistant-with-images">
          {widgets.length > 0 && (
            <div className="codex-widgets">
              {widgets.map((w, i) => (
                <WidgetCard key={i} widget={w} />
              ))}
            </div>
          )}
          {imgs.length > 0 && (
            <div className="codex-msg-images codex-msg-images-assistant">
              {imgs.map((img, i) => (
                <button
                  key={i}
                  type="button"
                  title={img.name || t('mind_inspector.code_attach_image')}
                  onClick={() => onOpenImage?.(`data:${img.media_type};base64,${img.data}`, img.name || t('mind_inspector.code_attach_image'))}
                  className="codex-msg-img-btn"
                >
                  <img src={`data:${img.media_type};base64,${img.data}`} alt={img.name || t('mind_inspector.code_attach_image')} />
                </button>
              ))}
            </div>
          )}
          {msg.content && <div className="codex-msg-assistant"><MarkdownText text={msg.content} /></div>}
        </div>
      );
    }
    return <div className="codex-msg-assistant"><MarkdownText text={msg.content} /></div>;
  }
  if (msg.role === 'error') {
    return (
      <div className="codex-msg-error">
        <div className="codex-msg-error-main">
          <XCircle size={14} style={{ marginTop: 2, color: 'var(--codex-danger)', flexShrink: 0 }} />
          <span className="codex-msg-error-text">
            <strong style={{ marginRight: 6 }}>{t('mind_inspector.code_error_label')}</strong>
            {msg.content}
          </span>
          <div className="codex-msg-error-actions">
            <button type="button" className="codex-msg-error-link" aria-expanded={errorDetailsOpen} aria-controls={errorDetailsId} onClick={() => setErrorDetailsOpen(open => !open)}>{t('workbench.errorInfo')}</button>
            <button type="button" className="codex-msg-error-link" disabled={retryDisabled || !onRetry} onClick={onRetry}>{t('workbench.retry')}</button>
          </div>
        </div>
        {errorDetailsOpen && (
          <div id={errorDetailsId} className="codex-msg-error-details">
            <time dateTime={new Date(msg.timestamp).toISOString()}>{new Date(msg.timestamp).toLocaleString()}</time>
            <pre>{msg.content}</pre>
          </div>
        )}
      </div>
    );
  }
  if (msg.role === 'notice') {
    return (
      <div className="codex-msg-notice">
        <Info size={14} style={{ marginTop: 2, color: 'var(--codex-ink-faint)', flexShrink: 0 }} />
        <span className="codex-msg-notice-text">{msg.content}</span>
      </div>
    );
  }
  return null;
};

/**
 * 助手回复末尾的「修改文件」清单。
 *
 * 宿主记录写入和编辑工具的成功结果（`session.message_changes`）。
 * 旧会话或缺少连续版本的文件仅有工具累计行数，以约数标出。
 */
const ChangedFilesList: React.FC<{ files: CodingFileChangeView[]; onViewChanges?: () => void }> = ({ files, onViewChanges }) => {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(true);
  const { onOpenFile } = useContext(MarkdownFileContext);
  const totals = files.reduce((sum, file) => ({
    added: sum.added + file.added, removed: sum.removed + file.removed,
  }), { added: 0, removed: 0 });
  const counts = (added: number, removed: number, exact: boolean) => (
    <span className="codex-change-summary-counts" title={exact ? undefined : t('changeReview.missingPatch')}>
      {!exact && '≈'}<span className="codex-changes-add">+{added}</span>
      <span className="codex-changes-rem">−{removed}</span>
    </span>
  );
  return (
    <div className="codex-change-summary">
      <div className="codex-change-summary-head">
        <FileEdit size={20} strokeWidth={1.6} aria-hidden />
        <div className="codex-change-summary-title">
          <strong>{t('workbench.editedFiles', { count: files.length })}</strong>
          {counts(totals.added, totals.removed, files.every(file => !!file.revision))}
        </div>
        <button type="button" className="codex-change-summary-view" onClick={onViewChanges}>{t('workbench.viewChanges')}</button>
      </div>
      {expanded && <div className="codex-change-summary-files">
        {files.map(file => (
          <div className="codex-change-summary-file" key={file.path}>
            <button type="button" className="codex-change-summary-path" title={file.path}
              disabled={!onOpenFile} onClick={() => onOpenFile?.(file.path, file.line)}>{file.path}</button>
            {counts(file.added, file.removed, !!file.revision)}
          </div>
        ))}
      </div>}
      <button type="button" className="codex-change-summary-toggle" aria-expanded={expanded} onClick={() => setExpanded(value => !value)}>{t(expanded ? 'workbench.collapseFiles' : 'workbench.expandFiles')}<ChevronDown size={14} style={{ transform: expanded ? 'rotate(180deg)' : undefined }} /></button>
    </div>
  );
};

/** 消息行：气泡 + 悬浮操作（复制 / 有帮助 / 没帮助 / 派生）。 */
const MessageRow: React.FC<{
  msg: CodingMessage;
  index: number;
  feedback?: string | null;
  changedFiles?: CodingFileChangeView[] | null;
  onViewChanges?: () => void;
  onCopy: (content: string) => void;
  onFork: (index: number) => void;
  onFeedback: (index: number, rating: string) => void;
  onOpenImage?: (src: string, alt: string) => void;
  onRetry?: () => void;
  retryDisabled?: boolean;
}> = ({ msg, index, feedback, changedFiles, onViewChanges, onCopy, onFork, onFeedback, onOpenImage, onRetry, retryDisabled }) => {
  const { t } = useTranslation();
  const isUser = msg.role === 'user';
  const hasActions = isUser || msg.role === 'assistant';
  return (
    <div className="codex-msg-row">
      <MessageBubble msg={msg} onOpenImage={onOpenImage} onRetry={onRetry} retryDisabled={retryDisabled} />
      {msg.role === 'assistant' && changedFiles && changedFiles.length > 0 && (
        <ChangedFilesList files={changedFiles} onViewChanges={onViewChanges} />
      )}
      {hasActions && (
        <div className={`codex-msg-actions${isUser ? ' codex-msg-actions-end' : ''}`}>
          <button
            type="button"
            title={t('mind_inspector.code_copy_message')}
            className="codex-msg-act"
            onClick={() => onCopy(msg.content)}
          >
            <Copy size={12} />
          </button>
          {!isUser && (
            <>
              <button
                type="button"
                title={t('mind_inspector.code_helpful')}
                className={`codex-msg-act ${feedback === 'up' ? 'active' : ''}`}
                onClick={() => onFeedback(index, feedback === 'up' ? '' : 'up')}
              >
                <ThumbsUp size={12} />
              </button>
              <button
                type="button"
                title={t('mind_inspector.code_not_helpful')}
                className={`codex-msg-act ${feedback === 'down' ? 'active' : ''}`}
                onClick={() => onFeedback(index, feedback === 'down' ? '' : 'down')}
              >
                <ThumbsDown size={12} />
              </button>
            </>
          )}
          <button type="button" title={t('mind_inspector.code_fork')} className="codex-msg-act" onClick={() => onFork(index)}>
            <GitFork size={12} />
          </button>
        </div>
      )}
    </div>
  );
};

// ============ 下拉组件 ============

const PermissionDropdown: React.FC<{
  value: string;
  onChange: (permission: string) => void;
}> = ({ value, onChange }) => {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement | null>(null);
  const currentPerm = PERMISSIONS.find((p) => p.key === value) || PERMISSIONS[1];
  const permKey = (key: string): string => {
    const map: Record<string, string> = { read_only: 'code_perm_read_only', workspace_write: 'code_perm_workspace', full_access: 'code_perm_full' };
    return map[key] ?? `code_perm_${key}`;
  };

  useEffect(() => {
    const onDocDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener('mousedown', onDocDown);
    return () => window.removeEventListener('mousedown', onDocDown);
  }, []);

  return (
    <div ref={ref} className="codex-dropdown codex-permission-dropdown">
      <button type="button" onClick={() => setOpen((o) => !o)} className="codex-dropdown-trigger" title={t(`mind_inspector.${permKey(currentPerm.key)}`, { defaultValue: currentPerm.label })} aria-label={t(`mind_inspector.${permKey(currentPerm.key)}`, { defaultValue: currentPerm.label })} aria-expanded={open}>
        <span style={{ display: 'inline-flex', flexShrink: 0 }}>{currentPerm.icon}</span>
        <span className="codex-permission-label" style={{ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{t(`mind_inspector.${permKey(currentPerm.key)}`, { defaultValue: currentPerm.label })}</span>
        <ChevronDown size={11} style={{ color: 'var(--codex-ink-faint)', flexShrink: 0 }} />
      </button>
      {open && (
        <div className="codex-dropdown-menu">
          {PERMISSIONS.map((perm) => (
            <button
              key={perm.key}
              type="button"
              onClick={() => { onChange(perm.key); setOpen(false); }}
              className={`codex-dropdown-item ${perm.key === value ? 'selected' : ''}`}
            >
              <span style={{ display: 'inline-flex', color: 'var(--codex-ink-faint)' }}>{perm.icon}</span>
              <span style={{ flex: 1 }}>{t(`mind_inspector.${permKey(perm.key)}`, { defaultValue: perm.label })}</span>
            </button>
          ))}

        </div>
      )}
    </div>
  );
};

function modelLevel(level: string, levels: readonly string[]) {
  return levels.includes(level) ? level : levels.length === 1 ? levels[0] : 'auto';
}

const ModelDropdown: React.FC<{
  model: string;
  reasoningLevel: string;
  onModelChange: (model: WorkModelChoice) => Promise<boolean>;
  locked: boolean;
  onReasoningChange: (level: string) => void;
  /** 无工作模型却尝试发送时，由父级置位以高亮 + 自动展开下拉框。 */
  highlight?: boolean;
  /** 打开设置窗口 LLM 页（空状态按钮回调）。 */
  onOpenSettings?: () => void;
  triggerRef?: React.Ref<HTMLButtonElement>;
}> = ({ model, reasoningLevel, onModelChange, onReasoningChange, locked, highlight, onOpenSettings, triggerRef }) => {
  const { t } = useTranslation();
  const [view, setView] = useState<'reasoning' | 'models' | null>(null);
  const ref = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const [placement, setPlacement] = useState<React.CSSProperties>();
  const pickerOpen = view !== null;
  const modelLink = useRef<HTMLButtonElement>(null);
  const optionsRef = useRef<HTMLDivElement>(null);
  const emptyActionRef = useRef<HTMLButtonElement>(null);
  const [models, setModels] = useState<WorkModelChoice[]>([]);

  useEffect(() => {
    if (!view) return;
    const closeOutside = (event: Event) => {
      if (event.target instanceof Node && !ref.current?.contains(event.target) && !panel.current?.contains(event.target)) setView(null);
    };
    window.addEventListener('pointerdown', closeOutside);
    window.addEventListener('focusin', closeOutside);
    return () => {
      window.removeEventListener('pointerdown', closeOutside);
      window.removeEventListener('focusin', closeOutside);
    };
  }, [view]);

  useLayoutEffect(() => {
    const anchor = ref.current;
    const composer = anchor?.closest('.codex-composer');
    if (!pickerOpen || !anchor || !composer) return;
    const place = () => {
      const trigger = anchor.getBoundingClientRect();
      const frame = composer.getBoundingClientRect();
      const left = Math.max(8, frame.left);
      const right = Math.min(window.innerWidth - 8, frame.right);
      const width = Math.min(280, Math.max(0, right - left));
      const above = trigger.top - 16;
      const below = window.innerHeight - trigger.bottom - 16;
      const opensUp = above >= Math.min(240, below);
      setPlacement({
        width,
        left: Math.max(left, Math.min(trigger.right - width, right - width)),
        right: 'auto',
        top: opensUp ? 'auto' : trigger.bottom + 8,
        bottom: opensUp ? window.innerHeight - trigger.top + 8 : 'auto',
        maxHeight: Math.min(380, Math.max(0, opensUp ? above : below)),
      });
    };
    place();
    const observer = new ResizeObserver(place);
    observer.observe(anchor);
    observer.observe(composer);
    const onScroll = (event: Event) => {
      if (!(event.target instanceof Node) || !panel.current?.contains(event.target)) place();
    };
    window.addEventListener('resize', place);
    window.addEventListener('scroll', onScroll, true);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', onScroll, true);
    };
  }, [pickerOpen]);

  useLayoutEffect(() => {
    if (view === 'reasoning') {
      modelLink.current?.focus();
    } else if (view === 'models') {
      const selectedButton = optionsRef.current?.querySelector<HTMLButtonElement>('button[aria-pressed="true"]');
      const firstButton = optionsRef.current?.querySelector<HTMLButtonElement>('button');
      (selectedButton ?? firstButton ?? emptyActionRef.current)?.focus();
    }
  }, [view]);

  const catalogLoaded = useRef(false);
  useEffect(() => {
    if (!pickerOpen && catalogLoaded.current) return;
    let active = true;
    const loadModels = async () => {
      try {
        const list = await invoke<WorkModelChoice[]>('coding_list_available_models');
        if (active) {
          catalogLoaded.current = true;
          setModels(list);
        }
      } catch {
        // 拉取失败等同"无可用工作模型"，走空状态引导去设置页
        if (active) setModels([]);
      }
    };
    void loadModels();
    return () => { active = false; };
  }, [pickerOpen]);

  useEffect(() => {
    if (highlight) setView('models');
  }, [highlight]);

  const selectedModel = models.find(item => item.id === model);
  const levels = selectedModel?.reasoning.levels ?? [];
  const defaultLevel = selectedModel?.reasoning.default_level ?? '';
  const selectedIndex = levels.indexOf(reasoningLevel);
  // 单停点模型（思考常开）没有「自动」可选，直接显示该停点。
  const currentLevel = modelLevel(reasoningLevel, levels);
  // 停在「自动」时滑轨指向模型默认档；没有默认档就没有落点。
  const visualIndex = selectedIndex >= 0 ? selectedIndex : levels.indexOf(defaultLevel);
  const isAutoVisual = currentLevel === 'auto';
  const hasSlider = levels.length > 1;
  const sliderValue = visualIndex >= 0 ? visualIndex : 0;
  const progress = hasSlider && visualIndex >= 0 ? visualIndex / (levels.length - 1) : 0;
  const levelLabel = (level: string) => t(`mind_inspector.code_reasoning_${level}`);
  const resetLabel = t('mind_inspector.code_reasoning_reset');
  const settingsLabel = t('mind_inspector.code_open_llm_settings');
  const displayModel = selectedModel?.name ?? model;
  const modelLabel = t('mind_inspector.code_model_label');
  const reasoningLabel = t('mind_inspector.code_reasoning_label');
  const dismiss = () => {
    ref.current?.querySelector<HTMLButtonElement>('.codex-dropdown-trigger')?.focus();
    setView(null);
  };

  const handleEscape = (event: React.KeyboardEvent) => {
      if (event.key !== 'Escape' || !view) return;
      event.preventDefault();
      event.stopPropagation();
      if (view === 'models') setView('reasoning');
      else dismiss();
  };
  const host = pickerOpen ? ref.current?.closest('.workbench-root') : null;

  return (
    <div ref={ref} className="codex-dropdown codex-model-dropdown" onKeyDown={handleEscape}>
      <button ref={triggerRef} type="button"
        onClick={() => setView(view ? null : (!model && models.length === 0 ? 'models' : 'reasoning'))}
        className={`codex-dropdown-trigger${highlight ? ' codex-model-highlight' : ''}${pickerOpen ? ' open' : ''}`}
        title={displayModel ? `${displayModel} · ${levelLabel(currentLevel)}` : modelLabel}
        aria-label={modelLabel} aria-expanded={pickerOpen} aria-haspopup="dialog">
        <span className="codex-model-label">{displayModel || modelLabel}</span>
        {displayModel && <span className="codex-reasoning-label">{levelLabel(currentLevel)}</span>}
      </button>
      {host && createPortal(<div className="codex-model-picker-host" ref={panel}>
        {view === 'reasoning' && (
          <div className="codex-dropdown-menu codex-model-picker codex-model-picker-summary" style={placement} role="dialog" aria-label={reasoningLabel}>
            <div className="codex-model-picker-summary-top">
              {onOpenSettings ? (
                <button type="button" className="codex-model-picker-icon-btn" aria-label={settingsLabel} title={settingsLabel}
                  onClick={() => { dismiss(); onOpenSettings(); }}>
                  <Settings size={16} strokeWidth={1.75} aria-hidden="true" />
                </button>
              ) : (
                <span className="codex-model-picker-spacer" aria-hidden="true" />
              )}
              <div className="codex-model-picker-current">
                <strong className="codex-model-picker-level">{levelLabel(currentLevel)}</strong>
                <button ref={modelLink} type="button" className="codex-model-picker-link" onClick={() => setView('models')}>
                  <span>{displayModel || t('mind_inspector.code_choose_model')}</span>
                  <ChevronRight size={14} strokeWidth={1.8} aria-hidden="true" />
                </button>
              </div>
              <button type="button" className="codex-model-picker-icon-btn codex-model-picker-reset" aria-label={resetLabel} title={resetLabel}
                disabled={locked || currentLevel === 'auto' || levels.length <= 1} onClick={() => onReasoningChange('auto')}>
                <RotateCcw size={16} strokeWidth={1.75} aria-hidden="true" />
              </button>
            </div>
            {hasSlider && (
              <div
                className="codex-model-picker-rail"
                data-automatic={isAutoVisual}
                data-unassigned={visualIndex < 0}
                data-disabled={locked}
                style={{ '--reasoning-progress': String(progress) } as React.CSSProperties}
              >
                <div className="codex-model-picker-track" aria-hidden="true">
                  {visualIndex >= 0 && <div className="codex-model-picker-fill" />}
                  <div className="codex-model-picker-dots">
                    {levels.map((stop, idx) => (
                      <span
                        key={stop}
                        className="codex-model-picker-dot"
                        data-state={visualIndex < 0 ? 'idle' : idx < visualIndex ? 'filled' : idx === visualIndex ? 'active' : 'idle'}
                      />
                    ))}
                  </div>
                </div>
                {visualIndex >= 0 && <div className="codex-model-picker-thumb" aria-hidden="true" />}
                <input
                  type="range"
                  min={0}
                  max={levels.length - 1}
                  step={1}
                  value={sliderValue}
                  disabled={locked}
                  aria-label={reasoningLabel}
                  aria-valuetext={levelLabel(currentLevel)}
                  onPointerDown={event => {
                    if (locked || !isAutoVisual) return;
                    const rect = event.currentTarget.getBoundingClientRect();
                    const thumbR = parseFloat(getComputedStyle(event.currentTarget).getPropertyValue('--thumb-r'));
                    const index = Math.max(0, Math.min(levels.length - 1,
                      Math.round((event.clientX - rect.left - thumbR) / Math.max(1, rect.width - thumbR * 2) * (levels.length - 1))));
                    if (index === sliderValue) {
                      onReasoningChange(levels[index]);
                    }
                  }}
                  onKeyDown={event => {
                    if (locked || !isAutoVisual) return;
                    if (sliderValue === 0 && ['ArrowLeft', 'ArrowDown', 'Home'].includes(event.key)) {
                      event.preventDefault();
                      onReasoningChange(levels[0]);
                    } else if (sliderValue === levels.length - 1 && ['ArrowRight', 'ArrowUp', 'End'].includes(event.key)) {
                      event.preventDefault();
                      onReasoningChange(levels[levels.length - 1]);
                    }
                  }}
                  onChange={event => {
                    const level = levels[event.currentTarget.valueAsNumber];
                    if (level) onReasoningChange(level);
                  }}
                />
              </div>
            )}
          </div>
        )}
        {view === 'models' && (
          <div className="codex-dropdown-menu codex-model-picker codex-model-picker-list" style={placement} role="dialog" aria-label={t('mind_inspector.code_choose_model')}>
            <div className="codex-model-picker-heading">
              <span>{t('mind_inspector.code_choose_model')}</span>
            </div>
            {models.length === 0 ? (
              <div className="codex-dropdown-empty">
                <span className="codex-dropdown-empty-text">{t('mind_inspector.code_no_work_model')}</span>
                {onOpenSettings && (
                  <button ref={emptyActionRef} type="button" className="codex-dropdown-empty-btn" onClick={() => { dismiss(); onOpenSettings(); }}>
                    <Settings size={14} aria-hidden="true" />
                    <span>{t('mind_inspector.code_open_llm_settings')}</span>
                  </button>
                )}
              </div>
            ) : (
              <div
                ref={optionsRef}
                className="codex-model-picker-options"
                onKeyDown={event => {
                  const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('button:not(:disabled)'));
                  const idx = buttons.indexOf(document.activeElement as HTMLButtonElement);
                  if (idx < 0 || buttons.length === 0) return;
                  if (event.key === 'ArrowDown') { event.preventDefault(); buttons[(idx + 1) % buttons.length].focus(); }
                  else if (event.key === 'ArrowUp') { event.preventDefault(); buttons[(idx - 1 + buttons.length) % buttons.length].focus(); }
                  else if (event.key === 'Home') { event.preventDefault(); buttons[0].focus(); }
                  else if (event.key === 'End') { event.preventDefault(); buttons[buttons.length - 1].focus(); }
                }}
              >
                {models.map(item => {
                  const selected = item.id === model;
                  return (
                    <button key={item.id} type="button" aria-pressed={selected} title={item.name}
                      className={`codex-dropdown-item codex-model-option${selected ? ' selected' : ''}`}
                      disabled={locked} onClick={async () => { if (item.id === model || await onModelChange(item)) setView(current => current === 'models' ? 'reasoning' : current); }}>
                      <span>{item.name}</span>
                      {selected && <Check size={16} strokeWidth={1.85} aria-hidden="true" />}
                    </button>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </div>, host)}
    </div>
  );
};

// 会话产物卡片：列出本会话生成/修改的文件（write_file / edit_file 成功记录）。
// onOpen 可选：传入后每一行变为可点击，点击在右侧预览页签打开该文件。
interface WorkApproval { request_id: number; tool: string; reason: string; arguments?: unknown; risk_level: ConfirmRiskLevel; allow_always_scope: AllowAlwaysScope; char_id?: string }

function effectEvidence(messages: CodingMessage[], callId: string) {
  let args: unknown;
  let receipt: string | undefined;
  let images: CodingMessage['images'];
  for (let i = messages.length - 1; i >= 0 && (!args || !receipt); i--) {
    const message = messages[i];
    if (message.tool_call_id === callId) {
      args ??= message.tool_arguments;
      if (message.role === 'tool_result') {
        receipt ??= message.content;
        images ??= message.images;
      }
    }
    if (message.role === 'tool_use' && Array.isArray(message.tool_arguments)) {
      args ??= message.tool_arguments.find(call => call?.id === callId)?.arguments;
    }
  }
  if (typeof args === 'string') {
    try { args = JSON.parse(args); } catch { /* ignore */ }
  }
  const obj = args && typeof args === 'object' ? args as Record<string, unknown> : undefined;
  const command = typeof obj?.command === 'string' ? obj.command : undefined;
  const source = typeof obj?.url === 'string' ? obj.url
    : typeof obj?.path === 'string' ? obj.path
    : typeof obj?.file_path === 'string' ? obj.file_path
    : undefined;
  return { command, source, images: images ?? [], receipt: receipt?.slice(0, 4000) };
}
interface WorkSessionUpdate {
  cursor: string;
  reset: boolean;
  messages: CodingMessage[];
  status: CodingSession['status'];
  resume_available: boolean;
  pending_question: WorkQuestionRequest | null;
  pending_approvals: { request_id: number; tool: string }[];
  interrupted_approvals?: { request_id: number; tool: string }[];
  deliverables: string[];
  artifacts: WorkArtifact[];
  deliveries: WorkDelivery[];
  stats: CodingStats;
  next_step_suggestion?: string | null;
}

const DeliverablesCard: React.FC<{ cwd: string; deliverables: string[]; onOpen?: (path: string) => void }> = ({ cwd, deliverables, onOpen }) => {
  const { t } = useTranslation();
  const rel = (p: string) => {
    const norm = p.replace(/\\/g, '/');
    const cwdNorm = cwd.replace(/\\/g, '/').replace(/\/+$/, '');
    return norm.startsWith(cwdNorm + '/') ? norm.slice(cwdNorm.length + 1) : norm;
  };
  return (
    <div className="codex-info-card">
      <div className="codex-info-title">
        <FileText size={13} /> {t('workbench.workspaceFiles')} <span className="codex-deliverable-count">{deliverables.length}</span>
      </div>
      {deliverables.length === 0 ? (
        <div className="codex-empty-note">{t('mind_inspector.code_no_deliverables')}</div>
      ) : (
        <div className="codex-deliverable-list">
          {deliverables.map((p) => (
            <div
              key={p}
              className={`codex-deliverable-row${onOpen ? ' is-clickable' : ''}`}
              title={onOpen ? `${p} · ${t('mind_inspector.code_click_to_preview')}` : p}
              role={onOpen ? 'button' : undefined}
              tabIndex={onOpen ? 0 : undefined}
              onClick={onOpen ? () => onOpen(p) : undefined}
              onKeyDown={onOpen ? (e) => {
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault();
                  onOpen(p);
                }
              } : undefined}
            >
              <span className="codex-deliverable-icon"><FileText size={12} /></span>
              <span className="codex-deliverable-name">{rel(p).split('/').pop()}</span>
              <span className="codex-deliverable-path">{rel(p)}</span>
              <button
                type="button"
                title={t('mind_inspector.code_copy_path')}
                className="codex-icon-btn"
                style={{ width: 22, height: 22, flexShrink: 0 }}
                onClick={(e) => {
                  e.stopPropagation();
                  void navigator.clipboard?.writeText(p);
                }}
              >
                <Check size={12} />
              </button>
            </div>
          ))}
        </div>
      )}
    </div>
  );
};

// ============ 页面主体 ============

type WorkTodoItem = { content: string; status: 'pending' | 'in_progress' | 'completed' };

/** 工作智能体给出的一个候选方向。 */
type WorkQuestionOption = { label: string; description?: string | null };

/** 后端广播的子 agent 运行状态（`coding:subagent`）。 */

function delegatedTask(msg: CodingMessage) {
  return msg.role === 'tool_result' && msg.tool_name === 'work_delegate'
    ? msg.content.match(/\bjob_\d+\b/)?.[0] : undefined;
}

/** 后端广播的提问请求（`coding:question`）。 */
type WorkQuestionRequest = {
  question_id: number;
  session_id: string;
  question: string;
  context?: string | null;
  options: WorkQuestionOption[];
  multi_select: boolean;
};

/**
 * 概览页「上下文空间」卡片：显示上下文占用百分比与 system / 工具定义 / 对话消息
 * 的构成占比（参考 deepseek-harness 的 ContextMeter 思路）。
 * 数据来自会话：last_context_tokens（最近一次请求真实输入侧 token）、
 * context_window（模型窗口）、last_context_breakdown（后端估算的构成 token）。
 * 尚无任何请求数据（used/win 缺失）时整卡不渲染。
 */
const ContextSpaceCard: React.FC<{ session: CodingSession | null }> = ({ session }) => {
  const { t } = useTranslation();
  const win = session?.context_window ?? 0;
  const used = session?.last_context_tokens ?? 0;
  const breakdown = session?.last_context_breakdown;
  if (!win || !used) return null;
  const percent = Math.min(100, Math.round((used / win) * 100));
  const parts = [
    { key: 'sys', label: t('mind_inspector.code_context_system'), tokens: breakdown?.[0] ?? 0, cls: 'codex-ctx-system' },
    { key: 'tools', label: t('mind_inspector.code_context_tools'), tokens: breakdown?.[1] ?? 0, cls: 'codex-ctx-tools' },
    { key: 'msg', label: t('mind_inspector.code_context_messages'), tokens: breakdown?.[2] ?? 0, cls: 'codex-ctx-messages' },
  ];
  const total = parts.reduce((a, p) => a + p.tokens, 0);
  // 条形总长保持 provider 上报的精确占用百分比；构成占比仅比例化彩色分段。
  const segments =
    total > 0
      ? parts.map((p) => ({ ...p, width: (p.tokens / total) * percent })).filter((s) => s.width > 0)
      : [{ key: 'total', label: '', tokens: used, cls: '', width: percent }];
  return (
    <div className="codex-info-card">
      <div className="codex-info-title">
        <Braces size={13} />
        {t('mind_inspector.code_context_space')}
        <span className="codex-context-percent">{percent}%</span>
      </div>
      <div className="codex-context-figures">
        ~{formatTokens(used)} / {formatTokens(win)}
      </div>
      <div className="codex-context-bar" title={`${percent}%`}>
        {segments.map((s) => (
          <div
            key={s.key}
            className={`codex-context-seg${s.cls ? ` ${s.cls}` : ''}`}
            style={{ width: `${s.width}%` }}
          />
        ))}
      </div>
      {total > 0 && (
        <div className="codex-context-rows">
          {parts.map((p) => (
            <div key={p.key} className="codex-context-row">
              <span className={`codex-context-swatch ${p.cls}`} aria-hidden />
              <span className="codex-context-label">{p.label}</span>
              <span className="codex-context-tokens">~{formatTokens(p.tokens)}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
};

/** 输入框底栏紧凑上下文环形胶囊（点击查看明细 & 一键压缩） */
const ContextRingPill: React.FC<{
  session: CodingSession | null;
  running: boolean;
  onCompact: () => void;
}> = ({ session, running, onCompact }) => {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const win = session?.context_window ?? 0;
  const used = session?.last_context_tokens ?? 0;
  const breakdown = session?.last_context_breakdown;

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') setOpen(false); };
    document.addEventListener('mousedown', close);
    document.addEventListener('keydown', onKey);
    return () => { document.removeEventListener('mousedown', close); document.removeEventListener('keydown', onKey); };
  }, [open]);

  if (!win || !used) return null;
  const percent = Math.min(100, Math.round((used / win) * 100));
  const level = percent >= 90 ? 'danger' : percent >= 75 ? 'warn' : 'ok';
  const r = 5.5;
  const c = 2 * Math.PI * r;
  const offset = c * (1 - percent / 100);

  return (
    <div className="codex-ctx-pill-wrap" ref={wrapRef}>
      <button
        type="button"
        className={`codex-ctx-pill is-${level}`}
        onClick={() => setOpen(v => !v)}
        aria-expanded={open}
        title={`${t('mind_inspector.code_context_space')}: ${percent}% (~${formatTokens(used)} / ${formatTokens(win)})`}
      >
        <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden>
          <circle cx="7" cy="7" r={r} fill="none" stroke="currentColor" strokeOpacity="0.2" strokeWidth="1.8" />
          <circle
            cx="7" cy="7" r={r} fill="none" stroke="currentColor" strokeWidth="1.8"
            strokeDasharray={c} strokeDashoffset={offset} strokeLinecap="round"
            transform="rotate(-90 7 7)"
          />
        </svg>
        <span>{percent}%</span>
      </button>
      {open && (
        <div className="codex-ctx-popover" role="dialog" aria-label={t('mind_inspector.code_context_space')}>
          <div className="codex-ctx-pop-head">
            <span>{t('mind_inspector.code_context_space')}</span>
            <strong>{percent}%</strong>
          </div>
          <div className="codex-ctx-pop-sub">~{formatTokens(used)} / {formatTokens(win)} tokens</div>
          {breakdown && breakdown.some(v => v > 0) && (
            <div className="codex-ctx-pop-rows">
              <div><span>{t('mind_inspector.code_context_system')}</span><span>~{formatTokens(breakdown[0] ?? 0)}</span></div>
              <div><span>{t('mind_inspector.code_context_tools')}</span><span>~{formatTokens(breakdown[1] ?? 0)}</span></div>
              <div><span>{t('mind_inspector.code_context_messages')}</span><span>~{formatTokens(breakdown[2] ?? 0)}</span></div>
            </div>
          )}
          <button
            type="button"
            className="codex-ctx-compact-btn"
            disabled={running}
            onClick={() => { setOpen(false); onCompact(); }}
          >
            <Sparkles size={12} />
            <span>压缩上下文 (/compact)</span>
          </button>
        </div>
      )}
    </div>
  );
};

/** 顶栏紧凑 Git 分支与变更胶囊（点击呼出/收起置顶摘要） */
const TopbarGitPill: React.FC<{
  workingDirectory?: string;
  pinnedOpen: boolean;
  revision: number;
  source?: boolean;
  onToggle: () => void;
}> = ({ workingDirectory, pinnedOpen, revision, source, onToggle }) => {
  const { t } = useTranslation();
  const [info, setInfo] = useState<{ branch: string; added: number; removed: number; dirty: boolean; is_repo: boolean } | null>(null);

  useEffect(() => {
    const dir = workingDirectory?.trim();
    if (!dir) { setInfo(null); return; }
    let disposed = false;
    const load = async () => {
      try {
        const res = await invoke<{ is_repo: boolean; branch: string; added: number; removed: number; dirty: boolean }>('git_repo_status', { workingDirectory: dir });
        if (!disposed) setInfo(res.is_repo ? res : null);
      } catch {
        if (!disposed) setInfo(null);
      }
    };
    void load();
    const timer = window.setInterval(() => { if (document.visibilityState === 'visible') void load(); }, 12000);
    return () => { disposed = true; window.clearInterval(timer); };
  }, [workingDirectory, revision]);

  if (!info) return null;
  const prefix = source ? t('workbench.sourcePrefix') : '';
  const hint = `${prefix}${info.branch}${info.dirty ? ` (+${info.added} -${info.removed})` : ''} · ${t('mind_inspector.code_git_pill_hint')}`;
  return (
    <button
      type="button"
      className={`codex-topbar-git-pill${pinnedOpen ? ' active' : ''}${info.dirty ? ' dirty' : ''}`}
      onClick={onToggle}
      aria-expanded={pinnedOpen}
      title={hint}
      aria-label={hint}
    >
      <GitBranch size={12} />
      {source && <Lock size={11} className="codex-git-source-lock" aria-hidden />}
      <span className="codex-git-branch">{source && <span className="codex-git-source">{prefix}</span>}{info.branch}</span>
      {info.dirty && (
        <span className="codex-git-delta">
          {info.added > 0 && <em className="add">+{info.added}</em>}
          {info.removed > 0 && <em className="del">-{info.removed}</em>}
          {info.added === 0 && info.removed === 0 && <em className="dot">●</em>}
        </span>
      )}
    </button>
  );
};

/**
 * 变更列表的文件类型图标：按扩展名映射到语言 / 格式的官方 logo
 * （public/icons/languages/，与 public/icons/providers 同一套图标源）。
 *
 * 原实现把 ts / tsx / js / rs / go / py / java / c / cpp… 全部映射到同一个
 * FileCode，视觉上无法区分文件类型。这里换成真实品牌 logo，一眼可辨。
 * 未收录的类型回退到通用文件图标，与编辑器对未知扩展名的处理一致。
 */
const LANG_ICON: Record<string, string> = {
  // 语言
  rs: 'rust',
  py: 'python', pyw: 'python', pyi: 'python',
  ts: 'typescript', mts: 'typescript', cts: 'typescript',
  js: 'javascript', mjs: 'javascript', cjs: 'javascript',
  jsx: 'react', tsx: 'react',
  go: 'go',
  java: 'openjdk',
  cpp: 'cplusplus', cc: 'cplusplus', cxx: 'cplusplus',
  hpp: 'cplusplus', hh: 'cplusplus', hxx: 'cplusplus',
  c: 'c', h: 'c',
  cs: 'dotnet',
  rb: 'ruby',
  kt: 'kotlin', kts: 'kotlin',
  swift: 'swift',
  php: 'php',
  lua: 'lua',
  dart: 'dart',
  scala: 'scala', sc: 'scala',
  ex: 'elixir', exs: 'elixir',
  hs: 'haskell',
  clj: 'clojure', cljs: 'clojure', cljc: 'clojure',
  zig: 'zig',
  nim: 'nim',
  jl: 'julia',
  r: 'r',
  // 脚本 / shell
  sh: 'gnubash', bash: 'gnubash', zsh: 'gnubash', ksh: 'gnubash',
  // 标记 / 数据 / 样式
  html: 'html5', htm: 'html5',
  css: 'css',
  scss: 'sass', sass: 'sass',
  less: 'less',
  vue: 'vuedotjs',
  svelte: 'svelte',
  xml: 'xml',
  svg: 'svg',
  json: 'json', jsonc: 'json', json5: 'json',
  yaml: 'yaml', yml: 'yaml',
  toml: 'toml',
  md: 'markdown', markdown: 'markdown', mdx: 'markdown',
  sql: 'mysql',
  graphql: 'graphql', gql: 'graphql',
  env: 'dotenv',
  gitignore: 'git', gitattributes: 'git',
  // 构建
  cmake: 'cmake',
  gradle: 'gradle',
  dockerfile: 'docker',
};

/** 无扩展名的约定文件名 → logo（整名匹配，优先于扩展名） */
const LANG_ICON_BY_NAME: Record<string, string> = {
  dockerfile: 'docker',
  makefile: 'gnubash',
  'cmakelists.txt': 'cmake',
  '.gitignore': 'git',
  '.gitattributes': 'git',
  '.env': 'dotenv',
};

/** 解析文件对应的 logo 名；未收录返回 null，由调用方回退到通用文件图标。 */
function langIconName(path: string): string | null {
  const base = (path.split(/[\\/]/).pop() ?? '').toLowerCase();
  const byName = LANG_ICON_BY_NAME[base];
  if (byName) return byName;
  const ext = base.includes('.') ? (base.split('.').pop() ?? '') : '';
  return LANG_ICON[ext] ?? null;
}

/** 变更列表行首的类型图标 */
const FileTypeIcon: React.FC<{ path: string }> = ({ path }) => {
  const slug = langIconName(path);
  if (!slug) {
    return (
      <FileIcon
        size={14}
        strokeWidth={1.8}
        style={{ flexShrink: 0, color: 'var(--codex-ink-faint)' }}
      />
    );
  }
  return (
    <img
      className="codex-file-lang"
      src={`icons/languages/${slug}.svg`}
      alt=""
      aria-hidden="true"
      draggable={false}
    />
  );
};

// ============ 右侧「预览」页：多页签文件预览 ============

/** coding_read_file 命令返回的文件读取结果 */
interface CodingFileRead {
  path: string;
  revision?: string | null;
  name: string;
  kind: 'text' | 'image' | 'pdf' | 'office' | 'binary';
  content?: string | null;
  size: number;
  total_lines?: number | null;
  truncated?: boolean;
}

/** 单文件预览状态：path、加载状态、内容 */
interface PreviewItem {
  path: string;
  loading: boolean;
  error: string;
  data: CodingFileRead | null;
}

/** 从会话消息中提取的「对话文档」候选：read/write/edit 类工具涉及的路径 */
function collectChatDocs(messages: CodingMessage[] | undefined | null): string[] {
  const set = new Set<string>();
  for (const m of messages ?? []) {
    if (m.role === 'tool_result' && m.tool_name) {
      if (['read_file', 'write_file', 'edit_file'].includes(m.tool_name)) {
        if (m.tool_arguments) {
          const a = m.tool_arguments as Record<string, unknown>;
          if (typeof a.path === 'string') set.add(a.path);
        }
      }
    }
    if (m.file_refs) {
      for (const r of m.file_refs) set.add(r.path);
    }
  }
  return [...set];
}

const PreviewPanel: React.FC<{
  tabHost?: HTMLElement | null;
  panelActive?: boolean;
  fullView: boolean;
  onToggleFullView: () => void;
  tabs: { path: string; key: string }[];
  activePath: string | null;
  onSelect: (path: string) => void;
  onClose: (path: string) => void;
  /** 关闭全部预览页签（页签右键菜单「关闭所有标签页」） */
  onCloseAll: () => void;
  onOpenFromChat: (path: string) => void;
  messages: CodingMessage[];
  baseKey: string;
  readOnlySource?: boolean;
  target?: { path: string; line: number; revision: number } | null;
  /** 「添加到对话」：把预览里选中的文字写进下方输入框（由 CodeAgentPage 注入） */
  onAddToConversation?: (text: string) => void;
  /** 页内错误提示（由 CodeAgentPage 注入，用于右键菜单动作失败时的反馈） */
  onNotifyError?: (msg: string) => void;
}> = ({ tabHost, panelActive = true, fullView, onToggleFullView, tabs, activePath, onSelect, onClose, onCloseAll, onOpenFromChat, messages, baseKey, readOnlySource, target, onAddToConversation, onNotifyError }) => {
  const { t } = useTranslation();
  const tabsRef = useWheelHorizontalScroll<HTMLDivElement>();
  // path → 预览状态缓存（按会话隔离，LRU 上限 12 条，关闭 tab 时同步淘汰避免大文件/base64 堆积）
  const MAX_PREVIEW_CACHE = 12;
  const cache = useMemo(() => new Map<string, PreviewItem>(), [baseKey]);
  // Dirty buffers live outside the bounded read cache. A closed or evicted tab
  // cannot erase an edit by unmounting its editor.
  const drafts = useRef(new Map<string, PreviewDraft>()).current;
  const [dirty, setDirty] = useState(false);
  const rememberDraft = useCallback((path: string, draft: PreviewDraft | null, expected?: PreviewDraft) => {
    if (expected && drafts.get(path) !== expected) return;
    const had = drafts.has(path);
    if (draft) drafts.set(path, draft);
    else drafts.delete(path);
    if (had !== !!draft) {
      setDirty(drafts.size > 0);
      setBump(value => value + 1);
    }
  }, [drafts]);
  const tabSelection = useRef(tabs);
  tabSelection.current = tabs;
  const allowDiscard = useCallback(async (paths: string[], closingWindow = false) => {
    const selectedTabs = tabSelection.current;
    const snapshot = closingWindow ? new Map(drafts) : new Map(paths.map(path => [path, drafts.get(path)]));
    const pending = paths.filter(path => drafts.has(path));
    if (!pending.length) return true;
    const confirmed = await confirmDialog(`${t('workbench.dropPreviews')}\n${pending.join('\n')}`, { kind: 'warning' }).catch(() => false);
    if (!confirmed || (!closingWindow && tabSelection.current !== selectedTabs)) return false;
    if (closingWindow && [...drafts.keys()].some(path => !snapshot.has(path))) return false;
    if (paths.some(path => drafts.has(path) && drafts.get(path) !== snapshot.get(path))) return false;
    for (const path of pending) rememberDraft(path, null, snapshot.get(path));
    return true;
  }, [drafts, rememberDraft, t]);
  useEffect(() => {
    if (!dirty) return;
    const beforeUnload = (event: BeforeUnloadEvent) => {
      if (drafts.size) { event.preventDefault(); event.returnValue = true; }
    };
    window.addEventListener('beforeunload', beforeUnload);
    let disposed = false;
    let off: UnlistenFn | undefined;
    void getCurrentWindow().onCloseRequested(async event => {
      if (disposed || !await allowDiscard([...drafts.keys()], true)) event.preventDefault();
    }).then(stop => { if (disposed) stop(); else off = stop; }).catch(() => {});
    return () => { disposed = true; off?.(); window.removeEventListener('beforeunload', beforeUnload); };
  }, [dirty, drafts, allowDiscard]);

  const ensure = useCallback((path: string): PreviewItem => {
    const existing = cache.get(path);
    if (existing) {
      // Refresh LRU recency
      cache.delete(path);
      cache.set(path, existing);
      return existing;
    }
    while (cache.size >= MAX_PREVIEW_CACHE) {
      const oldestKey = cache.keys().next().value;
      if (oldestKey === undefined) break;
      cache.delete(oldestKey);
    }
    const item: PreviewItem = { path, loading: true, error: '', data: null };
    cache.set(path, item);
    void (async () => {
      try {
        const data = await invoke<CodingFileRead>('coding_read_file', { path });
        if (cache.get(path) === item) {
          cache.set(path, { path, loading: false, error: '', data });
        }
      } catch (e) {
        if (cache.get(path) === item) {
          cache.set(path, { path, loading: false, error: String(e), data: null });
        }
      }
      // 触发重渲染（forceUpdate 语义：set 一个局部计数）
      setBump(current => current + 1);
    })();
    return item;
  }, [cache]);

  // 关闭标签页时同步回收其预览缓存，避免多文件长会话持续占内存
  useEffect(() => {
    const open = new Set(tabs.map((tab) => tab.path));
    for (const key of [...cache.keys()]) {
      if (!open.has(key)) cache.delete(key);
    }
  }, [tabs, cache]);

  // 懒加载：当前激活 tab 第一次渲染时触发读取
  const [, setBump] = useState(0);
  const activeItem = activePath ? ensure(activePath) : null;


  const docPaths = useMemo(() => collectChatDocs(messages), [messages]);

  // ============ 就地改写：抹黑选中 → 浮卡 → diff 卡片 ============
  //
  // 全程不产生会话消息：改写走 `rewrite_preview_selection` 这个一次性 LLM 调用，
  // 结果只在预览页里以卡片呈现，用户接受才写盘。

  const mdCtx = useContext(MarkdownFileContext);
  const bodyRef = useRef<HTMLDivElement | null>(null);

  /** 待裁决的改写（同一时刻只留一张卡） */
  const [pending, setPending] = useState<PendingEdit | null>(null);
  const [pendingBusy, setPendingBusy] = useState(false);
  const [pendingError, setPendingError] = useState<string | null>(null);

  const [bubble, setBubble] = useState<{ x: number; y: number; mode: 'menu' | 'edit'; canEdit: boolean } | null>(null);
  const [instruction, setInstruction] = useState('');
  const [rewriting, setRewriting] = useState(false);
  const [selError, setSelError] = useState<string | null>(null);

  /** 接受改写后自增，用来强制重挂载子视图（SourceFileView 的行数据只在挂载时取一次） */
  const [contentRev, setContentRev] = useState(0);

  /**
   * 选中那一刻的落点快照。
   *
   * 等用户在浮卡输入框里敲完字再提交时，DOM 选区早就没了（焦点已经移走），
   * 所以必须在 selectionchange 里当场把「选中了哪段文字 / 对应哪几行」记下来。
   */
  const selRef = useRef<SelectionTarget | null>(null);
  /** 指令输入框开着时，别因为正文选区塌陷就把浮卡收掉 */
  const keepBubbleRef = useRef(false);

  const activeData = activeItem?.data ?? null;
  const activeIsMarkdown =
    !!activeData && activeData.kind === 'text' && /\.(md|markdown)$/i.test(activeData.path);

  /** 超大文件只读了首段，写盘会截断未加载的部分 —— 禁用就地改写 */
  const canInlineEdit = !readOnlySource && !!activeData && activeData.kind === 'text' && !activeData.truncated && !drafts.has(activeData.path);

  /**
   * markdown 预览的块序列（每块带源码行区间）。
   *
   * 用 `renderMarkdownBlocks` 取得块边界：选区映射仍需要它，正文渲染则复用
   * `SourceFileView`，这样 markdown 也保留源码/渲染切换和手动编辑能力。
   */
  const mdBlocks = useMemo(
    () => (activeIsMarkdown
      ? renderMarkdownBlocks(activeData?.content ?? '', `preview-${activePath ?? ''}`, mdCtx)
      : []),
    [activeIsMarkdown, activeData?.content, activePath, mdCtx],
  );

  // selectionchange 的监听器只注册一次，块序列通过 ref 读最新值
  const mdBlocksRef = useRef(mdBlocks);
  mdBlocksRef.current = mdBlocks;
  const sourceRef = useRef('');
  sourceRef.current = activeData?.content ?? '';
  const canInlineEditRef = useRef(false);
  canInlineEditRef.current = canInlineEdit;

  const syncPreviewContent = useCallback((path: string, content: string, revision: string, original: CodingFileRead) => {
    const current = cache.get(path);
    if (!current?.data || (current.data !== original && current.data.revision !== original.revision)) return;
    const normalized = content.replace(/\r\n?/g, '\n');
    cache.set(path, {
      ...current,
      data: { ...current.data, revision, content: normalized, total_lines: normalized.split('\n').length, truncated: false },
    });
    setPending((prev) => (prev?.path === path ? null : prev));
    setBump((v) => v + 1);
  }, [cache]);

  useEffect(() => {
    const onSelectionChange = () => {
      const sel = window.getSelection();
      const root = bodyRef.current;
      if (!sel || !root || sel.rangeCount === 0 || sel.isCollapsed) {
        if (!keepBubbleRef.current) setBubble(null);
        return;
      }
      const range = sel.getRangeAt(0);
      if (!root.contains(range.commonAncestorContainer)) { setBubble(null); return; }
      const target = resolveSelectionTarget(range, mdBlocksRef.current, sourceRef.current);
      if (!target) { setBubble(null); return; }

      selRef.current = target;

      // 正在输入指令：只更新落点快照，浮卡位置与输入内容都不动
      if (keepBubbleRef.current) return;

      const rect = range.getBoundingClientRect();
      const placeBelow = rect.bottom + 56 < window.innerHeight;
      setSelError(null);
      setInstruction('');
      setBubble({
        x: Math.min(Math.max(rect.left + rect.width / 2, 150), window.innerWidth - 150),
        y: placeBelow ? rect.bottom + 8 : Math.max(rect.top - 48, 8),
        mode: 'menu',
        canEdit: canInlineEditRef.current && target.replaceStart !== null && target.replaceEnd !== null,
      });
    };
    document.addEventListener('selectionchange', onSelectionChange);
    return () => document.removeEventListener('selectionchange', onSelectionChange);
  }, []);

  // 切页签 / 切会话时，未裁决的卡片与浮卡都作废
  const previewGeneration = useRef(0);
  useLayoutEffect(() => {
    previewGeneration.current += 1;
    setRewriting(false);
    setPendingBusy(false);
    setPending(null);
    setPendingError(null);
    setBubble(null);
    setSelError(null);
    keepBubbleRef.current = false;
  }, [activePath, baseKey, readOnlySource]);

  const closeBubble = useCallback(() => {
    keepBubbleRef.current = false;
    setBubble(null);
    setInstruction('');
    setSelError(null);
  }, []);

  const handleAddToChat = useCallback(() => {
    const s = selRef.current;
    if (!s) return;
    // 先清掉正文选区再写输入框：insertText 之后会把光标落进 composer，
    // 这时候再 removeAllRanges 会把刚放好的光标一起清掉
    window.getSelection()?.removeAllRanges();
    onAddToConversation?.(s.text);
    closeBubble();
  }, [onAddToConversation, closeBubble]);

  const startEditMode = useCallback(() => {
    if (!canInlineEdit) return;
    keepBubbleRef.current = true;
    setSelError(null);
    setBubble((prev) => (prev ? { ...prev, mode: 'edit' } : prev));
  }, [canInlineEdit]);

  /**
   * 跑一次改写。
   *
   * `from` 决定错误落在哪儿、结果怎么处理：浮卡提交 → 生成卡片；卡片里「编辑」→ 原地替换改写结果。
   */
  const runRewrite = useCallback(
    async (instr: string, from: 'bubble' | 'card') => {
      const s = selRef.current;
      if (!s || rewriting || !canInlineEdit) return;
      const generation = previewGeneration.current;
      if (s.replaceStart === null || s.replaceEnd === null) {
        const message = '无法将选中内容映射回文件原文，请改用源码视图或直接手动编辑';
        if (from === 'bubble') setSelError(message);
        else setPendingError(message);
        return;
      }
      setRewriting(true);
      if (from === 'bubble') setSelError(null);
      else setPendingError(null);
      try {
        const rewritten = await invoke<string>('rewrite_preview_selection', {
          selection: s.text,
          instruction: instr,
          context: s.context || null,
        });
        if (previewGeneration.current !== generation || !canInlineEditRef.current) return;
        if (from === 'bubble') {
          setPending({
            path: activePath ?? '',
            start: s.start,
            end: s.end,
            anchor: s.anchor,
            replaceStart: s.replaceStart,
            replaceEnd: s.replaceEnd,
            anchorRect: s.anchorRect,
            original: s.text,
            rewritten,
            instruction: instr,
            context: s.context,
          });
          window.getSelection()?.removeAllRanges();
          keepBubbleRef.current = false;
          setBubble(null);
          setInstruction('');
        } else {
          // 卡片里再改一轮：改的还是同一段，行区间不动，只换改写结果
          setPending((prev) => (prev ? { ...prev, rewritten, instruction: instr } : prev));
        }
      } catch (e) {
        if (previewGeneration.current !== generation) return;
        if (from === 'bubble') setSelError(String(e));
        else setPendingError(String(e));
      } finally {
        if (previewGeneration.current === generation) setRewriting(false);
      }
    },
    [rewriting, activePath, canInlineEdit],
  );

  /** 接受：把改写结果替换回它对应的那几行并写盘，然后刷新缓存让正文立刻更新 */
  const acceptEdit = useCallback(async () => {
    const p = pending;
    const d = activeItem?.data;
    if (!p || !d || p.path !== d.path || pendingBusy || readOnlySource) return;
    const generation = previewGeneration.current;
    setPendingBusy(true);
    setPendingError(null);
    try {
      const currentContent = (d.content ?? '').replace(/\r\n?/g, '\n');
      if (p.replaceStart < 0 || p.replaceEnd > currentContent.length || p.replaceStart >= p.replaceEnd) {
        throw new Error('预览内容已变化，请重新选择后再试');
      }
      const currentSelection = currentContent.slice(p.replaceStart, p.replaceEnd);
      if (currentSelection !== p.original && currentSelection.trim() !== p.original.trim()) {
        throw new Error('预览内容已变化，请重新选择后再试');
      }
      const nextContent = `${currentContent.slice(0, p.replaceStart)}${p.rewritten}${currentContent.slice(p.replaceEnd)}`;
      const nextLines = nextContent.split('\n');
      if (drafts.has(p.path)) throw new Error(t('workbench.saveFirst'));
      const revision = await invoke<string>('coding_write_file', {
        path: p.path, content: nextContent, expectedRevision: d.revision,
      });
      if (cache.get(p.path)?.data === d) cache.set(p.path, {
        path: p.path,
        loading: false,
        error: '',
        data: { ...d, revision, content: nextContent, total_lines: nextLines.length },
      });
      if (generation !== previewGeneration.current) return;
      setPending(null);
      setContentRev((v) => v + 1);
      setBump((v) => v + 1);
    } catch (e) {
      if (generation !== previewGeneration.current) return;
      if (String(e) === 'PREVIEW_CONFLICT') {
        cache.delete(p.path);
        setBump(v => v + 1);
        setPendingError(t('workbench.selectAgain'));
      } else setPendingError(String(e));
    } finally {
      if (generation === previewGeneration.current) setPendingBusy(false);
    }
  }, [pending, activeItem, pendingBusy, cache, readOnlySource, drafts, t]);

  // ============ 页签右键菜单 ============
  //
  // 菜单走 portal + position:fixed 按鼠标坐标定位，不放进 `.codex-preview-tabs` 里，
  // 否则会被那个容器的 overflow 裁掉、还会跟着页签栏横向滚动跑偏。

  const [tabMenu, setTabMenu] = useState<{ path: string; x: number; y: number } | null>(null);

  // 点菜单外 / 按 Esc 收起
  useEffect(() => {
    if (!tabMenu) return;
    const close = () => setTabMenu(null);
    const onKey = (event: KeyboardEvent) => { if (event.key === 'Escape') close(); };
    document.addEventListener('mousedown', close);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', close);
      document.removeEventListener('keydown', onKey);
    };
  }, [tabMenu]);

  // 切页签 / 切会话时菜单作废，否则它会悬在一个已经关掉的页签上
  useEffect(() => { setTabMenu(null); }, [activePath, baseKey]);

  /** 用系统默认程序打开该文件 */
  const openWithSystem = useCallback((path: string) => {
    void import('@tauri-apps/plugin-shell')
      .then((m) => m.open(path))
      .catch((e) => onNotifyError?.(String(e)));
  }, [onNotifyError]);

  /** 在文件资源管理器中定位该文件 */
  const revealInExplorer = useCallback(async (path: string) => {
    try {
      await invoke('coding_reveal_in_explorer', { path });
    } catch (e) {
      onNotifyError?.(String(e));
    }
  }, [onNotifyError]);

  /** 另存为：先弹保存对话框选目标，再让后端做字节级复制（图片 / PDF / 二进制同样适用） */
  const saveAs = useCallback(async (path: string) => {
    const name = path.split(/[\\/]/).pop() || 'file';
    const dot = name.lastIndexOf('.');
    const ext = dot > 0 ? name.slice(dot + 1) : '';
    try {
      const target = await saveDialog({
        defaultPath: path,
        filters: ext ? [{ name: ext.toUpperCase(), extensions: [ext] }] : undefined,
      });
      if (!target) return; // 用户取消
      await invoke('coding_copy_file_to', { from: path, to: target });
    } catch (e) {
      onNotifyError?.(String(e));
    }
  }, [onNotifyError]);

  const handleTabMenuAction = useCallback((action: 'open' | 'reveal' | 'saveAs' | 'closeAll') => {
    const path = tabMenu?.path;
    setTabMenu(null);
    if (action === 'closeAll') { void allowDiscard(tabs.map(tab => tab.path)).then(ok => { if (ok) onCloseAll(); }); return; }
    if (!path) return;
    if (action === 'open') openWithSystem(path);
    else if (action === 'reveal') void revealInExplorer(path);
    else if (action === 'saveAs') void saveAs(path);
  }, [tabMenu, tabs, allowDiscard, onCloseAll, openWithSystem, revealInExplorer, saveAs]);

  const renderContent = (item: PreviewItem | null) => {
    if (!item) {
      return (
        <div className="codex-preview-empty">
          {docPaths.length > 0 && (
            <div className="codex-preview-chatdocs">
              <div className="codex-preview-chatdocs-title">
                {t('mind_inspector.code_preview_chat_docs')}
              </div>
              {docPaths.map((p) => (
                <button key={p} type="button" className="codex-preview-chatdoc" onClick={() => onOpenFromChat(p)} title={p}>
                  <FileText size={11} />
                  <span>{p.split(/[\\/]/).pop()}</span>
                </button>
              ))}
            </div>
          )}
        </div>
      );
    }
    if (item.loading) {
      return (
        <div className="codex-preview-loading">
          <Loader2 size={16} className="codex-spin" />
        </div>
      );
    }
    const recover = drafts.get(item.path);
    if (recover && item.data?.kind !== 'text') {
      return <div className="codex-preview-text codex-recover-preview">
        <div className="codex-src-error" role="alert">{item.error || t('workbench.notText')} {t('workbench.copyRecovered')}</div>
        <textarea readOnly aria-label={t('workbench.unsavedText')} value={recover.text} onFocus={e => e.currentTarget.select()} />
        <button type="button" className="codex-src-btn" onClick={() => { cache.delete(item.path); setBump(v => v + 1); }}>{t('workbench.reread')}</button>
      </div>;
    }
    if (item.error) return <div className="codex-preview-error">{item.error}</div>;
    const d = item.data!;
    if (d.kind === 'image') {
      return (
        <div className="codex-preview-image">
          <img src={convertFileSrc(d.path)} alt={d.name} />
        </div>
      );
    }
    if (d.kind === 'pdf') {
      return (
        <iframe
          className="codex-preview-pdf"
          title={d.name}
          src={convertFileSrc(d.path)}
        />
      );
    }
    if (d.kind === 'office') {
      // Office 文档不能按文本读（会整屏乱码），按格式分流渲染：
      // docx → mammoth HTML，xls/xlsx → 表格；其余退化成「用系统程序打开」卡片
      return (
        <OfficePreview
          path={d.path}
          name={d.name}
          size={d.size}
          onOpenExternal={openWithSystem}
          onReveal={(p) => void revealInExplorer(p)}
          onSaveAs={(p) => void saveAs(p)}
        />
      );
    }
    if (d.kind === 'binary') {
      return (
        <div className="codex-preview-binary">
          <FileIcon size={22} strokeWidth={1.4} style={{ color: 'var(--codex-ink-faint)' }} />
          <div>{t('mind_inspector.code_preview_binary', { name: d.name, size: formatTokens(Math.max(1, d.size / 1000)) })}</div>
        </div>
      );
    }
    // text：代码走带高亮/行号的源码视图，markdown 走渲染视图
    return (
      <div className="codex-preview-text">
        <SourceFileView
          key={`${d.path}#${contentRev}#${!!readOnlySource}`}
          data={d}
          targetLine={target?.path === d.path ? target.line : undefined}
          navigationRevision={target?.path === d.path ? target.revision : undefined}
          initialMode={/\.(md|markdown)$/i.test(d.path) ? 'rendered' : 'source'}
          readOnlySource={readOnlySource}
          pendingDraft={drafts.get(d.path)}
          onDraft={(draft, expected) => rememberDraft(d.path, draft, expected)}
          onReload={() => { cache.delete(d.path); setBump(v => v + 1); }}
          onContentSaved={(content, revision) => syncPreviewContent(d.path, content, revision, d)}
        />
      </div>
    );
  };

  const tabBar = (<div className="codex-preview-tabbar">
      <div className="codex-preview-tabs" ref={tabsRef} role={tabHost ? undefined : "tablist"}>
        {tabs.length === 0 ? (
          tabHost ? null : <div className="codex-preview-no-tab">{t('mind_inspector.code_preview_no_tab')}</div>
        ) : (
          tabs.map((tab) => {
            const active = panelActive && tab.path === activePath;
            return (
              <div
                key={tab.key}
                role="tab"
                tabIndex={0}
                onKeyDown={event => { if (event.target !== event.currentTarget) return; if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); onSelect(tab.path); } }}
                aria-selected={active}
                className={`codex-preview-tab ${active ? 'active' : ''}${tabMenu?.path === tab.path ? ' menu-open' : ''}`}
                onClick={() => onSelect(tab.path)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  // 页签栏贴着面板右上角，靠右/靠下右键时菜单会被窗口切掉，先夹进视口
                  const MENU_W = 160;
                  const MENU_H = 150;
                  setTabMenu({
                    path: tab.path,
                    x: Math.min(e.clientX, Math.max(8, window.innerWidth - MENU_W - 8)),
                    y: Math.min(e.clientY, Math.max(8, window.innerHeight - MENU_H - 8)),
                  });
                }}
                title={tab.path}
              >
                <FileText size={11} />
                <span>{drafts.has(tab.path) && <b className="codex-dirty" aria-label={t('workbench.unsavedDot')}>● </b>}{tab.path.split(/[\\/]/).pop()}</span>
                <button
                  type="button"
                  className="codex-preview-tab-close"
                  title={t('mind_inspector.code_preview_close')}
                  onClick={async (e) => { e.stopPropagation(); if (await allowDiscard([tab.path])) onClose(tab.path); }}
                >
                  <X size={10} />
                </button>
              </div>
            );
          })
        )}
      </div>
      <button type="button" className="codex-preview-full-toggle" aria-pressed={fullView} title={t(fullView ? 'workbench.previewFullExit' : 'workbench.previewFullEnter')} aria-label={t(fullView ? 'workbench.previewFullExit' : 'workbench.previewFullEnter')} onClick={onToggleFullView}>
        {fullView ? <Minimize2 size={14} strokeWidth={1.8} aria-hidden /> : <Maximize2 size={14} strokeWidth={1.8} aria-hidden />}
      </button>
      </div>);
  return (
    <div className="codex-preview">
      {/* 顶部多页签（无上限，横向滚动） */}
      {tabHost ? createPortal(tabBar, tabHost) : tabBar}
      {/* 内容区 */}
      <div className="codex-preview-body" ref={bodyRef}>{renderContent(activeItem)}</div>

      {/* diff 也走 portal：它是预览页上一层的浮卡，不插入任何 markdown 块之间。 */}
      {panelActive && pending && pending.path === activePath && (
        <PreviewEditCard
          edit={pending}
          busy={pendingBusy || rewriting}
          error={pendingError}
          onRefine={(instr) => void runRewrite(instr, 'card')}
          onReject={() => { setPending(null); setPendingError(null); }}
          onAccept={() => void acceptEdit()}
        />
      )}

      {/* 抹黑选中后的浮卡：portal 到 body，fixed 定位 */}
      {panelActive && bubble && (
        <SelectionBubble
          x={bubble.x}
          y={bubble.y}
          mode={bubble.mode}
          instruction={instruction}
          busy={rewriting}
          error={selError}
          canEdit={bubble.canEdit}
          editDisabledReason={t('mind_inspector.code_sel_edit_blocked')}
          onInstructionChange={setInstruction}
          onAddToChat={handleAddToChat}
          onStartEdit={startEditMode}
          onSubmit={() => void runRewrite(instruction.trim(), 'bubble')}
          onCancel={closeBubble}
        />
      )}

      {/* 页签右键菜单：portal 到 body，fixed 定位在鼠标处 */}
      {typeof document !== 'undefined' && tabMenu && createPortal(
        <div
          className="codex-theme codex-context-menu codex-preview-tab-menu"
          role="menu" data-browser-overlay="true"
          style={{ left: tabMenu.x, top: tabMenu.y }}
          onMouseDown={(e) => e.stopPropagation()}
          onContextMenu={(e) => e.preventDefault()}
        >
          <button type="button" onClick={() => handleTabMenuAction('open')}>{t('mind_inspector.code_tab_menu_open')}</button>
          <button type="button" onClick={() => handleTabMenuAction('reveal')}>{t('mind_inspector.code_tab_menu_reveal')}</button>
          <button type="button" onClick={() => handleTabMenuAction('saveAs')}>{t('mind_inspector.code_tab_menu_save_as')}</button>
          <button type="button" onClick={() => handleTabMenuAction('closeAll')}>{t('mind_inspector.code_tab_menu_close_all')}</button>
        </div>,
        getMindPortalRoot() ?? document.body,
      )}
    </div>
  );
};

/**
 * 右侧「变更」页：列出会话中所有被 write_file / edit_file 修改的文件，
 * 每行显示 文件类型图标 + 文件名 + +−行数；点击展开该文件的具体 diff。
 */
const ChangeListCard: React.FC<{ changes: FileChange[] }> = ({ changes }) => {
  const { t } = useTranslation();
  const [selected, setSelected] = useState<number | null>(null);
  const sel = selected !== null && selected < changes.length ? changes[selected] : null;
  return (
    <div className="codex-info-card">
      <div className="codex-info-title">
        <FileDiff size={13} />
        {t('mind_inspector.code_changes_title')}
        <span className="codex-deliverable-count">{changes.length}</span>
      </div>
      {changes.length === 0 ? (
        <div className="codex-changes-empty">{t('mind_inspector.code_changes_empty')}</div>
      ) : (
        <>
          <div className="codex-changes-list">
            {changes.map((c, i) => {
              const base = c.path.split(/[\\/]/).pop() ?? c.path;
              return (
                <button
                  key={c.path}
                  type="button"
                  className={`codex-changes-item${selected === i ? ' selected' : ''}`}
                  title={c.path}
                  onClick={() => setSelected(selected === i ? null : i)}
                >
                  <FileTypeIcon path={c.path} />
                  <span className="codex-changes-name">{base}</span>
                  <span className="codex-changes-stats">
                    {c.added > 0 && <span className="codex-changes-add">+{c.added}</span>}
                    {c.removed > 0 && <span className="codex-changes-rem">−{c.removed}</span>}
                    {c.added === 0 && c.removed === 0 && <span className="codex-changes-none">·</span>}
                  </span>
                </button>
              );
            })}
          </div>
          {sel && (
            <div className="codex-changes-diff">
              <div className="codex-file-banner">
                <FileText size={12} style={{ flexShrink: 0, color: 'var(--codex-ink-faint)' }} />
                <span className="codex-file-banner-path">{sel.path}</span>
                <span className="codex-file-banner-tag">diff</span>
              </div>
              {sel.diff.trim() ? (
                <DiffCodeBlock text={sel.diff} maxHeight={420} />
              ) : (
                <div className="codex-changes-no-diff">{t('mind_inspector.code_changes_no_diff')}</div>
              )}
            </div>
          )}
        </>
      )}
    </div>
  );
};

/**
 * 工作智能体独立待办（随编程会话持久化，与陪伴智能体 todo 完全分离）。
 *
 * **只读面板**：清单的唯一写入方是工作智能体的 `work_todo_write` 工具，用户不参与
 * 增删改。所以这里既没有输入框也没有勾选/删除按钮，也没有回写命令——面板只负责把
 * 智能体当前的计划如实展示出来。
 *
 * 会话切换时一次性拉取；此后监听 work_todo:changed 实时刷新。
 */
const WorkTodosCard: React.FC<{ sessionId: string }> = ({ sessionId }) => {
  const { t } = useTranslation();
  const [items, setItems] = useState<WorkTodoItem[]>([]);
  const [loading, setLoading] = useState(false);

  const refresh = useCallback(async () => {
    if (!sessionId) return;
    setLoading(true);
    try {
      setItems(await invoke<WorkTodoItem[]>('coding_get_work_todos', { sessionId }));
    } catch {
      /* ignore */
    } finally {
      setLoading(false);
    }
  }, [sessionId]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    let un: UnlistenFn | undefined;
    let cancelled = false;
    void (async () => {
      try {
        un = await listen<{ session_id: string; items: WorkTodoItem[] }>('work_todo:changed', (e) => {
          if (e.payload.session_id === sessionId) setItems(e.payload.items);
        });
      } catch {
        /* ignore */
      }
      if (cancelled && un) un();
    })();
    return () => {
      cancelled = true;
      if (un) un();
    };
  }, [sessionId]);

  const statusLabel = (s: string) => {
    if (s === 'in_progress') return t('mind_inspector.code_todo_in_progress');
    if (s === 'completed') return t('mind_inspector.code_todo_completed');
    return t('mind_inspector.code_todo_pending');
  };

  const cnt = (s: string) => items.filter((it) => it.status === s).length;

  return (
    <div className="codex-info-card">
      <div className="codex-info-title">
        <ClipboardList size={13} /> {t('mind_inspector.code_inspector_todo')}{' '}
        <span className="codex-deliverable-count">
          {cnt('completed')}/{items.length}
        </span>
      </div>
      {items.length === 0 ? (
        <div className="codex-empty-note">
          {loading ? '…' : t('mind_inspector.code_todo_empty')}
        </div>
      ) : (
        <div className="codex-worktodo-list">
          {items.map((it) => (
            <div key={it.content} className={`codex-worktodo-row ${it.status}`}>
              <span className="codex-worktodo-title">{it.content}</span>
              <span className={`codex-worktodo-status codex-worktodo-status-${it.status}`}>
                {statusLabel(it.status)}
              </span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
};

/**
 * 工作智能体询问卡片：推进方向分叉时模型出选择题，用户点选（或自己写、或跳过）
 * 后回传，后端唤醒挂起中的 `work_ask_user`，loop 随即继续。
 */
const WorkQuestionCard: React.FC<{ question: WorkQuestionRequest; onDone: () => void }> = ({ question, onDone }) => {
  const { t } = useTranslation();
  const [selected, setSelected] = useState<string[]>([]);
  const [custom, setCustom] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState('');

  const toggle = (label: string) => {
    setError('');
    setSelected((prev) => {
      if (question.multi_select) {
        return prev.includes(label) ? prev.filter((x) => x !== label) : [...prev, label];
      }
      return prev[0] === label ? [] : [label];
    });
    // 单选模式下"选选项"与"自由输入"互斥，后端会拒绝两者并存的提交
    if (!question.multi_select) setCustom('');
  };

  const onCustom = (value: string) => {
    setCustom(value);
    setError('');
    if (!question.multi_select && value.trim()) setSelected([]);
  };

  const submit = (skip: boolean) => {
    setSubmitting(true);
    void invoke('coding_respond_question', {
      questionId: question.question_id,
      answer: { selected: skip ? [] : selected, custom: custom.trim() || null },
    })
      .then(onDone)
      .catch((e) => {
        setError(typeof e === 'string' ? e : String(e));
        setSubmitting(false);
      });
  };

  const canSubmit = selected.length > 0 || custom.trim().length > 0;

  return (
    <div className="codex-ask-card">
      <div className="codex-ask-head">
        <HelpCircle size={13} />
        <span>{t('mind_inspector.code_ask_title')}</span>
        {question.multi_select ? <span className="codex-ask-multi">{t('mind_inspector.code_multi_select')}</span> : null}
      </div>
      <div className="codex-ask-question">{question.question}</div>
      {question.context ? <div className="codex-ask-context">{question.context}</div> : null}
      <div className="codex-ask-options">
        {question.options.map((opt) => (
          <button
            key={opt.label}
            type="button"
            className={`codex-ask-option ${selected.includes(opt.label) ? 'active' : ''}`}
            onClick={() => toggle(opt.label)}
          >
            <span className="codex-ask-option-label">{opt.label}</span>
            {opt.description ? <span className="codex-ask-option-desc">{opt.description}</span> : null}
          </button>
        ))}
      </div>
      <input
        value={custom}
        onChange={(e) => onCustom(e.target.value)}
        placeholder={t('mind_inspector.code_ask_custom')}
        className="codex-ask-custom"
      />
      {error ? <div className="codex-ask-error">{error}</div> : null}
      <div className="codex-ask-actions">
        <button
          type="button"
          className="codex-ask-submit"
          disabled={submitting || !canSubmit}
          onClick={() => submit(false)}
        >
          {t('mind_inspector.code_ask_submit')}
        </button>
        <button
          type="button"
          className="codex-ask-skip"
          disabled={submitting}
          onClick={() => submit(true)}
        >
          {t('mind_inspector.code_ask_skip')}
        </button>
      </div>
    </div>
  );
};

function useSessionFlags(key: string) {
  const [flags, setFlags] = useState<Set<string>>(() => {
    try {
      const stored = JSON.parse(localStorage.getItem(key) || '[]');
      return new Set<string>(Array.isArray(stored) ? stored.filter(id => typeof id === 'string') : []);
    } catch { return new Set<string>(); }
  });
  useEffect(() => {
    try { localStorage.setItem(key, JSON.stringify([...flags])); } catch { /* Keep in-memory flags available. */ }
  }, [flags, key]);
  return [flags, setFlags] as const;
}

const CodeAgentPage: React.FC = () => {
  const [initialSnapshot] = useState(readWorkbenchSnapshot);
  const { t, i18n } = useTranslation();
  /** 工作智能体挂起中的提问；非空时在输入区上方显示待答卡片。 */
  const [ask, setAsk] = useState<WorkQuestionRequest | null>(null);
  const [subagents, setSubagents] = useState(new Map<string, SubagentRun>());
  const [sessions, setSessions] = useState<CodingSession[]>([]);
  const sessionRefresh = useRef(0);
  const deletedSessionIds = useRef(new Set<string>());
  const sessionSelection = useRef(0);
  const [activeId, setActiveId] = useState<string | null>(null);
  const workTasks = useWorkTasks(activeId);
  const bgJobs = workTasks.items.filter(task => task.bucket === 'in_progress').length;
  const subagent = useMemo(() => [...subagents.values()].filter(run => run.sessionId === activeId)
    .sort((a, b) => b.depth - a.depth)[0], [activeId, subagents]);
  /**
   * 预备会话：点「新会话」后、首条消息发出前的那个「待创建」会话。
   *
   * `null` = 还没有预备会话；`''` = 预备会话（用自己的默认工作区）；
   * 其它字符串 = 预备会话 + 本次指定的目录。
   *
   * 它**不落库**（侧边栏不会出现一条「未命名」），但草稿要留着——切到别的会话
   * 再点「新会话」能接着写。首条消息发出、会话转正后清掉。
   */
  const [draftWorkspace, setDraftWorkspace] = useState(initialSnapshot.draftWorkspace);
  const [draftIsolated, setDraftIsolated] = useState(initialSnapshot.draftIsolated);
  const [draftBranch, setDraftBranch] = useState(initialSnapshot.draftBranch);
  const [draftPermission, setDraftPermission] = useState(initialSnapshot.draftPermission);
  const [draftReasoning, setDraftReasoning] = useState(initialSnapshot.draftReasoning);
  const [restoring, setRestoring] = useState(true);
  const initialView = initialSnapshot.activeId ?? draftViewKey(initialSnapshot.draftWorkspace);
  const draftKey = draftViewKey(draftWorkspace);
  const [projectSettings] = useState(() => new Map<string, DraftSettings>(
    initialSnapshot.composers.flatMap(entry => entry.settings ? [[entry.id, entry.settings] as const] : [])));
  const viewKeyRef = useRef(initialView);
  const [savedDrafts] = useState(() => new Map<string, ComposerDraft>(
    initialSnapshot.composers.map(entry => [entry.id, { text: entry.text, refs: entry.refs, images: [] }])));
  const viewDraftsRef = useRef(savedDrafts);
  const [draftRevision, bumpDraftRevision] = useState(0);
  const composerDraftRef = useRef<ComposerDraft>({ text: initialSnapshot.input, images: [], refs: [] });
  const pendingAttachments = useRef(new Map<string, number>());
  const submitting = useRef(new Set<string>());
  const pendingFirstMessages = useRef(new Set<string>());
  const queuing = useRef(new Set<string>());
  const [failedDrafts, setFailedDrafts] = useState<Record<string, ComposerDraft>>({});
  const permissionChangeQueue = useRef(new Map<string, Promise<unknown>>());
  const navigation = useNavigation();
  const workPageActive = !navigation || navigation.activePage === 'code';
  const todoPlan = navigation?.pageParams.todoPlan;
  const requestedSession = typeof navigation?.pageParams.workSessionId === 'string' ? navigation.pageParams.workSessionId : undefined;
  const requestedSessionRef = useRef(requestedSession);
  requestedSessionRef.current = requestedSession;
  const [messages, setMessages] = useState<CodingMessage[]>([]);
  const [running, setRunning] = useState(false);
  const [summarizing, setSummarizing] = useState(false);
  useEffect(() => { setSummarizing(false); }, [activeId]);
  useEffect(() => { if (!running) setSummarizing(false); }, [running]);
  const [input, setInput] = useState(savedDrafts.get(initialView)?.text ?? initialSnapshot.input);
  const [nextStepSuggestions, setNextStepSuggestions] = useState<Record<string, string>>({});
  const dismissedSuggestionsRef = useRef<Map<string, string>>(new Map());
  const [creating, setCreating] = useState(false);

  // 页内错误提示：memory 窗口不承载 ToastWindow，跨窗口 toast 事件可能丢失，
  // 工作页的错误统一在此处内联展示，不再依赖 toast 窗口。
  const [pageError, setPageError] = useState<string | null>(null);
  const pageErrorTimerRef = useRef<number | null>(null);
  const notifyError = useCallback((msg: string) => {
    setPageError(msg);
    if (pageErrorTimerRef.current) window.clearTimeout(pageErrorTimerRef.current);
    pageErrorTimerRef.current = window.setTimeout(() => setPageError(null), 8000);
  }, []);
  const [thinking, setThinking] = useState(false);
  const [thinkingText, setThinkingText] = useState('');
  /** 正在自动压缩上下文：仅在 thinking 期间有意义，用于把「正在思考」换成「正在压缩上下文」 */
  const [compacting, setCompacting] = useState(false);
  const [streamingText, setStreamingText] = useState('');
  const [permission, setPermission] = useState<string>('workspace_write');
  const [modelName, setModelName] = useState('');
  /** 无工作模型却尝试发送时置位，高亮模型下拉框引导去配置。 */
  const [modelHighlight, setModelHighlight] = useState(false);
  // 高亮若干秒后自动熄灭，避免脉动动画无限持续
  useEffect(() => {
    if (!modelHighlight) return;
    const id = window.setTimeout(() => setModelHighlight(false), 8000);
    return () => window.clearTimeout(id);
  }, [modelHighlight]);
  const [modelSettingsBusy, setModelSettingsBusy] = useState(false);
  const reasoningChanges = useRef(Promise.resolve());
  const [reasoningLevel, setReasoningLevel] = useState(initialSnapshot.draftReasoning);
  const [slashOpen, setSlashOpen] = useState(false);
  const [slashSelected, setSlashSelected] = useState(0);
  const slashTrigger = useRef<HTMLButtonElement>(null);
  const modelTrigger = useRef<HTMLButtonElement>(null);
  const closeSlash = useCallback(() => setSlashOpen(false), []);
  const [draftRefs, setDraftRefs] = useState<{ path: string; label: string }[]>(() =>
    savedDrafts.get(initialView)?.refs ?? []);
  // 单条消息级反馈（下标 → "up" / "down"）
  const [pendingFeedback, setPendingFeedback] = useState<Record<string, string>>({});
  const feedbackRequests = useRef(new Set<string>());
  const [stats, setStats] = useState<CodingStats | null>(null);
  const [deliverables, setDeliverables] = useState<string[]>([]);
  const [artifactVersions, setArtifactVersions] = useState<WorkArtifact[]>([]);
  const [workDeliveries, setWorkDeliveries] = useState<WorkDelivery[]>([]);
  const [workViewSessionId, setWorkViewSessionId] = useState<string | null>(null);
  const [artifactCodeCopied, setArtifactCodeCopied] = useState<string | null>(null);
  const [pendingApprovals, setPendingApprovals] = useState<WorkSessionUpdate['pending_approvals']>([]);
  const [approvalRechecks, setApprovalRechecks] = useState<NonNullable<WorkSessionUpdate['interrupted_approvals']>>([]);
  const [approvalReview, setApprovalReview] = useState<WorkApproval | null>(null);
  const [openingApproval, setOpeningApproval] = useState<number | null>(null);
  const autoOpenedApprovals = useRef(new Map<string, number>());
  const workView = useRef<{ id: string; selection: number; cursor?: string; messages: CodingMessage[]; busy: boolean; again: boolean } | null>(null);
  const resultDurations = useRef(new Map<string, number>());
  const pendingInputs = useWorkInputQueue(activeId);
  const queue = pendingInputs.queue.items;
  const resumeStartedAtRef = useRef<number | null>(null);
  const [turnStart, setTurnStart] = useState<number | null>(null);
  const [stoppedTurns, setStoppedTurns] = useState<Record<string, number>>({});
  const [turnOutput, setTurnOutput] = useState({ tokens: 0, estimated: true });
  const confirmedOutputRef = useRef(0);
  const streamedEstimateRef = useRef(0);
  const [atBottom, setAtBottom] = useState(true);
  const atBottomRef = useRef(true);
  // 工具轮次预算耗尽：任务被硬停止后，弹出去向选择条（继续 / 补充说明后继续 / 停止）
  const [budgetStopped, setBudgetStopped] = useState(false);
  const [budgetHint, setBudgetHint] = useState(false);

  // 左右侧边栏收纳与宽度
  const [initialLayout] = useState(savedLayout);
  const [leftCollapsed, setLeftCollapsed] = useState(initialLayout.leftCollapsed);
  const [rightCollapsed, setRightCollapsed] = useState(initialLayout.rightCollapsed);
  const [leftWidth, setLeftWidth] = useState(initialLayout.leftWidth);
  const [rightWidth, setRightWidth] = useState(initialLayout.rightWidth);
  const [focusMode, setFocusMode] = useState(initialLayout.focus);
  const [rootWidth, setRootWidth] = useState(() => window.innerWidth - 16);
  const [leftDrawerOpen, setLeftDrawerOpen] = useState(false);
  const [previewFullView, setPreviewFullView] = useState(initialSnapshot.previewFullView);
  const normalLayout = workbenchLayout(rootWidth, leftWidth, rightWidth, leftCollapsed, rightCollapsed, focusMode);
  const layout = previewFullView ? { ...normalLayout, rightCollapsed: false, rightDrawer: false } : normalLayout;
  const leftDrawer = layout.autoLeft && leftDrawerOpen && !focusMode;
  const [leftPeekOpen, setLeftPeekOpen] = useState(false);
  const leftPeekTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const leftPeekAvailable = layout.leftCollapsed && !leftDrawer;
  const leftPeekVisible = leftPeekAvailable && leftPeekOpen;
  const shownLeftCollapsed = layout.leftCollapsed && !leftDrawer && !leftPeekVisible;
  const cancelLeftPeekClose = useCallback(() => {
    if (leftPeekTimer.current !== null) clearTimeout(leftPeekTimer.current);
    leftPeekTimer.current = null;
  }, []);
  const openLeftPeek = useCallback(() => {
    cancelLeftPeekClose();
    if (leftPeekAvailable) setLeftPeekOpen(true);
  }, [cancelLeftPeekClose, leftPeekAvailable]);
  const closeLeftPeekLater = useCallback(() => {
    cancelLeftPeekClose();
    leftPeekTimer.current = setTimeout(() => {
      setLeftPeekOpen(false);
      leftPeekTimer.current = null;
    }, 180);
  }, [cancelLeftPeekClose]);
  useEffect(() => {
    if (!leftPeekAvailable) {
      cancelLeftPeekClose();
      setLeftPeekOpen(false);
    }
  }, [leftPeekAvailable, cancelLeftPeekClose]);
  useEffect(() => cancelLeftPeekClose, [cancelLeftPeekClose]);
  /** 工作区根节点：右侧栏拖动上限要按它的实际宽度算（窗口尺寸可变，不能写死） */
  const rootRef = useRef<HTMLDivElement | null>(null);
  useLayoutEffect(() => {
    const root = rootRef.current;
    if (!root) return;
    const measure = () => setRootWidth(root.clientWidth);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(root);
    return () => observer.disconnect();
  }, []);
  const toggleLeftSidebar = useCallback(() => {
    cancelLeftPeekClose();
    setLeftPeekOpen(false);
    setFocusMode(false);
    if (layout.autoLeft) { setRightCollapsed(true); setLeftDrawerOpen((open) => !open); }
    else setLeftCollapsed((collapsed) => !collapsed);
  }, [layout.autoLeft, cancelLeftPeekClose]);
  useEffect(() => { setLeftDrawerOpen(false); }, [activeId]);
  useEffect(() => {
    if (!workPageActive || (!layout.rightDrawer && !leftDrawer)) return;
    const previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const panel = rootRef.current?.querySelector<HTMLElement>(leftDrawer ? '.codex-sidebar.drawer' : '.codex-inspector.drawer');
    Array.from(panel?.querySelectorAll<HTMLElement>('button, select, [tabindex="0"]') || []).find((element) => element.getClientRects().length > 0)?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (document.querySelector('.codex-summary-overlay, .change-review-wide-dialog, .mind-confirm-backdrop')) return;
      if (event.key === 'Tab' && panel) {
        const controls = Array.from(panel.querySelectorAll<HTMLElement>('button:not(:disabled), select, input, textarea, [tabindex="0"]')).filter((element) => element.getClientRects().length > 0 && getComputedStyle(element).visibility !== 'hidden');
        const first = controls[0];
        const last = controls[controls.length - 1];
        if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus(); }
        else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus(); }
      }
      if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing) return;
      setLeftDrawerOpen(false);
      if (layout.rightDrawer) setRightCollapsed(true);
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      if (previousFocus?.isConnected && !previousFocus.closest('[inert]')) previousFocus.focus();
    };
  }, [layout.rightDrawer, leftDrawer, workPageActive]);
  const resizeRef = useRef<{ side: 'left' | 'right'; startX: number; startWidth: number; maxWidth: number } | null>(null);
  /**
   * 正在拖拽调宽的那一侧。
   *
   * 宽度过渡是给「收起 / 呼出」用的；拖拽期间必须关掉，否则每一帧的目标宽度都被
   * 0.32s 缓动拖住，手感会变成「橡皮筋追鼠标」。用 state 而非 ref：它要驱动 class
   * 变化、必须触发重渲染（只在按下 / 松开各变一次，开销可忽略）。
   */
  const [resizing, setResizing] = useState<'left' | 'right' | null>(null);
  useEffect(() => {
    if (resizing) return;
    try {
      localStorage.setItem(LAYOUT_STORAGE_KEY, JSON.stringify({ leftCollapsed, rightCollapsed, leftWidth, rightWidth, focus: focusMode }));
    } catch { /* Layout still works without storage. */ }
  }, [leftCollapsed, rightCollapsed, leftWidth, rightWidth, focusMode, resizing]);


  /**
   * 置顶摘要（主工作区右侧信息列）的显隐。
   *
   * 面板默认开着——它的价值就是「不主动看也在」，关掉是用户为了腾视野做的主动选择，
   * 所以默认值必须与「上次关过」区分开：只有显式存过 '0' 才默认收起。
   * 落盘跨会话记住，省得每次进工作页都要再关一遍。
   */
  const [pinnedVisible, setPinnedVisible] = useState<boolean>(() => {
    try {
      return localStorage.getItem(`${PINNED_VISIBLE_KEY}.v2`) === '1';
    } catch {
      return false;
    }
  });
  const [gitRevision, setGitRevision] = useState(0);
  const [pinnedDrawer, setPinnedDrawer] = useState(false);
  const togglePinnedInline = useCallback(() => {
    setPinnedVisible((prev) => {
      const next = !prev;
      try {
        localStorage.setItem(`${PINNED_VISIBLE_KEY}.v2`, next ? '1' : '0');
      } catch {
        /* 存不下不影响本次会话内的开关 */
      }
      return next;
    });
  }, []);

  /**
   * 主工作区「顶栏以下那条横向带」的实测宽度（不含顶栏）。
   *
   * 置顶摘要的宽度要靠它算——面板占多宽 = 对话区少多宽，所以必须知道总共有多少
   * 可分配。窗口被拖窄时 ResizeObserver 会重算，面板跟着收，而不是把对话区挤到
   * 没法读。
   */
  const mainBodyRef = useRef<HTMLDivElement | null>(null);
  const [mainBodyW, setMainBodyW] = useState(0);
  const pinnedAvailable = !focusMode && mainBodyW >= CHAT_MIN_W + PINNED_W_MIN + PINNED_GAP_W;
  const shownPinned = pinnedVisible && pinnedAvailable;
  const summaryOpen = shownPinned || pinnedDrawer;
  const openPinnedSummary = () => {
    if (pinnedAvailable && !layout.rightDrawer) {
      if (!shownPinned) togglePinnedInline();
    } else setPinnedDrawer(true);
  };
  const togglePinnedSummary = () => {
    if (pinnedDrawer) setPinnedDrawer(false);
    else if (shownPinned) togglePinnedInline();
    else openPinnedSummary();
  };
  const drawerRef = useRef<HTMLDivElement>(null);
  useEffect(() => { setPinnedDrawer(false); }, [activeId, workPageActive, draftWorkspace]);
  useEffect(() => {
    if (!pinnedDrawer) return;
    const origin = document.activeElement;
    drawerRef.current?.querySelector('button')?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      if (event.key === 'Escape') { event.preventDefault(); setPinnedDrawer(false); }
      if (event.key !== 'Tab') return;
      const controls = Array.from(drawerRef.current?.querySelectorAll<HTMLElement>(
        'button:not(:disabled),input:not(:disabled),select:not(:disabled),textarea:not(:disabled),[tabindex="0"]'
      ) ?? []).filter(el => el.getClientRects().length);
      const first = controls[0], last = controls[controls.length - 1];
      if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus(); }
      else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus(); }
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      if (origin instanceof HTMLElement && origin.isConnected) origin.focus();
    };
  }, [pinnedDrawer]);

  /**
   * 对话区滚动条的实测宽度。
   *
   * 滚动条长在 `.codex-chat` 的右边缘，而置顶摘要要贴在它**左边**（用户要求
   * 「滑动条在卡片右侧」），所以面板的 `right` 必须正好等于这条滚动条的宽度。
   * 不写死数值：宽度由 `::-webkit-scrollbar { width: 12px }` 决定，但**只有
   * 不声明 `scrollbar-width` 时才生效**（一声明 Chromium 就改用原生滚动条，
   * 宽度会跳到 15px 左右），还会随 DPI / 系统设置变。配合 `.codex-chat` 的
   * `scrollbar-gutter: stable`（无论有没有溢出都预留），这个差值恒等于滚动条宽度。
   */
  const [scrollbarW, setScrollbarW] = useState(0);

  useLayoutEffect(() => {
    const el = mainBodyRef.current;
    if (!el) return;
    // 首帧同步量一次：等 ResizeObserver 的异步回调，初始那次宽度变化会被当成
    // 「收起 → 展开」播一遍动画，进页面就闪一下。
    const measure = () => {
      setMainBodyW(el.clientWidth);
      const chat = scrollRef.current;
      if (chat) setScrollbarW(chat.offsetWidth - chat.clientWidth);
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  /** 置顶摘要展开时的实际宽度：先满足对话区的最小可用宽度，剩下的才给面板 */
  const pinnedWidth = useMemo(() => {
    if (mainBodyW <= 0) return PINNED_W_IDEAL;
    const spare = mainBodyW - CHAT_MIN_W - PINNED_GAP_W;
    return Math.max(PINNED_W_MIN, Math.min(PINNED_W_IDEAL, spare));
  }, [mainBodyW]);

  // 会话列表视图
  const sessionView = 'workspace' as const;
  const sessionSort = 'recent' as const;
  const [sessionSearchOpen, setSessionSearchOpen] = useState(false);
  const [workspaceTitles, setWorkspaceTitles] = useState<Record<string, string>>({});
  const [workspaceTreeOpen, setWorkspaceTreeOpen] = useState(initialSnapshot.workspaceTreeOpen);
  const [renamingWorkspace, setRenamingWorkspace] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const [sessionMenu, setSessionMenu] = useState<{ id: string; x: number; y: number } | null>(null);
  const [renameSessionId, setRenameSessionId] = useState<string | null>(null);
  const [renameSessionDraft, setRenameSessionDraft] = useState('');
  const [deleteSessionId, setDeleteSessionId] = useState<string | null>(null);
  const [pinnedSessions, setPinnedSessions] = useSessionFlags('vivian.workbench.pinned.v1');
  const [unreadSessions, setUnreadSessions] = useSessionFlags('vivian.workbench.unread.v1');
  const [projectControllers, setProjectControllers] = useState<Record<string, string[]>>({});
  const refreshProjectPermissions = useCallback(async () => {
    try {
      const entries = await invoke<Array<{ workspace_key: string; controllers: Record<string, unknown> }>>('coding_list_project_permissions');
      const next: Record<string, string[]> = {};
      for (const entry of entries ?? []) {
        if (entry?.workspace_key) {
          next[entry.workspace_key] = Object.keys(entry.controllers ?? {}).sort();
        }
      }
      setProjectControllers(next);
    } catch {
      // ignore if backend not ready
    }
  }, []);
  const toggleProjectCompanion = useCallback(async (workspacePath: string, charId: string, allowed: boolean) => {
    try {
      const controllers = await invoke<string[]>('coding_set_project_companion_access', {
        workspacePath,
        charId,
        allowed,
      });
      const key = workspacePath.trim().replace(/[\\/]+$/, '').replace(/\//g, '\\').toLowerCase();
      setProjectControllers(prev => ({ ...prev, [key]: controllers }));
    } catch (error) {
      notifyError(String(error));
    }
  }, [notifyError]);
  useEffect(() => {
    void refreshProjectPermissions();
    let disposed = false;
    const unsubs: Array<() => void> = [];
    for (const event of ['work:project_permissions_changed', 'work:delegated']) {
      void listen(event, () => { void refreshProjectPermissions(); }).then(u => {
        if (disposed) u(); else unsubs.push(u);
      }).catch(() => {});
    }
    return () => { disposed = true; unsubs.forEach(u => u()); };
  }, [refreshProjectPermissions]);
  useEffect(() => {
    if (activeId) setUnreadSessions(current => {
      if (!current.has(activeId)) return current;
      const next = new Set(current); next.delete(activeId); return next;
    });
  }, [activeId, setUnreadSessions]);

  /** 设置里配置的默认工作区：新建任务直接建到这里，不再强制弹目录选择框。空串表示未设置。 */
  const [defaultWorkspace, setDefaultWorkspace] = useState('');
  /** 左侧「新会话」按钮旁下拉菜单（默认工作区 / 手动选目录）的开关。 */
  const [newMenuOpen, setNewMenuOpen] = useState(false);
  const newMenuRef = useRef<HTMLDivElement | null>(null);

  // 右侧检查器：概览 / 工作流 / 页面 / 变更；页面内并列网页、文件和终端页签。
  const [rightTab, setRightTab] = useState<WorkbenchSnapshot['rightTab']>(initialSnapshot.rightTab);
  useEffect(() => {
    if (navigation?.pageParams.browserRequest) { setRightTab('browser'); setRightCollapsed(false); setFocusMode(false); setLeftDrawerOpen(false); }
  }, [navigation?.pageParams.browserRequest]);
  const [workflowView, setWorkflowView] = useState<WorkbenchSnapshot['workflowView']>(initialSnapshot.workflowView);
  useEffect(() => {
    if (!['preview', 'browser', 'terminal'].includes(rightTab)) setPreviewFullView(false);
  }, [rightTab]);
  const [termTabs, setTermTabs] = useState<{ id: string; label: string; workingDirectory: string; ownerSessionId: string }[]>([]);
  const [selectedTerminals, setSelectedTerminals] = useState<Record<string, string>>({});
  const termTabCounter = useRef(0);
  // 横向页签栏滚轮左右滑动
  const inspectorTabsRef = useWheelHorizontalScroll<HTMLDivElement>();
  const termTabsRef = useWheelHorizontalScroll<HTMLDivElement>();
  const [newPageRequest, setNewPageRequest] = useState(0);
  const [browserTabHost, setBrowserTabHost] = useState<HTMLDivElement | null>(null);
  const [previewTabHost, setPreviewTabHost] = useState<HTMLDivElement | null>(null);
  const pageGroup = ['browser', 'preview', 'terminal'].includes(rightTab);
  const pagesOpened = useRef(pageGroup);
  if (pageGroup) pagesOpened.current = true;
  const lastPage = useRef<'browser' | 'preview' | 'terminal'>('browser');
  if (pageGroup) lastPage.current = rightTab as typeof lastPage.current;
  const activateBrowser = useCallback(() => setRightTab('browser'), []);

  // 预览：多页签（无上限）打开的文件
  const [previewTabs, setPreviewTabs] = useState<{ path: string; key: string }[]>(initialSnapshot.previewTabs);
  const [activePreview, setActivePreview] = useState<string | null>(initialSnapshot.activePreview);
  const [previewTarget, setPreviewTarget] = useState<{ path: string; line: number; revision: number } | null>(null);
  const previewCounter = useRef(initialSnapshot.previewTabs.length);
  const previewViews = useRef(new Map<string, { tabs: typeof previewTabs; selected: string | null }>());
  const previewOwner = useRef(initialView);
  const previewState = useRef({ tabs: previewTabs, selected: activePreview });
  previewState.current = { tabs: previewTabs, selected: activePreview };
  const switchPreview = useCallback((key: string) => {
    if (key === previewOwner.current) return;
    previewViews.current.set(previewOwner.current, previewState.current);
    previewOwner.current = key;
    const state = previewViews.current.get(key);
    setPreviewTabs(state?.tabs ?? []);
    setActivePreview(state?.selected ?? null);
    setPreviewTarget(null);
  }, []);
  useLayoutEffect(() => {
    if (!pageGroup) return;
    const frame = requestAnimationFrame(() => {
      if (termTabsRef.current) revealWorkbenchTab(termTabsRef.current);
    });
    return () => cancelAnimationFrame(frame);
  }, [rightTab, activePreview, selectedTerminals, pageGroup, termTabsRef]);


  /** 打开一个文件到预览页：已开则切换过去，未开则新增页签。 */
  const openPreview = useCallback((path: string, line?: number) => {
    if (!path) return;
    setPreviewTarget(line && line > 0 ? { path, line, revision: Date.now() } : null);
    setPreviewTabs((prev) => {
      if (prev.some((t) => t.path === path)) {
        setActivePreview(path);
        return prev;
      }
      previewCounter.current += 1;
      setActivePreview(path);
      return [...prev, { path, key: `pv-${previewCounter.current}` }];
    });
    setRightTab('preview');
    setFocusMode(false);
    setLeftDrawerOpen(false);
    setRightCollapsed(false);
  }, []);

  /** 关闭一个预览页签；关闭最后一个时回到空态。 */
  const closePreview = useCallback((path: string) => {
    setPreviewTabs((prev) => {
      const next = prev.filter((t) => t.path !== path);
      if (activePreview === path) {
        setActivePreview(next.length > 0 ? next[next.length - 1].path : null);
      }
      return next;
    });
  }, [activePreview]);

  /** 关闭全部预览页签（页签右键菜单「关闭所有标签页」）。 */
  const closeAllPreview = useCallback(() => {
    setPreviewTabs([]);
    setActivePreview(null);
    setPreviewTarget(null);
  }, []);

  const [draftImages, setDraftImages] = useState<DraftAttachment[]>([]);
  const [dragActive, setDragActive] = useState(false);
  const [lightbox, setLightbox] = useState<{ src: string; alt: string; origin?: HTMLButtonElement } | null>(null);

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<ComposerEditorHandle | null>(null);
  /** 输入区外层容器：斜杠 / @-mention 菜单以它定位（富文本编辑器拿不到 textarea 的 rect） */
  const composerRef = useRef<HTMLDivElement | null>(null);

  /**
   * 预览页「添加到对话」：把选中的文字插进下方输入框。
   *
   * 走 composer 自己的 `insertText`，所以插进去的内容仍然可编辑、可撤销，
   * 也不会产生任何会话记录 —— 用户还没点发送。
   */
  const handleAddPreviewSelectionToChat = useCallback((text: string) => {
    if (!text.trim()) return;
    inputRef.current?.insertText(text);
    inputRef.current?.focus();
  }, []);

  const activeIdRef = useRef<string | null>(null);
  activeIdRef.current = activeId;
  const runningRef = useRef(false);
  runningRef.current = running;

  // 上报当前激活会话：工作智能体卡在等用户拍板时，后端靠它判断用户看得见的
  // 是哪一条提问。只有工作页会挂载本组件，所以离开工作页后由 MindInspector
  // 的页签上报接管判定（nav ≠ code 时后端直接当作"看不见"）。
  useEffect(() => {
    reportInspectorSession(activeId);
  }, [activeId]);

  // 语音输入：录音状态 + ASR 累积（partial 尾部替换 / final 追加）
  const [voiceRecording, setVoiceRecording] = useState(false);
  const voiceRecordingRef = useRef(false);
  voiceRecordingRef.current = voiceRecording;
  const asrPartialRef = useRef('');
  const asrOwnerRef = useRef<string | null>(null);
  const asrGeneration = useRef(0);
  const voiceBusy = useRef(false);
  // 本次录音开始时输入框已有文本长度（润色只处理 ASR 追加的尾部）
  const asrBaseLenRef = useRef(0);

  const activeSession = sessions.find((s) => s.session_id === activeId) ?? null;
  const { shelf, cardRef, prepareLanding, resetSnow, landing } = useComposerLanding(activeId, workPageActive);
  // Session creation and the first message can arrive in separate updates.
  const isEmptyChat = !activeSession || (!landing && messages.length === 0);
  /**
   * 草稿态的目标目录，直接供展示用：指定了目录就用它，用默认工作区（''）就回落到
   * 配置里的默认目录。没有草稿时是空串——调用方据此保留"未选择工作区"的原义。
   */
  const draftDirectory = !activeId ? (draftWorkspace || defaultWorkspace || '') : '';
  composerDraftRef.current = { text: input, images: draftImages, refs: draftRefs };
  const composerSettings = useMemo(() => ({ isolated: draftIsolated, branch: draftBranch, permission: draftPermission, reasoning: draftReasoning }),
    [draftIsolated, draftBranch, draftPermission, draftReasoning]);
  const settingsRef = useRef(composerSettings);
  settingsRef.current = composerSettings;
  const failedRef = useRef(failedDrafts);
  failedRef.current = failedDrafts;
  const imageSignature = useRef('[]');
  const snapshotError = useRef(false);
  const snapshotRef = useRef<WorkbenchSnapshot>(initialSnapshot);
  snapshotRef.current = {
    activeId, input, draftActive: !activeId, draftWorkspace, draftIsolated, draftBranch, draftPermission,
    draftReasoning, composers: [], rightTab, workflowView, previewTabs, activePreview, previewFullView,
    sessionView, sessionSort, workspaceTreeOpen, scroll: snapshotRef.current.scroll,
  };
  const saveSnapshot = useCallback(() => {
    if (restoring) return;
    const all = new Map(viewDraftsRef.current);
    all.set(viewKeyRef.current, composerDraftRef.current);
    projectSettings.set(draftViewKey(snapshotRef.current.draftWorkspace), settingsRef.current);
    const files = new Map<string, File>();
    for (const id of Object.keys(failedRef.current)) {
      if (!all.has(id)) all.set(id, { text: '', images: [], refs: [] });
    }
    snapshotRef.current.composers = [...all].flatMap(([id, draft]) => {
      const failed = failedRef.current[id];
      if (deletedSessionIds.current.has(id) || (!draft.text && !draft.refs.length && !draft.images.length && !failed)) return [];
      return [{ id, ...snapshotContent(id, draft, files), settings: projectSettings.get(id),
        failed: failed ? snapshotContent(id, failed, files) : undefined }];
    });
    const scroll = { ...snapshotRef.current.scroll };
    for (const selector of SNAPSHOT_SCROLL_SELECTORS) {
      const node = rootRef.current?.querySelector<HTMLElement>(selector);
      if (node) scroll[selector] = node.scrollTop;
    }
    snapshotRef.current.scroll = scroll;
    try {
      localStorage.setItem(WORKBENCH_SNAPSHOT_KEY, JSON.stringify(snapshotRef.current));
      snapshotError.current = false;
    } catch {
      if (!snapshotError.current) notifyError(t('workbench.draftFull'));
      snapshotError.current = true;
      return;
    }
    const signature = JSON.stringify([...files.keys()].sort());
    if (signature === imageSignature.current) return;
    imageSignature.current = signature;
    void saveDraftImages(files).catch(() => {
      if (imageSignature.current !== signature) return;
      imageSignature.current = '';
      notifyError(t('workbench.draftImageError'));
    });
  }, [restoring, projectSettings, notifyError, t]);
  useEffect(() => {
    saveSnapshot();
  }, [activeId, input, draftRefs, draftImages, draftRevision, failedDrafts, draftWorkspace, draftIsolated, draftBranch, draftPermission,
    draftReasoning, rightTab, workflowView, previewTabs, activePreview, previewFullView, sessionView,
    sessionSort, workspaceTreeOpen, saveSnapshot]);
  const scrollSaveTimer = useRef<number>();
  const scheduleScrollSave = useCallback(() => {
    window.clearTimeout(scrollSaveTimer.current);
    scrollSaveTimer.current = window.setTimeout(saveSnapshot, 180);
  }, [saveSnapshot]);
  useLayoutEffect(() => {
    window.addEventListener('pagehide', saveSnapshot);
    return () => {
      window.clearTimeout(scrollSaveTimer.current);
      saveSnapshot();
      window.removeEventListener('pagehide', saveSnapshot);
    };
  }, [saveSnapshot]);
  const snapshotRestoredRef = useRef(false);
  useEffect(() => {
    if (!activeSession || snapshotRestoredRef.current) return;
    snapshotRestoredRef.current = true;
    if (activeId !== initialSnapshot.activeId || requestedSession) return;
    const pending = new Map(Object.entries(initialSnapshot.scroll));
    if (pending.has('.codex-chat')) atBottomRef.current = false;
    const restore = () => {
      for (const [selector, top] of pending) {
        const node = rootRef.current?.querySelector<HTMLElement>(selector);
        if (!node) continue;
        // Preview file content arrives asynchronously; wait for its scrollable content.
        if (top > 0 && node.scrollHeight <= node.clientHeight) continue;
        node.scrollTop = top;
        pending.delete(selector);
      }
    };
    restore();
    const observer = new MutationObserver(restore);
    if (rootRef.current) observer.observe(rootRef.current, { childList: true, subtree: true });
    const timer = window.setTimeout(() => observer.disconnect(), 10000);
    return () => { observer.disconnect(); window.clearTimeout(timer); };
  }, [activeId, Boolean(activeSession), initialSnapshot, requestedSession]);

  /** markdown 回复里的文件链接：相对路径按会话工作区补全后送预览面板 */
  const openFileFromMarkdown = useCallback((path: string, line?: number) => {
    openPreview(resolveWorkspacePath(path, activeSession?.working_directory), line);
  }, [openPreview, activeSession?.working_directory]);

  const mdFileCtx = useMemo(() => ({ onOpenFile: openFileFromMarkdown }), [openFileFromMarkdown]);

  // 产物列表跟随活动会话；运行中由 coding:deliverable 事件增量追加
  useEffect(() => {
    setDeliverables(activeSession?.deliverables ?? []);
  }, [activeSession]);

  const msgFeedback = activeSession?.message_feedback ?? {};

  // 宿主记录的本轮改动清单（消息下标 → 改动项），跟随活动会话
  const msgChanges = activeSession?.message_changes;
  const [turnRequest, setTurnRequest] = useState<{ owner: string | null; index: number; serial: number }>();
  const requestedTurn = turnRequest?.owner === activeId ? turnRequest : undefined;
  const reviewIndex = useMemo(() => requestedTurn?.index
    ?? Object.keys(msgChanges ?? {}).reduce((latest, key) => Math.max(latest, Number(key)), -1),
    [msgChanges, requestedTurn]);
  const reviewFiles = msgChanges?.[reviewIndex];
  const reviewStamp = messages[reviewIndex]?.timestamp;
  const reviewTurn = useMemo<TurnReview | undefined>(() => {
    if (!reviewFiles?.length) return;
    const label = reviewStamp ? new Date(reviewStamp).toLocaleString(i18n.language) : '#' + (reviewIndex + 1);
    return { label, files: reviewFiles };
  }, [reviewFiles, reviewStamp, reviewIndex, i18n.language]);
  useEffect(() => {
    if (rightTab !== 'changes' || turnRequest?.owner !== activeId) setTurnRequest(undefined);
  }, [rightTab, activeId, turnRequest]);

  // Keep background terminals mounted, but only expose tabs for this checkout and session.
  const terminalOwner = activeSession?.session_id ?? '';
  const terminalDirectory = activeSession?.working_directory || (!activeId && !draftIsolated ? draftDirectory : '');
  const terminalScope = JSON.stringify([terminalOwner, terminalDirectory]);
  const currentTermTabs = useMemo(() => termTabs.filter(tab =>
    tab.ownerSessionId === terminalOwner && tab.workingDirectory === terminalDirectory),
    [termTabs, terminalOwner, terminalDirectory]);
  const activeTermTab = currentTermTabs.find(tab => tab.id === selectedTerminals[terminalScope])?.id
    ?? currentTermTabs[currentTermTabs.length - 1]?.id ?? null;
  const selectTerminal = useCallback((id: string) => {
    setSelectedTerminals(previous => ({ ...previous, [terminalScope]: id }));
    setRightTab('terminal');
  }, [terminalScope]);

  useEffect(() => {
    if (!restoring && rightTab === 'terminal' && !activeTermTab) {
      setRightTab('overview');
      setPreviewFullView(false);
      lastPage.current = 'browser';
    }
  }, [restoring, rightTab, activeTermTab]);

  const toggleRightSidebar = useCallback(() => {
    setFocusMode(false);
    setLeftDrawerOpen(false);
    setRightCollapsed((v) => !v);
  }, []);

  /**
   * 右侧检查器的拖动上限。
   *
   * 有**两个**边界，取小的那个：
   *   1. 工作区自身宽度减去左侧栏与两条 6px 手柄 —— 再往右拖，aside 只会溢出被
   *      `.workbench-root` 的 overflow:hidden 裁掉，观感上像卡住了，不如提前夹住。
   *   2. 再给中央工作区留出 `WORKSPACE_MIN_W` —— 右栏不能把主区域压得比
   *      「一个默认宽度的左侧栏」还窄（见该常量的说明）。
   *
   * 外层的 `Math.max(260, …)` 是窗口实在太窄时的兜底：那时两条约束都满足不了，
   * 至少保住右栏自己的最小可用宽度（与 `onMove` 里的下限同一个数）。
   */
  const maxRightWidth = useCallback(() => {
    const root = rootRef.current;
    if (!root) return Number.MAX_SAFE_INTEGER;
    const leftOccupied = (layout.leftCollapsed ? 54 : leftWidth) + RESIZE_HANDLE_W * 2;
    return Math.max(260, root.clientWidth - leftOccupied - WORKSPACE_MIN_W);
  }, [layout.leftCollapsed, leftWidth]);

  const startResize = useCallback((e: React.MouseEvent, side: 'left' | 'right') => {
    e.preventDefault();
    e.stopPropagation();
    resizeRef.current = {
      side,
      startX: e.clientX,
      startWidth: side === 'left' ? leftWidth : rightWidth,
      // 上限在按下那一刻定死：拖动期间左侧栏不会变，按当下布局算最直观，
      // 也免得在 mousemove 里读到闭包里的旧值。
      maxWidth: side === 'right' ? maxRightWidth() : Math.max(180, rootWidth - WORKSPACE_MIN_W - RESIZE_HANDLE_W * 2 - (!layout.rightCollapsed && !layout.rightDrawer ? rightWidth : 0)),
    };
    setResizing(side);
  }, [leftWidth, rightWidth, maxRightWidth, rootWidth, layout.rightCollapsed, layout.rightDrawer]);

  useEffect(() => {
    const onMove = (e: MouseEvent) => {
      const r = resizeRef.current;
      if (!r) return;
      if (r.side === 'left') {
        setLeftWidth(Math.max(180, Math.min(460, r.maxWidth, r.startWidth + (e.clientX - r.startX))));
      } else {
        setRightWidth(Math.max(260, Math.min(r.maxWidth, r.startWidth - (e.clientX - r.startX))));
      }
    };
    const onUp = () => {
      resizeRef.current = null;
      setResizing(null);
    };
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
    return () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
    };
  }, []);

  const handleAddTermTab = useCallback(() => {
    if (restoring || !terminalDirectory) {
      notifyError(!activeId && draftIsolated ? t('workbench.terminalAfterSend') : t('workbench.terminalPick'));
      return;
    }
    const id = `term-${Date.now()}-${++termTabCounter.current}`;
    const label = terminalDirectory.split(/[\\/]/).pop() || t('mind_inspector.code_tab_terminal');
    setTermTabs(previous => [...previous, { id, label, workingDirectory: terminalDirectory, ownerSessionId: terminalOwner }]);
    selectTerminal(id);
  }, [terminalDirectory, terminalOwner, selectTerminal, activeId, draftIsolated, restoring, notifyError, t]);

  const handleCloseTermTab = useCallback((id: string) => {
    setTermTabs(previous => previous.filter(tab => tab.id !== id));
    if (currentTermTabs.length === 1 && rightTab === 'terminal') setRightTab('browser');
  }, [currentTermTabs.length, rightTab]);

  // A late attachment or failed send belongs to the originating composer.
  const updateComposer = useCallback((owner: string, change: (draft: ComposerDraft) => ComposerDraft) => {
    if (deletedSessionIds.current.has(owner)) return;
    const visible = owner === viewKeyRef.current;
    const previous = visible ? composerDraftRef.current : viewDraftsRef.current.get(owner);
    const next = change(previous ?? { text: '', images: [], refs: [] });
    if (visible) {
      composerDraftRef.current = next;
      setInput(next.text);
      setDraftImages(next.images);
      setDraftRefs(next.refs);
    } else {
      viewDraftsRef.current.set(owner, next);
      bumpDraftRevision(v => v + 1);
    }
  }, []);

  const addImages = useCallback((files: readonly File[], owner = viewKeyRef.current) => {
    const images = files.filter((f) => IMAGE_MIME_TYPES.has(f.type));
    if (images.length !== files.length) {
      void emit('toast:show', {
        message: t('mind_inspector.code_img_only'),
        type: 'warning', duration: 3000, key: Date.now(),
      });
    }
    if (images.length === 0) return;
    updateComposer(owner, draft => ({
      ...draft,
      images: [...draft.images, ...images.map(file => ({
        id: crypto.randomUUID(), file, previewUrl: URL.createObjectURL(file),
      }))],
    }));
  }, [t, updateComposer]);

  const removeImage = useCallback((id: string) => {
    setDraftImages((prev) => {
      const target = prev.find((d) => d.id === id);
      if (target) URL.revokeObjectURL(target.previewUrl);
      return prev.filter((d) => d.id !== id);
    });
  }, []);

  const addFilePaths = useCallback(async (source: string[] | (() => Promise<string | string[] | null>)) => {
    const owner = viewKeyRef.current;
    if (restoring || (owner.startsWith(DRAFT_VIEW_KEY) && creating)) return;
    // Include the native picker in the pending window, even before it returns a path.
    const counts = pendingAttachments.current;
    counts.set(owner, (counts.get(owner) ?? 0) + 1);
    bumpDraftRevision(v => v + 1);
    try {
      const picked = typeof source === 'function' ? await source() : source;
      if (!picked) return;
      for (const path of Array.isArray(picked) ? picked : [picked]) {
        if (deletedSessionIds.current.has(owner)) return;
        try {
          if (/\.(png|jpe?g|webp|gif)$/i.test(path)) {
            const resp = await fetch(convertFileSrc(path));
            if (!resp.ok) throw new Error(t('mind_inspector.code_img_read_failed'));
            const blob = await resp.blob();
            const ext = path.split('.').pop()?.toLowerCase();
            const mime = ext === 'jpg' || ext === 'jpeg' ? 'image/jpeg' : `image/${ext}`;
            addImages([new File([blob], path.split(/[\\/]/).pop() || 'image', { type: mime })], owner);
          } else {
            const file = await saveSharedFile(path);
            updateComposer(owner, draft => ({
              ...draft, refs: [...draft.refs, { path: file.path, label: file.filename }],
            }));
          }
        } catch (e) {
          notifyError((path.split(/[\\/]/).pop() || path) + ' · ' + String(e));
        }
      }
    } catch (e) {
      notifyError(t('mind_inspector.code_img_add_failed', { e: String(e) }));
    } finally {
      const left = (counts.get(owner) ?? 1) - 1;
      if (left) counts.set(owner, left); else counts.delete(owner);
      bumpDraftRevision(v => v + 1);
      if (owner === viewKeyRef.current) inputRef.current?.focus();
    }
  }, [addImages, notifyError, t, updateComposer, restoring, creating]);

  const handleAttachClick = useCallback(() => addFilePaths(() => openDialog({
    directory: false, multiple: true,
    defaultPath: activeSession?.working_directory || draftDirectory || undefined,
  })), [activeSession, draftDirectory, addFilePaths]);

  useEffect(() => {
    let disposed = false;
    let unlisten: UnlistenFn | undefined;
    void getCurrentWindow().onDragDropEvent(({ payload }) => {
      if (disposed || !workPageActive) return;
      if (payload.type === 'leave') { setDragActive(false); return; }
      // Native positions are physical pixels relative to the webview.
      const rect = rootRef.current?.querySelector('.codex-main')?.getBoundingClientRect();
      const x = payload.position.x / window.devicePixelRatio;
      const y = payload.position.y / window.devicePixelRatio;
      const inside = !!rect && x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;
      setDragActive(inside && payload.type !== 'drop');
      if (inside && payload.type === 'drop') void addFilePaths(payload.paths);
    }).then((off) => { if (disposed) off(); else unlisten = off; })
      .catch((e) => { if (!disposed) notifyError(String(e)); });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [addFilePaths, notifyError, workPageActive]);

  const loadSessionMatches = useCallback((query: string) => invoke<CodingSession[]>('coding_list_sessions', { query }), []);

  const hydrateSession = useCallback(async (session: CodingSession): Promise<CodingSession> => {
    if (session.history_loaded === undefined) return session;
    const detail = (await invoke<CodingSession[]>('coding_list_sessions', { sessionId: session.session_id }))[0];
    if (!detail || detail.history_loaded === false) throw new Error('无法读取会话历史');
    return detail;
  }, []);

  const refreshSessions = useCallback(async () => {
    const generation = ++sessionRefresh.current;
    try {
      const list = (await invoke<CodingSession[]>('coding_list_sessions', { sidebar: true })).filter(session => !deletedSessionIds.current.has(session.session_id)).sort((a, b) => b.updated_at - a.updated_at || a.session_id.localeCompare(b.session_id));
      if (generation === sessionRefresh.current) {
        setSessions(previous => mergeSidebarSessions(previous, list, activeIdRef.current, deletedSessionIds.current));
      }
      return list;
    } catch {
      return [];
    }
  }, []);


  // Metadata is shared by desktop, companion-delegated and remote work sessions.
  useEffect(() => {
    const refresh = () => { if (document.visibilityState === 'visible') void refreshSessions(); };
    const timer = window.setInterval(refresh, 5000);
    document.addEventListener('visibilitychange', refresh); window.addEventListener('focus', refresh);
    return () => { window.clearInterval(timer); document.removeEventListener('visibilitychange', refresh); window.removeEventListener('focus', refresh); };
  }, [refreshSessions]);

  const loadActiveModelId = useCallback(async (): Promise<string | null> => {
    try {
      const info = await invoke<{ active_id: string | null }>('get_work_models');
      return info?.active_id ?? null;
    } catch {
      return null;
    }
  }, []);

  /** 读取实际默认工作区（未配置时为系统文档目录下的 Vivian）。 */
  const refreshDefaultWorkspace = useCallback(async (): Promise<string> => {
    try {
      const v = await invoke<string>('coding_default_workspace');
      return typeof v === 'string' ? v : '';
    } catch {
      return '';
    }
  }, []);

  /** 打开设置窗口并跳到 LLM 页（已存在则聚焦 + 热切换页签）。 */
  const openLlmSettings = useCallback(async () => {
    let win: WebviewWindow | null = null;
    try {
      win = await WebviewWindow.getByLabel('config');
    } catch {
      win = null;
    }
    if (win) {
      try {
        await raiseWindow(win, 'config');
        void emit('config:open-tab', { tab: 'ai' });
        return;
      } catch {
        win = null;
      }
    }
    new WebviewWindow('config', {
      url: '/?view=config&tab=ai',
      title: t('config.title'),
      width: 1120,
      height: 760,
      minWidth: 880,
      minHeight: 600,
      decorations: false,
      transparent: false,
      shadow: true,
      center: true,
    });
  }, [t]);

  // 卸载时释放未发送草稿和各视图暂存草稿里的 Blob previewUrl，避免 ObjectURL 泄漏
  useEffect(() => {
    return () => {
      const revoked = new Set<string>();
      const revokeAll = (images: DraftAttachment[]) => {
        for (const img of images) {
          if (img.previewUrl && !revoked.has(img.previewUrl)) {
            revoked.add(img.previewUrl);
            URL.revokeObjectURL(img.previewUrl);
          }
        }
      };
      revokeAll(composerDraftRef.current.images);
      for (const draft of viewDraftsRef.current.values()) revokeAll(draft.images);
      for (const failed of Object.values(failedRef.current)) revokeAll(failed.images);
    };
  }, []);

  const switchComposerDraft = useCallback((to: string) => {
    const from = viewKeyRef.current;
    if (from === to) return;
    if (!deletedSessionIds.current.has(from)) viewDraftsRef.current.set(from, composerDraftRef.current);
    const next = viewDraftsRef.current.get(to) ?? { text: '', images: [], refs: [] };
    viewDraftsRef.current.delete(to);
    viewKeyRef.current = to;
    composerDraftRef.current = next;
    setInput(next.text);
    setDraftImages(next.images);
    setDraftRefs(next.refs);
  }, []);

  useEffect(() => {
    let canceled = false;
    void (async () => {
      const keys = new Set<string>();
      for (const entry of initialSnapshot.composers) {
        for (const id of entry.imageIds ?? []) keys.add(imageKey(entry.id, id));
        for (const id of entry.failed?.imageIds ?? []) keys.add(imageKey(entry.id, id));
      }
      const files = await loadDraftImages(keys).catch(() => new Map<string, File>());
      if (canceled) return;
      if (files.size !== keys.size) notifyError(t('workbench.draftImageMissing'));
      imageSignature.current = JSON.stringify([...files.keys()].sort());
      const failures: Record<string, ComposerDraft> = {};
      for (const entry of initialSnapshot.composers) {
        if (entry.failed) failures[entry.id] = restoreContent(entry.id, entry.failed, files);
        if (entry.imageIds?.length) {
          const { images } = restoreContent(entry.id, entry, files);
          updateComposer(entry.id, draft => ({ ...draft, images: [...images, ...draft.images] }));
        }
      }
      setFailedDrafts(failures);
      const defaultDir = await refreshDefaultWorkspace();
      if (canceled) return;
      setDefaultWorkspace(defaultDir);
      const list = await refreshSessions();
      if (list.length > 0 && !initialSnapshot.draftActive && !activeIdRef.current
        && !requestedSessionRef.current && sessionSelection.current === 0
        && (initialSnapshot.activeId || !composerDraftRef.current.text)) {
        let latest = list.find(session => session.session_id === initialSnapshot.activeId);
        if (!latest && initialSnapshot.activeId) {
          latest = (await invoke<CodingSession[]>('coding_list_sessions', { sessionId: initialSnapshot.activeId }))[0];
          if (latest) { const restored = latest; setSessions(previous => [...previous, restored]); }
        }
        latest ??= [...list].sort((a, b) => b.updated_at - a.updated_at)[0];
        if (initialSnapshot.activeId && latest.session_id !== initialSnapshot.activeId) {
          setPreviewTabs([]); setActivePreview(null); setPreviewFullView(false);
        }
        const selection = sessionSelection.current;
        latest = await hydrateSession(latest);
        const modelId = latest.model_id ?? await loadActiveModelId();
        if (selection !== sessionSelection.current || activeIdRef.current || requestedSessionRef.current) return;
        const restored = latest;
        setSessions(previous => previous.map(s => s.session_id === restored.session_id ? restored : s));
        setActiveId(latest.session_id);
        switchComposerDraft(latest.session_id);
        previewOwner.current = latest.session_id;
        setRunning(latest.status === 'running');
        setMessages(latest.messages ?? []);
        setPermission(latest.permission ?? 'workspace_write');
        setStats(latest.stats ?? null);
        setReasoningLevel(latest.reasoning_level ?? 'high');
        setModelName(modelId ?? '');
      } else if (!requestedSessionRef.current && !activeIdRef.current && sessionSelection.current === 0) {
        const directory = initialSnapshot.draftWorkspace || defaultDir;
        const key = draftViewKey(directory);
        if (viewKeyRef.current === DRAFT_VIEW_KEY && !viewDraftsRef.current.has(key)) {
          // Pin legacy unowned input to the first visible default workspace.
          viewKeyRef.current = key;
          previewOwner.current = key;
        }
        setDraftWorkspace(directory);
        switchComposerDraft(key);
        switchPreview(key);
        // 无任何会话（未选择工作区）时也要加载全局激活工作模型，让模型下拉框显示正确
        const selection = sessionSelection.current;
        const active = await loadActiveModelId();
        if (active && selection === sessionSelection.current && !activeIdRef.current && !requestedSessionRef.current) setModelName(active);
      }
    })().catch(error => { if (!canceled) setPageError(String(error)); })
      .finally(() => { if (!canceled) setRestoring(false); });
    return () => { canceled = true; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const switchSession = useCallback(async (s: CodingSession, created = false) => {
    if (deletedSessionIds.current.has(s.session_id)) return false;
    const selection = ++sessionSelection.current;
    try { if (!created) s = await hydrateSession(s); }
    catch (error) { if (selection === sessionSelection.current) notifyError(String(error)); return false; }
    if (selection !== sessionSelection.current || deletedSessionIds.current.has(s.session_id)) return false;
    const modelId = s.model_id ?? await loadActiveModelId();
    if (selection !== sessionSelection.current || deletedSessionIds.current.has(s.session_id)) return false;
    const detail = s;
    setSessions(previous => previous.some(item => item.session_id === detail.session_id)
      ? previous.map(item => item.session_id === detail.session_id ? detail : item) : [...previous, detail]);
    if (created) {
      pendingFirstMessages.current.add(s.session_id);
      prepareLanding(s.session_id);
    } else if (activeIdRef.current !== s.session_id) resetSnow();
    setActiveId(s.session_id);
    // 输入框跟着视图走：先把预备会话（或上一个会话）的草稿存好，再装这个会话的
    switchComposerDraft(s.session_id);
    setMessages(s.messages ?? []);
    setRunning(s.status === 'running');
    setThinking(false);
    setStreamingText('');
    setThinkingText('');
    setStats(s.stats ?? null);
    switchPreview(s.session_id);
    setPermission(s.permission ?? 'workspace_write');
    setReasoningLevel(s.reasoning_level ?? 'high');
    setModelName(modelId ?? '');
    return true;
  }, [hydrateSession, loadActiveModelId, notifyError, switchComposerDraft, switchPreview, prepareLanding, resetSnow]);

  useEffect(() => {
    if (!requestedSession) return;
    let canceled = false;
    void refreshSessions().then(async list => {
      if (canceled) return;
      const target = list.find(session => session.session_id === requestedSession)
        ?? (await invoke<CodingSession[]>('coding_list_sessions', { sessionId: requestedSession }))[0];
      if (canceled) return;
      if (target) {
        setSessions(previous => previous.some(s => s.session_id === target.session_id) ? previous : [...previous, target]);
        if (await switchSession(target) === false) return;
        navigation?.clearPageParams();
      } else { setPageError('找不到这个工作会话，可能已被删除。'); }
    }).catch(error => { if (!canceled) setPageError(String(error)); });
    return () => { canceled = true; };
  }, [requestedSession, refreshSessions, switchSession]);

  /** 在指定目录新建会话并切过去。返回新建会话，失败返回 null（错误已页内提示）。 */
  const createSessionInWorkspace = useCallback(async (dir: string, isolated = false): Promise<CodingSession | null> => {
    if (creating) return null;
    setCreating(true);
    const selection = sessionSelection.current;
    try {
      const active = await invoke<{ character_id: string }>('get_active_character');
      const session = await invoke<CodingSession>('coding_new_session', {
        charId: active.character_id,
        workingDirectory: dir,
        expectedWorkspace: !dir && defaultWorkspace || undefined,
        isolated,
        startBranch: isolated && draftBranch ? draftBranch : undefined,
        permission: draftPermission,
        reasoningLevel,
      });
      // Compare the full creation response, never the asynchronously refreshed sidebar row.
      // Windows canonicalized paths can have a verbatim prefix and backslashes.
      const directoryKey = (value: string) => {
        const path = value.replace(/\\/g, '/').replace(/^\/\/\?\/UNC\//i, '//').replace(/^\/\/\?\//, '').replace(/\/+$/, '');
        return /^([a-z]:|\/\/)/i.test(path) ? path.toLowerCase() : path;
      };
      const target = session.isolation;
      const expected = dir || defaultWorkspace;
      if (!session.session_id || !session.working_directory || session.permission !== draftPermission
        || !!target !== isolated || (expected && directoryKey(target?.source || session.working_directory) !== directoryKey(expected))
        || (target && (!target.source || !target.directory || (draftBranch && !target.base)
          || directoryKey(target.directory) !== directoryKey(session.working_directory)
          || directoryKey(target.directory) === directoryKey(target.source)))) {
        throw new Error(t('workbench.targetMismatch'));
      }
      if (!isolated) {
        setTermTabs(tabs => tabs.map(tab => !tab.ownerSessionId && tab.workingDirectory === session.working_directory
          ? { ...tab, ownerSessionId: session.session_id } : tab));
      }
      // Creating a thread is asynchronous. Do not steal a later selection.
      if (selection === sessionSelection.current) {
        const selected = await switchSession(session, true);
        if (selected !== false) inputRef.current?.focus();
      }
      void refreshSessions();
      return session;
    } catch (e) {
      notifyError(t('mind_inspector.code_create_ws_failed', { e: String(e) }));
      return null;
    } finally {
      setCreating(false);
    }
  }, [creating, refreshSessions, switchSession, t, notifyError, reasoningLevel, draftBranch, draftPermission, defaultWorkspace]);

  /** 弹出目录选择框；用户取消或对话框失败返回 null。 */
  const pickDirectory = useCallback(async (): Promise<string | null> => {
    try {
      const dir = await openDialog({ directory: true, multiple: false });
      return typeof dir === 'string' && dir ? dir : null;
    } catch (e) {
      notifyError(t('mind_inspector.code_select_dir_failed', { e: String(e) }));
      return null;
    }
  }, [t, notifyError]);

  /**
   * 进入预备会话：只把界面切到「待创建」空态，不调后端。
   * 真正落库推迟到 [`ensureSession`]（用户提交第一条消息时）。
   *
   * 传 `dir` = 本次明确指定了工作区（下拉「选择工作区…」/ 工作区分组旁的 `+`）；
   * 不传 = 沿用已有预备会话的目录，没有则用默认工作区。
   */
  const openDraftSession = useCallback((dir?: string) => {
    if (creating) return;
    // 作废进行中的会话切换，避免它稍后把视图又覆盖回旧会话
    sessionSelection.current += 1;
    // Each target owns a separate draft, attachment queue, permissions and set of previews.
    // A blank target inherits the isolation choice but never inherits full access.
    const directory = (dir ?? draftWorkspace) || defaultWorkspace;
    const key = draftViewKey(directory);
    projectSettings.set(draftKey, composerSettings);
    const target = projectSettings.get(key) ?? {
      isolated: draftIsolated, branch: '', reasoning: draftReasoning,
      permission: draftPermission === 'read_only' ? draftPermission : 'workspace_write',
    };
    switchComposerDraft(key);
    setDraftWorkspace(directory);
    setDraftIsolated(target.isolated);
    setDraftBranch(target.branch);
    setDraftPermission(target.permission);
    setDraftReasoning(target.reasoning);
    setReasoningLevel(target.reasoning);
    if (activeIdRef.current) {
      resetSnow();
      setModelName('');
      const selection = sessionSelection.current;
      void loadActiveModelId().then(id => {
        if (selection === sessionSelection.current && !activeIdRef.current) setModelName(id ?? '');
      });
    }
    setActiveId(null);
    setMessages([]);
    setRunning(false);
    setThinking(false);
    setStreamingText('');
    setThinkingText('');
    setStats(null);
    switchPreview(key);
    inputRef.current?.focus();
  }, [creating, switchComposerDraft, loadActiveModelId, draftWorkspace, draftReasoning, switchPreview,
    defaultWorkspace, draftKey, projectSettings, composerSettings, draftIsolated, draftPermission, resetSnow]);

  // Resolve the exact target shown above the editor. Never retry a failed creation in another folder.
  const ensureSession = useCallback(async (): Promise<CodingSession | null> => {
    if (activeId) return activeSession;
    if (draftDirectory) return createSessionInWorkspace(draftDirectory === defaultWorkspace ? '' : draftDirectory, draftIsolated);
    const dir = await pickDirectory();
    if (dir) openDraftSession(dir);
    return null;
  }, [activeId, activeSession, draftDirectory, defaultWorkspace, draftIsolated, createSessionInWorkspace, pickDirectory, openDraftSession]);

  /** 「新会话」主点击：回到预备会话（没有就开一个），草稿一直都在。 */
  const handleCreate = useCallback(async () => {
    if (creating) return;
    openDraftSession();
  }, [creating, openDraftSession]);

  /** 「新会话」下拉菜单：本次手动指定目录，同样先进草稿。 */
  const handleCreateWithPick = useCallback(async () => {
    if (creating) return;
    const selection = sessionSelection.current;
    const dir = await pickDirectory();
    if (!dir || selection !== sessionSelection.current) return;
    openDraftSession(dir);
  }, [creating, pickDirectory, openDraftSession]);

  const handleDelete = useCallback(async (id: string, skipConfirm = false) => {
    const target = sessions.find((s) => s.session_id === id);
    const title = target?.title?.trim() || t('mind_inspector.code_untitled', { defaultValue: '未命名' });
    // Tauri WebView 中 window.confirm 可能被静默吞掉（不弹窗直接放行），
    // 用 dialog 插件的原生确认框保证弹窗真实可见
    if (!skipConfirm) {
      const ok = await confirmDialog(
        t('mind_inspector.code_delete_session_confirm', { title }),
        { title: t('mind_inspector.code_delete_confirm_title', { defaultValue: '删除会话' }), kind: 'warning' },
      );
      if (!ok) return;
    }
    if (deletedSessionIds.current.has(id)) return;
    deletedSessionIds.current.add(id);
    ++sessionRefresh.current;
    setSessions(previous => previous.filter(session => session.session_id !== id));
    try {
      await invoke('coding_delete_session', { sessionId: id });
      const removedDraft = viewKeyRef.current === id ? composerDraftRef.current : viewDraftsRef.current.get(id);
      for (const image of removedDraft?.images ?? []) URL.revokeObjectURL(image.previewUrl);
      for (const image of failedRef.current[id]?.images ?? []) URL.revokeObjectURL(image.previewUrl);
      setFailedDrafts(previous => { const next = { ...previous }; delete next[id]; return next; });
      viewDraftsRef.current.delete(id);
      bumpDraftRevision(v => v + 1);
      previewViews.current.delete(id);
      setTermTabs(tabs => tabs.filter(tab => tab.ownerSessionId !== id));
      autoOpenedApprovals.current.delete(id);
      setSubagents(runs => new Map([...runs].filter(([, run]) => run.sessionId !== id)));
      setPinnedSessions(current => { const next = new Set(current); next.delete(id); return next; });
      if (activeIdRef.current === id) {
        const next = sessions.find(session => !deletedSessionIds.current.has(session.session_id));
        openDraftSession();
        if (next) void switchSession(next);
      }
      void refreshSessions();
    } catch (error) {
      deletedSessionIds.current.delete(id);
      bumpDraftRevision(v => v + 1);
      ++sessionRefresh.current;
      if (target) setSessions(previous => previous.some(session => session.session_id === id) ? previous : [...previous, target].sort((a, b) => b.updated_at - a.updated_at));
      notifyError(String(error));
      void refreshSessions();
    }
  }, [sessions, refreshSessions, openDraftSession, switchSession, notifyError, t]);

  const handleSessionContextAction = useCallback(async (action: 'rename' | 'pin' | 'unread' | 'delete' | 'fork') => {
    const id = sessionMenu?.id;
    if (!id) return;
    setSessionMenu(null);
    const target = sessions.find((s) => s.session_id === id);
    if (!target) return;
    if (action === 'rename') {
      setRenameSessionId(id);
      setRenameSessionDraft(target.title || t('mind_inspector.code_untitled', { defaultValue: '未命名' }));
    } else if (action === 'pin') {
      setPinnedSessions((prev) => { const next = new Set(prev); next.has(id) ? next.delete(id) : next.add(id); return next; });
    } else if (action === 'unread') {
      setUnreadSessions((prev) => { const next = new Set(prev); next.has(id) ? next.delete(id) : next.add(id); return next; });
    } else if (action === 'delete') {
      setDeleteSessionId(id);
    } else if (action === 'fork') {
      try {
        const detail = await hydrateSession(target);
        const index = Math.max(0, detail.messages.length - 1);
        const fork = await invoke<CodingSession>('coding_fork_session', { sessionId: id, messageIndex: index });
        await refreshSessions();
        switchSession(fork);
      } catch (e) { notifyError(t('mind_inspector.code_fork_failed', { e: String(e) })); }
    }
  }, [sessionMenu, sessions, handleDelete, switchSession, hydrateSession, refreshSessions, notifyError, t]);

  const commitSessionRename = useCallback(async () => {
    const id = renameSessionId;
    if (!id) return;
    // 空名直接当作放弃：后端会拒，前端也没必要发这一趟
    const next = renameSessionDraft.trim();
    if (!next) { setRenameSessionId(null); return; }
    try {
      const updated = await invoke<CodingSession>('coding_rename_session', { sessionId: id, title: next });
      setSessions((prev) => prev.map((s) => (s.session_id === id ? { ...s, title: updated.title } : s)));
    } catch (e) {
      notifyError(t('mind_inspector.code_rename_failed', { e: String(e) }));
    }
    setRenameSessionId(null);
  }, [renameSessionId, renameSessionDraft, notifyError, t]);

  useEffect(() => {
    if (!sessionMenu) return;
    const close = () => setSessionMenu(null);
    const onKey = (event: KeyboardEvent) => { if (event.key === 'Escape') close(); };
    document.addEventListener('mousedown', close);
    document.addEventListener('keydown', onKey);
    return () => { document.removeEventListener('mousedown', close); document.removeEventListener('keydown', onKey); };
  }, [sessionMenu]);

  const handleSend = useCallback(async (steer = false) => {
    if (steer && !running) return;
    const text = input.trim();
    const hasImages = draftImages.length > 0;
    const hasRefs = draftRefs.length > 0;
    if (!text && !hasImages && !hasRefs) return;
    if (pendingAttachments.current.has(viewKeyRef.current)) { notifyError(t('workbench.waitForFiles')); return; }
    if (running) {
      const sid = activeIdRef.current;
      if (!sid || queuing.current.has(sid)) return;
      queuing.current.add(sid);
      const sentImages = draftImages, sentRefs = draftRefs;
      try {
        const images = await Promise.all(sentImages.map(async draft => ({
          media_type: draft.file.type, data: await fileToBase64(draft.file), name: draft.file.name || null,
        })));
        await pendingInputs.enqueue({ content: text, images, file_refs: sentRefs.map(ref => ({ path: ref.path })) }, steer);
        const matches = (draft: ComposerDraft) => draft.text === input && draft.images === sentImages && draft.refs === sentRefs;
        let acceptedDraft = false;
        if (activeIdRef.current === sid && composerDraftRef.current.text === input
          && composerDraftRef.current.images === sentImages && composerDraftRef.current.refs === sentRefs) {
          setInput(''); setDraftImages([]); setDraftRefs([]);
          acceptedDraft = true;
        } else if (activeIdRef.current !== sid) {
          const saved = viewDraftsRef.current.get(sid);
          if (saved && matches(saved)) {
            viewDraftsRef.current.delete(sid);
            bumpDraftRevision(v => v + 1);
            acceptedDraft = true;
          }
        }
        if (acceptedDraft) for (const image of sentImages) URL.revokeObjectURL(image.previewUrl);
      } catch (error) {
        if (activeIdRef.current === sid) notifyError(String(error));
      } finally {
        queuing.current.delete(sid);
      }
      return;
    }
    // 无工作模型时无法路由。等待配置落地期间和附件编码期间都可能发生会话切换。
    const owner = activeId ?? draftKey;
    if (restoring || modelSettingsBusy || submitting.current.has(owner) || viewKeyRef.current !== owner) return;
    submitting.current.add(owner);
    const original: ComposerDraft = { text: input, images: draftImages, refs: draftRefs };
    const matches = (draft: ComposerDraft | undefined) => draft?.text === input
      && draft.images === draftImages && draft.refs === draftRefs;
    const selection = sessionSelection.current;
    const current = () => selection === sessionSelection.current && viewKeyRef.current === owner
      && (activeId || settingsRef.current === composerSettings) && matches(composerDraftRef.current);
    try {
      await reasoningChanges.current;
      if (activeId) await permissionChangeQueue.current.get(activeId);
      if (!current()) return;
      if (slashNeedsModel(text) && !(activeId && modelName) && !(await loadActiveModelId())) {
        setModelHighlight(true);
        notifyError(t('mind_inspector.code_no_work_model'));
        return;
      }
      const images = await Promise.all(draftImages.map(async d => ({
        media_type: d.file.type, data: await fileToBase64(d.file), name: d.file.name || null,
      })));
      if (!current() || pendingAttachments.current.has(owner)) return;
      const session = await ensureSession();
      if (!session) return;
      const sid = session.session_id;
      // A Git worktree contains the checkout. A non-Git isolation reads its source via
      // a read-only extra workspace and must keep the absolute source references.
      if (!activeId && session.isolation?.base) {
        original.refs = draftRefs.map(ref => ({ ...ref, path: relativizeWorkspacePath(ref.path, draftDirectory) }));
      }
      // Only the originating draft is consumed. A pre-session draft may have been
      // moved to the inactive map by switchSession while awaiting creation.
      if (viewKeyRef.current === owner) {
        if (matches(composerDraftRef.current)) updateComposer(owner, () => ({ text: '', images: [], refs: [] }));
      } else if (matches(viewDraftsRef.current.get(owner))) {
        viewDraftsRef.current.delete(owner);
        bumpDraftRevision(v => v + 1);
      }
      if (!activeId) {
        projectSettings.delete(owner);
        setDraftWorkspace(null);
        setDraftIsolated(false);
        setDraftBranch('');
        setDraftPermission('workspace_write');
        setDraftReasoning('auto');
      }
      const optimistic: CodingMessage = {
        role: 'user', content: text, images: images.length ? images : undefined,
        file_refs: original.refs.length ? original.refs.map(r => ({ path: r.path })) : undefined,
        timestamp: Date.now(),
      };
      if (viewKeyRef.current === sid) {
        if (activeId && isEmptyChat) {
          pendingFirstMessages.current.add(sid);
          prepareLanding(sid);
        }
        setBudgetStopped(false);
        setBudgetHint(false);
        setRunning(true);
        atBottomRef.current = true;
        setAtBottom(true);
        setMessages(previous => [...previous, optimistic]);
      }
      try {
        await invoke('coding_send_message', {
          sessionId: sid, message: text, images: optimistic.images, fileRefs: optimistic.file_refs,
        });
        for (const d of draftImages) URL.revokeObjectURL(d.previewUrl);
      } catch (error) {
        if (deletedSessionIds.current.has(sid)) return;
        updateComposer(sid, draft => {
          if (!draft.text && !draft.images.length && !draft.refs.length) return original;
          setFailedDrafts(previous => ({ ...previous, [sid]: previous[sid] ? mergeDrafts(previous[sid], original) : original }));
          return draft;
        });
        if (viewKeyRef.current === sid) {
          setMessages(previous => [...previous.filter(message => message !== optimistic),
            { role: 'error', content: String(error), timestamp: Date.now() }]);
          setRunning(false);
        }
      } finally {
        pendingFirstMessages.current.delete(sid);
      }
    } catch (error) {
      if (viewKeyRef.current === owner) notifyError(String(error));
    } finally {
      submitting.current.delete(owner);
    }
  }, [input, running, draftImages, draftRefs, ensureSession, loadActiveModelId, notifyError, pendingInputs.enqueue,
    activeId, draftKey, composerSettings, projectSettings, draftDirectory, modelName, modelSettingsBusy, restoring, updateComposer, t,
    isEmptyChat, prepareLanding]);

  useEffect(() => {
    if (running) {
      if (activeId) setStoppedTurns(previous => {
        const next = { ...previous };
        delete next[activeId];
        return next;
      });
      const lastUser = [...messages].reverse().find(message => message.role === 'user');
      setTurnStart(resumeStartedAtRef.current ?? lastUser?.timestamp ?? Date.now());
      resumeStartedAtRef.current = null;
      confirmedOutputRef.current = 0;
      streamedEstimateRef.current = 0;
      setTurnOutput({ tokens: 0, estimated: true });
    } else {
      setTurnStart(null);
    }
  }, [running, activeId]);

  const handleCancel = useCallback(async () => {
    if (!activeId) return;
    const sid = activeId;
    const seconds = Math.floor(Math.max(0, Date.now() - (turnStart ?? Date.now())) / 1000);
    setStoppedTurns(previous => ({ ...previous, [sid]: seconds }));
    try {
      const canceled = await invoke<boolean>('coding_cancel_session', { sessionId: sid });
      if (!canceled) setStoppedTurns(previous => {
        const next = { ...previous }; delete next[sid]; return next;
      });
    } catch (error) {
      setStoppedTurns(previous => {
        const next = { ...previous }; delete next[sid]; return next;
      });
      notifyError(String(error));
    }
  }, [activeId, turnStart, notifyError]);

  /** 复制消息内容到剪贴板。 */
  const handleCopyMessage = useCallback((content: string) => {
    void navigator.clipboard?.writeText(content).then(() => {
      void emit('toast:show', {
        message: t('mind_inspector.code_copied'), type: 'success', duration: 2000, key: Date.now(),
      });
    }).catch(() => {});
  }, [t]);

  /** 消息级反馈（up / down，再点取消）。 */
  const handleFeedback = useCallback(async (index: number, rating: string) => {
    if (!activeId) return;
    const key = `${activeId}:${index}`;
    if (feedbackRequests.current.has(key)) return;
    const next = rating === msgFeedback[index] ? '' : rating;
    feedbackRequests.current.add(key);
    setPendingFeedback(m => ({ ...m, [key]: next }));
    try {
      await invoke('coding_set_message_feedback', { sessionId: activeId, messageIndex: index, rating: next });
      setSessions(list => list.map(s => s.session_id === activeId
        ? { ...s, message_feedback: { ...s.message_feedback, [index]: next } } : s));
    } catch (error) {
      if (activeIdRef.current === activeId) notifyError(String(error));
    } finally {
      feedbackRequests.current.delete(key);
      setPendingFeedback(m => { const copy = { ...m }; delete copy[key]; return copy; });
    }
  }, [activeId, msgFeedback, notifyError]);

  /** 从指定消息派生新会话并切换到它。 */
  const handleFork = useCallback(async (index: number) => {
    if (!activeId) return;
    try {
      const fork = await invoke<CodingSession>('coding_fork_session', {
        sessionId: activeId, messageIndex: index,
      });
      const list = await refreshSessions();
      switchSession(fork);
      void list;
    } catch (e) {
      notifyError(t('mind_inspector.code_fork_failed', { e: String(e) }));
    }
  }, [activeId, refreshSessions, switchSession, t, notifyError]);

  const syncWorkView = useCallback(async () => {
    const id = activeIdRef.current;
    if (!id) return;
    const selection = sessionSelection.current;
    if (workView.current?.id !== id || workView.current.selection !== selection) {
      workView.current = { id, selection, messages: [], busy: false, again: false };
      resultDurations.current.clear();
    }
    const view = workView.current;
    if (view.busy) { view.again = true; return; }
    view.busy = true;
    try {
      do {
        view.again = false;
        const awaitingFirst = pendingFirstMessages.current.has(id);
        const update = await invoke<WorkSessionUpdate>('coding_session_update', { sessionId: id, cursor: view.cursor });
        if (activeIdRef.current !== id || sessionSelection.current !== selection || view !== workView.current) return;
        // An initial empty poll can race the first send. Keep the optimistic
        // message and running state until the send resolves or history arrives.
        const staleEmpty = !view.messages.length && !update.messages.length
          && (awaitingFirst || pendingFirstMessages.current.has(id));
        if (!staleEmpty && (update.reset || update.messages.length)) {
          const received = update.messages.map(message => {
            const duration = message.tool_call_id && resultDurations.current.get(message.tool_call_id);
            return message.role === 'tool_result' && typeof duration === 'number' ? { ...message, tool_duration_ms: duration } : message;
          });
          view.messages = update.reset ? received : [...view.messages, ...received];
          setMessages(view.messages);
        }
        view.cursor = update.cursor;
        if (!staleEmpty && !view.again) setRunning(update.status === 'running');
        setAsk(update.pending_question);
        setStats(update.stats);
        setDeliverables(update.deliverables);
        setWorkViewSessionId(id);
        setArtifactVersions(update.artifacts);
        setWorkDeliveries(update.deliveries ?? []);
        setPendingApprovals(update.pending_approvals);
        setApprovalRechecks(update.interrupted_approvals ?? []);
        const serverSuggestion = typeof update.next_step_suggestion === 'string'
          ? update.next_step_suggestion.trim()
          : '';
        setNextStepSuggestions((prev) => {
          if (!serverSuggestion) {
            if (!(id in prev)) return prev;
            const next = { ...prev };
            delete next[id];
            return next;
          }
          if (dismissedSuggestionsRef.current.get(id) === serverSuggestion) return prev;
          if (prev[id] === serverSuggestion) return prev;
          return { ...prev, [id]: serverSuggestion };
        });
        setSessions(previous => previous.map(session => session.session_id === id && (session.status !== update.status || session.resume_available !== update.resume_available)
          ? { ...session, status: update.status, resume_available: update.resume_available } : session));
      } while (view.again);
    } catch (error) {
      console.debug('Work session update interrupted', error);
    } finally {
      view.busy = false;
    }
  }, []);

  useEffect(() => {
    setAsk(null);
    setArtifactVersions([]);
    setWorkDeliveries([]);
    setPendingApprovals([]);
    setApprovalRechecks([]);
    setApprovalReview(null);
    setOpeningApproval(null);
    if (!activeId) { workView.current = null; return; }
    const refresh = () => { if (document.visibilityState === 'visible') void syncWorkView(); };
    refresh();
    const timer = window.setInterval(refresh, 2500);
    document.addEventListener('visibilitychange', refresh);
    window.addEventListener('focus', refresh);
    return () => { window.clearInterval(timer); document.removeEventListener('visibilitychange', refresh); window.removeEventListener('focus', refresh); };
  }, [activeId, syncWorkView]);

  const saveArtifact = async (artifact: WorkArtifact) => {
    if (!activeId) return;
    try {
      const destination = await saveDialog({ defaultPath: artifact.name });
      if (destination) await invoke('coding_save_artifact', { sessionId: activeId, artifactId: artifact.id, destination });
    } catch (error) { notifyError(String(error)); }
  };

  const copyArtifactCode = async () => {
    if (!activeId) return;
    try {
      const code = await invoke<string>('coding_artifact_share_code', { sessionId: activeId });
      await navigator.clipboard.writeText(code);
      setArtifactCodeCopied(activeId);
    } catch (error) { notifyError(String(error)); }
  };

  const openApproval = useCallback(async (id: number) => {
    if (!workPageActive || !activeId || openingApproval !== null) return;
    const selection = sessionSelection.current;
    const current = () => activeIdRef.current === activeId && selection === sessionSelection.current;
    setOpeningApproval(id);
    try {
      const list = await invoke<WorkApproval[]>('get_pending_tool_confirmations');
      if (!current()) return;
      const request = list.find(item => item.request_id === id);
      if (request) setApprovalReview(request);
      else { notifyError(t('workbench.approvalExpired')); await syncWorkView(); }
    } catch (error) { if (current()) notifyError(String(error)); }
    finally { setOpeningApproval(pending => pending === id ? null : pending); }
  }, [workPageActive, activeId, openingApproval, notifyError, syncWorkView]);

  useEffect(() => {
    const events = workSessionEvents(
      (name, handler) => listen(name, e => handler(e.payload)),
      {
        active: () => activeIdRef.current,
        selection: () => sessionSelection.current,
        deleted: id => deletedSessionIds.current.has(id),
      },
      notifyError,
    );
    const append = (msg: CodingMessage) => setMessages((prev) => [...prev, msg]);

    events.session('coding:permission_changed', ({ session_id, permission }, current) => {
      if (typeof permission !== 'string') return;
      setSessions(prev => prev.map(s => s.session_id === session_id ? { ...s, permission } : s));
      if (current()) setPermission(permission);
    });
    events.on('config:saved', () => {
      void refreshDefaultWorkspace().then(path => { if (events.live()) setDefaultWorkspace(path); });
    });
    events.active('coding:question', () => { void syncWorkView(); });
    events.on('coding:question_resolved', () => { void syncWorkView(); });
    events.active('coding:job', () => { void syncWorkView(); });
    events.session('coding:subagent', event => setSubagents(current => updateSubagents(current, event)));
    events.active('coding:thinking', () => {
      setThinking(true);
      setThinkingText('');
    });
    events.active('coding:stream_reset', () => {
      setStreamingText('');
      setThinkingText('');
      setThinking(true);
    });
    // 自动压缩上下文：开始/结束是宿主状态，不是错误。
    // 全程保持 thinking 指示器，避免压缩结束到主请求首 token 之间出现空档。
    events.active('coding:compact_start', () => {
      setThinking(true);
      setThinkingText('');
      setCompacting(true);
    });
    events.active('coding:compact_end', () => {
      setCompacting(false);
    });
    // 宿主中性提示（压缩完成等）：落成 notice 消息，不走错误通道
    events.active('coding:notice', (p) => {
      const { kind, message } = p;
      if (typeof message !== 'string') return;
      if (kind === 'compact') {
        setCompacting(false);
        return;
      }
      append({ role: 'notice', content: message, timestamp: Date.now() });
    });
    const countOutput = (content: string) => {
      // Streaming providers usually report usage only at the end of a request.
      // Until then, label a mixed CJK/Latin character estimate explicitly.
      streamedEstimateRef.current += Array.from(content).reduce((sum, char) => sum + (/[^\u0000-\u007f]/.test(char) ? 1 : 0.25), 0);
      setTurnOutput({ tokens: confirmedOutputRef.current + Math.ceil(streamedEstimateRef.current), estimated: true });
    };
    events.active('coding:turn_tokens', (p) => {
      const tokens = p.output_tokens;
      if (typeof tokens !== 'number' || !Number.isFinite(tokens) || tokens < 0) return;
      confirmedOutputRef.current = tokens;
      streamedEstimateRef.current = 0;
      setTurnOutput({ tokens, estimated: p.estimated === true });
    });
    events.active('coding:thinking_chunk', (p) => {
      const { content } = p;
      if (typeof content !== 'string') return;
      setThinking(true);
      countOutput(content);
      setThinkingText((prev) => prev + content);
    });
    events.active('coding:chunk', (p) => {
      const { content } = p;
      if (typeof content !== 'string') return;
      setThinking(false);
      countOutput(content);
      setStreamingText((prev) => prev + content);
    });
    events.active('coding:work_text', (p) => {
      const { role } = p;
      if (role !== 'thinking' && role !== 'commentary') return;
      if (role === 'thinking') {
        setThinking(false);
        setThinkingText('');
      } else {
        setStreamingText('');
      }
      void syncWorkView();
    });
    events.active('coding:summary_started', () => {
      setSummarizing(true);
      setThinking(true);
      setThinkingText('');
      setStreamingText('');
      setBudgetStopped(false);
    });
    events.session('coding:user_message', (p, current) => {
      const sid = p.session_id;
      dismissedSuggestionsRef.current.delete(sid);
      setNextStepSuggestions((prev) => {
        if (!(sid in prev)) return prev;
        const next = { ...prev };
        delete next[sid];
        return next;
      });
      if (!current()) return;
      setRunning(true);
      const { command_state } = p as { command_state?: CommandState };
      if (command_state) setSessions(previous => previous.map(session => session.session_id === sid
        ? { ...session, ...command_state } : session));
      void syncWorkView();
    });
    events.session('coding:next_step_suggestion', (p) => {
      const ev = p as { session_id: string; suggestion?: string | null };
      const text = typeof ev.suggestion === 'string' ? ev.suggestion.trim() : '';
      dismissedSuggestionsRef.current.delete(ev.session_id);
      setNextStepSuggestions((prev) => {
        if (!text) {
          if (!(ev.session_id in prev)) return prev;
          const next = { ...prev };
          delete next[ev.session_id];
          return next;
        }
        if (prev[ev.session_id] === text) return prev;
        return { ...prev, [ev.session_id]: text };
      });
    });
    events.active('coding:companion_instruction', () => { void syncWorkView(); });
    events.active('coding:assistant_message', () => {
      setThinking(false);
      setThinkingText('');
      setStreamingText('');
      void syncWorkView();
    });
    events.active('coding:tool_call', () => {
      setThinking(false);
      setThinkingText('');
      setStreamingText('');
      void syncWorkView();
    });
    events.active('coding:tool_result', (p) => {
      const { id, duration_ms } = p;
      if (typeof id !== 'string') return;
      if (typeof duration_ms === 'number') resultDurations.current.set(id, duration_ms);
      void syncWorkView();
    });
    events.active('coding:error', (p) => {
      if (typeof p.message !== 'string') return;
      const payload = { message: p.message, kind: p.kind as CodingErrorKind | undefined };
      setThinking(false);
      setThinkingText('');
      setStreamingText('');
      append({ role: 'error', content: payload.message, timestamp: Date.now() });
      // 工具轮次预算耗尽硬停止 → 弹出去向选择条。
      // 只认后端给的结构化 kind（见 CodingErrorKind）：message 是给人看的展示值，
      // 拿它做 includes 匹配，后端改一次措辞前端就会静默失效。
      // 自动续轮是 budget_extended，任务仍在推进，不弹这条。
      if (payload.kind === 'budget_exhausted') {
        setBudgetStopped(true);
        setBudgetHint(false);
      }
    });
    events.active('coding:turn_done', (p, current) => {
      const id = p.session_id;
      setThinking(false);
      setThinkingText('');
      setCompacting(false);
      setStreamingText('');
      setRunning(false);
      const { stats: turnStats, resume_available, status, command_state } = p as {
        stats?: CodingStats | null; resume_available?: boolean; status?: CodingSession['status']; command_state?: CommandState;
      };
      setSessions(previous => previous.map(session => session.session_id === id
        ? { ...session, ...command_state, status: status ?? 'idle', resume_available: resume_available ?? false } : session));
      if (turnStats) setStats(turnStats);
      void refreshCompletedTurn(
        id, current, refreshSessions,
        sessionId => invoke<CodingSession[]>('coding_list_sessions', { sessionId }),
        cur => {
          setSessions(previous => previous.map(s => s.session_id === id ? cur : s));
          setRunning(cur.status === 'running');
          setStats(cur.stats ?? turnStats ?? null);
          setDeliverables(cur.deliverables ?? []);
        },
      ).catch(error => { if (current()) notifyError(String(error)); });
      void syncWorkView();
    });
    events.active('coding:deliverable', () => { void syncWorkView(); });
    return events.dispose;
  }, [refreshSessions, refreshDefaultWorkspace, notifyError, syncWorkView]);

  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [workspaceMenuOpen, setWorkspaceMenuOpen] = useState(false);
  const workspaceMenuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!workspaceMenuOpen) return;
    const close = (e: MouseEvent) => {
      if (workspaceMenuRef.current && !workspaceMenuRef.current.contains(e.target as Node)) setWorkspaceMenuOpen(false);
    };
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') setWorkspaceMenuOpen(false); };
    document.addEventListener('mousedown', close);
    document.addEventListener('keydown', onKey);
    return () => { document.removeEventListener('mousedown', close); document.removeEventListener('keydown', onKey); };
  }, [workspaceMenuOpen]);

  useEffect(() => {
    if (!workPageActive) {
      setCommandPaletteOpen(false); setSessionSearchOpen(false); setSessionMenu(null);
      setWorkspaceMenuOpen(false); setNewMenuOpen(false); setSlashOpen(false);
      return;
    }
  }, [workPageActive]);

  // 「新会话」下拉菜单：点击外部或按 Esc 关闭（与页面其它下拉框一致）
  useEffect(() => {
    if (!newMenuOpen) return;
    const onDocDown = (e: MouseEvent) => {
      if (newMenuRef.current && !newMenuRef.current.contains(e.target as Node)) setNewMenuOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setNewMenuOpen(false);
    };
    window.addEventListener('mousedown', onDocDown);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('mousedown', onDocDown);
      window.removeEventListener('keydown', onKey);
    };
  }, [newMenuOpen]);

  const onScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const isBottom = el.scrollHeight - el.scrollTop - el.clientHeight <= 24;
    atBottomRef.current = isBottom;
    setAtBottom(isBottom);
  }, []);

  const scrollToBottom = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    atBottomRef.current = true;
    setAtBottom(true);
  }, []);

  useEffect(() => {
    const el = scrollRef.current;
    if (el && atBottomRef.current) el.scrollTop = el.scrollHeight;
  }, [messages, thinking, streamingText, thinkingText, queue]);

  const canSend = !pendingAttachments.current.has(viewKeyRef.current)
    && (input.trim().length > 0 || draftImages.length > 0 || draftRefs.length > 0);
  const stoppedSeconds = activeId ? stoppedTurns[activeId] : undefined;
  const currentWorkView = workViewSessionId === activeId;
  const visibleApprovals = currentWorkView ? pendingApprovals : [];
  const canResume = !running && !canSend && (stoppedSeconds !== undefined || activeSession?.resume_available === true || activeSession?.status === 'canceled');

  // 左侧对话定位轨：一轮对话一根横杠（锚点由消息列表按轮首下标投放）
  const turns = useMemo(() => buildTurns(messages, running), [messages, running]);

  // 预算耗尽横幅的进展数据（仅横幅显示时计算）
  const budgetProgress = useMemo(
    () => (budgetStopped ? computeTurnProgress(messages) : null),
    [budgetStopped, messages],
  );

  // 切换会话时清除预算耗尽提示
  useEffect(() => {
    setBudgetStopped(false);
    setBudgetHint(false);
  }, [activeId]);

  /** 发送一条新的用户消息（供"继续"按钮等复用；无图片） */
  const sendContinuation = useCallback((text: string, preserveInput = false) => {
    if (!activeId || running) return;
    setRunning(true);
    atBottomRef.current = true;
    setAtBottom(true);
    setBudgetStopped(false);
    setBudgetHint(false);
    if (!preserveInput) setInput('');
    setMessages((prev) => [...prev, { role: 'user', content: text, timestamp: Date.now() }]);
    void invoke('coding_send_message', { sessionId: activeId, message: text }).catch((e) => {
      setMessages((prev) => [...prev, { role: 'error', content: String(e), timestamp: Date.now() }]);
      setRunning(false);
    });
  }, [activeId, running]);

  const handleResume = useCallback(async () => {
    if (!activeId || running) return;
    const sid = activeId;
    const stopped = stoppedTurns[sid];
    resumeStartedAtRef.current = Date.now();
    setRunning(true);
    atBottomRef.current = true;
    setAtBottom(true);
    try {
      await invoke('coding_resume_session', { sessionId: sid });
    } catch (error) {
      resumeStartedAtRef.current = null;
      if (activeIdRef.current === sid) setRunning(false);
      if (stopped !== undefined) setStoppedTurns(previous => ({ ...previous, [sid]: stopped }));
      notifyError(String(error));
    }
  }, [activeId, running, stoppedTurns, notifyError]);

  const workspaceFiles = useWorkspaceFiles(workPageActive, activeId ?? draftKey,
    [activeSession?.working_directory || draftDirectory, ...(activeSession?.extra_workspaces ?? []).map(w => w.path)],
    ({ path, label }, query) => {
      if (!inputRef.current?.replaceMention(query, label)) return;
      setDraftRefs(prev => prev.some(r => r.path === path) ? prev : [...prev, { path, label }]);
    }, openPreview);
  const mentionOpen = workspaceFiles.visible?.mode === 'mention';
  const { show: showFiles, close: closeFiles } = workspaceFiles;

  const handleInputChange = useCallback((value: string, mention?: string | null) => {
    setInput(value);
    const query = slashQuery(value);
    setSlashOpen(query !== null);
    setSlashSelected(0);
    if (query === null && mention != null && (activeSession?.working_directory || draftDirectory)) {
      showFiles('mention', mention);
    } else closeFiles();
  }, [activeSession?.working_directory, draftDirectory, showFiles, closeFiles]);

  // ── 语音输入 ──
  // 录音期间监听 ASR 事件，把识别结果实时写入输入框（与 ChatWindow 相同的追加/替换逻辑）
  useEffect(() => {
    if (!voiceRecording) { asrPartialRef.current = ''; return; }
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    (async () => {
      unlisten = await listen<{ type: string; text?: string; message?: string }>('asr:event', (e) => {
        const owner = asrOwnerRef.current;
        if (cancelled || !owner || owner !== viewKeyRef.current) return;
        const { type, text } = e.payload;
        if ((type === 'partial_result' || type === 'final_result') && text) {
          const previous = asrPartialRef.current;
          const final = type === 'final_result';
          asrPartialRef.current = final ? '' : text;
          updateComposer(owner, draft => {
            const base = previous && draft.text.endsWith(previous)
              ? draft.text.slice(0, -previous.length) : draft.text;
            const separator = final && base && !base.endsWith(' ') ? ' ' : '';
            return { ...draft, text: base + separator + text };
          });
        } else if (type === 'stopped') {
          setVoiceRecording(false);
        } else if (type === 'error') {
          console.warn('[code] ASR 错误:', e.payload.message);
        }
      });
      if (cancelled) unlisten?.();
    })();
    return () => {
      cancelled = true;
      unlisten?.();
      asrPartialRef.current = '';
    };
  }, [voiceRecording, updateComposer]);

  // 录音结束后，对输入框中 ASR 追加的尾部文本做 LLM 润色
  // 延迟 300ms 等待尾部 final_result 写入；用户已编辑或润色失败时保留原文
  const prevVoiceRecordingRef = useRef(false);
  useEffect(() => {
    const was = prevVoiceRecordingRef.current;
    prevVoiceRecordingRef.current = voiceRecording;
    const owner = asrOwnerRef.current;
    const generation = asrGeneration.current;
    if (!was || voiceRecording || !owner) return;
    const currentVoice = () => generation === asrGeneration.current && owner === viewKeyRef.current;
    const timer = window.setTimeout(() => {
      void (async () => {
        const el = inputRef.current;
        if (!el || !currentVoice()) return;
        const current = el.getMarkdown();
        const baseLen = asrBaseLenRef.current;
        if (baseLen > current.length) return;
        const base = current.slice(0, baseLen);
        const asrPart = current.slice(baseLen).trim();
        if (asrPart.length < 2) return;
        try {
          const polished = await invoke<string>('polish_asr_text', { text: asrPart });
          const trimmed = (polished ?? '').trim();
          if (!currentVoice() || !trimmed || inputRef.current?.getMarkdown() !== current) return;
          setInput(base.trim() ? `${base.replace(/\s+$/, '')} ${trimmed}` : trimmed);
        } catch {
          // 润色失败保留原文
        }
      })();
    }, 300);
    return () => window.clearTimeout(timer);
  }, [voiceRecording]);

  const toggleVoiceRecording = useCallback(async () => {
    if (voiceBusy.current) return;
    voiceBusy.current = true;
    const isRecording = voiceRecordingRef.current;
    const generation = ++asrGeneration.current;
    try {
      if (isRecording) {
        await invoke('stop_recognition');
        setVoiceRecording(false);
      } else {
        asrOwnerRef.current = viewKeyRef.current;
        asrBaseLenRef.current = inputRef.current?.getMarkdown().length ?? 0;
        await invoke('start_recognition');
        if (generation !== asrGeneration.current || asrOwnerRef.current !== viewKeyRef.current) {
          await invoke('stop_recognition');
          return;
        }
        setVoiceRecording(true);
      }
    } catch (e) {
      const msg = typeof e === 'string' ? e : (e instanceof Error ? e.message : String(e));
      console.warn('[code] 语音识别切换失败:', e);
      if (generation === asrGeneration.current) notifyError(msg);
    } finally { voiceBusy.current = false; }
  }, [notifyError]);

  // Stop recognition and invalidate outstanding transcription/polish results on navigation.
  const voiceView = workPageActive ? activeId ?? draftKey : null;
  useLayoutEffect(() => {
    setVoiceRecording(false);
    return () => {
      asrGeneration.current += 1;
      asrOwnerRef.current = null;
      if (voiceRecordingRef.current) void invoke('stop_recognition').catch(() => {});
    };
  }, [voiceView]);

  /** 移除待发送文件引用。 */
  const removeRef = useCallback((path: string) => {
    setDraftRefs((prev) => prev.filter((r) => r.path !== path));
  }, []);

  const permissionChangeSequence = useRef(0);
  const handlePermissionChange = useCallback((perm: string) => {
    const sequence = ++permissionChangeSequence.current;
    if (!activeId) { setDraftPermission(perm); return; }
    const change = (permissionChangeQueue.current.get(activeId) ?? Promise.resolve()).catch(() => {}).then(() => invoke('coding_set_permission', { sessionId: activeId, permission: perm }));
    permissionChangeQueue.current.set(activeId, change);
    void change.then(() => {
      setSessions(prev => prev.map(s => s.session_id === activeId ? { ...s, permission: perm } : s));
      if (activeIdRef.current === activeId) {
        setPermission(perm);
      }
    }).catch(error => { if (sequence === permissionChangeSequence.current && activeIdRef.current === activeId) notifyError(String(error)); })
      .finally(() => { if (permissionChangeQueue.current.get(activeId) === change) permissionChangeQueue.current.delete(activeId); });
  }, [activeId, notifyError]);

  const handleModelChange = useCallback(async (model: WorkModelChoice) => {
    if (running || modelSettingsBusy) return false;
    setModelSettingsBusy(true);
    try {
      await reasoningChanges.current;
      if (activeIdRef.current !== activeId) return false;
      const modelId = model.id;
      let level: string;
      if (activeId) {
        level = await invoke<string>('coding_set_model', { sessionId: activeId, modelId });
      } else {
        await invoke('select_work_model', { modelId });
        level = modelLevel(reasoningLevel, model.reasoning.levels);
        setDraftReasoning(level);
      }
      if (activeIdRef.current === activeId) {
        setModelName(modelId);
        setReasoningLevel(level);
        setModelHighlight(false);
      }
      return true;
    } catch (error) {
      notifyError(t('mind_inspector.code_switch_model_failed', { e: String(error) }));
      return false;
    } finally {
      setModelSettingsBusy(false);
    }
  }, [activeId, running, modelSettingsBusy, reasoningLevel, t, notifyError]);

  const handleReasoningChange = useCallback((level: string) => {
    if (running || modelSettingsBusy) return;
    setReasoningLevel(level);
    if (!activeId) { setDraftReasoning(level); return; }
    const commit = reasoningChanges.current.then(async () => {
      await invoke('coding_set_reasoning_level', { sessionId: activeId, level });
    });
    const settled = commit.catch(async error => {
      notifyError(String(error));
      try {
        const [session] = await invoke<CodingSession[]>('coding_list_sessions', { sessionId: activeId });
        if (session && reasoningChanges.current === settled && activeIdRef.current === activeId) setReasoningLevel(session.reasoning_level ?? 'auto');
      } catch (refreshError) { notifyError(String(refreshError)); }
    });
    reasoningChanges.current = settled;
  }, [activeId, running, modelSettingsBusy, notifyError]);

  // 手动排序：上移/下移会话
  // 工作区标题（无工作区模式的会话 dir 为空串：取不到目录名，会给分组标题留一片空白，故显式兜底）
  const workspaceDisplayName = useCallback((dir: string) => {
    if (!dir) return t('mind_inspector.code_no_workspace');
    return workspaceTitles[dir] || dir.split(/[\\/]/).pop() || dir;
  }, [workspaceTitles, t]);

  // 删除工作区（删除该工作区下的所有会话）
  const deleteWorkspace = useCallback(async (dir: string) => {
    let all: CodingSession[];
    try { all = await invoke<CodingSession[]>('coding_list_sessions', { workspace: dir }); }
    catch (error) { notifyError(String(error)); return; }
    const ids = all.map(s => s.session_id);
    for (const id of ids) await handleDelete(id, true);
  }, [handleDelete, notifyError]);

  // 工作区管理菜单
  // 重命名工作区（本地显示标题）
  const startRenameWorkspace = useCallback((dir: string) => {
    setRenamingWorkspace(dir);
    setRenameDraft(workspaceDisplayName(dir));
  }, [workspaceDisplayName]);

  const commitRenameWorkspace = useCallback(() => {
    if (renamingWorkspace && renameDraft.trim()) {
      setWorkspaceTitles((prev) => ({
        ...prev,
        [renamingWorkspace]: renameDraft.trim(),
      }));
    }
    setRenamingWorkspace(null);
    setRenameDraft('');
  }, [renamingWorkspace, renameDraft]);

  // 会话列表：搜索过滤 + 排序
  const searchSessionsData = useMemo<CodingSession[]>(() => sessions.map(session => session.session_id === activeId ? { ...session, messages, status: running ? 'running' : session.status === 'running' ? 'idle' : session.status } : session), [sessions, activeId, messages, running]);
  const quickStarts = (
    <div className="codex-quick-starts">
      {(['Project', 'Changes', 'Fix'] as const).map((kind) => (
        <button key={kind} type="button" disabled={creating || restoring} onClick={() => {
          const prompt = t(`workbench.prompt${kind}`);
          handleInputChange(input && !input.endsWith('\n') ? `${input}\n${prompt}` : input + prompt);
          inputRef.current?.focus();
        }}>
          {kind === 'Project' ? <FolderTree size={15} /> : kind === 'Changes' ? <FileDiff size={15} /> : <Wrench size={15} />}
          <span>{t(`workbench.example${kind}`)}</span><ChevronRight size={13} />
        </button>
      ))}
    </div>
  );
  const workQuestion = ask?.session_id === activeId ? ask : null;
  // Attempt each head request only once, even if loading fails or the user closes it.
  useEffect(() => {
    if (!workPageActive || !activeId || !currentWorkView || openingApproval !== null) return;
    const first = visibleApprovals[0];
    if (!first) { autoOpenedApprovals.current.delete(activeId); return; }
    if (approvalReview && visibleApprovals.some(item => item.request_id === approvalReview.request_id)) return;
    if (autoOpenedApprovals.current.get(activeId) === first.request_id) return;
    autoOpenedApprovals.current.set(activeId, first.request_id);
    void openApproval(first.request_id);
  }, [activeId, currentWorkView, workPageActive, visibleApprovals, approvalReview, openingApproval, openApproval]);

  const recentWorkspaces = useMemo(() => {
    const seen = new Set<string>();
    const list: string[] = [];
    const push = (dir?: string | null) => {
      const trimmed = dir?.trim();
      if (!trimmed || seen.has(trimmed)) return;
      seen.add(trimmed);
      list.push(trimmed);
    };
    push(activeSession?.isolation?.source ?? activeSession?.working_directory);
    push(draftDirectory);
    push(defaultWorkspace);
    for (const key of viewDraftsRef.current.keys()) {
      if (key.startsWith(DRAFT_VIEW_KEY)) push(key.slice(DRAFT_VIEW_KEY.length));
    }
    for (const s of [...sessions].sort((a, b) => b.updated_at - a.updated_at)) {
      push(s.isolation?.source ?? s.working_directory);
    }
    return list;
  }, [activeSession?.working_directory, activeSession?.isolation?.source, draftDirectory, defaultWorkspace, sessions, draftRevision]);

  const handleOpenTerminalQuick = useCallback(() => {
    setFocusMode(false);
    setLeftDrawerOpen(false);
    setRightCollapsed(false);
    if (activeTermTab) selectTerminal(activeTermTab);
    else handleAddTermTab();
  }, [activeTermTab, selectTerminal, handleAddTermTab]);

  const handleCompactContext = useCallback(() => {
    if (!activeId || running) return;
    void sendContinuation('/compact', true);
  }, [activeId, running, sendContinuation]);

  const commandQuery = slashOpen ? slashQuery(input) : null;
  const commandOptions = useMemo(() => commandQuery === null ? [] : slashOptions(commandQuery, i18n.language),
    [commandQuery, i18n.language]);
  const slashText = parseSlashInput(input);
  useEffect(closeSlash, [activeId, closeSlash]);

  const runGoalPlanCommand = (text: string) => {
    if (!activeId || (running && text !== '/goal pause')) return;
    void invoke('coding_send_message', { sessionId: activeId, message: text }).catch(error => notifyError(String(error)));
  };

  const submitComposer = () => {
    const command = slashText?.command;
    closeSlash();
    if (command?.target === 'app') {
      if (slashText?.arg?.trim()) {
        notifyError(slashLabel('noArgs', i18n.language));
        return;
      }
      if (command.name === 'fork' && (running || !activeId || !messages.length)) {
        notifyError(slashLabel(running ? 'forkBusy' : 'noSession', i18n.language));
        return;
      }
      // Switching views snapshots the current draft synchronously.
      composerDraftRef.current = { ...composerDraftRef.current, text: '' };
      setInput('');
      switch (command.name) {
        case 'new': openDraftSession(activeSession?.isolation?.source ?? activeSession?.working_directory ?? draftDirectory); break;
        case 'fork': void handleFork(messages.length - 1); break;
        case 'model': modelTrigger.current?.focus(); modelTrigger.current?.click(); break;
        case 'search': setLeftDrawerOpen(false); setSessionSearchOpen(true); break;
        case 'focus': setLeftDrawerOpen(false); setFocusMode(previous => !previous); break;
        case 'terminal': handleOpenTerminalQuick(); break;
        case 'browser':
        case 'changes':
          setFocusMode(false);
          setLeftDrawerOpen(false);
          setRightCollapsed(false);
          setRightTab(command.name);
          break;
      }
      return;
    }
    const arg = slashText?.arg?.trim().toLowerCase() ?? '';
    const execution = !!arg && ((command?.name === 'goal' && slashNeedsModel(input) && !['resume', '继续'].includes(arg))
      || (command?.name === 'plan' && slashNeedsModel(input) && !['approve', '-approve'].includes(arg)));
    if (slashText && !execution && (draftImages.length || draftRefs.length)) {
      notifyError(slashLabel('attachments', i18n.language));
      return;
    }
    if (running && activeSession?.goal_status === 'active' && command?.name === 'goal' && ['pause', '暂停'].includes(arg)) {
      runGoalPlanCommand('/goal pause');
      setInput('');
      return;
    }
    void handleSend();
  };

  const completeSlash = (option: SlashOption) => {
    closeSlash();
    setInput(slashCompletion(option));
    inputRef.current?.focus();
  };

  const onSlashKey = (event: React.KeyboardEvent) => {
    if (mentionOpen && workspaceFiles.handleKey(event)) return true;
    if (commandQuery === null || event.shiftKey || event.ctrlKey || event.altKey || event.metaKey) return false;
    if (event.key === 'Escape') { closeSlash(); return true; }
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      if (!commandOptions.length) return false;
      const delta = event.key === 'ArrowDown' ? 1 : -1;
      setSlashSelected(index => (index + delta + commandOptions.length) % commandOptions.length);
      return true;
    }
    const option = commandOptions[slashSelected];
    if (!option) return false;
    if (event.key === 'Tab') { completeSlash(option); return true; }
    if (event.key === 'Enter') {
      const exact = input.trim().toLowerCase() === option.value.trim().toLowerCase();
      const alias = !slashText?.arg?.trim() && slashText?.command === option.command;
      const bare = !slashText?.arg?.trim() && input.trim().toLowerCase() === `/${option.command.name}` && slashSelected === 0;
      if (exact || alias || bare) submitComposer();
      else completeSlash(option);
      return true;
    }
    return false;
  };

  const showProjectSearch = () => { closeSlash(); setLeftDrawerOpen(false); showFiles('search'); };
  const showChanges = () => {
    setFocusMode(false); setLeftDrawerOpen(false); setRightCollapsed(false); setRightTab('changes');
  };
  const nextAttention = () => {
    const sorted = [...searchSessionsData].sort((a, b) => b.updated_at - a.updated_at);
    const start = sorted.findIndex(s => s.session_id === activeId) + 1;
    const next = [...sorted.slice(start), ...sorted.slice(0, start)].find(s =>
      s.stage === 'answer' || s.stage === 'blocked' || unreadSessions.has(s.session_id) ||
      ask?.session_id === s.session_id || (s.session_id === activeId && visibleApprovals.length));
    if (!next) { notifyError(t('workbench.nothingPending')); return; }
    setLeftDrawerOpen(false);
    if (next.session_id !== activeId) void switchSession(next);
    else document.querySelector('.codex-work-attention')?.scrollIntoView({ block: 'nearest' });
  };
  useWorkShortcuts(workPageActive && !sessionSearchOpen && !lightbox && !commandPaletteOpen, {
    sidebar: toggleLeftSidebar,
    palette: () => { closeFiles(); closeSlash(); setLeftDrawerOpen(false); setCommandPaletteOpen(true); },
    file: showProjectSearch,
    create: () => { closeFiles(); closeSlash(); setLeftDrawerOpen(false); void handleCreate(); },
    review: showChanges,
    attention: nextAttention,
    terminal: handleOpenTerminalQuick,
  });

  const visibleRechecks = currentWorkView ? approvalRechecks : [];
  const pendingActions = (workQuestion || visibleApprovals.length > 0 || visibleRechecks.length > 0) && <section className="codex-work-attention" aria-label={t('workbench.actionNeeded')}>
    <h3>{t('workbench.actionNeeded')}</h3>
    {visibleRechecks.map(item => <div className="codex-attention-row" key={item.request_id}>
      <span>{t('workbench.approvalRecheck', { tool: toolLabel(item.tool, t) })}</span>
      {canResume && !workQuestion && <button type="button" className="codex-goalplan-btn" onClick={() => void handleResume()}>{t('workbench.resumeConfirm')}</button>}
    </div>)}
    {visibleApprovals.map(item => <div className="codex-attention-item" key={item.request_id}>
      <div className="codex-attention-row">
        <span><Shield size={14} aria-hidden /> {t('workbench.approvalFor', { tool: toolLabel(item.tool, t) })}</span>
        <button type="button" className="codex-goalplan-btn" disabled={openingApproval !== null}
          aria-expanded={approvalReview?.request_id === item.request_id}
          onClick={() => approvalReview?.request_id === item.request_id ? setApprovalReview(null) : void openApproval(item.request_id)}>
          {approvalReview?.request_id === item.request_id ? t('workbench.dismiss') : t('workbench.reviewAction')}
        </button>
      </div>
      {workPageActive && approvalReview?.request_id === item.request_id && <ConfirmToast inline key={item.request_id}
        requestId={item.request_id} tool={approvalReview.tool} reason={approvalReview.reason} args={approvalReview.arguments}
        riskLevel={approvalReview.risk_level} allowAlwaysScope={approvalReview.allow_always_scope} charId={approvalReview.char_id}
        onDone={() => { setApprovalReview(current => current?.request_id === item.request_id ? null : current); void syncWorkView(); }} />}
    </div>)}
    {workQuestion && <WorkQuestionCard key={workQuestion.question_id} question={workQuestion} onDone={() => { setAsk(null); void syncWorkView(); }} />}
  </section>;
  const isolationReview = currentWorkView && activeId && activeSession?.isolation
    ? <WorkIsolationReview key={`isolation:${activeId}`} sessionId={activeId} source={activeSession.isolation.source} running={running} />
    : null;

  const goalPlanBar = (
    <GoalPlanBar
      key={activeId}
      goal={activeSession?.goal ?? null}
      goalStatus={activeSession?.goal_status}
      plan={activeSession?.plan ?? null}
      planMode={activeSession?.plan_mode ?? false}
      canApprove={activeSession?.plan_draft_index != null}
      running={running}
      onRun={runGoalPlanCommand}
    />
  );

  const snowy = workPageActive && !restoring;
  const composer = (
    <div ref={cardRef} className="codex-composer" aria-busy={creating || restoring} {...(restoring || (!activeId && creating) ? { inert: '' } : {})}>
      {draftImages.length > 0 && (
        <AttachmentRail
          items={draftImages}
          onOpen={(item, origin) => setLightbox({
            src: item.previewUrl,
            alt: item.file.name || t('mind_inspector.code_attach_image'),
            origin,
          })}
          onRemove={(item) => removeImage(item.id)}
        />
      )}
      {draftRefs.length > 0 && (
        <div className="codex-fileref-rail">
          <span className="codex-fileref-rail-label">
            <FileText size={11} /> {t('mind_inspector.code_at_header')}
          </span>
          {draftRefs.map((r) => (
            <span key={r.path} className="codex-fileref-chip" title={r.path}>
              <span className="codex-fileref-name">{r.label.split('/').pop()}</span>
              {r.label.includes('/') && <span className="codex-fileref-path">{r.label.slice(0, r.label.lastIndexOf('/'))}</span>}
              <button
                type="button"
                className="codex-fileref-remove"
                title={t('mind_inspector.code_attach_remove')}
                onClick={() => removeRef(r.path)}
              >
                <X size={10} />
              </button>
            </span>
          ))}
        </div>
      )}
      {navigation && typeof todoPlan === 'string' && todoPlan.trim() && (
        <div className="codex-recover-send">
          <span style={{ minWidth: 0, overflow: 'hidden', whiteSpace: 'nowrap', textOverflow: 'ellipsis' }} title={todoPlan}>{todoPlan}</span>
          <button type="button" disabled={!!input.trim() || !!workQuestion} onClick={() => {
            setInput(`/plan “${todoPlan.trim()}”`);
            navigation.clearPageParams();
            inputRef.current?.focus();
          }}>{t('tool_confirm.todo_insert')}</button>
          <button type="button" onClick={navigation.clearPageParams}>{t('tool_confirm.todo_dismiss')}</button>
        </div>
      )}
      <WorkAttentionBar
        currentSessionId={activeId}
        sessions={sessions}
        onOpenSession={(sessionId) => {
          const target = sessions.find((session) => session.session_id === sessionId);
          if (target) void switchSession(target);
        }}
      />
      <WorkTaskDock key={`dock:${activeId}`} tasks={workTasks} onUnavailable={() => {
        setFocusMode(false); setLeftDrawerOpen(false); setRightCollapsed(false); setRightTab('workflow');
        notifyError(t('workbench.taskFallback'));
      }} />
      {activeId && failedDrafts[activeId] && <div className="codex-recover-send" role="status">
        {t('workbench.sendFailedKept')}
        <button type="button" onClick={() => {
          const failed = failedDrafts[activeId];
          updateComposer(activeId, draft => mergeDrafts(failed, draft));
          setFailedDrafts(previous => { const next = { ...previous }; delete next[activeId]; return next; });
        }}>{t('workbench.mergeUnsent')}</button>
      </div>}
      <WorkInputQueue key={activeId ?? 'draft'} controller={pendingInputs} />
      {pendingAttachments.current.has(viewKeyRef.current) && <div role="status" className="codex-upload-progress">{t('workbench.addingFiles')}</div>}
      <div className="codex-composer-input-row" ref={composerRef}>
        <ComposerEditor
          ref={inputRef}
          value={input}
          onChange={handleInputChange}
          onSubmit={submitComposer}
          onCommandKey={onSlashKey}
          commandListId={mentionOpen ? workspaceFiles.listId : commandQuery !== null ? WORK_SLASH_LIST_ID : undefined}
          commandOptionId={mentionOpen ? workspaceFiles.optionId : commandQuery !== null && commandOptions[slashSelected] ? workSlashOptionId(slashSelected) : undefined}
          onEscape={() => {
            closeSlash();
            closeFiles();
          }}
          onPasteFiles={addImages}
          placeholder={running
            ? t('mind_inspector.code_input_thinking')
            : t('mind_inspector.code_input_compose')}
          ghostSuggestion={
            !running && !workQuestion && commandQuery === null && !mentionOpen && activeId
              ? (nextStepSuggestions[activeId] ?? '')
              : ''
          }
          onAcceptGhost={(text) => {
            if (activeId) {
              dismissedSuggestionsRef.current.set(activeId, text);
              setNextStepSuggestions((prev) => {
                if (!(activeId in prev)) return prev;
                const next = { ...prev };
                delete next[activeId];
                return next;
              });
            }
            setInput(text);
          }}
          onDismissGhost={() => {
            if (activeId && nextStepSuggestions[activeId]) {
              dismissedSuggestionsRef.current.set(activeId, nextStepSuggestions[activeId]);
              setNextStepSuggestions((prev) => {
                if (!(activeId in prev)) return prev;
                const next = { ...prev };
                delete next[activeId];
                return next;
              });
            }
          }}
        />
      </div>
      <div className="codex-composer-toolbar">
        <div className="codex-composer-left">
          <button
            type="button"
            title={t('workbench.attachFiles')}
            onClick={() => void handleAttachClick()}
            className="codex-icon-btn"
          >
            <Plus size={15} />
          </button>
          <button ref={slashTrigger} type="button" className="codex-icon-btn codex-slash-trigger"
            aria-label={slashLabel('menu', i18n.language)} title={slashLabel('menu', i18n.language)}
            aria-expanded={commandQuery !== null} aria-haspopup="listbox"
            aria-controls={commandQuery !== null ? WORK_SLASH_LIST_ID : undefined}
            disabled={input.trim() !== '' && slashQuery(input) === null}
            onClick={() => {
              if (commandQuery !== null) { closeSlash(); return; }
              if (!input.trim()) setInput('/');
              setSlashSelected(0);
              setSlashOpen(true);
              inputRef.current?.focus();
            }}>
            <span aria-hidden="true">/</span>
          </button>
          <PermissionDropdown value={activeSession ? permission : draftPermission} onChange={handlePermissionChange} />
        </div>
        <div className="codex-composer-right">
          {/* P0-3: 输入框底栏紧凑上下文环形胶囊 */}
          <ContextRingPill session={activeSession} running={running} onCompact={handleCompactContext} />
          {/* 模型选择下拉框始终展示：即便未选择工作区（无激活会话）也允许切换全局工作模型 */}
          <ModelDropdown
            model={modelName}
            reasoningLevel={reasoningLevel}
            locked={running || modelSettingsBusy}
            onModelChange={handleModelChange}
            onReasoningChange={handleReasoningChange}
            highlight={modelHighlight}
            onOpenSettings={openLlmSettings}
            triggerRef={modelTrigger}
          />
          <button
            type="button"
            onClick={() => void toggleVoiceRecording()}
            title={voiceRecording ? t('mind_inspector.code_voice_stop') : t('mind_inspector.code_voice_start')}
            className={`codex-voice-btn${voiceRecording ? ' recording' : ''}`}
          >
            <Mic size={14} />
          </button>
          {running ? (
            <div className="codex-running-actions">
              {canSend && (
                <>
                  {!slashText && <button
                    type="button"
                    onClick={() => void handleSend(true)}
                    disabled={pendingInputs.busy}
                    title={t('mind_inspector.code_steer_hint')}
                    aria-label={t('mind_inspector.code_steer_aria')}
                    className="codex-queue-steer-btn"
                  >
                    <ArrowUp size={13} />
                    <span>引导</span>
                  </button>}
                  <button
                    type="button"
                    onClick={submitComposer}
                    disabled={pendingInputs.busy}
                    title={t('mind_inspector.code_queue_hint')}
                    aria-label={t('mind_inspector.code_queue_aria')}
                    className="codex-queue-send-btn"
                  >
                    <Send size={13} />
                  </button>
                </>
              )}
              <button
                type="button"
                onClick={() => void handleCancel()}
                title={t('mind_inspector.code_stop')}
                className="codex-send-btn codex-stop"
              >
                <Square size={13} />
              </button>
            </div>
          ) : (
            <button
              type="button"
              onClick={() => canResume ? void handleResume() : submitComposer()}
              disabled={!canSend && !canResume}
              aria-label={canResume ? t('workbench.resumeTask') : t('mind_inspector.code_send_hint')}
              title={canResume ? t('workbench.resumeTask') : canSend ? t('mind_inspector.code_send_hint') : t('mind_inspector.code_send_disabled')}
              className="codex-send-btn"
            >
              {canResume ? <Play size={14} /> : <Send size={14} />}
            </button>
          )}
        </div>
      </div>
    </div>
  );

  const summary = (
    <PinnedSummary
      key={`${activeId ?? draftKey}:${activeSession?.working_directory || draftDirectory}:${draftIsolated}`}
      workingDirectory={activeSession?.working_directory || draftDirectory}
      visible={workPageActive && summaryOpen}
      readOnlySource={!activeId && draftIsolated}
      revision={gitRevision}
      sessionId={activeId}
      sessionRunning={running}
      sessionIsolated={Boolean(activeSession?.isolation)}
      onSessionUpdated={updated => {
        setSessions(prev => prev.map(s => s.session_id === updated.session_id ? {
          ...s, working_directory: updated.working_directory, isolation: updated.isolation ?? s.isolation,
        } : s));
        void syncWorkView();
      }}
    />
  );
  return (
    <MarkdownFileContext.Provider value={mdFileCtx}>
    <div className={`codex-theme workbench-root${focusMode ? ' focus-mode' : ''}${previewFullView ? ' preview-full-view' : ''}`} ref={rootRef} onScrollCapture={scheduleScrollSave} data-right-drawer={layout.rightDrawer || undefined}>
      {(layout.rightDrawer || leftDrawer) && <button type="button" className="codex-drawer-backdrop" aria-label={t('workbench.dismiss')} onClick={() => { setLeftDrawerOpen(false); if (layout.rightDrawer) setRightCollapsed(true); }} />}
      {/* ===== 左侧：任务会话栏 ===== */}
      {leftPeekAvailable && <div className="codex-sidebar-peek-spacer" aria-hidden />}
      <aside
        className={`codex-sidebar ${shownLeftCollapsed ? 'collapsed' : ''}${layout.autoLeft && !leftDrawer && !leftPeekVisible ? ' auto-collapsed' : ''}${leftDrawer ? ' drawer' : ''}${leftPeekAvailable ? ' hover-peek' : ''}${leftPeekVisible ? ' peek-open' : ''}${resizing === 'left' ? ' resizing' : ''}`}
        style={{ width: shownLeftCollapsed ? 54 : Math.min(leftWidth, rootWidth - 20) }}
        onMouseEnter={cancelLeftPeekClose}
        onMouseLeave={() => { if (leftPeekAvailable) closeLeftPeekLater(); }}
        onKeyDown={(event) => { if (event.key === 'Escape' && leftPeekVisible) { cancelLeftPeekClose(); setLeftPeekOpen(false); } }}
        role={leftDrawer ? 'dialog' : 'complementary'}
        data-browser-overlay={leftPeekVisible || leftDrawer || undefined}
        aria-label={t('mind_inspector.code_expand_left')}
        aria-modal={leftDrawer || undefined}
      >
        <div className="codex-brand">
          {/* 品牌标题不随收起卸载：卸载的话动画一开始标题就没了，只剩宽度在缩，
              看起来是「内容闪一下 → 空条收缩」。改由 CSS 淡出 + 收掉占位。 */}
          <span className="codex-brand-title">
            <Code2 size={22} strokeWidth={1.6} />
            Work
          </span>
          <button
            type="button"
            onClick={toggleLeftSidebar}
            onMouseEnter={openLeftPeek}
            aria-expanded={!shownLeftCollapsed}
            className="codex-sidebar-collapse-btn"
            /* 提示里带上快捷键，否则 Ctrl+B 没人发现得了。
               本工程为 Windows 目标，直接写 Ctrl+B，不做平台判定。 */
            title={`${layout.leftCollapsed && !leftDrawer ? t('mind_inspector.code_expand_left') : t('mind_inspector.code_collapse_left')} (Ctrl+B)`}
            aria-label={`${layout.leftCollapsed && !leftDrawer ? t('mind_inspector.code_expand_left') : t('mind_inspector.code_collapse_left')} (Ctrl+B)`}
          >
            {layout.leftCollapsed && !leftDrawer ? <PanelLeftOpen size={16} /> : <PanelLeftClose size={16} />}
          </button>
        </div>
        {/* 会话列表与新建按钮同样常驻渲染，收起时由 CSS 淡出 + 收掉占位，
            这样宽度动画期间内容是「跟着滑走」而不是「先消失再收缩」。 */}
        <div className="codex-new-row" ref={newMenuRef} {...(shownLeftCollapsed ? { inert: '' } : {})}>
            <button type="button" onClick={() => void handleCreate()} disabled={creating} className="codex-new-btn">
              <Plus size={15} />
              {t('mind_inspector.code_new_session', { defaultValue: '新建任务' })}
            </button>
            {/* 下拉箭头：保留手动指定工作区的入口（主点击走默认工作区，不再弹框） */}
            <button
              type="button"
              disabled={creating}
              className={`codex-new-caret ${newMenuOpen ? 'open' : ''}`}
              onClick={() => setNewMenuOpen((v) => !v)}
              title={t('mind_inspector.code_new_session_options', { defaultValue: '新建任务选项' })}
              aria-label={t('mind_inspector.code_new_session_options', { defaultValue: '新建任务选项' })}
              aria-expanded={newMenuOpen}
            >
              <ChevronDown size={13} />
            </button>
            {newMenuOpen && (
              <div className="codex-dropdown-menu codex-new-menu">
                <button
                  type="button"
                  className="codex-dropdown-item"
                  onClick={() => { setNewMenuOpen(false); void handleCreate(); }}
                >
                  <span style={{ display: 'inline-flex', color: 'var(--codex-ink-faint)' }}><Folder size={14} /></span>
                  <span style={{ flex: 1 }}>
                    {defaultWorkspace
                      ? t('mind_inspector.code_new_session_default')
                      : t('mind_inspector.code_new_session_blank')}
                  </span>
                </button>
                <div className="codex-new-menu-hint" title={defaultWorkspace}>
                  {defaultWorkspace || t('mind_inspector.code_new_session_no_default')}
                </div>
                <div className="codex-dropdown-sep" />
                <button
                  type="button"
                  className="codex-dropdown-item"
                  onClick={() => { setNewMenuOpen(false); void handleCreateWithPick(); }}
                >
                  <span style={{ display: 'inline-flex', color: 'var(--codex-ink-faint)' }}><FolderOpen size={14} /></span>
                  <span style={{ flex: 1 }}>{t('mind_inspector.code_new_session_pick')}</span>
                </button>
                <div className="codex-new-menu-hint">{t('mind_inspector.code_new_session_pick_hint')}</div>
              </div>
            )}
        </div>

        <div className="codex-sidebar-scroll" {...(shownLeftCollapsed ? { inert: '' } : {})}>
          {(activeSession?.working_directory || draftDirectory) ? (
            <div className="codex-sidebar-section codex-tree-section">
              <button
                type="button"
                className="codex-sidebar-label codex-tree-label"
                onClick={() => setWorkspaceTreeOpen((open) => !open)}
                aria-expanded={workspaceTreeOpen}
              >
                <FolderTree size={12} />
                {!activeId && draftIsolated ? t('workbench.sourceFiles') : t('mind_inspector.code_workspace_files', { defaultValue: '工作区文件' })}
                <ChevronDown className={workspaceTreeOpen ? '' : 'collapsed'} size={12} />
              </button>
              {workspaceTreeOpen && (
                <Suspense fallback={<div className="codex-tree-loading"><Loader2 size={13} className="codex-spin" /></div>}>
                  <WorkspaceFileTree
                    key={`${activeId}:${activeSession?.working_directory || draftDirectory}`}
                    root={activeSession?.working_directory || draftDirectory}
                    onOpenFile={openPreview}
                  />
                </Suspense>
              )}
            </div>
          ) : null}

          <SessionSidebar sessions={searchSessionsData} activeId={activeId} unread={unreadSessions} pinned={pinnedSessions} waitingId={workQuestion?.session_id}
            onSelect={switchSession} onContextMenu={(session, event) => setSessionMenu({ id: session.session_id, x: event.clientX, y: event.clientY })}
            onSearch={() => { setLeftDrawerOpen(false); setSessionSearchOpen(true); }} workspaceName={workspaceDisplayName}
            onOpenProject={path => { void invoke('coding_reveal_in_explorer', { path }).catch(error => notifyError(String(error))); }}
            onNewProjectSession={path => openDraftSession(path)} onRenameProject={startRenameWorkspace} onDeleteProject={path => { void confirmDialog(t('mind_inspector.code_delete_workspace_confirm', { name: workspaceDisplayName(path) }), { title: t('mind_inspector.code_delete_confirm_title'), kind: 'warning' }).then(confirmed => { if (confirmed) void deleteWorkspace(path); }); }} projectControllers={projectControllers} onToggleProjectCompanion={(path, cid, allowed) => { void toggleProjectCompanion(path, cid, allowed); }} onHoverStart={cancelLeftPeekClose} onHoverEnd={() => { if (leftPeekAvailable) closeLeftPeekLater(); }} />

        </div>
        {typeof document !== 'undefined' && createPortal(<>
          {sessionMenu && (
            <div className="codex-theme codex-session-context-menu" role="menu" data-browser-overlay="true" style={{ left: sessionMenu.x, top: sessionMenu.y }} onMouseDown={(e) => e.stopPropagation()} onContextMenu={(e) => e.preventDefault()}>
              <button type="button" onClick={() => void handleSessionContextAction('rename')}>{t('mind_inspector.code_rename')}</button>
              <button type="button" onClick={() => void handleSessionContextAction('pin')}>{pinnedSessions.has(sessionMenu.id) ? t('mind_inspector.code_unpin') : t('mind_inspector.code_pin')}</button>
              <button type="button" onClick={() => void handleSessionContextAction('unread')}>{unreadSessions.has(sessionMenu.id) ? t('mind_inspector.code_mark_read') : t('mind_inspector.code_mark_unread')}</button>
              <button type="button" onClick={() => void handleSessionContextAction('fork')}>{t('mind_inspector.code_fork')}</button>
              <button type="button" className="danger" onClick={() => void handleSessionContextAction('delete')}>{t('mind_inspector.code_delete_forever')}</button>
            </div>
          )}
          {renamingWorkspace && <div className="codex-session-modal-backdrop" data-browser-overlay="true" onMouseDown={() => setRenamingWorkspace(null)}>
            <form role="dialog" aria-modal="true" aria-label={t('mind_inspector.code_rename')} className="codex-theme codex-session-modal" onMouseDown={event => event.stopPropagation()} onSubmit={event => { event.preventDefault(); commitRenameWorkspace(); }}>
              <h3>{t('mind_inspector.code_rename')}</h3><input autoFocus required aria-label={t('mind_inspector.code_rename')} value={renameDraft} onChange={event => setRenameDraft(event.target.value)} onKeyDown={event => { if (event.key === 'Escape') setRenamingWorkspace(null); }} />
              <div className="codex-session-modal-actions"><button type="button" onClick={() => setRenamingWorkspace(null)}>{t('mind_inspector.code_cancel')}</button><button type="submit" className="primary">{t('mind_inspector.code_save')}</button></div>
            </form></div>}
          {renameSessionId && (
            <div className="codex-session-modal-backdrop" data-browser-overlay="true" onMouseDown={() => setRenameSessionId(null)}>
              <div className="codex-theme codex-session-modal" role="dialog" aria-modal="true" aria-label={t('mind_inspector.code_rename_session')} onMouseDown={(e) => e.stopPropagation()}>
                <h3>{t('mind_inspector.code_rename_session')}</h3>
                <input autoFocus value={renameSessionDraft} onChange={(e) => setRenameSessionDraft(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter') void commitSessionRename(); else if (e.key === 'Escape') setRenameSessionId(null); }} />
                <div className="codex-session-modal-actions"><button type="button" onClick={() => setRenameSessionId(null)}>{t('mind_inspector.code_cancel')}</button><button type="button" className="primary" onClick={() => void commitSessionRename()}>{t('mind_inspector.code_save')}</button></div>
              </div>
            </div>
          )}
          {deleteSessionId && (
            <div className="codex-session-modal-backdrop" data-browser-overlay="true" onMouseDown={() => setDeleteSessionId(null)}>
              <div className="codex-theme codex-session-modal" role="dialog" aria-modal="true" aria-label={t('mind_inspector.code_delete_session_title')} onMouseDown={(e) => e.stopPropagation()}><h3>{t('mind_inspector.code_delete_session_title')}</h3><p>{t('mind_inspector.code_delete_session_note')}</p><div className="codex-session-modal-actions"><button type="button" onClick={() => setDeleteSessionId(null)}>{t('mind_inspector.code_cancel')}</button><button type="button" className="danger" onClick={() => { setDeleteSessionId(null); void handleDelete(deleteSessionId, true); }}>{t('mind_inspector.code_delete_forever')}</button></div></div>
            </div>
          )}
        </>, getMindPortalRoot() ?? document.body)}
      </aside>

      {/* 拖拽手柄常驻（收起时淡出并停用），否则它一消失布局会瞬跳 6px */}
      <div
        className={`codex-resize-handle left${layout.leftCollapsed || leftDrawer ? ' hidden' : ''}`}
        onMouseDown={(e) => startResize(e, 'left')}
      />

      {/* ===== 中央：对话区 ===== */}
      <main className="codex-main" {...(layout.rightDrawer || leftDrawer ? { inert: '' } : {})}>
        <header className="codex-topbar">
          <div className="codex-path-wrap" ref={workspaceMenuRef}>
            <button
              type="button"
              className="codex-path codex-path-btn"
              onClick={() => setWorkspaceMenuOpen(v => !v)}
              aria-expanded={workspaceMenuOpen}
              title={t('mind_inspector.code_workspace_switch_hint')}
            >
              <FolderOpen size={13} style={{ flexShrink: 0 }} />
              <span className="codex-topbar-context">
                <span className="codex-topbar-title">
                  {activeSession?.title
                    || (draftWorkspace !== null
                      ? t('mind_inspector.code_new_session', { defaultValue: '新会话' })
                      : t('mind_inspector.code_untitled', { defaultValue: '未命名' }))}
                </span>
                <span className="codex-topbar-path" title={activeSession?.working_directory || draftDirectory || defaultWorkspace}>
                  <bdi dir="ltr">{activeSession?.working_directory || draftDirectory || defaultWorkspace || t('mind_inspector.code_no_workspace')}</bdi>
                </span>
              </span>
              <ChevronDown size={12} className="codex-path-caret" />
            </button>
            {workspaceMenuOpen && (
              <div className="codex-dropdown-menu codex-ws-menu" role="menu">
                <button
                  type="button"
                  role="menuitem"
                  className="codex-dropdown-item codex-ws-pick-item"
                  onClick={() => { setWorkspaceMenuOpen(false); void handleCreateWithPick(); }}
                >
                  <FolderOpen size={14} />
                  <span>{t('workbench.envChoose')}…</span>
                </button>
                {recentWorkspaces.length > 0 && <div className="codex-dropdown-sep" />}
                {recentWorkspaces.slice(0, 8).map(dir => (
                  <button
                    key={dir}
                    type="button"
                    role="menuitem"
                    className="codex-dropdown-item"
                    title={dir}
                    onClick={() => { setWorkspaceMenuOpen(false); openDraftSession(dir); }}
                  >
                    <Folder size={13} style={{ flexShrink: 0, color: 'var(--codex-ink-faint)' }} />
                    <span className="codex-ws-item-label">{workspaceDisplayName(dir)}</span>
                    {(activeSession?.working_directory === dir || (!activeSession && draftDirectory === dir)) && (
                      <Check size={12} style={{ flexShrink: 0, color: 'var(--codex-accent)' }} />
                    )}
                  </button>
                ))}
              </div>
            )}
          </div>
          <div className="codex-topbar-actions">
            {activeId && <WorkMemoryPanel key={activeId} sessionId={activeId} />}
            <TopbarGitPill
              workingDirectory={activeSession?.working_directory || draftDirectory}
              key={activeSession?.working_directory || draftDirectory}
              pinnedOpen={summaryOpen}
              source={!activeId && draftIsolated}
              revision={gitRevision}
              onToggle={togglePinnedSummary}
            />
            <button
              type="button"
              className="codex-icon-btn"
              title={t('mind_inspector.code_open_terminal')}
              aria-label={t('mind_inspector.code_open_terminal')}
              onClick={handleOpenTerminalQuick}
            >
              <TerminalIcon size={14} />
            </button>
            <button
              type="button"
              className="codex-icon-btn"
              title={t('mind_inspector.code_command_palette')}
              aria-label={t('mind_inspector.code_command_palette')}
              aria-keyshortcuts="Control+K Meta+K"
              onClick={() => { setLeftDrawerOpen(false); setCommandPaletteOpen(true); }}
            >
              <Search size={15} aria-hidden />
            </button>
            <button type="button" className="codex-icon-btn" aria-pressed={focusMode} title={t(focusMode ? 'workbench.focusExit' : 'workbench.focus')} aria-label={t(focusMode ? 'workbench.focusExit' : 'workbench.focus')} onClick={() => { setLeftDrawerOpen(false); setFocusMode((mode) => !mode); }}>
              {focusMode ? <Minimize2 size={15} /> : <Maximize2 size={15} />}
            </button>

              {!running && stoppedSeconds !== undefined && <span className="codex-working">{t('workbench.stoppedAfter', { seconds: stoppedSeconds })}</span>}
              {running && (
                <span className="codex-working">
                  {t('mind_inspector.code_working', { defaultValue: '工作中…' })}
                  <TurnElapsedClock startMs={turnStart} minMs={15_000} style={{ fontSize: 11.5, color: 'var(--codex-ink-faint)' }} />
                </span>
              )}
              <button
                type="button"
                onClick={togglePinnedSummary}
                title={summaryOpen
                  ? t('mind_inspector.pinned_hide')
                  : t('mind_inspector.pinned_show')}
                aria-label={summaryOpen
                  ? t('mind_inspector.pinned_hide')
                  : t('mind_inspector.pinned_show')}
                aria-pressed={summaryOpen}
                className="codex-icon-btn"
                style={{ background: summaryOpen ? 'var(--codex-tape-blue)' : 'var(--codex-tape-yellow)' }}
              >
                <StickyNote size={15} />
              </button>
              <button
                type="button"
                onClick={toggleRightSidebar}
                title={layout.rightCollapsed ? t('mind_inspector.code_expand_right') : t('mind_inspector.code_collapse_right')}
                aria-label={layout.rightCollapsed ? t('mind_inspector.code_expand_right') : t('mind_inspector.code_collapse_right')}
                aria-expanded={!layout.rightCollapsed}
                className="codex-icon-btn"
                style={{ background: layout.rightCollapsed ? 'var(--codex-tape-yellow)' : 'var(--codex-tape-blue)' }}
              >
                {layout.rightCollapsed ? <PanelRightOpen size={15} /> : <PanelRightClose size={15} />}
              </button>
            </div>
          </header>

        {pageError && (
          <div className="codex-page-error" role="alert">
            <span className="codex-page-error-text">{pageError}</span>
            <button
              type="button"
              className="codex-page-error-close"
              aria-label={t('mind_inspector.code_close', { defaultValue: '关闭' })}
              onClick={() => setPageError(null)}
            >
              <X size={14} />
            </button>
          </div>
        )}

        {/* 顶栏以下是一条横向带。置顶摘要是「贴在右边缘的一条信息列」：
            对话区 / 输入区 / 统计行统一用 padding-right 让出 --codex-pinned-reserve，
            面板绝对定位浮在那块留白上——所以它既不盖正文，又不会把对话滚动条挤到
            自己左边（滚动条属于铺满整条宽度的 `.codex-chat`，始终在最右侧）。
            让位规则是 `max(主题基准内边距, 留白)`：展开时正文右缘停在面板左侧
            PINNED_GAP_W 处，收起时 max() 取回基准值、左右内边距重新对称。
            呼出 / 收起是**两轴同时**的：横向宽度 0 ↔ 250（这条保证任何一帧都不
            压住正文），纵向由 CSS 的 `clip-path` 从上往下揭开 / 从下往上收掉。
            拖拽调宽期间（resizing）要关掉过渡，否则宽度被缓动拖住，手感会变成
            「橡皮筋追鼠标」——和两侧边栏同一个道理。
            宽度变量挂在 `.codex-main-col` 上，面板与四处让位共用同一个源。 */}
        <div
          ref={mainBodyRef}
          className={`codex-main-body${resizing ? ' resizing' : ''}`}
        >
          <div
            className={`codex-main-col${pinnedVisible && !pinnedAvailable ? ' auto-summary-hidden' : ''}`}
            style={{
              // 固定宽度：显隐动画只做纵向裁剪。
              '--codex-pinned-w-expanded': `${pinnedWidth}px`,
              // 为面板让出的总宽度（面板 + 呼吸缝）。收起时必须是 0——
              // 若留着呼吸缝，正文会一直偏左，左右内边距不再对称。
              // 不加滚动条宽：槽位于 `.codex-chat` 的 border 与 padding 之间，
              // 正文可用宽本来就扣掉了它，所以 padding-right 给到「面板 + 缝」
              // 就足以让正文右缘停在面板左侧 PINNED_GAP_W 处。
              '--codex-pinned-reserve': shownPinned
                ? `${pinnedWidth + PINNED_GAP_W}px`
                : '0px',
              '--codex-sb-w': `${scrollbarW}px`,
            } as React.CSSProperties}
          >
            <div className="codex-chat-area">
              {snowy && !input && !draftImages.length && !draftRefs.length && <Snowfall local={!isEmptyChat} />}
              <div ref={scrollRef} onScroll={onScroll} className="codex-chat">
                {!activeSession ? (
                  <div className="codex-empty">
                    <div className="codex-hero">
                      <div className="codex-hero-title">
                        {t('mind_inspector.code_hero_title', { defaultValue: '你想让我帮你做什么？' })}
                      </div>
                      {/* 草稿态：会话还没落库，明确告诉用户"发出去才建"，避免以为点了没反应 */}
                      {draftWorkspace !== null && (
                        <div className="codex-hero-sub">
                          {t('mind_inspector.code_draft_hint', { defaultValue: '发送第一条消息后才会创建这个会话' })}
                        </div>
                      )}
                    </div>
                    <div className="codex-composer-inner" style={{ width: '100%' }}>
                      {pendingActions}
                      {snowy && <ComposerSnow shelf={shelf} dock />}
                      <ComposerEnvDock
                        key={draftDirectory}
                        disabled={creating || restoring || !workPageActive}
                        onBranchChanged={() => setGitRevision(v => v + 1)}
                        workspace={draftDirectory || defaultWorkspace || ''}
                        hasCustomDraftWorkspace={Boolean(draftDirectory && draftDirectory !== defaultWorkspace)}
                        recentWorkspaces={recentWorkspaces}
                        hasDraft={dir => {
                          const key = draftViewKey(dir);
                          const draft = viewDraftsRef.current.get(key);
                          return pendingAttachments.current.has(key) || !!(draft?.text || draft?.images.length || draft?.refs.length);
                        }}
                        workspaceName={workspaceDisplayName}
                        isolated={draftIsolated}
                        startBranch={draftBranch}
                        onStartBranch={setDraftBranch}
                        onIsolatedChange={enabled => { setDraftIsolated(enabled); if (!enabled) setDraftBranch(''); }}
                        onPickWorkspace={() => void handleCreateWithPick()}
                        onSelectWorkspace={(dir) => openDraftSession(dir)}
                        onClearDraftWorkspace={() => openDraftSession('')}
                      />
                      {composer}
                    </div>
                    {quickStarts}
                  </div>
                ) : isEmptyChat ? (
                  <div className="codex-empty">
                    <div className="codex-hero">
                      <div className="codex-hero-title">
                        <Code2 size={26} strokeWidth={1.5} />
                        {activeSession.title || t('mind_inspector.code_untitled', { defaultValue: '未命名' })}
                      </div>
                      <div className="codex-hero-sub">
                        {activeSession.working_directory || t('mind_inspector.code_no_workspace')}
                      </div>
                    </div>
                    {isolationReview}
                    <div className="codex-composer-inner" style={{ width: '100%' }}>
                      {pendingActions}{goalPlanBar}
                      {snowy && <ComposerSnow shelf={shelf} />}
                      {composer}
                    </div>
                    {quickStarts}
                  </div>
                ) : (
                  <>
                    <div className="codex-chat-inner">
                      {groupChatMessages(messages, running && !summarizing).map((it) => {
                        if (it.kind === 'group') {
                          return (
                            <React.Fragment key={`grp-${it.index}`}>
                            <ToolActivity
                              msgs={it.msgs}
                              settled={it.settled}
                              completed={it.completed}
                              sessionRunning={running && !summarizing}
                              cwd={activeSession?.working_directory ?? ''}
                            />
                            {it.msgs.map(delegatedTask).map(job => job &&
                              <WorkTaskInlineCard key={job} task={workTasks.byId.get(job)} />)}
                            </React.Fragment>
                          );
                        }
                        const { msg, index: i } = it;
                        if (msg.role === 'tool_use' || msg.role === 'tool_result') {
                          // 后端聚合落库的"工具调用意图"消息（record_assistant_tool_calls：
                          // 无 tool_name / tool_call_id，tool_arguments 是整个调用数组）。
                          // 逐个调用的参数与结果已由 tool_result 消息完整承载，这里跳过渲染，
                          // 否则会出现一张空标题、正文为整段 JSON、永远"运行中"的大空块。
                          if (msg.role === 'tool_use' && !msg.tool_name) return null;
                          const wfRun =
                            msg.role === 'tool_result' &&
                            msg.tool_name === 'run_workflow' &&
                            tryParseWorkflowRun(msg.content);
                          if (wfRun) {
                            return <WorkflowVizCard key={`${msg.tool_call_id ?? i}-${i}`} run={wfRun} />;
                          }
                          const lsp = msg.role === 'tool_result' && msg.tool_name === 'lsp_query'
                            ? parseLspResult(msg.content)
                            : null;
                          if (lsp) {
                            return (
                              <LspVizCard
                                key={`${msg.tool_call_id ?? i}-${i}`}
                                parsed={lsp}
                                cwd={activeSession?.working_directory ?? ''}
                              />
                            );
                          }
                          // 派发后台任务的那条工具结果后面跟一张同源任务卡：
                          // 任务号来自宿主写的 `job_<n>` 文本，不依赖模型自述。
                          const delegatedJob = delegatedTask(msg);
                          return (
                            <React.Fragment key={`${msg.tool_call_id ?? i}-${i}`}>
                              <ToolCallRow
                                name={msg.tool_name ?? ''}
                                argumentsJson={
                                  msg.tool_arguments
                                    ? typeof msg.tool_arguments === 'string'
                                      ? msg.tool_arguments
                                      : JSON.stringify(msg.tool_arguments)
                                    : ''
                                }
                                result={msg.role === 'tool_result' ? msg.content : undefined}
                                success={msg.tool_success ?? null}
                                running={msg.role === 'tool_use' && running}
                                stopped={msg.role === 'tool_use' && !running}
                                durationMs={msg.tool_duration_ms ?? null}
                                cwd={activeSession?.working_directory ?? ''}
                              />
                              {delegatedJob && <WorkTaskInlineCard task={workTasks.byId.get(delegatedJob)} />}
                            </React.Fragment>
                          );
                        }
                        return (
                          <React.Fragment key={i}>
                            {/* 轮首锚点：定位轨据此判断当前停留在哪一轮、以及点击后滚到哪。
                                轮首必然是用户消息（工具消息只会落进 ToolActivity），
                                所以只需在这一支投放。 */}
                            {msg.role === 'user' && (
                              <div className="codex-turn-anchor" data-turn-anchor={i} />
                            )}
                            <MessageRow
                              index={i}
                              msg={msg}
                              feedback={pendingFeedback[`${activeId}:${i}`] ?? msgFeedback[i] ?? null}
                              changedFiles={msgChanges?.[i] ?? null}
                              onViewChanges={() => {
                                setTurnRequest(prev => ({ owner: activeId, index: i, serial: (prev?.serial ?? 0) + 1 }));
                                showChanges();
                              }}
                              onCopy={handleCopyMessage}
                              onFork={(idx) => void handleFork(idx)}
                              onFeedback={(idx, rating) => void handleFeedback(idx, rating)}
                              onOpenImage={(src, alt) => setLightbox({ src, alt })}
                              onRetry={() => sendContinuation(t('mind_inspector.code_continue_task'), true)}
                              retryDisabled={running || !activeId}
                            />
                          </React.Fragment>
                        );
                      })}
                      {isolationReview}
                      {stripToolCallAnnotations(streamingText) && (
                        <div className="codex-msg-assistant">
                          <MarkdownText text={stripToolCallAnnotations(streamingText)} keyPrefix="stream" animate />
                          <span className="codex-cursor" />
                        </div>
                      )}
                      {(thinking || thinkingText) && (
                        <div className="codex-thinking">
                          {thinking && <div className="codex-thinking-status">
                            <Braces size={15} strokeWidth={1.8} className="codex-breathe" style={{ color: 'var(--codex-ink-faint)' }} />
                            <span>
                              {summarizing ? t('workbench.summarizing') : compacting
                                ? t('mind_inspector.code_compacting', { defaultValue: '正在压缩上下文…' })
                                : t('mind_inspector.code_thinking', { defaultValue: '正在思考…' })}
                            </span>
                            <span className="codex-dots"><i /><i /><i /></span>
                          </div>}
                          {thinkingText && !compacting && (
                            <details className="codex-thinking-chain"><summary>{t('workbench.thinking')}</summary>
                              <StreamFadeContext.Provider value={thinking}>
                                <StreamFadeText text={thinkingText} />
                              </StreamFadeContext.Provider>
                            </details>
                          )}
                        </div>
                      )}
                      {!running && stoppedSeconds !== undefined && <div className="codex-live-turn" role="status">{t('workbench.stoppedAfter', { seconds: stoppedSeconds })}</div>}
                      {running && <div className="codex-live-turn" aria-label={t('workbench.liveTurn')}>
                        <Loader2 size={15} className="codex-spin" aria-hidden />
                        <TurnElapsedClock startMs={turnStart} /><span aria-hidden>·</span>
                        <span title={t(turnOutput.estimated ? 'workbench.tokensEstimated' : 'workbench.tokensReported')}>{turnOutput.estimated ? '≈ ' : ''}{turnOutput.tokens.toLocaleString()} tokens</span>
                        <span aria-hidden>·</span><span className="codex-live-turn-state">{visibleApprovals.length > 0 ? t('workbench.awaitApproval') : t(summarizing ? 'workbench.summarizing' : compacting ? 'mind_inspector.code_compacting' : workQuestion ? 'workbench.awaitAnswer' : thinking ? 'mind_inspector.code_thinking' : streamingText ? 'workbench.replyStreaming' : 'workbench.taskRunning')}</span>
                      </div>}
                    </div>
                  </>
                )}
                <div style={{ height: 16 }} />
              </div>

              {/* 左侧对话定位轨：滚动驱动的状态全在组件内部，不引起消息列表重渲染 */}
              <TurnRail scrollRef={scrollRef} turns={turns} />

              {!atBottom && (
                <button type="button" title={t('mind_inspector.code_scroll_bottom')} onClick={scrollToBottom} className="codex-to-bottom">
                  <ChevronDown size={15} />
                </button>
              )}
            </div>

            {!isEmptyChat && (
              <div className="codex-composer-wrap">
                {pendingActions}
                {budgetStopped && budgetProgress && (
                  <BudgetStopBanner
                    progress={budgetProgress}
                    hint={budgetHint}
                    onContinue={() => sendContinuation(t('mind_inspector.code_continue_task'))}
                    onRefine={() => {
                      setBudgetHint(true);
                      inputRef.current?.focus();
                    }}
                    onStop={() => {
                      setBudgetStopped(false);
                      setBudgetHint(false);
                    }}
                  />
                )}
                {subagent || bgJobs > 0 ? (
                  <button
                    type="button"
                    className="codex-subagent-bar is-clickable"
                    onClick={() => {
                      setFocusMode(false);
                      setLeftDrawerOpen(false);
                      setRightCollapsed(false);
                      setRightTab('workflow');
                    }}
                    title={t('mind_inspector.code_subagent_details_hint')}
                  >
                    <Loader2 size={12} className="codex-breathe" />
                    <span>
                      {subagent
                        ? t('mind_inspector.code_subagent_running')
                        : t('mind_inspector.code_bg_jobs_running', { n: bgJobs })}
                    </span>
                    <span className="codex-subagent-depth">
                      {subagent ? `L${subagent.depth}` : `${bgJobs}`}
                    </span>
                    <ChevronRight size={12} className="codex-subagent-arrow" />
                  </button>
                ) : null}
                <div className="codex-composer-inner">
                  {goalPlanBar}
                  <div className="composer-landing">
                    {snowy && <ComposerSnow shelf={shelf} />}
                    {composer}
                  </div>
                </div>
              </div>
            )}
            <StatsLine stats={stats} />

            {/* 置顶摘要：环境信息（git 仓库状态）+ 来源（插件 / 技能 / MCP）。
                绝对定位贴在 `.codex-main-col` 的右边缘（滚动条左侧），所以它不参与
                flex 分配——对话区靠上面那条 `--codex-pinned-reserve` 留白让位。
                整块显隐由顶栏「模式下拉」与「检查器开关」之间的那个按钮控制。 */}
            {!pinnedDrawer && summary}
          </div>
        </div>

      </main>

      <div
        className={`codex-resize-handle right${layout.rightCollapsed || layout.rightDrawer ? ' hidden' : ''}`}
        onMouseDown={(e) => startResize(e, 'right')}
      />

      {/* ===== 右侧：检查器（概览 / 工作流 / 页面 / 变更） ===== */}
      {/* 收起时宽度收到 0（而不是 display:none）——display 不可过渡，只能做宽度动画。
          内层固定为展开宽度，由外层裁切：这样动画期间内容是
          「整块滑出去」，不会被逐帧压窄重排（终端和代码预览一旦重排会明显抖动）。 */}
      <aside
        className={`codex-inspector ${layout.rightCollapsed ? 'collapsed' : ''}${layout.rightDrawer ? ' drawer' : ''}${resizing === 'right' ? ' resizing' : ''}`}
        aria-label={t('mind_inspector.code_expand_right')}
        role={layout.rightDrawer ? 'dialog' : 'complementary'}
        aria-modal={layout.rightDrawer || undefined}
        {...(layout.rightCollapsed ? { inert: '' } : {})}
        style={{ width: previewFullView ? undefined : layout.rightCollapsed ? 0 : layout.rightWidth }}
      >
        <div className="codex-inspector-inner" style={{ width: previewFullView ? '100%' : layout.rightWidth }}>
          <div className="codex-inspector-tabs" ref={inspectorTabsRef}>
            <select className="codex-inspector-tab-select" value={pageGroup ? 'pages' : rightTab} aria-label={t('mind_inspector.code_expand_right')} onChange={(event) => setRightTab(event.target.value === 'pages' ? lastPage.current : event.target.value as typeof rightTab)}>
              <option value="overview">{t('mind_inspector.code_inspector_overview')}</option>
              <option value="workflow">{t('workflow.title')}</option>
              <option value="pages">{t('workbench.pages')}</option>
              <option value="changes">{t('mind_inspector.code_tab_changes')}{activeSession?.file_changes?.length ? ` (${activeSession.file_changes.length})` : ''}</option>
            </select>
            {layout.rightDrawer && <button type="button" className="codex-icon-btn codex-drawer-close" aria-label={t('workbench.dismiss')} title={t('workbench.dismiss')} onClick={() => setRightCollapsed(true)}><X size={15} /></button>}
            <button
              type="button"
              onClick={() => setRightTab('overview')}
              className={`codex-inspector-tab ${rightTab === 'overview' ? 'active' : ''}`}
              title={t('mind_inspector.code_inspector_overview')}
            >
              <Activity size={14} />
              <span className="codex-inspector-tab-label">{t('mind_inspector.code_inspector_overview')}</span>
            </button>
            <button type="button" onClick={() => setRightTab('workflow')}
              className={`codex-inspector-tab ${rightTab === 'workflow' ? 'active' : ''}`} title={t('workflow.title')}>
              <GitFork size={14} /><span className="codex-inspector-tab-label">{t('workflow.title')}</span>
            </button>
            <button type="button" onClick={() => setRightTab(lastPage.current)}
              className={`codex-inspector-tab ${pageGroup ? 'active' : ''}`} title={t('workbench.pages')}>
              <Globe size={14} /><span className="codex-inspector-tab-label">{t('workbench.pages')}</span>
              {running && currentTermTabs.length > 0 && <span className="codex-tab-dot" aria-label={t('mind_inspector.code_working')} />}
            </button>
            <button
              type="button"
              onClick={() => setRightTab('changes')}
              className={`codex-inspector-tab ${rightTab === 'changes' ? 'active' : ''}`}
              title={t('mind_inspector.code_tab_changes')}
            >
              <FileDiff size={14} />
              <span className="codex-inspector-tab-label">{t('mind_inspector.code_tab_changes')}</span>
              {!!activeSession?.file_changes?.length && <span className="codex-tab-count">{activeSession.file_changes.length}</span>}
            </button>
          </div>

          {rightTab === 'overview' ? (
            <div className="codex-inspector-pane">
              {/* 待办清单置顶（任务推进的核心） */}
              <WorkTodosCard key={activeId ?? 'none'} sessionId={activeId ?? ''} />
              {/* 任务轨：后台任务四态看板，只在概览页内展示，不占右栏顶部。 */}
              <WorkTaskRail key={`rail:${activeId ?? 'none'}`} tasks={workTasks} />

              <DeliverablesCard cwd={activeSession?.working_directory ?? ''} deliverables={deliverables} onOpen={openPreview} />
              {currentWorkView && activeId && (
                <WorkDeliveryCard
                  artifacts={artifactVersions}
                  deliveries={workDeliveries}
                  evidenceDetails={id => effectEvidence(messages, id)}
                  copied={artifactCodeCopied === activeId}
                  onSave={artifact => void saveArtifact(artifact)}
                  onShare={() => void copyArtifactCode()}
                  cwd={activeSession?.working_directory ?? ''}
                  onOpen={openPreview}
                />
              )}
              <details className="codex-overview-details">
                <summary>{t('workbench.details')}</summary>
                <ContextSpaceCard session={activeSession} />
              </details>

              {queue.length > 0 && (
                <div className="codex-info-card">
                  <div className="codex-info-title">
                    <XCircle size={13} />
                    {t('mind_inspector.code_msg_queue')}
                  </div>
                  {queue.map((q, i) => (
                    <div key={q.id} className="codex-info-row">
                      <span className="codex-info-key">#{i + 1}</span>
                      <span className="codex-info-value">{q.payload.content}</span>
                    </div>
                  ))}
                </div>
              )}

              <div className="codex-info-card">
                <div className="codex-info-title">
                  <FolderOpen size={13} />
                  {t('mind_inspector.code_work_dir')}
                </div>
                <div className="codex-info-row">
                  <span className="codex-info-value" style={{ maxWidth: '100%', whiteSpace: 'normal' }}>
                    {(activeSession?.working_directory || draftDirectory)
                      || t('mind_inspector.code_no_workspace', { defaultValue: '未选择工作区' })}
                  </span>
                </div>
              </div>
            </div>
          ) : rightTab === 'workflow' ? (
            <div className="codex-inspector-pane codex-workflow-pane">
              <Suspense fallback={<span>{t('workflow.loading')}</span>}>
                <WorkflowPanel key={activeId ?? 'none'} sessionId={activeId} messages={messages} running={running}
                  view={workflowView} onViewChange={setWorkflowView} toolLabel={name => toolLabel(name, t)} />
              </Suspense>
            </div>
          ) : rightTab === 'changes' ? (
            <div className="codex-inspector-pane">
              <Suspense fallback={<span>{t('workbench.pending')}</span>}>
                <ChangesPanel key={`${activeId ?? 'draft'}:${activeSession?.working_directory || draftDirectory}:${requestedTurn?.serial ?? 0}`}
                  turn={reviewTurn} preferTurn={!!requestedTurn} active={workPageActive && !layout.rightCollapsed}
                  readOnlySource={!activeId && draftIsolated}
                  onApplied={() => setGitRevision(n => n + 1)} onOpenGit={openPinnedSummary}
                  workspace={activeSession?.working_directory || draftDirectory}
                  onOpen={openPreview} onAddToChat={handleAddPreviewSelectionToChat}
                  fallback={<ChangeListCard changes={activeSession?.file_changes ?? []} />} />
              </Suspense>
            </div>
          ) : null}
          {pagesOpened.current && <div className="codex-unified-pages" style={{ display: pageGroup ? 'flex' : 'none' }}>
            <div className="codex-unified-tabbar">
            <div className="codex-unified-tabs" ref={termTabsRef} role="tablist" aria-label={t('workbench.pages')}>
              <div className="embedded-browser codex-unified-tab-host" ref={setBrowserTabHost} />
              <div className="codex-unified-tab-host" ref={setPreviewTabHost} />
              {currentTermTabs.map(tab => <div key={tab.id} className={`codex-unified-tab ${rightTab === 'terminal' && tab.id === activeTermTab ? 'active' : ''}`}>
                <button type="button" role="tab" aria-selected={rightTab === 'terminal' && tab.id === activeTermTab} title={tab.workingDirectory || tab.label} onClick={() => selectTerminal(tab.id)}><TerminalIcon size={12} /><span>{tab.label}</span></button>
                <button type="button" title={t('mind_inspector.code_close_terminal')} onClick={() => handleCloseTermTab(tab.id)}><X size={12} /></button>
              </div>)}
              <button type="button" className="codex-icon-btn codex-unified-new-page" onClick={() => { setRightTab('browser'); setNewPageRequest(value => value + 1); }} title={t('workbench.newPage')} aria-label={t('workbench.newPage')}><Plus size={15} /></button>
            </div>
            <button type="button" className="codex-icon-btn" title={t(previewFullView ? 'workbench.previewFullExit' : 'workbench.previewFullEnter')} aria-label={t(previewFullView ? 'workbench.previewFullExit' : 'workbench.previewFullEnter')} onClick={() => setPreviewFullView(value => !value)}>{previewFullView ? <Minimize2 size={14} /> : <Maximize2 size={14} />}</button>
            </div>
            <div className="codex-inspector-pane codex-browser-pane" style={{ display: rightTab === 'browser' ? 'flex' : 'none' }}>
              <Suspense fallback={<span>{t('embeddedBrowser.loading')}</span>}>
                <BrowserPanel newPageRequest={newPageRequest} onNewTerminal={handleAddTermTab} tabHost={browserTabHost} onActivate={activateBrowser} visible={rightTab === 'browser' && !layout.rightCollapsed} fullView={previewFullView} onToggleFullView={() => setPreviewFullView(value => !value)} />
              </Suspense>
            </div>
            <div className="codex-inspector-pane codex-preview-pane" style={{ display: rightTab === 'preview' ? 'flex' : 'none' }}>
              <PreviewPanel
                tabHost={previewTabHost}
                panelActive={rightTab === 'preview'}
                fullView={previewFullView}
                onToggleFullView={() => setPreviewFullView(value => !value)}
                baseKey={activeId ?? draftKey}
                readOnlySource={!activeId && draftIsolated}
                tabs={previewTabs}
                activePath={activePreview}
                messages={messages}
                onSelect={path => { setActivePreview(path); setRightTab('preview'); }}
                onClose={closePreview}
                onCloseAll={closeAllPreview}
                onOpenFromChat={openPreview}
                target={previewTarget}
                onAddToConversation={handleAddPreviewSelectionToChat}
                onNotifyError={notifyError}
              />
            </div>
            <div className="codex-inspector-pane codex-terminal-pane" style={{ display: rightTab === 'terminal' ? 'flex' : 'none' }}>
                  <div className="codex-terminal-body">
                    {termTabs.map((tab) => (
                      <div
                        key={tab.id}
                        className="codex-terminal-slot"
                        style={{ display: tab.id === activeTermTab ? 'block' : 'none' }}
                      >
                        <Suspense
                          fallback={
                            <div style={{ display: 'flex', alignItems: 'center', gap: 8, padding: 12, color: 'var(--codex-ink-faint)', fontSize: 13 }}>
                              <Loader2 size={14} className="codex-spin" />
                              {t('mind_inspector.code_terminal_loading')}
                            </div>
                          }
                        >
                          <TerminalPanel key={tab.id} workingDirectory={tab.workingDirectory} ownerSessionId={tab.ownerSessionId} onAddToConversation={handleAddPreviewSelectionToChat} />
                        </Suspense>
                      </div>
                    ))}
                  </div>
            </div>
          </div>}
        </div>
      </aside>

      {/* ===== 覆盖层 ===== */}
      {pinnedDrawer && workPageActive && <div className="codex-summary-overlay" onMouseDown={event => {
        if (event.target === event.currentTarget) setPinnedDrawer(false);
      }}>
        <div className="codex-summary-drawer" ref={drawerRef} role="dialog" aria-modal="true" aria-label={t('changeReview.git')}>
          <header><strong>{t('changeReview.git')}</strong>
            <button type="button" className="codex-icon-btn" aria-label={t('mind_inspector.pinned_hide')}
              onClick={() => setPinnedDrawer(false)}><X size={16} /></button>
          </header>
          {summary}
        </div>
      </div>}
      <WorkCommandPalette
        open={workPageActive && commandPaletteOpen}
        onClose={() => setCommandPaletteOpen(false)}
        sessions={searchSessionsData}
        activeId={activeId}
        workspaces={recentWorkspaces}
        workspaceName={workspaceDisplayName}
        focusMode={focusMode}
        pinnedVisible={summaryOpen}
        onSelectSession={(id) => {
          const target = sessions.find(s => s.session_id === id);
          if (target) { void switchSession(target); setLeftDrawerOpen(false); }
        }}
        onNewSession={() => void handleCreate()}
        onPickWorkspace={() => void handleCreateWithPick()}
        onNewInWorkspace={(dir) => openDraftSession(dir)}
        onOpenTerminal={handleOpenTerminalQuick}
        onOpenChanges={showChanges}
        onOpenFileSearch={showProjectSearch}
        onNextAttention={nextAttention}
        onToggleFocus={() => { setLeftDrawerOpen(false); setFocusMode(m => !m); }}
        onTogglePinned={togglePinnedSummary}
        onOpenFullSearch={() => { setLeftDrawerOpen(false); setSessionSearchOpen(true); }}
        onCompactContext={handleCompactContext}
      />
      {workPageActive && sessionSearchOpen && <SessionSearch loadMatches={loadSessionMatches} sessions={searchSessionsData} onSelect={session => { switchSession(session); setLeftDrawerOpen(false); }} onClose={() => setSessionSearchOpen(false)} />}
      {dragActive && <DropOverlay />}
      {lightbox && (
        <ImageLightbox
          key={lightbox.src}
          {...lightbox}
          onClose={() => setLightbox(null)}
        />
      )}
      {workPageActive && commandQuery !== null && (
        <WorkSlashMenu anchor={composerRef} trigger={slashTrigger} query={commandQuery}
          options={commandOptions} selected={slashSelected} language={i18n.language}
          onHover={setSlashSelected} onSelect={completeSlash} onClose={closeSlash} />
      )}
      {workspaceFiles.visible && <WorkspaceFiles files={workspaceFiles} anchor={composerRef} />}
    </div>
    </MarkdownFileContext.Provider>
  );
};

export default CodeAgentPage;
