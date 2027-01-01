//! One provider attempt. Only a complete, usable reply may reach the tool executor.
use crate::providers::base::{ChatResponse, StreamEvent};
use crate::providers::web_citations;
use crate::types::response::MessageToolCall;
use std::collections::BTreeMap;
use tokio::sync::mpsc::Receiver;

pub(crate) const MAX_STREAM_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Problem {
    Empty,
    MissingCalls,
    InvalidCall,
    Truncated,
    Blocked,
}

impl Problem {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Empty => "模型没有返回正文或工具调用。",
            Self::MissingCalls => "模型声明了工具调用，但未返回调用数据。",
            Self::InvalidCall => "工具名称或参数不完整，本批调用未执行。",
            Self::Truncated => "模型输出达到长度上限，本次响应未完成。",
            Self::Blocked => "模型拒绝或过滤了本次请求。",
        }
    }

    // Empty replies retry the exact same input. A cut-off call must be regenerated
    // as a whole, never spliced onto an earlier JSON fragment.
    pub fn retry_hint(self) -> Option<&'static str> {
        match self {
            Self::Empty | Self::Blocked => None,
            Self::MissingCalls | Self::InvalidCall => Some(
                "上次工具调用数据缺失或参数不完整，本批未执行。请通过原生工具调用提供完整的工具名和 JSON 对象参数。",
            ),
            Self::Truncated => Some(
                "上次输出超出长度限制，本批工具未执行。请缩短回答或拆分步骤，本次只返回一份完整的简短答复或下一步完整调用。",
            ),
        }
    }

    pub fn retry(self, attempt: usize) -> bool {
        self != Self::Blocked && attempt < MAX_STREAM_ATTEMPTS
    }
}

#[derive(Default, Debug, serde::Serialize)]
pub(crate) struct Reply {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<MessageToolCall>,
    pub finish_reason: Option<String>,
}

impl From<ChatResponse> for Reply {
    fn from(response: ChatResponse) -> Self {
        Self {
            content: response.content,
            reasoning: response.reasoning.unwrap_or_default(),
            tool_calls: response
                .tool_calls
                .into_iter()
                .map(|call| MessageToolCall {
                    id: call.id,
                    name: call.name,
                    arguments: call.arguments,
                })
                .collect(),
            finish_reason: response.finish_reason,
        }
    }
}

impl Reply {
    pub fn problem(&self) -> Option<Problem> {
        let reason = self
            .finish_reason
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match reason.as_str() {
            "content_filter" | "refusal" | "safety" | "recitation" | "blocklist"
            | "prohibited_content" | "spii" => Some(Problem::Blocked),
            "length" | "max_tokens" | "max_output_tokens" | "incomplete" => {
                Some(Problem::Truncated)
            }
            "tool_calls" | "tool_use" | "function_call" if self.tool_calls.is_empty() => {
                Some(Problem::MissingCalls)
            }
            "malformed_function_call" => Some(Problem::InvalidCall),
            _ if self
                .tool_calls
                .iter()
                .any(|call| call.name.trim().is_empty() || !call.arguments.is_object()) =>
            {
                Some(Problem::InvalidCall)
            }
            _ if self.tool_calls.is_empty() && self.content.trim().is_empty() => {
                Some(Problem::Empty)
            }
            _ => None,
        }
    }

    // Keep partial text for the workflow trace on transport failure. No tool
    // intent is materialized until the provider sends its terminal event.
    pub async fn read(
        &mut self,
        mut rx: Receiver<StreamEvent>,
        mut observe: impl FnMut(&StreamEvent),
    ) -> Result<(), String> {
        let mut calls = BTreeMap::<usize, (String, String, String)>::new();
        let mut sources = Vec::new();
        while let Some(event) = rx.recv().await {
            observe(&event);
            match event {
                StreamEvent::Text { content } => self.content.push_str(&content),
                StreamEvent::Thinking { content } => self.reasoning.push_str(&content),
                StreamEvent::Usage { .. } => {}
                StreamEvent::WebSources { sources: more } => sources.extend(more),
                StreamEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments_delta,
                } => {
                    let (call_id, tool, args) = calls.entry(index).or_default();
                    if let Some(value) = id.filter(|id| !id.is_empty()) {
                        *call_id = value;
                    }
                    if let Some(value) = name.filter(|name| !name.is_empty()) {
                        *tool = value;
                    }
                    if let Some(delta) = arguments_delta {
                        args.push_str(&delta);
                    }
                }
                StreamEvent::Error { message } => return Err(message),
                StreamEvent::Done { finish_reason } => {
                    // Anthropic sends no argument delta for a zero-parameter tool.
                    // Chat Completions must still supply at least an empty JSON object.
                    let allow_omitted_args = finish_reason.as_deref() == Some("tool_use");
                    self.finish_reason = finish_reason;
                    self.tool_calls = calls
                        .into_values()
                        .map(|(id, name, args)| {
                            let arguments = if args.is_empty() && allow_omitted_args {
                                serde_json::json!({})
                            } else {
                                serde_json::from_str(&args)
                                    .unwrap_or(serde_json::Value::String(args))
                            };
                            MessageToolCall {
                                id,
                                name,
                                arguments,
                            }
                        })
                        .collect();
                    if !sources.is_empty() && !self.content.trim().is_empty() {
                        let links = web_citations::links(&sources, &self.content);
                        if !links.is_empty() {
                            self.content = web_citations::attach(&self.content, &sources);
                            observe(&StreamEvent::Text { content: links });
                        }
                    }
                    return Ok(());
                }
            }
        }
        Err("stream ended before completion".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::chat_completions::ChatCompletionsProvider;
    use serde_json::json;

    #[tokio::test]
    async fn thinking_alone_is_empty_and_three_attempts_are_the_limit() {
        let (tx, rx) = tokio::sync::mpsc::channel(3);
        tx.send(StreamEvent::Thinking {
            content: "分析中".into(),
        })
        .await
        .unwrap();
        tx.send(StreamEvent::Text {
            content: "  \n".into(),
        })
        .await
        .unwrap();
        tx.send(StreamEvent::Done {
            finish_reason: Some("stop".into()),
        })
        .await
        .unwrap();
        let mut reply = Reply::default();
        reply.read(rx, |_| {}).await.unwrap();
        assert_eq!(reply.problem(), Some(Problem::Empty));
        assert_eq!(Problem::Empty.retry_hint(), None);
        assert!(Problem::Empty.retry(1));
        assert!(Problem::Empty.retry(2));
        assert!(!Problem::Empty.retry(3));
        assert!(!Problem::Empty.retry(4));
        assert!(!Problem::Blocked.retry(1));
    }

    #[tokio::test]
    async fn missing_parameters_cannot_become_a_default_action() {
        for (reason, expected) in [
            ("tool_calls", Some(Problem::InvalidCall)),
            ("tool_use", None),
        ] {
            let (tx, rx) = tokio::sync::mpsc::channel(2);
            tx.send(StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: Some("list_dir".into()),
                arguments_delta: None,
            })
            .await
            .unwrap();
            tx.send(StreamEvent::Done {
                finish_reason: Some(reason.into()),
            })
            .await
            .unwrap();
            let mut reply = Reply::default();
            reply.read(rx, |_| {}).await.unwrap();
            assert_eq!(reply.problem(), expected);
        }
    }

    #[test]
    fn terminal_status_overrides_text_and_even_well_formed_tools() {
        let mut reply = Reply {
            content: "partial".into(),
            ..Default::default()
        };
        assert_eq!(reply.problem(), None);
        reply.finish_reason = Some("tool_calls".into());
        assert_eq!(reply.problem(), Some(Problem::MissingCalls));
        reply.tool_calls.push(MessageToolCall {
            id: "a".into(),
            name: "write_file".into(),
            arguments: json!({"path":"x"}),
        });
        assert_eq!(reply.problem(), None);
        for reason in [
            "length",
            "max_tokens",
            "MAX_TOKENS",
            "max_output_tokens",
            "incomplete",
        ] {
            reply.finish_reason = Some(reason.into());
            assert_eq!(reply.problem(), Some(Problem::Truncated));
        }
        for reason in ["SAFETY", "content_filter", "refusal", "RECITATION"] {
            reply.finish_reason = Some(reason.into());
            assert_eq!(reply.problem(), Some(Problem::Blocked));
        }
    }

    #[test]
    fn fallback_does_not_turn_broken_json_into_an_empty_object_or_drop_bad_calls() {
        for bad in [
            json!({"name":"edit_file","arguments":"{"}),
            json!({"arguments":"{}"}),
            json!({"name":"edit_file","arguments":"null"}),
        ] {
            let raw = json!({"choices":[{"finish_reason":"tool_calls","message":{"tool_calls":[
                {"id":"one","function":{"name":"write_file","arguments":"{}"}},
                {"id":"two","function":bad}
            ]}}]});
            let reply = Reply::from(ChatCompletionsProvider::extract_chat_response(&raw).unwrap());
            assert_eq!(reply.problem(), Some(Problem::InvalidCall));
        }
        let raw = json!({"choices":[{"finish_reason":"stop","message":{"refusal":"declined"}}]});
        let reply = Reply::from(ChatCompletionsProvider::extract_chat_response(&raw).unwrap());
        assert_eq!(reply.problem(), Some(Problem::Blocked));
    }
}
