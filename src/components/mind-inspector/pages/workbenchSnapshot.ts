import type { WorkflowView } from './workflowModel';

export const WORKBENCH_SNAPSHOT_KEY = 'vivian.workbench.snapshot.v1';
export const DRAFT_VIEW_KEY = '\u0000draft-session';
export const draftViewKey = (directory: string | null) => DRAFT_VIEW_KEY + (directory || '');
export type DraftSettings = { isolated: boolean; branch: string; permission: string; reasoning: string };
export type SavedContent = {
  text: string;
  refs: { path: string; label: string }[];
  imageIds?: string[];
};
export type SavedComposer = SavedContent & {
  id: string;
  failed?: SavedContent;
  settings?: DraftSettings;
};

function savedContent(entry: SavedContent): SavedContent {
  const refs = Array.isArray(entry.refs) ? entry.refs.filter(ref =>
    ref && typeof ref.path === 'string' && ref.path && typeof ref.label === 'string') : [];
  const imageIds = Array.isArray(entry.imageIds)
    ? [...new Set(entry.imageIds.filter(id => typeof id === 'string' && id))] : undefined;
  return { text: entry.text, refs, imageIds };
}

function validPermission(value?: string) {
  return value && ['read_only', 'workspace_write', 'full_access'].includes(value) ? value : 'workspace_write';
}
export interface WorkbenchSnapshot {
  draftActive: boolean;
  draftWorkspace: string | null;
  draftIsolated: boolean;
  draftBranch: string;
  draftPermission: string;
  draftReasoning: string;
  composers: SavedComposer[];
  activeId: string | null;
  input: string;
  rightTab: 'overview' | 'workflow' | 'browser' | 'changes' | 'preview' | 'terminal';
  workflowView: WorkflowView;
  previewTabs: { path: string; key: string }[];
  activePreview: string | null;
  previewFullView: boolean;
  sessionView: 'workspace' | 'flat';
  sessionSort: 'manual' | 'recent';
  workspaceTreeOpen: boolean;
  scroll: Record<string, number>;
}
export function readWorkbenchSnapshot(): WorkbenchSnapshot {
  let value: Partial<Omit<WorkbenchSnapshot, 'rightTab'> & { rightTab: WorkbenchSnapshot['rightTab'] | 'trajectory' }> = {};
  try { value = JSON.parse(localStorage.getItem(WORKBENCH_SNAPSHOT_KEY) ?? '{}') ?? {}; } catch { /* unavailable or invalid storage */ }
  const tabs = Array.isArray(value.previewTabs) ? value.previewTabs.filter(tab => tab && typeof tab.path === 'string' && typeof tab.key === 'string').slice(0, 100) : [];
  const storedTab = value.rightTab === 'trajectory' ? 'workflow' : value.rightTab;
  const rightTab = ['overview', 'workflow', 'browser', 'changes', 'preview', 'terminal'].includes(storedTab ?? '') ? storedTab! : 'overview';
  const composers: SavedComposer[] = [];
  for (const entry of Array.isArray(value.composers) ? value.composers : []) {
    if (!entry || typeof entry.id !== 'string' || !entry.id || typeof entry.text !== 'string') continue;
    // Snapshots written before per-project drafts used one key for all new sessions.
    const id = entry.id === DRAFT_VIEW_KEY ? draftViewKey(value.draftWorkspace ?? null) : entry.id;
    const target = entry.settings;
    const settings = target && id.startsWith(DRAFT_VIEW_KEY) ? {
      isolated: target.isolated === true,
      branch: target.isolated && typeof target.branch === 'string' ? target.branch : '',
      permission: validPermission(target.permission),
      reasoning: typeof target.reasoning === 'string' ? target.reasoning : 'auto',
    } : undefined;
    const failed = entry.failed && typeof entry.failed.text === 'string' ? savedContent(entry.failed) : undefined;
    composers.push({ id, ...savedContent(entry), settings, failed });
  }
  return {
    composers,
    // Older snapshots had no explicit draft flag. Never attach unowned text to the latest session.
    draftActive: !value.activeId && (value.draftActive === true || !!value.input),
    draftWorkspace: typeof value.draftWorkspace === 'string' ? value.draftWorkspace : null,
    draftIsolated: value.draftIsolated === true,
    draftBranch: value.draftIsolated && typeof value.draftBranch === 'string' ? value.draftBranch : '',
    draftPermission: validPermission(value.draftPermission),
    draftReasoning: typeof value.draftReasoning === 'string' ? value.draftReasoning : 'auto',
    activeId: typeof value.activeId === 'string' ? value.activeId : null,
    input: typeof value.input === 'string' ? value.input : '',
    rightTab, workflowView: value.rightTab === 'trajectory' || value.workflowView === 'events' ? 'events' : 'flow', previewTabs: tabs,
    activePreview: tabs.some(tab => tab.path === value.activePreview) ? value.activePreview! : tabs[0]?.path ?? null,
    previewFullView: (['preview', 'browser', 'terminal'].includes(rightTab)) && value.previewFullView === true,
    sessionView: value.sessionView === 'flat' ? 'flat' : 'workspace',
    sessionSort: value.sessionSort === 'manual' ? 'manual' : 'recent',
    workspaceTreeOpen: value.workspaceTreeOpen !== false,
    scroll: value.scroll && typeof value.scroll === 'object' ? Object.fromEntries(Object.entries(value.scroll).filter(([, n]) => typeof n === 'number' && Number.isFinite(n) && n >= 0)) : {},
  };
}
export const SNAPSHOT_SCROLL_SELECTORS = ['.codex-chat', '.codex-sidebar-scroll', '.md-live', '.codex-src-scroll', '.codex-preview-body'];
