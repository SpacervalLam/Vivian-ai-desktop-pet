//! Reusable selector: screenshot pixels are retained only during an active selection.
use std::{sync::{LazyLock, atomic::{AtomicBool, Ordering}}, time::Instant};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, WebviewWindowBuilder, WebviewUrl, WindowEvent};
use tokio::sync::{oneshot, Notify};
use crate::screen_capture::{AnalysisCharacter, CaptureRegion, SelectionAction, WatchScope};
pub struct SelectedCapture { pub png: Vec<u8>, pub action: SelectionAction, pub analysis_character: Option<AnalysisCharacter>, pub watch_scope: WatchScope, pub region: CaptureRegion, pub left: i32, pub top: i32, pub(crate) overlay: Option<SelectionGuard> }
struct SelectedArea { region: CaptureRegion, action: SelectionAction, analysis_character: Option<AnalysisCharacter>, watch_scope: WatchScope }
const WINDOW_LABEL: &str = "screen_selection";
struct SelectionSession {
    id: String, preview: Vec<u8>, width: u32, height: u32, left: i32, top: i32,
    sender: oneshot::Sender<Option<SelectedArea>>, started: Instant,
}
static SESSION: LazyLock<Mutex<Option<SelectionSession>>> = LazyLock::new(|| Mutex::new(None));
static CREATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static READY: AtomicBool = AtomicBool::new(false);
static READY_SIGNAL: Notify = Notify::const_new();

/// Scoped to our windows: never change Windows' global animation setting.
pub(crate) fn disable_transitions(window: &WebviewWindow) -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::{Foundation::HWND, Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED}};
        let hwnd = window.hwnd().map_err(|e| e.to_string())?;
        let disabled = 1_i32;
        DwmSetWindowAttribute(HWND(hwnd.0), DWMWA_TRANSITIONS_FORCEDISABLED,
            (&disabled as *const i32).cast(), std::mem::size_of::<i32>() as u32).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Complete hiding on the owning UI thread, then wait for composition before reading pixels.
pub async fn hide_capture_windows(app: &AppHandle, windows: Vec<WebviewWindow>) -> Result<(), String> {
    if windows.is_empty() { return Ok(()); }
    let (sender, receiver) = oneshot::channel();
    app.run_on_main_thread(move || {
        let result = (|| {
            for window in windows {
                disable_transitions(&window)?;
                // Tauri executes this synchronously on the owning thread, updating Tao's
                // visibility state as well as the HWND (direct ShowWindow would desync it).
                window.hide().map_err(|e| e.to_string())?;
            }
            #[cfg(windows)]
            unsafe { windows::Win32::Graphics::Dwm::DwmFlush().map_err(|e| e.to_string())?; }
            Ok::<_, String>(())
        })();
        let _ = sender.send(result);
    }).map_err(|e| e.to_string())?;
    receiver.await.map_err(|_| "截图窗口隐藏中断".to_string())?
}

/// Discover and hide both entry windows in one UI dispatch, before capture startup.
/// Return only the visible chat window for restoration after selection/cancellation.
pub async fn hide_capture_entry(app: &AppHandle) -> Result<Vec<WebviewWindow>, String> {
    let (sender, receiver) = oneshot::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        crate::edge_menu::suspend_for_capture();
        let mut restore = Vec::new();
        let result = (|| {
            for label in ["chat", "edge_menu"] {
                if let Some(window) = handle.get_webview_window(label) {
                    if label == "chat" && window.is_visible().map_err(|e| e.to_string())? {
                        restore.push(window.clone());
                    }
                    disable_transitions(&window)?;
                    window.hide().map_err(|e| e.to_string())?;
                }
            }
            #[cfg(windows)]
            unsafe { windows::Win32::Graphics::Dwm::DwmFlush().map_err(|e| e.to_string())?; }
            Ok::<_, String>(())
        })();
        if result.is_err() {
            for window in &restore { let _ = window.show(); }
        }
        let _ = sender.send(result.map(|_| restore));
    }).map_err(|e| e.to_string())?;
    receiver.await.map_err(|_| "截图入口隐藏中断".to_string())?
}

fn finish(id: &str, region: Option<CaptureRegion>, action: SelectionAction, analysis_character: Option<AnalysisCharacter>, watch_scope: Option<WatchScope>) -> Result<(), String> {
    if analysis_character.is_some() && !matches!(action, SelectionAction::Analyze | SelectionAction::SaveAndAnalyze | SelectionAction::Watch) {
        return Err("当前操作不支持指定角色".into());
    }
    let watch_scope = if action == SelectionAction::Watch { watch_scope.unwrap_or_default() } else { WatchScope::Window };
    let mut session = SESSION.lock();
    let current = session.as_ref().filter(|s| s.id == id).ok_or("截图选区已结束")?;
    let selected = if action == SelectionAction::Cancel { None } else {
        Some(SelectedArea { region: region.ok_or("请先框选区域")?.validate(current.width, current.height)?, action, analysis_character, watch_scope })
    };
    let current = session.take().expect("validated session");
    drop(session);
    // 遮罩显示后没有任何后续日志时，无法区分"用户取消"和"前端没把选择回传"。
    // 这里把两种结局都记下来，卡死类问题下次能直接定位到是哪一端没有响应。
    let waited_ms = current.started.elapsed().as_millis();
    match selected.as_ref() {
        Some(area) => {
            let region = &area.region;
            tracing::info!(
                session = %id, waited_ms, action = ?area.action,
                x = region.x, y = region.y, width = region.width, height = region.height,
                "截图选区已确认"
            );
        }
        None => tracing::info!(session = %id, waited_ms, "截图选区已取消"),
    }
    let _ = current.sender.send(selected);
    Ok(())
}
pub(crate) struct SelectionGuard { id: String, window: WebviewWindow }
impl SelectionGuard {
    pub(crate) async fn dismiss(self, app: &AppHandle) -> Result<(), String> {
        hide_capture_windows(app, vec![self.window.clone()]).await
    }
}
impl Drop for SelectionGuard {
    fn drop(&mut self) {
        let _ = finish(&self.id, None, SelectionAction::Cancel, None, None);
        let _ = self.window.hide();
        let _ = self.window.emit("screen_selection:reset", json!({"session_id":self.id}));
        // Give the renderer a short window to revoke the screenshot Blob URL on `reset`,
        // then suspend its WebView2 renderer process to reclaim idle memory.
        let win = self.window.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            if !win.is_visible().unwrap_or(false) && SESSION.lock().is_none() {
                crate::webview_lifecycle::freeze_webview(&win);
            }
        });
    }
}

async fn ensure_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    let _create = CREATE.lock().await;
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) { return Ok(window); }
    READY.store(false, Ordering::Release);
    let window = WebviewWindowBuilder::new(app, WINDOW_LABEL, WebviewUrl::App("index.html?view=screen_selection&hidden=1".into()))
        .title("截图分析").decorations(false).resizable(false).always_on_top(true)
        .skip_taskbar(true).shadow(false).visible(false).focused(false).build().map_err(|e| e.to_string())?;
    if let Err(error) = disable_transitions(&window) { let _ = window.destroy(); return Err(error); }
    window.on_window_event(|event| {
        if matches!(event, WindowEvent::Destroyed) {
            READY.store(false, Ordering::Release);
            if let Some(session) = SESSION.lock().take() { let _ = session.sender.send(None); }
        }
    });
    Ok(window)
}

/// Grow the WebView2 host child window to the overlay's client area.
///
/// wry hosts the WebView2 surface in a `WRY_WEBVIEW` child window that it creates
/// at the host window's *initial* size. The vendored wry patch
/// (`vendor/wry/PATCH.md`) drops the `SetWindowPos` that would otherwise carry that
/// child along from `WM_SIZE`, so a window grown after creation keeps its webview
/// clipped to the original rectangle: the overlay renders as a small block in the
/// top-left corner (measured 800x600 inside a 2560x1440 window).
///
/// The host restores that resize itself. It never runs inside a `WM_SIZE` handler,
/// so it cannot re-enter and reproduce the recursion (0xc00000fd) the patch avoids.
#[cfg(windows)]
pub(crate) fn fill_webview_host(window: &WebviewWindow, left: i32, top: i32, width: u32, height: u32) -> Result<(), String> {
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetClientRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
    };
    let host = HWND(window.hwnd().map_err(|e| e.to_string())?.0);
    unsafe {
        // Tauri applies `set_position` / `set_size` asynchronously, so the host rect
        // may still hold the previous geometry; re-apply it synchronously to read a
        // settled client rect. The overlay is undecorated, so client area == size.
        SetWindowPos(
            host,
            None,
            left,
            top,
            width as i32,
            height as i32,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )
        .map_err(|e| e.to_string())?;
        let mut client = RECT::default();
        GetClientRect(host, &mut client).map_err(|e| e.to_string())?;
        let child = FindWindowExW(Some(host), None, w!("WRY_WEBVIEW"), None)
            .map_err(|e| format!("未找到截图 WebView 宿主窗口: {e}"))?;
        SetWindowPos(
            child,
            None,
            0,
            0,
            client.right - client.left,
            client.bottom - client.top,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn prewarm(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        if let Err(error) = ensure_window(&app).await { tracing::warn!(%error, "截图选区预热失败"); }
    });
}

#[tauri::command]
pub fn screen_selection_ready(window: WebviewWindow) -> Result<(), String> {
    if window.label() != WINDOW_LABEL { return Err("无效截图窗口".into()); }
    READY.store(true, Ordering::Release);
    READY_SIGNAL.notify_one();
    Ok(())
}
#[tauri::command]
pub fn screen_selection_frame(window: WebviewWindow, session_id: String) -> Result<tauri::ipc::Response, String> {
    if window.label() != WINDOW_LABEL { return Err("无效截图窗口".into()); }
    let session = SESSION.lock();
    let current = session.as_ref().filter(|s| s.id == session_id).ok_or("截图选区已结束")?;
    Ok(tauri::ipc::Response::new(current.preview.clone()))
}
#[tauri::command]
pub async fn screen_selection_present(window: WebviewWindow, session_id: String) -> Result<(), String> {
    if window.label() != WINDOW_LABEL { return Err("无效截图窗口".into()); }
    let (sender, receiver) = oneshot::channel();
    let app = window.app_handle().clone();
    app.run_on_main_thread(move || {
        let result = (|| {
            let session = SESSION.lock();
            let current = session.as_ref().filter(|s| s.id == session_id).ok_or("截图选区已结束")?;
            // Geometry and decoded preview are already ready; no native opening transition.
            window.show().map_err(|e| e.to_string())?;
            window.set_focus().map_err(|e| e.to_string())?;
            tracing::info!(session = %session_id, ready_ms = current.started.elapsed().as_millis(), "截图遮罩已准备显示");
            Ok::<_, String>(())
        })();
        let _ = sender.send(result);
    }).map_err(|e| e.to_string())?;
    receiver.await.map_err(|_| "截图遮罩显示中断".to_string())?
}
#[derive(Serialize)]
pub struct HoverWindow {
    pub title: String,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Window under a point, expressed in the selector preview's pixel space.
/// The overlay itself is skipped, so the caller can highlight the app beneath it.
#[tauri::command]
pub fn screen_selection_window_at(
    window: WebviewWindow,
    session_id: String,
    x: u32,
    y: u32,
) -> Result<Option<HoverWindow>, String> {
    if window.label() != WINDOW_LABEL {
        return Err("无效截图窗口".into());
    }
    let Some((left, top, width, height)) = ({
        let session = SESSION.lock();
        session.as_ref().filter(|s| s.id == session_id).map(|s| (s.left, s.top, s.width, s.height))
    }) else {
        return Ok(None);
    };
    if x >= width || y >= height {
        return Ok(None);
    }
    let screen_x = left.saturating_add(x as i32);
    let screen_y = top.saturating_add(y as i32);
    let Some(hover) = crate::screen_watch_native::window_at(screen_x, screen_y) else {
        return Ok(None);
    };
    let [l, t, r, b] = hover.bounds;
    let x0 = (l - left).max(0) as u32;
    let y0 = (t - top).max(0) as u32;
    let x1 = (r - left).clamp(0, width as i32) as u32;
    let y1 = (b - top).clamp(0, height as i32) as u32;
    if x1 <= x0 || y1 <= y0 {
        return Ok(None);
    }
    Ok(Some(HoverWindow {
        title: hover.title,
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    }))
}

#[tauri::command]
pub fn screen_selection_finish(window: WebviewWindow, session_id: String, region: Option<CaptureRegion>, action: SelectionAction, analysis_character: Option<AnalysisCharacter>, watch_scope: Option<WatchScope>) -> Result<(), String> {
    if window.label() != WINDOW_LABEL { return Err("无效截图窗口".into()); }
    finish(&session_id, region, action, analysis_character, watch_scope)
}

pub async fn select_region(app: &AppHandle) -> Result<Option<SelectedCapture>, String> {
    let started = Instant::now();
    // Cold fallback overlaps WebView startup with capture + PNG encoding.
    let prepared = async {
        let capture_started = Instant::now();
        let frame = crate::screen_capture::capture_desktop().await?;
        tracing::info!(capture_ms = capture_started.elapsed().as_millis(), "屏幕像素读取完成");
        tokio::task::spawn_blocking(move || {
            let encode_started = Instant::now();
            let preview = frame.png()?;
            tracing::info!(encode_ms = encode_started.elapsed().as_millis(), preview_bytes = preview.len(), "截图预览编码完成");
            Ok::<_, String>((frame, preview))
        }).await.map_err(|e| e.to_string())?
    };
    let (window, (frame, preview)) = tokio::try_join!(ensure_window(app), prepared)?;
    crate::webview_lifecycle::thaw_webview(&window);
    let id = uuid::Uuid::new_v4().simple().to_string();
    let (sender, receiver) = oneshot::channel();
    {
        let mut session = SESSION.lock();
        if session.is_some() { return Err("截图框选正在进行中".into()); }
        *session = Some(SelectionSession { id: id.clone(), preview, width: frame.width, height: frame.height, left: frame.left, top: frame.top, sender, started });
    }
    let guard = SelectionGuard { id: id.clone(), window: window.clone() };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !READY.load(Ordering::Acquire) { READY_SIGNAL.notified().await; }
    }).await.map_err(|_| "截图遮罩加载超时，请重试".to_string())?;
    window.set_position(tauri::PhysicalPosition::new(frame.left, frame.top)).map_err(|e| e.to_string())?;
    window.set_size(tauri::PhysicalSize::new(frame.width, frame.height)).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    fill_webview_host(&window, frame.left, frame.top, frame.width, frame.height)?;
    window.emit("screen_selection:start", json!({"session_id":id,"width":frame.width,"height":frame.height})).map_err(|e| e.to_string())?;
    let region = tokio::time::timeout(std::time::Duration::from_secs(180), receiver).await
        .map_err(|_| "截图框选已超时，请重试".to_string())?
        .map_err(|_| "截图窗口已关闭".to_string())?;
    let freezing = region.as_ref().is_some_and(|selected| selected.action == SelectionAction::Freeze);
    if !freezing { hide_capture_windows(app, vec![window]).await?; }
    let mut selected = tokio::task::spawn_blocking(move || region.map(|selected| frame.crop_png(selected.region).map(|png| SelectedCapture { png, action: selected.action, analysis_character: selected.analysis_character, watch_scope: selected.watch_scope, region: selected.region, left: frame.left, top: frame.top, overlay: None })).transpose())
        .await.map_err(|e| e.to_string())??;
    if freezing {
        if let Some(selected) = selected.as_mut() { selected.overlay = Some(guard); }
    } else { drop(guard); }
    Ok(selected)
}
