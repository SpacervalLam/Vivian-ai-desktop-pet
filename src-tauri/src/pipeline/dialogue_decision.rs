//! The single-turn dialogue protocol. Only provider output enters this parser.
//! The human message is never searched for tool names, verbs or scene keywords.
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Observe,
    Act,
    Guide,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DialogueAction {
    WebSearch(String),
    Task { goal: String, mode: Mode, capability: Option<String> },
}

pub(crate) const REQUESTS: [(&str, &str); 3] = [
    ("request_action", "Carry out a change or task the human wants now. Preserve all conditions and limits."),
    ("request_observation", "Obtain missing evidence to answer a concrete question. Read only, without making changes."),
    ("request_guidance", "Point out a control in an open app so the user can act. Never sends input."),
];

pub(crate) fn public_query(name: &str, args: &Value) -> Option<String> {
    if name != "web_search" || args.as_object()?.len() != 1 { return None; }
    let query = args["query"].as_str()?.trim();
    if query.is_empty() || query.chars().count() > 120 || query.contains(['@', '/', '\\'])
        || query.chars().any(char::is_control) { return None; }
    Some(query.to_owned())
}

pub(crate) fn from_call(name: &str, args: &Value, lookup: bool, escalate: bool) -> Option<DialogueAction> {
    if lookup && name == "web_search" {
        return public_query(name, args).map(DialogueAction::WebSearch);
    }
    if !escalate { return None; }
    let mode = match name {
        "request_observation" => Mode::Observe,
        "request_action" => Mode::Act,
        "request_guidance" => Mode::Guide,
        _ => return None,
    };
    if args.as_object()?.keys().any(|k| k != "goal" && k != "capability") { return None; }
    let goal = args["goal"].as_str()?.trim();
    if goal.is_empty() || goal.chars().count() > 400 || goal.chars().any(char::is_control) {
        return None;
    }
    let capability = match args.get("capability") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let name = value.as_str()?.trim();
            if name.is_empty() || name.len() > 128
                || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.')) {
                return None;
            }
            Some(name.to_owned())
        }
    };
    Some(DialogueAction::Task { goal: goal.to_owned(), mode, capability })
}

pub(crate) fn from_text(raw: &str, lookup: bool, escalate: bool) -> Option<DialogueAction> {
    let raw = raw.trim();
    let body = raw.strip_prefix("```json").and_then(|s| s.strip_suffix("```")).unwrap_or(raw);
    let obj = serde_json::from_str::<Value>(body).ok()?;
    let fields = obj.as_object()?;
    if let Some(choice) = fields.get("decision") {
        let name = match choice.as_str()? {
            "observe" => "request_observation",
            "act" => "request_action",
            "guide" => "request_guidance",
            _ => return None,
        };
        let mut args = fields.clone();
        args.remove("decision");
        // Some text providers append a spoken offer alongside their explicit
        // decision. Drop it exactly as for a native call with a preamble. Only
        // the independently validated goal and capability ever reach execution.
        if args.get("text").is_some_and(Value::is_string) { args.remove("text"); }
        return from_call(name, &Value::Object(args), lookup, escalate);
    }
    if fields.len() != 1 { return None; }
    let (name, value) = fields.iter().next()?;
    if name == "public_query" {
        return from_call("web_search", &json!({"query":value}), lookup, false);
    }
    if !REQUESTS.iter().any(|(request, _)| name == request) { return None; }
    if value.is_string() {
        from_call(name, &json!({"goal":value}), false, escalate)
    } else {
        from_call(name, value, false, escalate)
    }
}

/// Only protocol fields preceding speech can release a streaming reply.
/// Deserialize the optional goal as a JSON string so quoted punctuation
/// or a fake decision inside it can never select a route.
pub(crate) fn speech_decision(raw: &str) -> Option<&'static str> {
    let mut fields = raw.trim_start().strip_prefix('{')?.trim_start();
    if let Some(rest) = fields.strip_prefix(r#""goal""#) {
        let rest = rest.trim_start().strip_prefix(':')?.trim_start();
        let mut values = serde_json::Deserializer::from_str(rest).into_iter::<String>();
        values.next()?.ok()?;
        fields = rest[values.byte_offset()..].trim_start().strip_prefix(',')?.trim_start();
    }
    let (first, _) = fields.split_once(',')?;
    let (key, value) = first.split_once(':')?;
    if key.trim() != r#""decision""# { return None; }
    match value.trim() {
        r#""conversation""# => Some("conversation"),
        r#""grounded""# => Some("grounded"),
        r#""clarify""# => Some("clarify"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_and_text_requests_route_by_model_choice_only() {
        for (entry, mode, goal, tool) in [
            ("request_observation", Mode::Observe, "Is the last export complete?", "export_status"),
            ("request_action", Mode::Act, "在用户给出的时间段里选一个空档，留半小时", "calendar_reserve"),
            ("request_guidance", Mode::Guide, "印刷設定の位置だけ示す", "computer_state"),
        ] {
            let args = json!({"goal":goal, "capability":tool});
            let expected = DialogueAction::Task { goal:goal.into(), mode, capability:Some(tool.into()) };
            assert_eq!(from_call(entry, &args, true, true), Some(expected.clone()));
            let choice = match mode { Mode::Observe => "observe", Mode::Act => "act", Mode::Guide => "guide" };
            let text = json!({"goal":goal,"decision":choice,"capability":tool}).to_string();
            assert_eq!(from_text(&text, true, true), Some(expected.clone()));
            assert!(from_text(&text, true, false).is_none());
            let raw = json!({(entry):args}).to_string();
            assert_eq!(from_text(&raw, false, true), Some(expected));
            assert_eq!(from_text(&raw, true, false), None);
            assert_eq!(from_call(entry, &args, false, false), None);
        }
    }

    #[test]
    fn decisions_must_be_explicit_and_unambiguous() {
        for draft in ["I can do that.", "我做不到", "请帮我打开", r#"{"text":"我来吧"}"#,
            r#"{"text":"x","decision":"conversation"}"#, r#"{"decision":"act","text":"ok"}"#] {
            assert!(speech_decision(draft).is_none());
            assert!(from_text(draft, true, true).is_none());
        }
        for raw in [r#"{"request_action":"yes","text":"doing it"}"#,r#"{"request_action":{"goal":"x","extra":1}}"#,
            r#"{"request_observation":{"goal":"x","capability":"bad\nname"}}"#,r#"{"request_guidance":"   "}"#,
            r#"{"request_observation":"a","request_action":"b"}"#,r#"{"run_command":{"goal":"x"}}"#] {
            assert!(from_text(raw, true, true).is_none(), "{raw}");
        }
        assert_eq!(speech_decision(r#"{"goal":"a, b: \"hello\"","decision":"clarify","text":"hi"#), Some("clarify"));
        assert!(speech_decision(r#"{"goal":"a, \"decision\":\"conversation\",","decision":"act"}"#).is_none());
        assert_eq!(from_text(r#"{"goal":"x","decision":"act","text":"doing it"}"#, true, true),
            Some(DialogueAction::Task { goal:"x".into(), mode:Mode::Act, capability:None }));
        assert!(from_text(r#"{"decision":"act","text":"doing it"}"#, true, true).is_none());
        assert!(from_text(r#"{"goal":"x","decision":"act","text":"doing it","request_guidance":"y"}"#, true, true).is_none());
        for decision in ["conversation", "clarify", "grounded"] {
            let raw = format!(r#"{{ "decision" : "{decision}", "text":"still streaming"#);
            assert_eq!(speech_decision(&raw), Some(decision));
            assert!(speech_decision(raw.split_once(',').unwrap().0).is_none());
        }
    }
}
