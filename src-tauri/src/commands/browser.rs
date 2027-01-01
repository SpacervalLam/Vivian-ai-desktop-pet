//! Settings entry points for the embedded browser. No external browser or extension is launched.
use crate::state::AppState;
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

/// Fetch public site artwork through the same resolver as quick-launch shortcuts.
/// Only the origin is used: page paths, query strings and browser cookies stay local.
#[tauri::command]
pub async fn browser_site_icon(
    state: State<'_, Arc<AppState>>,
    url: String,
) -> Result<String, String> {
    let parsed = tauri::Url::parse(&url).map_err(|_| "网址无效".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("仅支持不含账号密码的 HTTP(S) 网址".into());
    }
    let proxy_url = {
        let config = state.config.read();
        crate::network::proxy::ProxyConfig::from_app_config(&config.get_all()).effective_proxy_url()
    };
    super::desktop_assistant::shortcut_icons::website(
        &parsed.origin().ascii_serialization(),
        proxy_url.as_deref(),
    )
    .await
}

/// Fetch bounded link preview metadata (domain, title, description, cover image & favicon as data URLs)
/// for hover preview cards in the office workbench markdown output.
#[tauri::command]
pub async fn browser_link_preview(url: String) -> Result<crate::network::link_preview::LinkPreview, String> {
    crate::network::link_preview::fetch_link_preview(&url).await
}

#[derive(Serialize)]
pub struct PlatformStatusView {
    pub platform: String,
    pub logged_in: bool,
}
#[derive(Serialize)]
pub struct BrowserStatus {
    pub connected: bool,
    pub platforms: Vec<PlatformStatusView>,
    pub reported_at_ms: u64,
    pub error: Option<String>,
    pub credential_error: Option<String>,
}

#[tauri::command]
pub fn get_browser_platforms(state: State<'_, Arc<AppState>>) -> BrowserStatus {
    let bridge = &state.browser_bridge;
    let (reported_at_ms, platforms) = bridge
        .platform_status()
        .map(|(ts, status)| {
            let mut platforms = status
                .into_iter()
                .map(|(platform, logged_in)| PlatformStatusView {
                    platform,
                    logged_in,
                })
                .collect::<Vec<_>>();
            platforms.sort_by(|a, b| a.platform.cmp(&b.platform));
            (ts, platforms)
        })
        .unwrap_or_default();
    BrowserStatus {
        connected: bridge.is_connected(),
        platforms,
        reported_at_ms,
        error: bridge.error(),
        credential_error: bridge.credential_error(),
    }
}

#[tauri::command]
pub async fn open_embedded_browser(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    url: Option<String>,
) -> Result<(), String> {
    crate::browser_bridge::navigation::open_browser_page(&app, &state.browser_bridge, url).await
}

impl crate::browser_bridge::navigation::BrowserHost for AppHandle {
    async fn reveal(&self) -> Result<(), String> {
        reveal_browser(self).await
    }
}

async fn reveal_browser(app: &AppHandle) -> Result<(), String> {
    if app.get_webview_window("memory").is_none() {
        super::window::open_child_window(
            app.clone(), "memory".into(), "index.html?view=memory&nav=code&browser=1".into(),
            "Vivian".into(), 1280, 850,
        ).await?;
    }
    if let Some(window) = app.get_webview_window("memory") {
        crate::webview_lifecycle::thaw_webview(&window);
        window.unminimize().map_err(|e| e.to_string())?;
        window.show().map_err(|e| e.to_string())?;
        // tao posts show/restore to its UI queue. Focusing before those flags update
        // silently does nothing, particularly when restoring a minimized inspector.
        for _ in 0..12 {
            if window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true) { break; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        window.set_focus().map_err(|e| e.to_string())?;
    }
    app.emit_to("memory", "memory:navigate", serde_json::json!({
        "page":"code", "browserRequest":chrono::Utc::now().timestamp_millis()
    })).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn verify_browser_page(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    let text = state
        .browser_bridge
        .request_tool(
            "browser_snapshot",
            &serde_json::json!({}),
            std::time::Duration::from_secs(15),
            Some("settings-probe"),
        )
        .await?;
    Ok(text.chars().take(2400).collect())
}
