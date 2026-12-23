//! Opt-in, bounded tests on a single user-selected endpoint. Only synthetic
//! messages are sent. Tool calls are inspected as data and never dispatched.
use super::{classify, Attempt, Feature, Features, Profile, Rejection, Source, Support, Target};
use crate::error::{VivianError, VivianResult};
use crate::providers::base::{
    scope_provider_call, BaseProvider, ProviderCallOptions, RequestBudget, StreamEvent,
    ToolDefinition,
};
use crate::providers::reasoning::{ReasoningEffort, ReasoningPreference};
use crate::types::response::{ChatMessage, MessageImage};
use serde::Serialize;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::time::{timeout, Instant};

const TESTS: &[Feature] = &[
    Feature::Chat,
    Feature::System,
    Feature::Streaming,
    Feature::Tools,
    Feature::StreamingTools,
    Feature::ParallelTools,
    Feature::AdditionalProperties,
    Feature::StructuredOutput,
    Feature::Vision,
    Feature::PresencePenalty,
    Feature::FrequencyPenalty,
    Feature::Reasoning,
];
pub(super) const RED_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAb0lEQVR4nO3PAQkAAAyEwO9feoshgnABdLep8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3IPanc8OLDQitxAAAAAElFTkSuQmCC";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub feature: Feature,
    pub support: Support,
    pub elapsed_ms: u64,
    pub http_status: Option<u16>,
    pub reason: Option<&'static str>,
}

fn tool(extra: bool) -> ToolDefinition {
    let mut parameters = json!({
        "type":"object","properties":{"code":{"type":"integer"}},"required":["code"]
    });
    if extra {
        parameters["additionalProperties"] = json!(false);
    }
    ToolDefinition {
        name: "probe_echo".into(),
        description: "Echo a number for a protocol test".into(),
        parameters,
    }
}

async fn exercise(provider: &dyn BaseProvider, feature: Feature) -> VivianResult<bool> {
    use Feature::*;
    let ping = || vec![ChatMessage::user("Reply only OK.")];
    let tools_prompt = || {
        vec![ChatMessage::user(if feature == ParallelTools {
            "Call probe_echo twice in one response, with codes 17 and 29. No text."
        } else {
            "Call probe_echo once with code 17. No text."
        })]
    };
    match feature {
        Streaming | StreamingTools => {
            let mut rx = if feature == StreamingTools {
                provider
                    .stream_with_tools(tools_prompt(), vec![tool(false)])
                    .await?
            } else {
                provider.call_stream_chat(ping(), None).await?
            };
            let mut text = false;
            let mut args = String::new();
            let mut named = false;
            while let Some(event) = rx.recv().await {
                match event {
                    StreamEvent::Error { message } => return Err(VivianError::Provider(message)),
                    StreamEvent::Text { content } => text |= !content.trim().is_empty(),
                    StreamEvent::ToolCallDelta {
                        index: 0,
                        name,
                        arguments_delta,
                        ..
                    } => {
                        named |= name.as_deref() == Some("probe_echo");
                        if args.len() > 1024 {
                            return Ok(false);
                        }
                        args.push_str(arguments_delta.as_deref().unwrap_or_default());
                    }
                    StreamEvent::Done { .. } => break,
                    _ => {}
                }
            }
            Ok(if feature == StreamingTools {
                named && serde_json::from_str::<Value>(&args).is_ok_and(|v| v["code"] == 17)
            } else {
                text
            })
        }
        Tools | AdditionalProperties | ParallelTools => {
            let bound = provider.bind_tools(vec![tool(feature == AdditionalProperties)])?;
            let reply = bound.invoke(tools_prompt()).await?;
            let has = |n: i32| {
                reply
                    .tool_calls
                    .iter()
                    .any(|call| call.name == "probe_echo" && call.arguments["code"] == n)
            };
            Ok(has(17) && (feature != ParallelTools || has(29)))
        }
        StructuredOutput | JsonMode => {
            let schema = json!({"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false});
            let reply = provider
                .call_chat_with_search(
                    vec![ChatMessage::user(
                        "Return only a JSON object with ok set to true.",
                    )],
                    false,
                    Some(schema),
                )
                .await?;
            Ok(serde_json::from_str::<Value>(&reply).is_ok_and(|v| v == json!({"ok":true})))
        }
        System => Ok(provider
            .call_chat(vec![
                ChatMessage::system("Answer exactly CODE17."),
                ChatMessage::user("Give the code."),
            ])
            .await?
            .trim()
            == "CODE17"),
        Vision => {
            let image = MessageImage {
                media_type: "image/png".into(),
                data: RED_PNG.into(),
                ..Default::default()
            };
            let answer = provider
                .call_chat(vec![ChatMessage::user_with_images(
                    "Name the solid color in one English word.",
                    vec![image],
                )])
                .await?;
            Ok(answer
                .trim()
                .trim_end_matches('.')
                .eq_ignore_ascii_case("red"))
        }
        _ => Ok(!provider.call_chat(ping()).await?.trim().is_empty()),
    }
}

pub async fn run(provider: &dyn BaseProvider) -> Result<Vec<Finding>, String> {
    use Feature::*;
    let target = Target::provider(provider);
    if !target.stateless() {
        return Err("probeUnavailable".into());
    }
    let mut findings = Vec::new();
    let mut observations = Features::new();
    let budget = Arc::new(RequestBudget::new(Duration::from_secs(90), TESTS.len()));
    let mut profile = target.profile();
    let mut tests = std::collections::VecDeque::from(TESTS.to_vec());
    while let Some(test) = tests.pop_front() {
        if budget.exhausted() || findings.len() >= TESTS.len() {
            break;
        }
        let feature = if test == StructuredOutput
            && !provider.supports_structured_output()
            && provider.supports_json_mode()
        {
            JsonMode
        } else {
            test
        };
        if matches!(
            feature,
            Tools | StreamingTools | AdditionalProperties | ParallelTools
        ) && (!provider.supports_native_function_calling()
            || (feature != Tools && observations.get(&Tools) == Some(&Support::Unsupported)))
        {
            continue;
        }
        if feature == StructuredOutput && !provider.supports_structured_output() {
            continue;
        }
        let mut raw: Profile = profile.clone();
        // Re-probe previously rejected features without changing live routing.
        raw.set(feature, Support::Supported, Source::Probe);
        let opts = ProviderCallOptions {
            include_framework_instructions: Some(false),
            response_cache_allowed: Some(false),
            enable_search: Some(false),
            max_tokens: Some(96),
            request_budget: Some(budget.clone()),
            reasoning: Some(if feature == Reasoning {
                ReasoningPreference::on(Some(ReasoningEffort::Low))
            } else {
                ReasoningPreference::AUTO
            }),
            presence_penalty: (feature == PresencePenalty).then_some(0.1),
            frequency_penalty: (feature == FrequencyPenalty).then_some(0.1),
            ..Default::default()
        };
        let started = Instant::now();
        let (reply, sent) = Attempt::scoped(
            raw,
            Some(feature),
            timeout(
                Duration::from_secs(15).min(budget.deadline().saturating_duration_since(started)),
                scope_provider_call(opts, exercise(provider, feature)),
            ),
        )
        .await;
        let mut status = None;
        let mut stop = false;
        let mut reason = None;
        let support = match reply {
            Ok(Ok(true))
                if matches!(
                    feature,
                    PresencePenalty
                        | FrequencyPenalty
                        | Reasoning
                        | AdditionalProperties
                        | StructuredOutput
                        | JsonMode
                        | Vision
                ) && !sent.contains(&feature) =>
            {
                reason = Some("notSent");
                Support::Unknown
            }
            Ok(Ok(true)) => {
                if feature == Chat && sent.contains(&Temperature) {
                    observations.insert(Temperature, Support::Supported);
                }
                Support::Supported
            }
            Ok(Ok(false)) => {
                reason = Some("inconclusive");
                Support::Unknown
            }
            Ok(Err(error)) => {
                if let VivianError::ProviderHttp { status: code, .. } = &error {
                    status = Some(*code);
                }
                stop = !matches!(status, Some(400 | 422));
                reason = Some("rejected");
                match classify(&error) {
                    Some(Rejection::Required(f))
                        if f == feature
                            || (feature == StreamingTools && matches!(f, Streaming | Tools)) =>
                    {
                        Support::Unsupported
                    }
                    Some(Rejection::Optional(f)) if sent.contains(&f) => {
                        if feature == Chat && !observations.contains_key(&f) {
                            observations.insert(f, Support::Unsupported);
                            profile.set(f, Support::Unsupported, Source::Probe);
                            findings.push(Finding {
                                feature: f,
                                support: Support::Unsupported,
                                elapsed_ms: started.elapsed().as_millis() as u64,
                                http_status: status,
                                reason,
                            });
                            tests.push_front(Chat);
                            continue;
                        }
                        observations.insert(f, Support::Unsupported);
                        profile.set(f, Support::Unsupported, Source::Probe);
                        if f == feature {
                            Support::Unsupported
                        } else {
                            Support::Unknown
                        }
                    }
                    Some(Rejection::Penalties)
                        if matches!(feature, PresencePenalty | FrequencyPenalty)
                            && sent.contains(&feature) =>
                    {
                        Support::Unsupported
                    }
                    Some(Rejection::Schema | Rejection::Format)
                        if matches!(feature, StructuredOutput | JsonMode)
                            && sent.contains(&feature) =>
                    {
                        Support::Unsupported
                    }
                    _ => Support::Unknown,
                }
            }
            Err(_) => {
                stop = true;
                reason = Some("timeout");
                Support::Unknown
            }
        };
        if support != Support::Unknown {
            observations.insert(feature, support);
        }
        findings.push(Finding {
            feature,
            support,
            elapsed_ms: started.elapsed().as_millis() as u64,
            http_status: status,
            reason,
        });
        if stop || (feature == Chat && support != Support::Supported) {
            break;
        }
    }
    super::store::record(&target.key, observations, Source::Probe)?;
    Ok(findings)
}
