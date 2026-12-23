import { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { getMindPortalRoot } from '../mindPortal';
import { useComposerPopup } from './useComposerPopup';
import { invoke } from '@tauri-apps/api/core';
import { confirm } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';
import {
  Check, ChevronRight, Ellipsis, Folder, FolderOpen,
  GitBranch, GitFork, Monitor, Search, X,
} from 'lucide-react';
import './ComposerEnvDock.css';

interface GitStatusBrief {
  is_repo: boolean;
  branch: string;
  dirty: boolean;
  changed_files: number;
  added: number;
  removed: number;
}

interface GitBranchesBrief {
  local: string[];
  remote: string[];
  default_base: string | null;
}

interface Props {
  disabled?: boolean;
  onBranchChanged?: () => void;
  workspace: string;
  hasCustomDraftWorkspace: boolean;
  recentWorkspaces: string[];
  hasDraft: (dir: string) => boolean;
  workspaceName: (path: string) => string;
  isolated: boolean;
  startBranch: string;
  onStartBranch: (branch: string) => void;
  onIsolatedChange: (next: boolean) => void;
  onPickWorkspace: () => void;
  onSelectWorkspace: (path: string) => void;
  onClearDraftWorkspace?: () => void;
}

export default function ComposerEnvDock({
  disabled, onBranchChanged,
  workspace,
  hasCustomDraftWorkspace,
  recentWorkspaces,
  hasDraft,
  workspaceName,
  isolated,
  startBranch,
  onStartBranch,
  onIsolatedChange,
  onPickWorkspace,
  onSelectWorkspace,
  onClearDraftWorkspace,
}: Props) {
  const { t } = useTranslation();
  const [wsOpen, setWsOpen] = useState(false);
  const [moreOpen, setMoreOpen] = useState(false);
  const [branchOpen, setBranchOpen] = useState(false);
  const [branchQuery, setBranchQuery] = useState('');
  const [creatingBranch, setCreatingBranch] = useState(false);
  const [newBranchDraft, setNewBranchDraft] = useState('');
  const [branchBusy, setBranchBusy] = useState(false);
  const [branchError, setBranchError] = useState<string | null>(null);
  const [gitInfo, setGitInfo] = useState<GitStatusBrief | null>(null);
  const [branches, setBranches] = useState<GitBranchesBrief | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const branchInputRef = useRef<HTMLInputElement | null>(null);
  const directoryAnchor = useRef<HTMLDivElement>(null);
  const actionsAnchor = useRef<HTMLDivElement>(null);
  const popup = useRef<HTMLDivElement>(null);
  const layout = useComposerPopup(wsOpen ? directoryAnchor : actionsAnchor, popup,
    wsOpen ? 248 : branchOpen ? 320 : 274, !disabled && (wsOpen || moreOpen));
  const position = layout && {
    left: layout.left, [layout.above ? 'bottom' : 'top']: layout.edge,
    width: layout.width, maxHeight: layout.height,
  };

  const reloadGit = () => {
    const dir = workspace.trim();
    if (!dir) return;
    void invoke<GitStatusBrief>('git_repo_status', { workingDirectory: dir })
      .then(res => setGitInfo(res.is_repo ? res : null))
      .catch(() => {});
    void invoke<GitBranchesBrief>('git_list_branches', { workingDirectory: dir })
      .then(res => setBranches(res))
      .catch(() => {});
  };

  const switchBranch = async (branch: string, create: boolean) => {
    const dir = workspace.trim();
    const target = branch.trim();
    if (!dir || !target || branchBusy) return;
    if (isolated) {
      if (!create) {
        onStartBranch(target);
        setMoreOpen(false);
        setBranchOpen(false);
        setBranchQuery('');
      }
      return;
    }
    setBranchBusy(true);
    setBranchError(null);
    try {
      const warning = gitInfo?.dirty ? t('workbench.envDirty', { n: gitInfo.changed_files }) + '\n' : '';
      const message = t(create ? 'workbench.envCreateConfirm' : 'workbench.envSwitchConfirm', { dir, branch: target });
      if (!await confirm(warning + message, {
        title: t(create ? 'workbench.envCreateAction' : 'workbench.envSwitch'), kind: 'warning',
      })) return;
      if (!rootRef.current?.getClientRects().length || !popup.current?.isConnected || rootRef.current.inert) return;
      const res = await invoke<{ ok: boolean; error: string | null }>('git_switch_branch', {
        workingDirectory: dir,
        branch: target,
        create,
      });
      if (!res.ok) {
        setBranchError(res.error || t('workbench.envFail'));
      } else {
        setCreatingBranch(false);
        setNewBranchDraft('');
        reloadGit();
        onBranchChanged?.();
      }
    } catch (e) {
      setBranchError(String(e));
    } finally {
      setBranchBusy(false);
    }
  };

  useEffect(() => {
    const dir = workspace.trim();
    setGitInfo(null);
    setBranches(null);
    setBranchOpen(false);
    setMoreOpen(false);
    setBranchError(null);
    if (!dir) return;
    let disposed = false;
    void invoke<GitStatusBrief>('git_repo_status', { workingDirectory: dir })
      .then(res => { if (!disposed) setGitInfo(res.is_repo ? res : null); })
      .catch(() => { if (!disposed) setGitInfo(null); });
    return () => { disposed = true; };
  }, [workspace]);

  useEffect(() => {
    if (!branchOpen || !workspace.trim() || !gitInfo?.is_repo) return;
    let disposed = false;
    void invoke<GitBranchesBrief>('git_list_branches', { workingDirectory: workspace.trim() })
      .then(res => { if (!disposed) setBranches(res); })
      .catch(() => { if (!disposed) setBranches(null); });
    const id = window.setTimeout(() => branchInputRef.current?.focus({ preventScroll: true }), 20);
    return () => { disposed = true; window.clearTimeout(id); };
  }, [branchOpen, workspace, gitInfo?.is_repo]);

  useEffect(() => {
    if (disabled) { setWsOpen(false); setMoreOpen(false); setBranchOpen(false); return; }
    if (!wsOpen && !moreOpen && !branchOpen) return;
    const closeOutside = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node) && !popup.current?.contains(e.target as Node)) {
        setWsOpen(false);
        setMoreOpen(false);
        setBranchOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        if (branchOpen) setBranchOpen(false);
        else { setWsOpen(false); setMoreOpen(false); }
      }
    };
    document.addEventListener('mousedown', closeOutside);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', closeOutside);
      document.removeEventListener('keydown', onKey);
    };
  }, [wsOpen, moreOpen, branchOpen, disabled]);

  const filteredBranches = useMemo(() => {
    const local = branches?.local ?? (gitInfo?.branch ? [gitInfo.branch] : []);
    const q = branchQuery.trim().toLowerCase();
    if (!q) return local;
    return local.filter(b => b.toLowerCase().includes(q));
  }, [branches, gitInfo?.branch, branchQuery]);

  const repoLabel = workspace ? workspaceName(workspace) : '';
  const shownBranch = isolated && startBranch ? startBranch : gitInfo?.branch;
  const toggleIsolation = () => {
    onIsolatedChange(!isolated);
    setCreatingBranch(false);
    setBranchError(null);
  };

  return (
    <div className="ced-dock" ref={rootRef} {...(disabled ? { inert: '' } : {})}>
      <div className="ced-bar">
        <div className="ced-mode" role="group" aria-label={t('workbench.envMode')}>
          <button type="button" aria-pressed={!isolated} title={t('workbench.envLocalHint')}
            onClick={() => { if (isolated) toggleIsolation(); }}>
            <Monitor size={13} />{t('workbench.envLocal')}
          </button>
          <button type="button" className={isolated ? 'ced-selected-worktree' : undefined} aria-pressed={isolated} title={gitInfo ? t('workbench.envTreeHint') : t('workbench.envIsolateHint')}
            onClick={() => { if (!isolated) toggleIsolation(); }}>
            <GitFork size={13} /><span data-isolated={isolated || undefined}>{gitInfo ? t('workbench.envTree') : t('workbench.envIsolate')}</span>
          </button>
        </div>

        {workspace ? (
          <div className="ced-ws-wrap" ref={directoryAnchor}>
            <button
              type="button"
              className={`ced-ws-chip${wsOpen ? ' active' : ''}`}
              onClick={() => { setMoreOpen(false); setBranchOpen(false); setWsOpen(v => !v); }}
              title={workspace}
              aria-haspopup="menu"
              aria-expanded={wsOpen}
            >
              <Folder size={13} />
              <span className="ced-ws-name">{repoLabel}</span>
            </button>
            {hasCustomDraftWorkspace && onClearDraftWorkspace && (
              <button type="button" className="ced-ws-icon-swap"
                title={t('mind_inspector.code_env_reset_workspace')}
                aria-label={t('mind_inspector.code_env_reset_workspace')}
                onClick={() => { setWsOpen(false); onClearDraftWorkspace(); }}>
                <X size={12} />
              </button>
            )}

            {wsOpen && !disabled && position && createPortal(
              <div className="ced-popover ced-ws-popover" ref={popup} style={position} role="menu" aria-label={t('workbench.envFolder')}>
                <div className="ced-pop-header">{t('workbench.envFolder')}</div>
                <button
                  type="button"
                  role="menuitem"
                  className="ced-pop-row is-accent"
                  onClick={() => { setWsOpen(false); onPickWorkspace(); }}
                >
                  <FolderOpen size={14} />
                  <span className="ced-pop-row-main">{t('workbench.envChoose')}…</span>
                </button>
                {recentWorkspaces.length > 0 && <div className="ced-pop-sep" />}
                <div className="ced-pop-scroll">
                  {recentWorkspaces.filter((dir, i) => i < 8 || hasDraft(dir)).map(dir => (
                    <button
                      key={dir}
                      type="button"
                      role="menuitem"
                      className={`ced-pop-row${dir === workspace ? ' selected' : ''}`}
                      title={dir}
                      onClick={() => { setWsOpen(false); onSelectWorkspace(dir); }}
                    >
                      <Folder size={13} />
                      <span className="ced-pop-row-main">{workspaceName(dir)}</span>
                      {dir !== workspace && hasDraft(dir) && <span className="ced-draft-label">{t('workbench.envDraft')}</span>}
                      {dir === workspace && <Check size={13} className="ced-check" />}
                    </button>
                  ))}
                </div>
              </div>, getMindPortalRoot() ?? document.body,
            )}
          </div>
        ) : (
          <button
            type="button"
            className="ced-ws-chip is-empty"
            onClick={onPickWorkspace}
          >
            <FolderOpen size={13} />
            <span>{t('workbench.envChoose')}</span>
          </button>
        )}

        <div className="ced-more-wrap" ref={actionsAnchor}>
          <button
            type="button"
            className={`ced-more-btn${moreOpen ? ' active' : ''}${isolated ? ' has-iso' : ''}`}
            onClick={() => {
              setWsOpen(false);
              setMoreOpen(v => {
                const next = !v;
                if (!next) setBranchOpen(false);
                return next;
              });
            }}
            aria-expanded={moreOpen}
            aria-label={t('workbench.envMore')}
            title={t('mind_inspector.code_env_more_hint')}
          >
            <Ellipsis size={14} />
          </button>

          {moreOpen && !disabled && position && createPortal(
            <div className="ced-popover ced-more-popover" ref={popup} style={position} role="dialog" aria-label={t('workbench.envSettings')}>
              <div className="ced-pop-header">{t('workbench.envSettings')}</div>

              <button
                type="button"
                role="switch"
                aria-checked={isolated}
                className="ced-pop-row ced-switch-row"
                onClick={toggleIsolation}
              >
                <GitFork size={14} className="ced-row-icon" />
                <span className="ced-pop-row-text">
                  <span className="ced-pop-row-main">
                    {gitInfo?.is_repo ? t('workbench.envNewTree') : t('workbench.isolatedWorkspace')}
                  </span>
                  <span className="ced-pop-row-desc">
                    {gitInfo?.is_repo ? t('workbench.envTreeInfo') : t('workbench.envIsolateInfo')}
                  </span>
                </span>
                <span className={`ced-switch${isolated ? ' on' : ''}`} aria-hidden>
                  <span className="ced-switch-thumb" />
                </span>
              </button>

              {gitInfo?.is_repo && (
                <button
                  type="button"
                  className={`ced-pop-row ced-branch-row${branchOpen ? ' active' : ''}`}
                  onClick={() => { setBranchQuery(''); setBranchOpen(v => !v); }}
                  aria-expanded={branchOpen}
                >
                  <GitBranch size={14} className="ced-row-icon" />
                  <span className="ced-pop-row-main">{isolated ? t('workbench.envStart') : t('workbench.envSwitch')}</span>
                  <span className="ced-branch-val">{shownBranch}</span>
                  <ChevronRight size={13} className="ced-chevron" />
                </button>
              )}

              {branchOpen && gitInfo?.is_repo && (
                <div className="ced-popover ced-branch-popover" role="dialog" aria-label={t('workbench.envList')}>
                  <div className="ced-branch-search">
                    <Search size={13} />
                    <input
                      ref={branchInputRef}
                      value={branchQuery}
                      onChange={e => setBranchQuery(e.target.value)}
                      placeholder={t('workbench.envSearchRepo', { repo: repoLabel })}
                      aria-label={t('workbench.envSearch')}
                    />
                  </div>
                  <div className="ced-pop-header">{isolated ? t('workbench.envKeep') : t('workbench.envCheckout')}</div>
                  <div className="ced-pop-scroll ced-branch-list">
                    {filteredBranches.length === 0 ? (
                      <div className="ced-branch-empty">{t('workbench.envNone')}</div>
                    ) : filteredBranches.map(branch => {
                      const isCurrent = branch === shownBranch;
                      return (
                        <button
                          key={branch}
                          type="button"
                          disabled={branchBusy || isCurrent}
                          onClick={() => void switchBranch(branch, false)}
                          className={`ced-branch-item${isCurrent ? ' current' : ''}`}
                        >
                          <GitBranch size={13} className="ced-row-icon" />
                          <span className="ced-branch-item-text">
                            <span className="ced-branch-item-name">{branch}</span>
                            {branch === gitInfo.branch && gitInfo.changed_files > 0 && (
                              <span className="ced-branch-item-meta">{t('mind_inspector.code_env_branch_dirty', { n: gitInfo.changed_files })}</span>
                            )}
                          </span>
                          {isCurrent && <Check size={14} className="ced-check" />}
                        </button>
                      );
                    })}
                  </div>
                  {branchError && <div className="ced-branch-error">{branchError}</div>}
                  {!isolated && <div className="ced-branch-footer">
                    {creatingBranch ? (
                      <form
                        className="ced-branch-create-form"
                        onSubmit={e => { e.preventDefault(); void switchBranch(newBranchDraft, true); }}
                      >
                        <input
                          autoFocus
                          value={newBranchDraft}
                          onChange={e => setNewBranchDraft(e.target.value)}
                          placeholder={t('workbench.envNewName')}
                          disabled={branchBusy}
                        />
                        <button type="submit" disabled={branchBusy || !newBranchDraft.trim()}>{t('workbench.envCheckoutAction')}</button>
                      </form>
                    ) : (
                      <button
                        type="button"
                        className="ced-branch-iso-cta"
                        onClick={() => { setBranchError(null); setCreatingBranch(true); }}
                      >
                        <span>+ {t('workbench.envCreateAction')}…</span>
                      </button>
                    )}
                  </div>}
                </div>
              )}
            </div>, getMindPortalRoot() ?? document.body,
          )}
        </div>

        {gitInfo?.is_repo && (
          <button
            type="button"
            className="ced-branch-pill"
            onClick={() => {
              setWsOpen(false);
              setMoreOpen(true);
              setBranchQuery('');
              setBranchOpen(true);
            }}
            title={isolated ? t('workbench.envStartHint', { branch: shownBranch }) : `${t('mind_inspector.code_env_branch_hint', { branch: gitInfo.branch })}${gitInfo.changed_files > 0 ? ` · ${t('mind_inspector.code_env_branch_dirty', { n: gitInfo.changed_files })}` : ''}`}
          >
            <GitBranch size={11} />
            <span>{isolated ? t('workbench.envStartLabel', { branch: shownBranch }) : shownBranch}</span>
          </button>
        )}
      </div>
    </div>
  );
}
