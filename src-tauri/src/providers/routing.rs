//! Route-level schema negotiation and stream admission, independent of desktop UI.
use super::base::{scope_provider_call, BaseProvider, ProviderCallOptions, StreamEvent};
use crate::error::{VivianError, VivianResult};
use parking_lot::RwLock;
use serde_json::Value;
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

pub(crate) const FIRST_OUTPUT_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const FIRST_OUTPUT_TIMEOUT_MESSAGE: &str = "Provider first-output timeout";
const MAX_LEADING_EVENTS: usize = 64;

pub async fn with_candidate_schema<T, F, Fut>(
    provider: &dyn BaseProvider,
    broken: &RwLock<HashSet<String>>,
    persist: impl Fn(&HashSet<String>),
    schema: Option<Value>,
    mut operation: F,
) -> VivianResult<T>
where
    F: FnMut(Option<Value>) -> Fut,
    Fut: Future<Output = VivianResult<T>>,
{
    let identity = provider.provider_identity();
    let schema_requested = schema.is_some();
    let mut schema = schema.filter(|_| !broken.read().contains(&identity));
    loop {
        let options = ProviderCallOptions {
            json_schema: schema.clone().map(Arc::new),
            disable_json_schema: schema.is_none(),
            // Schema downgrade must not hit an answer cached with strict enabled.
            response_cache_allowed: schema_requested.then_some(false),
            ..Default::default()
        };
        let result = scope_provider_call(options, operation(schema.clone())).await;
        if schema.is_some() && result.as_ref().err().is_some_and(is_strict_error) {
            // Invalid user schemas are not evidence that the model lacks
            // structured-output support. Only remember explicit rejection.
            if result.as_ref().err().is_some_and(is_schema_unsupported) {
                let mut broken = broken.write();
                if broken.insert(identity.clone()) {
                    persist(&broken);
                }
            }
            schema = None;
            continue;
        }
        return result;
    }
}

/// A candidate gets one deadline for opening, schema negotiation and first output.
/// Once admitted, the stream is governed by the provider's own transport policy.
pub async fn with_candidate_stream<F, Fut>(
    provider: &dyn BaseProvider,
    broken: &RwLock<HashSet<String>>,
    persist: impl Fn(&HashSet<String>),
    schema: Option<Value>,
    open: F,
) -> VivianResult<mpsc::Receiver<StreamEvent>>
where
    F: FnMut(Option<Value>) -> Fut,
    Fut: Future<Output = VivianResult<mpsc::Receiver<StreamEvent>>>,
{
    with_candidate_stream_timeout(
        provider,
        broken,
        persist,
        schema,
        FIRST_OUTPUT_TIMEOUT,
        open,
    )
    .await
}

pub async fn with_candidate_stream_timeout<F, Fut>(
    provider: &dyn BaseProvider,
    broken: &RwLock<HashSet<String>>,
    persist: impl Fn(&HashSet<String>),
    schema: Option<Value>,
    first_output_timeout: Duration,
    mut open: F,
) -> VivianResult<mpsc::Receiver<StreamEvent>>
where
    F: FnMut(Option<Value>) -> Fut,
    Fut: Future<Output = VivianResult<mpsc::Receiver<StreamEvent>>>,
{
    let candidate_deadline = Instant::now() + first_output_timeout;
    let deadline = ProviderCallOptions::current()
        .request_budget
        .map_or(candidate_deadline, |budget| candidate_deadline.min(budget.deadline()));
    let timeout = || VivianError::Timeout(FIRST_OUTPUT_TIMEOUT_MESSAGE.into());
    if deadline <= Instant::now() {
        return Err(timeout());
    }
    let operation = with_candidate_schema(provider, broken, persist, schema, |schema| {
        let opening = open(schema);
        async { prime_stream(opening.await?).await }
    });
    tokio::time::timeout_at(deadline, operation)
        .await
        .map_err(|_| timeout())?
}

async fn prime_stream(
    mut source: mpsc::Receiver<StreamEvent>,
) -> VivianResult<mpsc::Receiver<StreamEvent>> {
    let mut pending = Vec::new();
    loop {
        let event = source
            .recv()
            .await
            .ok_or_else(|| VivianError::Provider("Provider returned an empty stream".into()))?;
        if let StreamEvent::Error { message } = event {
            return Err(VivianError::Provider(message));
        }
        if matches!(event, StreamEvent::Done { .. }) {
            return Err(VivianError::Provider(
                "Provider returned an empty stream".into(),
            ));
        }
        let useful = event.has_model_output();
        if !useful && pending.len() == MAX_LEADING_EVENTS {
            return Err(VivianError::Provider(
                "Provider returned too many events before output".into(),
            ));
        }
        pending.push(event);
        if useful {
            break;
        }
    }
    let (tx, rx) = mpsc::channel(32);
    tokio::spawn(async move {
        for event in pending {
            if tx.send(event).await.is_err() {
                return;
            }
        }
        loop {
            let event = tokio::select! {
                _ = tx.closed() => break,
                event = source.recv() => event,
            };
            let Some(event) = event else {
                break;
            };
            let terminal_error = matches!(event, StreamEvent::Error { .. });
            if tx.send(event).await.is_err() || terminal_error {
                break;
            }
        }
    });
    Ok(rx)
}

fn is_schema_unsupported(err: &VivianError) -> bool {
    let message = err.to_string().to_lowercase();
    [
        "unsupported",
        "not supported",
        "does not support",
        "not allowed",
        "unknown parameter",
        "unknown field",
        "unrecognized",
        "不支持",
    ]
    .iter()
    .any(|marker| message.contains(marker))
}

fn is_strict_error(err: &VivianError) -> bool {
    let msg = err.to_string();
    // 必须是 400 错误
    if !match err {
        VivianError::ProviderHttp { status, .. } => *status == 400,
        _ => msg.contains("400"), // Compatibility with plugin and WebSocket errors.
    } {
        return false;
    }
    // 检查 schema 相关关键词（覆盖 OpenAI / 豆包 / Gemini 的错误信息）
    const SCHEMA_KEYWORDS: &[&str] = &[
        "json_schema",
        "response_format",
        "responseschema",
        "response_schema",
        "structured output",
        "structured_output",
        "invalid schema",
        "schema validation",
        "strict",
        "$ref",
        "$defs",
    ];
    let lower = msg.to_lowercase();
    SCHEMA_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::base::RequestBudget;
    use serde_json::json;

    struct Mock;
    #[async_trait::async_trait]
    impl BaseProvider for Mock {
        async fn call_chat(
            &self,
            _: Vec<crate::types::response::ChatMessage>,
        ) -> VivianResult<String> {
            unreachable!()
        }
        async fn call_stream_chat(
            &self,
            _: Vec<crate::types::response::ChatMessage>,
            _: Option<Value>,
        ) -> VivianResult<mpsc::Receiver<StreamEvent>> {
            unreachable!()
        }
        fn get_model(&self) -> &str {
            "actual-fallback"
        }
        fn get_circuit_breaker_stats(&self) -> Value {
            json!({})
        }
    }

    #[tokio::test]
    async fn unsupported_schema_is_candidate_local_and_outer_schema_is_cleared() {
        let broken = RwLock::new(HashSet::new());
        let mut attempts = 0;
        scope_provider_call(
            ProviderCallOptions {
                json_schema: Some(Arc::new(json!({"type":"object"}))),
                ..Default::default()
            },
            with_candidate_schema(
                &Mock,
                &broken,
                |_| {},
                Some(json!({"type":"object"})),
                |_| {
                    attempts += 1;
                    let attempt = attempts;
                    async move {
                        if attempt == 1 {
                            assert!(ProviderCallOptions::current_json_schema().is_some());
                            Err(VivianError::ProviderHttp {
                                status: 400,
                                message: "unsupported responseSchema".into(),
                                retry_after_secs: None,
                            })
                        } else {
                            assert!(ProviderCallOptions::current_json_schema().is_none());
                            Ok(())
                        }
                    }
                },
            ),
        )
        .await
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(
            *broken.read(),
            HashSet::from(["actual-fallback".to_string()])
        );
    }

    #[tokio::test]
    async fn invalid_schema_is_not_cached_as_missing_model_capability() {
        let broken = RwLock::new(HashSet::new());
        let mut attempts = 0;
        with_candidate_schema(
            &Mock,
            &broken,
            |_| panic!("must not persist invalid schema"),
            Some(json!({"type":"object"})),
            |_| {
                attempts += 1;
                std::future::ready(if attempts == 1 {
                    Err(VivianError::ProviderHttp {
                        status: 400,
                        message: "invalid schema: missing required field".into(),
                        retry_after_secs: None,
                    })
                } else {
                    Ok(())
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(attempts, 2);
        assert!(broken.read().is_empty());
    }

    #[tokio::test]
    async fn stream_commits_only_useful_output_and_replays_leading_usage_once() {
        let (tx, rx) = mpsc::channel(4);
        tx.send(StreamEvent::Usage {
            input_tokens: 2,
            output_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        })
        .await
        .unwrap();
        tx.send(StreamEvent::Text {
            content: "你好😀".into(),
        })
        .await
        .unwrap();
        tx.send(StreamEvent::Error {
            message: "late failure".into(),
        })
        .await
        .unwrap();
        drop(tx);
        let mut rx = prime_stream(rx).await.unwrap();
        assert!(matches!(rx.recv().await, Some(StreamEvent::Usage { .. })));
        assert!(
            matches!(rx.recv().await, Some(StreamEvent::Text { content }) if content == "你好😀")
        );
        assert!(matches!(rx.recv().await, Some(StreamEvent::Error { .. })));
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn early_error_and_empty_done_never_commit_a_route() {
        for event in [
            StreamEvent::Error {
                message: "early failure".into(),
            },
            StreamEvent::Done {
                finish_reason: None,
            },
        ] {
            let (tx, rx) = mpsc::channel(1);
            tx.send(event).await.unwrap();
            drop(tx);
            assert!(prime_stream(rx).await.is_err());
        }
    }

    #[tokio::test]
    async fn first_output_deadline_bounds_provider_opening() {
        let broken = RwLock::new(HashSet::new());
        let result = scope_provider_call(
            ProviderCallOptions {
                request_budget: Some(Arc::new(RequestBudget::new(Duration::from_millis(30), 1))),
                ..Default::default()
            },
            with_candidate_stream(&Mock, &broken, |_| {}, None, |_| std::future::pending()),
        )
        .await;
        assert!(matches!(result, Err(VivianError::Timeout(message)) if message.contains("first-output")));
    }

    #[tokio::test]
    async fn metadata_does_not_admit_a_stalled_stream_and_timeout_closes_its_receiver() {
        let (tx, rx) = mpsc::channel(4);
        tx.send(StreamEvent::Thinking { content: " \n".into() }).await.unwrap();
        tx.send(StreamEvent::ToolCallDelta {
            index: 0,
            id: Some("call-id".into()),
            name: None,
            arguments_delta: Some(String::new()),
        }).await.unwrap();
        let mut rx = Some(rx);
        let broken = RwLock::new(HashSet::new());
        let result = scope_provider_call(
            ProviderCallOptions {
                request_budget: Some(Arc::new(RequestBudget::new(Duration::from_millis(30), 1))),
                ..Default::default()
            },
            with_candidate_stream(&Mock, &broken, |_| {}, None, |_| {
                std::future::ready(Ok(rx.take().unwrap()))
            }),
        )
        .await;
        assert!(matches!(result, Err(VivianError::Timeout(message)) if message.contains("first-output")));
        assert!(tx.is_closed());
    }

    #[tokio::test]
    async fn reasoning_and_tool_output_admit_the_stream_and_replay_leading_deltas() {
        for output in [
            StreamEvent::Thinking { content: "working".into() },
            StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: Some("lookup".into()),
                arguments_delta: None,
            },
        ] {
            let (tx, rx) = mpsc::channel(4);
            tx.send(StreamEvent::Text { content: "\n".into() }).await.unwrap();
            tx.send(output).await.unwrap();
            let mut rx = prime_stream(rx).await.unwrap();
            assert!(matches!(rx.recv().await, Some(StreamEvent::Text { content }) if content == "\n"));
            assert!(rx.recv().await.unwrap().has_model_output());
            tx.send(StreamEvent::Done { finish_reason: None }).await.unwrap();
            assert!(matches!(rx.recv().await, Some(StreamEvent::Done { .. })));
        }
    }
}
