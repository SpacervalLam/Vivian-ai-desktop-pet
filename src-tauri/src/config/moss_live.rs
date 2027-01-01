use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MossLiveConfig {
    pub endpoint: String,
    // Use the standard api_key field so the existing secret store protects it.
    pub api_key: String,
    pub model: String,
    pub voice: String,
}

impl Default for MossLiveConfig {
    fn default() -> Self {
        Self {
            endpoint: "wss://api.moss.cn/v1/realtime".into(),
            api_key: String::new(),
            model: "moss-live-1.1".into(),
            voice: String::new(),
        }
    }
}

impl std::fmt::Debug for MossLiveConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MossLiveConfig").finish_non_exhaustive()
    }
}

impl MossLiveConfig {
    // reqwest performs the HTTP upgrade. A gateway may have its own full path.
    pub fn http_endpoint(&self) -> Result<String, &'static str> {
        let mut url =
            reqwest::Url::parse(self.endpoint.trim()).map_err(|_| "MOSS Live API 地址无效")?;
        let local = match url.host_str() {
            Some("localhost" | "[::1]") => true,
            Some(host) => host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback()),
            None => return Err("MOSS Live API 地址缺少主机名"),
        };
        let scheme = match url.scheme() {
            "wss" | "https" => "https",
            "ws" | "http" if local => "http",
            _ => return Err("MOSS Live 请使用 wss:// 或 https://，本机可使用 ws://"),
        };
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("MOSS Live 地址中不要包含凭证、查询参数或片段，模型请单独填写");
        }
        url.set_scheme(scheme)
            .map_err(|_| "MOSS Live 地址协议无效")?;
        match url.path().trim_end_matches('/') {
            "" | "/v1" => url.set_path("/v1/realtime"),
            _ => {}
        }
        Ok(url.to_string())
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        self.http_endpoint()?;
        let key = self.api_key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("请填写 MOSS Live API Key，无需 Bearer 前缀");
        }
        if self.model.trim().is_empty() || self.model.trim().contains(char::is_whitespace) {
            return Err("请填写有效的 MOSS Live 模型 ID");
        }
        Ok(())
    }
}
