//! Work only on the serialized request, after provider/user mappings and before
//! transport encoding. Never traverse conversation data looking for field names.
use super::{Feature, Profile, Target};
use crate::providers::{base::ProviderBase, reasoning_profiles::SamplingProfile};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{collections::BTreeSet, future::Future};

#[derive(Default)]
pub(crate) struct Attempt {
    profile: Profile,
    probe: Option<Feature>,
    sent: Mutex<BTreeSet<Feature>>,
}

tokio::task_local! { static CURRENT: Attempt; }

pub(crate) fn probing() -> bool {
    CURRENT
        .try_with(|attempt| attempt.probe.is_some())
        .unwrap_or(false)
}

pub(crate) fn user_structured_output_override() -> Option<bool> {
    CURRENT
        .try_with(|attempt| {
            if attempt.profile.pinned(Feature::StructuredOutput) {
                Some(attempt.profile.features.get(&Feature::StructuredOutput) == Some(&super::Support::Supported))
            } else {
                None
            }
        })
        .unwrap_or(None)
}

pub(crate) fn cache_tag() -> u64 {
    CURRENT
        .try_with(|a| {
            a.profile
                .features
                .keys()
                .filter(|f| !a.profile.allows(**f))
                .fold(0, |bits, f| bits | (1u64 << (*f as u8)))
        })
        .unwrap_or_default()
}

impl Attempt {
    pub(crate) async fn run<T>(
        profile: Profile,
        future: impl Future<Output = T>,
    ) -> (T, BTreeSet<Feature>) {
        Self::scoped(profile, None, future).await
    }
    pub(super) async fn scoped<T>(
        profile: Profile,
        probe: Option<Feature>,
        future: impl Future<Output = T>,
    ) -> (T, BTreeSet<Feature>) {
        CURRENT
            .scope(
                Self {
                    profile,
                    probe,
                    ..Self::default()
                },
                async {
                    let result = future.await;
                    (
                        result,
                        CURRENT.with(|attempt| std::mem::take(&mut *attempt.sent.lock())),
                    )
                },
            )
            .await
    }

    fn apply(&self, body: &mut Value, sampling: &SamplingProfile) {
        let mut sent = self.sent.lock();
        filter_body(body, &self.profile, sampling, &mut sent);
    }
}

pub(crate) fn apply(
    base: &ProviderBase,
    protocol: &str,
    sampling: &SamplingProfile,
    body: &mut Value,
) {
    if CURRENT
        .try_with(|attempt| attempt.apply(body, sampling))
        .is_ok()
    {
        return;
    }
    let protocol = base
        .native
        .as_ref()
        .map_or(protocol, |n| n.protocol.codec.protocol());
    let profile = Target::new(protocol, &base.base_url, &base.model).profile();
    filter_body(body, &profile, sampling, &mut BTreeSet::new());
}

fn optional(
    body: &mut Value,
    path: &str,
    feature: Feature,
    profile: &Profile,
    sent: &mut BTreeSet<Feature>,
) {
    let Some((parent, key)) = path.rsplit_once('/') else {
        return;
    };
    let Some(fields) = body.pointer_mut(parent).and_then(Value::as_object_mut) else {
        return;
    };
    if !fields.contains_key(key) {
        return;
    }
    if profile.allows(feature) {
        sent.insert(feature);
    } else {
        fields.remove(key);
    }
}

fn filter_body(
    body: &mut Value,
    profile: &Profile,
    sampling: &SamplingProfile,
    sent: &mut BTreeSet<Feature>,
) {
    use Feature::*;
    let params = if body.get("agent").is_some_and(Value::is_object) {
        &mut body["agent"]
    } else {
        body
    };
    if CURRENT
        .try_with(|attempt| attempt.probe == Some(Vision))
        .unwrap_or(false)
        && ["input", "contents", "messages"].iter().any(|field| {
            params
                .get(field)
                .is_some_and(|v| v.to_string().contains(super::probe::RED_PNG))
        })
    {
        sent.insert(Vision);
    }
    if let Some(path) = &sampling.temperature_path {
        optional(params, path, Temperature, profile, sent);
    }
    // A rejected length limit must never silently become an unbounded request.
    if profile.chat_limits
        && params["max_tokens"].is_u64()
        && params.get("max_completion_tokens").is_none()
    {
        if profile.allows(MaxTokens) {
            sent.insert(MaxTokens);
        } else if let Some(fields) = params.as_object_mut() {
            if let Some(limit) = fields.remove("max_tokens") {
                fields.insert("max_completion_tokens".into(), limit);
            }
        }
    }
    for (field, feature) in [
        ("/temperature", Temperature),
        ("/generationConfig/temperature", Temperature),
        ("/generation_config/temperature", Temperature),
        ("/parameter/chat/temperature", Temperature),
        ("/top_p", TopP),
        ("/generationConfig/topP", TopP),
        ("/generation_config/top_p", TopP),
        ("/presence_penalty", PresencePenalty),
        ("/generationConfig/presencePenalty", PresencePenalty),
        ("/frequency_penalty", FrequencyPenalty),
        ("/generationConfig/frequencyPenalty", FrequencyPenalty),
        ("/stream_options", StreamOptions),
        ("/thinking", Reasoning),
        ("/reasoning", Reasoning),
        ("/enable_thinking", Reasoning),
        ("/reasoning_effort", Reasoning),
        ("/generationConfig/thinkingConfig", Reasoning),
        ("/generation_config/thinking_level", Reasoning),
        ("/generation_config/thinking_budget", Reasoning),
        ("/output_config/effort", Reasoning),
    ] {
        optional(params, field, feature, profile, sent);
    }
    if params["parallel_tool_calls"] == true {
        optional(params, "/parallel_tool_calls", ParallelTools, profile, sent);
    }
    // Do not remove a whole tool, tool_choice or its required fields.
    if let Some(tools) = params.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools {
            for field in ["function_declarations", "functionDeclarations"] {
                if let Some(declarations) = tool.get_mut(field).and_then(Value::as_array_mut) {
                    declarations
                        .iter_mut()
                        .for_each(|d| declaration(d, profile, sent));
                }
            }
            if let Some(function) = tool.get_mut("function") {
                declaration(function, profile, sent);
            } else if tool.get("name").is_some() {
                declaration(tool, profile, sent);
            }
        }
    }
    for path in ["/response_format", "/text/format"] {
        let Some(format) = params.pointer_mut(path) else {
            continue;
        };
        if format["type"] == "json_schema"
            && !profile.allows(StructuredOutput)
            && profile.allows(JsonMode)
        {
            *format = json!({"type":"json_object"});
        }
        match format["type"].as_str() {
            Some("json_schema") => {
                sent.insert(StructuredOutput);
            }
            Some("json_object") => {
                sent.insert(JsonMode);
            }
            _ => {}
        }
    }
    if let Some(config) = params
        .get_mut("generationConfig")
        .and_then(Value::as_object_mut)
    {
        if !profile.allows(StructuredOutput) && profile.allows(JsonMode) {
            config.remove("responseSchema");
            config.remove("responseJsonSchema");
        }
        if config.contains_key("responseSchema") || config.contains_key("responseJsonSchema") {
            sent.insert(StructuredOutput);
        } else if config
            .get("responseMimeType")
            .is_some_and(|v| v == "application/json")
        {
            sent.insert(JsonMode);
        }
    }
}

// Also used for declarative protocols placing Gemini declarations under custom paths.
pub(crate) fn filter_declarations(declarations: &mut [Value]) {
    let mut profile = CURRENT.try_with(|a| a.profile.clone()).unwrap_or_default();
    profile
        .features
        .entry(Feature::AdditionalProperties)
        .or_insert(super::Support::Unsupported);
    let mut sent = BTreeSet::new();
    for d in declarations {
        declaration(d, &profile, &mut sent);
    }
    let _ = CURRENT.try_with(|a| a.sent.lock().extend(sent));
}

fn declaration(tool: &mut Value, profile: &Profile, sent: &mut BTreeSet<Feature>) {
    let strict = tool["strict"] == true;
    if tool["name"] == "emit_response" && tool.get("input_schema").is_some() {
        sent.insert(Feature::StructuredOutput);
    }
    for name in ["parameters", "input_schema"] {
        if let Some(schema) = tool.get_mut(name) {
            sent.insert(Feature::Tools);
            schema_node(schema, strict, profile, sent);
        }
    }
}

// Properties, definition names, enum values and defaults are user data, not schema keywords.
fn schema_node(value: &mut Value, strict: bool, profile: &Profile, sent: &mut BTreeSet<Feature>) {
    use Feature::*;
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    for (name, feature) in [
        ("additionalProperties", AdditionalProperties),
        ("default", SchemaDefault),
        ("examples", SchemaExamples),
        ("title", SchemaTitle),
        ("$schema", SchemaDialect),
    ] {
        if fields.contains_key(name) && !(strict && feature == AdditionalProperties) {
            if profile.allows(feature) {
                sent.insert(feature);
            } else {
                fields.remove(name);
            }
        }
    }
    for name in [
        "properties",
        "patternProperties",
        "definitions",
        "$defs",
        "dependentSchemas",
    ] {
        if let Some(children) = fields.get_mut(name).and_then(Value::as_object_mut) {
            for child in children.values_mut() {
                schema_node(child, strict, profile, sent);
            }
        }
    }
    for name in [
        "items",
        "prefixItems",
        "anyOf",
        "allOf",
        "oneOf",
        "not",
        "contains",
        "if",
        "then",
        "else",
        "additionalProperties",
    ] {
        if let Some(child) = fields.get_mut(name) {
            if let Value::Array(children) = child {
                for item in children {
                    schema_node(item, strict, profile, sent);
                }
            } else {
                schema_node(child, strict, profile, sent);
            }
        }
    }
}
