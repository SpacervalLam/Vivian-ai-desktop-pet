
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::error::{VivianError, VivianResult};
use crate::providers::base::{
    parse_stream_usage, BaseProvider, ChatResponse, ProviderBase, StreamEvent, StructuredToolCall,
    ToolDefinition, PENALTY_KEYS_CAMEL,
};
use crate::types::response::ChatMessage;
use crate::utils::messages_cache_key;

const GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

pub(super) fn function_declarations(tools: &[ToolDefinition]) -> Value {
    let mut declarations: Vec<_> = tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
            })
        })
        .collect();
    super::compatibility::filter_declarations(&mut declarations);
    json!([{"function_declarations": declarations}])
}

pub struct GeminiProvider {
    model: String,
    pub(super) base: ProviderBase,
    /// 已绑定的工具列表（原生 function calling 路径使用）
    ///
    /// `bind_tools` 返回的新实例会填充此字段；后续 `invoke` 调用会把
    /// 它注入请求体的 `tools` 字段，并解析响应中的 `functionCall`。
    tools: Vec<ToolDefinition>,
}

impl GeminiProvider {
    pub fn new(
        api_key: &str,
        model: &str,
        endpoint: &str,
        temperature: f64,
        max_tokens: u32,
        proxy: Option<String>,
        client: Option<reqwest::Client>,
    ) -> Self {
        let base = ProviderBase::new(
            api_key.to_string(),
            Self::normalize_endpoint(endpoint),
            model.to_string(),
            temperature,
            max_tokens,
        );
        Self {
            model: model.to_string(),
            base: ProviderBase {
                native: Some(super::native_protocol::NativeBinding::bundled(
                    super::native_protocol::Codec::Gemini, &base.base_url,
                )),
                proxy,
                client,
                ..base
            },
            tools: Vec::new(),
        }
    }

    fn normalize_endpoint(endpoint: &str) -> String {
        let endpoint = endpoint.trim().trim_end_matches('/');
        if endpoint.is_empty() {
            return GEMINI_BASE_URL.to_string();
        }
        // A bare origin needs an API version. Preserve custom prefixes and versions.
        match reqwest::Url::parse(endpoint) {
            Ok(mut url) if url.path().is_empty() || url.path() == "/" => {
                url.set_path("/v1beta");
                url.to_string()
            }
            _ => endpoint.to_string(),
        }
    }

    fn build_contents_from_chat(messages: &[ChatMessage]) -> Vec<Value> {
        // 与声明式协议的 Gemini 序列化共用同一实现，避免两套转换分叉。
        crate::providers::message_format::gemini_contents(messages)
    }

    fn build_body(
        &self,
        messages: &[ChatMessage],
        json_schema: &Option<serde_json::Value>,
    ) -> serde_json::Value {
        let mut generation_config = json!({
            "temperature": self.base.effective_temperature(),
            "maxOutputTokens": self.base.effective_max_tokens(),
        });
        // Google official endpoints accept JSON Schema directly via responseJsonSchema.
        // Third-party/reverse-proxy gateways receive an OpenAPI 3.0-compatible responseSchema.
        if let Some(schema) = json_schema {
            generation_config["responseMimeType"] = json!("application/json");
            if Self::supports_native_json_schema_endpoint(&self.base.base_url) {
                generation_config["responseJsonSchema"] = schema.clone();
            } else {
                generation_config["responseSchema"] = Self::sanitize_legacy_schema(schema);
            }
        }
        // Thinking fields belong to the request adapter.
        if let Some(cfg) = generation_config.as_object_mut() {
            self.base.apply_sampling_penalties_to(cfg, PENALTY_KEYS_CAMEL);
        }
        let mut contents = Self::build_contents_from_chat(messages);
        let (leading_system, _) = crate::providers::message_format::split_leading_system(messages);
        let system_parts: Vec<_> = leading_system
            .iter()
            .filter(|m| !m.content.trim().is_empty())
            .map(|m| json!({"text": m.content}))
            .collect();
        let ends_with_model_text = contents.last().is_some_and(|turn| {
            turn["role"] == "model"
                && turn["parts"].as_array().is_some_and(|parts| {
                    !parts.is_empty() && parts.iter().all(|part| part.get("text").is_some())
                })
        });
        if !system_parts.is_empty() && (contents.is_empty() || ends_with_model_text) {
            // A host directive can follow an assistant reply in the history.
            // Gemini needs a user turn to trigger generation in both cases.
            contents.push(json!({"role": "user", "parts": [{"text": "[Host generation trigger; no human message]"}]}));
        }
        let mut body = json!({
            "contents": contents,
            "generationConfig": generation_config,
        });
        if !system_parts.is_empty() {
            body["systemInstruction"] = json!({"parts": system_parts});
        }
        // 工作智能体模式：省略 temperature（服务端默认）
        self.base.strip_temperature(&mut body);
        body
    }

    /// 构建带 Google Search grounding 的请求体
    ///
    /// 注：Rust 生态暂无成熟的 `google-genai` SDK，使用 REST API 直接调用，
    /// 通过 `tools=[{"google_search": {}}]` 实现等效的 Google Search grounding。
    /// 后续可替换为原生 SDK 调用以获得更完整的 grounding 元数据。
    fn build_body_with_search(
        &self,
        messages: &[ChatMessage],
        enable_search: bool,
        json_schema: &Option<serde_json::Value>,
    ) -> serde_json::Value {
        let mut body = self.build_body(messages, json_schema);
        if enable_search {
            body["tools"] = json!([{"google_search": {}}]);
            tracing::info!(
                "[Router] Gemini Google Search Grounding 已启用(REST): model={}",
                self.model
            );
        }
        body
    }

    /// 解析 JSON Schema 中的 `$ref` 引用，将定义内联到引用位置。
    ///
    /// Gemini 的 `responseSchema` 不支持 `$ref` / `$defs`，
    /// 需要在发送前将所有引用展开为内联定义。
    fn supports_native_json_schema_endpoint(base_url: &str) -> bool {
        reqwest::Url::parse(base_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|host| {
                host == "generativelanguage.googleapis.com"
                    || host == "aiplatform.googleapis.com"
                    || host.ends_with("-aiplatform.googleapis.com")
            })
    }

    /// Convert a standard JSON Schema into the OpenAPI 3.0 subset accepted by legacy
    /// Gemini `responseSchema` gateways: inline `$ref`/`$defs`, drop `additionalProperties`,
    /// and rewrite `type: ["T", "null"]` unions into `type: "T", nullable: true`.
    fn sanitize_legacy_schema(schema: &serde_json::Value) -> serde_json::Value {
        Self::convert_legacy_schema_node(Self::resolve_schema_refs(schema))
    }

    fn convert_legacy_schema_node(value: serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(mut obj) => {
                obj.remove("additionalProperties");
                if let Some(types) = obj.get("type").and_then(|v| v.as_array()) {
                    let mut non_null: Vec<&str> = Vec::new();
                    let mut has_null = false;
                    for item in types {
                        match item.as_str() {
                            Some("null") => has_null = true,
                            Some(other) => non_null.push(other),
                            None => {}
                        }
                    }
                    if non_null.len() == 1 {
                        let single = non_null[0].to_string();
                        obj.insert("type".to_string(), json!(single));
                        if has_null {
                            obj.insert("nullable".to_string(), json!(true));
                        }
                    }
                }
                let converted = obj
                    .into_iter()
                    .map(|(k, v)| (k, Self::convert_legacy_schema_node(v)))
                    .collect();
                serde_json::Value::Object(converted)
            }
            serde_json::Value::Array(arr) => serde_json::Value::Array(
                arr.into_iter()
                    .map(Self::convert_legacy_schema_node)
                    .collect(),
            ),
            other => other,
        }
    }

    fn resolve_schema_refs(schema: &serde_json::Value) -> serde_json::Value {
        let defs = schema
            .get("$defs")
            .or_else(|| schema.get("definitions"))
            .cloned()
            .unwrap_or(json!({}));

        let mut resolved = schema.clone();
        if let Some(obj) = resolved.as_object_mut() {
            obj.remove("$defs");
            obj.remove("definitions");
        }
        Self::inline_refs(&resolved, &defs, 0)
    }

    /// 递归地将 `$ref` 替换为内联定义
    fn inline_refs(
        value: &serde_json::Value,
        defs: &serde_json::Value,
        depth: u32,
    ) -> serde_json::Value {
        if depth > 10 {
            return value.clone();
        }

        match value {
            serde_json::Value::Object(obj) => {
                if let Some(ref_path) = obj.get("$ref").and_then(|v| v.as_str()) {
                    let name = ref_path.rsplit('/').next().unwrap_or("");
                    if let Some(def) = defs.get(name) {
                        return Self::inline_refs(def, defs, depth + 1);
                    }
                    return json!({});
                }
                let mut new_obj = serde_json::Map::new();
                for (k, v) in obj.iter() {
                    new_obj.insert(k.clone(), Self::inline_refs(v, defs, depth + 1));
                }
                serde_json::Value::Object(new_obj)
            }
            serde_json::Value::Array(arr) => serde_json::Value::Array(
                arr.iter()
                    .map(|v| Self::inline_refs(v, defs, depth + 1))
                    .collect(),
            ),
            _ => value.clone(),
        }
    }

    async fn send_request(&self, body: serde_json::Value) -> VivianResult<serde_json::Value> {
        let client = self.base.get_client();
        let response = self.base.native_post(&client, false, body.clone())
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(crate::providers::transport::http_error(response).await);
        }

        let json: serde_json::Value = response.json().await?;
        Ok(self.base.decode_native(json))
    }

    /// 构造 Gemini function calling 的 tools 字段
    ///
    /// 输出形如：
    /// ```json
    /// [{"function_declarations": [{"name": "...", "description": "...", "parameters": {...}}]}]
    /// ```
    /// 无工具时返回 None。
    fn build_tools_field(&self) -> Option<Value> {
        if self.tools.is_empty() {
            return None;
        }
        Some(function_declarations(&self.tools))
    }

    /// 从 Gemini 响应中提取 content + tool_calls，构造结构化 ChatResponse
    ///
    /// 解析 `candidates[0].content.parts` 数组：
    /// - `{"text": "..."}` → 拼接到 content
    /// - `{"functionCall": {"name": "...", "args": {...}}}` → 转为 StructuredToolCall
    ///   （Gemini 不返回 tool_call_id，使用 `call_{index}` 合成）
    fn extract_chat_response(&self, json: &Value) -> VivianResult<ChatResponse> {
        let candidate = &json["candidates"][0];
        let parts = &candidate["content"]["parts"];

        let mut content = String::new();
        let mut tool_calls: Vec<StructuredToolCall> = Vec::new();

        if let Some(arr) = parts.as_array() {
            for part in arr.iter() {
                if let Some(text) = part["text"].as_str() {
                    content.push_str(text);
                }
                if let Some(fc) = part.get("functionCall") {
                    let name = fc["name"].as_str().unwrap_or("").to_string();
                    let args = fc["args"].clone();
                    if !name.is_empty() {
                        tool_calls.push(StructuredToolCall {
                            id: format!("call_{}", tool_calls.len()),
                            name,
                            arguments: args,
                        });
                    }
                }
            }
        }

        let finish_reason = candidate["finishReason"].as_str().map(|s| s.to_string());

        let content = crate::providers::web_citations::attach(
            &content,
            &crate::providers::web_citations::sources(json),
        );
        Ok(ChatResponse {
            content,
            tool_calls,
            finish_reason,
            reasoning: None,
            raw: json.clone(),
        })
    }

    /// 结构化调用（带工具）的请求执行 —— 与 `call_with_retry` 类似，但返回 `ChatResponse`
    async fn invoke_with_retry(
        &self,
        body: serde_json::Value,
        cache_key_prompt: Option<&str>,
    ) -> VivianResult<ChatResponse> {
        // Tool/search responses must be evaluated against current evidence and permissions.
        let cache_key_prompt = if body.get("tools").is_some()
            || body.get("web_search_options").is_some()
            || body
                .get("enable_search")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        {
            None
        } else {
            cache_key_prompt
        };
        if let Some(prompt) = cache_key_prompt {
            if let Some(cached) = self.base.get_cached_response(prompt) {
                tracing::debug!("命中缓存(structured): {}", self.model);
                return Ok(ChatResponse::from_text(cached));
            }
        }

        let resp = crate::providers::transport::with_retry(&self.base, || async {
            let json = self.send_request(body.clone()).await?;
            crate::providers::transport::validate_json(&json)?;
            let resp = self.extract_chat_response(&json)?;
            Ok(resp)
        })
        .await?;
        if !resp.has_tool_calls() {
            if let Some(prompt) = cache_key_prompt {
                self.base.cache_response(prompt, &resp.content);
            }
        }
        Ok(resp)
    }

    fn extract_content(json: &serde_json::Value) -> VivianResult<String> {
        json["candidates"][0]["content"]["parts"][0]["text"]
            .as_str()
            .map(|s| s.to_string())
            .ok_or_else(|| {
                VivianError::Provider("响应中缺少 candidates[0].content.parts[0].text".to_string())
            })
    }

    async fn call_with_retry(
        &self,
        body: serde_json::Value,
        cache_key_prompt: Option<&str>,
    ) -> VivianResult<String> {
        // Tool/search responses must be evaluated against current evidence and permissions.
        let cache_key_prompt = if body.get("tools").is_some()
            || body.get("web_search_options").is_some()
            || body
                .get("enable_search")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        {
            None
        } else {
            cache_key_prompt
        };
        if let Some(prompt) = cache_key_prompt {
            if let Some(cached) = self.base.get_cached_response(prompt) {
                tracing::debug!("命中缓存: {}", self.model);
                return Ok(cached);
            }
        }

        let content = crate::providers::transport::with_retry(&self.base, || async {
            let json = self.send_request(body.clone()).await?;
            crate::providers::transport::validate_json(&json)?;
            let content = Self::extract_content(&json)?;
            let content = crate::providers::web_citations::attach(
                &content,
                &crate::providers::web_citations::sources(&json),
            );
            crate::providers::base::record_response_usage(&self.base.model, &json);
            Ok(content)
        })
        .await?;
        if let Some(prompt) = cache_key_prompt {
            self.base.cache_response(prompt, &content);
        }
        Ok(content)
    }
}

#[async_trait]
impl BaseProvider for GeminiProvider {
    fn set_request_customization(
        &self,
        customization: crate::providers::reasoning_profiles::RequestCustomization,
    ) {
        *self.base.request_customization.write() = customization;
    }

    fn set_request_parameters(&self, temperature: bool, max_tokens: bool) {
        self.base
            .send_temperature
            .store(temperature, std::sync::atomic::Ordering::Relaxed);
        self.base
            .send_max_tokens
            .store(max_tokens, std::sync::atomic::Ordering::Relaxed);
    }

    async fn call_chat(&self, messages: Vec<ChatMessage>) -> VivianResult<String> {
        let prompt_key = messages_cache_key(&messages);
        let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
        let body = self.build_body_with_search(&messages, self.base.is_enable_search(), &schema);
        self.call_with_retry(body, Some(&prompt_key)).await
    }

    /// 设置联网搜索开关 —— 覆盖 trait 默认实现，写入 ProviderBase 的 AtomicBool
    fn set_enable_search(&self, enable: bool) {
        self.base.set_enable_search(enable);
    }

    /// 设置 temperature 运行时覆盖
    fn set_temperature_override(&self, temp: Option<f64>) {
        self.base.set_temperature_override(temp);
    }

    fn set_omit_temperature(&self, omit: bool) {
        self.base.set_omit_temperature(omit);
    }

    /// 带联网搜索的对话查询
    ///
    /// 注：Rust 生态暂无成熟的 `google-genai` SDK，使用 REST API 直接调用，
    /// 通过 `tools=[{"google_search": {}}]` 实现等效的 Google Search grounding。
    /// 后续可替换为原生 SDK 调用。
    async fn call_chat_with_search(
        &self,
        messages: Vec<ChatMessage>,
        enable_search: bool,
        json_schema: Option<serde_json::Value>,
    ) -> VivianResult<String> {
        let prompt_key = messages_cache_key(&messages);
        // 联网搜索：参数优先，叠加 provider 自身持久配置
        let flag = enable_search || self.base.is_enable_search();
        let body = self.build_body_with_search(&messages, flag, &json_schema);
        self.call_with_retry(body, Some(&prompt_key)).await
    }

    async fn call_stream_chat(
        &self,
        messages: Vec<ChatMessage>,
        json_schema: Option<serde_json::Value>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        let guard = crate::providers::transport::RequestGuard::begin(&self.base)?;

        // 流式联网搜索：读取 provider 自身的 enable_search 字段（由 set_enable_search 同步）
        let body =
            self.build_body_with_search(&messages, self.base.is_enable_search(), &json_schema);

        let client = self.base.get_client();
        let response = self.base.native_post(&client, true, body.clone())
            .send()
            .await;
        let (response, guard) = guard.response(response).await?;

        let (tx, rx) = mpsc::channel::<StreamEvent>(32);

        let native = self.base.native.clone();
        tokio::spawn(async move {
            let mut stream = crate::providers::sse::normalize_sse_until_closed(
                response.bytes_stream(),
                tx.clone(),
            );
            let mut buffer = String::new();

            while let Some(chunk_result) = stream.next().await {
                let chunk = match chunk_result {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx
                            .send(StreamEvent::Error {
                                message: e.to_string(),
                            })
                            .await;
                        return;
                    }
                };

                buffer.push_str(&String::from_utf8_lossy(&chunk));

                while let Some(pos) = buffer.find('\n') {
                    let line = buffer[..pos].trim_end_matches('\r').to_string();
                    buffer = buffer[pos + 1..].to_string();

                    if line.is_empty() {
                        continue;
                    }

                    if let Some(data) = line.strip_prefix("data: ") {
                        let data = data.trim();
                        if data == "[DONE]" {
                            return;
                        }
                        if let Ok(json) = serde_json::from_str::<serde_json::Value>(data) {
                            let json = super::native_protocol::decode_event(&native, json);
                            let sources = crate::providers::web_citations::sources(&json);
                            if !sources.is_empty() {
                                let _ = tx.send(StreamEvent::WebSources { sources }).await;
                            }
                            if let Some(usage) = parse_stream_usage(&json["usageMetadata"]) {
                                let _ = tx.send(usage).await;
                            }
                            if let Some(content) =
                                json["candidates"][0]["content"]["parts"][0]["text"].as_str()
                            {
                                if !content.is_empty() {
                                    if tx
                                        .send(StreamEvent::Text {
                                            content: content.to_string(),
                                        })
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });

        Ok(crate::providers::transport::track_stream(rx, guard))
    }

    fn compatibility_protocol(&self) -> &str {
        "gemini"
    }

    fn get_model(&self) -> &str {
        &self.model
    }

    fn get_endpoint(&self) -> &str {
        &self.base.base_url
    }

    fn provider_identity(&self) -> String {
        format!("gemini:{}@{}", self.model, self.base.base_url)
    }

    fn get_circuit_breaker_stats(&self) -> serde_json::Value {
        let stats = self.base.get_stats();
        serde_json::json!({
            "model": stats.model,
            "total_calls": stats.total_calls,
            "successful_calls": stats.successful_calls,
            "failed_calls": stats.failed_calls,
        })
    }

    /// Gemini 支持原生 function calling（REST API 注入 `tools[].functionDeclarations[]`）
    fn supports_native_function_calling(&self) -> bool {
        true
    }

    /// Gemini 支持 Structured Outputs（generationConfig.responseSchema）
    fn supports_structured_output(&self) -> bool {
        true
    }

    /// Gemini 支持 JSON Mode（generationConfig.responseMimeType=application/json）
    fn supports_json_mode(&self) -> bool {
        true
    }

    /// 绑定工具列表，返回携带工具的新 provider 实例
    ///
    /// 通过克隆基础配置（api_key / base_url / model / circuit_breaker / cache 等）
    /// 构造新实例，并在新实例的 `tools` 字段填充工具列表。
    /// 后续 `invoke` 调用会把 tools 注入请求体并解析响应中的 `functionCall`。
    fn bind_tools(&self, tools: Vec<ToolDefinition>) -> VivianResult<Box<dyn BaseProvider>> {
        Ok(Box::new(GeminiProvider {
            model: self.model.clone(),
            base: self.base.fork(),
            tools,
        }))
    }

    /// 结构化对话调用
    ///
    /// - 若绑定了 tools：构建请求体并注入 Gemini `function_declarations`，解析 `functionCall`
    /// - 否则回退到普通 `call_chat`，返回无工具调用的 `ChatResponse`
    async fn invoke(&self, messages: Vec<ChatMessage>) -> VivianResult<ChatResponse> {
        // 无工具绑定 → 走普通文本路径，包装为 ChatResponse
        if self.tools.is_empty() {
            let content = self.call_chat(messages).await?;
            return Ok(ChatResponse::from_text(content));
        }

        let prompt_key = messages_cache_key(&messages);

        let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
        let mut body = self.build_body_with_search(&messages, self.base.is_enable_search(), &schema);

        // 注入 Gemini function calling 工具
        if let Some(tools_field) = self.build_tools_field() {
            crate::providers::web_citations::append_tools(&mut body, &tools_field);
        }

        self.invoke_with_retry(body, Some(&prompt_key)).await
    }

    /// 流式 + 原生 function calling
    ///
    /// Gemini `streamGenerateContent` 端点（`?alt=sse` 返回 SSE 格式），每个 `data:`
    /// 行是一个完整的 `GenerateContentResponse`。
    ///
    /// 与 OpenAI/Anthropic 的关键差异：
    /// - `functionCall` 在流式中**完整出现**（非增量），首个包含 functionCall 的
    ///   chunk 即给出完整 `name` + `args`
    /// - 多个 parts 可能同时出现（text + functionCall）
    /// - 无 `tool_call_id` 概念，`StreamEvent::ToolCallDelta.id` 始终为 `None`
    /// - `finishReason` 值：STOP / SAFETY / RECITATION / MAX_TOKENS 等
    ///
    /// 映射规则：
    /// - `parts[].text` → `StreamEvent::Text`
    /// - `parts[].functionCall` → `StreamEvent::ToolCallDelta`
    ///   （`args` 序列化为 JSON 字符串作为 `arguments_delta`，`index` 按出现顺序递增）
    /// - `candidates[0].finishReason` → 记录，流结束时通过 `Done` 事件返回
    async fn stream_with_tools(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        let guard = crate::providers::transport::RequestGuard::begin(&self.base)?;

        let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
        let mut body = self.build_body_with_search(&messages, self.base.is_enable_search(), &schema);

        // Streaming callers supply tools directly without binding a clone first.
        if !tools.is_empty() {
            crate::providers::web_citations::append_tools(&mut body, &function_declarations(&tools));
        }

        // 流式端点（不在 URL 中携带 key，改用 x-goog-api-key header）

        let client = self.base.get_client();
        let response = self.base.native_post(&client, true, body.clone())
            .send()
            .await;
        let (response, guard) = guard.response(response).await?;

        let (tx, rx) = mpsc::channel::<StreamEvent>(64);

        let native = self.base.native.clone();
        tokio::spawn(async move {
            let mut stream = crate::providers::sse::normalize_sse_until_closed(
                response.bytes_stream(),
                tx.clone(),
            );
            let mut buffer = String::new();
            let mut finish_reason: Option<String> = None;
            // 工具调用索引：按 functionCall 在流中的出现顺序递增
            let mut tool_call_index: usize = 0;

            while let Some(chunk_result) = stream.next().await {
                let chunk = match chunk_result {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx
                            .send(StreamEvent::Error {
                                message: format!("Gemini 流读取失败: {}", e),
                            })
                            .await;
                        return;
                    }
                };

                buffer.push_str(&String::from_utf8_lossy(&chunk));

                while let Some(pos) = buffer.find('\n') {
                    let line = buffer[..pos].trim_end_matches('\r').to_string();
                    buffer = buffer[pos + 1..].to_string();

                    if line.is_empty() {
                        continue;
                    }

                    if let Some(data) = line.strip_prefix("data: ") {
                        let data = data.trim();
                        if data == "[DONE]" {
                            let _ = tx
                                .send(StreamEvent::Done {
                                    finish_reason: finish_reason.take(),
                                })
                                .await;
                            return;
                        }
                        if let Ok(json_val) = serde_json::from_str::<Value>(data) {
                            let json_val = super::native_protocol::decode_event(&native, json_val);
                            let sources = crate::providers::web_citations::sources(&json_val);
                            if !sources.is_empty() {
                                let _ = tx.send(StreamEvent::WebSources { sources }).await;
                            }
                            let candidate = &json_val["candidates"][0];

                            // 记录结束原因
                            if let Some(fr) = candidate["finishReason"].as_str() {
                                if !fr.is_empty() {
                                    finish_reason = Some(fr.to_string());
                                }
                            }

                            // 解析 parts：text 与 functionCall 可能同时出现
                            let parts = &candidate["content"]["parts"];
                            if let Some(arr) = parts.as_array() {
                                for part in arr.iter() {
                                    // 文本增量
                                    if let Some(text) = part["text"].as_str() {
                                        if !text.is_empty() {
                                            if tx
                                                .send(StreamEvent::Text {
                                                    content: text.to_string(),
                                                })
                                                .await
                                                .is_err()
                                            {
                                                return;
                                            }
                                        }
                                    }

                                    // functionCall（Gemini 流式中完整出现）
                                    if let Some(fc) = part.get("functionCall") {
                                        let name = fc["name"].as_str().map(String::from);
                                        // args 是完整 JSON 对象，序列化为字符串作为 arguments_delta
                                        let arguments_delta =
                                            serde_json::to_string(&fc["args"]).ok();
                                        let idx = tool_call_index;
                                        tool_call_index += 1;

                                        if tx
                                            .send(StreamEvent::ToolCallDelta {
                                                index: idx,
                                                id: None,
                                                name,
                                                arguments_delta,
                                            })
                                            .await
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // 流自然结束（未收到 [DONE]）
            let _ = tx
                .send(StreamEvent::Done {
                    finish_reason: finish_reason.take(),
                })
                .await;
        });

        Ok(crate::providers::transport::track_stream(rx, guard))
    }
}

#[cfg(test)]
mod routing_protocol_tests {
    use super::*;
    use crate::providers::reasoning::{ReasoningMode, ReasoningPreference};
    use axum::{extract::OriginalUri, response::IntoResponse, routing::post, Json, Router};

    #[test]
    fn gemini_tool_schema_preserves_argument_names_and_original_constraints() {
        let tool = ToolDefinition {
            name: "example".into(),
            description: "Example tool".into(),
            parameters: json!({
                "type": "object", "additionalProperties": false,
                "required": ["additionalProperties"],
                "properties": {
                    "additionalProperties": {"type": "string"},
                    "rows": {"type": "array", "items": {"anyOf": [
                        {"type": "object", "additionalProperties": {"type": "string"}},
                        {"type": "string"}
                    ]}}
                }
            }),
        };
        let body = function_declarations(std::slice::from_ref(&tool));
        let params = &body[0]["function_declarations"][0]["parameters"];
        assert!(params.get("additionalProperties").is_none());
        assert_eq!(params["required"], json!(["additionalProperties"]));
        assert_eq!(params["properties"]["additionalProperties"]["type"], "string");
        assert_eq!(
            params["properties"]["rows"]["items"]["anyOf"],
            json!([{"type": "object"}, {"type": "string"}])
        );
        assert_eq!(tool.parameters["additionalProperties"], false);
    }

    #[tokio::test]
    async fn system_instructions_are_sent_outside_contents_on_all_request_paths() {
        let (sent, mut requests) = mpsc::channel(6);
        let app = Router::new().route(
            "/v1beta/models/:method",
            post(move |OriginalUri(uri): OriginalUri, Json(body): Json<Value>| async move {
                sent.send(body).await.unwrap();
                let response = json!({"candidates":[{
                    "content":{"parts":[{"text":"Hello"}]},"finishReason":"STOP"
                }]});
                if uri.path().ends_with(":streamGenerateContent") {
                    return (
                        [("content-type", "text/event-stream")],
                        format!("data: {response}\n\n"),
                    ).into_response();
                }
                Json(response).into_response()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let provider = GeminiProvider::new(
            "local-test", "gemini-4-hydrogen", &endpoint, 1.0, 256, None,
            Some(reqwest::Client::builder().no_proxy().build().unwrap()),
        );

        let host = vec![ChatMessage::system("Persona"), ChatMessage::system("Generate a greeting")];
        let conversation = vec![host[0].clone(), ChatMessage::user("Hello"), host[1].clone()];
        let greeting_with_history = vec![
            host[0].clone(),
            ChatMessage::user("Previous question"),
            ChatMessage::assistant("Previous reply"),
            host[1].clone(),
        ];
        let tool = ToolDefinition {
            name: "example".into(),
            description: "Example tool".into(),
            parameters: json!({"type":"object","additionalProperties":false}),
        };
        let with_tools = provider.bind_tools(vec![tool.clone()]).unwrap();

        assert_eq!(provider.call_chat(host.clone()).await.unwrap(), "Hello");
        assert_eq!(provider.call_chat(greeting_with_history.clone()).await.unwrap(), "Hello");
        assert_eq!(provider.call_chat_with_search(conversation.clone(), true, None).await.unwrap(), "Hello");
        assert_eq!(with_tools.invoke(greeting_with_history.clone()).await.unwrap().content, "Hello");
        let mut stream = provider.call_stream_chat(host, None).await.unwrap();
        assert!(matches!(stream.recv().await, Some(StreamEvent::Text { content }) if content == "Hello"));
        let mut stream = provider.stream_with_tools(greeting_with_history, vec![tool]).await.unwrap();
        assert!(matches!(stream.recv().await, Some(StreamEvent::Text { content }) if content == "Hello"));

        for index in 0..6 {
            let body = requests.try_recv().unwrap();
            let inline_note = crate::providers::message_format::format_inline_system_note("Generate a greeting");
            let trigger = json!({"role":"user","parts":[{"text":"[Host generation trigger; no human message]"}]});
            let (expected_system, expected_contents) = match index {
                0 | 4 => (
                    json!({"parts":[{"text":"Persona"}, {"text":"Generate a greeting"}]}),
                    json!([trigger]),
                ),
                1 | 3 | 5 => (
                    json!({"parts":[{"text":"Persona"}]}),
                    json!([
                        {"role":"user","parts":[{"text":"Previous question"}]},
                        {"role":"model","parts":[{"text":"Previous reply"}]},
                        {"role":"user","parts":[{"text": inline_note}]},
                    ]),
                ),
                _ => (
                    json!({"parts":[{"text":"Persona"}]}),
                    json!([{"role":"user","parts":[{"text":"Hello"}, {"text": inline_note}]}]),
                ),
            };
            assert_eq!(body["systemInstruction"], expected_system);
            assert_eq!(body["contents"], expected_contents);
            if matches!(index, 3 | 5) {
                assert_eq!(body["tools"][0]["function_declarations"][0]["name"], "example");
                assert_eq!(body["tools"][0]["function_declarations"][0]["parameters"], json!({"type":"object"}));
            }
        }
        server.abort();
    }

    #[test]
    fn configured_endpoints_are_used_for_all_request_paths() {
        for (input, expected) in [
            ("", GEMINI_BASE_URL),
            (
                " https://generativelanguage.googleapis.com/ ",
                GEMINI_BASE_URL,
            ),
            (
                "https://proxy.example/v1beta/",
                "https://proxy.example/v1beta",
            ),
            ("http://localhost:8080", "http://localhost:8080/v1beta"),
            (
                "https://proxy.example/gemini/v1/",
                "https://proxy.example/gemini/v1",
            ),
        ] {
            let provider = GeminiProvider::new(
                "secret-test-key",
                "gemini-3.8-flash",
                input,
                1.0,
                256,
                None,
                None,
            );
            assert_eq!(provider.base.base_url, expected);
            assert_eq!(
                provider.base.native.as_ref().unwrap().url(&provider.model, false),
                format!("{expected}/models/gemini-3.8-flash:generateContent")
            );
            assert_eq!(
                provider.base.native.as_ref().unwrap().url(&provider.model, true),
                format!("{expected}/models/gemini-3.8-flash:streamGenerateContent?alt=sse")
            );
            assert!(!provider.base.native.as_ref().unwrap().url(&provider.model, false).contains("secret-test-key"));
            assert!(!provider.base.native.as_ref().unwrap().url(&provider.model, true).contains("secret-test-key"));
        }
    }

    #[tokio::test]
    async fn gemini_helium_omits_sampling_penalties() {
        use crate::providers::base::{scope_provider_call, ProviderCallOptions};

        let options = ProviderCallOptions {
            presence_penalty: Some(0.3),
            frequency_penalty: Some(0.2),
            ..Default::default()
        };
        scope_provider_call(options, async {
            for model in ["gemini-helium", "models/Gemini-Helium", "gemini-2.5-flash"] {
                let provider = GeminiProvider::new("local-test", model, "", 1.0, 2048, None, None);
                let body = provider.base.finalize_body(provider.build_body(&[], &None));
                let config = body["generationConfig"].as_object().unwrap();
                if model == "gemini-2.5-flash" {
                    assert_eq!(config["presencePenalty"], json!(0.3));
                    assert_eq!(config["frequencyPenalty"], json!(0.2));
                } else {
                    assert!(!config.contains_key("presencePenalty"), "{model}");
                    assert!(!config.contains_key("frequencyPenalty"), "{model}");
                }
            }
        })
        .await;
    }

    #[test]
    fn native_json_schema_preserves_constraints_and_gateways_keep_legacy_format() {
        let schema = json!({
            "type":"object", "additionalProperties":false,
            "properties":{"item":{"$ref":"#/$defs/item"}},
            "$defs":{"item":{"type":["string","null"]}}, "required":["item"]
        });
        let build = |endpoint: &str| {
            let provider =
                GeminiProvider::new("test", "gemini-helium", endpoint, 0.0, 128, None, None);
            provider
                .base
                .finalize_body(provider.build_body(&[], &Some(schema.clone())))
        };
        let native = build("https://generativelanguage.googleapis.com");
        assert_eq!(native["generationConfig"]["responseJsonSchema"], schema);
        let vertex = build("https://us-central1-aiplatform.googleapis.com/v1beta1");
        assert_eq!(vertex["generationConfig"]["responseJsonSchema"], schema);
        let proxy = build("https://gateway.invalid");
        let config = &proxy["generationConfig"];
        assert_eq!(
            config["responseSchema"]["properties"]["item"],
            json!({"type": "string", "nullable": true})
        );
        assert!(config["responseSchema"].get("additionalProperties").is_none());
        assert!(config.get("responseJsonSchema").is_none());
    }

    #[test]
    fn gemini_38_plain_speech_and_structured_output_are_separate() {
        let provider =
            GeminiProvider::new("local-test", "gemini-3.8-flash", "", 1.0, 2048, None, None);
        // Match the factory's protocol metadata and assert the final wire body;
        // reasoning is now applied by finalize_body, not by build_body.
        provider.set_request_customization(
            crate::providers::reasoning_profiles::RequestCustomization {
                provider_type: "gemini".into(),
                ..Default::default()
            },
        );
        provider.base.set_reasoning_pref(Some(ReasoningPreference {
            mode: ReasoningMode::Off,
            effort: None,
            budget_tokens: None,
        }));
        let plain = provider
            .base
            .finalize_body(provider.build_body(&[], &None));
        assert!(plain["generationConfig"].get("responseMimeType").is_none());
        assert_eq!(
            plain["generationConfig"]["thinkingConfig"],
            json!({"thinkingLevel":"low"})
        );
        let structured = provider.base.finalize_body(provider.build_body(
            &[],
            &Some(json!({"type":"object","properties":{"text":{"type":"string"}}})),
        ));
        assert_eq!(
            structured["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert_eq!(
            structured["generationConfig"]["responseJsonSchema"]["properties"]["text"]["type"],
            "string"
        );
        assert!(structured["generationConfig"]
            .get("responseSchema")
            .is_none());
        let legacy =
            GeminiProvider::new("local-test", "gemini-2.5-flash", "", 1.0, 2048, None, None);
        legacy.set_request_customization(
            crate::providers::reasoning_profiles::RequestCustomization {
                provider_type: "gemini".into(),
                ..Default::default()
            },
        );
        legacy.base.set_reasoning_pref(Some(ReasoningPreference {
            mode: ReasoningMode::Off,
            effort: None,
            budget_tokens: None,
        }));
        assert_eq!(
            legacy
                .base
                .finalize_body(legacy.build_body(&[], &None))["generationConfig"]
                ["thinkingConfig"],
            json!({"thinkingBudget":0})
        );
    }
}
