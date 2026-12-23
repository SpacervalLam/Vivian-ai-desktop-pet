//! Pure, bounded JSON transducer. Only the header evaluator has credential access.
use super::{base::*, native_protocol::NativeBinding};
use crate::{
    config::manager::ProviderConfig,
    error::{VivianError, VivianResult},
    types::response::ChatMessage,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as V};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::sync::mpsc;
#[path = "protocol_network.rs"]
mod network;
#[path = "protocol_proxy.rs"]
mod proxy;
#[path = "protocol_session.rs"]
mod session;
#[path = "protocol_transport.rs"]
mod transport;
#[path = "protocol_tunnel.rs"]
mod tunnel;
#[path = "protocol_wasm.rs"]
mod wasm;
type R<T> = Result<T, String>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    encode: V,
    headers: V,
    rules: Vec<Rule>,
    fixtures: Vec<Fixture>,
    evidence: Vec<String>,
    #[serde(default)]
    framing: String,
    #[serde(default)]
    tools: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    modules: std::collections::BTreeMap<String, wasm::Extension>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    transport: String,
    #[serde(
        default,
        rename = "transportPlugin",
        skip_serializing_if = "Option::is_none"
    )]
    transport_plugin: Option<session::Plugin>,
    #[serde(default, skip_serializing_if = "network::Network::is_default")]
    network: network::Network,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    alpn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    send: Option<V>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    split: Option<V>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pack: Option<V>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    #[serde(default)]
    when: Option<V>,
    #[serde(default)]
    state: Option<V>,
    #[serde(default)]
    emit: Vec<V>,
    #[serde(default)]
    next: Option<V>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    input: V,
    body: V,
    headers: V,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    packed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    received: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    datagrams: Vec<String>,
    frames: Vec<V>,
    #[serde(
        default,
        rename = "transportTrace",
        skip_serializing_if = "Vec::is_empty"
    )]
    transport_trace: Vec<session::Sample>,
    events: Vec<V>,
}

fn string(v: &V) -> R<&str> {
    v.as_str().ok_or_else(|| "expected string".into())
}
impl Program {
    fn eval(&self, expr: &V, env: &V) -> R<V> {
        fn run(program: &Program, x: &V, e: &V, item: &V, b: &mut usize, d: u8) -> R<V> {
            if d > 32 || *b == 0 {
                return Err("protocol expression limit".into());
            }
            *b -= 1;
            let mut sub = |v: &V| run(program, v, e, item, b, d + 1);
            let value = match x {
                V::Object(o) if o.keys().any(|k| k.starts_with('$')) => {
                    if o.len() != 1 {
                        return Err("invalid protocol expression".into());
                    }
                    let (op, arg) = o.iter().next().unwrap();
                    let args = arg.as_array();
                    let at = |i: usize| args.and_then(|a| a.get(i)).ok_or("missing operand");
                    match op.as_str() {
                        "$wasm" => {
                            let module = program
                                .modules
                                .get(string(at(0)?)?)
                                .ok_or("missing wasm module")?;
                            let input = sub(at(1)?)?;
                            *b = b.checked_sub(32768).ok_or("wasm call limit")?;
                            module.apply(input)?
                        }
                        "$unbase64" => V::String(
                            String::from_utf8(
                                STANDARD
                                    .decode(string(&sub(arg)?)?)
                                    .map_err(|_| "invalid base64")?,
                            )
                            .map_err(|_| "invalid UTF8")?,
                        ),
                        "$get" | "$item" => {
                            let v = if op == "$get" { e } else { item };
                            let path = string(arg)?;
                            if path.is_empty() && op == "$get" {
                                return Err("root access forbidden".into());
                            }
                            v.pointer(path).cloned().unwrap_or_default()
                        }
                        "$if" => {
                            if sub(at(0)?)? == true {
                                sub(at(1)?)?
                            } else {
                                sub(at(2)?)?
                            }
                        }
                        "$eq" => V::Bool(sub(at(0)?)? == sub(at(1)?)?),
                        "$concat" => {
                            let mut s = String::new();
                            for a in args.ok_or("expected list")? {
                                let v = sub(a)?;
                                s.push_str(string(&v)?);
                            }
                            V::String(s)
                        }
                        "$map" => {
                            let list = sub(at(0)?)?;
                            let mut out = vec![];
                            for i in list.as_array().ok_or("expected array")? {
                                out.push(run(program, at(1)?, e, i, b, d + 1)?)
                            }
                            V::Array(out)
                        }
                        "$json" => V::String(sub(arg)?.to_string()),
                        "$parse" => serde_json::from_str(string(&sub(arg)?)?)
                            .map_err(|_| "invalid frame JSON")?,
                        "$base64" => V::String(STANDARD.encode(string(&sub(arg)?)?)),
                        "$sha256" => {
                            V::String(format!("{:x}", Sha256::digest(string(&sub(arg)?)?)))
                        }
                        "$hmac" => {
                            use hmac::{Hmac, Mac};
                            let mut mac =
                                Hmac::<Sha256>::new_from_slice(string(&sub(at(0)?)?)?.as_bytes())
                                    .map_err(|_| "signature")?;
                            mac.update(string(&sub(at(1)?)?)?.as_bytes());
                            let bytes = mac.finalize().into_bytes();
                            V::String(if arg.get(2).and_then(V::as_str) == Some("hex") {
                                format!("{bytes:x}")
                            } else {
                                STANDARD.encode(bytes)
                            })
                        }
                        _ => return Err("unknown protocol operator".into()),
                    }
                }
                V::Object(o) => V::Object(
                    o.iter()
                        .map(|(k, v)| Ok((k.clone(), sub(v)?)))
                        .collect::<R<_>>()?,
                ),
                V::Array(a) => V::Array(a.iter().map(sub).collect::<R<_>>()?),
                _ => x.clone(),
            };
            if value.is_string() || value.is_array() || value.is_object() {
                *b = b
                    .checked_sub(value.to_string().len() / 128)
                    .ok_or("protocol output limit")?;
            }
            Ok(value)
        }
        run(self, expr, env, &V::Null, &mut 131072, 0)
    }
}
impl Program {
    pub fn preview(&self, model: &str, temperature: f64, max_tokens: u32) -> R<V> {
        self.eval(
            &self.encode,
            &json!({"state":null,"input":{"model":model,"temperature":temperature,"max_tokens":max_tokens,"stream":false,"messages":[{"role":"user","content":"Hello"}],"tools":[],"search":false,"schema":null}}),
        )
    }
    fn headers(&self, env: &V) -> R<reqwest::header::HeaderMap> {
        use reqwest::header::*;
        let obj = self.eval(&self.headers, env)?;
        let mut headers = HeaderMap::new();
        for (k, v) in obj.as_object().ok_or("expected headers")? {
            let key = HeaderName::from_bytes(k.as_bytes()).map_err(|_| "invalid header")?;
            let name = key.as_str();
            if !(name == "authorization" || name.starts_with("x-") || name.ends_with("-version"))
                || name.starts_with("x-forwarded")
                || headers.len() >= 16
            {
                return Err("disallowed protocol header".into());
            }
            let mut val = HeaderValue::from_str(string(v)?).map_err(|_| "invalid auth value")?;
            val.set_sensitive(true);
            headers.insert(key, val);
        }
        if headers.is_empty() {
            return Err("missing authentication".into());
        }
        Ok(headers)
    }
    fn payload(&self, body: &V) -> R<Vec<u8>> {
        if let Some(expr) = &self.pack {
            let bytes = self.eval(expr, &json!({"body":body}))?;
            STANDARD
                .decode(string(&bytes)?)
                .map_err(|_| "invalid binary payload".into())
        } else {
            serde_json::to_vec(body).map_err(|_| "invalid JSON".into())
        }
    }
    fn step(&self, env: &mut V, frame: V) -> R<(Vec<StreamEvent>, Option<V>)> {
        env["frame"] = frame;
        for r in &self.rules {
            if let Some(cond) = &r.when {
                if self.eval(cond, env)? != true {
                    continue;
                }
            }
            let events = r
                .emit
                .iter()
                .map(|x| {
                    serde_json::from_value(self.eval(x, env)?)
                        .map_err(|_| "invalid protocol event".into())
                })
                .collect::<R<Vec<_>>>()?;
            if let Some(s) = &r.state {
                let state = self.eval(s, env)?;
                let bytes = serde_json::to_vec(&state).map_err(|_| "state encoding")?;
                if bytes.len() > 262144 {
                    return Err("protocol state limit".into());
                }
                env["state"] = serde_json::from_slice(&bytes).map_err(|_| "protocol state depth")?
            }
            let next = r.next.as_ref().map(|x| self.eval(x, env)).transpose()?;
            return Ok((events, next));
        }
        Err("unexpected protocol frame".into())
    }
    pub fn is_quic(&self) -> bool {
        matches!(self.transport.as_str(), "quic" | "quic-datagram")
    }
    /// Resolve named relays independently of the general QUIC proxy. A named
    /// relay is never inherited by another plugin or by a direct QUIC route.
    pub fn dedicated_proxy(&self, default: &str, named: &str) -> R<Option<String>> {
        if !self.is_quic() {
            return Ok(None);
        }
        let default = default.trim();
        let Some(plugin) = &self.network.tunnel_plugin else {
            return Ok((!default.is_empty()).then(|| default.to_owned()));
        };
        if named.len() > 65536 {
            return Err("QUIC relay list is too long".into());
        }
        let mut found = None;
        for row in named.lines().map(str::trim).filter(|v| !v.is_empty()) {
            let Ok(url) = reqwest::Url::parse(row) else {
                continue;
            };
            if url.path().strip_prefix('/') != Some(plugin.id.as_str()) {
                continue;
            }
            plugin.check_proxy(&url)?;
            if found.replace(row.to_owned()).is_some() {
                return Err(format!("multiple QUIC proxies for tunnel {}", plugin.id));
            }
        }
        if found.is_none() {
            if !default.is_empty() && self.network.proxy_kind(Some(default)).is_ok() {
                return Ok(Some(default.to_owned()));
            }
            return Err(format!(
                "configure a dedicated QUIC relay for {}",
                plugin.id
            ));
        }
        Ok(found)
    }
    pub fn requires_proxy(&self) -> bool {
        self.network.require_proxy || self.network.udp_tunnel != network::Tunnel::Auto
    }
    pub fn check_route(&self, endpoint: &str, proxy: Option<&str>) -> R<()> {
        let url = self.endpoint(endpoint)?;
        self.network.check_route(&url, &self.transport, proxy)?;
        if self.transport == "tcp" && url.scheme() != "https" && proxy.is_some() {
            return Err("plaintext TCP only allowed on direct loopback".into());
        }
        self.network.preflight(&url)
    }
    fn endpoint(&self, endpoint: &str) -> R<reqwest::Url> {
        let url = reqwest::Url::parse(endpoint).map_err(|_| "invalid provider endpoint")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || url.port() == Some(0)
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("invalid provider authority".into());
        }
        if self.is_quic() && url.scheme() != "https" {
            return Err("QUIC requires HTTPS authority".into());
        }
        if self.transport == "tcp"
            && url.scheme() != "https"
            && !(url.scheme() == "http"
                && url.host_str().is_some_and(|h| {
                    h.trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
                }))
        {
            return Err("plaintext TCP only allowed on direct loopback".into());
        }
        Ok(url)
    }
    pub fn network_status(&self, endpoint: &str, proxy: Option<&str>) -> V {
        let error = self.check_route(endpoint, proxy).err();
        let mode = if self.is_quic() {
            match self.network.proxy_kind(proxy) {
                Ok(Some(network::Tunnel::Socks5)) => "SOCKS5 UDP",
                Ok(Some(network::Tunnel::ConnectUdp)) => "CONNECT-UDP",
                Ok(Some(network::Tunnel::Plugin)) => self
                    .network
                    .tunnel_plugin
                    .as_ref()
                    .map_or("unavailable", |p| p.id.as_str()),
                Ok(None) => "direct",
                _ => "unavailable",
            }
        } else if proxy.is_some() {
            "proxy"
        } else {
            "direct"
        };
        json!({"transport":if self.transport.is_empty(){"http"}else{&self.transport},"via":mode,"alpn":self.alpn,"plugin":self.transport_plugin.as_ref().map(|plugin|&plugin.id),
               "driver":self.network.driver,"error":error,"requiresProxy":self.requires_proxy()})
    }
    pub fn preflight_network(&self, endpoint: &str) -> R<()> {
        self.network.validate(&self.transport)?;
        self.network.preflight(&self.endpoint(endpoint)?)
    }
    pub fn validate(&self) -> R<()> {
        self.validate_session()?;
        self.network.validate(&self.transport)?;
        if self.raw() {
            if self.send.is_none()
                || self.alpn.len() > 255
                || !self.alpn.bytes().all(|b| b.is_ascii_graphic())
                || (self.is_quic() && self.alpn.is_empty())
                || (self.transport == "quic-datagram" && !self.framing.is_empty())
                || (self.transport != "quic-datagram"
                    && !matches!(
                        (self.framing.as_str(), self.split.is_some()),
                        ("lines" | "length32", false) | ("", true)
                    ))
            {
                return Err("invalid stream framing or ALPN".into());
            }
        } else if self.send.is_some()
            || self.split.is_some()
            || !self.alpn.is_empty()
            || !matches!(self.framing.as_str(), "" | "sse" | "lines")
        {
            return Err("invalid transport settings".into());
        }
        if self.rules.is_empty()
            || self.rules.len() > 64
            || self.rules.iter().any(|r| r.emit.len() > 16)
            || self.evidence.is_empty()
            || self.evidence.iter().any(|s| s.trim().len() < 3)
            || self.fixtures.is_empty()
            || self.fixtures.len() > 8
            || self.modules.len() > 4
            || !matches!(
                self.transport.as_str(),
                "" | "http" | "websocket" | "quic" | "quic-datagram" | "tcp"
            )
            || (!self.raw() && self.pack.is_some() && !self.framing.is_empty())
            || serde_json::to_vec(self).unwrap().len() > 1048576
        {
            return Err("invalid protocol program limits".into());
        }
        for module in self.modules.values() {
            module.validate()?;
        }
        if let Some(plugin) = &self.network.tunnel_plugin {
            plugin.validate(self)?;
        }
        for f in &self.fixtures {
            let mut env = json!({"input":f.input,"state":null});
            if self.eval(&self.encode, &env)? != f.body {
                return Err("protocol encoder fixture mismatch".into());
            }
            let data = self.payload(&f.body)?;
            let wire = if self.pack.is_some() {
                let packed = STANDARD.encode(data);
                if f.packed.as_ref() != Some(&packed) {
                    return Err("binary fixture mismatch".into());
                }
                packed
            } else {
                f.body.to_string()
            };
            let headers=self.headers(&json!({"body":wire,"key":"test","secret":"secret","appId":"app","time":"0","path":"/test"}))?;
            if self.raw() {
                let sent = STANDARD.encode(self.wire(&self.payload(&f.body)?, &headers)?);
                if f.sent.as_ref() != Some(&sent) {
                    return Err("stream request fixture mismatch".into());
                }
                if self.transport == "quic-datagram" {
                    if f.datagrams.len() != f.frames.len() || f.received.is_some() {
                        return Err("missing QUIC datagram fixtures".into());
                    }
                    for (packet, expected) in f.datagrams.iter().zip(&f.frames) {
                        let data = STANDARD
                            .decode(packet)
                            .map_err(|_| "invalid datagram fixture")?;
                        if &self.decode_packet(&data)? != expected {
                            return Err("QUIC datagram fixture mismatch".into());
                        }
                    }
                } else {
                    let data = STANDARD
                        .decode(f.received.as_ref().ok_or("missing stream fixture")?)
                        .map_err(|_| "invalid stream fixture")?;
                    let mut offset = 0;
                    for frame in &f.frames {
                        let (n, v) = self
                            .extract(&data[offset..])?
                            .ok_or("incomplete stream fixture")?;
                        if &v != frame {
                            return Err("stream frame mismatch".into());
                        }
                        offset += n
                    }
                    if offset != data.len() {
                        return Err("unused stream bytes".into());
                    }
                }
            }
            let expected = f.headers.as_object().ok_or("missing auth fixture")?;
            if headers.len() != expected.len()
                || expected
                    .iter()
                    .any(|(k, v)| headers.get(k).and_then(|h| h.to_str().ok()) != v.as_str())
            {
                return Err("protocol auth fixture mismatch".into());
            }
            if f.frames.len() > 64 {
                return Err("too many frames".into());
            }
            let out = if self.raw() || self.transport == "websocket" {
                self.replay_session(&mut env, f)?
            } else {
                if !f.transport_trace.is_empty() {
                    return Err("unexpected HTTP session trace".into());
                }
                let mut out = vec![];
                for frame in &f.frames {
                    let (events, next) = self.step(&mut env, frame.clone())?;
                    for event in events {
                        out.push(serde_json::to_value(event).unwrap())
                    }
                    if let Some(body) = next {
                        out.push(json!({"next":body}))
                    }
                }
                out
            };
            if out != f.events || out.last().is_none_or(|e| e["type"] != "Done") {
                return Err("protocol decoder fixture mismatch".into());
            }
        }
        Ok(())
    }
}

pub struct Machine {
    base: ProviderBase,
    binding: Arc<NativeBinding>,
    secret: String,
    app: String,
    tools: Vec<ToolDefinition>,
}
type Rx = mpsc::Receiver<StreamEvent>;
impl Machine {
    pub fn new(
        binding: Arc<NativeBinding>,
        c: &ProviderConfig,
        secret: &str,
        app: &str,
        t: f64,
        m: u32,
        proxy: Option<String>,
        _: Option<reqwest::Client>,
    ) -> Self {
        let mut base =
            ProviderBase::new(c.api_key.clone(), c.base_url.clone(), c.model.clone(), t, m);
        base.proxy = proxy;
        Self {
            base,
            binding,
            secret: secret.into(),
            app: app.into(),
            tools: vec![],
        }
    }
    fn fork(&self, tools: Vec<ToolDefinition>) -> Self {
        Self {
            base: self.base.fork(),
            binding: self.binding.clone(),
            secret: self.secret.clone(),
            app: self.app.clone(),
            tools,
        }
    }
    fn program(&self) -> &Program {
        self.binding.protocol.program.as_ref().unwrap()
    }
    fn start(
        &self,
        m: Vec<ChatMessage>,
        stream: bool,
        schema: Option<V>,
        search: bool,
    ) -> VivianResult<Rx> {
        let env = json!({"state":null,"input":{"messages":m,"tools":self.tools,"model":self.base.model,"temperature":self.base.effective_temperature(),"max_tokens":self.base.effective_max_tokens(),"schema":schema,"search":search||self.base.is_enable_search(),"stream":stream}});
        let body = self.base.finalize_body(
            self.program()
                .eval(&self.program().encode, &env)
                .map_err(VivianError::Provider)?,
        );
        let (tx, rx) = mpsc::channel(32);
        let machine = self.fork(vec![]);
        tokio::spawn(async move {
            tokio::select! {_=tx.closed()=>(),res=machine.drive(env,body,stream,&tx)=>if let Err(message)=res{let _=tx.send(StreamEvent::Error{message}).await;}}
        });
        Ok(rx)
    }
    fn sign(&self, url: &reqwest::Url, data: &[u8]) -> R<reqwest::header::HeaderMap> {
        let body = if self.program().pack.is_some() {
            STANDARD.encode(data)
        } else {
            String::from_utf8_lossy(data).into_owned()
        };
        self.program().headers(&json!({"key":self.base.api_key,"secret":self.secret,"appId":self.app,"body":body,"time":chrono::Utc::now().timestamp().to_string(),"path":url.path()}))
    }
    async fn websocket(
        &self,
        mut url: reqwest::Url,
        env: V,
        body: V,
        tx: &mpsc::Sender<StreamEvent>,
    ) -> R<()> {
        use tokio_tungstenite::{
            client_async_tls_with_config,
            tungstenite::{client::IntoClientRequest, protocol::WebSocketConfig},
        };
        let scheme = match url.scheme() {
            "https" | "wss" => "wss",
            "http" | "ws" => "ws",
            _ => return Err("invalid websocket scheme".into()),
        };
        url.set_scheme(scheme)
            .map_err(|_| "invalid websocket URL")?;
        let p = self.program();
        let data = p.payload(&body)?;
        let mut req = url
            .as_str()
            .into_client_request()
            .map_err(|_| "websocket request")?;
        req.headers_mut().extend(self.sign(&url, &data)?);
        let socket = proxy::dial(&url, self.base.proxy.as_deref(), &p.network).await?;
        let config = WebSocketConfig {
            max_message_size: Some(8388608),
            max_frame_size: Some(8388608),
            ..Default::default()
        };
        let (ws, _) = client_async_tls_with_config(req, socket, Some(config), None)
            .await
            .map_err(|_| "websocket handshake failed")?;
        self.run_session(
            session::Channel::WebSocket(Box::new(ws)),
            &url,
            env,
            body,
            tx,
        )
        .await
    }
    async fn drive(
        &self,
        mut env: V,
        mut body: V,
        stream: bool,
        tx: &mpsc::Sender<StreamEvent>,
    ) -> R<()> {
        let p = self.program();
        let endpoint = p.endpoint(&self.binding.endpoint)?;
        p.network
            .activate(&endpoint, &p.transport, self.base.proxy.as_deref())
            .await?;
        if p.raw() {
            let url = reqwest::Url::parse(&self.binding.url(&self.base.model, stream))
                .map_err(|_| "invalid endpoint")?;
            return tokio::time::timeout(
                std::time::Duration::from_secs(180),
                self.stream_transport(url, env, body, tx),
            )
            .await
            .map_err(|_| "stream timeout")?;
        }
        if p.transport == "websocket" {
            let url = reqwest::Url::parse(&self.binding.url(&self.base.model, stream))
                .map_err(|_| "invalid endpoint")?;
            return tokio::time::timeout(
                std::time::Duration::from_secs(180),
                self.websocket(url, env, body, tx),
            )
            .await
            .map_err(|_| "websocket timeout")?;
        }
        let mut client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(180))
            .no_proxy();
        if let Some(proxy) = &self.base.proxy {
            client = client.proxy(reqwest::Proxy::all(proxy).map_err(|_| "invalid proxy")?)
        }
        let client = client.build().map_err(|_| "protocol client")?;
        let url = reqwest::Url::parse(&self.binding.url(&self.base.model, stream))
            .map_err(|_| "invalid endpoint")?;
        'requests: for _ in 0..8 {
            let data = p.payload(&body)?;
            let headers = self.sign(&url, &data)?;
            let mut response = client
                .post(url.clone())
                .headers(headers)
                .header(
                    "content-type",
                    if p.pack.is_some() {
                        "application/octet-stream"
                    } else {
                        "application/json"
                    },
                )
                .body(data)
                .send()
                .await
                .map_err(|_| "protocol request failed")?;
            if !response.status().is_success() {
                return Err(format!("protocol HTTP {}", response.status()));
            }
            let mut buf = vec![];
            let mut size = 0;
            let lines = stream && !p.framing.is_empty();
            let mut frames = 0;
            loop {
                let chunk = response.chunk().await.map_err(|_| "protocol read failed")?;
                if let Some(bytes) = &chunk {
                    size += bytes.len();
                    if size > 8388608 {
                        return Err("protocol response too large".into());
                    }
                    buf.extend_from_slice(bytes)
                }
                if !lines && chunk.is_some() {
                    continue;
                }
                if p.pack.is_some() {
                    let (events, next) =
                        p.step(&mut env, json!({"bytes":STANDARD.encode(&buf)}))?;
                    for event in events {
                        let done =
                            matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
                        tx.send(event).await.map_err(|_| "closed")?;
                        if done {
                            return Ok(());
                        }
                    }
                    if let Some(n) = next {
                        body = n;
                        continue 'requests;
                    }
                    return Err("binary response ended before Done".into());
                }
                let mut consumed = 0;
                loop {
                    let slice = &buf[consumed..];
                    let end = if lines {
                        slice.iter().position(|b| *b == 10)
                    } else {
                        None
                    };
                    if end.is_none() && chunk.is_some() {
                        break;
                    }
                    let line = std::str::from_utf8(&slice[..end.unwrap_or(slice.len())])
                        .map_err(|_| "invalid UTF8")?
                        .trim();
                    consumed += end.map_or(slice.len(), |i| i + 1);
                    let line = if lines && p.framing == "sse" {
                        line.strip_prefix("data:").unwrap_or("").trim()
                    } else {
                        line
                    };
                    if !line.is_empty() {
                        frames += 1;
                        if frames > 32768 {
                            return Err("frame limit".into());
                        }
                        let frame =
                            serde_json::from_str(line).unwrap_or_else(|_| V::String(line.into()));
                        let (events, next) = p.step(&mut env, frame)?;
                        for event in events {
                            let done = matches!(
                                event,
                                StreamEvent::Done { .. } | StreamEvent::Error { .. }
                            );
                            tx.send(event).await.map_err(|_| "closed")?;
                            if done {
                                return Ok(());
                            }
                        }
                        if let Some(n) = next {
                            body = n;
                            continue 'requests;
                        }
                    }
                    if end.is_none() {
                        break;
                    }
                }
                buf.drain(..consumed);
                if chunk.is_none() {
                    return Err("protocol ended before Done".into());
                }
            }
        }
        Err("protocol transition limit".into())
    }
    async fn collect(
        &self,
        m: Vec<ChatMessage>,
        search: bool,
        schema: Option<V>,
    ) -> VivianResult<ChatResponse> {
        let mut rx = self.start(m, false, schema, search)?;
        let mut response = ChatResponse::from_text(String::new());
        let mut calls = std::collections::BTreeMap::<usize, (String, String, String)>::new();
        while let Some(e) = rx.recv().await {
            match e {
                StreamEvent::Text { content } => response.content += &content,
                StreamEvent::Thinking { content } => response
                    .reasoning
                    .get_or_insert_with(String::new)
                    .push_str(&content),
                StreamEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments_delta,
                } => {
                    let c = calls.entry(index).or_default();
                    c.0 += &id.unwrap_or_default();
                    c.1 += &name.unwrap_or_default();
                    c.2 += &arguments_delta.unwrap_or_default()
                }
                StreamEvent::Error { message } => return Err(VivianError::Provider(message)),
                StreamEvent::Done { finish_reason } => {
                    response.finish_reason = finish_reason;
                    for (id, name, args) in calls.into_values() {
                        let arguments =
                            serde_json::from_str(if args.is_empty() { "{}" } else { &args })
                                .map_err(|_| {
                                    VivianError::Provider("invalid tool arguments".into())
                                })?;
                        response.tool_calls.push(StructuredToolCall {
                            id,
                            name,
                            arguments,
                        })
                    }
                    return Ok(response);
                }
                _ => (),
            }
        }
        Err(VivianError::Provider("protocol interrupted".into()))
    }
}
#[async_trait::async_trait]
impl BaseProvider for Machine {
    async fn call_chat(&self, m: Vec<ChatMessage>) -> VivianResult<String> {
        Ok(self.collect(m, false, None).await?.content)
    }
    async fn invoke(&self, m: Vec<ChatMessage>) -> VivianResult<ChatResponse> {
        self.collect(m, false, None).await
    }
    async fn call_chat_with_search(
        &self,
        m: Vec<ChatMessage>,
        search: bool,
        s: Option<V>,
    ) -> VivianResult<String> {
        Ok(self.collect(m, search, s).await?.content)
    }
    async fn call_stream_chat(&self, m: Vec<ChatMessage>, s: Option<V>) -> VivianResult<Rx> {
        self.start(m, true, s, false)
    }
    async fn stream_with_tools(
        &self,
        m: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
    ) -> VivianResult<Rx> {
        self.fork(tools).start(m, true, None, false)
    }
    fn bind_tools(&self, t: Vec<ToolDefinition>) -> VivianResult<Box<dyn BaseProvider>> {
        Ok(Box::new(self.fork(t)))
    }
    fn supports_native_function_calling(&self) -> bool {
        self.program().tools
    }
    fn compatibility_protocol(&self) -> &str {
        "program"
    }

    fn get_model(&self) -> &str {
        &self.base.model
    }
    fn get_endpoint(&self) -> &str {
        &self.base.base_url
    }
    fn get_circuit_breaker_stats(&self) -> V {
        json!({})
    }
    fn set_enable_search(&self, x: bool) {
        self.base.set_enable_search(x)
    }
    fn set_temperature_override(&self, x: Option<f64>) {
        self.base.set_temperature_override(x)
    }
    fn set_omit_temperature(&self, x: bool) {
        self.base.set_omit_temperature(x)
    }
    fn set_reasoning_pref(&self, x: Option<super::reasoning::ReasoningPreference>) {
        self.base.set_reasoning_pref(x)
    }
    fn set_request_customization(&self, x: super::reasoning_profiles::RequestCustomization) {
        *self.base.request_customization.write() = x
    }
    fn set_request_parameters(&self, t: bool, m: bool) {
        use std::sync::atomic::Ordering::Relaxed;
        self.base.send_temperature.store(t, Relaxed);
        self.base.send_max_tokens.store(m, Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn provider_preset_program_wasm_and_binary_transports() {
        use axum::{
            extract::ws::{Message, WebSocketUpgrade},
            http::HeaderMap,
            routing::get,
            Router,
        };
        // Independently encoded module: flip bit 5 of byte zero, return the input length.
        let mut value = json!({
        "codec":"program","auth":"program","path":"/wire","program":{
        "transport":"websocket","evidence":["x-proof","websocket"],
        "modules":{"flip":{"binary":true,"code":"AGFzbQEAAAABDAJgAX8Bf2ACf38BfgMDAgABBQMBAAEHGAMGbWVtb3J5AgAFYWxsb2MAAANydW4AAQoZAgQAQQALEgAgACAALQAAQSBzOgAAIAGtCw==",
        "sha256":"eb33bc62f44c9b40a4258a42479bcce2b7d4c6b425dcd42df0d26697dc1f39d4","vectors":[["YQ==","QQ=="]]}},
        "encode":{"payload":"/wA="},"pack":{"$wasm":["flip",{"$get":"/body/payload"}]},
        "headers":{"x-proof":{"$wasm":["flip",{"$base64":{"$get":"/key"}}]}},
        "rules":[{"when":{"$eq":[{"$get":"/frame"},"resume"]},"next":{"payload":"YQ=="}},
        {"emit":[{"type":"Text","content":{"$wasm":["flip",{"$get":"/frame/bytes"}]}},{"type":"Done","finish_reason":"stop"}]}],
        "fixtures":[{"input":{},"body":{"payload":"/wA="},"packed":"3wA=","headers":{"x-proof":"VGVzdA=="},"frames":[{"bytes":"3wA="}],"events":[{"type":"Text","content":"/wA="},{"type":"Done","finish_reason":"stop"}]}]
        }});
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().route(
            "/wire",
            get(|headers: HeaderMap, ws: WebSocketUpgrade| async move {
                assert_eq!(headers["x-proof"], "VGVzdA==");
                ws.on_upgrade(|mut ws| async move {
                    assert_eq!(
                        ws.recv().await.unwrap().unwrap(),
                        Message::Binary(vec![223, 0])
                    );
                    ws.send(Message::Text("resume".into())).await.unwrap();
                    assert_eq!(ws.recv().await.unwrap().unwrap(), Message::Binary(vec![65]));
                    ws.send(Message::Binary(vec![223, 0])).await.unwrap();
                })
            })
            .post(|headers: HeaderMap, data: axum::body::Bytes| async move {
                assert_eq!(headers["x-proof"], "VGVzdA==");
                assert_eq!(data, vec![223, 0]);
                data
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        for transport in ["websocket", "http"] {
            value["program"]["transport"] = json!(transport);
            let protocol: super::super::native_protocol::NativeProtocol =
                serde_json::from_value(value.clone()).unwrap();
            protocol.validate().unwrap();
            let config = ProviderConfig {
                base_url: endpoint.clone(),
                model: "a".into(),
                api_key: "test".into(),
            };
            let machine = Machine::new(
                Arc::new(NativeBinding {
                    endpoint: endpoint.clone(),
                    protocol,
                }),
                &config,
                "",
                "",
                0.2,
                100,
                None,
                None,
            );
            assert_eq!(machine.call_chat(vec![]).await.unwrap(), "/wA=");
        }
        task.abort();
        for key in ["sha256", "vectors"] {
            let mut bad = value.clone();
            bad["program"]["modules"]["flip"][key] = if key == "sha256" {
                json!("bad")
            } else {
                json!([["YQ==", "YQ=="]])
            };
            assert!(
                serde_json::from_value::<super::super::native_protocol::NativeProtocol>(bad)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
    }
    #[tokio::test]
    async fn provider_preset_program_signed_stateful_exchange() {
        use axum::{http::HeaderMap, routing::post, Json, Router};
        let mut spec:super::super::native_protocol::NativeProtocol=serde_json::from_value(json!({
 "codec":"program","auth":"program","path":"/new","program":{
 "framing":"lines","evidence":["x-signature","ticket","answer"],
 "encode":{"deployment":{"$get":"/input/model"}},
 "headers":{"x-signature":{"$hmac":[{"$get":"/secret"},{"$get":"/time"},"hex"]},"x-time":{"$get":"/time"}},
 "rules":[
 {"when":{"$eq":[{"$get":"/state"},null]},"state":{"$get":"/frame/ticket"},"next":{"resume":{"$get":"/state"}}},
 {"emit":[{"type":"Text","content":{"$concat":[{"$get":"/state"},{"$get":"/frame/answer"}]}},{"type":"Done","finish_reason":"stop"}]}],
 "fixtures":[{"input":{"model":"a"},"body":{"deployment":"a"},"headers":{"x-time":"0","x-signature":"1779fd3337dd353e424d808d9190aff8f09e46a8cbbe6469079b2d7f0e246e37"},
 "frames":[{"ticket":"ok"},{"answer":"!"}],"events":[{"next":{"resume":"ok"}},{"type":"Text","content":"ok!"},{"type":"Done","finish_reason":"stop"}]}]
 }})).unwrap();
        spec.validate().unwrap();
        let valid = spec.clone();
        spec.program.as_mut().unwrap().fixtures[0].body = V::Null;
        assert!(spec.validate().is_err());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().route(
            "/new",
            post(|headers: HeaderMap, Json(body): Json<V>| async move {
                use hmac::{Hmac, Mac};
                let mut mac = Hmac::<Sha256>::new_from_slice(b"secret").unwrap();
                mac.update(headers["x-time"].as_bytes());
                assert_eq!(
                    headers["x-signature"].to_str().unwrap(),
                    format!("{:x}", mac.finalize().into_bytes())
                );
                if body["deployment"] == "a" {
                    Json(json!({"ticket":"ok"}))
                } else {
                    assert_eq!(body["resume"], "ok");
                    Json(json!({"answer":"!"}))
                }
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let config = ProviderConfig {
            base_url: endpoint.clone(),
            model: "a".into(),
            api_key: "test".into(),
        };
        let machine = Machine::new(
            Arc::new(NativeBinding {
                endpoint,
                protocol: valid,
            }),
            &config,
            "secret",
            "",
            0.2,
            100,
            None,
            None,
        );
        assert_eq!(machine.call_chat(vec![]).await.unwrap(), "ok!");
        let mut rx = machine.call_stream_chat(vec![], None).await.unwrap();
        assert!(matches!(rx.recv().await,Some(StreamEvent::Text{content}) if content=="ok!"));
        assert!(matches!(rx.recv().await, Some(StreamEvent::Done { .. })));
        task.abort();
    }
}
