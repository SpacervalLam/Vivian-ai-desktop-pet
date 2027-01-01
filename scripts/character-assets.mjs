/**
 * Resolve runtime artwork URLs (`/chibi/...`, `/icons/charaters/...`) to disk.
 *
 * Every character now ships its own art inside `character-packs/<id>/assets`, and the
 * application bundle no longer carries per-character copies. Tools that measure or
 * rewrite artwork therefore look in the owning package first and only fall back to
 * `public/` for characters without a package.
 */
import { existsSync, readdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const projectRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const packsRoot = join(projectRoot, 'character-packs');

// Keep package lookups inside character-packs and match the loader's ID grammar.
function validId(id) {
  return typeof id === 'string' && /^[a-z0-9-]{1,48}$/.test(id)
    && !['user', 'system', 'all', 'i', 'me'].includes(id);
}

export function packaged(id) {
  return validId(id) && existsSync(join(packsRoot, id, 'character.json'));
}

function assetParts(url) {
  const parts = String(url).replaceAll('\\', '/').split('/').filter(Boolean);
  if (parts.some(part => part === '.' || part === '..' || /[:\0]/.test(part))) {
    throw new RangeError('Expected a relative artwork path');
  }
  return parts;
}

export function packageIds() {
  if (!existsSync(packsRoot)) return [];
  return readdirSync(packsRoot, { withFileTypes: true })
    .filter(entry => entry.isDirectory() && packaged(entry.name))
    .map(entry => entry.name)
    .sort();
}

/** Character that owns a runtime URL, or null for shared application artwork. */
export function characterOf(url) {
  const parts = assetParts(url);
  if (parts[0] === 'chibi' && (parts[1] === 'motion' || parts[1] === 'walk')) {
    return validId(parts[2]) ? parts[2] : null;
  }
  if (parts[0] === 'icons' && parts[1] === 'charaters') {
    const id = parts[2]?.replace(/\.webp$/i, '');
    return validId(id) ? id : null;
  }
  const name = parts.at(-1) ?? '';
  return packageIds().sort((a, b) => b.length - a.length).find(id => name.startsWith(`${id}-`) || name.startsWith(`${id}_`) || name === `${id}.webp`) ?? null;
}

/** Absolute path for a runtime URL, preferring the owning character package. */
export function characterAsset(url) {
  const relative = assetParts(url).join('/');
  const id = characterOf(relative);
  if (id && packaged(id)) {
    const packed = join(packsRoot, id, 'assets', relative);
    if (existsSync(packed)) return packed;
  }
  return join(projectRoot, 'public', relative);
}
