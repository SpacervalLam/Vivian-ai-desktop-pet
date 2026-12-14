import React, { useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { getMindPortalRoot } from './mindPortal';

export interface MindConfirmOptions {
  title?: string;
  message: string;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
}

export interface MindConfirmDialogProps extends MindConfirmOptions {
  open: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}

export const MindConfirmDialog: React.FC<MindConfirmDialogProps> = ({
  open,
  title,
  message,
  confirmLabel,
  cancelLabel,
  danger = true,
  onConfirm,
  onCancel,
}) => {
  const { t } = useTranslation();
  const confirmBtnRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    const prevFocus = document.activeElement as HTMLElement | null;
    confirmBtnRef.current?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        onCancel();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => {
      window.removeEventListener('keydown', onKeyDown, true);
      prevFocus?.focus?.();
    };
  }, [open, onCancel]);

  if (!open) return null;
  const host = getMindPortalRoot();
  if (!host) return null;

  return createPortal(
    <div
      className="mind-confirm-backdrop"
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onCancel();
      }}
    >
      <div
        className="mind-confirm-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby={title ? 'mind-confirm-title' : undefined}
        aria-describedby="mind-confirm-message"
      >
        {title && (
          <h3 id="mind-confirm-title" className="mind-confirm-title">
            {title}
          </h3>
        )}
        <p id="mind-confirm-message" className="mind-confirm-message">
          {message}
        </p>
        <div className="mind-confirm-actions">
          <button
            type="button"
            className="mind-confirm-btn"
            onClick={onCancel}
          >
            {cancelLabel ?? t('common.cancel', { defaultValue: '取消' })}
          </button>
          <button
            ref={confirmBtnRef}
            type="button"
            className={`mind-confirm-btn ${danger ? 'is-danger' : 'is-primary'}`}
            onClick={onConfirm}
          >
            {confirmLabel ?? t('common.confirm', { defaultValue: '确认' })}
          </button>
        </div>
      </div>
    </div>,
    host,
  );
};

interface PendingConfirm extends MindConfirmOptions {
  resolve: (confirmed: boolean) => void;
}

/**
 * Promise-based in-app confirmation dialog hook.
 * Safe replacement for `window.confirm` in Tauri WebView.
 */
export function useMindConfirm() {
  const [pending, setPending] = useState<PendingConfirm | null>(null);

  const confirm = useCallback((options: string | MindConfirmOptions): Promise<boolean> => {
    const normalized: MindConfirmOptions = typeof options === 'string' ? { message: options } : options;
    return new Promise<boolean>((resolve) => {
      setPending({ ...normalized, resolve });
    });
  }, []);

  const handleConfirm = useCallback(() => {
    setPending((prev) => {
      prev?.resolve(true);
      return null;
    });
  }, []);

  const handleCancel = useCallback(() => {
    setPending((prev) => {
      prev?.resolve(false);
      return null;
    });
  }, []);

  const dialog = (
    <MindConfirmDialog
      open={pending !== null}
      title={pending?.title}
      message={pending?.message ?? ''}
      confirmLabel={pending?.confirmLabel}
      cancelLabel={pending?.cancelLabel}
      danger={pending?.danger ?? true}
      onConfirm={handleConfirm}
      onCancel={handleCancel}
    />
  );

  return { confirm, dialog };
}
