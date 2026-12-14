/**
 * 清空确认对话框（iOS 弹窗风格）
 *
 * 通用确认弹窗，用于清空记忆等危险操作的二次确认。
 */

import React, { useCallback, useEffect, useId, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

export interface ClearConfirmDialogProps {
  children?: React.ReactNode;
  open: boolean;
  loading: boolean;
  onConfirm: () => void;
  onCancel: () => void;
  /** 覆盖默认标题（如恢复备份确认） */
  title?: string;
  /** 覆盖默认说明文案 */
  message?: string;
  /** 覆盖默认确认按钮文案 */
  confirmLabel?: string;
  /** 覆盖默认取消按钮文案 */
  cancelLabel?: string;
  /** 覆盖默认执行中按钮文案 */
  loadingLabel?: string;
  /** 是否危险操作（红色确认按钮，默认 true） */
  danger?: boolean;
}

const ClearConfirmDialog: React.FC<ClearConfirmDialogProps> = ({
  open,
  loading,
  onConfirm,
  onCancel,
  title,
  message,
  confirmLabel,
  cancelLabel,
  loadingLabel,
  danger = true,
  children,
}) => {
  const { t } = useTranslation();
  const titleId = useId();
  const messageId = useId();
  const confirmBtnRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    const prevFocus = document.activeElement as HTMLElement | null;
    confirmBtnRef.current?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !loading) {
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
  }, [open, loading, onCancel]);

  if (!open) return null;
  const accentColor = danger ? '#E53935' : 'var(--panel-accent)';
  return (
    <div
      className="vivian-modal-backdrop"
      role="presentation"
      style={{
        position: 'fixed',
        inset: 0,
        zIndex: 10000,
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
        background: 'var(--panel-overlay)',
        backdropFilter: 'blur(12px) saturate(120%)',
        WebkitBackdropFilter: 'blur(12px) saturate(120%)',
      }}
      onClick={loading ? undefined : onCancel}
    >
      <div
        className="vivian-modal-panel"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={messageId}
        onClick={(e) => e.stopPropagation()}
        style={{
          width: 360,
          maxWidth: '90vw',
          borderRadius: 18,
          overflow: 'hidden',
          background: 'var(--panel-surface)',
          border: '1.5px solid var(--panel-border)',
          boxShadow: 'var(--panel-shadow-elevated)',
        }}
      >
        <div style={{ padding: '22px 22px 16px', textAlign: 'center' }}>
          <div
            className="vivian-icon-pop"
            style={{
              width: 44,
              height: 44,
              borderRadius: '50%',
              background: danger ? 'rgba(229, 57, 53, 0.10)' : 'var(--panel-accent-soft)',
              border: `1.5px solid ${danger ? 'rgba(229, 57, 53, 0.25)' : 'var(--panel-border)'}`,
              display: 'inline-flex',
              alignItems: 'center',
              justifyContent: 'center',
              marginBottom: 12,
            }}
          >
            <svg width="22" height="22" viewBox="0 0 24 24" fill="none" aria-hidden="true">
              <path
                d="M12 8v5M12 16.5v.5"
                stroke={accentColor}
                strokeWidth="2"
                strokeLinecap="round"
              />
              <circle cx="12" cy="12" r="9.5" stroke={accentColor} strokeWidth="1.6" opacity="0.6" />
            </svg>
          </div>
          <div id={titleId} style={{ fontSize: 16, fontWeight: 700, color: 'var(--panel-text)', marginBottom: 6 }}>
            {title ?? t('memory.clear_title')}
          </div>
          <div
            id={messageId}
            style={{
              fontSize: 13,
              lineHeight: 1.6,
              color: 'var(--panel-text-secondary)',
              whiteSpace: 'pre-wrap',
              wordBreak: 'break-word',
            }}
          >
            {message ?? t('memory.clear_message')}
          </div>
        </div>
        {children}
        <div style={{ height: 1, background: 'var(--panel-border)' }} />
        <div style={{ display: 'flex' }}>
          <button
            type="button"
            className="vivian-dialog-btn"
            onClick={loading ? undefined : onCancel}
            disabled={loading}
            style={{
              flex: 1,
              padding: '13px 0',
              fontSize: 15,
              fontWeight: 500,
              color: 'var(--panel-text)',
              background: 'transparent',
              cursor: loading ? 'not-allowed' : 'pointer',
              opacity: loading ? 0.5 : 1,
              borderRight: '1.5px solid var(--panel-border)',
            }}
          >
            {cancelLabel ?? t('memory.clear_btn_cancel')}
          </button>
          <button
            ref={confirmBtnRef}
            type="button"
            className={`vivian-dialog-btn${danger ? ' is-danger' : ''}`}
            onClick={onConfirm}
            disabled={loading}
            style={{
              flex: 1,
              padding: '13px 0',
              fontSize: 15,
              fontWeight: 600,
              color: accentColor,
              background: 'transparent',
              cursor: loading ? 'not-allowed' : 'pointer',
              opacity: loading ? 0.6 : 1,
            }}
          >
            {loading ? (loadingLabel ?? t('memory.clear_btn_clearing')) : (confirmLabel ?? t('memory.clear_btn_confirm'))}
          </button>
        </div>
      </div>
    </div>
  );
};

export interface SettingsConfirmOptions {
  title?: string;
  message: string;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
}

export function useSettingsConfirm() {
  const [pending, setPending] = useState<(SettingsConfirmOptions & { resolve: (ok: boolean) => void }) | null>(null);

  const confirm = useCallback((options: string | SettingsConfirmOptions): Promise<boolean> => {
    const normalized: SettingsConfirmOptions = typeof options === 'string' ? { message: options } : options;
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
    <ClearConfirmDialog
      open={pending !== null}
      loading={false}
      title={pending?.title}
      message={pending?.message}
      confirmLabel={pending?.confirmLabel}
      cancelLabel={pending?.cancelLabel}
      danger={pending?.danger ?? true}
      onConfirm={handleConfirm}
      onCancel={handleCancel}
    />
  );

  return { confirm, dialog };
}

export default ClearConfirmDialog;
