//! 原生消息序列化器 —— `ProtocolSpec.request.message_format` 选择的转换层
//!
//! 把统一 `ChatMessage[]` 序列化为各协议的消息数组 / 内容块。设计边界：
//! 角色映射、工具调用重建（Gemini `functionResponse.name`）、Anthropic system
//! 提取、多模态 parts 属于复杂逻辑，保留在 Rust 实现，不写进协议 JSON。

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::providers::spec::MessageFormat;
use crate::types::response::ChatMessage;

/// 按消息格式序列化（返回消息数组字段值：messages / input / contents 数组）。
///
/// `instructions` 为系统指令（Chat Completions 风格注入为首条 system 消息；
/// 其余格式由调用方按 `instructions_field` 注入，不在此处理）。
pub fn serialize(
    format: MessageFormat,
    messages: &[ChatMessage],
    instructions: &Option<String>,
) -> Value {
    match format {
        MessageFormat::ChatCompletions => Value::Array(chat_completions(messages, instructions)),
        MessageFormat::ResponsesInput => Value::Array(responses_input(messages)),
        MessageFormat::GeminiContents => Value::Array(gemini_contents(messages)),
        MessageFormat::AnthropicMessages => Value::Array(anthropic_messages(messages)),
    }
}

/// Chat Completions `messages[]`（chat_completions.rs::build_messages 等价）
pub fn chat_completions(messages: &[ChatMessage], instructions: &Option<String>) -> Vec<Value> {
    let instructions = crate::providers::base::effective_instructions(instructions);
    let mut result: Vec<Value> = Vec::new();
    if let Some(instr) = &instructions {
        if !instr.is_empty() {
            result.push(json!({"role": "system", "content": instr}));
        }
    }
    for m in messages {
        match m.role.as_str() {
            "system" => {
                result.push(json!({"role": "system", "content": m.content}));
            }
            "assistant" => {
                let mut msg = json!({"role": "assistant", "content": m.content});
                if let Some(tcs) = &m.tool_calls {
                    let tc_arr: Vec<Value> = tcs
                        .iter()
                        .map(|tc| {
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": serde_json::to_string(&tc.arguments)
                                        .unwrap_or_else(|_| "{}".to_string()),
                                }
                            })
                        })
                        .collect();
                    msg["tool_calls"] = Value::Array(tc_arr);
                }
                if let Some(reasoning) = &m.reasoning {
                    msg["reasoning_content"] = json!(reasoning);
                }
                result.push(msg);
            }
            "tool" => {
                result.push(json!({
                    "role": "tool",
                    "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content,
                }));
            }
            _ => {
                result.push(user_like_with_images(m, MessageFormat::ChatCompletions));
            }
        }
    }
    result
}

/// Responses API `input[]`（openai_compat / openai_responses build_input_from_chat 等价）
pub fn responses_input(messages: &[ChatMessage]) -> Vec<Value> {
    let mut input: Vec<Value> = Vec::new();
    for m in messages {
        match m.role.as_str() {
            "system" => {
                input.push(json!({"role": "system", "content": m.content}));
            }
            "assistant" => {
                if !m.content.is_empty() {
                    input.push(json!({"role": "assistant", "content": m.content}));
                }
                if let Some(tcs) = &m.tool_calls {
                    for tc in tcs {
                        let args_str = serde_json::to_string(&tc.arguments)
                            .unwrap_or_else(|_| "{}".to_string());
                        input.push(json!({
                            "type": "function_call",
                            "call_id": tc.id,
                            "name": tc.name,
                            "arguments": args_str,
                        }));
                    }
                }
            }
            "tool" => {
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": m.tool_call_id.clone().unwrap_or_default(),
                    "output": m.content,
                }));
            }
            _ => {
                input.push(user_like_with_images(m, MessageFormat::ResponsesInput));
            }
        }
    }
    input
}

/// Gemini `contents[]`（原生与声明式协议共用）
pub fn gemini_contents(messages: &[ChatMessage]) -> Vec<Value> {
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

    let (_, timeline) = split_leading_system(messages);
    let mut contents: Vec<Value> = Vec::with_capacity(timeline.len());
    for m in timeline {
        if m.role == "system" {
            if m.content.trim().is_empty() {
                continue;
            }
            push_gemini_user_text(&mut contents, format_inline_system_note(&m.content));
            continue;
        }
        let (role, parts) = if m.role == "assistant" {
            let mut parts: Vec<Value> = Vec::new();
            if !m.content.is_empty() || m.tool_calls.is_none() {
                parts.push(json!({"text": m.content}));
            }
            for tc in m.tool_calls.iter().flatten() {
                parts.push(json!({
                    "functionCall": {
                        "name": tc.name,
                        "args": tc.arguments,
                    }
                }));
            }
            ("model".to_string(), parts)
        } else if m.role == "tool" {
            let name = m
                .tool_call_id
                .as_ref()
                .and_then(|id| tool_call_names.get(id))
                .cloned()
                .unwrap_or_else(|| "unknown".to_string());
            let response = serde_json::from_str::<Value>(&m.content)
                .unwrap_or_else(|_| json!({"result": m.content}));
            (
                "user".to_string(),
                vec![json!({
                    "functionResponse": {
                        "name": name,
                        "response": response,
                    }
                })],
            )
        } else {
            let mut parts: Vec<Value> = Vec::new();
            if !m.content.is_empty() || m.images.as_ref().is_none_or(|images| images.is_empty()) {
                parts.push(json!({"text": m.content}));
            }
            for img in m.images.iter().flatten() {
                if !img.data.is_empty() {
                    parts.push(json!({
                        "inline_data": {
                            "mime_type": img.media_type,
                            "data": img.data,
                        }
                    }));
                } else if let Some(url) = &img.url {
                    parts.push(json!({
                        "file_data": {
                            "mime_type": img.media_type,
                            "file_uri": url,
                        }
                    }));
                }
            }
            (m.role.clone(), parts)
        };
        if role == "user" && merge_gemini_user_parts(&mut contents, &parts) {
            continue;
        }
        contents.push(json!({"role": role, "parts": parts}));
    }
    contents
}

/// 追加一段 user 文本；上一轮也是普通 user 时并入 parts，保持 user/model 交替。
fn push_gemini_user_text(contents: &mut Vec<Value>, text: String) {
    if merge_gemini_user_parts(contents, &[json!({"text": text})]) {
        return;
    }
    contents.push(json!({"role": "user", "parts": [{"text": text}]}));
}

/// 把一段不含 functionResponse 的 parts 并入末尾的普通 user 轮。
fn merge_gemini_user_parts(contents: &mut Vec<Value>, parts: &[Value]) -> bool {
    if parts.iter().any(|part| part.get("functionResponse").is_some()) {
        return false;
    }
    if let Some(last) = contents.last_mut() {
        if last["role"] == "user" {
            if let Some(last_parts) = last["parts"].as_array_mut() {
                if !last_parts.iter().any(|part| part.get("functionResponse").is_some()) {
                    last_parts.extend(parts.iter().cloned());
                    return true;
                }
            }
        }
    }
    false
}

/// 将消息流切分为「前置系统指令」与「对话时间线（含穿插的非前置 system 注释）」。
///
/// Anthropic / Gemini / 文心等仅支持顶层 system 字段的供应商，如果把对话中途的
/// `[TIME GAP]`、`[本条交流归属]`、`[第三方历史发言]` 和末尾 `PostHistory` 全部
/// 抽离拼到顶层 system，会直接破坏时间轴、归属对应关系、近因位权重与前缀缓存。
/// 因此只有开头的连续 `system` 消息进入顶层 system；其余 `system` 留在时间线原位。
pub fn split_leading_system(messages: &[ChatMessage]) -> (&[ChatMessage], &[ChatMessage]) {
    let prefix_len = messages.iter().take_while(|m| m.role == "system").count();
    messages.split_at(prefix_len)
}

/// 将时间线中的非前置 `system` 包装为明确的非用户宿主注释。
pub fn format_inline_system_note(content: &str) -> String {
    format!("[HOST CONTEXT — NOT USER SPEECH]\n{content}")
}

/// 把纯文本合并到末尾的 `user` 消息上，返回是否已合并。
///
/// 非前置 `system` 转为 user 注释后会出现相邻 user 角色，严格交替的 API 会直接报错。
pub fn merge_into_trailing_user_text(messages: &mut [Value], text: &str) -> bool {
    if let Some(last) = messages.last_mut().filter(|last| last["role"] == "user") {
        if let Some(existing) = last["content"].as_str() {
            last["content"] = json!(format!("{existing}\n\n{text}"));
            return true;
        }
    }
    false
}

/// 仅支持 user / assistant 角色的端点使用的 `messages[]` 构造。
///
/// 非前置 `system` 在时间线原位转为宿主注释，相邻 user 合并为一条。
pub fn user_assistant_timeline(timeline: &[ChatMessage]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(timeline.len());
    for m in timeline {
        let (role, content) = if m.role == "system" {
            if m.content.trim().is_empty() {
                continue;
            }
            ("user", format_inline_system_note(&m.content))
        } else {
            (m.role.as_str(), m.content.clone())
        };
        if role == "user" && merge_into_trailing_user_text(&mut out, &content) {
            continue;
        }
        out.push(json!({"role": role, "content": content}));
    }
    out
}

/// 将相邻的纯文本 user 消息合并，避免非前置 system 转为 user 注释后在严格交替 API 上触发连续 user 角色。
fn push_anthropic_user_text(converted: &mut Vec<Value>, text: String) {
    if merge_into_trailing_user_text(converted, &text) {
        return;
    }
    if let Some(last) = converted.last_mut().filter(|last| last["role"] == "user") {
        if let Some(arr) = last["content"].as_array_mut() {
            let has_tool_result = arr.iter().any(|item| item["type"] == "tool_result");
            if !has_tool_result {
                arr.push(json!({"type": "text", "text": text}));
                return;
            }
        }
    }
    converted.push(json!({"role": "user", "content": text}));
}

/// Anthropic assistant 消息：推理 / 文本 / tool_use 按协议顺序装进 content 块。
pub fn anthropic_assistant_message(m: &ChatMessage) -> Value {
    let mut blocks: Vec<Value> = Vec::new();
    if let Some(reasoning) = &m.reasoning {
        if !reasoning.is_empty() {
            blocks.push(json!({"type": "thinking", "thinking": reasoning}));
        }
    }
    if let Some(tool_calls) = &m.tool_calls {
        if !m.content.is_empty() {
            blocks.push(json!({"type": "text", "text": m.content}));
        }
        for call in tool_calls {
            blocks.push(json!({
                "type": "tool_use",
                "id": call.id,
                "name": call.name,
                "input": call.arguments,
            }));
        }
        return json!({"role": "assistant", "content": blocks});
    }
    if blocks.is_empty() {
        return json!({"role": "assistant", "content": m.content});
    }
    if !m.content.is_empty() {
        blocks.push(json!({"type": "text", "text": m.content}));
    }
    json!({"role": "assistant", "content": blocks})
}

/// Anthropic 工具结果：协议没有 `tool` 角色，结果必须挂在 user 消息下。
pub fn anthropic_tool_result_message(m: &ChatMessage) -> Value {
    json!({
        "role": "user",
        "content": [{
            "type": "tool_result",
            "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
            "content": m.content,
        }]
    })
}

/// Anthropic user 消息的 image 块（base64 或 url）；没有图片时返回 `None`，
/// 因为纯文本 user 消息还要参与「相邻文本合并」。
pub fn anthropic_user_image_blocks(m: &ChatMessage) -> Option<Vec<Value>> {
    let images = m.images.as_ref().filter(|images| !images.is_empty())?;
    let mut blocks = vec![json!({"type": "text", "text": m.content})];
    for img in images {
        if !img.data.is_empty() {
            blocks.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": img.media_type,
                    "data": img.data,
                }
            }));
        } else if let Some(url) = &img.url {
            blocks.push(json!({"type": "image", "source": {"type": "url", "url": url}}));
        }
    }
    Some(blocks)
}

/// Anthropic Messages（声明式协议使用；system 由 [`anthropic_system`] 单独提取）
///
/// 返回 messages 数组；前置连续 system 文本单独提取，对话中途或末尾的非前置
/// system 就地转成 user 注释并参与相邻文本合并，以保留时间轴与严格交替约束。
pub fn anthropic_messages(messages: &[ChatMessage]) -> Vec<Value> {
    let (leading, timeline) = split_leading_system(messages);
    let mut converted: Vec<Value> = Vec::with_capacity(timeline.len());
    for m in timeline {
        match m.role.as_str() {
            "system" => {
                if !m.content.trim().is_empty() {
                    push_anthropic_user_text(&mut converted, format_inline_system_note(&m.content));
                }
            }
            "assistant" => converted.push(anthropic_assistant_message(m)),
            "tool" => converted.push(anthropic_tool_result_message(m)),
            "user" => match anthropic_user_image_blocks(m) {
                Some(content) => converted.push(json!({"role": "user", "content": content})),
                None => push_anthropic_user_text(&mut converted, m.content.clone()),
            },
            _ => push_anthropic_user_text(&mut converted, m.content.clone()),
        }
    }
    if converted.is_empty() && !leading.is_empty() {
        // Anthropic requires a nonempty messages array even for an internal task.
        // The actual task remains in system; this is only a transport trigger.
        converted.push(json!({"role": "user", "content": "[Host generation trigger; no human message]"}));
    }
    converted
}

/// 提取 Anthropic 的顶层 system 文本（仅前置连续 system，保持前缀缓存与时间线原位）
pub fn anthropic_system(messages: &[ChatMessage]) -> Option<String> {
    let (leading, _) = split_leading_system(messages);
    let mut parts: Vec<String> = Vec::new();
    for m in leading {
        if !m.content.is_empty() {
            parts.push(m.content.clone());
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

fn user_like_with_images(m: &ChatMessage, format: MessageFormat) -> Value {
    let responses = matches!(format, MessageFormat::ResponsesInput);
    let mut parts = Vec::new();
    for img in m.images.iter().flatten() {
        let url = if !img.data.is_empty() {
            format!("data:{};base64,{}", img.media_type, img.data)
        } else if let Some(url) = img.url.as_deref().filter(|u| !u.trim().is_empty()) {
            url.to_owned()
        } else {
            continue;
        };
        let mut part = if responses {
            json!({"type":"input_image", "image_url":url})
        } else {
            json!({"type":"image_url", "image_url":{"url":url}})
        };
        if let Some(detail) = &img.detail {
            if responses {
                part["detail"] = json!(detail);
            } else {
                part["image_url"]["detail"] = json!(detail);
            }
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return json!({"role":m.role, "content":m.content});
    }
    if !m.content.is_empty() {
        let kind = if responses { "input_text" } else { "text" };
        parts.insert(0, json!({"type":kind, "text":m.content}));
    }
    json!({"role":m.role, "content":parts})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text_msg(role: &str, content: &str) -> ChatMessage {
        ChatMessage {
            prompt_cache_boundary: false,
            role: role.to_string(),
            content: content.to_string(),
            images: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning: None,
            timestamp: None,
            meta: None,
        }
    }

    #[test]
    fn image_parts_follow_each_protocol() {
        let mut m = text_msg("user", "look");
        m.images = Some(vec![crate::types::response::MessageImage {
            media_type: "image/png".into(), data: "AAAA".into(),
            url: None, detail: Some("low".into()),
        }]);
        let msgs = &[m];
        assert_eq!(chat_completions(msgs, &None)[0]["content"], json!([
            {"type":"text","text":"look"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA","detail":"low"}}
        ]));
        assert_eq!(responses_input(msgs)[0]["content"], json!([
            {"type":"input_text","text":"look"},
            {"type":"input_image","image_url":"data:image/png;base64,AAAA","detail":"low"}
        ]));
    }

    #[test]
    fn chat_completions_system_first() {
        let msgs = vec![
            text_msg("system", "sys"),
            text_msg("user", "hi"),
        ];
        let out = chat_completions(&msgs, &Some("instr".into()));
        assert_eq!(out[0]["content"], json!("instr"));
        assert_eq!(out[1]["role"], json!("system"));
        assert_eq!(out[2]["role"], json!("user"));
    }

    #[test]
    fn responses_assistant_tool_calls_split() {
        let mut m = text_msg("assistant", "");
        m.tool_calls = Some(vec![crate::types::response::MessageToolCall {
            id: "call_1".into(),
            name: "get_weather".into(),
            arguments: json!({"city": "bj"}),
        }]);
        let out = responses_input(&[m]);
        assert_eq!(out[0]["type"], json!("function_call"));
        assert_eq!(out[0]["name"], json!("get_weather"));
        assert_eq!(out[0]["arguments"], json!("{\"city\":\"bj\"}"));
    }

    #[test]
    fn gemini_tool_response_name_mapping() {
        let mut assistant = text_msg("assistant", "");
        assistant.tool_calls = Some(vec![crate::types::response::MessageToolCall {
            id: "t1".into(),
            name: "get_weather".into(),
            arguments: json!({}),
        }]);
        let tool = text_msg("tool", "{\"temp\": 20}");
        let mut tool = tool;
        tool.tool_call_id = Some("t1".into());
        let contents = gemini_contents(&[assistant, tool]);
        assert_eq!(contents[0]["parts"][0]["functionCall"]["name"], json!("get_weather"));
        assert_eq!(contents[1]["parts"][0]["functionResponse"]["name"], json!("get_weather"));
        assert_eq!(contents[1]["role"], json!("user"));
    }

    #[test]
    fn anthropic_tool_result_user_role() {
        let tool = text_msg("tool", "result");
        let mut tool = tool;
        tool.tool_call_id = Some("tu1".into());
        let out = anthropic_messages(&[tool]);
        assert_eq!(out[0]["role"], json!("user"));
        assert_eq!(out[0]["content"][0]["type"], json!("tool_result"));
        assert_eq!(out[0]["content"][0]["tool_use_id"], json!("tu1"));
    }

    #[test]
    fn anthropic_system_extracted() {
        let msgs = vec![text_msg("system", "a"), text_msg("user", "b"), text_msg("system", "c")];
        assert_eq!(anthropic_system(&msgs), Some("a".to_string()));
        let wire = anthropic_messages(&msgs);
        assert!(wire.iter().all(|m| m["role"] != "system"));
        assert_eq!(wire.len(), 1);
        assert_eq!(wire[0]["role"], json!("user"));
        let content = wire[0]["content"].as_str().unwrap();
        assert!(content.starts_with("b\n\n"));
        assert!(content.contains("[HOST CONTEXT — NOT USER SPEECH]\nc"));
    }

    #[test]
    fn anthropic_internal_task_keeps_instructions_in_system_with_only_a_transport_trigger() {
        let task = ChatMessage::internal_prompt("Think about the supplied observations.");
        let messages = vec![task];
        let system = anthropic_system(&messages).unwrap();
        assert!(system.contains("Think about the supplied observations."));
        let wire = anthropic_messages(&messages);
        assert_eq!(wire.len(), 1);
        assert_eq!(wire[0]["content"], "[Host generation trigger; no human message]");
        assert!(!wire[0]["content"].as_str().unwrap().contains("observations"));
    }
}
