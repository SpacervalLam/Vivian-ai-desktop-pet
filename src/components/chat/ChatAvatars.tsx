import React, { useEffect, useState } from 'react';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { clearAvatarUrlCache, getCachedAvatarUrl, resolveAvatarUrl } from '../../characterContext';

// ── 全局单一头像变更订阅，避免每个消息气泡各自注册 Tauri IPC 监听器 ──
type AvatarRefreshListener = (characterId?: string) => void;
const avatarListeners = new Set<AvatarRefreshListener>();
let avatarBusRefCount = 0;
let avatarBusUnlisten: UnlistenFn | undefined;
let avatarBusDisposed = false;

function handlePackagesChanged() {
  avatarListeners.forEach((fn) => fn(undefined));
}

function subscribeAvatarBus(listener: AvatarRefreshListener): () => void {
  avatarListeners.add(listener);
  avatarBusRefCount += 1;
  if (avatarBusRefCount === 1) {
    avatarBusDisposed = false;
    window.addEventListener('character-packages:changed', handlePackagesChanged);
    void listen<{ contact_id?: string }>('sns:changed', (event) => {
      const cid = event.payload?.contact_id;
      if (!cid) return;
      clearAvatarUrlCache(cid);
      avatarListeners.forEach((fn) => fn(cid));
    }).then((fn) => {
      if (avatarBusDisposed) fn();
      else avatarBusUnlisten = fn;
    }).catch(() => {});
  }
  return () => {
    avatarListeners.delete(listener);
    avatarBusRefCount -= 1;
    if (avatarBusRefCount <= 0) {
      avatarBusRefCount = 0;
      avatarBusDisposed = true;
      window.removeEventListener('character-packages:changed', handlePackagesChanged);
      avatarBusUnlisten?.();
      avatarBusUnlisten = undefined;
    }
  };
}

/**
 * 统一的 AI / 联系人头像组件：
 * - 首帧同步读取 `getCachedAvatarUrl`，消除虚拟滚动时的 favicon 闪烁
 * - 复用模块级单一事件订阅，避免每个气泡单独注册 IPC 监听器
 */
export const AiAvatar: React.FC<{ size: number; characterId?: string; alt?: string }> = React.memo(({ size, characterId, alt }) => {
  const [src, setSrc] = useState<string>(() => (characterId ? getCachedAvatarUrl(characterId) : null) ?? '/favicon.ico');

  useEffect(() => {
    let cancelled = false;
    if (!characterId) {
      setSrc('/favicon.ico');
      return;
    }
    const syncCached = getCachedAvatarUrl(characterId);
    if (syncCached) setSrc(syncCached);

    const refresh = () => {
      void resolveAvatarUrl(characterId).then((url) => {
        if (!cancelled) setSrc(url);
      });
    };
    refresh();

    const unsubscribe = subscribeAvatarBus((changedId) => {
      if (!changedId || changedId === characterId) refresh();
    });
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, [characterId]);

  return (
    <img
      src={src}
      alt={alt ?? characterId ?? ''}
      draggable={false}
      className="chat-avatar-img"
      style={{ width: size, height: size }}
    />
  );
});

/** 联系人列表头像（直接复用 AiAvatar 的统一缓存与订阅） */
export const ContactAvatar: React.FC<{ characterId: string; name: string; size?: number }> = React.memo(({
  characterId,
  name,
  size = 46,
}) => <AiAvatar size={size} characterId={characterId} alt={name} />);
