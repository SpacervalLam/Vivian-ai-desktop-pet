//! OpenAI 官方 Responses API Provider
//!
//! 走 OpenAI 新一代 `/v1/responses` 端点（非传统 `/chat/completions`），
//! 面向 GPT-4o / o1 / o3 及之后版本的模型。核心能力：
//! - 顶层 `instructions` 参数传递框架规则（替代 system 消息回退）
//! - 扁平 tools schema（`name`/`description`/`parameters` 在顶层，非 `function` 嵌套）
//! - 原生支持 MCP (Model Context Protocol) 工具调用
//! - 流式 SSE 事件类型：`response.output_text.delta` / `response.function_call_arguments.delta`
//!   / `response.reasoning_summary_text.delta` / `response.completed`
//! - 多模态原生支持（图片/音频输入输出）
//! - tools=[{type: web_search}] 原生联网搜索
//!
//! 与 `OpenAiCompatProvider`（Chat Completions）的关键差异：
//! - endpoint：`{base_url}/responses`（非 `/chat/completions`）
//! - 请求体：`input` 数组（非 `messages`），`max_output_tokens`（非 `max_tokens`），
//!   顶层 `instructions`
//! - tools schema：扁平格式（`type`/`name`/`description`/`parameters` 均在顶层）
//! - 响应：`output[]` 数组，按 `type` 区分 `message` / `reasoning` / `function_call`
//! - 流式：按 SSE 事件 `type` 字段路由（`response.output_text.delta` 等）
//!
//! 状态化多轮设计:Vivian 已有完整记忆架构(MemoryManager + TimeStampedMemory +
//! ConsolidationPipeline),Brain 每轮传完整 messages,不依赖服务端 Conversation State,
//! 避免双 Context 问题。因此本 provider 不使用 `previous_response_id` 字段,
//! Responses API 当 Stateless 接口用。

use std::collections::HashMap;
use std::time::Instant;

use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::config::manager::ProviderConfig;
use crate::error::{VivianError, VivianResult};
use crate::network::http_client::get_global_client;
use crate::providers::base::{
    parse_stream_usage, scope_provider_call, BaseProvider, ChatResponse, ProviderBase,
    ProviderCallOptions, StreamEvent, StructuredToolCall, ToolDefinition,
};
use crate::providers::thinking_stripper::{strip_thinking_segments, ThinkingStreamStripper};
use crate::types::response::ChatMessage;

const CONNECT_TIMEOUT_SECS: u64 = 10;

/// OpenAI 官方 Responses API Provider
pub struct OpenAiResponsesProvider {
    base: ProviderBase,
    tools: Vec<ToolDefinition>,
    instructions: Option<String>,
    client: Option<reqwest::Client>,
}

#[cfg(test)]
mod request_search_tests {
    use super::*;

    #[test]
    fn cache_prefix_has_an_explicit_breakpoint_on_supported_openai_responses() {
        for (endpoint, model, supported) in [
            ("https://api.openai.com/v1", "gpt-5.6", true),
            ("https://api.openai.com/v1", "gpt-6.2-sol", true),
            ("https://api.openai.com/v1", "gpt-5.5", false),
            ("https://proxy.example/v1", "gpt-5.6", false),
        ] {
            let provider = OpenAiResponsesProvider::new(
                &ProviderConfig { base_url: endpoint.into(), model: model.into(), api_key: "test".into() },
                0.7, 256, None, None,
            ).with_instructions(Some("framework".into()));
            let request = |recall| provider.build_request_body(&[
                ChatMessage::system("route contract"),
                ChatMessage::cacheable_system("character card"),
                ChatMessage::user("old question"),
                ChatMessage::assistant("old answer"),
                ChatMessage::system(recall),
                ChatMessage::user("latest question"),
            ], &None);
            let first = request("recall one");
            let second = request("recall two");
            let recall_index = if supported { 3 } else { 4 };
            assert_eq!(first["input"].as_array().unwrap()[..recall_index],
                second["input"].as_array().unwrap()[..recall_index]);
            assert_ne!(first["input"][recall_index], second["input"][recall_index]);
            if supported {
                assert_eq!(first["input"][0], json!({"role": "developer", "content": [
                    {"type": "input_text", "text": "framework"},
                    {"type": "input_text", "text": "route contract"},
                    {"type": "input_text", "text": "character card", "prompt_cache_breakpoint": {"mode": "explicit"}},
                ]}));
                assert!(first.get("instructions").is_none());
                assert!(first.get("prompt_cache_options").is_none());
            } else {
                assert_eq!(first["input"][1], json!({"role": "system", "content": "character card"}));
                assert_eq!(first["instructions"], "framework");
            }
        }
    }

    #[tokio::test]
    async fn request_scoped_search_is_wired_without_replacing_function_tools() {
        let provider = OpenAiResponsesProvider::new(
            &crate::config::manager::ProviderConfig {
                base_url: "https://example.test/v1".into(),
                api_key: "test-key".into(),
                model: "test-model".into(),
            },
            0.7,
            100,
            None,
            None,
        );
        assert!(provider
            .build_request_body(&[], &None)
            .get("tools")
            .is_none());
        scope_provider_call(
            ProviderCallOptions {
                enable_search: Some(true),
                ..Default::default()
            },
            async {
                let mut body = provider.build_request_body(&[], &None);
                crate::providers::web_citations::append_tools(
                    &mut body,
                    &json!([{"type":"function","name":"read_file","parameters":{"type":"object"}}]),
                );
                assert_eq!(body["tools"][0]["type"], "web_search");
                assert_eq!(body["tools"][1]["name"], "read_file");
                assert_eq!(body["include"], json!(["web_search_call.action.sources"]));
            },
        )
        .await;
        assert!(provider
            .build_request_body(&[], &None)
            .get("tools")
            .is_none());
    }
}

impl OpenAiResponsesProvider {
    pub fn new(
        config: &ProviderConfig,
        temperature: f64,
        max_tokens: u32,
        proxy: Option<String>,
        client: Option<reqwest::Client>,
    ) -> Self {
        let base = ProviderBase::new(
            config.api_key.clone(),
            config.base_url.clone(),
            config.model.clone(),
            temperature,
            max_tokens,
        );
        Self {
            base: ProviderBase {
                proxy,
                client: client.clone(),
                ..base
            },
            tools: Vec::new(),
            instructions: None,
            client,
        }
    }

    pub fn with_instructions(mut self, instructions: Option<String>) -> Self {
        self.instructions = instructions;
        self
    }

    fn endpoint(&self) -> String {
        crate::providers::transport::api_endpoint(&self.base.base_url, "responses", None)
    }

    fn get_client(&self) -> reqwest::Client {
        self.client.clone().unwrap_or_else(get_global_client)
    }

    /// 把 ChatMessage 数组转为 Responses API 的 `input` 数组
    fn build_input_from_chat(messages: &[ChatMessage]) -> Vec<Value> {
        crate::providers::message_format::responses_input(messages)
    }

    fn build_tools_field(&self) -> Option<Value> {
        if self.tools.is_empty() {
            return None;
        }
        let arr: Vec<Value> = self
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                })
            })
            .collect();
        Some(Value::Array(arr))
    }

    /// 按需注入 OpenAI Responses API 的原生联网搜索字段。
    ///
    /// 所有文本/工具、流式/非流式请求都经由 build_request_body；
    /// 追加搜索工具后，外部函数工具仍由 append_tools 合并。
    fn inject_search_fields(&self, body: &mut Value) {
        if self.base.is_enable_search() {
            if !body["tools"].is_array() {
                body["tools"] = json!([]);
            }
            body["tools"]
                .as_array_mut()
                .expect("array")
                .push(json!({"type":"web_search"}));
            body["include"] = json!(["web_search_call.action.sources"]);
        }
    }

    fn supports_explicit_prompt_cache(&self) -> bool {
        let official_endpoint = reqwest::Url::parse(&self.base.base_url)
            .is_ok_and(|url| url.scheme() == "https" && url.host_str() == Some("api.openai.com"));
        let version = self.base.model.strip_prefix("gpt-")
            .and_then(|model| model.split('-').next())
            .and_then(|version| version.split_once('.'))
            .and_then(|(major, minor)| Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?)));
        official_endpoint && version.is_some_and(|version| version >= (5, 6))
    }

    fn build_request_body(
        &self,
        messages: &[ChatMessage],
        json_schema: &Option<serde_json::Value>,
    ) -> Value {
        let mut input = Self::build_input_from_chat(messages);
        let mut instructions = crate::providers::base::effective_instructions(&self.instructions);
        let boundary = messages.iter().take_while(|message| message.role == "system")
            .position(|message| message.prompt_cache_boundary);
        if let Some(boundary) = boundary.filter(|_| self.supports_explicit_prompt_cache()) {
            let mut content = Vec::new();
            if let Some(framework) = instructions.take() {
                content.push(json!({"type": "input_text", "text": framework}));
            }
            content.extend(messages[..boundary].iter()
                .map(|message| json!({"type": "input_text", "text": message.content})));
            content.push(json!({
                "type": "input_text", "text": messages[boundary].content,
                "prompt_cache_breakpoint": {"mode": "explicit"},
            }));
            input.splice(..=boundary, [json!({"role": "developer", "content": content})]);
        }
        let mut body = json!({
            "model": self.base.model,
            "input": input,
            "temperature": self.base.effective_temperature(),
            "max_output_tokens": self.base.effective_max_tokens(),
        });
        // 工作智能体模式：省略 temperature（服务端默认）
        self.base.strip_temperature(&mut body);
        if let Some(instructions) = instructions {
            body["instructions"] = json!(instructions);
        }
        // Structured Outputs: 把 schema 注入 text.format
        // OpenAI Responses API 通过 text.format.type=json_schema 约束输出
        if let Some(schema) = json_schema {
            body["text"] = json!({
                "format": {
                    "type": "json_schema",
                    "name": "vivian_response",
                    "schema": schema,
                    "strict": true
                }
            });
        }
        // Reasoning fields are applied once by the final request adapter.
        self.inject_search_fields(&mut body);
        body
    }

    async fn send_request(&self, body: Value) -> VivianResult<Value> {
        let started = Instant::now();
        let client = self.get_client();
        let response = crate::providers::transport::budgeted_request(client.post(&self.endpoint()))
            .bearer_auth(&self.base.api_key)
            .header("OpenAI-Beta", "responses=1")
            .json(&self.base.finalize_body(body.clone()))
            .send()
            .await;

        let response = match response {
            Ok(r) => r,
            Err(e) => {
                let elapsed = started.elapsed();
                let phase = if e.is_connect() {
                    "connect"
                } else if e.is_timeout() {
                    if elapsed.as_secs() < CONNECT_TIMEOUT_SECS {
                        "connect-timeout"
                    } else {
                        "read-timeout"
                    }
                } else if e.is_decode() {
                    "body-decode"
                } else if e.is_body() {
                    "body-error"
                } else {
                    "other"
                };
                tracing::warn!(
                    "[send_request] {} 网络失败 phase={} elapsed={:.2}s err={}",
                    self.base.model,
                    phase,
                    elapsed.as_secs_f64(),
                    e
                );
                return Err(VivianError::Network(format!("网络请求失败: {e}")));
            }
        };

        if !response.status().is_success() {
            return Err(crate::providers::transport::http_error(response).await);
        }

        response
            .json::<Value>()
            .await
            .map_err(|e| VivianError::Provider(format!("响应 JSON 解析失败: {}", e)))
    }

    async fn call_with_retry(&self, body: Value) -> VivianResult<Value> {
        crate::providers::transport::with_retry(&self.base, || async {
            let json = self.send_request(body.clone()).await?;
            crate::providers::transport::validate_json(&json)?;
            Ok(json)
        })
        .await
    }

    fn extract_responses_response(json: &Value) -> VivianResult<ChatResponse> {
        let status = json["status"].as_str().unwrap_or("");
        if status == "failed" || status == "incomplete" {
            let err_msg = json["error"]["message"]
                .as_str()
                .unwrap_or("Responses API 返回失败状态");
            return Err(VivianError::Provider(format!(
                "Responses API 状态={}: {}",
                status, err_msg
            )));
        }

        let mut content = String::new();
        let mut reasoning_parts: Vec<String> = Vec::new();
        let mut tool_calls: Vec<StructuredToolCall> = Vec::new();
        let mut finish_reason: Option<String> = None;

        if let Some(output) = json["output"].as_array() {
            for item in output {
                let item_type = item["type"].as_str().unwrap_or("");
                match item_type {
                    "message" => {
                        if let Some(content_arr) = item["content"].as_array() {
                            for c in content_arr {
                                if c["type"].as_str() == Some("output_text") {
                                    if let Some(text) = c["text"].as_str() {
                                        content.push_str(text);
                                    }
                                }
                            }
                        }
                    }
                    "reasoning" => {
                        if let Some(summary) = item["summary"].as_array() {
                            for s in summary {
                                if s["type"].as_str() == Some("summary_text") {
                                    if let Some(text) = s["text"].as_str() {
                                        reasoning_parts.push(text.to_string());
                                    }
                                }
                            }
                        }
                    }
                    "function_call" => {
                        let call_id = item["call_id"].as_str().unwrap_or("").to_string();
                        let name = item["name"].as_str().unwrap_or("").to_string();
                        let args_str = item["arguments"].as_str().unwrap_or("{}");
                        let arguments = serde_json::from_str(args_str)
                            .unwrap_or(Value::Object(serde_json::Map::new()));
                        if !name.is_empty() {
                            tool_calls.push(StructuredToolCall {
                                id: call_id,
                                name,
                                arguments,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }

        if !tool_calls.is_empty() {
            finish_reason = Some("tool_calls".to_string());
        } else if status == "completed" {
            finish_reason = Some("stop".to_string());
        }

        let content = strip_thinking_segments(&content).to_string();
        let reasoning = if reasoning_parts.is_empty() {
            None
        } else {
            Some(reasoning_parts.join(""))
        };

        let content = crate::providers::web_citations::attach(
            &content,
            &crate::providers::web_citations::sources(json),
        );
        Ok(ChatResponse {
            content,
            tool_calls,
            finish_reason,
            reasoning,
            raw: json.clone(),
        })
    }

    fn extract_text_response(json: &Value) -> VivianResult<String> {
        let resp = Self::extract_responses_response(json)?;
        Ok(resp.content)
    }
}

#[async_trait]
impl BaseProvider for OpenAiResponsesProvider {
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
        crate::persona::prompt_render::check_messages_for_leaks(
            &messages,
            &format!("call_chat model={}", self.base.model),
        );
        let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
        let body = self.build_request_body(&messages, &schema);
        let json = self.call_with_retry(body).await?;
        crate::providers::base::record_response_usage(&self.base.model, &json);
        Self::extract_text_response(&json)
    }

    async fn call_stream_chat(
        &self,
        messages: Vec<ChatMessage>,
        json_schema: Option<serde_json::Value>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        let mut body = self.build_request_body(&messages, &json_schema);
        body["stream"] = json!(true);

        let guard = crate::providers::transport::RequestGuard::begin(&self.base)?;
        let client = self.get_client();
        let response = crate::providers::transport::budgeted_request(client.post(&self.endpoint()))
            .bearer_auth(&self.base.api_key)
            .header("OpenAI-Beta", "responses=1")
            .json(&self.base.finalize_body(body.clone()))
            .send()
            .await;
        let (response, guard) = guard.response(response).await?;

        let (tx, rx) = mpsc::channel::<StreamEvent>(64);

        tokio::spawn(async move {
            let mut stream = crate::providers::sse::normalize_sse_until_closed(
                response.bytes_stream(),
                tx.clone(),
            );
            let mut buffer = String::new();
            let mut stripper = ThinkingStreamStripper::new();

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
                            let residual = stripper.flush();
                            if !residual.is_empty() {
                                let _ = tx.send(StreamEvent::Text { content: residual }).await;
                            }
                            return;
                        }
                        if let Ok(json_val) = serde_json::from_str::<Value>(data) {
                            let sources = crate::providers::web_citations::sources(&json_val);
                            if !sources.is_empty() {
                                let _ = tx.send(StreamEvent::WebSources { sources }).await;
                            }
                            if let Some(usage) = parse_stream_usage(&json_val["response"]["usage"])
                            {
                                let _ = tx.send(usage).await;
                            }
                            let event_type = json_val["type"].as_str().unwrap_or("");
                            match event_type {
                                "response.output_text.delta" => {
                                    if let Some(delta) = json_val["delta"].as_str() {
                                        let out = stripper.feed(delta);
                                        if !out.is_empty() {
                                            if tx
                                                .send(StreamEvent::Text { content: out })
                                                .await
                                                .is_err()
                                            {
                                                return;
                                            }
                                        }
                                    }
                                }
                                "response.completed" => {
                                    let residual = stripper.flush();
                                    if !residual.is_empty() {
                                        let _ =
                                            tx.send(StreamEvent::Text { content: residual }).await;
                                    }
                                    return;
                                }
                                "response.failed" => {
                                    let msg = json_val["response"]["error"]["message"]
                                        .as_str()
                                        .unwrap_or("Responses API 流式失败");
                                    let _ = tx
                                        .send(StreamEvent::Error {
                                            message: msg.to_string(),
                                        })
                                        .await;
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            let residual = stripper.flush();
            if !residual.is_empty() {
                let _ = tx.send(StreamEvent::Text { content: residual }).await;
            }
        });

        Ok(crate::providers::transport::track_stream(rx, guard))
    }

    fn get_model(&self) -> &str {
        &self.base.model
    }

    fn get_endpoint(&self) -> &str {
        &self.base.base_url
    }

    fn provider_identity(&self) -> String {
        format!(
            "openai_responses:{}@{}",
            self.base.model, self.base.base_url
        )
    }

    fn get_circuit_breaker_stats(&self) -> Value {
        let stats = self.base.get_stats();
        serde_json::to_value(stats).unwrap_or(Value::Null)
    }

    fn set_enable_search(&self, enable: bool) {
        self.base.set_enable_search(enable);
    }

    fn set_temperature_override(&self, temp: Option<f64>) {
        self.base.set_temperature_override(temp);
    }

    fn set_omit_temperature(&self, omit: bool) {
        self.base.set_omit_temperature(omit);
    }

    fn supports_native_function_calling(&self) -> bool {
        true
    }

    fn supports_structured_output(&self) -> bool {
        true
    }

    fn supports_json_mode(&self) -> bool {
        true
    }

    fn bind_tools(&self, tools: Vec<ToolDefinition>) -> VivianResult<Box<dyn BaseProvider>> {
        Ok(Box::new(OpenAiResponsesProvider {
            base: self.base.fork(),
            tools,
            instructions: self.instructions.clone(),
            client: self.client.clone(),
        }))
    }

    async fn invoke(&self, messages: Vec<ChatMessage>) -> VivianResult<ChatResponse> {
        if self.tools.is_empty() {
            let content = self.call_chat(messages).await?;
            return Ok(ChatResponse::from_text(content));
        }

        let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
        let mut body = self.build_request_body(&messages, &schema);
        if let Some(tools_field) = self.build_tools_field() {
            crate::providers::web_citations::append_tools(&mut body, &tools_field);
            body["tool_choice"] = json!("auto");
        }

        let json = self.call_with_retry(body).await?;
        let resp = Self::extract_responses_response(&json)?;
        Ok(resp)
    }

    async fn stream_with_tools(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        crate::persona::prompt_render::check_messages_for_leaks(
            &messages,
            &format!("stream_with_tools model={}", self.base.model),
        );
        let guard = crate::providers::transport::RequestGuard::begin(&self.base)?;

        let tools_field: Value = if tools.is_empty() {
            Value::Array(vec![])
        } else {
            let arr: Vec<Value> = tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    })
                })
                .collect();
            Value::Array(arr)
        };

        let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
        let mut body = self.build_request_body(&messages, &schema);
        body["stream"] = json!(true);
        if !tools_field.as_array().map(|a| a.is_empty()).unwrap_or(true) {
            crate::providers::web_citations::append_tools(&mut body, &tools_field);
            body["tool_choice"] = json!("auto");
        }

        let client = self.get_client();
        let response = crate::providers::transport::budgeted_request(client.post(&self.endpoint()))
            .bearer_auth(&self.base.api_key)
            .header("OpenAI-Beta", "responses=1")
            .json(&self.base.finalize_body(body.clone()))
            .send()
            .await;
        let (response, guard) = guard.response(response).await?;

        let (tx, rx) = mpsc::channel::<StreamEvent>(64);

        tokio::spawn(async move {
            let mut stream = crate::providers::sse::normalize_sse_until_closed(
                response.bytes_stream(),
                tx.clone(),
            );
            let mut buffer = String::new();
            let mut finish_reason: Option<String> = None;
            let mut stripper = ThinkingStreamStripper::new();

            let mut tool_calls: HashMap<usize, (Option<String>, Option<String>, String)> =
                HashMap::new();

            while let Some(chunk_result) = stream.next().await {
                let chunk = match chunk_result {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx
                            .send(StreamEvent::Error {
                                message: format!("流读取失败: {}", e),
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
                            let sources = crate::providers::web_citations::sources(&json_val);
                            if !sources.is_empty() {
                                let _ = tx.send(StreamEvent::WebSources { sources }).await;
                            }
                            let event_type = json_val["type"].as_str().unwrap_or("");
                            match event_type {
                                "response.output_text.delta" => {
                                    if let Some(delta) = json_val["delta"].as_str() {
                                        let out = stripper.feed(delta);
                                        if !out.is_empty() {
                                            if tx
                                                .send(StreamEvent::Text { content: out })
                                                .await
                                                .is_err()
                                            {
                                                return;
                                            }
                                        }
                                    }
                                }
                                "response.reasoning_summary_text.delta" => {
                                    if let Some(delta) = json_val["delta"].as_str() {
                                        if !delta.is_empty()
                                            && tx
                                                .send(StreamEvent::Thinking {
                                                    content: delta.to_string(),
                                                })
                                                .await
                                                .is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                                "response.output_item.added" => {
                                    let item = &json_val["item"];
                                    if item["type"].as_str() == Some("function_call") {
                                        let output_index =
                                            json_val["output_index"].as_u64().unwrap_or(0) as usize;
                                        let call_id = item["call_id"].as_str().map(String::from);
                                        let name = item["name"].as_str().map(String::from);
                                        let entry = tool_calls.entry(output_index).or_insert((
                                            None,
                                            None,
                                            String::new(),
                                        ));
                                        if call_id.is_some() {
                                            entry.0 = call_id;
                                        }
                                        if name.is_some() {
                                            entry.1 = name;
                                        }
                                        if tx
                                            .send(StreamEvent::ToolCallDelta {
                                                index: output_index,
                                                id: entry.0.clone(),
                                                name: entry.1.clone(),
                                                arguments_delta: None,
                                            })
                                            .await
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                                "response.function_call_arguments.delta" => {
                                    let output_index =
                                        json_val["output_index"].as_u64().unwrap_or(0) as usize;
                                    if let Some(delta) = json_val["delta"].as_str() {
                                        let entry = tool_calls.entry(output_index).or_insert((
                                            None,
                                            None,
                                            String::new(),
                                        ));
                                        entry.2.push_str(delta);
                                        if tx
                                            .send(StreamEvent::ToolCallDelta {
                                                index: output_index,
                                                id: None,
                                                name: None,
                                                arguments_delta: Some(delta.to_string()),
                                            })
                                            .await
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                                "response.completed" => {
                                    let status =
                                        json_val["response"]["status"].as_str().unwrap_or("");
                                    if status == "completed" {
                                        finish_reason = if !tool_calls.is_empty() {
                                            Some("tool_calls".to_string())
                                        } else {
                                            Some("stop".to_string())
                                        };
                                    }
                                    let residual = stripper.flush();
                                    if !residual.is_empty() {
                                        let _ =
                                            tx.send(StreamEvent::Text { content: residual }).await;
                                    }
                                    let _ = tx
                                        .send(StreamEvent::Done {
                                            finish_reason: finish_reason.take(),
                                        })
                                        .await;
                                    return;
                                }
                                "response.failed" => {
                                    let msg = json_val["response"]["error"]["message"]
                                        .as_str()
                                        .unwrap_or("Responses API 流式失败");
                                    let _ = tx
                                        .send(StreamEvent::Error {
                                            message: msg.to_string(),
                                        })
                                        .await;
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }

            let residual = stripper.flush();
            if !residual.is_empty() {
                let _ = tx.send(StreamEvent::Text { content: residual }).await;
            }
            let _ = tx
                .send(StreamEvent::Done {
                    finish_reason: finish_reason.take(),
                })
                .await;
        });

        Ok(crate::providers::transport::track_stream(rx, guard))
    }

    async fn call_chat_with_search(
        &self,
        messages: Vec<ChatMessage>,
        enable_search: bool,
        json_schema: Option<serde_json::Value>,
    ) -> VivianResult<String> {
        scope_provider_call(
            ProviderCallOptions {
                enable_search: Some(enable_search),
                json_schema: json_schema.clone().map(std::sync::Arc::new),
                ..ProviderCallOptions::default()
            },
            async {
                let body = self.build_request_body(&messages, &json_schema);
                let json = self.call_with_retry(body).await?;
                crate::providers::base::record_response_usage(&self.base.model, &json);
                Self::extract_text_response(&json)
            },
        )
        .await
    }
}
