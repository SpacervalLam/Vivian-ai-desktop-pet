export const MIND_PORTAL_ROOT_ID = 'mind-portal-root';

/**
 * Returns the themed portal container inside MemoryWindow (`.codex-theme`),
 * falling back to `document.body` when rendered outside MemoryWindow.
 */
export function getMindPortalRoot(): HTMLElement | null {
  if (typeof document === 'undefined') return null;
  return document.getElementById(MIND_PORTAL_ROOT_ID) ?? document.body;
}
