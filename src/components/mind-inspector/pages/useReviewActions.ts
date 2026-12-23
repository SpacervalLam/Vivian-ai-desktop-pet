import { useLayoutEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import type { ReviewOperation } from './changeReviewModel';
import type { MindConfirmOptions } from '../MindConfirmDialog';

interface Receipt { path: string; token: string }
const receipts = new Map<string, Receipt>();

/** Keep the last recovery token when switching away from the review tab. */
export function useReviewActions(workspace: string, enabled: boolean, confirm: (options: MindConfirmOptions) => Promise<boolean>,
  refresh: () => void, onApplied?: () => void) {
  const { t } = useTranslation();
  const [receipt, setReceipt] = useState(() => receipts.get(workspace));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const pending = useRef(false);
  const alive = useRef(true);
  const generation = useRef(0);
  useLayoutEffect(() => {
    alive.current = true;
    setReceipt(receipts.get(workspace));
    return () => { alive.current = false; generation.current += 1; };
  }, [workspace, enabled]);
  const apply = async (action: ReviewOperation, path: string, revision: string, hunk: number | null, label: string) => {
    if (!enabled || pending.current) return;
    const view = generation.current;
    pending.current = true;
    setBusy(true);
    setError('');
    try {
      const confirmed = action === 'discard';
      if (confirmed && !await confirm({
        title: t('changeReview.discardTitle'),
        message: t('changeReview.discardConfirm', { workspace, path, label }),
        confirmLabel: t('changeReview.discard'), danger: true, initialFocus: 'cancel',
      })) return;
      if (!alive.current || generation.current !== view) return;
      const token = await invoke<string | null>('git_apply_review', {
        workingDirectory: workspace, scope: action === 'unstage' ? 'staged' : 'unstaged',
        action, path, revision, hunk, confirmed,
      });
      if (token) {
        receipts.delete(workspace);
        receipts.set(workspace, { path, token });
        while (receipts.size > 4) receipts.delete(receipts.keys().next().value!);
      } else if (action === 'restore') receipts.delete(workspace);
      if (!alive.current || generation.current !== view) return;
      setReceipt(receipts.get(workspace));
      refresh();
      onApplied?.();
    } catch (e) {
      if (alive.current && generation.current === view) setError(String(e));
    } finally {
      pending.current = false;
      if (alive.current) setBusy(false);
    }
  };
  const restore = () => receipt && apply('restore', receipt.path, receipt.token, null, '');
  return { busy, pending, apply, restore, receipt, error, clearError: () => setError('') };
}
