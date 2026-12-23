use reqwest::{header, StatusCode, Upgraded};
use tokio_tungstenite::{
    tungstenite::{
        handshake::{client::generate_key, derive_accept_key},
        protocol::Role,
    },
    WebSocketStream,
};

use crate::{
    error::{VivianError, VivianResult},
    network::proxy::ProxyConfig,
};

pub(super) async fn connect(
    endpoint: &str,
    model: &str,
    proxy: &ProxyConfig,
    provider: &str,
    headers: header::HeaderMap,
    query: &[(&str, &str)],
) -> VivianResult<WebSocketStream<Upgraded>> {
    // Apply the app's proxy routing and keep credentials on the provider endpoint.
    let mut builder = reqwest::Client::builder()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy();
    if let Some(url) = proxy.effective_proxy_url_for(endpoint) {
        builder = builder.proxy(
            reqwest::Proxy::all(url)
                .map_err(|_| VivianError::Network(format!("{provider} 代理配置无效")))?,
        );
    }
    let client = builder
        .build()
        .map_err(|_| VivianError::Network(format!("无法初始化 {provider} 网络客户端")))?;
    let key = generate_key();
    let response = client
        .get(endpoint)
        .query(query)
        .headers(headers)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, &key)
        .send()
        .await
        .map_err(|_| VivianError::Network(format!("无法连接 {provider}，请检查网络和代理设置")))?;
    match response.status() {
        StatusCode::SWITCHING_PROTOCOLS => {}
        StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            crate::providers::quota_alerts::record_service_http_error_global(
                endpoint,
                model,
                "realtime_voice",
                status.as_u16(),
                &body,
            );
            return Err(VivianError::Network(format!(
                "{provider} 拒绝连接（HTTP {}），请检查凭证、服务权限和地区",
                status.as_u16()
            )));
        }
        status => {
            let body = response.text().await.unwrap_or_default();
            crate::providers::quota_alerts::record_service_http_error_global(
                endpoint,
                model,
                "realtime_voice",
                status.as_u16(),
                &body,
            );
            return Err(VivianError::Network(format!(
                "{provider} 握手失败（HTTP {}）",
                status.as_u16()
            )));
        }
    }
    let headers = response.headers();
    let header_contains = |name, expected: &str| {
        headers.get_all(name).iter().any(|value| {
            value.to_str().is_ok_and(|value| {
                value
                    .split(',')
                    .any(|token| token.trim().eq_ignore_ascii_case(expected))
            })
        })
    };
    let expected_accept = derive_accept_key(key.as_bytes());
    if !header_contains(header::CONNECTION, "upgrade")
        || !header_contains(header::UPGRADE, "websocket")
        || headers
            .get(header::SEC_WEBSOCKET_ACCEPT)
            .map(|value| value.as_bytes())
            != Some(expected_accept.as_bytes())
    {
        return Err(VivianError::Network(format!(
            "{provider} 返回了无效的 WebSocket 握手"
        )));
    }
    let io = response
        .upgrade()
        .await
        .map_err(|_| VivianError::Network(format!("无法打开 {provider} WebSocket")))?;
    Ok(WebSocketStream::from_raw_socket(io, Role::Client, None).await)
}
