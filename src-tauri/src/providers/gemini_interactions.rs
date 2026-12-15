//! Gemini Interactions API 原生 Provider（`POST /v1/interactions`）
//!
//! 面向 Gemini 4（`gemini-4-hydrogen` / `gemini-4-neon` / `gemini-4-argon` / `gemini-4-carbon`）
//! 及 `gemini-3.5-flash-lite` 的新一代统一协议：
//! - 端点：`POST {base}/v1/interactions`（默认 `https://generativelanguage.googleapis.com/v1`）
//! - 鉴权：请求头 `x-goog-api-key` + `Api-Revision: 2026-05-20`
//! - 支持多轮对话、图片多模态输入、原生 Function Calling、Google Search grounding、
//!   JSON Schema 结构化输出及 SSE 流式事件（`step.start` / `step.delta` / `interaction.completed`）。

use std::collections::HashMap;

use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::error::{VivianError, VivianResult};
use crate::providers::base::{
    BaseProvider, ChatResponse, ProviderBase, StreamEvent, StructuredToolCall, ToolDefinition,
};
use crate::types::response::ChatMessage;
use crate::utils::messages_cache_key;

const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1";

pub struct GeminiInteractionsProvider {
    model: String,
    pub(super) base: ProviderBase,
    tools: Vec<ToolDefinition>,
}

impl GeminiInteractionsProvider {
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
                    super::native_protocol::Codec::GeminiInteractions, &base.base_url,
                )),
                proxy,
                client,
                ..base
            },
            tools: Vec::new(),
        }
    }

    fn normalize_endpoint(endpoint: &str) -> String {
        let trimmed = endpoint.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return DEFAULT_BASE_URL.to_string();
        }
        if let Some(prefix) = trimmed.strip_suffix("/interactions") {
            return prefix.to_string();
        }
        match reqwest::Url::parse(trimmed) {
            Ok(mut url) if url.path().is_empty() || url.path() == "/" => {
                url.set_path("/v1");
                url.to_string()
            }
            _ => trimmed.to_string(),
        }
    }

    fn extract_system_instruction(messages: &[ChatMessage]) -> Option<String> {
        let (leading, _) = crate::providers::message_format::split_leading_system(messages);
        let parts: Vec<&str> = leading
            .iter()
            .map(|m| m.content.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    }

    /// 将内部 `ChatMessage` 序列转换为 Interactions API 的 `input` steps 数组
    fn build_input_steps(messages: &[ChatMessage]) -> Vec<Value> {
        let mut tool_call_names: HashMap<String, String> = HashMap::new();
        for m in messages {
            if m.role == "assistant" {
                if let Some(tcs) = &m.tool_calls {
                    for tc in tcs {
                        tool_call_names.insert(tc.id.clone(), tc.name.clone());
                    }
                }
            }
        }

        let (_, timeline) = crate::providers::message_format::split_leading_system(messages);
        let mut steps = Vec::new();
        for m in timeline {
            if m.role == "system" {
                if !m.content.trim().is_empty() {
                    steps.push(json!({
                        "type": "user_input",
                        "content": [{ "type": "text", "text": crate::providers::message_format::format_inline_system_note(&m.content) }],
                    }));
                }
                continue;
            }
            if m.role == "tool" {
                let call_id = m.tool_call_id.clone().unwrap_or_default();
                let name = tool_call_names
                    .get(&call_id)
                    .cloned()
                    .unwrap_or_else(|| "tool".to_string());
                let result_val: Value = serde_json::from_str(&m.content)
                    .unwrap_or_else(|_| json!({ "output": m.content }));
                steps.push(json!({
                    "type": "function_result",
                    "call_id": call_id,
                    "name": name,
                    "result": result_val,
                }));
                continue;
            }

            if m.role == "assistant" {
                if !m.content.is_empty() {
                    steps.push(json!({
                        "type": "model_output",
                        "content": [{ "type": "text", "text": m.content }],
                    }));
                }
                if let Some(tcs) = &m.tool_calls {
                    for tc in tcs {
                        steps.push(json!({
                            "type": "function_call",
                            "id": tc.id,
                            "name": tc.name,
                            "arguments": match &tc.arguments {
                                Value::String(raw) => serde_json::from_str::<Value>(raw)
                                    .ok().filter(Value::is_object).unwrap_or_else(|| json!({})),
                                args if args.is_object() => args.clone(),
                                _ => json!({}),
                            },
                        }));
                    }
                }
                continue;
            }

            // user 消息（支持纯文本与 base64 / URL 图片）
            let mut content_blocks = Vec::new();
            if !m.content.is_empty() {
                content_blocks.push(json!({
                    "type": "text",
                    "text": m.content,
                }));
            }
            if let Some(images) = &m.images {
                for img in images {
                    if !img.data.is_empty() {
                        content_blocks.push(json!({
                            "type": "image",
                            "mime_type": img.media_type,
                            "data": img.data,
                        }));
                    } else if let Some(u) = &img.url {
                        content_blocks.push(json!({
                            "type": "image",
                            "mime_type": img.media_type,
                            "uri": u,
                        }));
                    }
                }
            }
            if !content_blocks.is_empty() {
                steps.push(json!({
                    "type": "user_input",
                    "content": content_blocks,
                }));
            }
        }
        steps
    }

    fn build_tools(tools: &[ToolDefinition], enable_search: bool) -> Vec<Value> {
        let mut out: Vec<Value> = tools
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
        if enable_search {
            out.push(json!({ "type": "google_search" }));
        }
        out
    }

    fn build_body(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        enable_search: bool,
        json_schema: &Option<Value>,
        stream: bool,
    ) -> Value {
        let model = self.model.trim().trim_start_matches("models/");
        let input_steps = Self::build_input_steps(messages);

        let mut body = json!({
            "model": model,
            "input": input_steps,
            "store": false,
        });

        if stream {
            body["stream"] = json!(true);
        }

        if let Some(sys) = Self::extract_system_instruction(messages) {
            body["system_instruction"] = json!(sys);
        }

        let model_lower = model.to_ascii_lowercase();
        let customization = self.base.request_customization.read();
        let deprecates_temperature = if customization.protocol_sampling.is_some()
            || customization.profile.as_ref().is_some_and(|p| p.sampling.is_some()) {
            customization.sampling().temperature_path.is_none()
        } else {
            model_lower.starts_with("gemini-4") || model_lower.starts_with("gemini-3.5-flash-lite")
        };
        drop(customization);

        let mut gen_cfg = json!({});
        if !deprecates_temperature
            && !self.base.should_omit_temperature()
            && self
                .base
                .send_temperature
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            gen_cfg["temperature"] = json!(self.base.effective_temperature());
        }
        if self
            .base
            .send_max_tokens
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            let max_tok = self.base.effective_max_tokens();
            if max_tok > 0 {
                gen_cfg["max_output_tokens"] = json!(max_tok);
            }
        }
        if gen_cfg.as_object().is_some_and(|m| !m.is_empty()) {
            body["generation_config"] = gen_cfg;
        }

        if let Some(schema) = json_schema {
            body["response_format"] = json!({
                "type": "json_schema",
                "schema": schema,
            });
        }

        let tool_list = Self::build_tools(tools, enable_search);
        if !tool_list.is_empty() {
            body["tools"] = json!(tool_list);
        }

        body
    }

    async fn send_request(&self, body: Value) -> VivianResult<Value> {
        let client = self.base.get_client();
        let response = self.base.native_post(&client, false, body)
            .send()
            .await
            .map_err(|e| {
                VivianError::Network(format!("Gemini Interactions 请求失败: {}", e.without_url()))
            })?;

        if !response.status().is_success() {
            return Err(crate::providers::transport::http_error(response).await);
        }
        let text = response
            .text()
            .await
            .map_err(|e| VivianError::Network(format!("读取 Gemini Interactions 响应失败: {e}")))?;
        serde_json::from_str(&text)
            .map(|json| self.base.decode_native(json))
            .map_err(|e| VivianError::Provider(format!("Gemini Interactions JSON 解析失败: {e}")))
    }

    fn extract_chat_response(json: &Value) -> VivianResult<ChatResponse> {
        let mut text_parts = Vec::new();
        let mut reasoning_parts = Vec::new();
        let mut tool_calls = Vec::new();

        if let Some(steps) = json.get("steps").and_then(|v| v.as_array()) {
            for (idx, step) in steps.iter().enumerate() {
                match step.get("type").and_then(|v| v.as_str()) {
                    Some("model_output") => {
                        if let Some(contents) = step.get("content").and_then(|v| v.as_array()) {
                            for item in contents {
                                if item.get("type").and_then(|v| v.as_str()) == Some("text") {
                                    if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                                        if !t.is_empty() {
                                            text_parts.push(t.to_string());
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Some("thought") => {
                        if let Some(summary) = step.get("summary").and_then(|v| v.as_str()) {
                            if !summary.is_empty() {
                                reasoning_parts.push(summary.to_string());
                            }
                        }
                    }
                    Some("function_call") => {
                        let id = step
                            .get("id")
                            .and_then(|v| v.as_str())
                            .map(String::from)
                            .unwrap_or_else(|| format!("call_{idx}"));
                        let name = step
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let arguments = match step.get("arguments") {
                            Some(Value::String(s)) => {
                                serde_json::from_str(s).unwrap_or_else(|_| json!({}))
                            }
                            Some(v) => v.clone(),
                            None => json!({}),
                        };
                        if !name.is_empty() {
                            tool_calls.push(StructuredToolCall {
                                id,
                                name,
                                arguments,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }

        let finish_reason = json
            .get("status")
            .and_then(|v| v.as_str())
            .map(String::from);
        let reasoning = if reasoning_parts.is_empty() {
            None
        } else {
            Some(reasoning_parts.join("\n"))
        };

        Ok(ChatResponse {
            content: text_parts.join(""),
            tool_calls,
            finish_reason,
            reasoning,
            raw: json.clone(),
        })
    }

    async fn start_stream(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
        json_schema: Option<Value>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        let guard = crate::providers::transport::RequestGuard::begin(&self.base)?;
        let body = self.build_body(
            &messages,
            &tools,
            self.base.is_enable_search(),
            &json_schema,
            true,
        );
        let client = self.base.get_client();
        let response = self.base.native_post(&client, true, body)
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
            let mut step_to_tool_idx: HashMap<usize, usize> = HashMap::new();
            let mut next_tool_idx: usize = 0;

            while let Some(chunk_result) = stream.next().await {
                let chunk = match chunk_result {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx
                            .send(StreamEvent::Error {
                                message: format!("Gemini Interactions 流读取失败: {e}"),
                            })
                            .await;
                        return;
                    }
                };
                buffer.push_str(&String::from_utf8_lossy(&chunk));

                while let Some(pos) = buffer.find('\n') {
                    let line = buffer[..pos].trim_end_matches('\r').to_string();
                    buffer = buffer[pos + 1..].to_string();

                    let Some(data) = line.strip_prefix("data: ") else {
                        continue;
                    };
                    let data = data.trim();
                    if data == "[DONE]" {
                        let _ = tx
                            .send(StreamEvent::Done {
                                finish_reason: finish_reason.take(),
                            })
                            .await;
                        return;
                    }
                    let Ok(ev) = serde_json::from_str::<Value>(data) else {
                        continue;
                    };
                    let ev = super::native_protocol::decode_event(&native, ev);
                    let ev_type = ev.get("event_type").and_then(|v| v.as_str()).unwrap_or("");
                    match ev_type {
                        "step.start" => {
                            let step = &ev["step"];
                            let step_type = step.get("type").and_then(|v| v.as_str());
                            if step_type == Some("model_output") {
                                if let Some(contents) =
                                    step.get("content").and_then(|v| v.as_array())
                                {
                                    for item in contents {
                                        if item.get("type").and_then(|v| v.as_str()) == Some("text")
                                        {
                                            if let Some(t) =
                                                item.get("text").and_then(|v| v.as_str())
                                            {
                                                if !t.is_empty()
                                                    && tx
                                                        .send(StreamEvent::Text {
                                                            content: t.to_string(),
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
                            } else if step_type == Some("function_call") {
                                let step_index = ev
                                    .get("index")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(next_tool_idx as u64)
                                    as usize;
                                let tool_idx = next_tool_idx;
                                next_tool_idx += 1;
                                step_to_tool_idx.insert(step_index, tool_idx);

                                let id = step.get("id").and_then(|v| v.as_str()).map(String::from);
                                let name =
                                    step.get("name").and_then(|v| v.as_str()).map(String::from);
                                let arguments_delta = step.get("arguments").and_then(|a| {
                                    if a.is_null() {
                                        None
                                    } else if let Some(s) = a.as_str() {
                                        Some(s.to_string())
                                    } else {
                                        serde_json::to_string(a).ok()
                                    }
                                });
                                if tx
                                    .send(StreamEvent::ToolCallDelta {
                                        index: tool_idx,
                                        id,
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
                        "step.delta" => {
                            let delta = &ev["delta"];
                            match delta.get("type").and_then(|v| v.as_str()) {
                                Some("text") => {
                                    if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                                        if !t.is_empty()
                                            && tx
                                                .send(StreamEvent::Text {
                                                    content: t.to_string(),
                                                })
                                                .await
                                                .is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                                Some("arguments") | Some("arguments_delta") => {
                                    let step_index =
                                        ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0)
                                            as usize;
                                    if let Some(&tool_idx) = step_to_tool_idx.get(&step_index) {
                                        let piece = delta
                                            .get("partial_arguments")
                                            .or_else(|| delta.get("arguments"))
                                            .and_then(|v| v.as_str())
                                            .map(String::from);
                                        if piece.is_some()
                                            && tx
                                                .send(StreamEvent::ToolCallDelta {
                                                    index: tool_idx,
                                                    id: None,
                                                    name: None,
                                                    arguments_delta: piece,
                                                })
                                                .await
                                                .is_err()
                                        {
                                            return;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        "interaction.completed" => {
                            finish_reason = ev
                                .pointer("/interaction/status")
                                .and_then(|v| v.as_str())
                                .map(String::from)
                                .or_else(|| Some("completed".to_string()));
                            if let Some(usage) = ev.pointer("/interaction/usage") {
                                let input_tokens = usage
                                    .get("total_input_tokens")
                                    .or_else(|| usage.get("input_tokens"))
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0);
                                let output_tokens = usage
                                    .get("total_output_tokens")
                                    .or_else(|| usage.get("output_tokens"))
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0);
                                if input_tokens > 0 || output_tokens > 0 {
                                    let _ = tx
                                        .send(StreamEvent::Usage {
                                            input_tokens,
                                            output_tokens,
                                            cache_read_tokens: 0,
                                            cache_write_tokens: 0,
                                        })
                                        .await;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }

            let _ = tx
                .send(StreamEvent::Done {
                    finish_reason: finish_reason.take(),
                })
                .await;
        });

        Ok(crate::providers::transport::track_stream(rx, guard))
    }
}

#[async_trait]
impl BaseProvider for GeminiInteractionsProvider {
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

    fn set_enable_search(&self, enable: bool) {
        self.base.set_enable_search(enable);
    }

    fn set_temperature_override(&self, temp: Option<f64>) {
        self.base.set_temperature_override(temp);
    }

    fn set_omit_temperature(&self, omit: bool) {
        self.base.set_omit_temperature(omit);
    }

    async fn call_chat(&self, messages: Vec<ChatMessage>) -> VivianResult<String> {
        let prompt_key = messages_cache_key(&messages);
        let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
        let body = self.build_body(
            &messages,
            &[],
            self.base.is_enable_search(),
            &schema,
            false,
        );
        let use_cache = body.get("tools").is_none();
        if use_cache {
            if let Some(cached) = self.base.get_cached_response(&prompt_key) {
                return Ok(cached);
            }
        }
        let resp = crate::providers::transport::with_retry(&self.base, || async {
            let json = self.send_request(body.clone()).await?;
            Self::extract_chat_response(&json)
        })
        .await?;
        if use_cache {
            self.base.cache_response(&prompt_key, &resp.content);
        }
        Ok(resp.content)
    }

    async fn call_chat_with_search(
        &self,
        messages: Vec<ChatMessage>,
        enable_search: bool,
        json_schema: Option<Value>,
    ) -> VivianResult<String> {
        let body = self.build_body(
            &messages,
            &[],
            enable_search || self.base.is_enable_search(),
            &json_schema,
            false,
        );
        let resp = crate::providers::transport::with_retry(&self.base, || async {
            let json = self.send_request(body.clone()).await?;
            Self::extract_chat_response(&json)
        })
        .await?;
        Ok(resp.content)
    }

    async fn call_stream_chat(
        &self,
        messages: Vec<ChatMessage>,
        json_schema: Option<Value>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        self.start_stream(messages, Vec::new(), json_schema).await
    }

    fn get_model(&self) -> &str {
        &self.model
    }

    fn get_endpoint(&self) -> &str {
        &self.base.base_url
    }

    fn provider_identity(&self) -> String {
        format!("gemini_interactions:{}@{}", self.model, self.base.base_url)
    }

    fn get_circuit_breaker_stats(&self) -> Value {
        let stats = self.base.get_stats();
        json!({
            "model": stats.model,
            "total_calls": stats.total_calls,
            "successful_calls": stats.successful_calls,
            "failed_calls": stats.failed_calls,
        })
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
        Ok(Box::new(GeminiInteractionsProvider {
            model: self.model.clone(),
            base: self.base.fork(),
            tools,
        }))
    }

    async fn invoke(&self, messages: Vec<ChatMessage>) -> VivianResult<ChatResponse> {
        if self.tools.is_empty() {
            let content = self.call_chat(messages).await?;
            return Ok(ChatResponse::from_text(content));
        }
        let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
        let body = self.build_body(
            &messages,
            &self.tools,
            self.base.is_enable_search(),
            &schema,
            false,
        );
        crate::providers::transport::with_retry(&self.base, || async {
            let json = self.send_request(body.clone()).await?;
            Self::extract_chat_response(&json)
        })
        .await
    }

    async fn stream_with_tools(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
        self.start_stream(messages, tools, schema).await
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn replay_encoded_arguments_as_object() {
        let msg = ChatMessage {
            role: "assistant".into(),
            tool_calls: Some(vec![crate::types::response::MessageToolCall {
                id: "c".into(), name: "search".into(),
                arguments: json!(r#"{"q":"abc"}"#),
            }]),
            ..Default::default()
        };
        let steps = GeminiInteractionsProvider::build_input_steps(&[msg]);
        assert_eq!(steps[0]["arguments"], json!({"q":"abc"}));
    }

    use super::*;

    #[test]
    fn normalize_endpoint_defaults_to_v1() {
        assert_eq!(
            GeminiInteractionsProvider::normalize_endpoint("https://generativelanguage.googleapis.com"),
            "https://generativelanguage.googleapis.com/v1"
        );
        assert_eq!(
            GeminiInteractionsProvider::normalize_endpoint("https://generativelanguage.googleapis.com/v1/interactions"),
            "https://generativelanguage.googleapis.com/v1"
        );
    }

    #[test]
    fn build_body_separates_system_and_builds_steps() {
        let p = GeminiInteractionsProvider::new(
            "test-key",
            "gemini-4-hydrogen",
            "https://generativelanguage.googleapis.com",
            0.7,
            2048,
            None,
            None,
        );
        let msgs = vec![
            ChatMessage {
                role: "system".to_string(),
                content: "You are Vivian.".to_string(),
                tool_calls: None,
                tool_call_id: None,
                images: None,
                ..Default::default()
            },
            ChatMessage {
                role: "user".to_string(),
                content: "Hi!".to_string(),
                tool_calls: None,
                tool_call_id: None,
                images: None,
                ..Default::default()
            },
        ];
        let body = p.build_body(&msgs, &[], true, &None, false);
        assert_eq!(body["model"], "gemini-4-hydrogen");
        assert_eq!(body["system_instruction"], "You are Vivian.");
        assert_eq!(body["input"][0]["type"], "user_input");
        assert_eq!(body["input"][0]["content"][0]["text"], "Hi!");
        assert_eq!(body["tools"][0]["type"], "google_search");
    }

    #[test]
    fn extract_chat_response_handles_text_thought_and_tool_calls() {
        let payload = json!({
            "status": "requires_action",
            "steps": [
                { "type": "thought", "summary": "Checking weather" },
                { "type": "model_output", "content": [{ "type": "text", "text": "Let me check." }] },
                { "type": "function_call", "id": "fc_1", "name": "get_weather", "arguments": { "city": "Tokyo" } }
            ]
        });
        let resp = GeminiInteractionsProvider::extract_chat_response(&payload).unwrap();
        assert_eq!(resp.content, "Let me check.");
        assert_eq!(resp.reasoning.as_deref(), Some("Checking weather"));
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].id, "fc_1");
        assert_eq!(resp.tool_calls[0].name, "get_weather");
        assert_eq!(resp.tool_calls[0].arguments["city"], "Tokyo");
    }
}
