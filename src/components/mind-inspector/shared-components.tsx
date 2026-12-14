/**
 * Mind Inspector 共享组件库
 *
 * 基于 iOS 设计系统实现的纯展示组件。所有视觉常量从 design-system.ts 导入，
 * 全部使用内联样式。每个组件均使用 React.memo 优化并支持可选 style 覆盖。
 */

import React from 'react';
import {
  TYPO,
  SPACING,
  RADIUS,
  EASE,
  DURATION,
} from './design-system';

type CSSProperties = React.CSSProperties;

// === 关键帧注入（一次性，用于脉冲、旋转与流动动画） ===
const KEYFRAMES_ID = 'mind-inspector-keyframes';
if (typeof document !== 'undefined' && !document.getElementById(KEYFRAMES_ID)) {
  const style = document.createElement('style');
  style.id = KEYFRAMES_ID;
  style.textContent = `
@keyframes mind-inspector-pulse {
  0% { transform: scale(1); opacity: 0.5; }
  100% { transform: scale(2.6); opacity: 0; }
}
@keyframes mind-inspector-spin {
  to { transform: rotate(360deg); }
}
@keyframes mind-inspector-flow {
  0% { stroke-dashoffset: 20; }
  100% { stroke-dashoffset: 0; }
}`;
  document.head.appendChild(style);
}

// 1. Card — 基础卡片（iOS 风格：磨砂玻璃 + continuous corners）
export interface CardProps {
  /** 开启 hover 效果（上浮 + 边框高亮 + 阴影增强） */
  hover?: boolean;
  /** 使用提升的卡片背景 */
  elevated?: boolean;
  className?: string;
  style?: CSSProperties;
  children?: React.ReactNode;
  onClick?: () => void;
  /** 额外的鼠标进入回调（不会覆盖内部 hover 状态） */
  onMouseEnterExternal?: () => void;
  /** 额外的鼠标离开回调（不会覆盖内部 hover 状态） */
  onMouseLeaveExternal?: () => void;
}

const CardBase: React.FC<CardProps> = ({
  hover,
  elevated,
  className,
  style,
  children,
  onClick,
  onMouseEnterExternal,
  onMouseLeaveExternal,
}) => {
  const interactive = Boolean(hover || onClick);
  const handleKeyDown: React.KeyboardEventHandler<HTMLDivElement> | undefined = onClick
    ? (event) => {
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault();
          onClick();
        }
      }
    : undefined;
  return (
    <div
      className={[
        'mind-shared-card',
        interactive ? 'is-interactive' : '',
        elevated ? 'is-elevated' : '',
        className ?? '',
      ].filter(Boolean).join(' ')}
      role={onClick ? 'button' : undefined}
      tabIndex={onClick ? 0 : undefined}
      onClick={onClick}
      onKeyDown={handleKeyDown}
      onMouseEnter={onMouseEnterExternal}
      onMouseLeave={onMouseLeaveExternal}
      style={{
        position: 'relative',
        borderRadius: RADIUS.lg,
        overflow: 'hidden',
        padding: SPACING.cardPadding,
        transition: `transform ${DURATION.normal}s ${EASE.ios}, border-color ${DURATION.normal}s ${EASE.swift}, background ${DURATION.normal}s ${EASE.swift}, box-shadow ${DURATION.normal}s ${EASE.ios}`,
        cursor: onClick ? 'pointer' : 'default',
        ...style,
      }}
    >
      {/* 手账纸卡顶部细高光（低饱和纸缘） */}
      <div
        aria-hidden
        style={{
          position: 'absolute',
          top: 0,
          left: RADIUS.lg,
          right: RADIUS.lg,
          height: 1,
          background:
            'linear-gradient(90deg, transparent 0%, var(--panel-border-light) 50%, transparent 100%)',
          borderRadius: 1,
          pointerEvents: 'none',
        }}
      />
      {children}
    </div>
  );
};

export const Card = React.memo(CardBase);

// 2. EmptyState — 空状态（圆角占位）
export interface EmptyStateProps {
  icon?: React.ReactNode;
  text?: React.ReactNode;
  spinner?: boolean;
  style?: CSSProperties;
}

const EmptyStateBase: React.FC<EmptyStateProps> = ({
  icon,
  text,
  spinner,
  style,
}) => {
  return (
    <div
      style={{
        display: 'flex',
        flexDirection: 'column',
        alignItems: 'center',
        justifyContent: 'center',
        gap: SPACING.sm,
        padding: `${SPACING.xl}px ${SPACING.md}px`,
        color: 'var(--panel-text-tertiary)',
        ...style,
      }}
    >
      {icon && (
        <div
          style={{
            opacity: 0.5,
            padding: SPACING.md,
            borderRadius: RADIUS.lg,
            background: 'var(--panel-surface)',
            border: '1px solid var(--panel-border)',
          }}
        >
          {icon}
        </div>
      )}
      {spinner && (
        <div
          style={{
            width: 20,
            height: 20,
            border: '2px solid var(--panel-border-hover)',
            borderTopColor: 'var(--panel-accent)',
            borderRadius: RADIUS.pill,
            animation: 'mind-inspector-spin 0.8s linear infinite',
          }}
        />
      )}
      {text && (
        <div style={{ ...TYPO.body, color: 'var(--panel-text-tertiary)' }}>{text}</div>
      )}
    </div>
  );
};

export const EmptyState = React.memo(EmptyStateBase);

// 7. SectionTitle — 区块标题（手账铅笔线与毛边标签）
export interface SectionTitleProps {
  children?: React.ReactNode;
  style?: CSSProperties;
}

const SectionTitleBase: React.FC<SectionTitleProps> = ({ children, style }) => {
  return (
    <div
      style={{
        display: 'flex',
        alignItems: 'center',
        gap: 8,
        ...TYPO.caption,
        color: 'var(--panel-accent)',
        ...style,
      }}
    >
      <span
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          padding: '2px 9px',
          borderRadius: 6,
          background: 'var(--sticker-sky-soft)',
          color: 'var(--panel-accent-bright)',
        }}
      >
        {children}
      </span>
      {/* 铅笔延长线 */}
      <span
        style={{
          flex: 1,
          height: 1,
          minWidth: 20,
          background: 'repeating-linear-gradient(90deg, var(--panel-border) 0 5px, transparent 5px 9px)',
          opacity: 0.7,
        }}
      />
    </div>
  );
};

export const SectionTitle = React.memo(SectionTitleBase);

// 8. Tag — 标签胶囊（iOS Capsule 风格）
export interface TagProps {
  children?: React.ReactNode;
  color?: string;
  style?: CSSProperties;
}

const TagBase: React.FC<TagProps> = ({ children, color, style }) => {
  const tagColor = color ?? 'var(--panel-accent)';
  return (
    <span
      style={{
        display: 'inline-flex',
        alignItems: 'center',
        borderRadius: RADIUS.pill,
        padding: `3px ${SPACING.sm + 2}px`,
        ...TYPO.micro,
        fontWeight: 600,
        color: tagColor,
        background: `color-mix(in srgb, ${tagColor} 12%, transparent)`,
        border: `1px solid color-mix(in srgb, ${tagColor} 24%, transparent)`,
        whiteSpace: 'nowrap',
        ...style,
      }}
    >
      {children}
    </span>
  );
};

export const Tag = React.memo(TagBase);

// 9. IconButton — 图标按钮（iOS 按压反馈）
export interface IconButtonProps {
  children?: React.ReactNode;
  onClick?: () => void;
  title?: string;
  active?: boolean;
  disabled?: boolean;
  style?: CSSProperties;
}

const IconButtonBase: React.FC<IconButtonProps> = ({
  children,
  onClick,
  title,
  active,
  disabled,
  style,
}) => {
  return (
    <button
      type="button"
      title={title}
      aria-label={title}
      onClick={onClick}
      disabled={disabled}
      className={`mind-shared-icon-btn${active ? ' is-active' : ''}`}
      style={{
        borderRadius: RADIUS.sm,
        cursor: disabled ? 'not-allowed' : onClick ? 'pointer' : 'default',
        opacity: disabled ? 0.4 : 1,
        transition: `background ${DURATION.fast}s ${EASE.swift}, color ${DURATION.fast}s ${EASE.swift}, transform ${DURATION.fast}s ${EASE.spring}, opacity ${DURATION.fast}s ${EASE.swift}, box-shadow ${DURATION.fast}s ${EASE.swift}`,
        fontFamily: TYPO.fontFamily,
        ...style,
      }}
    >
      {children}
    </button>
  );
};

export const IconButton = React.memo(IconButtonBase);
