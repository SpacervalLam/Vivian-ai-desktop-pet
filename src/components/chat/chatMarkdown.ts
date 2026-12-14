import DOMPurify from 'dompurify';
import { stripActions } from '../../utils/ActionText';

export const escapeHtml = (s: string): string =>
  s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;');

/**
 * 聊天消息 Markdown 渲染器：
 * - 支持代码块（含语言标签与复制按钮 data 属性）、行内代码、粗体、斜体、可点击安全 URL
 * - 超长文本（> 3000 字）仍保留代码块，只跳过行内正则以保持主线程流畅
 * - 最终经 DOMPurify 白名单过滤，确保无 XSS
 */
export function renderChatMarkdown(text: string, copyLabel = 'Copy'): string {
  const filteredText = stripActions(text);
  const codeBlocks = new Map<string, string>();
  let working = filteredText.replace(/```([a-zA-Z0-9_+-]*)\n?([\s\S]*?)```/g, (_m, lang: string, code: string) => {
    const key = `\u0000CB${codeBlocks.size}\u0000`;
    const cleanCode = code.replace(/^\n/, '').replace(/\n$/, '');
    const safeLang = escapeHtml((lang || '').trim());
    const header = `<div class="md-code-header"><span class="md-code-lang">${safeLang || 'code'}</span><button type="button" class="md-code-copy" data-copy-code="1">${escapeHtml(copyLabel)}</button></div>`;
    codeBlocks.set(key, `<div class="md-code-wrap">${header}<pre class="md-code-block"><code>${escapeHtml(cleanCode)}</code></pre></div>`);
    return key;
  });

  const MAX_INLINE_MARKDOWN_LEN = 3000;
  if (working.length > MAX_INLINE_MARKDOWN_LEN) {
    working = escapeHtml(working).replace(/\n/g, '<br/>');
  } else {
    const inlineCodes = new Map<string, string>();
    working = working.replace(/`([^`\n]+)`/g, (_m, c: string) => {
      const key = `\u0000IC${inlineCodes.size}\u0000`;
      inlineCodes.set(key, `<code class="md-code-inline">${escapeHtml(c)}</code>`);
      return key;
    });

    working = escapeHtml(working);
    // 可点击链接：支持 Markdown [text](https://...) 与裸 https://...
    working = working.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, (_m, label: string, url: string) => (
      `<a class="md-link" href="${url}" data-external-url="${url}" rel="noopener noreferrer">${label}</a>`
    ));
    working = working.replace(/(^|[\s(>])(https?:\/\/[^\s<)"']+)/g, (_m, prefix: string, url: string) => (
      `${prefix}<a class="md-link" href="${url}" data-external-url="${url}" rel="noopener noreferrer">${url}</a>`
    ));
    // 粗体与斜体（避免误伤 URL 中的下划线）
    working = working.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
    working = working.replace(/(^|[^*\w])\*([^*\n]+)\*(?!\w)/g, '$1<em>$2</em>');
    working = working.replace(/\n/g, '<br/>');

    inlineCodes.forEach((html, key) => { working = working.split(key).join(html); });
  }

  codeBlocks.forEach((html, key) => { working = working.split(key).join(html); });

  return DOMPurify.sanitize(working, {
    ALLOWED_TAGS: ['div', 'span', 'button', 'pre', 'code', 'br', 'strong', 'em', 'a'],
    ALLOWED_ATTR: ['class', 'type', 'href', 'rel', 'data-copy-code', 'data-external-url'],
  });
}

/** 将搜索文本切分为普通/高亮片段，供搜索结果展示 */
export function splitHighlightSegments(text: string, query: string): Array<{ text: string; match: boolean }> {
  const q = query.trim();
  if (!q) return [{ text, match: false }];
  const escaped = q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const regex = new RegExp(`(${escaped})`, 'ig');
  const parts = text.split(regex);
  return parts
    .filter((part) => part.length > 0)
    .map((part) => ({ text: part, match: part.toLowerCase() === q.toLowerCase() }));
}
