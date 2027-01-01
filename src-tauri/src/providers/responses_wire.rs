//! Responses API tool replies, shared by OpenAI, compatible endpoints and Doubao.
use super::{
    base::{response_usage, ChatResponse, StreamEvent, StructuredToolCall},
    native_protocol::{decode_event, NativeBinding},
    sse::{event_stream, StreamTimeouts},
    thinking_stripper::{strip_thinking_segments, ThinkingStreamStripper},
    web_citations,
};
use crate::error::{VivianError, VivianResult};
use futures::{Stream, StreamExt};
use serde_json::Value;
use std::{collections::HashSet, sync::Arc};
use tokio::sync::mpsc;

fn terminal_reason(response: &Value, incomplete: bool, refused: bool, tools: bool) -> &'static str {
    if refused || response["incomplete_details"]["reason"] == "content_filter" {
        "refusal"
    } else if incomplete || response["status"] == "incomplete" {
        "incomplete"
    } else if tools {
        "tool_calls"
    } else {
        "stop"
    }
}

fn refused(response: &Value) -> bool {
    response["output"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|item| {
            item["content"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|part| part["type"] == "refusal")
        })
}

pub(super) fn extract(json: &Value) -> VivianResult<ChatResponse> {
    if matches!(
        json["status"].as_str(),
        Some("failed" | "cancelled" | "in_progress" | "queued")
    ) {
        return Err(VivianError::Provider(
            json["error"]["message"]
                .as_str()
                .unwrap_or("Responses API 返回失败状态")
                .to_owned(),
        ));
    }
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut tool_calls = Vec::new();
    let blocked = refused(json);
    if !blocked && json["status"] != "incomplete" {
        for item in json["output"].as_array().into_iter().flatten() {
            match item["type"].as_str() {
                Some("message") => {
                    for part in item["content"].as_array().into_iter().flatten() {
                        if part["type"] == "output_text" {
                            content.push_str(part["text"].as_str().unwrap_or_default());
                        }
                    }
                }
                Some("reasoning") => {
                    for part in item["summary"].as_array().into_iter().flatten() {
                        if part["type"] == "summary_text" {
                            reasoning.push_str(part["text"].as_str().unwrap_or_default());
                        }
                    }
                }
                Some("function_call") => {
                    let args = item["arguments"].as_str().unwrap_or_default();
                    tool_calls.push(StructuredToolCall {
                        id: item["call_id"].as_str().unwrap_or_default().into(),
                        name: item["name"].as_str().unwrap_or_default().into(),
                        arguments: serde_json::from_str(args).unwrap_or(Value::Null),
                    });
                }
                _ => {}
            }
        }
        if content.is_empty() {
            content.push_str(json["output_text"].as_str().unwrap_or_default());
        }
        content = strip_thinking_segments(&content);
        if !content.trim().is_empty() {
            content = web_citations::attach(&content, &web_citations::sources(json));
        }
    }
    Ok(ChatResponse {
        finish_reason: Some(terminal_reason(json, false, blocked, !tool_calls.is_empty()).into()),
        content,
        tool_calls,
        reasoning: (!reasoning.is_empty()).then_some(reasoning),
        raw: json.clone(),
    })
}

pub(super) fn extract_text(json: &Value) -> VivianResult<String> {
    let reply = extract(json)?;
    if matches!(
        reply.finish_reason.as_deref(),
        Some("incomplete" | "refusal")
    ) {
        return Err(VivianError::Provider("Responses API 未返回完整答复".into()));
    }
    Ok(reply.content)
}

/// The SSE decoder already returns UTF-8-safe JSON frames. Consume them directly
/// instead of encoding each frame as text and parsing the same JSON again.
pub(super) fn stream<S, B, E>(
    bytes: S,
    native: Option<Arc<NativeBinding>>,
    strip_thinking: bool,
) -> mpsc::Receiver<StreamEvent>
where
    S: Stream<Item = Result<B, E>> + Send + 'static,
    B: AsRef<[u8]> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let (tx, rx) = mpsc::channel(64);
    tokio::spawn(async move {
        let mut frames = event_stream(bytes, None, StreamTimeouts::default());
        let mut stripper = strip_thinking.then(ThinkingStreamStripper::new);
        let mut calls = HashSet::new();
        let mut arguments = HashSet::new();
        let mut blocked = false;
        let mut reason = loop {
            let frame = tokio::select! {
                _ = tx.closed() => return,
                next = frames.next() => match next {
                    Some(Ok(frame)) => frame,
                    Some(Err(message)) => {
                        let _ = tx.send(StreamEvent::Error { message }).await;
                        return;
                    }
                    None => {
                        let _ = tx.send(StreamEvent::Error { message: "stream ended before completion".into() }).await;
                        return;
                    }
                }
            };
            if frame.data.trim() == "[DONE]" {
                break terminal_reason(&Value::Null, false, blocked, !calls.is_empty());
            }
            let Some(json) = frame.json else { continue };
            let json = decode_event(&native, json);
            let sources = web_citations::sources(&json);
            if !sources.is_empty() && tx.send(StreamEvent::WebSources { sources }).await.is_err() {
                return;
            }
            let kind = json["type"]
                .as_str()
                .or(frame.event.as_deref())
                .unwrap_or_default();
            let index = json["output_index"].as_u64().unwrap_or_default() as usize;
            let event = match kind {
                "response.output_text.delta" => {
                    let text = json["delta"].as_str().unwrap_or_default();
                    let content = match &mut stripper {
                        Some(s) => s.feed(text),
                        None => text.to_owned(),
                    };
                    if content.is_empty() {
                        continue;
                    }
                    StreamEvent::Text { content }
                }
                "response.reasoning_summary_text.delta" => StreamEvent::Thinking {
                    content: json["delta"].as_str().unwrap_or_default().into(),
                },
                "response.refusal.delta" | "response.refusal.done" => {
                    blocked = true;
                    continue;
                }
                "response.output_item.added" | "response.output_item.done"
                    if json["item"]["type"] == "function_call" =>
                {
                    // A gateway may supply just the complete item, or both the
                    // deltas and the final item. Emit each field exactly once.
                    let item = &json["item"];
                    let new_call = calls.insert(index);
                    let args = item["arguments"]
                        .as_str()
                        .filter(|s| !s.is_empty() && kind.ends_with(".done"))
                        .filter(|_| arguments.insert(index));
                    if !new_call && args.is_none() {
                        continue;
                    }
                    StreamEvent::ToolCallDelta {
                        index,
                        id: item["call_id"]
                            .as_str()
                            .filter(|_| new_call)
                            .map(String::from),
                        name: item["name"].as_str().filter(|_| new_call).map(String::from),
                        arguments_delta: args.map(String::from),
                    }
                }
                "response.function_call_arguments.delta"
                | "response.function_call_arguments.done" => {
                    // Some gateways only send the full argument string at .done.
                    // Never append it twice or retain a second copy of the deltas.
                    let field = if kind.ends_with(".done") {
                        if arguments.contains(&index) {
                            continue;
                        }
                        "arguments"
                    } else {
                        "delta"
                    };
                    let Some(delta) = json[field].as_str().filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    arguments.insert(index);
                    StreamEvent::ToolCallDelta {
                        index,
                        id: None,
                        name: None,
                        arguments_delta: Some(delta.into()),
                    }
                }
                "response.completed" | "response.incomplete" => {
                    let response = &json["response"];
                    if let Some(usage) = response_usage(response).or_else(|| response_usage(&json))
                    {
                        let _ = tx.send(usage).await;
                    }
                    blocked |= refused(response);
                    break terminal_reason(
                        response,
                        kind == "response.incomplete",
                        blocked,
                        !calls.is_empty(),
                    );
                }
                "response.failed" | "response.cancelled" | "error" => {
                    let message = json["response"]["error"]["message"]
                        .as_str()
                        .unwrap_or("Responses API 流式失败");
                    let _ = tx
                        .send(StreamEvent::Error {
                            message: message.into(),
                        })
                        .await;
                    return;
                }
                _ => continue,
            };
            if tx.send(event).await.is_err() {
                return;
            }
        };
        if reason == "tool_calls" && calls != arguments {
            reason = "malformed_function_call";
        }
        if let Some(mut s) = stripper {
            let content = s.flush();
            if !content.is_empty() {
                let _ = tx.send(StreamEvent::Text { content }).await;
            }
        }
        let _ = tx
            .send(StreamEvent::Done {
                finish_reason: Some(reason.into()),
            })
            .await;
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::work_response::{Problem, Reply};
    use serde_json::json;

    fn frames(events: &[Value]) -> mpsc::Receiver<StreamEvent> {
        let bytes: Vec<_> = events
            .iter()
            .flat_map(|e| format!("data:{e}\r\n\r\n").into_bytes())
            .collect();
        let chunks: Vec<_> = bytes
            .chunks(7)
            .map(|c| Ok::<_, String>(c.to_vec()))
            .collect();
        stream(futures::stream::iter(chunks), None, true)
    }

    #[tokio::test]
    async fn interleaved_calls_commit_in_order_and_done_does_not_duplicate_arguments() {
        let rx = frames(&[
            json!({"type":"response.output_text.delta","delta":"检查文件"}),
            json!({"type":"response.output_item.added","output_index":3,"item":{"type":"function_call","name":"glob","call_id":"b"}}),
            json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","name":"read_file","call_id":"a"}}),
            json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"path\":"}),
            json!({"type":"response.function_call_arguments.done","output_index":3,"arguments":"{}"}),
            json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"\"测试.rs\"}"}),
            json!({"type":"response.function_call_arguments.done","output_index":1,"arguments":"{\"path\":\"测试.rs\"}"}),
            json!({"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":20,"output_tokens":5}}}),
        ]);
        let mut reply = Reply::default();
        let mut usage = vec![];
        reply
            .read(rx, |event| {
                if let StreamEvent::Usage { output_tokens, .. } = event {
                    usage.push(*output_tokens);
                }
            })
            .await
            .unwrap();
        assert_eq!(usage, [5]);
        assert_eq!(reply.problem(), None);
        assert_eq!(reply.content, "检查文件");
        assert_eq!(reply.tool_calls.len(), 2);
        assert_eq!(reply.tool_calls[0].id, "a");
        assert_eq!(reply.tool_calls[0].arguments, json!({"path":"测试.rs"}));
        assert_eq!(reply.tool_calls[1].arguments, json!({}));
    }

    #[tokio::test]
    async fn complete_item_alone_supplies_the_call_once() {
        let item = json!({"type":"response.output_item.done","output_index":2,"item":{
            "type":"function_call","call_id":"check","name":"list_dir","arguments":"{}"
        }});
        let mut reply = Reply::default();
        reply
            .read(
                frames(&[item.clone(), item, json!({"type":"response.completed"})]),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(reply.problem(), None);
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].id, "check");
        assert_eq!(reply.tool_calls[0].arguments, json!({}));
    }

    #[tokio::test]
    async fn an_announced_write_cannot_commit_on_eof_missing_arguments_or_cutoff() {
        let start = json!({"type":"response.output_item.added","item":{"type":"function_call","name":"write_file","call_id":"a"}});
        let args =
            json!({"type":"response.function_call_arguments.delta","delta":"{\"path\":\"x\"}"});
        let mut reply = Reply::default();
        assert!(reply
            .read(frames(&[start.clone(), args.clone()]), |_| {})
            .await
            .is_err());
        assert!(reply.tool_calls.is_empty());
        let mut reply = Reply::default();
        reply
            .read(
                frames(&[start.clone(), json!({"type":"response.completed"})]),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(reply.problem(), Some(Problem::InvalidCall));
        let mut reply = Reply::default();
        reply.read(frames(&[start, args, json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}})]), |_| {}).await.unwrap();
        assert_eq!(reply.problem(), Some(Problem::Truncated));
    }

    #[tokio::test]
    async fn explicit_refusal_and_cutoff_have_the_same_outcome_on_both_transports() {
        for (response, expected) in [
            (
                json!({"status":"incomplete","incomplete_details":{"reason":"content_filter"}}),
                Problem::Blocked,
            ),
            (
                json!({"status":"completed","output":[{"type":"message","content":[{"type":"refusal","refusal":"declined"}]}]}),
                Problem::Blocked,
            ),
            (
                json!({"status":"incomplete","output_text":"unfinished"}),
                Problem::Truncated,
            ),
        ] {
            let mut reply = Reply::default();
            reply
                .read(
                    frames(&[json!({"type":"response.completed","response":response})]),
                    |_| {},
                )
                .await
                .unwrap();
            assert_eq!(reply.problem(), Some(expected));
            assert_eq!(
                Reply::from(extract(&response).unwrap()).problem(),
                Some(expected)
            );
            assert!(extract_text(&response).is_err());
        }
    }

    #[tokio::test]
    async fn cancellation_releases_an_idle_upstream() {
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<Vec<u8>, String>>();
        let body = futures::stream::once(async move { rx.await.unwrap() });
        let consumer = stream(body, None, false);
        drop(consumer);
        let mut tx = tx;
        tokio::time::timeout(std::time::Duration::from_secs(2), tx.closed())
            .await
            .unwrap();
    }
}
