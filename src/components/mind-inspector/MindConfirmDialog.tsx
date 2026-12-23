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
  initialFocus?: 'cancel' | 'confirm';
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
  initialFocus = 'confirm',
  onConfirm,
  onCancel,
}) => {
  const { t } = useTranslation();
  const messageRef = useRef<HTMLParagraphElement>(null);
  const cancelBtnRef = useRef<HTMLButtonElement>(null);
  const confirmBtnRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    const prevFocus = document.activeElement as HTMLElement | null;
    (initialFocus === 'cancel' ? cancelBtnRef : confirmBtnRef).current?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing) return;
      if (event.key === 'Tab' && !event.altKey && !event.ctrlKey && !event.metaKey) {
        event.preventDefault();
        const cancel = cancelBtnRef.current;
        const confirm = confirmBtnRef.current;
        const message = messageRef.current;
        if (!cancel || !confirm) return;
        const stops = message && message.scrollHeight > message.clientHeight
          ? [message, cancel, confirm] : [cancel, confirm];
        const current = stops.findIndex(node => document.activeElement === node);
        const next = current < 0 ? 0 : (current + (event.shiftKey ? -1 : 1) + stops.length) % stops.length;
        stops[next].focus();
      } else if (event.key === 'Escape') {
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
  }, [open, onCancel, initialFocus]);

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
        <p ref={messageRef} tabIndex={-1} id="mind-confirm-message" className="mind-confirm-message">
          {message}
        </p>
        <div className="mind-confirm-actions">
          <button
            ref={cancelBtnRef}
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
      initialFocus={pending?.initialFocus}
      onConfirm={handleConfirm}
      onCancel={handleCancel}
    />
  );

  return { confirm, dialog, cancel: handleCancel };
}
