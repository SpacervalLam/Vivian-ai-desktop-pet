import React, { useEffect, useRef, useState } from 'react';
import '../styles/desktopGlass.css';
import { useTranslation } from 'react-i18next';

export type ToastType = 'info' | 'success' | 'error' | 'warning';

/** toast 附带的一键操作，后端/主窗口随 toast:show 下发 */
export interface ToastAction {
  /** switch_theme：一键切换界面主题；open_url：优先用内置浏览器前台打开 url */
  kind: 'switch_theme' | 'open_url' | 'open_work_session' | 'watch_desktop';
  sessionId?: string;
  cancelLabel?: string;
  /** switch_theme 时的目标主题 */
  theme?: 'light' | 'dark';
  /** open_url 时的目标地址（仅允许 http(s)，打开前由处理方校验） */
  url?: string;
  /** 按钮文案（按界面语言本地化） */
  label: string;
}

export interface ToastProps {
  message: string;
  type?: ToastType;
  duration?: number;
  /** 0-100 进度百分比，提供时在 toast 底部渲染进度条 */
  progress?: number;
  /** 提供时渲染操作按钮，点击触发 onAction */
  action?: ToastAction;
  onAction?: () => void;
  onClose?: () => void;
}

const iconPaths: Record<ToastType, string> = {
  info: 'M12 11.2v5.3M12 7.6h.01',
  success: 'M7.2 12.4l3.3 3.3L16.8 8.6',
  error: 'M8.4 8.4l7.2 7.2M15.6 8.4l-7.2 7.2',
  warning: 'M12 7.4v6.2M12 16.6h.01',
};

/**
 * 单个 Toast 视觉单元。定位由父容器决定，组件本身只负责
 * 一条 toast 的外观、入场/出场动画与自动关闭计时。
 */
const Toast: React.FC<ToastProps> = ({
  message,
  type = 'info',
  duration = 3000,
  progress,
  action,
  onAction,
  onClose,
}) => {
  const [visible, setVisible] = useState(false);
  const { t } = useTranslation();
  // onClose 存 ref：父组件每次渲染都传入新的箭头函数，若作为 effect 依赖会导致
  // 每次内容更新都重跑 effect——自动关闭计时器被反复重置，高频更新下的 toast 永不消失
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    setVisible(true);
    // duration <= 0 表示持久 toast（如后台任务进度）：不启动自动关闭计时器，
    // 由外部通过同 key 更新 duration>0 或直接移除来关闭。
    if (duration <= 0) return;
    const hideTimer = window.setTimeout(() => setVisible(false), duration);
    const closeTimer = window.setTimeout(() => onCloseRef.current?.(), duration + 250);
    return () => {
      window.clearTimeout(hideTimer);
      window.clearTimeout(closeTimer);
    };
  }, [duration]);

  const percent = progress != null && progress >= 0 ? Math.min(100, progress) : null;
  return (
    <div
      className="vivian-glass vivian-toast toast-notice"
      data-type={type}
      data-visible={visible}
      role={type === 'error' ? 'alert' : 'status'}
    >
      <svg className="toast-icon" width="21" height="21" viewBox="0 0 24 24" fill="none" aria-hidden>
        <circle cx="12" cy="12" r="10.5" fill="currentColor" opacity=".13" />
        <path d={iconPaths[type]} stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
      <div className="toast-copy">
        {message}
        {action && onAction && (
          <button type="button" onClick={onAction}>{action.label}</button>
        )}
        {action?.cancelLabel && (
          <button type="button" className="toast-cancel" onClick={onClose}>{action.cancelLabel}</button>
        )}
        {percent !== null && (
          <div className="toast-meter" role="progressbar" aria-label={message} aria-valuenow={percent}>
            <div style={{ width: `${percent}%` }} />
          </div>
        )}
      </div>
      {onClose && (
        <button
          type="button"
          className="toast-close"
          aria-label={t('common.close')}
          onClick={() => onCloseRef.current?.()}
        >
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden>
            <path d="M4 4l8 8m0-8-8 8" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
          </svg>
        </button>
      )}
    </div>
  );
};

export default Toast;
