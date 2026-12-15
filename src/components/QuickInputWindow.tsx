import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import InputDialog from './InputDialog';

interface InputConfig { character_id: string; broadcast: boolean; auto_voice: boolean }

const BLUR_CLOSE_DELAY_MS = 120;
const FOCUS_SETTLE_MS = 300;

let inputFreezeTimer: number | null = null;
let inputBlurTimer: number | null = null;
let inputSessionSeq = 0;

function cancelInputFreeze(): void {
  if (inputFreezeTimer !== null && typeof window !== 'undefined' && typeof window.clearTimeout === 'function') {
    window.clearTimeout(inputFreezeTimer);
  }
  inputFreezeTimer = null;
}

function cancelInputBlur(): void {
  if (inputBlurTimer !== null && typeof window !== 'undefined' && typeof window.clearTimeout === 'function') {
    window.clearTimeout(inputBlurTimer);
  }
  inputBlurTimer = null;
}

export default function QuickInputWindow() {
  const [config, setConfig] = useState<InputConfig | null>(null);
  const close = useCallback(() => {
    inputSessionSeq += 1;
    cancelInputBlur();
    setConfig(null);
    void getCurrentWindow().hide().catch(console.warn);
    // Suspend the hidden WebView2 renderer shortly after hide to release idle RAM
    // (`open_quick_input` thaws before re-showing).
    cancelInputFreeze();
    if (typeof window !== 'undefined' && typeof window.setTimeout === 'function') {
      inputFreezeTimer = window.setTimeout(() => {
        inputFreezeTimer = null;
        void invoke('freeze_window_webview', { label: 'input' }).catch(() => {});
      }, 200);
    }
  }, []);
  useEffect(() => {
    let disposed = false;
    let canDismiss = false;
    // First open configures before show, reuse can focus before configure.
    // Require a stable foreground window before treating blur as dismissal.
    const checkFocus = (activating: boolean) => {
      const seq = ++inputSessionSeq;
      cancelInputBlur();
      if (activating) canDismiss = false;
      inputBlurTimer = window.setTimeout(async () => {
        inputBlurTimer = null;
        const active = await invoke<boolean>('is_quick_input_foreground').catch(() => null);
        if (disposed || seq !== inputSessionSeq || active === null) return;
        if (activating) canDismiss = active;
        else if (!active) close();
      }, activating ? FOCUS_SETTLE_MS : BLUR_CLOSE_DELAY_MS);
    };
    const cleanups: Array<() => void> = [];
    void (async () => {
      const configured = await listen<InputConfig>('quick_input:configure', event => {
        if (disposed) return;
        checkFocus(true);
        cancelInputFreeze();
        setConfig(event.payload);
      });
      if (disposed) { configured(); return; }
      cleanups.push(configured);
      const focused = await getCurrentWindow().onFocusChanged(({ payload }) => {
        if (disposed) return;
        if (payload || canDismiss) checkFocus(payload);
      });
      if (disposed) { focused(); return; }
      cleanups.push(focused);
      const applyTheme = (theme: unknown) => {
        document.documentElement.dataset.theme = theme === 'light' || theme === 'dark' ? theme : 'system';
      };
      const themed = await listen<{ theme: string }>('config:theme-changed', event => {
        if (!disposed) applyTheme(event.payload.theme);
      });
      if (disposed) { themed(); return; }
      cleanups.push(themed);
      const theme = await invoke<string | null>('get_config', { key: 'base.theme' }).catch(() => null);
      if (disposed) return;
      applyTheme(theme);
      await invoke('quick_input_ready');
    })().catch(console.warn);
    return () => { disposed = true; cancelInputBlur(); cleanups.forEach(cleanup => cleanup()); };
  }, [close]);
  if (!config) return null;
  return <InputDialog key="spoken" standalone visible
    characterId={config.character_id} broadcast autoStartVoice={config.auto_voice}
    onClose={close} />;
}
