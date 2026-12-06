import React, { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { stripActions } from '../utils/ActionText';
import { computeDuration } from '../utils/bubbleText';
import { STICKER_BUBBLE_SIZE } from '../utils/bubbleContent';
import StickerImage from './stickers/StickerImage';
import type { StickerRef } from '../types';
import { characterVisuals } from '../characterPackages';

export type BubblePosition = 'top' | 'bottom' | 'left' | 'right';

export interface MessageBubbleProps {
  text: string;
  sticker?: StickerRef;
  duration?: number;
  onClose?: () => void;
  position?: BubblePosition;
  maxWidth?: number;
  /** Tail tip coordinate along the bubble edge, in logical pixels. */
  tailOffset?: number;
  /** 角色 ID：决定气泡配色。角色包可提供专属主题，未收录角色回退默认深色 */
  characterId?: string;
  /** 跨角色对话标记：true 时切换为虚线边框样式 */
  crossCharacter?: boolean;
  /** 跨角色对话的收听人名称（显示在气泡角落） */
  listenerName?: string;
}

interface BubbleTheme {
  background: string;
  textColor: string;
  tailColor: string;
  /** 外光晕 + inset 描边：边框写进 box-shadow 里，不会占布局空间 */
  shadow: string;
  /** 跨角色对话标记用的边框颜色，取该角色的主色 */
  crossBorderColor: string;
}

const BUBBLE_THEMES: Record<string, BubbleTheme> = {
  // Nana：紫底银字
  nana: {
    background: 'linear-gradient(135deg, rgba(108, 92, 231, 0.95) 0%, rgba(191, 90, 242, 0.92) 100%)',
    textColor: '#EDEDF7',
    tailColor: '#6c5ce7',
    shadow: '0 6px 20px rgba(108, 92, 231, 0.38)',
    crossBorderColor: 'rgba(191, 90, 242, 0.7)',
  },
  // Vivian：奶白底 + 黄色内嵌边框（可爱风）
  vivian: {
    background: 'rgba(255, 251, 230, 0.97)',
    textColor: '#5A4515',
    tailColor: '#FFF6D4',
    // 黄色外光晕 + 2px 黄色内嵌边框（inset 不占布局空间）
    shadow: '0 6px 20px rgba(255, 214, 10, 0.38), inset 0 0 0 2px #FFD60A',
    crossBorderColor: 'rgba(255, 214, 10, 0.65)',
  },


};

const DEFAULT_THEME: BubbleTheme = {
  background: 'var(--bg-overlay)',
  textColor: 'var(--text-primary)',
  tailColor: 'rgba(30, 30, 40, 0.95)',
  shadow: '0 6px 20px rgba(0, 0, 0, 0.15)',
  crossBorderColor: 'rgba(255, 255, 255, 0.35)',
};

const getBubbleTheme = (charId?: string): BubbleTheme => {
  if (charId && characterVisuals(charId).bubbleTheme) return characterVisuals(charId).bubbleTheme!;
  if (charId && BUBBLE_THEMES[charId]) return BUBBLE_THEMES[charId];
  return DEFAULT_THEME;
};

// 入场动画初始位移（与主题无关，提取为模块级常量避免每次渲染重建）
const INITIAL_TRANSFORM: Record<BubblePosition, string> = {
  top: 'translateY(8px) scale(0.9)',
  bottom: 'translateY(-8px) scale(0.9)',
  left: 'translateX(8px) scale(0.9)',
  right: 'translateX(-8px) scale(0.9)',
};

const TRANSFORM_ORIGIN: Record<BubblePosition, string> = {
  top: 'bottom center',
  bottom: 'top center',
  left: 'right center',
  right: 'left center',
};

// 收信人标签静态样式（与主题无关）
const LISTENER_TAG_STYLE: React.CSSProperties = {
  display: 'inline-flex',
  alignItems: 'center',
  gap: 4,
  marginBottom: 6,
  padding: '2px 7px',
  borderRadius: 999,
  color: 'inherit',
  background: 'rgba(0, 0, 0, 0.08)',
  fontSize: 10,
  fontWeight: 600,
  lineHeight: '14px',
  letterSpacing: 0.2,
};

const MessageBubble: React.FC<MessageBubbleProps> = ({
  text,
  sticker,
  duration,
  onClose,
  position = 'top',
  maxWidth = 300,
  tailOffset,
  characterId,
  crossCharacter,
  listenerName,
}) => {
  const [visible, setVisible] = useState(false);
  const closedRef = useRef(false);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const dwell = duration ?? computeDuration(stripActions(text));
  const theme = getBubbleTheme(characterId);
  const { t } = useTranslation();

  useEffect(() => {
    closedRef.current = false;
    setVisible(true);
    if (dwell <= 0) return;
    const hideTimer = window.setTimeout(() => setVisible(false), dwell);
    const closeTimer = window.setTimeout(() => {
      if (!closedRef.current) {
        closedRef.current = true;
        onCloseRef.current?.();
      }
    }, dwell + 250);
    return () => {
      window.clearTimeout(hideTimer);
      window.clearTimeout(closeTimer);
    };
  }, [dwell, text, sticker?.id, sticker?.version]);

  // tailStyles 依赖 theme.tailColor，按 position 构建一份即可
  const tailStyle: React.CSSProperties = (() => {
    const base = { width: 0, height: 0 } as React.CSSProperties;
    const offset = tailOffset === undefined ? 'calc(50% - 8px)' : tailOffset - 8 - (crossCharacter ? 1.5 : 0);
    switch (position) {
      case 'top':
        return { ...base, bottom: -6, left: offset, borderTop: `8px solid ${theme.tailColor}`, borderLeft: '8px solid transparent', borderRight: '8px solid transparent' };
      case 'bottom':
        return { ...base, top: -6, left: offset, borderBottom: `8px solid ${theme.tailColor}`, borderLeft: '8px solid transparent', borderRight: '8px solid transparent' };
      case 'left':
        return { ...base, right: -6, top: offset, borderLeft: `8px solid ${theme.tailColor}`, borderTop: '8px solid transparent', borderBottom: '8px solid transparent' };
      case 'right':
        return { ...base, left: -6, top: offset, borderRight: `8px solid ${theme.tailColor}`, borderTop: '8px solid transparent', borderBottom: '8px solid transparent' };
      default:
        return base;
    }
  })();

  // 跨角色模式：用角色色描边标记对话对象，和普通对用户气泡区分
  const crossStyle: React.CSSProperties = crossCharacter ? {
    border: `1.5px solid ${theme.crossBorderColor}`,
    boxShadow: '0 4px 16px rgba(0, 0, 0, 0.08)',
  } : {};

  return (
    <div
      style={{
        position: 'relative',
        maxWidth,
        opacity: visible ? 1 : 0,
        transform: visible ? 'translate(0, 0) scale(1)' : INITIAL_TRANSFORM[position],
        transformOrigin: TRANSFORM_ORIGIN[position],
        transition:
          'opacity 0.22s ease, transform 0.34s var(--ease-spring, cubic-bezier(0.34, 1.38, 0.64, 1))',
        background: theme.background,
        color: theme.textColor,
        borderRadius: 12,
        padding: sticker ? 3 : '10px 14px',
        ...(sticker ? { width: STICKER_BUBBLE_SIZE, height: STICKER_BUBBLE_SIZE, boxSizing: 'border-box' as const, flexShrink: 0 } : {}),
        boxShadow: theme.shadow,
        backdropFilter: 'blur(10px)',
        WebkitBackdropFilter: 'blur(10px)',
        fontFamily: 'inherit',
        fontSize: 14,
        lineHeight: 1.55,
        wordBreak: 'break-word',
        whiteSpace: 'pre-wrap',
        pointerEvents: 'auto',
        ...crossStyle,
      }}
    >
      <span style={{ position: 'absolute', ...tailStyle }} />
      {crossCharacter && listenerName && !sticker && (
        <span style={LISTENER_TAG_STYLE} aria-label={t('chat.cross_character_to', { name: listenerName })}>
          <span aria-hidden="true">↗</span> {t('chat.cross_character_to', { name: listenerName })}
        </span>
      )}
      {sticker ? <div style={{ position: 'relative', display: 'flex', alignItems: 'center', justifyContent: 'center', width: '100%', height: '100%' }} title={crossCharacter && listenerName ? `${listenerName}: ${sticker.meaning}` : sticker.meaning}>
        <StickerImage sticker={sticker} size={STICKER_BUBBLE_SIZE - 6} />
      </div> : <span style={{ display: 'block' }}>{stripActions(text)}</span>}
      {/* 明确标出这是说给另一位角色的话，避免与对用户发言混淆 */}
    </div>
  );
};

// React.memo：settled 气泡在 active 气泡流式更新时无需重渲染
// （settled 气泡 text/duration/position/characterId 均稳定，onClose 未传）
export default React.memo(MessageBubble);
