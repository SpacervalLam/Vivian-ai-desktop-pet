import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit } from '@tauri-apps/api/event';
import { WebviewWindow } from '@tauri-apps/api/webviewWindow';
import { open as openShell } from '@tauri-apps/plugin-shell';
import { useTranslation } from 'react-i18next';
import { AlarmClock, AlertCircle, Check, Copy, FileText, Globe, ImageOff, ListTodo, RotateCcw, ChevronRight as LucideChevronRight } from 'lucide-react';
import i18n from '../../i18n';
import { characterVisuals } from '../../characterPackages';
import type { StickerRef } from '../../types';
import { companionParagraphCommitted } from '../../utils/companionLatency';
import { hasVisibleChatText } from '../../utils/chatMessageContent';
import { openWebsite } from '../../utils/openWebsite';
import LoadingSpinner from '../LoadingSpinner';
import StickerImage from '../stickers/StickerImage';
import { ImageResults, type ImageHit } from './ImageResults';
import { AiAvatar } from './ChatAvatars';
import { renderChatMarkdown } from './chatMarkdown';
import { getVoicePlaybackState, stopVoicePlayback, subscribeVoicePlayback, toggleVoicePlayback } from './voicePlayback';

export type ChatRole = 'user' | 'assistant';

export interface ChatMessage {
  /** Owns an optimistic user bubble until the corresponding terminal event. */
  pendingStreamId?: string;
  historyId?: string;
  awaitingHistory?: boolean;
  id: string;
  role: ChatRole;
  content: string;
  timestamp: number;
  streaming?: boolean;
  error?: boolean;
  /** 对方忙碌时暂存排队中的用户消息 */
  queued?: boolean;
  imageDataUrl?: string;
  imagePath?: string;
  sticker?: StickerRef;
  character_id?: string;
  linkCard?: {
    pictures?: ImageHit[];
    url: string;
    title: string;
    description?: string;
    source?: string;
  };
  fileMeta?: {
    fileName: string;
    fileType: string;
    truncated: boolean;
    originalCharCount: number;
    filePath?: string;
    fileSize?: number;
  };
  voice?: {
    audioPath?: string;
    audioDataUrl?: string;
    duration: number;
  };
}

export interface CardMessage {
  id: string;
  cardType: 'todo' | 'scheduler';
  action: string;
  title: string;
  subtitle: string;
  timestamp: number;
}

// ── 图片 / 音频 LRU 缓存（双限：条数 + 字节预算，避免 base64 data URL 撑爆 V8 堆） ──
const IMAGE_CACHE_MAX = 24;
const IMAGE_CACHE_MAX_BYTES = 16 * 1024 * 1024;
const imageCache = new Map<string, string>();
let imageCacheBytes = 0;
export function imageCacheGet(key: string): string | undefined {
  const v = imageCache.get(key);
  if (v !== undefined) {
    imageCache.delete(key);
    imageCache.set(key, v);
  }
  return v;
}
export function imageCacheSet(key: string, value: string): void {
  const prev = imageCache.get(key);
  if (prev !== undefined) {
    imageCacheBytes = Math.max(0, imageCacheBytes - prev.length);
    imageCache.delete(key);
  }
  if (value.length > IMAGE_CACHE_MAX_BYTES) return;
  imageCache.set(key, value);
  imageCacheBytes += value.length;
  while (imageCache.size > IMAGE_CACHE_MAX || imageCacheBytes > IMAGE_CACHE_MAX_BYTES) {
    const oldest = imageCache.keys().next().value;
    if (oldest === undefined) break;
    const removed = imageCache.get(oldest);
    if (removed !== undefined) imageCacheBytes = Math.max(0, imageCacheBytes - removed.length);
    imageCache.delete(oldest);
  }
}

const AUDIO_CACHE_MAX = 12;
const AUDIO_CACHE_MAX_BYTES = 8 * 1024 * 1024;
const audioCache = new Map<string, string>();
let audioCacheBytes = 0;
export function audioCacheGet(key: string): string | undefined {
  const v = audioCache.get(key);
  if (v !== undefined) {
    audioCache.delete(key);
    audioCache.set(key, v);
  }
  return v;
}
export function audioCacheSet(key: string, value: string): void {
  const prev = audioCache.get(key);
  if (prev !== undefined) {
    audioCacheBytes = Math.max(0, audioCacheBytes - prev.length);
    audioCache.delete(key);
  }
  if (value.length > AUDIO_CACHE_MAX_BYTES) return;
  audioCache.set(key, value);
  audioCacheBytes += value.length;
  while (audioCache.size > AUDIO_CACHE_MAX || audioCacheBytes > AUDIO_CACHE_MAX_BYTES) {
    const oldest = audioCache.keys().next().value;
    if (oldest === undefined) break;
    const removed = audioCache.get(oldest);
    if (removed !== undefined) audioCacheBytes = Math.max(0, audioCacheBytes - removed.length);
    audioCache.delete(oldest);
  }
}

export const ThinkingDots: React.FC = () => (
  <div className="chat-thinking-dots" aria-hidden="true">
    <span />
    <span />
    <span />
  </div>
);

/** 图片缩略图气泡：懒加载历史图片，失败展示可重试占位，支持键盘操作 */
const ImageThumb = React.memo(function ImageThumb({
  message,
  isUser,
  onOpen,
}: {
  message: ChatMessage;
  isUser?: boolean;
  onOpen?: (src: string) => void;
}) {
  const { t } = useTranslation();
  const [src, setSrc] = useState<string | null>(() => (
    message.imageDataUrl ?? (message.imagePath ? imageCacheGet(message.imagePath) ?? null : null)
  ));
  const [failed, setFailed] = useState(false);
  const [retrySeq, setRetrySeq] = useState(0);

  const radius = isUser ? '18px 18px 8px 18px' : '18px 18px 18px 8px';

  useEffect(() => {
    if (src) return;
    if (!message.imagePath) {
      setFailed(true);
      return;
    }
    const cached = imageCacheGet(message.imagePath);
    if (cached) {
      setSrc(cached);
      setFailed(false);
      return;
    }
    let cancelled = false;
    setFailed(false);
    void invoke<string | null>('get_image_data_url', { imagePath: message.imagePath })
      .then((url) => {
        if (cancelled) return;
        if (url) {
          imageCacheSet(message.imagePath!, url);
          setSrc(url);
        } else {
          setFailed(true);
        }
      })
      .catch(() => {
        if (!cancelled) setFailed(true);
      });
    return () => { cancelled = true; };
  }, [src, message.imagePath, retrySeq]);

  if (failed) {
    return (
      <button
        type="button"
        className="chat-image-fallback"
        style={{ borderRadius: radius }}
        onClick={() => { setFailed(false); setRetrySeq((n) => n + 1); }}
        title={t('chat.retry')}
      >
        <ImageOff size={20} strokeWidth={1.7} />
        <span>{t('chat.image_load_failed')}</span>
      </button>
    );
  }

  if (!src) {
    return (
      <div className="chat-image-placeholder" style={{ borderRadius: radius }}>
        <LoadingSpinner size={18} color="var(--wx-icon)" thickness={1.5} />
      </div>
    );
  }

  return (
    <button
      type="button"
      className="chat-image-thumb-btn"
      style={{ borderRadius: radius }}
      onClick={() => onOpen?.(src)}
      aria-label={message.content || t('chat.preview_image')}
    >
      <img
        src={src}
        alt={message.content || t('chat.preview_image')}
        className="chat-image-thumb"
        style={{ borderRadius: radius }}
        onError={() => { setSrc(null); setFailed(true); }}
      />
    </button>
  );
});

/** 语音消息气泡：全局互斥播放 + 声波进度动效 + 可选转写文本展开 */
const VoiceBubble = React.memo(function VoiceBubble({
  message,
  isUser,
  groupedWithPrev,
  groupedWithNext,
}: {
  message: ChatMessage;
  isUser: boolean;
  groupedWithPrev?: boolean;
  groupedWithNext?: boolean;
}) {
  const voice = message.voice;
  const [src, setSrc] = useState<string | null>(() => (
    voice?.audioDataUrl ?? (voice?.audioPath ? audioCacheGet(voice.audioPath) ?? null : null)
  ));
  const [playback, setPlayback] = useState(() => getVoicePlaybackState());
  const [showTranscript, setShowTranscript] = useState(false);
  const { t } = useTranslation();

  useEffect(() => subscribeVoicePlayback(setPlayback), []);

  useEffect(() => {
    if (src) return;
    if (!voice?.audioPath) return;
    const cached = audioCacheGet(voice.audioPath);
    if (cached) {
      setSrc(cached);
      return;
    }
    let cancelled = false;
    void invoke<string | null>('get_audio_data_url', { audioPath: voice.audioPath })
      .then((url) => {
        if (!cancelled && url) {
          audioCacheSet(voice.audioPath!, url);
          setSrc(url);
        }
      })
      .catch(() => {});
    return () => { cancelled = true; };
  }, [src, voice?.audioPath]);

  useEffect(() => () => { stopVoicePlayback(message.id); }, [message.id]);

  const isPlaying = playback.activeId === message.id && playback.playing;
  const progress = playback.activeId === message.id ? playback.progress : 0;
  const duration = voice?.duration ?? 0;
  const bubbleWidth = Math.max(84, Math.min(220, 84 + duration * 6));
  const transcript = (message.content || '').trim();

  const handleTogglePlay = useCallback(() => {
    if (!src) return;
    toggleVoicePlayback(message.id, src);
  }, [message.id, src]);

  return (
    <div className={`chat-voice-wrap${isUser ? ' is-user' : ''}`}>
      <div className="chat-voice-row">
        <button
          type="button"
          className={`chat-thread-bubble chat-voice-bubble${isUser ? ' is-user' : ''}${groupedWithPrev ? ' is-group-prev' : ''}${groupedWithNext ? ' is-group-next' : ''}${isPlaying ? ' is-playing' : ''}`}
          onClick={handleTogglePlay}
          disabled={!src}
          title={src ? t('chat.voice_play_hint') : t('chat.voice_loading')}
          aria-label={`${t('chat.voice_play_hint')} ${Math.round(duration)}s`}
          style={{ width: bubbleWidth }}
        >
          {progress > 0 && (
            <span className="chat-voice-progress" style={{ width: `${Math.round(progress * 100)}%` }} aria-hidden="true" />
          )}
          <span className="chat-voice-inner">
            {isUser && (
              <span className="chat-voice-duration is-user">{Math.round(duration)}″</span>
            )}
            {!src ? (
              <LoadingSpinner size={15} color="currentColor" thickness={1.5} />
            ) : isPlaying ? (
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" className="chat-voice-icon" aria-hidden="true">
                <rect x="6" y="5" width="4" height="14" rx="1.2" fill="currentColor" />
                <rect x="14" y="5" width="4" height="14" rx="1.2" fill="currentColor" />
              </svg>
            ) : (
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" className="chat-voice-icon" aria-hidden="true">
                <path d="M8 5v14l11-7z" fill="currentColor" />
              </svg>
            )}
            <span className={`chat-voice-bars${isPlaying ? ' is-playing' : ''}`} aria-hidden="true">
              <i /><i /><i /><i />
            </span>
            {!isUser && (
              <span className="chat-voice-duration">{Math.round(duration)}″</span>
            )}
          </span>
        </button>
        {transcript && (
          <button
            type="button"
            className="chat-voice-transcript-btn"
            onClick={() => setShowTranscript((v) => !v)}
            aria-expanded={showTranscript}
          >
            {t('chat.voice_transcript')}
          </button>
        )}
      </div>
      {showTranscript && transcript && (
        <div className="chat-voice-transcript">{transcript}</div>
      )}
    </div>
  );
});

export interface BubbleProps {
  message: ChatMessage;
  onOpenImage?: (src: string) => void;
  onAvatarClick?: () => void;
  onRetry?: (message: ChatMessage) => void;
  senderName?: string;
  characterId?: string;
  groupedWithPrev?: boolean;
  groupedWithNext?: boolean;
  showSenderName?: boolean;
  consumeEntranceAnimation?: (id: string) => boolean;
}

export const Bubble = React.memo(function Bubble({
  message,
  onOpenImage,
  onAvatarClick,
  onRetry,
  senderName,
  characterId,
  groupedWithPrev = false,
  groupedWithNext = false,
  showSenderName = false,
  consumeEntranceAnimation,
}: BubbleProps) {
  const { t } = useTranslation();
  const isUser = message.role === 'user';
  const entranceRef = useRef<HTMLDivElement>(null);
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => () => {
    if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
  }, []);

  useLayoutEffect(() => {
    if (!isUser && hasVisibleChatText(message.content, message.role)) {
      companionParagraphCommitted(message.id, entranceRef.current);
    }
    const shouldAnimate = consumeEntranceAnimation?.(message.id) ?? false;
    const element = entranceRef.current;
    if (!shouldAnimate || !element
      || typeof element.animate !== 'function'
      || window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    element.animate([
      { opacity: 0.35, transform: `translate(${isUser ? 6 : -6}px, 8px) scale(0.96)` },
      { opacity: 1, transform: 'translate(0, 0) scale(1)' },
    ], { duration: 180, easing: 'cubic-bezier(0.2, 0.8, 0.2, 1)' });
  }, [message.id, isUser, consumeEntranceAnimation]);

  const avatarSize = 32;
  const showAvatar = !groupedWithNext;
  const theme = !isUser && characterVisuals(characterId ?? message.character_id ?? '').bubbleTheme;
  const isStreaming = !!message.streaming;
  const isEmpty = isStreaming && !hasVisibleChatText(message.content, message.role);
  const hasImage = !!message.imageDataUrl || !!message.imagePath;
  const hasLinkCard = !!message.linkCard;
  const hasFile = !!message.fileMeta;
  const hasVoice = !!message.voice;
  const [fileExpanded, setFileExpanded] = useState(false);

  const copyLabel = t('chat.copy_code');
  const renderedHtml = useMemo(() => {
    if (isUser || isEmpty || hasImage || hasLinkCard || hasFile || hasVoice || message.sticker) return '';
    return renderChatMarkdown(message.content, copyLabel);
  }, [isUser, isEmpty, hasImage, hasLinkCard, hasFile, hasVoice, message.sticker, message.content, copyLabel]);

  const handleOpenLink = useCallback(async (url: string) => {
    if (url.startsWith('vivian://notebook/')) {
      const parts = url.split('/');
      const charId = parts[3];
      const noteId = parts[4];
      if (charId && noteId) {
        try {
          const existing = await WebviewWindow.getByLabel('memory');
          if (existing) {
            await emit('memory:navigate', { page: 'notebook', notebookId: noteId, notebookCharacter: charId });
            await existing.setAlwaysOnTop(false);
            await existing.setFocus();
            return;
          }
          new WebviewWindow('memory', {
            url: `/?view=memory&nb_id=${encodeURIComponent(noteId)}&nb_char=${encodeURIComponent(charId)}`,
            title: i18n.t('memory.title'),
            width: window.screen.width,
            height: window.screen.height,
            fullscreen: true,
            maximizable: false,
            resizable: false,
            decorations: false,
            transparent: false,
            alwaysOnTop: false,
            shadow: true,
            visible: false,
            dragDropEnabled: true,
          });
        } catch (e) {
          console.error('打开笔记本失败:', e);
        }
      }
      return;
    }
    try {
      await openWebsite(url);
    } catch (error) {
      console.error('打开网页链接失败:', error);
    }
  }, []);

  const handleCopyMessage = useCallback(() => {
    const text = message.content?.trim();
    if (!text) return;
    void navigator.clipboard?.writeText(text).then(() => {
      setCopied(true);
      if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => { setCopied(false); copyTimerRef.current = null; }, 1600);
    }).catch(() => {});
  }, [message.content]);

  const handleMarkdownClick = useCallback((e: React.MouseEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement | null;
    if (!target) return;
    const copyBtn = target.closest<HTMLButtonElement>('button[data-copy-code]');
    if (copyBtn) {
      e.preventDefault();
      e.stopPropagation();
      const code = copyBtn.closest('.md-code-wrap')?.querySelector('pre code')?.textContent ?? '';
      if (code) {
        void navigator.clipboard?.writeText(code).then(() => {
          const prev = copyBtn.textContent;
          copyBtn.textContent = t('chat.copied');
          window.setTimeout(() => { copyBtn.textContent = prev; }, 1400);
        }).catch(() => {});
      }
      return;
    }
    const link = target.closest<HTMLAnchorElement>('a[data-external-url]');
    if (link) {
      e.preventDefault();
      const href = link.getAttribute('data-external-url');
      if (href) void handleOpenLink(href);
    }
  }, [handleOpenLink, t]);

  const canCopyText = !message.sticker && !hasImage && !hasVoice && !hasLinkCard && !isEmpty && !!message.content.trim();

  return (
    <div
      className={`chat-bubble-row${isUser ? ' is-user' : ''}${groupedWithNext ? ' is-grouped-next' : ''}`}
      style={theme ? { '--sender-bg': theme.background, '--sender-text': theme.textColor } as React.CSSProperties : undefined}
      title={message.timestamp > 0 ? new Date(message.timestamp).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false }) : undefined}
    >
      {!showAvatar ? (
        <div className="chat-avatar-spacer" aria-hidden="true" />
      ) : isUser ? (
        <span className="chat-user-avatar">{t('chat.role_user_badge')}</span>
      ) : onAvatarClick ? (
        <button
          type="button"
          className="chat-avatar-btn"
          onClick={onAvatarClick}
          title={senderName || characterId}
          aria-label={senderName || characterId || t('chat.title')}
        >
          <AiAvatar size={avatarSize} characterId={characterId ?? message.character_id} alt={senderName} />
        </button>
      ) : (
        <AiAvatar size={avatarSize} characterId={characterId ?? message.character_id} alt={senderName} />
      )}

      <div
        ref={entranceRef}
        className={`chat-bubble-col${isUser ? ' is-user' : ''}`}
      >
        {!isUser && showSenderName && senderName && !groupedWithPrev && (
          <span className="chat-sender-name">{senderName}</span>
        )}

        {message.sticker ? (
          <StickerImage sticker={message.sticker} />
        ) : hasImage ? (
          <ImageThumb message={message} isUser={isUser} onOpen={onOpenImage} />
        ) : hasVoice ? (
          <VoiceBubble message={message} isUser={isUser} groupedWithPrev={groupedWithPrev} groupedWithNext={groupedWithNext} />
        ) : message.linkCard?.pictures?.length ? (
          <ImageResults pictures={message.linkCard.pictures} open={handleOpenLink}
            original={i18n.t('config.image_original')} source={i18n.t('config.image_source')} />
        ) : hasLinkCard ? (
          <button
            type="button"
            className="chat-link-card"
            onClick={() => void handleOpenLink(message.linkCard!.url)}
          >
            <div className="chat-link-card-main">
              <div className="chat-link-card-icon" aria-hidden="true">
                <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="var(--wx-accent)" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                  <path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" />
                  <path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" />
                </svg>
              </div>
              <div className="chat-link-card-copy">
                <div className="chat-link-card-title">{message.linkCard!.title}</div>
                {message.linkCard!.description && (
                  <div className="chat-link-card-desc">{message.linkCard!.description}</div>
                )}
              </div>
            </div>
            <div className="chat-link-card-footer">
              <Globe size={12} strokeWidth={2} aria-hidden="true" />
              <span className="chat-link-card-source">
                {message.linkCard!.source || (() => {
                  try { return new URL(message.linkCard!.url).hostname; } catch { return message.linkCard!.url; }
                })()}
              </span>
              <LucideChevronRight size={12} strokeWidth={2} aria-hidden="true" />
            </div>
          </button>
        ) : hasFile ? (
          <div className={`chat-thread-bubble chat-file-bubble${isUser ? ' is-user' : ''}${groupedWithPrev ? ' is-group-prev' : ''}${groupedWithNext ? ' is-group-next' : ''}`}>
            <button
              type="button"
              className="chat-file-header"
              onClick={() => setFileExpanded((v) => !v)}
              aria-expanded={fileExpanded}
            >
              <div className={`chat-file-icon${isUser ? ' is-user' : ''}`} aria-hidden="true">
                <FileText size={19} strokeWidth={1.9} />
              </div>
              <div className="chat-file-meta">
                <div className="chat-file-name">
                  {message.fileMeta!.fileName || t('chat.unnamed_file')}
                </div>
                <div className="chat-file-sub">
                  {message.fileMeta!.fileType.toUpperCase() || 'FILE'}
                  {message.fileMeta!.fileSize !== undefined && <span> · {Math.ceil(message.fileMeta!.fileSize! / 1024)} KB</span>}
                  {message.fileMeta!.originalCharCount > 0 && (
                    <span> · {t('chat.file_chars', { count: message.fileMeta!.originalCharCount })}</span>
                  )}
                  {message.fileMeta!.truncated && <span> · {t('chat.file_truncated')}</span>}
                </div>
              </div>
              <svg
                width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"
                className={`chat-file-chevron${fileExpanded ? ' is-open' : ''}`}
                aria-hidden="true"
              >
                <polyline points="6 9 12 15 18 9" />
              </svg>
            </button>
            {message.fileMeta?.filePath && (
              <div className="chat-file-actions">
                <button
                  type="button"
                  className={`chat-file-open-btn${isUser ? ' is-user' : ''}`}
                  onClick={() => void openShell(message.fileMeta!.filePath!).catch((e) => {
                    void emit('toast:show', { message: String(e), type: 'error', duration: 4000, key: Date.now() });
                  })}
                >
                  {t('chat.open_shared_file', { defaultValue: '打开文件' })}
                </button>
              </div>
            )}
            {fileExpanded && (
              <div className={`chat-file-body${isUser ? ' is-user' : ''}`}>
                {message.content}
              </div>
            )}
          </div>
        ) : (
          <div className={`chat-bubble-frame${isUser ? ' is-user' : ''}`}>
            <div
              className={`chat-thread-bubble${isUser ? ' is-user' : ''}${message.error ? ' is-error' : ''}${groupedWithPrev ? ' is-group-prev' : ''}${groupedWithNext ? ' is-group-next' : ''}`}
            >
              {isUser ? (
                <span className="chat-bubble-text">{message.content}</span>
              ) : isEmpty ? (
                <ThinkingDots />
              ) : (
                <div
                  className="vivian-md"
                  onClick={handleMarkdownClick}
                  dangerouslySetInnerHTML={{ __html: renderedHtml }}
                />
              )}
              {isStreaming && !isEmpty && (
                <span className="vivian-cursor" aria-hidden="true" />
              )}
            </div>

            {canCopyText && (
              <div className="chat-bubble-tools">
                <button
                  type="button"
                  className="chat-bubble-tool-btn"
                  onClick={handleCopyMessage}
                  title={copied ? t('chat.copied') : t('chat.copy_message')}
                  aria-label={copied ? t('chat.copied') : t('chat.copy_message')}
                >
                  {copied ? <Check size={13} strokeWidth={2.2} /> : <Copy size={13} strokeWidth={2} />}
                </button>
                {message.error && onRetry && (
                  <button
                    type="button"
                    className="chat-bubble-tool-btn is-retry"
                    onClick={() => onRetry(message)}
                    title={t('chat.retry')}
                    aria-label={t('chat.retry')}
                  >
                    <RotateCcw size={13} strokeWidth={2} />
                  </button>
                )}
              </div>
            )}
          </div>
        )}

        {message.error && (
          <div className="chat-bubble-status is-error">
            <AlertCircle size={12} strokeWidth={2} aria-hidden="true" />
            <span>{t('chat.message_failed')}</span>
            {onRetry && (
              <button type="button" className="chat-bubble-retry-link" onClick={() => onRetry(message)}>
                {t('chat.retry')}
              </button>
            )}
          </div>
        )}

        {message.queued && (
          <div className="chat-bubble-status is-queued">
            <span>{t('chat.queued_busy')}</span>
          </div>
        )}
      </div>
    </div>
  );
});

/** 联动卡片（待办 / 定时提醒） */
export const LinkageCard: React.FC<{ card: CardMessage; t: (k: string) => string; characterId?: string }> = React.memo(({ card, t, characterId }) => {
  const onClick = useCallback(async () => {
    const page = card.cardType;
    try {
      const existing = await WebviewWindow.getByLabel('memory');
      if (existing) {
        try {
          if (await existing.isVisible()) {
            await emit('memory:navigate', { page });
            await existing.setAlwaysOnTop(false);
            await existing.setFocus();
            return;
          }
        } catch { /* 陈旧引用，继续创建新窗口 */ }
      }
      new WebviewWindow('memory', {
        url: `/?view=memory&nav=${page}`,
        title: i18n.t('memory.title'),
        width: window.screen.width, height: window.screen.height,
        fullscreen: true, maximizable: false, resizable: false, decorations: false, transparent: false, shadow: true,
        alwaysOnTop: false,
        visible: false,
        dragDropEnabled: true,
      });
    } catch (e) { console.error('打开管理窗口失败:', e); }
  }, [card]);

  const isTodo = card.cardType === 'todo';
  return (
    <div className="chat-bubble-row">
      <AiAvatar size={32} characterId={characterId} />
      <div className="chat-linkage-wrap">
        <button
          type="button"
          className={`chat-linkage-card${isTodo ? ' is-todo' : ' is-scheduler'}`}
          onClick={() => void onClick()}
        >
          <div className="chat-linkage-head">
            <span className="chat-linkage-icon" aria-hidden="true">
              {isTodo ? <ListTodo size={16} strokeWidth={2} /> : <AlarmClock size={16} strokeWidth={2} />}
            </span>
            <span className="chat-linkage-title">{card.title}</span>
          </div>
          {card.subtitle && (
            <div className="chat-linkage-sub">{card.subtitle}</div>
          )}
          <div className="chat-linkage-foot">
            <LucideChevronRight size={12} strokeWidth={2.2} aria-hidden="true" />
            <span>{isTodo ? t('chat.card_todo_view') : t('chat.card_scheduler_view')}</span>
          </div>
        </button>
      </div>
    </div>
  );
});
