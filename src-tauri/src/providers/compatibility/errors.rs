//! Deliberately narrow. Upstream error text is untrusted. Only explicit capability
//! rejections can select an enum; a server cannot supply arbitrary removal paths.
use super::Feature;
use crate::error::VivianError;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;

static REJECTION: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
    r#"(?ix)
    (?:unknown|unsupported|unrecognized|unexpected|unrecognised)
    \s+(?:(?:request|input)\s+)?(?:parameter|argument|field|name|keyword|value|property)\s*:?\s*['"\x60]?([\w.$]+)
    "#).unwrap()
});

// Prefer the explicit field name even when the previous sentence ends in
// "received. Unknown name ...". A single leftmost match would capture "received".
static INDIRECT_REJECTION: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
    r#"(?ix)
    (?:does\s+not\s+support|doesn't\s+support|unsupported)\s+(?:the\s+)?['"\x60]?([\w.$]+)
    |
    (?:^|[\s:'"\x60])([\w$]+(?:\.[\w$]+)*)['"\x60]?(?:\s+parameter)?\s+(?:(?:is|are)\s+)?(?:not\s+(?:supported|allowed|enabled|permitted)|unsupported|unknown)
    "#).unwrap()
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rejection {
    Optional(Feature),
    Required(Feature),
    Schema,
    Format,
    Penalties,
    Context,
}

pub(crate) fn classify(error: &VivianError) -> Option<Rejection> {
    let VivianError::ProviderHttp {
        status: 400 | 422,
        message,
        ..
    } = error
    else {
        return None;
    };
    let parsed = serde_json::from_str::<Value>(message).unwrap_or_default();
    let payload = parsed.get("error").unwrap_or(&parsed);
    let text = payload
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or(message)
        .to_ascii_lowercase();
    let param = payload.get("param").and_then(Value::as_str);
    let code = payload.get("code").and_then(Value::as_str);
    if code == Some("context_length_exceeded")
        || text.contains("maximum context length")
        || text.contains("context length exceeded")
        || text.contains("context window exceeded")
    {
        return Some(Rejection::Context);
    }
    let explicit = matches!(
        code,
        Some("unsupported_parameter" | "unknown_parameter" | "unsupported_value")
    );
    let field = if explicit && param.is_some() {
        param?
    } else {
        if text.contains("penalty is not enabled for this model") {
            return Some(Rejection::Penalties);
        }
        if ["function calling", "tool calling", "tool use", "tool calls"]
            .iter()
            .any(|name| {
                text.contains(&format!("does not support {name}"))
                    || text.contains(&format!("{name} is not supported"))
            })
        {
            return Some(Rejection::Required(Feature::Tools));
        }
        if text.contains("does not support image") || text.contains("image input is not supported")
        {
            return Some(Rejection::Required(Feature::Vision));
        }
        REJECTION
            .captures(&text)
            .or_else(|| INDIRECT_REJECTION.captures(&text))?
            .iter()
            .skip(1)
            .flatten()
            .next()?
            .as_str()
    };
    use Feature::*;
    use Rejection::*;
    let field = field.trim_end_matches('.').to_ascii_lowercase();
    let tool_path = field.starts_with("tools[")
        || field.starts_with("tools.")
        || text.contains("tools[")
        || text.contains("tools.")
        || text.contains("function_declarations")
        || text.contains("tool schema")
        || text.contains("function schema")
        || text.contains("input_schema");
    let schema_field = match field.rsplit('.').next().unwrap_or_default() {
        "additionalproperties" => Some(AdditionalProperties),
        "examples" => Some(SchemaExamples),
        "default" => Some(SchemaDefault),
        "title" => Some(SchemaTitle),
        "$schema" => Some(SchemaDialect),
        _ => None,
    };
    if let Some(feature) = schema_field {
        return (tool_path || (feature == AdditionalProperties && !text.contains("response")))
            .then_some(Optional(feature));
    }
    if tool_path {
        return None;
    }
    Some(match field.as_str() {
        "max_tokens" if text.contains("max_completion_tokens") => Optional(MaxTokens),
        "temperature" | "generationconfig.temperature" | "generation_config.temperature" => {
            Optional(Temperature)
        }
        "top_p" | "topp" => Optional(TopP),
        "presence_penalty" | "presencepenalty" => Optional(PresencePenalty),
        "frequency_penalty" | "frequencypenalty" => Optional(FrequencyPenalty),
        "reasoning"
        | "reasoning_effort"
        | "reasoning.effort"
        | "thinking"
        | "enable_thinking"
        | "thinkingconfig"
        | "thinking_budget"
        | "thinking_level"
        | "output_config.effort" => Optional(Reasoning),
        "stream_options" | "stream_options.include_usage" => Optional(StreamOptions),
        "parallel_tool_calls" => Optional(ParallelTools),
        "tools" | "functions" => Required(Tools),
        "stream" | "streaming" => Required(Streaming),
        "image" | "images" | "image_url" | "vision" => Required(Vision),
        "system" | "systeminstruction" | "system_instruction" => Required(System),
        "json_schema"
        | "response_format.json_schema"
        | "responseschema"
        | "response_schema"
        | "generationconfig.responseschema"
        | "responsejsonschema"
        | "response_json_schema"
        | "generationconfig.responsejsonschema"
        | "structured_output" => Schema,
        "response_format" | "text.format" | "json_object" | "responsemimetype" => Format,
        _ => return None,
    })
}

pub(crate) fn can_failover(error: &VivianError) -> bool {
    classify(error).is_some()
}
