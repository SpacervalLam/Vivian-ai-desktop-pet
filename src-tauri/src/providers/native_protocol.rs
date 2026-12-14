//! Native codecs own conversation state, retries and tool assembly. The plugin
//! owns the wire contract, snapshotted once for both HTTP and SSE decoding.
use super::base::ProviderBase;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Codec {
    Responses,
    Anthropic,
    Gemini,
    GeminiInteractions,
    Doubao,
    Program,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Auth {
    Bearer,
    ApiKey,
    GoogleKey,
    Program,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeProtocol {
    pub codec: Codec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<super::protocol_program::Program>,
    pub auth: Auth,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_path: Option<String>,
    #[serde(default)]
    pub alt_sse: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub request: Vec<Rename>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub response: Vec<Rename>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stream: Vec<Rename>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rename {
    /// Canonical dotted field path; * traverses array elements only.
    pub field: String,
    pub wire: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub canonical: String,
    pub wire: String,
}

pub(super) fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(
            s,
            "__proto__" | "prototype" | "constructor" | "api_key" | "authorization" | "api_secret"
        )
}

impl Codec {
    pub fn protocol(self) -> &'static str {
        match self {
            Codec::Responses => "openai_responses",
            Codec::Anthropic => "anthropic",
            Codec::Gemini => "gemini",
            Codec::GeminiInteractions => "gemini_interactions",
            Codec::Doubao => "doubao",
            Codec::Program => "program",
        }
    }
}

impl NativeProtocol {
    pub fn validate(&self) -> Result<(), String> {
        match (&self.program, self.codec, self.auth) {
            (Some(p), Codec::Program, Auth::Program) => p.validate()?,
            (None, Codec::Program, _) | (_, _, Auth::Program) | (Some(_), _, _) => {
                return Err("program requires matching codec and auth".into())
            }
            _ => (),
        }
        for path in std::iter::once(&self.path).chain(&self.stream_path) {
            let template = self.codec == Codec::Gemini;
            if !path.starts_with('/')
                || path.len() > 180
                || path.matches("{model}").count() != usize::from(template)
                || path[1..].replace("{model}", "model").split('/').any(|s| {
                    s.is_empty()
                        || matches!(s, "." | "..")
                        || !s
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
                })
            {
                return Err(
                    "原生协议路径无效，Gemini GenerateContent 路径必须含一个 {model}".into(),
                );
            }
        }
        if self.revision.as_ref().is_some_and(|s| {
            !matches!(self.codec, Codec::Anthropic | Codec::GeminiInteractions)
                || chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_err()
                || s.len() != 10
        }) || (self.codec == Codec::Anthropic && self.revision.is_none())
        {
            return Err("原生协议版本必须为受支持的日期".into());
        }
        for rules in [&self.request, &self.response, &self.stream] {
            if rules.len() > 64 {
                return Err("协议字段映射过多".into());
            }
            for (i, rule) in rules.iter().enumerate() {
                let (parent, key) = rule.field.rsplit_once('.').unwrap_or(("", &rule.field));
                if !identifier(key)
                    || !identifier(&rule.wire)
                    || rule.field.starts_with('.')
                    || rule.field.split('.').count() > 10
                    || rule.field.split('.').any(|s| s != "*" && !identifier(s))
                    || rules[..i].iter().any(|r| {
                        let (p, k) = r.field.rsplit_once('.').unwrap_or(("", &r.field));
                        parent == p
                            && (k == key || k == rule.wire || r.wire == key || r.wire == rule.wire)
                    })
                {
                    return Err(format!("无效或冲突的协议字段映射 {}", rule.field));
                }
            }
        }
        if self.events.len() > 64
            || self.events.iter().enumerate().any(|(i, e)| {
                [&e.canonical, &e.wire]
                    .iter()
                    .any(|s| s.len() > 128 || !s.split('.').all(identifier))
                    || self.events[..i]
                        .iter()
                        .any(|r| r.wire == e.wire || r.canonical == e.canonical)
            })
        {
            return Err("流式事件映射无效或重复".into());
        }
        Ok(())
    }

    pub fn encode(&self, mut body: Value) -> Value {
        transform(&mut body, &self.request, true);
        body
    }
    pub fn decode(&self, mut body: Value, stream: bool) -> Value {
        transform(
            &mut body,
            if stream { &self.stream } else { &self.response },
            false,
        );
        if stream {
            let key = if self.codec == Codec::GeminiInteractions {
                "event_type"
            } else {
                "type"
            };
            if let Some(e) = self
                .events
                .iter()
                .find(|e| body[key].as_str() == Some(e.wire.as_str()))
            {
                body[key] = Value::String(e.canonical.clone());
            }
        }
        body
    }
}

// Request mappings run inside-out, response mappings outside-in. Never
// overwrite a sibling, including an explicit user-provided wire value.
fn transform(body: &mut Value, rules: &[Rename], outgoing: bool) {
    fn visit(node: &mut Value, path: &str, wire: &str, outgoing: bool) {
        if let Some((head, tail)) = path.split_once('.') {
            if head == "*" {
                for child in node.as_array_mut().into_iter().flatten() {
                    visit(child, tail, wire, outgoing);
                }
            } else if let Some(child) = node.get_mut(head) {
                visit(child, tail, wire, outgoing);
            }
        } else if let Some(obj) = node.as_object_mut() {
            let (from, to) = if outgoing { (path, wire) } else { (wire, path) };
            if from != to {
                if !obj.contains_key(to) {
                    if let Some(v) = obj.remove(from) {
                        obj.insert(to.to_string(), v);
                    }
                }
            }
        }
    }
    if rules.is_empty() {
        return;
    }
    for pass in 0..10 {
        let depth = if outgoing { 9 - pass } else { pass };
        for r in rules
            .iter()
            .filter(|r| r.field.matches('.').count() == depth)
        {
            visit(body, &r.field, &r.wire, outgoing);
        }
    }
}

#[derive(Clone, Debug)]
pub struct NativeBinding {
    pub endpoint: String,
    pub protocol: NativeProtocol,
}
/// Both explicit plugin routes and legacy custom endpoints use the same
/// codec constructors. Binding occurs before a provider is shared or forked.
#[allow(clippy::too_many_arguments)]
pub fn instantiate(
    codec: Codec,
    compat: bool,
    native: Option<Arc<NativeBinding>>,
    config: &crate::config::manager::ProviderConfig,
    temperature: f64,
    max_tokens: u32,
    proxy: Option<String>,
    client: Option<reqwest::Client>,
    cache: super::openai_compat::CacheStrategy,
) -> Box<dyn super::base::BaseProvider> {
    use super::{
        anthropic::AnthropicProvider, doubao::DoubaoProvider, gemini::GeminiProvider,
        gemini_interactions::GeminiInteractionsProvider, openai_compat::OpenAiCompatProvider,
        openai_responses::OpenAiResponsesProvider,
    };
    macro_rules! bind {
        ($provider:expr) => {{
            let mut provider = $provider;
            if native.is_some() {
                provider.base.native = native;
            }
            Box::new(provider)
        }};
    }
    match codec {
        Codec::Program => unreachable!("program dispatched by factory"),
        Codec::Responses if compat => {
            bind!(
                OpenAiCompatProvider::new(config, temperature, max_tokens, proxy, client)
                    .with_cache_strategy(cache)
            )
        }
        Codec::Responses => bind!(OpenAiResponsesProvider::new(
            config,
            temperature,
            max_tokens,
            proxy,
            client
        )),
        Codec::Anthropic => {
            bind!(
                AnthropicProvider::new(config, temperature, max_tokens, proxy, client)
                    .with_cache_strategy(cache)
            )
        }
        Codec::Gemini => bind!(GeminiProvider::new(
            &config.api_key,
            &config.model,
            &config.base_url,
            temperature,
            max_tokens,
            proxy,
            client
        )),
        Codec::GeminiInteractions => bind!(GeminiInteractionsProvider::new(
            &config.api_key,
            &config.model,
            &config.base_url,
            temperature,
            max_tokens,
            proxy,
            client
        )),
        Codec::Doubao => bind!(DoubaoProvider::new(
            config,
            temperature,
            max_tokens,
            proxy,
            client
        )),
    }
}

impl NativeBinding {
    /// Old profiles and custom gateways use the shipped plugin's transport.
    /// An installed exact-route adapter replaces this snapshot at construction.
    pub fn bundled(codec: Codec, endpoint: &str) -> Arc<Self> {
        static DEFAULTS: std::sync::OnceLock<Vec<NativeProtocol>> = std::sync::OnceLock::new();
        let templates = DEFAULTS.get_or_init(|| {
            let rows: Vec<super::preset_adapter::ProviderPresetData> =
                serde_json::from_str(include_str!("../../plugins/llm-providers/providers.json"))
                    .expect("bundled provider presets");
            rows.into_iter()
                .flat_map(|p| p.adapters)
                .filter_map(|a| a.native)
                .collect()
        });
        let mut protocol = templates
            .iter()
            .find(|n| n.codec == codec)
            .expect("bundled native codec")
            .clone();
        if matches!(codec, Codec::Gemini | Codec::GeminiInteractions) {
            // Legacy Google endpoints already carry a version or gateway prefix.
            for path in std::iter::once(&mut protocol.path).chain(protocol.stream_path.iter_mut()) {
                if let Some((_, suffix)) = path.trim_start_matches('/').split_once('/') {
                    *path = format!("/{suffix}");
                }
            }
        }
        Arc::new(Self {
            endpoint: endpoint.to_string(),
            protocol,
        })
    }
    pub fn url(&self, model: &str, stream: bool) -> String {
        let spec = &self.protocol;
        let path = if stream {
            spec.stream_path.as_ref().unwrap_or(&spec.path)
        } else {
            &spec.path
        };
        let model = model.trim_start_matches("models/");
        let path = path.replace("{model}", model);
        let endpoint = super::transport::api_endpoint(&self.endpoint, &path, None);
        if stream && spec.alt_sse {
            if let Ok(mut url) = reqwest::Url::parse(&endpoint) {
                let pairs: Vec<_> = url
                    .query_pairs()
                    .filter(|(k, _)| k != "alt")
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                url.set_query(None);
                url.query_pairs_mut()
                    .extend_pairs(pairs)
                    .append_pair("alt", "sse");
                return url.to_string();
            }
        }
        endpoint
    }
    fn builder(
        &self,
        client: &reqwest::Client,
        base: &ProviderBase,
        stream: bool,
    ) -> reqwest::RequestBuilder {
        let spec = &self.protocol;
        let mut request = client.post(self.url(&base.model, stream));
        request = match spec.auth {
            Auth::Program => unreachable!("program owns authentication"),
            Auth::Bearer => request.bearer_auth(&base.api_key),
            Auth::ApiKey => request.header("x-api-key", &base.api_key),
            Auth::GoogleKey => request.header("x-goog-api-key", &base.api_key),
        };
        if let Some(revision) = &spec.revision {
            let key = if spec.codec == Codec::Anthropic {
                "anthropic-version"
            } else {
                "Api-Revision"
            };
            request = request.header(key, revision);
        }
        request
    }
}

impl ProviderBase {
    pub fn native_post(
        &self,
        client: &reqwest::Client,
        stream: bool,
        body: Value,
    ) -> reqwest::RequestBuilder {
        let body = self.finalize_body(body);
        let wire = self
            .native
            .as_ref()
            .expect("native codec constructed without a binding");
        super::transport::budgeted_request(wire.builder(client, self, stream))
            .json(&wire.protocol.encode(body))
    }
    pub fn decode_native(&self, body: Value) -> Value {
        match &self.native {
            Some(wire) => wire.protocol.decode(body, false),
            None => body,
        }
    }
}

pub fn decode_event(binding: &Option<Arc<NativeBinding>>, body: Value) -> Value {
    match binding {
        Some(wire) => wire.protocol.decode(body, true),
        None => body,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::manager::ProviderConfig;
    use crate::providers::{
        base::{StreamEvent, ToolDefinition},
        openai_compat::CacheStrategy,
        preset_adapter::{adapter_for, resolve_overrides, ProviderPresetData},
        reasoning_profiles::RequestCustomization,
    };
    use crate::types::response::ChatMessage;
    use axum::{
        extract::OriginalUri, http::HeaderMap, response::IntoResponse, routing::post, Json, Router,
    };
    use serde_json::json;
    fn bundled() -> Vec<ProviderPresetData> {
        serde_json::from_str(include_str!("../../plugins/llm-providers/providers.json")).unwrap()
    }

    #[test]
    fn provider_preset_native_migration_and_rejection() {
        let rows = bundled();
        for row in &rows {
            row.validate_adapters().unwrap()
        }
        let source = rows.iter().find(|r| r.id == "gemini").unwrap();
        let mut existing = source.clone();
        existing.verified_at = Some("2026-01-01".into());
        existing.adapters.clear();
        existing.install_missing_adapters(source);
        existing.install_missing_adapters(source);
        assert_eq!(existing.adapters.len(), 2);
        let mut saved = existing.adapters[0].clone();
        saved.fields[0].path = Some("/contents/parts".into());
        existing.adapters[0] = saved;
        assert!(existing.validate_adapters().is_err());
        let wire = source.adapters[0].native.as_ref().unwrap();
        for path in [
            "/v1/models/../{model}",
            "//evil/{model}",
            "https://evil",
            "/v1/{model}?key=x",
            "/path",
        ] {
            let mut next = wire.clone();
            next.path = path.into();
            assert!(next.validate().is_err())
        }
        let mut next = wire.clone();
        next.request = serde_json::from_value(
            json!([{"field":"input","wire":"x"},{"field":"output","wire":"x"}]),
        )
        .unwrap();
        assert!(next.validate().is_err());
        let before = json!({"native":{"path":"/v1/foo"}});
        let after =
            json!({"native":{"path":"/v2/foo","stream":[{"field":"delta","wire":"new_text"}]}});
        let verify = crate::provider_preset_updates::check_native_evidence;
        assert!(verify(&before, &after, "POST /v2/foo").is_err());
        assert!(verify(&before, &after, "POST /v2/foo SSE new_text").is_ok());
        assert!(verify(&before, &json!({}), "POST /v2/foo").is_err());
    }

    #[tokio::test]
    async fn provider_preset_native_http_and_sse() {
        let rows = bundled();
        for (id, kind, field, setting, request_key, answer_key, event, delta) in [
            (
                "openai",
                "openai",
                "parallel_tool_calls",
                json!(false),
                "input",
                "output",
                "response.output_text.delta",
                "delta",
            ),
            (
                "openai",
                "openai_responses",
                "top_p",
                json!(0.5),
                "input",
                "output",
                "response.output_text.delta",
                "delta",
            ),
            (
                "anthropic",
                "anthropic",
                "stop_sequences",
                json!(["end"]),
                "messages",
                "content",
                "content_block_delta",
                "delta.text",
            ),
            (
                "gemini",
                "gemini",
                "seed",
                json!(123),
                "contents",
                "candidates",
                "",
                "candidates.*.content.parts.*.text",
            ),
            (
                "gemini",
                "gemini_interactions",
                "thinking_summaries",
                json!("none"),
                "input",
                "steps",
                "step.delta",
                "delta.text",
            ),
        ] {
            let row = rows.iter().find(|r| r.id == id).unwrap();
            let route = adapter_for(&rows, kind, &row.endpoint).unwrap();
            let original = route.native.as_ref().unwrap();
            let mut wire = original.clone();
            let path = if kind == "gemini" {
                "/v2/{model}:generate"
            } else {
                "/v2/generate"
            };
            wire.path = path.into();
            wire.stream_path = Some(path.replace("generate", "tokens"));
            wire.request = vec![Rename {
                field: request_key.into(),
                wire: "payload".into(),
            }];
            wire.response = vec![Rename {
                field: answer_key.into(),
                wire: "answer".into(),
            }];
            wire.stream = vec![Rename {
                field: delta.into(),
                wire: "piece".into(),
            }];
            if !event.is_empty() {
                wire.events = vec![Event {
                    canonical: event.into(),
                    wire: "new.chunk".into(),
                }]
            }
            wire.validate().unwrap();
            let (out, mut received) = tokio::sync::mpsc::channel(8);
            let app=Router::new().fallback(post(move|OriginalUri(uri):OriginalUri,headers:HeaderMap,Json(body):Json<Value>|async move{
                let streaming=uri.path().ends_with("tokens");
                out.send((uri,headers,body)).await.unwrap();
                if streaming{
                    let data=match kind {
                        "anthropic"=>json!({"type":"new.chunk","delta":{"type":"text_delta","piece":"streamed"}}),
                        "gemini"=>json!({"candidates":[{"content":{"parts":[{"piece":"streamed"}]},"finishReason":"STOP"}]}),
                        "gemini_interactions"=>json!({"event_type":"new.chunk","delta":{"type":"text","piece":"streamed"}}),
                        _=>json!({"type":"new.chunk","piece":"streamed"}),
                    };
                    return ([("content-type","text/event-stream")],format!("data: {data}\n\ndata: [DONE]\n\n")).into_response();
                }
                let answer=match kind{
                    "anthropic"=>json!([{"type":"text","text":"plain"}]),
                    "gemini"=>json!([{"content":{"parts":[{"text":"plain"}]},"finishReason":"STOP"}]),
                    "gemini_interactions"=>json!([{"type":"model_output","content":[{"type":"text","text":"plain"}]}]),
                    _=>json!([{"type":"message","content":[{"type":"output_text","text":"plain"}]}])
                };
                Json(json!({"answer":answer})).into_response()
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let cfg = ProviderConfig {
                api_key: "fixture".into(),
                model: "sample".into(),
                base_url: endpoint.clone(),
            };
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let codec = wire.codec;
            let provider = instantiate(
                codec,
                kind == "openai",
                Some(Arc::new(NativeBinding {
                    endpoint,
                    protocol: wire,
                })),
                &cfg,
                0.4,
                256,
                None,
                Some(client),
                CacheStrategy::None,
            );
            let saved = json!({"$provider":{"providerType":route.provider_type,"endpoint":route.endpoint,"values":{(field):setting}}});
            let overrides = resolve_overrides(Some(&saved), Some(route), None).unwrap();
            assert_eq!(
                resolve_overrides(Some(&saved), None, None).unwrap(),
                Some(json!({}))
            );
            provider.set_request_customization(RequestCustomization {
                protocol_sampling: route.sampling.clone(),
                provider_type: codec.protocol().into(),
                overrides,
                ..Default::default()
            });
            let messages = vec![ChatMessage::user("hello")];
            assert_eq!(
                provider.call_chat(messages.clone()).await.unwrap(),
                "plain",
                "{kind}"
            );
            let tool = ToolDefinition {
                name: "lookup".into(),
                description: "Test".into(),
                parameters: json!({"type":"object"}),
            };
            let bound = provider.bind_tools(vec![tool.clone()]).unwrap();
            let mut streams = vec![
                provider
                    .call_stream_chat(messages.clone(), None)
                    .await
                    .unwrap(),
                bound.stream_with_tools(messages, vec![tool]).await.unwrap(),
            ];
            for rx in &mut streams {
                let mut text = String::new();
                while let Some(chunk) = rx.recv().await {
                    if let StreamEvent::Text { content } = chunk {
                        text.push_str(&content)
                    }
                }
                assert_eq!(text, "streamed", "{kind}");
            }
            let pointer = route
                .fields
                .iter()
                .find(|f| f.key == field)
                .unwrap()
                .path
                .as_ref()
                .unwrap();
            for i in 0..3 {
                let (uri, headers, body) = received.try_recv().unwrap();
                assert!(uri
                    .path()
                    .ends_with(if i == 0 { "generate" } else { "tokens" }));
                if kind == "gemini" {
                    assert!(uri.path().contains("/sample:"))
                }
                if i != 0 && original.alt_sse {
                    assert_eq!(uri.query(), Some("alt=sse"))
                }
                match codec {
                    Codec::Anthropic => {
                        assert_eq!(headers["x-api-key"], "fixture");
                        assert_eq!(headers["anthropic-version"], "2023-06-01");
                    }
                    Codec::Gemini | Codec::GeminiInteractions => {
                        assert_eq!(headers["x-goog-api-key"], "fixture")
                    }
                    _ => assert_eq!(headers["authorization"], "Bearer fixture"),
                }
                assert_eq!(body.pointer(pointer), Some(&setting), "{kind} request {i}");
                assert!(
                    body.get("$provider").is_none()
                        && body.get(request_key).is_none()
                        && body.get("payload").is_some()
                );
                if i == 2 {
                    assert!(body.get("tools").is_some(), "{kind}")
                }
            }
            server.abort();
        }
    }
}
