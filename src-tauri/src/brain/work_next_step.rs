//! 工作页回合完成后的「下一步高价值提示词建议」生成器。
//!
//! 职责：
//! - 仅在工作回合正常完成（Idle）且存在**具体、高价值**的下一步工作时，
//!   为输入框生成一条可直接按 Tab 接受的「用户视角提示词」。
//! - 严禁凑数：任务已完全闭环、纯简单问答、或在等用户补充缺失信息/做开放决策时，
//!   必须返回 `None`，保持输入框清爽。
//! - 只做输入提示，不进主对话历史，不阻塞回合结束事件。

use serde::Deserialize;
use serde_json::{json, Value};

/// 建议正文最大字符数（避免把输入框撑得过高）。
pub const MAX_SUGGESTION_CHARS: usize = 220;
/// 建议正文最小字符数（过短几乎都是无意义客套）。
const MIN_SUGGESTION_CHARS: usize = 6;
/// 触发评估所需的最小助手回复字符数。
const MIN_REPLY_CHARS: usize = 16;

/// 供提示词建议生成器消费的上下文快照（全量截断，避免长对话拖慢评估）。
#[derive(Debug, Clone)]
pub struct NextStepContext {
    pub goal: Option<String>,
    pub open_todos: Vec<String>,
    pub changed_files: Vec<String>,
    /// 最近几条对话（user / assistant），按时间正序。
    pub recent_turns: Vec<(String, String)>,
}

/// 严格 JSON Schema：约束模型只输出 `{ has_suggestion, suggestion }`。
pub fn suggestion_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "has_suggestion": {
                "type": "boolean",
                "description": "True ONLY when there is a concrete, specific, high-value next step that naturally follows this completed turn. False otherwise."
            },
            "suggestion": {
                "type": "string",
                "description": "The exact next user prompt to pre-fill in the composer input box if has_suggestion is true; empty string if false."
            }
        },
        "required": ["has_suggestion", "suggestion"]
    })
}

/// 系统提示词：高门槛、用户第一人称口吻、绝不凑数。
pub fn suggestion_instruction() -> &'static str {
    "你负责在工作助手刚刚完成一轮任务后，判断是否存在「高价值、具体、立即可执行」的下一步任务，\
     并为用户输入框生成一条可选的草稿提示词（用户按 Tab 即可直接填入发送）。\n\
     \n\
     严格门槛（不强制，宁缺毋滥）：\n\
     1. 只有在上下文里存在明确且高价值的下一步推进方向时，才设 has_suggestion=true，例如：\n\
        - 刚完成系列任务中的一步（如下一个动作/页面/模块/阶段很明确）；\n\
        - 助手在总结中明确指出当前边界、遗留项、未覆盖部分或自然的深化方向；\n\
        - 刚完成审计/方案/调研，下一步明确要动手实施或补全验证；\n\
        - 还有未完成的工作待办或自然的收尾联调/测试步骤。\n\
     2. 以下情况一律设 has_suggestion=false 且 suggestion=\"\"：\n\
        - 任务已完整闭环，没有明显值得继续做的下一步；\n\
        - 只是简单问答、寒暄、确认或查询；\n\
        - 助手正在反问用户提供缺失信息/凭证/主观偏好，无法替用户编造答案；\n\
        - 你只能想到空泛套话（如「继续优化」「检查一下」「还有什么问题吗」「帮我写测试」这类没有具体指向的泛泛之词）。\n\
     \n\
     写作风格（当 has_suggestion=true 时）：\n\
     - 必须直接用「用户对助手下达指令」的口吻写（例如「继续做下一个动作，生气也要保持三无的感觉」「继续完善，把鉴权算法、协议编解码器和通信状态机也彻底插件化…」），\
       绝不要写成助手口吻（「你可以让我…」「建议下一步…」）。\n\
     - 严格跟随用户最近一条消息所使用的语言（中文/英文/日文）。\n\
     - 紧扣本轮具体细节与上下文，1~2 句自然语言，不超过 140 个汉字（英文不超过 220 字符）。\n\
     - 纯文本输出：不要加引号、不要加「下一步：」等前缀、不要用 Markdown 列表或代码块。\n\
     - 仅输出符合 schema 的 JSON 对象。"
}

/// 判断本轮回复是否值得发起后台建议评估。
pub fn should_evaluate(latest_user: &str, latest_reply: &str) -> bool {
    let user = latest_user.trim();
    let reply = latest_reply.trim();
    if user.is_empty() || user.starts_with('/') {
        return false;
    }
    if reply.chars().count() < MIN_REPLY_CHARS {
        return false;
    }
    true
}

/// 构造发给模型的精简 JSON 载荷。
pub fn build_user_payload(ctx: &NextStepContext) -> String {
    let mut obj = serde_json::Map::new();
    if let Some(goal) = ctx.goal.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("goal".into(), json!(truncate_chars(goal, 300)));
    }
    if !ctx.open_todos.is_empty() {
        let todos: Vec<String> = ctx
            .open_todos
            .iter()
            .take(8)
            .map(|t| truncate_chars(t.trim(), 120))
            .collect();
        obj.insert("open_todos".into(), json!(todos));
    }
    if !ctx.changed_files.is_empty() {
        let files: Vec<String> = ctx
            .changed_files
            .iter()
            .take(12)
            .map(|f| truncate_chars(f.trim(), 120))
            .collect();
        obj.insert("changed_files".into(), json!(files));
    }
    let turns: Vec<Value> = ctx
        .recent_turns
        .iter()
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect();
    obj.insert("recent_conversation".into(), Value::Array(turns));
    Value::Object(obj).to_string()
}

#[derive(Debug, Deserialize)]
struct RawSuggestion {
    #[serde(default)]
    has_suggestion: bool,
    #[serde(default)]
    suggestion: String,
}

/// 解析并净化模型输出；无效、低价值或空建议一律返回 `None`。
pub fn parse_suggestion(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let json_slice = extract_json_object(trimmed)?;
    let parsed: RawSuggestion = serde_json::from_str(json_slice).ok()?;
    if !parsed.has_suggestion {
        return None;
    }
    sanitize_suggestion(&parsed.suggestion)
}

fn extract_json_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    (end >= start).then_some(&text[start..=end])
}

/// 去除多余引号、前缀、换行，过滤明显低价值套话。
pub fn sanitize_suggestion(raw: &str) -> Option<String> {
    // 合并换行与多余空白：中文标点/汉字衔接处不插多余空格，英文词间保留空格
    let mut joined = String::new();
    for line in raw.lines() {
        let part = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if part.is_empty() {
            continue;
        }
        if !joined.is_empty() {
            let prev = joined.chars().last();
            let next = part.chars().next();
            let cjk_boundary = prev.is_some_and(is_cjk_or_cjk_punct) && next.is_some_and(is_cjk_or_cjk_punct);
            if !cjk_boundary {
                joined.push(' ');
            }
        }
        joined.push_str(&part);
    }
    let mut s = joined.trim().to_string();
    if s.is_empty() {
        return None;
    }

    // 剥离模型可能误加的 meta 前缀
    for prefix in [
        "下一步建议：",
        "下一步建议:",
        "下一步提示词：",
        "下一步提示词:",
        "下一步：",
        "下一步:",
        "建议：",
        "建议:",
        "Next step:",
        "Next prompt:",
        "Suggestion:",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
        }
    }

    // 剥离成对首尾引号
    loop {
        let stripped = strip_matching_quotes(&s);
        if stripped.len() == s.len() {
            break;
        }
        s = stripped.trim().to_string();
    }

    if s.chars().count() < MIN_SUGGESTION_CHARS {
        return None;
    }

    // 拦截明显的空泛套话（无具体指向的填充句）
    if is_generic_fluff(&s) {
        return None;
    }

    // 超长截断（按字符边界安全截断）
    if s.chars().count() > MAX_SUGGESTION_CHARS {
        s = truncate_chars(&s, MAX_SUGGESTION_CHARS);
    }

    Some(s)
}

fn is_cjk_or_cjk_punct(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xFF00..=0xFFEF
    )
}

fn strip_matching_quotes(s: &str) -> &str {
    const PAIRS: [(&str, &str); 5] = [
        ("\"", "\""),
        ("'", "'"),
        ("“", "”"),
        ("「", "」"),
        ("『", "』"),
    ];
    for (open, close) in PAIRS {
        if let Some(inner) = s.strip_prefix(open).and_then(|v| v.strip_suffix(close)) {
            return inner;
        }
    }
    s
}

fn is_generic_fluff(s: &str) -> bool {
    let lower = s.trim().trim_end_matches(['。', '！', '!', '.', '？', '?']).to_lowercase();
    const BLOCKLIST: &[&str] = &[
        "继续",
        "继续吧",
        "继续优化",
        "继续完善",
        "帮我检查一下",
        "检查一下",
        "再检查一下",
        "还有什么问题吗",
        "还有其他问题吗",
        "谢谢",
        "好的",
        "好的，谢谢",
        "continue",
        "looks good",
        "thanks",
        "thank you",
        "please check",
        "keep going",
    ];
    BLOCKLIST.contains(&lower.as_str())
}

pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_high_value_json_and_strips_fences_and_quotes() {
        let raw = "```json\n{\"has_suggestion\": true, \"suggestion\": \"「继续做下一个动作，生气也要保持三无的感觉」\"}\n```";
        assert_eq!(
            parse_suggestion(raw).as_deref(),
            Some("继续做下一个动作，生气也要保持三无的感觉")
        );
    }

    #[test]
    fn returns_none_when_has_suggestion_is_false() {
        let raw = r#"{"has_suggestion": false, "suggestion": "继续优化一下"}"#;
        assert_eq!(parse_suggestion(raw), None);
    }

    #[test]
    fn rejects_generic_fluff_and_too_short() {
        assert_eq!(
            parse_suggestion(r#"{"has_suggestion": true, "suggestion": "继续优化。"}"#),
            None
        );
        assert_eq!(
            parse_suggestion(r#"{"has_suggestion": true, "suggestion": "好的"}"#),
            None
        );
        assert_eq!(
            parse_suggestion(r#"{"has_suggestion": true, "suggestion": "Continue."}"#),
            None
        );
    }

    #[test]
    fn strips_meta_prefixes_and_collapses_newlines() {
        let raw = r#"{"has_suggestion": true, "suggestion": "下一步建议：继续完善，\n把鉴权算法和协议编解码器也彻底插件化"}"#;
        assert_eq!(
            parse_suggestion(raw).as_deref(),
            Some("继续完善，把鉴权算法和协议编解码器也彻底插件化")
        );
    }

    #[test]
    fn should_evaluate_skips_slash_commands_and_tiny_replies() {
        assert!(!should_evaluate("/clear", "已清空当前会话上下文并重置。"));
        assert!(!should_evaluate("谢谢", "不客气！"));
        assert!(should_evaluate(
            "回退手臂动画",
            "已回退到上一版修复手臂后的 72 帧动画，校验通过，其他动作未改动。"
        ));
    }
}
