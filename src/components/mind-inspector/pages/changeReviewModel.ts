import type { GitStatusEntry } from '@pierre/trees';

export type DiffScope = 'turn' | 'all' | 'staged' | 'unstaged' | 'commit' | 'base';
export interface TurnChange {
  path: string;
  added: number;
  removed: number;
  line?: number;
  patch?: string;
  revision?: string;
  truncated?: boolean;
}

export interface TurnReview {
  label: string;
  files: TurnChange[];
}

export type ReviewOperation = 'stage' | 'unstage' | 'discard' | 'restore';
export interface ChangedFile {
  path: string;
  original_path: string | null;
  index_status: string;
  worktree_status: string;
  untracked: boolean;
  conflict: boolean;
}
export interface ChangesSnapshot {
  is_repo: boolean;
  root: string;
  files: ChangedFile[];
  truncated: boolean;
}
export interface FileDiff {
  patch: string;
  revision: string;
  binary: boolean;
  truncated: boolean;
}
export interface DiffLine {
  text: string;
  kind: 'meta' | 'hunk' | 'add' | 'delete' | 'context';
  oldLine?: number;
  newLine?: number;
}
export interface ReviewComment {
  id: string;
  path: string;
  scope: DiffScope;
  target?: string;
  revision: string;
  side: 'old' | 'new';
  line: number;
  quote: string;
  body: string;
}

export function turnListing(workspace: string, turn: TurnReview): ChangesSnapshot {
  return { root: workspace, is_repo: true, truncated: false, files: turn.files.map(file => ({
    path: file.path, original_path: null, index_status: ' ', worktree_status: 'M', conflict: false, untracked: false,
  })) };
}

/** The selected hunk is displayed on its own so the buttons always match what is visible. */
export function reviewHunks(diff: FileDiff) {
  if (diff.binary || diff.truncated || /\n(?:new file|deleted file|old|new) mode /u.test(diff.patch)) return [];
  const starts = [...diff.patch.matchAll(/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/gmu)];
  const header = diff.patch.slice(0, starts[0]?.index ?? 0);
  return starts.map((m, i) => {
    // A deletion with no context has no line on the new side (possibly even +0,0).
    const oldSide = Number(m[4] ?? 1) === 0;
    const start = Number(oldSide ? m[1] : m[3]);
    const count = Number((oldSide ? m[2] : m[4]) ?? 1);
    return {
      start, end: start + Math.max(0, count - 1), oldSide, header: m[0],
      patch: () => header + diff.patch.slice(m.index, starts[i + 1]?.index),
    };
  });
}

export function reviewActionScope(scope: DiffScope, file?: ChangedFile) {
  if (!file || file.original_path || file.conflict || scope === 'commit' || scope === 'base' || scope === 'turn') return null;
  if (scope !== 'all') return scope;
  if (file.untracked || file.index_status === ' ') return 'unstaged';
  return file.worktree_status === ' ' ? 'staged' : null;
}

export function changedFileTreeInput(files: readonly ChangedFile[], filter: string) {
  const paths = new Set<string>();
  const gitStatus: GitStatusEntry[] = [];
  const query = filter.trim().toLocaleLowerCase();
  for (const file of files) {
    if (!`${file.path} ${file.original_path ?? ''}`.toLocaleLowerCase().includes(query)) continue;
    paths.add(file.path);
    let parent = file.path.lastIndexOf('/');
    while (parent > 0) {
      paths.add(file.path.slice(0, parent + 1));
      parent = file.path.lastIndexOf('/', parent - 1);
    }
    const status = file.index_status + file.worktree_status;
    gitStatus.push({ path: file.path, status: file.conflict ? 'modified' : file.untracked ? 'untracked'
      : status.includes('R') ? 'renamed' : status.includes('D') ? 'deleted' : status.includes('A') ? 'added' : 'modified' });
  }
  return { paths: [...paths], gitStatus };
}

export function diffLines(patch: string): DiffLine[] {
  let oldLine = 0, newLine = 0, oldRemaining = 0, newRemaining = 0;
  return patch.replace(/\r\n/g, '\n').split('\n').map(text => {
    const hunk = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(text);
    if (hunk) {
      oldLine = Number(hunk[1]); newLine = Number(hunk[3]);
      oldRemaining = Number(hunk[2] ?? 1); newRemaining = Number(hunk[4] ?? 1);
      return { text, kind: 'hunk' };
    }
    if (oldRemaining || newRemaining) {
      if (text.startsWith('+') && newRemaining) {
        newRemaining--; return { text, kind: 'add', newLine: newLine++ };
      }
      if (text.startsWith('-') && oldRemaining) {
        oldRemaining--; return { text, kind: 'delete', oldLine: oldLine++ };
      }
      if (text.startsWith(' ') && oldRemaining && newRemaining) {
        oldRemaining--; newRemaining--;
        return { text, kind: 'context', oldLine: oldLine++, newLine: newLine++ };
      }
    }
    return { text, kind: 'meta' };
  });
}

export function reviewStorageKey(workspace: string): string {
  return `vivian.change-review.v1:${workspace.replace(/\\/g, '/').replace(/\/$/, '')}`;
}

export function readReviewComments(workspace: string): ReviewComment[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(reviewStorageKey(workspace)) ?? '[]');
    if (!Array.isArray(value)) return [];
    return value.filter((c): c is ReviewComment => !!c && typeof c === 'object'
      && typeof c.id === 'string' && typeof c.path === 'string' && typeof c.revision === 'string'
      && (c.target === undefined || typeof c.target === 'string')
      && ['turn', 'all', 'staged', 'unstaged', 'commit', 'base'].includes(c.scope) && ['old', 'new'].includes(c.side)
      && Number.isSafeInteger(c.line) && c.line > 0 && typeof c.quote === 'string'
      && typeof c.body === 'string' && c.body.trim().length > 0).slice(0, 100);
  } catch { return []; }
}

export function reviewPrompt(workspace: string, comments: readonly ReviewComment[], t: (key: string) => string): string {
  const blocks = comments.map((comment, index) => {
    const runs = comment.quote.match(/`+/g) ?? [];
    const fence = '`'.repeat(Math.max(3, ...runs.map(run => run.length + 1)));
    return `### ${index + 1}. ${JSON.stringify(comment.path)}\n${t(`changeReview.${comment.scope}`)}${comment.target ? ` (${JSON.stringify(comment.target)})` : ''} · ${t(`changeReview.${comment.side}`)} · L${comment.line}\n\n${fence}\n${comment.quote}\n${fence}\n\n${comment.body}`;
  });
  return `${t('changeReview.reviewInstruction')}\n\n${t('changeReview.workspace')}: ${JSON.stringify(workspace)}\n\n${blocks.join('\n\n')}`;
}
