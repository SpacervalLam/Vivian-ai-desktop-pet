import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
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
  workspace: string;
  hasCustomDraftWorkspace: boolean;
  recentWorkspaces: string[];
  workspaceName: (path: string) => string;
  isolated: boolean;
  onIsolatedChange: (next: boolean) => void;
  onPickWorkspace: () => void;
  onSelectWorkspace: (path: string) => void;
  onClearDraftWorkspace?: () => void;
}

export default function ComposerEnvDock({
  workspace,
  hasCustomDraftWorkspace,
  recentWorkspaces,
  workspaceName,
  isolated,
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
    setBranchBusy(true);
    setBranchError(null);
    try {
      const res = await invoke<{ ok: boolean; error: string | null }>('git_switch_branch', {
        workingDirectory: dir,
        branch: target,
        create,
      });
      if (!res.ok) {
        setBranchError(res.error || '切换分支失败');
      } else {
        setCreatingBranch(false);
        setNewBranchDraft('');
        reloadGit();
      }
    } catch (e) {
      setBranchError(String(e));
    } finally {
      setBranchBusy(false);
    }
  };

  useEffect(() => {
    const dir = workspace.trim();
    if (!dir) {
      setGitInfo(null);
      setBranches(null);
      return;
    }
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
    const id = window.setTimeout(() => branchInputRef.current?.focus(), 20);
    return () => { disposed = true; window.clearTimeout(id); };
  }, [branchOpen, workspace, gitInfo?.is_repo]);

  useEffect(() => {
    if (!wsOpen && !moreOpen && !branchOpen) return;
    const closeOutside = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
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
  }, [wsOpen, moreOpen, branchOpen]);

  const filteredBranches = useMemo(() => {
    const local = branches?.local ?? (gitInfo?.branch ? [gitInfo.branch] : []);
    const q = branchQuery.trim().toLowerCase();
    if (!q) return local;
    return local.filter(b => b.toLowerCase().includes(q));
  }, [branches, gitInfo?.branch, branchQuery]);

  const repoLabel = workspace ? workspaceName(workspace) : '';

  return (
    <div className="ced-dock" ref={rootRef}>
      <div className="ced-bar">
        <span className="ced-host-chip" title={t('mind_inspector.code_env_local_hint')}>
          <Monitor size={13} />
          <span>此计算机</span>
        </span>

        {workspace ? (
          <div className="ced-ws-wrap">
            <button
              type="button"
              className={`ced-ws-chip${wsOpen ? ' active' : ''}`}
              onClick={() => { setMoreOpen(false); setBranchOpen(false); setWsOpen(v => !v); }}
              title={workspace}
            >
              {hasCustomDraftWorkspace && onClearDraftWorkspace ? (
                <span
                  className="ced-ws-icon-swap"
                  role="button"
                  tabIndex={-1}
                  title={t('mind_inspector.code_env_reset_workspace')}
                  onClick={e => {
                    e.stopPropagation();
                    setWsOpen(false);
                    onClearDraftWorkspace();
                  }}
                >
                  <Folder size={13} className="ced-ico-folder" />
                  <X size={12} className="ced-ico-clear" />
                </span>
              ) : (
                <Folder size={13} />
              )}
              <span className="ced-ws-name">{repoLabel}</span>
            </button>

            {wsOpen && (
              <div className="ced-popover ced-ws-popover" role="menu">
                <div className="ced-pop-header">工作区目录</div>
                <button
                  type="button"
                  role="menuitem"
                  className="ced-pop-row is-accent"
                  onClick={() => { setWsOpen(false); onPickWorkspace(); }}
                >
                  <FolderOpen size={14} />
                  <span className="ced-pop-row-main">选择项目目录…</span>
                </button>
                {recentWorkspaces.length > 0 && <div className="ced-pop-sep" />}
                <div className="ced-pop-scroll">
                  {recentWorkspaces.slice(0, 8).map(dir => (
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
                      {dir === workspace && <Check size={13} className="ced-check" />}
                    </button>
                  ))}
                </div>
              </div>
            )}
          </div>
        ) : (
          <button
            type="button"
            className="ced-ws-chip is-empty"
            onClick={onPickWorkspace}
          >
            <FolderOpen size={13} />
            <span>选择项目目录</span>
          </button>
        )}

        <div className="ced-more-wrap">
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
            aria-label="更多工作区设置"
            title={t('mind_inspector.code_env_more_hint')}
          >
            <Ellipsis size={14} />
          </button>

          {moreOpen && (
            <div className="ced-popover ced-more-popover" role="dialog" aria-label="更多设置">
              <div className="ced-pop-header">更多设置</div>

              <button
                type="button"
                role="switch"
                aria-checked={isolated}
                className="ced-pop-row ced-switch-row"
                onClick={() => onIsolatedChange(!isolated)}
              >
                <GitFork size={14} className="ced-row-icon" />
                <span className="ced-pop-row-text">
                  <span className="ced-pop-row-main">
                    {gitInfo?.is_repo ? '新建工作树' : '在隔离工作区执行'}
                  </span>
                  <span className="ced-pop-row-desc">
                    {gitInfo?.is_repo ? '独立 Git Worktree 副本，不改动原分支' : '独立沙盒目录运行，不直接修改原目录'}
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
                  <span className="ced-pop-row-main">分支</span>
                  <span className="ced-branch-val">{gitInfo.branch}</span>
                  <ChevronRight size={13} className="ced-chevron" />
                </button>
              )}

              {branchOpen && gitInfo?.is_repo && (
                <div className="ced-popover ced-branch-popover" role="dialog" aria-label="分支列表">
                  <div className="ced-branch-search">
                    <Search size={13} />
                    <input
                      ref={branchInputRef}
                      value={branchQuery}
                      onChange={e => setBranchQuery(e.target.value)}
                      placeholder={`搜索 ${repoLabel} 分支`}
                      aria-label="搜索分支"
                    />
                  </div>
                  <div className="ced-pop-header">分支</div>
                  <div className="ced-pop-scroll ced-branch-list">
                    {filteredBranches.length === 0 ? (
                      <div className="ced-branch-empty">未找到匹配分支</div>
                    ) : filteredBranches.map(branch => {
                      const isCurrent = branch === gitInfo.branch;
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
                            {isCurrent && gitInfo.changed_files > 0 && (
                              <span className="ced-branch-item-meta">未提交: {gitInfo.changed_files} 个文件</span>
                            )}
                          </span>
                          {isCurrent && <Check size={14} className="ced-check" />}
                        </button>
                      );
                    })}
                  </div>
                  {branchError && <div className="ced-branch-error">{branchError}</div>}
                  <div className="ced-branch-footer">
                    {creatingBranch ? (
                      <form
                        className="ced-branch-create-form"
                        onSubmit={e => { e.preventDefault(); void switchBranch(newBranchDraft, true); }}
                      >
                        <input
                          autoFocus
                          value={newBranchDraft}
                          onChange={e => setNewBranchDraft(e.target.value)}
                          placeholder="输入新分支名…"
                          disabled={branchBusy}
                        />
                        <button type="submit" disabled={branchBusy || !newBranchDraft.trim()}>检出</button>
                      </form>
                    ) : (
                      <button
                        type="button"
                        className="ced-branch-iso-cta"
                        onClick={() => { setBranchError(null); setCreatingBranch(true); }}
                      >
                        <span>+ 创建并检出新分支…</span>
                      </button>
                    )}
                  </div>
                </div>
              )}
            </div>
          )}
        </div>

        {isolated && (
          <button
            type="button"
            className="ced-iso-badge"
            onClick={() => onIsolatedChange(false)}
            title={t('mind_inspector.code_env_iso_on_hint')}
          >
            <GitFork size={11} />
            <span>{gitInfo?.is_repo ? '新工作树' : '隔离工作区'}</span>
            <X size={10} />
          </button>
        )}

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
            title={`${t('mind_inspector.code_env_branch_hint', { branch: gitInfo.branch })}${gitInfo.changed_files > 0 ? ` · ${t('mind_inspector.code_env_branch_dirty', { n: gitInfo.changed_files })}` : ''}`}
          >
            <GitBranch size={11} />
            <span>{gitInfo.branch}</span>
          </button>
        )}
      </div>
    </div>
  );
}
