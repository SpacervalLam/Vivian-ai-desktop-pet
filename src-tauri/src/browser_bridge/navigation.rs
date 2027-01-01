//! Shared navigation. Window lifecycle is owned by the desktop adapter.
use super::BridgeState;

pub(crate) trait BrowserHost {
    fn reveal(&self) -> impl std::future::Future<Output = Result<(), String>> + Send;
}

pub(crate) fn browser_page_url(input: &str) -> Result<String, String> {
    let parsed = tauri::Url::parse(input.trim()).map_err(|_| "网址无效".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none()
        || !parsed.username().is_empty() || parsed.password().is_some()
    {
        return Err("仅支持不含账号密码的 HTTP(S) 网址".into());
    }
    Ok(parsed.into())
}

/// Shared by desktop actions and settings: reveal the workspace, open/select its tab,
/// then repeat the navigation event so a freshly mounted inspector also sees it.
pub(crate) async fn open_browser_page(
    host: &impl BrowserHost, bridge: &BridgeState, url: Option<String>,
) -> Result<(), String> {
    let url = url.as_deref().map(browser_page_url).transpose()?;
    host.reveal().await?;
    if let Some(url) = url {
        bridge.request_tool(
            "browser_open_tab", &serde_json::json!({"url":url}),
            std::time::Duration::from_secs(20), Some("desktop-open"),
        ).await?;
    }
    host.reveal().await
}

#[cfg(test)]
mod browser_page_tests {
    use super::browser_page_url;
    #[test]
    fn page_urls_are_normalized_before_opening_either_browser() {
        assert_eq!(browser_page_url(" HTTPS://EXAMPLE.COM/path?q=1#part ").unwrap(), "https://example.com/path?q=1#part");
        for url in ["file:///C:/secret.txt", "javascript:alert(1)", "https://user:password@example.com", "not a url", "https://"] {
            assert!(browser_page_url(url).is_err(), "{url}");
        }
    }
}
