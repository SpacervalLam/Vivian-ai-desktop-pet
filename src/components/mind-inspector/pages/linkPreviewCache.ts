import { invoke } from '@tauri-apps/api/core';

export interface LinkPreviewData {
  url: string;
  final_url: string;
  domain: string;
  site_name?: string | null;
  title?: string | null;
  description?: string | null;
  image_data_url?: string | null;
  favicon_data_url?: string | null;
}

export interface AnchorRect {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

export interface HoverCardPosition {
  left: number;
  top: number;
  maxHeight: number;
  placement: 'below' | 'above';
}

const MAX_ENTRIES = 64;
const SUCCESS_TTL = 30 * 60_000;
const FAILURE_TTL = 60_000;

const cache = new Map<string, { request: Promise<LinkPreviewData | null>; expires: number }>();

function isPrivateOrLocalHost(hostname: string): boolean {
  const h = hostname.replace(/^\[|\]$|\.$/g, '').toLowerCase();
  if (!h || h === 'localhost' || h.endsWith('.localhost') || h.endsWith('.local') || h.endsWith('.internal')) {
    return true;
  }
  if (h.includes(':') && (h === '::1' || /^(fe[89ab]|f[cd])/.test(h))) {
    return true;
  }
  const ipv4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(h);
  if (ipv4) {
    const [a, b] = [Number(ipv4[1]), Number(ipv4[2])];
    if (a === 0 || a === 10 || a === 127 || a >= 224) return true;
    if (a === 169 && b === 254) return true;
    if (a === 172 && b >= 16 && b <= 31) return true;
    if (a === 192 && b === 168) return true;
    if (a === 100 && b >= 64 && b <= 127) return true;
  }
  return !h.includes('.') && !h.includes(':');
}

/** Validate and normalize public HTTP(S) URLs eligible for remote hover preview cards. */
export function normalizePreviewableUrl(raw: string): string | null {
  try {
    const parsed = new URL(raw.trim());
    if (!['http:', 'https:'].includes(parsed.protocol)) return null;
    if (!parsed.hostname || parsed.username || parsed.password) return null;
    if (isPrivateOrLocalHost(parsed.hostname)) return null;
    return parsed.toString();
  } catch {
    return null;
  }
}

export function extractDisplayDomain(url: string): string {
  try {
    const host = new URL(url).hostname.toLowerCase();
    return host.replace(/^www\./, '');
  } catch {
    return url;
  }
}

export function formatShortUrlPath(url: string): string {
  try {
    const parsed = new URL(url);
    const path = `${parsed.pathname}${parsed.search}`.replace(/\/$/, '');
    return path || parsed.hostname.replace(/^www\./, '');
  } catch {
    return url;
  }
}

function sanitizeImageDataUrl(value: unknown): string | null {
  return typeof value === 'string' && value.startsWith('data:image/') ? value : null;
}

/** Share pending requests and fetched preview metadata across markdown links. */
export function fetchLinkPreview(rawUrl: string): Promise<LinkPreviewData | null> {
  const previewableUrl = normalizePreviewableUrl(rawUrl);
  if (!previewableUrl) return Promise.resolve(null);
  const url = previewableUrl.split('#', 1)[0];

  const cached = cache.get(url);
  if (cached && cached.expires > Date.now()) return cached.request;

  if (cache.size >= MAX_ENTRIES) {
    const oldestKey = cache.keys().next().value;
    if (oldestKey !== undefined) cache.delete(oldestKey);
  }

  const entry = { request: Promise.resolve<LinkPreviewData | null>(null), expires: Number.POSITIVE_INFINITY };
  entry.request = invoke<LinkPreviewData>('browser_link_preview', { url })
    .then((result) => {
      if (!result || typeof result !== 'object') return null;
      return {
        url: typeof result.url === 'string' ? result.url : url,
        final_url: typeof result.final_url === 'string' ? result.final_url : url,
        domain: typeof result.domain === 'string' && result.domain ? result.domain : extractDisplayDomain(url),
        site_name: typeof result.site_name === 'string' ? result.site_name : null,
        title: typeof result.title === 'string' ? result.title : null,
        description: typeof result.description === 'string' ? result.description : null,
        image_data_url: sanitizeImageDataUrl(result.image_data_url),
        favicon_data_url: sanitizeImageDataUrl(result.favicon_data_url),
      };
    })
    .catch(() => null)
    .then((value) => {
      const rich = Boolean(value && (value.title || value.description || value.image_data_url));
      entry.expires = Date.now() + (rich ? SUCCESS_TTL : FAILURE_TTL);
      return value;
    });

  cache.set(url, entry);
  return entry.request;
}

/** Position the hover preview card near the anchor link while keeping it inside the viewport. */
export function computeHoverCardPosition(
  anchor: AnchorRect,
  card: { width: number; height: number },
  viewport: { width: number; height: number },
  gap = 8,
  margin = 12,
): HoverCardPosition {
  const maxLeft = Math.max(margin, viewport.width - card.width - margin);
  const left = Math.max(margin, Math.min(anchor.left, maxLeft));

  const spaceBelow = viewport.height - anchor.bottom - gap - margin;
  const spaceAbove = anchor.top - gap - margin;
  const fitsBelow = spaceBelow >= card.height;
  const fitsAbove = spaceAbove >= card.height;

  const below = fitsBelow || (!fitsAbove && spaceBelow >= spaceAbove);
  const maxHeight = Math.max(0, below ? spaceBelow : spaceAbove);
  return {
    left,
    top: below ? Math.max(margin, anchor.bottom + gap) : anchor.top - gap - Math.min(card.height, maxHeight),
    maxHeight,
    placement: below ? 'below' : 'above',
  };
}
