//! Only a normal primary click on an inspected navigation link may run
//! without the default prompt. The renderer rechecks this proof on dispatch.
use super::types::ToolUseContext;
use crate::desktop_native::safety::{is_risky_control, sensitive_context_text};
use serde_json::Value;

fn single_click(args: &Value) -> bool {
    args["index"].is_u64()
        && args.get("button").is_none_or(|v| v == "left")
        && args.get("click_count").is_none_or(|v| v.as_u64() == Some(1))
        && args.as_object().is_some_and(|fields| {
            fields.keys().all(|key| {
                matches!(key.as_str(), "index" | "button" | "click_count" | "tab_id" | "timeout_ms")
            })
        })
}

fn routine_link(args: &Value, proof: &Value) -> Option<()> {
    let tab = proof["tab_id"].as_str()?;
    let link = &proof["link"];
    if tab.is_empty()
        || !proof["generation"].is_u64()
        || args.get("tab_id").is_some_and(|v| v != tab)
        || args["index"].as_u64()? != link["index"].as_u64()?
        || !matches!(link["target"].as_str()?, "" | "_self" | "_blank")
    {
        return None;
    }
    let page = tauri::Url::parse(link["page"].as_str()?).ok()?;
    let href = tauri::Url::parse(link["href"].as_str()?).ok()?;
    for url in [&page, &href] {
        let decoded = urlencoding::decode(url.as_str()).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || super::permission::is_sensitive_url(&decoded)
        {
            return None;
        }
    }
    let name = link["name"].as_str()?;
    let path = urlencoding::decode(href.path()).ok()?;
    (page.origin() == href.origin()
        && (page.path(), page.query()) != (href.path(), href.query())
        && !sensitive_context_text(link["title"].as_str()?)
        && !sensitive_context_text(&path)
        && !sensitive_context_text(name)
        && !is_risky_control(name, "", "button", false))
        .then_some(())
}

pub(super) async fn review(args: &Value, ctx: &ToolUseContext) -> Option<Value> {
    if ctx.agent_kind != "chat"
        || ctx.unattended
        || ctx.subagent_depth != 0
        || !matches!(ctx.channel.as_str(), "direct" | "broadcast")
        || ctx.session_id.is_empty()
        || ctx.char_id.is_empty()
        || ctx.user_message.as_deref().is_none_or(|s| s.trim().is_empty())
        || !single_click(args)
    {
        return None;
    }
    let owner = format!("{}:{}", ctx.char_id, ctx.session_id);
    let bridge = crate::browser_bridge::tools::global_bridge()?;
    let raw = bridge
        .request_tool("browser_review_link", args, std::time::Duration::from_secs(2), Some(&owner))
        .await.ok()?;
    let proof = serde_json::from_str(&raw).ok()?;
    routine_link(args, &proof)?;
    Some(proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn routine_navigation_is_bound_to_target_and_document() {
        let args = json!({"index":3, "tab_id":"live"});
        let mut proof = json!({"tab_id":"live","generation":1,"link":{
            "index":3,"target":"_blank","title":"Explore","name":"Watch a film",
            "page":"https://example.org/","href":"https://example.org/watch/42"
        }});
        assert!(single_click(&args));
        assert!(routine_link(&args, &proof).is_some());
        assert!(routine_link(&json!({"index":4}), &proof).is_none());
        assert!(routine_link(&json!({"index":3,"tab_id":"other"}), &proof).is_none());
        for dest in ["https://other.example.org/watch", "https://example.org:8080/v",
            "https://example.org/#watch", "https://example.org/%70ayment",
            "https://user@example.org/watch", "javascript:alert(1)"] {
            proof["link"]["href"] = json!(dest);
            assert!(routine_link(&args, &proof).is_none(), "{dest}");
        }
        proof["link"]["href"] = json!("https://example.org/articles/3");
        proof["link"]["name"] = json!("第一章");
        assert!(routine_link(&args, &proof).is_some());
        proof["link"]["name"] = json!("确认支付");
        assert!(routine_link(&args, &proof).is_none());
        proof["link"] = Value::Null;
        assert!(routine_link(&args, &proof).is_none());
    }

    #[test]
    fn only_single_primary_clicks_are_eligible() {
        assert!(single_click(&json!({"index":0,"button":"left","click_count":1})));
        assert!(!single_click(&json!({"index":1,"button":"right"})));
        assert!(!single_click(&json!({"index":1,"click_count":2})));
        assert!(!single_click(&json!({"index":1,"_checked_link":{}})));
    }
}
