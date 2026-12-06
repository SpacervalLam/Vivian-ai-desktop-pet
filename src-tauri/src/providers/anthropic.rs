use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::error::{VivianError, VivianResult};
use crate::providers::base::{
    BaseProvider, ChatResponse, ProviderBase, StreamEvent, StructuredToolCall, ToolDefinition,
};
use crate::providers::openai_compat::CacheStrategy;
use crate::types::response::ChatMessage;
use crate::utils::messages_cache_key;

const ANTHROPIC_API_VERSION: &str = "2023-06-01";

/// Anthropic Claude 原生 Messages API Provider
///
/// 与 OpenAI 兼容接口的差异：
/// - 鉴权头：`x-api-key`（非 Bearer）
/// - 必须带 `anthropic-version` 头（如 2023-06-01）
/// - 端点：`{base_url}/v1/messages`（base_url 默认 https://api.anthropic.com）
/// - 请求体：`system` 单独字段；`messages` 中 user/assistant 交替；`max_tokens` 必填
/// - 响应：`content` 为数组，每个元素 `{type, text}`；`stop_reason` 而非 `finish_reason`
pub struct AnthropicProvider {
    base: ProviderBase,
    /// 已绑定的工具列表（原生 function calling 路径使用）
    ///
    /// `bind_tools` 返回的新实例会填充此字段；后续 `invoke` 调用会把
    /// 它注入请求体的 `tools` 字段（Anthropic 格式：`input_schema`），
    /// 并解析响应 content 数组中的 `tool_use` 块。
    tools: Vec<ToolDefinition>,
    /// 提示缓存策略
    cache_strategy: CacheStrategy,
    /// 模型级别预设（通过 system 字段传递）
    ///
    /// 适用于 Claude 的 `system` 参数，将框架规则一次性设置，
    /// 不在每次请求中重复传输，减少 token 开销。
    instructions: Option<String>,
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn cache_prefix_is_shared_between_first_turn_history_and_host_events() {
        let provider = AnthropicProvider::new(
            &crate::config::manager::ProviderConfig {
                base_url: "https://api.anthropic.com".into(),
                api_key: "test-key".into(),
                model: "claude-sonnet".into(),
            },
            0.7, 256, None, None,
        )
        .with_instructions(Some("framework".into()));
        let mut cached_block = None;
        for (history, turn, streaming) in [
            (vec![], ChatMessage::user("first real question"), false),
            (vec![ChatMessage::user("old question"), ChatMessage::assistant("old answer")],
                ChatMessage::user("next question"), true),
            (vec![], ChatMessage::system("host event"), true),
        ] {
            let mut messages = vec![ChatMessage::cacheable_system("character card")];
            messages.extend(history);
            let recall = format!("recall for {}", turn.content);
            messages.push(ChatMessage::system(&recall));
            messages.push(turn);
            let body = provider.build_body(&messages, streaming);
            assert_eq!(body["system"][1], json!({"type": "text", "text": recall}));
            if let Some(expected) = &cached_block {
                assert_eq!(&body["system"][0], expected);
            } else {
                assert_eq!(body["system"][0], json!({
                    "type": "text", "text": "framework\n\ncharacter card",
                    "cache_control": {"type": "ephemeral"},
                }));
                cached_block = Some(body["system"][0].clone());
            }
            assert_eq!(body["messages"][0]["role"], "user");
        }
    }
}

impl AnthropicProvider {
    pub fn new(
        config: &crate::config::manager::ProviderConfig,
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
                client,
                ..base
            },
            tools: Vec::new(),
            cache_strategy: CacheStrategy::Auto,
            instructions: None,
        }
    }

    pub fn with_cache_strategy(mut self, strategy: CacheStrategy) -> Self {
        self.cache_strategy = strategy;
        self
    }

    pub fn with_instructions(mut self, instructions: Option<String>) -> Self {
        self.instructions = instructions;
        self
    }

    fn endpoint(&self) -> String {
        crate::providers::transport::api_endpoint(&self.base.base_url, "v1/messages", None)
    }

    /// 把 OpenAI 风格 messages 转换为 Anthropic 风格
    ///
    /// 非 system 消息的内容块由 [`crate::providers::message_format`] 统一构造，
    /// 这里只负责 Anthropic 独有的 system 拆分：返回值 `(稳定 system, 每轮 system, messages)`。
    /// - **稳定 system**：优先以组装器标记为边界。其他调用沿用第一条对话消息
    ///   之前的 system 内容。
    /// - **每轮 system**：夹在对话中途的 system 段落（召回上下文、本轮指令、时间
    ///   锚点），每轮都会变。它们必须排在缓存断点之后——Anthropic 的 system 字段
    ///   整体排在 messages 之前，若把它们和稳定段拼成一块再打一个断点，
    ///   断点后面全是变动内容，命中率会归零。
    fn convert_messages(messages: &[ChatMessage]) -> (Option<String>, Vec<String>, Vec<Value>) {
        use crate::providers::message_format::{
            anthropic_assistant_message, anthropic_tool_result_message, anthropic_user_image_blocks,
        };

        let mut stable_system: Option<String> = None;
        let mut volatile_system: Vec<String> = Vec::new();
        let mut converted: Vec<Value> = Vec::with_capacity(messages.len());
        let mut past_system_prefix = false;

        for m in messages {
            if m.role != "system" {
                past_system_prefix = true;
            }
            match m.role.as_str() {
                "system" => {
                    if past_system_prefix {
                        volatile_system.push(m.content.clone());
                    } else {
                        stable_system = Some(match stable_system {
                            Some(s) => format!("{}\n\n{}", s, m.content),
                            None => m.content.clone(),
                        });
                        past_system_prefix = m.prompt_cache_boundary;
                    }
                }
                "assistant" => converted.push(anthropic_assistant_message(m)),
                "tool" => converted.push(anthropic_tool_result_message(m)),
                "user" => match anthropic_user_image_blocks(m) {
                    Some(content) => converted.push(json!({"role": "user", "content": content})),
                    None => converted.push(json!({"role": "user", "content": m.content})),
                },
                // function 等统一作为 user
                _ => converted.push(json!({"role": "user", "content": m.content})),
            }
        }

        if converted.is_empty() && (stable_system.is_some() || !volatile_system.is_empty()) {
            converted.push(json!({"role": "user", "content": "[Host generation trigger; no human message]"}));
        }
        (stable_system, volatile_system, converted)
    }

    fn build_body(&self, messages: &[ChatMessage], stream: bool) -> Value {
        let (stable_system, volatile_system, converted) = Self::convert_messages(messages);
        let mut body = json!({
            "model": self.base.model,
            "max_tokens": self.base.effective_max_tokens(),
            "temperature": self.base.effective_temperature(),
            "messages": converted,
            "stream": stream,
        });
        // 工作智能体模式：省略 temperature（服务端默认）
        self.base.strip_temperature(&mut body);

        let mut stable_parts: Vec<String> = Vec::new();

        // 模型级别预设：instructions（框架规则一次性设置）
        if let Some(instructions) =
            &crate::providers::base::effective_instructions(&self.instructions)
        {
            stable_parts.push(instructions.clone());
        }

        // messages 中的稳定 system 内容（角色骨架 / 框架规则 / 长期偏好）
        if let Some(s) = stable_system {
            stable_parts.push(s);
        }
        let stable_text = stable_parts.join("\n\n");

        // cache_control 策略：Auto / CacheControl 时给稳定块打 ephemeral 标记
        let use_cache_control = matches!(
            self.cache_strategy,
            CacheStrategy::Auto | CacheStrategy::CacheControl
        );
        if use_cache_control || !volatile_system.is_empty() {
            let mut blocks: Vec<Value> = Vec::with_capacity(volatile_system.len() + 1);
            if !stable_text.is_empty() {
                let mut block = json!({"type": "text", "text": stable_text});
                if use_cache_control {
                    // 断点打在稳定块末尾：tools + 稳定 system 一起进入缓存，
                    // 后面的每轮段落既不进缓存，也不会让这个断点失效。
                    block["cache_control"] = json!({"type": "ephemeral"});
                }
                blocks.push(block);
            }
            for part in volatile_system {
                blocks.push(json!({"type": "text", "text": part}));
            }
            body["system"] = Value::Array(blocks);
        } else if !stable_text.is_empty() {
            body["system"] = json!(stable_text);
        }
        // 思考控制：Claude 新系模型按推理偏好映射 thinking.type / output_config.effort
        // Reasoning fields are applied once by the final request adapter.
        body
    }

    async fn send_request(&self, body: &Value) -> VivianResult<Value> {
        let client = self.base.get_client();
        let response = crate::providers::transport::budgeted_request(client.post(&self.endpoint()))
            .header("x-api-key", &self.base.api_key)
            .header("anthropic-version", ANTHROPIC_API_VERSION)
            .header("content-type", "application/json")
            .json(&self.base.finalize_body(body.clone()))
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(crate::providers::transport::http_error(response).await);
        }
        let json: Value = response.json().await?;
        Ok(json)
    }

    fn extract_content(json: &Value) -> VivianResult<String> {
        // content 是数组：[{"type": "text", "text": "..."}, ...]
        let content = json
            .get("content")
            .and_then(|c| c.as_array())
            .ok_or_else(|| VivianError::Provider("Anthropic 响应缺少 content 数组".to_string()))?;

        let mut text = String::new();
        for block in content {
            if block.get("type").and_then(|t| t.as_str()) == Some("text") {
                if let Some(s) = block.get("text").and_then(|t| t.as_str()) {
                    text.push_str(s);
                }
            }
        }
        if text.is_empty() {
            return Err(VivianError::Provider(
                "Anthropic 响应 content 中无文本块".to_string(),
            ));
        }
        Ok(text)
    }

    /// 构造 Anthropic function calling 的 tools 字段
    ///
    /// Anthropic 格式与 OpenAI 不同：使用 `input_schema`（而非 `parameters`），
    /// 且没有 `type: "function"` 包装层。输出形如：
    /// ```json
    /// [{"name": "...", "description": "...", "input_schema": {...}}]
    /// ```
    fn build_tools_field(&self, json_schema: &Option<serde_json::Value>) -> Option<Value> {
        // Structured Outputs: schema 被传入时追加 emit_response 伪工具
        // Claude 没有 response_format 通道，结构化字段必须通过 tool_use 返回
        let has_schema = json_schema.is_some();

        if self.tools.is_empty() && !has_schema {
            return None;
        }

        let mut arr: Vec<Value> = self
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                })
            })
            .collect();

        if has_schema {
            arr.push(crate::providers::schema::emit_response_tool_definition());
        }

        Some(Value::Array(arr))
    }

    /// 从 Anthropic 响应中提取完整结构化结果（content 文本 + tool_calls + stop_reason）
    ///
    /// Anthropic 响应的 `content` 是数组，可混合以下块类型：
    /// - `{"type": "text", "text": "..."}`：拼接为最终文本
    /// - `{"type": "tool_use", "id": "toolu_xxx", "name": "...", "input": {...}}`：
    ///   转为 `StructuredToolCall`（id 取自 tool_use.id）
    ///
    /// 与 `extract_content` 不同：此处允许文本为空（仅 tool_use 的响应合法）。
    /// 结束原因字段为 `stop_reason`（Anthropic 命名，区别于 OpenAI 的 finish_reason），
    /// 工具调用场景下值为 `"tool_calls"`。
    fn extract_chat_response(&self, json: &Value) -> VivianResult<ChatResponse> {
        let content_arr = json
            .get("content")
            .and_then(|c| c.as_array())
            .ok_or_else(|| VivianError::Provider("Anthropic 响应缺少 content 数组".to_string()))?;

        let mut text = String::new();
        let mut tool_calls: Vec<StructuredToolCall> = Vec::new();
        let mut reasoning: Option<String> = None;

        for block in content_arr {
            match block.get("type").and_then(|t| t.as_str()) {
                Some("text") => {
                    if let Some(s) = block.get("text").and_then(|t| t.as_str()) {
                        text.push_str(s);
                    }
                }
                Some("thinking") => {
                    if let Some(s) = block.get("thinking").and_then(|t| t.as_str()) {
                        reasoning = Some(match reasoning {
                            Some(r) => format!("{}{}", r, s),
                            None => s.to_string(),
                        });
                    }
                }
                Some("tool_use") => {
                    let id = block
                        .get("id")
                        .and_then(|i| i.as_str())
                        .unwrap_or("")
                        .to_string();
                    let name = block
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_string();
                    let input = block
                        .get("input")
                        .cloned()
                        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
                    if !name.is_empty() {
                        // emit_response 伪工具的 input 是结构化字段 JSON
                        // 把它序列化后塞到 content 顶部，让 JsonProcessor 像解析
                        // 普通 LLM 输出那样解析（保持下游处理路径统一）
                        if crate::providers::schema::is_emit_response_call(&name) {
                            let json_str =
                                serde_json::to_string(&input).unwrap_or_else(|_| "{}".to_string());
                            // emit_response 内容优先级低于 text 块，仅在 text 为空时填充
                            if text.is_empty() {
                                text = json_str;
                            }
                        } else {
                            tool_calls.push(StructuredToolCall {
                                id,
                                name,
                                arguments: input,
                            });
                        }
                    }
                }
                _ => {}
            }
        }

        let finish_reason = json
            .get("stop_reason")
            .and_then(|s| s.as_str())
            .map(|s| s.to_string());

        Ok(ChatResponse {
            content: text,
            tool_calls,
            finish_reason,
            reasoning,
            raw: json.clone(),
        })
    }

    /// 结构化调用（带工具）的请求执行 —— 与 `call_with_retry` 类似，但返回 `ChatResponse`
    ///
    /// 仅缓存无工具调用的响应（带工具调用的响应需重新触发执行，不应缓存）。
    async fn invoke_with_retry(
        &self,
        body: Value,
        cache_key_prompt: Option<&str>,
    ) -> VivianResult<ChatResponse> {
        if let Some(prompt) = cache_key_prompt {
            if let Some(cached) = self.base.get_cached_response(prompt) {
                tracing::debug!("命中缓存(structured): {}", self.base.model);
                return Ok(ChatResponse::from_text(cached));
            }
        }

        let resp = crate::providers::transport::with_retry(&self.base, || async {
            let json = self.send_request(&body).await?;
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

    async fn call_with_retry(
        &self,
        body: Value,
        cache_key_prompt: Option<&str>,
    ) -> VivianResult<String> {
        if let Some(prompt) = cache_key_prompt {
            if let Some(cached) = self.base.get_cached_response(prompt) {
                tracing::debug!("命中缓存: {}", self.base.model);
                return Ok(cached);
            }
        }

        let content = crate::providers::transport::with_retry(&self.base, || async {
            let json = self.send_request(&body).await?;
            crate::providers::transport::validate_json(&json)?;
            let content = Self::extract_content(&json)?;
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
impl BaseProvider for AnthropicProvider {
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
        let body = self.build_body(&messages, false);
        self.call_with_retry(body, Some(&prompt_key)).await
    }

    async fn call_chat_with_search(
        &self,
        messages: Vec<ChatMessage>,
        enable_search: bool,
        json_schema: Option<serde_json::Value>,
    ) -> VivianResult<String> {
        // Anthropic 自 2024-12 起支持 server-side web_search_tool。
        // 当 enable_search=true 时注入到 tools 字段，让 Claude 自主决定是否搜索。
        // 注意：若已通过 bind_tools 绑定 function calling 工具，两者可共存（Anthropic
        // 允许 tools 数组混合 web_search 与 function 类型），但需确保 max_tokens 足够。
        let need_search = enable_search || self.base.is_enable_search();
        if need_search || json_schema.is_some() {
            let mut body = self.build_body(&messages, false);
            // Structured Outputs: 注入 emit_response 伪工具
            if let Some(tools_field) = self.build_tools_field(&json_schema) {
                body["tools"] = tools_field;
            }
            // 追加 web_search 工具到 tools 数组
            if need_search {
                let web_search_tool = json!({
                    "type": "web_search_20250305",
                    "name": "web_search",
                    "max_uses": 3
                });
                if let Some(arr) = body.get_mut("tools").and_then(|t| t.as_array_mut()) {
                    arr.push(web_search_tool);
                } else {
                    body["tools"] = json!([web_search_tool]);
                }
                tracing::info!(
                    "[Router] Anthropic 启用 web_search_tool: model={}",
                    self.base.model
                );
            }
            let json = self.send_request(&body).await?;
            return Self::extract_content(&json);
        }
        self.call_chat(messages).await
    }

    async fn call_stream_chat(
        &self,
        messages: Vec<ChatMessage>,
        json_schema: Option<serde_json::Value>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        let guard = crate::providers::transport::RequestGuard::begin(&self.base)?;

        let mut body = self.build_body(&messages, true);
        // Structured Outputs: 注入 emit_response 伪工具
        if let Some(tools_field) = self.build_tools_field(&json_schema) {
            body["tools"] = tools_field;
        }
        let client = self.base.get_client();
        let response = crate::providers::transport::budgeted_request(client.post(&self.endpoint()))
            .header("x-api-key", &self.base.api_key)
            .header("anthropic-version", ANTHROPIC_API_VERSION)
            .header("content-type", "application/json")
            .json(&self.base.finalize_body(body.clone()))
            .send()
            .await;
        let (response, guard) = guard.response(response).await?;

        let (tx, rx) = mpsc::channel::<StreamEvent>(32);

        tokio::spawn(async move {
            let mut stream = crate::providers::sse::normalize_sse_until_closed(
                response.bytes_stream(),
                tx.clone(),
            );
            let mut buffer = String::new();
            let mut input_tokens = 0;
            let mut cache_read_tokens = 0;
            let mut cache_write_tokens = 0;

            // Anthropic SSE 事件类型：
            //   event: message_start / content_block_start / content_block_delta /
            //          content_block_stop / message_delta / message_stop
            // 我们只关心 content_block_delta 中的 text_delta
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

                // 按双换行分割 SSE 事件块
                while let Some(pos) = buffer.find("\n\n") {
                    let event_block = buffer[..pos].to_string();
                    buffer = buffer[pos + 2..].to_string();

                    // 提取 data: 行
                    for line in event_block.lines() {
                        if let Some(data) = line.strip_prefix("data: ") {
                            if let Ok(json) = serde_json::from_str::<Value>(data) {
                                if json["type"] == "message_start" {
                                    let usage = &json["message"]["usage"];
                                    input_tokens = usage["input_tokens"].as_u64().unwrap_or(0);
                                    cache_read_tokens =
                                        usage["cache_read_input_tokens"].as_u64().unwrap_or(0);
                                    cache_write_tokens =
                                        usage["cache_creation_input_tokens"].as_u64().unwrap_or(0);
                                }
                                if json["type"] == "message_delta" {
                                    let output_tokens =
                                        json["usage"]["output_tokens"].as_u64().unwrap_or(0);
                                    let _ = tx
                                        .send(StreamEvent::Usage {
                                            input_tokens,
                                            output_tokens,
                                            cache_read_tokens,
                                            cache_write_tokens,
                                        })
                                        .await;
                                }
                                // content_block_delta: {"type":"content_block_delta","delta":{"type":"text_delta","text":"..."}}
                                if json.get("type").and_then(|t| t.as_str())
                                    == Some("content_block_delta")
                                {
                                    if let Some(text) = json
                                        .get("delta")
                                        .and_then(|d| d.get("text"))
                                        .and_then(|t| t.as_str())
                                    {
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
                                }
                            }
                        }
                    }
                }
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
        format!("anthropic:{}@{}", self.base.model, self.base.base_url)
    }

    /// 设置 temperature 运行时覆盖
    fn set_temperature_override(&self, temp: Option<f64>) {
        self.base.set_temperature_override(temp);
    }

    fn set_omit_temperature(&self, omit: bool) {
        self.base.set_omit_temperature(omit);
    }

    fn set_reasoning_pref(&self, pref: Option<crate::providers::reasoning::ReasoningPreference>) {
        self.base.set_reasoning_pref(pref);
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

    /// Anthropic Claude Messages API 原生支持 function calling（tools + tool_use），
    /// 返回 true。配置层可通过 `enable_native_function_calling=false` 全局禁用。
    fn supports_native_function_calling(&self) -> bool {
        true
    }

    /// Anthropic 不直接支持 response_format / JSON Schema，
    /// 但可通过 `emit_response` 伪工具的 tool_use 通道实现等效结构化输出。
    /// 返回 true 表示调用方可以传入请求级 json_schema，provider 会自动包装成工具。
    fn supports_structured_output(&self) -> bool {
        true
    }

    /// Anthropic 不支持 JSON Mode (无 response_format 字段)
    fn supports_json_mode(&self) -> bool {
        false
    }

    /// 绑定工具列表，返回携带工具的新 provider 实例
    ///
    /// 通过克隆基础配置（api_key / base_url / model / circuit_breaker / proxy / client 等）
    /// 构造新实例，并在新实例的 `tools` 字段填充工具列表。
    /// 后续 `invoke` 调用会把 tools 注入请求体（Anthropic `input_schema` 格式），
    /// 并解析响应 content 数组中的 `tool_use` 块。
    /// 注意：`request_cache` 不共享（新实例独立缓存），`circuit_breaker` 共享（Arc）。
    fn bind_tools(&self, tools: Vec<ToolDefinition>) -> VivianResult<Box<dyn BaseProvider>> {
        Ok(Box::new(AnthropicProvider {
            base: self.base.fork(),
            tools,
            cache_strategy: self.cache_strategy,
            instructions: self.instructions.clone(),
        }))
    }

    /// 结构化对话调用
    ///
    /// - 若未绑定 tools：回退到普通 `call_chat`
    /// - 否则：构建请求体并注入 Anthropic 格式的 `tools` 字段，
    ///   通过 `invoke_with_retry` 发送请求
    async fn invoke(&self, messages: Vec<ChatMessage>) -> VivianResult<ChatResponse> {
        // 无工具 → 走普通文本路径
        if self.tools.is_empty() {
            let content = self.call_chat(messages).await?;
            return Ok(ChatResponse::from_text(content));
        }

        let prompt_key = messages_cache_key(&messages);

        let mut body = self.build_body(&messages, false);
        let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
        if let Some(tools_field) = self.build_tools_field(&schema) {
            body["tools"] = tools_field;
        }

        self.invoke_with_retry(body, Some(&prompt_key)).await
    }

    /// 流式 + 原生 function calling
    ///
    /// Anthropic Claude Messages API 的 SSE 事件映射：
    /// - `content_block_start` (type=="text") → 开始追踪文本块（不发送事件）
    /// - `content_block_delta` (delta.type=="text_delta") → `StreamEvent::Text`
    /// - `content_block_start` (type=="tool_use") → `StreamEvent::ToolCallDelta`（携带 id 和 name）
    /// - `content_block_delta` (delta.type=="input_json_delta") → `StreamEvent::ToolCallDelta`（携带 arguments_delta）
    /// - `message_delta` 的 `stop_reason` → 记录为 `finish_reason`
    /// - `message_stop` → `StreamEvent::Done`
    async fn stream_with_tools(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
    ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
        let guard = crate::providers::transport::RequestGuard::begin(&self.base)?;

        let mut body = self.build_body(&messages, true);
        // tools 非空时注入 tools 字段
        if !tools.is_empty() {
            let schema = crate::providers::base::ProviderCallOptions::current_json_schema();
            if let Some(tools_field) = self.build_tools_field(&schema) {
                body["tools"] = tools_field;
            }
        }

        let client = self.base.get_client();
        let response = crate::providers::transport::budgeted_request(client.post(&self.endpoint()))
            .header("x-api-key", &self.base.api_key)
            .header("anthropic-version", ANTHROPIC_API_VERSION)
            .header("content-type", "application/json")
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
            // 跟踪 emit_response 伪工具的 content_block index
            // 这些 index 的 input_json_delta 会被转成 StreamEvent::Text
            // 让下游消费者拿到结构化 JSON 文本（与非流式路径行为一致）
            let mut emit_response_indices: std::collections::HashSet<usize> =
                std::collections::HashSet::new();

            // Anthropic SSE 事件类型：
            //   message_start / content_block_start / content_block_delta /
            //   content_block_stop / message_delta / message_stop
            while let Some(chunk_result) = stream.next().await {
                let chunk = match chunk_result {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx
                            .send(StreamEvent::Error {
                                message: format!("Anthropic 流读取失败: {}", e),
                            })
                            .await;
                        return;
                    }
                };

                buffer.push_str(&String::from_utf8_lossy(&chunk));

                // 按双换行分割 SSE 事件块
                while let Some(pos) = buffer.find("\n\n") {
                    let event_block = buffer[..pos].to_string();
                    buffer = buffer[pos + 2..].to_string();

                    // 提取 data: 行
                    for line in event_block.lines() {
                        if let Some(data) = line.strip_prefix("data: ") {
                            let data = data.trim();
                            if let Ok(json_val) = serde_json::from_str::<Value>(data) {
                                let event_type =
                                    json_val.get("type").and_then(|t| t.as_str()).unwrap_or("");

                                match event_type {
                                    "content_block_start" => {
                                        let index = json_val
                                            .get("index")
                                            .and_then(|i| i.as_u64())
                                            .unwrap_or(0)
                                            as usize;
                                        let block = &json_val["content_block"];
                                        let block_type = block
                                            .get("type")
                                            .and_then(|t| t.as_str())
                                            .unwrap_or("");
                                        // type=="text" → 开始追踪文本块（不发送事件）
                                        // type=="thinking" → 开始追踪思维链块（不发送事件，等 delta）
                                        // type=="tool_use" → 发送携带 id 和 name 的 ToolCallDelta
                                        if block_type == "tool_use" {
                                            let id = block
                                                .get("id")
                                                .and_then(|i| i.as_str())
                                                .map(String::from);
                                            let name = block
                                                .get("name")
                                                .and_then(|n| n.as_str())
                                                .map(String::from);
                                            // emit_response 伪工具: 记录 index, 不发 ToolCallDelta
                                            // 它的 input_json_delta 会被转成 Text 事件
                                            if let Some(n) = &name {
                                                if crate::providers::schema::is_emit_response_call(
                                                    n,
                                                ) {
                                                    emit_response_indices.insert(index);
                                                } else if tx
                                                    .send(StreamEvent::ToolCallDelta {
                                                        index,
                                                        id,
                                                        name,
                                                        arguments_delta: None,
                                                    })
                                                    .await
                                                    .is_err()
                                                {
                                                    return;
                                                }
                                            }
                                        }
                                    }
                                    "content_block_delta" => {
                                        let index = json_val
                                            .get("index")
                                            .and_then(|i| i.as_u64())
                                            .unwrap_or(0)
                                            as usize;
                                        let delta = &json_val["delta"];
                                        let delta_type = delta
                                            .get("type")
                                            .and_then(|t| t.as_str())
                                            .unwrap_or("");
                                        match delta_type {
                                            "text_delta" => {
                                                if let Some(text) =
                                                    delta.get("text").and_then(|t| t.as_str())
                                                {
                                                    if !text.is_empty()
                                                        && tx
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
                                            "thinking_delta" => {
                                                if let Some(thinking) =
                                                    delta.get("thinking").and_then(|t| t.as_str())
                                                {
                                                    if !thinking.is_empty()
                                                        && tx
                                                            .send(StreamEvent::Thinking {
                                                                content: thinking.to_string(),
                                                            })
                                                            .await
                                                            .is_err()
                                                    {
                                                        return;
                                                    }
                                                }
                                            }
                                            "input_json_delta" => {
                                                if let Some(partial) = delta
                                                    .get("partial_json")
                                                    .and_then(|p| p.as_str())
                                                {
                                                    // emit_response 的 input_json_delta 转成 Text
                                                    // 让下游消费者拿到结构化 JSON 文本
                                                    if emit_response_indices.contains(&index) {
                                                        if !partial.is_empty()
                                                            && tx
                                                                .send(StreamEvent::Text {
                                                                    content: partial.to_string(),
                                                                })
                                                                .await
                                                                .is_err()
                                                        {
                                                            return;
                                                        }
                                                    } else if tx
                                                        .send(StreamEvent::ToolCallDelta {
                                                            index,
                                                            id: None,
                                                            name: None,
                                                            arguments_delta: Some(
                                                                partial.to_string(),
                                                            ),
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
                                    "message_delta" => {
                                        // delta.stop_reason → finish_reason
                                        if let Some(stop) = json_val
                                            .get("delta")
                                            .and_then(|d| d.get("stop_reason"))
                                            .and_then(|s| s.as_str())
                                        {
                                            if !stop.is_empty() {
                                                finish_reason = Some(stop.to_string());
                                            }
                                        }
                                    }
                                    "message_stop" => {
                                        let _ = tx
                                            .send(StreamEvent::Done {
                                                finish_reason: finish_reason.take(),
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
            }

            // 流自然结束（未收到 message_stop）
            let _ = tx
                .send(StreamEvent::Done {
                    finish_reason: finish_reason.take(),
                })
                .await;
        });

        Ok(crate::providers::transport::track_stream(rx, guard))
    }
}
