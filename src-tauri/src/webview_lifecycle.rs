//! Shared visibility, suspend/resume and notification delivery for desktop windows.
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

// ============ WebView 冻结（隐藏窗口渲染进程挂起省内存） ============
//
// 隐藏窗口用 WebView2 TrySuspend 冻结渲染进程；chat 关闭即销毁。
// edge_menu 常驻屏外并保持渲染，避免边缘呼出时恢复合成造成闪烁。
// 边缘触发由原生线程承担，WebView 冻结不影响功能；仅隐藏期间发往前端的
// 事件投递会丢失，由前端在 visibilitychange（恢复+show 触发）时刷新消息兜底。
//
// 时序契约：suspend 在 hide() 之后调用（即发即忘），resume 在 show() 之前
// 调用（阻塞等待，~100-300ms，被 220ms 滑入动画与用户反应时间掩盖）。
// 代计数器防止快速 hide→show 时迟到的 TrySuspend 冻结已重新显示的窗口。

/// 每个窗口独立的代号和失败退避，避免一个窗口解冻取消另一个窗口的冻结。
#[derive(Default)]
struct WebviewFreezeState {
    generation: AtomicU32,
    desired_frozen: AtomicBool,
    retry_after: Mutex<Option<Instant>>,
}
static WEBVIEW_FREEZE_STATES: Lazy<
    Mutex<std::collections::HashMap<String, Arc<WebviewFreezeState>>>,
> = Lazy::new(|| Mutex::new(std::collections::HashMap::new()));

fn webview_freeze_state(label: &str) -> Arc<WebviewFreezeState> {
    WEBVIEW_FREEZE_STATES
        .lock()
        .entry(label.to_string())
        .or_default()
        .clone()
}

pub(crate) fn remove_freeze_state(label: &str) {
    WEBVIEW_FREEZE_STATES.lock().remove(label);
}

/// Hint WebView2 to aggressively trim V8/DOM memory on lightweight auxiliary or hidden windows.
pub(crate) fn set_webview_low_memory(win: &WebviewWindow, low: bool) {
    #[cfg(windows)]
    {
        let _ = win.with_webview(move |wv| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::{
                ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
            };
            use windows_core::Interface;

            let Ok(core) = wv.controller().CoreWebView2() else {
                return;
            };
            if let Ok(wv19) = core.cast::<ICoreWebView2_19>() {
                let level = if low {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                } else {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                };
                let _ = wv19.SetMemoryUsageTargetLevel(level);
            }
        });
    }
    #[cfg(not(windows))]
    let _ = (win, low);
}

pub(crate) fn freeze_webview(win: &WebviewWindow) {
    #[cfg(windows)]
    {
        let state = webview_freeze_state(win.label());
        state.desired_frozen.store(true, Ordering::SeqCst);
        let generation = state
            .generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        if state
            .retry_after
            .lock()
            .is_some_and(|deadline| Instant::now() < deadline)
        {
            return;
        }
        let label = win.label().to_string();
        let _ = win.with_webview(move |wv| unsafe {
            if state.generation.load(Ordering::SeqCst) != generation {
                return;
            }
            webview_freeze_op(&wv, true, state, generation, label);
        });
    }
    #[cfg(not(windows))]
    let _ = win;
}

pub(crate) fn thaw_webview(win: &WebviewWindow) {
    #[cfg(windows)]
    {
        let state = webview_freeze_state(win.label());
        state.desired_frozen.store(false, Ordering::SeqCst);
        let generation = state
            .generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        let label = win.label().to_string();
        let _ = win.with_webview(move |wv| unsafe {
            webview_freeze_op(&wv, false, state, generation, label);
        });
    }
    #[cfg(not(windows))]
    let _ = win;
}

fn suspend_failed(state: &WebviewFreezeState, label: &str, detail: impl std::fmt::Display) {
    let mut retry_after = state.retry_after.lock();
    if retry_after.is_none_or(|deadline| Instant::now() >= deadline) {
        tracing::debug!("[webview_freezer:{label}] suspend 未成功: {detail}；60 秒后再尝试");
    }
    *retry_after = Some(Instant::now() + Duration::from_secs(60));
}

#[cfg(windows)]
unsafe fn webview_freeze_op(
    wv: &tauri::webview::PlatformWebview,
    freeze: bool,
    state: Arc<WebviewFreezeState>,
    generation: u32,
    label: String,
) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use webview2_com::TrySuspendCompletedHandler;
    use windows_core::Interface;

    let controller = wv.controller();
    let Ok(core) = controller.CoreWebView2() else {
        return;
    };
    if let Ok(wv19) = core.cast::<ICoreWebView2_19>() {
        let level = if freeze {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        let _ = wv19.SetMemoryUsageTargetLevel(level);
    }
    let Ok(wv3) = core.cast::<ICoreWebView2_3>() else {
        if freeze {
            suspend_failed(&state, &label, "ICoreWebView2_3 不支持");
        }
        return;
    };
    if !freeze {
        if let Err(error) = wv3.Resume() {
            tracing::debug!("[webview_freezer:{label}] resume 失败: {error}");
        }
        if let Err(error) = controller.SetIsVisible(true) {
            tracing::warn!("[webview_freezer:{label}] 恢复 WebView 可见性失败: {error}");
        }
        return;
    }
    // hide() 隐藏的是原生窗口；TrySuspend 要求 WebView2 控制器自身也不可见。
    // https://learn.microsoft.com/en-us/dotnet/api/microsoft.web.webview2.core.corewebview2.trysuspendasync
    if let Err(error) = controller.SetIsVisible(false) {
        suspend_failed(&state, &label, error);
        return;
    }
    let callback_state = state.clone();
    let callback_label = label.clone();
    let callback_webview = wv3.clone();
    let result = wv3.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(
        move |error, success| {
            let current = callback_state.generation.load(Ordering::SeqCst) == generation;
            if error.is_err() || !success {
                if current {
                    suspend_failed(
                        &callback_state,
                        &callback_label,
                        format!("HRESULT={error:?}, success={success}"),
                    );
                }
            } else if !callback_state.desired_frozen.load(Ordering::SeqCst) {
                // 已请求显示时撤销迟到挂起；新的 hide 请求仍期望冻结时不要误解冻。
                let _ = callback_webview.Resume();
            } else if current {
                *callback_state.retry_after.lock() = None;
            }
            Ok(())
        },
    )));
    if let Err(error) = result {
        suspend_failed(&state, &label, error);
    }
}

#[cfg(test)]
mod freeze_state_tests {
    #[test]
    fn resume_invalidates_only_its_own_window() {
        use super::*;
        let a = webview_freeze_state("test_chat");
        let b = webview_freeze_state("test_banner");
        let request = a.generation.fetch_add(1, Ordering::SeqCst) + 1;
        b.generation.fetch_add(1, Ordering::SeqCst);
        assert_eq!(a.generation.load(Ordering::SeqCst), request);
        a.generation.fetch_add(1, Ordering::SeqCst);
        assert_ne!(a.generation.load(Ordering::SeqCst), request);
        suspend_failed(&a, "test_chat", "test failure");
        assert!(a
            .retry_after
            .lock()
            .is_some_and(|deadline| deadline > Instant::now()));
        assert!(b.retry_after.lock().is_none());
    }
}

// ============ 消息横幅窗口（低频窗口，空闲即冻结） ============
//
// message_banner 只在收到微信类消息时短暂显示，其余时间一直是隐藏的
// WebView，却常驻一个完整的渲染进程（约 50-120MB）。空闲时把它冻结，
// 与 chat / 聊天窗口 同等处理。
//
// 冻结期间 JS 挂起、投递的事件会丢失，所以所有发送点统一走
// [`emit_message_banner`]：先解冻再 emit，避免每个调用方各自处理时序。

/// 消息横幅窗口的 label
pub(crate) const MESSAGE_BANNER_LABEL: &str = "message_banner";

/// 发送消息横幅事件（先确保窗口已解冻，再投递）
pub(crate) fn emit_message_banner(app: &AppHandle, payload: Value) {
    if let Some(win) = app.get_webview_window(MESSAGE_BANNER_LABEL) {
        thaw_webview(&win);
    }
    let _ = app.emit("wechat:message_banner", payload);
}

/// 窗口当前是否为系统前台窗口。
///
/// 两个来源都查，任一为 true 即视为前台，避免单个来源在透明/无边框窗口上
/// 误判 false（房间的 ESC 看护与心智观察器的注意力判定都依赖它，误判 false
/// 分别会让 ESC 失灵、让陪伴角色误以为用户没在看而多嘴）。
///
/// Windows 下先比对 GetForegroundWindow：它是纯本地调用，而 win.is_focused()
/// 每次都要往主线程发一条消息再阻塞等回执——20ms 一轮的轮询里，房间不在前台时
/// 那就是每秒 50 次无谓的主线程往返。
pub(crate) fn is_window_foreground(win: &WebviewWindow) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        if let Ok(h) = win.hwnd() {
            if unsafe { GetForegroundWindow().0 == h.0 } {
                return true;
            }
        }
    }
    win.is_focused().unwrap_or(false)
}
