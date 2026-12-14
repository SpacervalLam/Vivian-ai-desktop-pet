import { useCallback, useEffect, useState } from 'react';
import { emit, listen } from '@tauri-apps/api/event';

const STORAGE_KEY = 'phone-wallpaper';
const CHANGED_EVENT = 'config:phone-wallpaper-changed';

function storedWallpaper(): string {
  try {
    return localStorage.getItem(STORAGE_KEY) || '';
  } catch {
    return '';
  }
}

/**
 * 手机壁纸：本地持久化 + 跨窗口同步。
 *
 * 设置页（挑图）与手机主屏（显示）是两个窗口，各自维护一份状态：
 * 本窗口写入时广播变更，其它窗口通过事件（同进程）或 `storage`（同源页面）
 * 跟上，任一窗口都不会拿着过期的壁纸继续渲染。
 */
export function usePhoneWallpaper(): [string, (wallpaper: string) => void] {
  const [wallpaper, setWallpaper] = useState(storedWallpaper);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;
    void listen<{ wallpaper?: string }>(CHANGED_EVENT, event => {
      if (active) setWallpaper(typeof event.payload?.wallpaper === 'string' ? event.payload.wallpaper : '');
    }).then(off => {
      if (active) unlisten = off;
      else off();
    });
    const onStorage = (event: StorageEvent) => {
      if (event.key === STORAGE_KEY) setWallpaper(event.newValue || '');
    };
    window.addEventListener('storage', onStorage);
    return () => {
      active = false;
      unlisten?.();
      window.removeEventListener('storage', onStorage);
    };
  }, []);

  const update = useCallback((next: string) => {
    setWallpaper(next);
    try {
      if (next) localStorage.setItem(STORAGE_KEY, next);
      else localStorage.removeItem(STORAGE_KEY);
    } catch {
      // localStorage 不可用时只保留本窗口状态。
    }
    void emit(CHANGED_EVENT, { wallpaper: next });
  }, []);

  return [wallpaper, update];
}
