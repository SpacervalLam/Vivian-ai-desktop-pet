import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';
import { clearAvatarUrlCache, getCachedAvatarUrl, resolveAvatarUrl } from '../../characterContext';
import { useAppStore } from '../../stores/useAppStore';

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

/** 用户头像操作（上传 / 清除） */
export const useUserAvatarActions = () => {
  const { t } = useTranslation();
  const setUserAvatarUrl = useAppStore((s) => s.setUserAvatarUrl);

  const uploadAvatar = useCallback(async () => {
    try {
      const selected = await openDialog({
        multiple: false,
        filters: [{ name: t('chat.avatar_image_filter'), extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp'] }],
      });
      if (!selected || Array.isArray(selected)) return;
      const dataUrl = await invoke<string | null>('save_user_avatar', { sourcePath: selected });
      setUserAvatarUrl(dataUrl ?? null);
    } catch (e) {
      console.warn('[UserAvatar] 上传头像失败:', e);
    }
  }, [t, setUserAvatarUrl]);

  const clearAvatar = useCallback(async () => {
    try {
      await invoke('clear_user_avatar');
      setUserAvatarUrl(null);
    } catch (e) {
      console.warn('[UserAvatar] 清除头像失败:', e);
    }
  }, [setUserAvatarUrl]);

  return { uploadAvatar, clearAvatar };
};

/** 用户头像（右键可上传/清除，Portal 挂载于 .chat-device-screen 内部以继承液态玻璃主题与边界） */
export const UserAvatar: React.FC<{ size: number }> = React.memo(({ size }) => {
  const { t } = useTranslation();
  const userAvatarUrl = useAppStore((s) => s.userAvatarUrl);
  const { uploadAvatar, clearAvatar } = useUserAvatarActions();
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const hostRef = useRef<HTMLElement | null>(null);

  useLayoutEffect(() => {
    if (!menu || !menuRef.current) return;
    const element = menuRef.current;
    const portalHost = hostRef.current;
    const { width, height } = element.getBoundingClientRect();
    if (portalHost) {
      const bounds = portalHost.getBoundingClientRect();
      const localX = menu.x - bounds.left;
      const localY = menu.y - bounds.top;
      element.style.left = `${Math.max(10, Math.min(localX, bounds.width - width - 10))}px`;
      element.style.top = `${Math.max(10, Math.min(localY, bounds.height - height - 10))}px`;
    } else {
      element.style.left = `${Math.max(8, Math.min(menu.x, window.innerWidth - width - 8))}px`;
      element.style.top = `${Math.max(8, Math.min(menu.y, window.innerHeight - height - 8))}px`;
    }
  }, [menu, userAvatarUrl]);

  const handleContextMenu = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    hostRef.current = (e.currentTarget as HTMLElement).closest<HTMLElement>('.chat-device-screen');
    setMenu({ x: e.clientX, y: e.clientY });
  }, []);

  const closeMenu = useCallback(() => setMenu(null), []);

  const handleUpload = useCallback(async () => {
    closeMenu();
    await uploadAvatar();
  }, [closeMenu, uploadAvatar]);

  const handleClear = useCallback(async () => {
    closeMenu();
    await clearAvatar();
  }, [closeMenu, clearAvatar]);

  useEffect(() => {
    if (!menu) return;
    const onDown = (ev: MouseEvent) => { if (ev.button !== 2) setMenu(null); };
    const onKey = (ev: KeyboardEvent) => { if (ev.key === 'Escape') setMenu(null); };
    const onScroll = () => setMenu(null);
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onKey);
    window.addEventListener('scroll', onScroll, true);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey);
      window.removeEventListener('scroll', onScroll, true);
    };
  }, [menu]);

  const portalTarget = hostRef.current ?? document.body;

  return (
    <>
      {userAvatarUrl ? (
        <img
          src={userAvatarUrl}
          alt={t('chat.user_avatar')}
          className="chat-avatar-img chat-avatar-user"
          style={{ width: size, height: size }}
          onContextMenu={handleContextMenu}
          draggable={false}
        />
      ) : (
        <div
          className="chat-avatar-fallback"
          style={{ width: size, height: size, fontSize: size * 0.44 }}
          onContextMenu={handleContextMenu}
        >
          {t('chat.user_avatar')}
        </div>
      )}
      {menu && createPortal(
        <div
          ref={menuRef}
          role="menu"
          className="chat-app-menu chat-context-menu"
          style={{
            position: hostRef.current ? 'absolute' : 'fixed',
            left: menu.x,
            top: menu.y,
            zIndex: 9999,
            minWidth: 140,
          }}
          onContextMenu={(e) => { e.preventDefault(); e.stopPropagation(); }}
          onMouseDown={(e) => e.stopPropagation()}
        >
          <button type="button" role="menuitem" className="chat-context-menu-item" onClick={() => void handleUpload()}>
            {t('chat.avatar_upload')}
          </button>
          {userAvatarUrl && (
            <button type="button" role="menuitem" className="chat-context-menu-item is-danger" onClick={() => void handleClear()}>
              {t('chat.avatar_clear')}
            </button>
          )}
        </div>,
        portalTarget,
      )}
    </>
  );
});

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
