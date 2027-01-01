use super::*;
use crate::error::VivianError;
use crate::providers::base::{BaseProvider, ProviderBase, StreamEvent};
use crate::providers::routing::with_candidate_schema;
use crate::types::response::ChatMessage;
use serde_json::{json, Value};
use std::collections::HashSet;

fn rejected(message: &str) -> VivianError {
    VivianError::ProviderHttp {
        status: 400,
        message: message.into(),
        retry_after_secs: None,
    }
}

struct Fixture(ProviderBase);

impl Fixture {
    fn new(name: &str) -> Self {
        Self(ProviderBase::new(
            "".into(),
            format!("https://{name}.invalid/api"),
            "model".into(),
            0.7,
            100,
        ))
    }
}

#[async_trait::async_trait]
impl BaseProvider for Fixture {
    fn get_model(&self) -> &str {
        &self.0.model
    }
    fn get_endpoint(&self) -> &str {
        &self.0.base_url
    }
    fn compatibility_protocol(&self) -> &str {
        "chat_completions"
    }
    fn get_circuit_breaker_stats(&self) -> Value {
        json!({})
    }
    fn supports_structured_output(&self) -> bool {
        true
    }
    fn supports_json_mode(&self) -> bool {
        true
    }
    async fn call_chat(&self, _: Vec<ChatMessage>) -> crate::error::VivianResult<String> {
        unreachable!()
    }
    async fn call_stream_chat(
        &self,
        _: Vec<ChatMessage>,
        _: Option<Value>,
    ) -> crate::error::VivianResult<tokio::sync::mpsc::Receiver<StreamEvent>> {
        unreachable!()
    }
}

#[test]
fn error_matrix_limits_repairs_to_known_rejections() {
    use Feature::*;
    use Rejection::*;
    for (message, expected) in [
        (
            r#"{"error":{"message":"Invalid JSON payload received. Unknown name \"additionalProperties\" at 'tools[0].function_declarations[18].parameters': Cannot find field."}}"#,
            Some(Optional(AdditionalProperties)),
        ),
        (
            "Unsupported parameter: 'temperature'.",
            Some(Optional(Temperature)),
        ),
        (
            r#"{"error":{"code":"unsupported_value","param":"top_p"}}"#,
            Some(Optional(TopP)),
        ),
        (
            "'reasoning_effort' is not supported with this model",
            Some(Optional(Reasoning)),
        ),
        ("Penalty is not enabled for this model", Some(Penalties)),
        ("This model does not support tools", Some(Required(Tools))),
        (
            "Unknown field 'title' in tools[1].function.parameters",
            Some(Optional(SchemaTitle)),
        ),
        ("unsupported responseSchema", Some(Schema)),
        ("unsupported responseJsonSchema", Some(Schema)),
        (
            "unknown name 'temperature' at tools[0].parameters.properties",
            None,
        ),
        ("Invalid value for temperature. Valid range 0-1", None),
        ("unknown parameter: messages", None),
        ("invalid schema for tool 'temperature'", None),
        ("unknown field: api_key", None),
        ("invalid tool_call_id", None),
    ] {
        assert_eq!(classify(&rejected(message)), expected, "{message}");
    }
    for status in [401, 403, 409, 429, 500] {
        assert_eq!(
            classify(&VivianError::ProviderHttp {
                status,
                message: "unknown field: temperature".into(),
                retry_after_secs: None
            }),
            None
        );
    }
}

#[tokio::test]
async fn learns_only_successful_repairs_at_the_actual_endpoint() {
    let provider = Fixture::new("learn");
    let broken = RwLock::new(HashSet::new());
    let mut calls = 0;
    let make = || {
        provider.0.finalize_body(
            json!({"temperature":0.2,"presence_penalty":0.5,"messages":[{"temperature":1}]}),
        )
    };
    for _ in 0..2 {
        with_candidate_schema(
            &provider,
            &broken,
            |_| panic!(),
            None,
            |_| {
                calls += 1;
                let body = make();
                assert_eq!(body["messages"][0]["temperature"], 1);
                std::future::ready(if body.get("temperature").is_some() {
                    Err(rejected("unknown parameter: temperature"))
                } else if body.get("presence_penalty").is_some() {
                    Err(rejected("unsupported parameter: presence_penalty"))
                } else {
                    Ok(())
                })
            },
        )
        .await
        .unwrap();
    }
    assert_eq!(calls, 4);
    let target = Target::provider(&provider);
    assert!(!target.profile().allows(Feature::Temperature));
    for other in [
        Target::provider(&Fixture::new("other")),
        Target::new("gemini", provider.get_endpoint(), "model"),
        Target::new("chat_completions", provider.get_endpoint(), "other"),
    ] {
        assert!(other.profile().allows(Feature::Temperature));
    }
    set_overrides(
        &target,
        Features::from([(Feature::Temperature, Support::Supported)]),
    )
    .unwrap();
    assert!(target.profile().allows(Feature::Temperature));
    forget(&target).unwrap();
    assert!(target.profile().pinned(Feature::Temperature));
    assert!(target.profile().allows(Feature::PresencePenalty));
}

#[tokio::test]
async fn never_learns_a_failed_or_irrelevant_repair() {
    let provider = Fixture::new("bad");
    let broken = RwLock::new(HashSet::new());
    for (names, expected) in [
        (vec!["temperature", "top_p", "reasoning_effort"], 3),
        (vec!["presence_penalty"], 1),
    ] {
        let mut calls = 0;
        let result: Result<(), _> = with_candidate_schema(
            &provider,
            &broken,
            |_| panic!(),
            None,
            |_| {
                let _ = provider
                    .0
                    .finalize_body(json!({"temperature":1,"top_p":0.9,"reasoning_effort":"high"}));
                let field = names[calls];
                calls += 1;
                std::future::ready(Err(rejected(&format!("unsupported parameter: {field}"))))
            },
        )
        .await;
        assert!(result.is_err());
        assert_eq!(calls, expected);
        assert!(Target::provider(&provider).profile().features.is_empty());
    }
}

#[tokio::test]
async fn protocol_matrix_visits_schema_nodes_not_property_names_or_strict_tools() {
    let mut profile = Profile::default();
    for f in [
        Feature::AdditionalProperties,
        Feature::SchemaDefault,
        Feature::SchemaTitle,
        Feature::Temperature,
        Feature::Reasoning,
    ] {
        profile.set(f, Support::Unsupported, Source::Update);
    }
    let schema = json!({"type":"object","additionalProperties":false,"required":["title"],
        "properties":{"title":{"type":"string","title":"keep the name"},"temperature":{"type":"number","default":0.7},
            "rows":{"type":"array","items":{"anyOf":[{"type":"object","additionalProperties":true}]}}}});
    let provider = Fixture::new("matrix");
    for (tool, path) in [
        (
            json!({"function":{"name":"f","parameters":schema}}),
            "/function/parameters",
        ),
        (json!({"name":"f","parameters":schema}), "/parameters"),
        (json!({"name":"f","input_schema":schema}), "/input_schema"),
        (
            json!({"function_declarations":[{"name":"f","parameters":schema}]}),
            "/function_declarations/0/parameters",
        ),
        (
            json!({"functionDeclarations":[{"name":"f","parameters":schema}]}),
            "/functionDeclarations/0/parameters",
        ),
    ] {
        let (body, _) = Attempt::run(profile.clone(), async {
            provider.0.finalize_body(json!({
                "tools":[tool,{"name":"strict","strict":true,"parameters":schema}],
                "temperature":0.9,"generationConfig":{"temperature":0.3,"thinkingConfig":{"x":1}},
                "input":[{"reasoning":"receipt","temperature":0,"title":"preserve"}]
            }))
        })
        .await;
        let filtered = body["tools"][0].pointer(path).unwrap();
        assert!(filtered.get("additionalProperties").is_none());
        assert_eq!(filtered["properties"]["title"], json!({"type":"string"}));
        assert_eq!(filtered["required"], json!(["title"]));
        assert_eq!(
            filtered["properties"]["temperature"],
            json!({"type":"number"})
        );
        assert!(filtered["properties"]["rows"]["items"]["anyOf"][0]
            .get("additionalProperties")
            .is_none());
        assert_eq!(
            body["tools"][1]["parameters"]["additionalProperties"],
            false
        );
        assert_eq!(
            body["input"][0],
            json!({"reasoning":"receipt","temperature":0,"title":"preserve"})
        );
        assert!(body.get("temperature").is_none());
        assert_eq!(body["generationConfig"], json!({}));
    }
}

#[tokio::test]
async fn schema_rejection_downgrades_to_json_before_plain_and_persists_on_success() {
    let provider = Fixture::new("strict");
    let mut attempts = 0;
    let schema = json!({"type":"object"});
    for _ in 0..2 {
        with_candidate_schema(
            &provider,
            &RwLock::new(HashSet::new()),
            |_| panic!(),
            Some(schema.clone()),
            |requested| {
                attempts += 1;
                let body = provider.0.finalize_body(
                    json!({"text":{"format":{"type":"json_schema","schema":requested}}}),
                );
                let format = &body["text"]["format"];
                std::future::ready(if attempts == 1 {
                    assert_eq!(format["type"], "json_schema");
                    Err(rejected("unsupported parameter: json_schema"))
                } else {
                    assert_eq!(*format, json!({"type":"json_object"}));
                    assert_eq!(
                        *crate::providers::routing::downgraded_schema().unwrap(),
                        schema
                    );
                    Ok(())
                })
            },
        )
        .await
        .unwrap();
    }
    assert_eq!(attempts, 3);
}

#[tokio::test]
async fn abort_and_late_stream_errors_never_learn_or_replay() {
    use crate::providers::routing::with_candidate_stream;
    for complete in [false, true] {
        let provider = Fixture::new(if complete { "goodstream" } else { "badstream" });
        let mut calls = 0;
        let mut rx = with_candidate_stream(
            &provider,
            &RwLock::new(HashSet::new()),
            |_| panic!(),
            None,
            |_| {
                calls += 1;
                let body = provider.0.finalize_body(json!({"temperature":0.6}));
                async move {
                    if body.get("temperature").is_some() {
                        return Err(rejected("Unsupported parameter: temperature"));
                    }
                    let (tx, rx) = tokio::sync::mpsc::channel(2);
                    tx.send(StreamEvent::Text {
                        content: "started".into(),
                    })
                    .await
                    .unwrap();
                    tx.send(if complete {
                        StreamEvent::Done {
                            finish_reason: None,
                        }
                    } else {
                        StreamEvent::Error {
                            message: "400 unsupported parameter: reasoning_effort".into(),
                        }
                    })
                    .await
                    .unwrap();
                    Ok(rx)
                }
            },
        )
        .await
        .unwrap();
        assert!(matches!(rx.recv().await, Some(StreamEvent::Text { .. })));
        assert_eq!(
            matches!(rx.recv().await, Some(StreamEvent::Done { .. })),
            complete
        );
        assert!(rx.recv().await.is_none());
        assert_eq!(calls, 2);
        assert_eq!(
            Target::provider(&provider)
                .profile()
                .allows(Feature::Temperature),
            !complete
        );
    }
}

#[tokio::test]
async fn compaction_preserves_system_and_current_turn_and_never_drops_tool_receipts() {
    use crate::providers::routing::candidate_messages;
    let provider = Fixture::new("context");
    for history_has_tool in [false, true] {
        let mut messages = vec![
            ChatMessage::system("framework"),
            ChatMessage::user("old"),
            ChatMessage::assistant("reply"),
        ];
        if history_has_tool {
            messages.push(ChatMessage::tool_result("receipt", "id"));
        }
        messages.push(ChatMessage::user("latest"));
        let mut calls = 0;
        let result = with_candidate_schema(
            &provider,
            &RwLock::new(HashSet::new()),
            |_| panic!(),
            None,
            |_| {
                let actual = candidate_messages(&messages);
                calls += 1;
                assert_eq!(actual.first().unwrap().content, "framework");
                assert_eq!(actual.last().unwrap().content, "latest");
                std::future::ready(if actual.len() > 2 {
                    Err(rejected("maximum context length exceeded"))
                } else {
                    Ok(())
                })
            },
        )
        .await;
        assert_eq!(calls, if history_has_tool { 1 } else { 2 });
        assert_eq!(result.is_err(), history_has_tool);
    }
}

#[test]
fn endpoint_overrides_model_family_and_vendor_defaults() {
    let target = Target::new("gemini", "https://one.invalid/v1/", "models/Gemini-Helium");
    let parsed=serde_json::from_value(json!([
        {"id":"endpoint","protocol":"gemini","endpointHash":target.endpoint_hash,"features":{"temperature":"unsupported"}},
        {"id":"exact","protocol":"gemini","model":"gemini-helium","features":{"temperature":"supported"}},
        {"id":"series","protocol":"gemini","modelPrefix":"gemini-","features":{"temperature":"unknown"}},
        {"id":"vendor","protocol":"gemini","vendor":"Gemini","features":{"temperature":"unsupported"}}
    ])).unwrap();
    let order: Vec<_> = compile(parsed)
        .into_iter()
        .filter(|(r, s)| *s == Source::Update && r.matches(&target))
        .map(|(r, _)| r.id)
        .collect();
    assert_eq!(order, vec!["vendor", "series", "exact", "endpoint"]);
}

#[tokio::test]
async fn loopback_chat_api_exercises_active_probes_and_rejects_one_schema_keyword() {
    use crate::config::manager::ProviderConfig;
    use crate::providers::chat_completions::ChatCompletionsProvider;
    use axum::{http::StatusCode, response::IntoResponse, routing::post, Json, Router};
    use std::sync::Arc;
    let received = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let copy = received.clone();
    let server=Router::new().route("/chat/completions",post(move |Json(body):Json<Value>| {
        let received=copy.clone();
        async move {
            received.lock().push(body.clone());
            let tool=body["tools"][0]["function"]["name"]=="probe_echo";
            if tool && body["tools"][0]["function"]["parameters"].get("additionalProperties").is_some() {
                return (StatusCode::BAD_REQUEST,Json(json!({"error":{"message":"Unknown field 'additionalProperties' at tools[0].function.parameters"}}))).into_response();
            }
            let call=|n:i32|json!({"index":0,"type":"function","id":format!("c{n}"),
              "function":{"name":"probe_echo","arguments":json!({"code":n}).to_string()}});
            if body["stream"]==true {
                let delta=if tool {json!({"tool_calls":[call(17)]})}else{json!({"content":"OK"})};
                let payload=json!({"choices":[{"delta":delta}]});
                return ([("content-type","text/event-stream")],format!("data: {payload}\n\ndata: [DONE]\n\n")).into_response();
            }
            let text=if body["messages"][0]["role"]=="system" {"CODE17"}
                else if body["response_format"]["type"]=="json_object" {r#"{"ok":true}"#}
                else if body["messages"][0]["content"].is_array() {"red"} else {"OK"};
            let message=if tool { json!({"tool_calls":[call(17),call(29)]}) }else{json!({"role":"assistant","content":text})};
            Json(json!({"choices":[{"message":message,"finish_reason":"stop"}]})).into_response()
        }
    }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(socket, server).await.unwrap() });
    let provider = ChatCompletionsProvider::new(
        &ProviderConfig {
            base_url: url,
            api_key: String::new(),
            model: "mock-probe".into(),
        },
        0.7,
        16,
        None,
        Some(reqwest::Client::builder().no_proxy().build().unwrap()),
    );
    let schema = json!({"type":"object","required":["ok"]});
    with_candidate_schema(
        &provider,
        &RwLock::new(HashSet::new()),
        |_| panic!(),
        Some(schema.clone()),
        |requested| {
            assert_eq!(requested.as_ref(), Some(&schema));
            assert_eq!(
                crate::providers::routing::downgraded_schema().as_deref(),
                Some(&schema)
            );
            let messages =
                crate::providers::routing::candidate_messages(&[ChatMessage::user("audit")]);
            provider.call_chat_with_search(messages, false, requested)
        },
    )
    .await
    .unwrap();
    let wire = received.lock().pop().unwrap();
    assert_eq!(wire["response_format"], json!({"type":"json_object"}));
    assert_eq!(wire["messages"][0]["role"], "system");
    assert!(wire["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains(&schema.to_string()));
    assert_eq!(wire["messages"][1]["content"], "audit");
    let findings = probe::run(&provider).await.unwrap();
    let answer = |feature| {
        findings
            .iter()
            .find(|f| f.feature == feature)
            .map(|f| f.support)
    };
    for feature in [
        Feature::Chat,
        Feature::System,
        Feature::Streaming,
        Feature::Tools,
        Feature::ParallelTools,
        Feature::StreamingTools,
        Feature::JsonMode,
        Feature::Vision,
        Feature::PresencePenalty,
        Feature::FrequencyPenalty,
    ] {
        assert_eq!(
            answer(feature),
            Some(Support::Supported),
            "{feature:?}: {findings:?}"
        );
    }
    assert_eq!(
        answer(Feature::AdditionalProperties),
        Some(Support::Unsupported)
    );
    let requests = received.lock();
    assert!(requests.len() <= 12);
    assert!(requests
        .iter()
        .all(|v| v["max_tokens"].as_u64().is_some_and(|n| n <= 96)));
    assert!(requests
        .iter()
        .all(|v| v.get("tools").is_none() || v["tools"][0]["function"]["name"] == "probe_echo"));
    assert!(!Target::provider(&provider)
        .profile()
        .allows(Feature::AdditionalProperties));
    task.abort();
}

#[tokio::test]
async fn shared_repair_budget_spans_candidates() {
    use crate::providers::routing::limit_repairs;
    let mut total = 0;
    limit_repairs(async {
        for name in ["first-budget","second-budget"] {
            let provider=Fixture::new(name);
            let result:Result<(),_> = with_candidate_schema(&provider,&RwLock::new(HashSet::new()), |_|panic!(),None, |_|{
                total+=1;
                let body=provider.0.finalize_body(json!({"temperature":1,"top_p":0.8,"stream_options":{"include_usage":true}}));
                let feature=["temperature","top_p","stream_options"].into_iter().find(|&f|body.get(f).is_some()).unwrap();
                std::future::ready(Err(rejected(&format!("unknown parameter: {feature}"))))
            }).await;
            assert!(result.is_err());
        }
    }).await;
    assert_eq!(total, 4);
}

#[tokio::test]
async fn token_limit_rename_preserves_cap_and_requires_explicit_replacement() {
    let provider = Fixture::new("max-tokens");
    let mut attempts = 0;
    let broken = RwLock::new(HashSet::new());
    with_candidate_schema(
        &provider,
        &broken,
        |_| panic!(),
        None,
        |_| {
            attempts += 1;
            let body = provider
                .0
                .finalize_body(json!({"max_tokens":123,"messages":[]}));
            std::future::ready(if attempts == 1 {
                assert_eq!(body["max_tokens"], 123);
                Err(rejected(
                    "Unsupported parameter: 'max_tokens'. Use 'max_completion_tokens' instead.",
                ))
            } else {
                assert_eq!(body["max_completion_tokens"], 123);
                assert!(body.get("max_tokens").is_none());
                Ok(())
            })
        },
    )
    .await
    .unwrap();
    assert_eq!(attempts, 2);
    assert_eq!(classify(&rejected("unknown parameter: max_tokens")), None);
}

#[tokio::test]
async fn explicit_tool_rejection_learned_only_after_successful_fallback() {
    use crate::providers::routing::limit_repairs;
    let primary = Fixture::new("no-tools");
    let fallback = Fixture::new("with-tools");
    let broken = RwLock::new(HashSet::new());
    let target = Target::provider(&primary);
    for succeeds in [false, true] {
        limit_repairs(async {
            let result: Result<(), _> = with_candidate_schema(
                &primary,
                &broken,
                |_| panic!(),
                None,
                |_| {
                    let body = primary.0.finalize_body(
                        json!({"tools":[{"name":"test","parameters":{"type":"object"}}]}),
                    );
                    assert_eq!(body["tools"][0]["name"], "test");
                    std::future::ready(Err(rejected("This model does not support tools")))
                },
            )
            .await;
            assert!(crate::providers::transport::may_failover(
                &result.unwrap_err()
            ));
            assert!(target.profile().allows(Feature::Tools));
            let _ = with_candidate_schema(
                &fallback,
                &broken,
                |_| panic!(),
                None,
                |_| {
                    std::future::ready(if succeeds {
                        Ok(())
                    } else {
                        Err(rejected("malformed request"))
                    })
                },
            )
            .await;
        })
        .await;
        assert_eq!(target.profile().allows(Feature::Tools), !succeeds);
        assert!(Target::provider(&fallback).profile().allows(Feature::Tools));
    }
}

#[tokio::test]
async fn gemini_http_400_repaired_once_and_reused_by_stream_without_reexecuting_tools() {
    use crate::providers::{
        base::ToolDefinition, gemini::GeminiProvider, routing::with_candidate_stream,
    };
    use axum::{http::StatusCode, response::IntoResponse, routing::post, Json, Router};
    let (audit, mut received) = tokio::sync::mpsc::channel(6);
    let app=Router::new().route("/v1beta/models/:method",post(move |axum::extract::OriginalUri(uri),Json(body):Json<Value>| async move {
        audit.send(body.clone()).await.unwrap();
        let params=&body["tools"][0]["function_declarations"][0]["parameters"];
        if params["properties"]["action"].get("title").is_some() {
            return (StatusCode::BAD_REQUEST,Json(json!({"error":{"code":400,"message":
                "Invalid JSON payload received. Unknown name \"title\" at 'tools[0].function_declarations[0].parameters.properties.action': Cannot find field."}}))).into_response();
        }
        let payload=json!({"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"probe_echo","args":{"action":"play"}}}]},"finishReason":"STOP"}]});
        if uri.path().ends_with(":streamGenerateContent") {
            ([("content-type","text/event-stream")],format!("data: {payload}\n\n")).into_response()
        } else {Json(payload).into_response()}
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = GeminiProvider::new(
        "test",
        "gemini-helium",
        &format!("http://{}", listener.local_addr().unwrap()),
        0.7,
        64,
        None,
        Some(reqwest::Client::builder().no_proxy().build().unwrap()),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let tools = vec![ToolDefinition {
        name: "probe_echo".into(),
        description: "Read-only protocol fixture".into(),
        parameters: json!({
            "type":"object","additionalProperties":false,"properties":{"action":{"type":"string","title":"Action"}},"required":["action"]
        }),
    }];
    let broken = RwLock::new(HashSet::new());
    let answer = with_candidate_schema(
        &provider,
        &broken,
        |_| panic!(),
        None,
        |_| {
            let bound = provider.bind_tools(tools.clone()).unwrap();
            async move { bound.invoke(vec![ChatMessage::user("test")]).await }
        },
    )
    .await
    .unwrap();
    assert_eq!(answer.tool_calls.len(), 1);
    assert_eq!(answer.tool_calls[0].name, "probe_echo");
    let mut stream = with_candidate_stream(
        &provider,
        &broken,
        |_| panic!(),
        None,
        |_| provider.stream_with_tools(vec![ChatMessage::user("test")], tools.clone()),
    )
    .await
    .unwrap();
    let mut calls = 0;
    while let Some(event) = stream.recv().await {
        if let StreamEvent::ToolCallDelta {
            name: Some(name), ..
        } = event
        {
            assert_eq!(name, "probe_echo");
            calls += 1;
        }
    }
    assert_eq!(calls, 1);
    for i in 0..3 {
        let body = received.try_recv().unwrap();
        let params = &body["tools"][0]["function_declarations"][0]["parameters"];
        assert!(params.get("additionalProperties").is_none());
        assert_eq!(
            params["properties"]["action"].get("title").is_some(),
            i == 0
        );
        assert_eq!(params["required"], json!(["action"]));
    }
    assert!(received.try_recv().is_err());
    assert_eq!(tools[0].parameters["additionalProperties"], false);
    task.abort();
}
