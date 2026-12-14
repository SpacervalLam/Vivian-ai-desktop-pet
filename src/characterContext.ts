import { characterAssetSource } from './characterPackages';
/**
 * 当前窗口的角色身份上下文。
 *
 * 每个角色窗口（label = character_id）和子窗口（URL 携带 character_id 参数）
 * 在 main.tsx 启动时调用 setCharacterId 设置身份，之后全窗口生命周期不变。
 *
 * 非 React 组件（ChatController、BubbleController、TtsStreamQueue 等）
 * 直接调用 getCharacterId() 获取当前角色 ID，无需 React Context。
 */

import { invoke } from '@tauri-apps/api/core';

let currentCharacterId: string | null = null;

export function setCharacterId(id: string | null): void {
  currentCharacterId = id;
}

export function getCharacterId(): string | null {
  return currentCharacterId;
}

// 头像 URL 解析缓存：同一角色 URL 不变，只 rpc 一次，后续同步返回
const avatarUrlCache = new Map<string, Promise<string>>();
const avatarUrlResolved = new Map<string, string>();

/** 同步读取已解析的头像 URL（命中角色包或内存缓存时零延迟返回，避免虚拟滚动首帧闪 favicon） */
export function getCachedAvatarUrl(characterId: string): string | null {
  if (!characterId) return null;
  const portrait = characterAssetSource(`/icons/${characterId}.webp`);
  if (portrait) return portrait;
  return avatarUrlResolved.get(characterId) ?? null;
}

/**
 * 解析角色头像的可加载 URL。
 *
 * 头像美术资源随角色包分发（`character-packs/<id>/assets/icons/charaters/<id>.webp`），
 * 先查已加载角色包，命中即用 `convertFileSrc` 转成可加载 URL；角色包未加载时再问后端
 * `get_avatar_url` 取同源兜底路径（`/icons/charaters/<id>.webp`），失败回退 favicon。
 */
export function resolveAvatarUrl(characterId: string): Promise<string> {
  const portrait = characterAssetSource(`/icons/${characterId}.webp`);
  if (portrait) {
    avatarUrlResolved.set(characterId, portrait);
    return Promise.resolve(portrait);
  }
  const cached = avatarUrlCache.get(characterId);
  if (cached) return cached;
  const pending = invoke<string>('get_avatar_url', {
    characterId,
  })
    .then((url) => {
      avatarUrlResolved.set(characterId, url);
      return url;
    })
    .catch(() => '/favicon.ico');
  avatarUrlCache.set(characterId, pending);
  return pending;
}

export function clearAvatarUrlCache(id?: string): void {
  if (id) {
    avatarUrlCache.delete(id);
    avatarUrlResolved.delete(id);
  } else {
    avatarUrlCache.clear();
    avatarUrlResolved.clear();
  }
}
