import React, { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { ExternalLink, Globe } from 'lucide-react';
import { openWebsite } from '../../../utils/openWebsite';
import { StreamFadeText } from './StreamFadeText';
import {
  computeHoverCardPosition,
  extractDisplayDomain,
  fetchLinkPreview,
  formatShortUrlPath,
  type HoverCardPosition,
  type LinkPreviewData,
} from './linkPreviewCache';

const OPEN_DELAY_MS = 180;
const CLOSE_DELAY_MS = 200;
const DEFAULT_CARD_WIDTH = 360;
const DEFAULT_CARD_HEIGHT = 280;

interface MarkdownLinkPreviewProps {
  href: string;
  label: string;
}

export const MarkdownLinkPreview: React.FC<MarkdownLinkPreviewProps> = ({ href, label }) => {
  const { t } = useTranslation();
  const cardId = useId();
  const anchorRef = useRef<HTMLAnchorElement>(null);
  const cardRef = useRef<HTMLDivElement>(null);
  const openButtonRef = useRef<HTMLButtonElement>(null);
  const openTimerRef = useRef<number | null>(null);
  const closeTimerRef = useRef<number | null>(null);
  const mountedRef = useRef(true);

  const [visible, setVisible] = useState(false);
  const [loading, setLoading] = useState(false);
  const [data, setData] = useState<LinkPreviewData | null>(null);
  const [pos, setPos] = useState<HoverCardPosition>({ left: 12, top: 12, maxHeight: DEFAULT_CARD_HEIGHT, placement: 'below' });

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (openTimerRef.current !== null) window.clearTimeout(openTimerRef.current);
      if (closeTimerRef.current !== null) window.clearTimeout(closeTimerRef.current);
    };
  }, []);

  const clearTimers = useCallback(() => {
    if (openTimerRef.current !== null) {
      window.clearTimeout(openTimerRef.current);
      openTimerRef.current = null;
    }
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  }, []);

  const updatePosition = useCallback(() => {
    const anchor = anchorRef.current;
    if (!anchor) return;
    const rect = anchor.getBoundingClientRect();
    const cardEl = cardRef.current;
    const width = cardEl ? cardEl.offsetWidth : Math.min(DEFAULT_CARD_WIDTH, window.innerWidth - 24);
    const height = cardEl ? cardEl.scrollHeight + 2 : DEFAULT_CARD_HEIGHT;
    setPos(computeHoverCardPosition(rect, { width, height }, { width: window.innerWidth, height: window.innerHeight }));
  }, []);

  const loadMetadata = useCallback(() => {
    setLoading(true);
    void fetchLinkPreview(href).then((result) => {
      if (!mountedRef.current) return;
      setData(result);
      setLoading(false);
    });
  }, [href]);

  const scheduleOpen = useCallback(() => {
    clearTimers();
    if (visible) return;
    openTimerRef.current = window.setTimeout(() => {
      openTimerRef.current = null;
      if (!mountedRef.current) return;
      updatePosition();
      setVisible(true);
      loadMetadata();
    }, OPEN_DELAY_MS);
  }, [clearTimers, loadMetadata, updatePosition, visible]);

  const keepOpen = useCallback(() => {
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  }, []);

  const scheduleClose = useCallback(() => {
    if (openTimerRef.current !== null) {
      window.clearTimeout(openTimerRef.current);
      openTimerRef.current = null;
    }
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
    }
    closeTimerRef.current = window.setTimeout(() => {
      closeTimerRef.current = null;
      if (mountedRef.current) setVisible(false);
    }, CLOSE_DELAY_MS);
  }, []);

  const closeImmediately = useCallback(() => {
    clearTimers();
    setVisible(false);
  }, [clearTimers]);

  const openTarget = useCallback((event?: React.MouseEvent) => {
    event?.preventDefault();
    event?.stopPropagation();
    closeImmediately();
    void openWebsite(href).catch(() => {
      window.open(href, '_blank', 'noopener,noreferrer');
    });
  }, [closeImmediately, href]);

  useLayoutEffect(() => {
    if (!visible) return;
    updatePosition();
    const cardEl = cardRef.current;
    if (!cardEl || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => updatePosition());
    observer.observe(cardEl);
    return () => observer.disconnect();
  }, [visible, loading, data, updatePosition]);

  useEffect(() => {
    if (!visible) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      if (cardRef.current?.contains(document.activeElement)) anchorRef.current?.focus({ preventScroll: true });
      closeImmediately();
    };
    const onScroll = (event: Event) => {
      if (cardRef.current && event.target instanceof Node && cardRef.current.contains(event.target)) {
        return;
      }
      closeImmediately();
    };
    const onResize = () => updatePosition();
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('scroll', onScroll, true);
    window.addEventListener('resize', onResize);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('resize', onResize);
    };
  }, [visible, closeImmediately, updatePosition]);

  const domain = data?.domain || extractDisplayDomain(href);
  const displayTitle = data?.title?.trim() || (label && label !== href ? label : domain);
  const displayDescription = data?.description?.trim() || null;
  const fallbackPath = formatShortUrlPath(data?.final_url || href);
  const openText = t('workbench.openLink', { defaultValue: '打开' });

  return (
    <>
      <a
        ref={anchorRef}
        className="codex-md-link codex-md-link-previewable"
        href={href}
        target="_blank"
        rel="noreferrer noopener"
        aria-controls={visible ? cardId : undefined}
        onMouseEnter={scheduleOpen}
        onMouseLeave={() => {
          if (!anchorRef.current?.matches(':focus-visible')) scheduleClose();
        }}
        onFocus={(event) => {
          if (!openButtonRef.current || event.relatedTarget !== openButtonRef.current) scheduleOpen();
        }}
        onBlur={(event) => {
          if (event.relatedTarget !== openButtonRef.current || !openButtonRef.current) scheduleClose();
        }}
        onKeyDown={(event) => {
          if (event.key === 'Tab' && !event.shiftKey && openButtonRef.current) {
            event.preventDefault();
            openButtonRef.current.focus();
          }
        }}
        onClick={(event) => {
          if (!event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey) openTarget(event);
        }}
      >
        <StreamFadeText text={label} />
      </a>
      {visible && typeof document !== 'undefined' && createPortal(
        <div
          ref={cardRef}
          id={cardId}
          className="codex-theme codex-link-preview-card"
          role="dialog"
          aria-label={displayTitle || domain}
          data-browser-overlay="true"
          data-placement={pos.placement}
          style={{ left: pos.left, top: pos.top, maxHeight: pos.maxHeight }}
          onMouseEnter={keepOpen}
          onMouseLeave={() => {
            if (!cardRef.current?.contains(document.activeElement) && !anchorRef.current?.matches(':focus-visible')) scheduleClose();
          }}
        >
          <div className="codex-link-preview-header">
            <div className="codex-link-preview-site">
              {data?.favicon_data_url ? (
                <img className="codex-link-preview-favicon" src={data.favicon_data_url} alt="" />
              ) : (
                <span className="codex-link-preview-favicon-fallback" aria-hidden="true">
                  <Globe size={13} strokeWidth={2} />
                </span>
              )}
              <span className="codex-link-preview-domain">{domain}</span>
            </div>
            <button
              ref={openButtonRef}
              type="button"
              tabIndex={-1}
              className="codex-link-preview-open"
              onClick={openTarget}
              onFocus={keepOpen}
              onBlur={(event) => {
                if (event.relatedTarget !== anchorRef.current) scheduleClose();
              }}
              onKeyDown={(event) => {
                if (event.key !== 'Tab') return;
                anchorRef.current?.focus({ preventScroll: true });
                if (event.shiftKey) event.preventDefault();
                else closeImmediately();
              }}
            >
              <span>{openText}</span>
              <ExternalLink size={13} strokeWidth={2} />
            </button>
          </div>

          <div>
            {loading ? (
              <div className="codex-link-preview-skeleton" aria-busy="true">
                <div className="codex-link-preview-skeleton-media" />
                <div className="codex-link-preview-body">
                  <div className="codex-link-preview-skeleton-line is-title" />
                  <div className="codex-link-preview-skeleton-line" />
                  <div className="codex-link-preview-skeleton-line is-short" />
                </div>
              </div>
            ) : (
              <>
                {data?.image_data_url && (
                  <div className="codex-link-preview-media">
                    <img
                      className="codex-link-preview-image"
                      src={data.image_data_url}
                      alt=""
                    />
                  </div>
                )}
                <div className="codex-link-preview-body">
                  <div className="codex-link-preview-title">{displayTitle}</div>
                  {displayDescription ? (
                    <p className="codex-link-preview-desc">{displayDescription}</p>
                  ) : (
                    <p className="codex-link-preview-url">{fallbackPath}</p>
                  )}
                </div>
              </>
            )}
          </div>
        </div>,
        document.body,
      )}
    </>
  );
};
