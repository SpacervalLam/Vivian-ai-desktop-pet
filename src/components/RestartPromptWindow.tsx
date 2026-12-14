/**
 * 恢复初始状态完成后的独立置顶提示窗口。
 *
 * 视觉沿用 setup 安装程序（src-tauri/installer/ui/index.html）的纸张底色、
 * 衬线标题与胶囊主按钮。窗口由后端在 factory_reset 结束时创建，并在用户做出
 * 「立即重启 / 退出应用」选择前拦截所有关闭请求（Rust + 前端双层）。
 */

import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useTranslation } from 'react-i18next';

const SETUP_SANS = '"Segoe UI Variable Text", "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif';
const SETUP_SERIF = '"Noto Serif SC", "Songti SC", "STSong", Georgia, serif';

export default function RestartPromptWindow() {
  const { t } = useTranslation();
  const [restarting, setRestarting] = useState(false);

  // 后端以 visible(false) 创建窗口，等 React 首帧渲染完成再显形并聚焦，
  // 避免透明窗口先闪出一块空白。
  useEffect(() => {
    const win = getCurrentWindow();
    let cancelled = false;
    void (async () => {
      await win.show().catch(() => {});
      if (!cancelled) await win.setFocus().catch(() => {});
    })();
    return () => { cancelled = true; };
  }, []);

  const handleRestart = useCallback(() => {
    setRestarting(true);
    void invoke('restart_app').catch(() => setRestarting(false));
  }, []);

  const handleExit = useCallback(() => {
    void invoke('exit_app').catch(() => setRestarting(false));
  }, []);

  return (
    <div
      style={{
        width: '100vw',
        height: '100vh',
        padding: 10,
        display: 'flex',
        background: 'transparent',
      }}
    >
      <style>{'@keyframes vivian-restart-prompt-in{from{opacity:0;transform:translateY(6px)}to{opacity:1;transform:none}}'}</style>
      <div
        data-tauri-drag-region
        role="dialog"
        aria-modal="true"
        aria-labelledby="restart-prompt-title"
        style={{
          flex: 1,
          display: 'flex',
          flexDirection: 'column',
          alignItems: 'center',
          justifyContent: 'center',
          padding: '26px 30px 24px',
          textAlign: 'center',
          background: '#faf7f2',
          border: '1px solid #e7dfd4',
          borderRadius: 14,
          fontFamily: SETUP_SANS,
          color: '#2f2a25',
          userSelect: 'none',
          WebkitUserSelect: 'none',
          animation: 'vivian-restart-prompt-in 0.18s ease',
        }}
      >
        <div
          style={{
            width: 48,
            height: 48,
            borderRadius: 999,
            border: '1.5px solid #52677a',
            color: '#52677a',
            display: 'grid',
            placeItems: 'center',
            marginBottom: 14,
          }}
        >
          <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <path d="M20 11a8 8 0 1 0-2.6 5.9" />
            <polyline points="20 4 20 11 13 11" />
          </svg>
        </div>
        <div
          id="restart-prompt-title"
          style={{
            fontFamily: SETUP_SERIF,
            fontSize: 19,
            fontWeight: 700,
            letterSpacing: '0.3px',
            marginBottom: 6,
          }}
        >
          {t('memory.restart_prompt_title')}
        </div>
        <div style={{ fontSize: 12.5, lineHeight: 1.6, color: '#756c62', maxWidth: 340, marginBottom: 24 }}>
          {t('memory.restart_prompt_message')}
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
          <button
            type="button"
            onClick={handleExit}
            disabled={restarting}
            style={{
              border: 'none',
              background: 'none',
              color: '#756c62',
              fontSize: 12.5,
              fontFamily: 'inherit',
              cursor: restarting ? 'not-allowed' : 'pointer',
              padding: '6px 10px',
              borderRadius: 6,
              opacity: restarting ? 0.5 : 1,
            }}
          >
            {t('memory.restart_prompt_exit')}
          </button>
          <button
            type="button"
            onClick={handleRestart}
            disabled={restarting}
            style={{
              height: 34,
              padding: '0 24px',
              border: 'none',
              borderRadius: 999,
              background: '#2f2a25',
              color: '#fffdf9',
              fontSize: 13,
              fontWeight: 600,
              fontFamily: 'inherit',
              letterSpacing: '0.4px',
              cursor: restarting ? 'not-allowed' : 'pointer',
              opacity: restarting ? 0.55 : 1,
            }}
          >
            {restarting ? t('memory.restart_prompt_restarting') : t('memory.restart_prompt_now')}
          </button>
        </div>
      </div>
    </div>
  );
}
