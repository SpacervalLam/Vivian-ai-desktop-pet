import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebview } from '@tauri-apps/api/webview';

export function focusQuickInput(input: HTMLInputElement) {
  let cancelled = false;
  const focus = () => {
    if (!cancelled && input.isConnected) input.focus({ preventScroll: true });
  };
  // 宿主可能已在前台，但 WebView2 尚未接收键盘输入。
  // 只恢复子视图焦点，避免再次激活宿主引发失焦关闭。
  const restore = async () => {
    focus();
    if (document.hasFocus()) return;
    const active = await invoke<boolean>('is_quick_input_foreground');
    if (!active || cancelled || !input.isConnected || document.hasFocus()) return;
    await getCurrentWebview().setFocus();
    focus();
  };
  window.addEventListener('focus', focus);
  focus();
  const frame = requestAnimationFrame(() => void restore().catch(console.warn));
  return () => {
    cancelled = true;
    cancelAnimationFrame(frame);
    window.removeEventListener('focus', focus);
  };
}
