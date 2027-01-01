//! Compact accessibility tree formatting, tolerant element-label verification,
//! token-boundary text checks, input-echo guards, tree diffing, and `until_text`
//! matching (ignoring echoed typed text).
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Invisible directional marks Windows/UIA often wraps around numbers (e.g. Calculator "\u{200e}84").
const BIDI_MARKS: &[char] = &[
    '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
];

pub fn strip_invisible(text: &str) -> String {
    text.chars().filter(|c| !BIDI_MARKS.contains(c)).collect()
}

fn collapse_ws_lower(text: &str) -> String {
    strip_invisible(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Role synonym groups for tolerant element label verification across localized Windows UIs.
const ROLE_GROUPS: &[&[&str]] = &[
    &[
        "edit",
        "text field",
        "textfield",
        "text box",
        "textbox",
        "text input",
        "search field",
        "document",
        "编辑",
        "文本框",
        "文本栏",
        "输入框",
        "文档",
    ],
    &["button", "push button", "split button", "按钮", "拆分按钮"],
    &[
        "check box",
        "checkbox",
        "toggle",
        "toggle button",
        "switch",
        "radio button",
        "radio",
        "复选框",
        "开关",
        "开关按钮",
        "单选按钮",
        "切换按钮",
    ],
    &["hyperlink", "link", "链接", "超链接"],
    &["tab item", "tab", "选项卡项", "标签页"],
    &["menu item", "菜单项"],
    &["list item", "tree item", "data item", "列表项", "树项", "数据项"],
    &["combo box", "combobox", "dropdown", "组合框", "下拉框"],
    &["text", "static text", "文本", "静态文本"],
];

fn role_group(word: &str) -> Option<usize> {
    let w = collapse_ws_lower(word);
    ROLE_GROUPS
        .iter()
        .position(|group| group.iter().any(|&item| item == w))
}

/// Whether the control is a toggleable control (checkbox, switch, radio, toggle button).
pub fn is_toggle_control(control_type: &str, actions: &[String]) -> bool {
    if actions.iter().any(|a| a == "toggle") {
        return true;
    }
    role_group(control_type) == Some(2)
}

/// Check if `part` occurs inside `whole`, enforcing whole-word token boundaries when digits are involved
/// so `"1"` does not match `"button 12"`.
fn within_digit_safe(part: &str, whole: &str) -> bool {
    if part.is_empty() || whole.is_empty() {
        return false;
    }
    if !part.chars().any(|c| c.is_ascii_digit()) {
        return whole.contains(part);
    }
    let p_words: Vec<&str> = part.split_whitespace().collect();
    let w_words: Vec<&str> = whole.split_whitespace().collect();
    if p_words.is_empty() || p_words.len() > w_words.len() {
        return false;
    }
    w_words.windows(p_words.len()).any(|win| win == p_words.as_slice())
}

/// Verify whether the model-supplied `label` matches an observed UIA control.
/// Prevents index-vs-label mixups (e.g. pressing index 7 when button "7" is index 9).
pub fn labels_match(
    expected_label: &str,
    actual_name: &str,
    actual_control_type: &str,
    actual_automation_id: &str,
    element_index: usize,
) -> bool {
    let want = collapse_ws_lower(expected_label)
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_string();
    if want.is_empty() {
        return false;
    }
    let idx_str = element_index.to_string();
    let name = collapse_ws_lower(actual_name);
    let role = collapse_ws_lower(actual_control_type);
    let aid = collapse_ws_lower(actual_automation_id);
    let combined = if name.is_empty() {
        role.clone()
    } else if role.is_empty() {
        name.clone()
    } else {
        format!("{role} {name}")
    };

    // Strip leading element index if the model echoed "12 button Submit".
    let want_clean = want
        .strip_prefix(&format!("{idx_str} "))
        .unwrap_or(&want)
        .trim()
        .to_string();

    if want_clean == name || want_clean == combined || (!aid.is_empty() && want_clean == aid) {
        return true;
    }
    if !name.is_empty()
        && (within_digit_safe(&want_clean, &name)
            || within_digit_safe(&want_clean, &combined)
            || within_digit_safe(&name, &want_clean))
    {
        return true;
    }
    // Same name with a localized/translated role prefix (e.g. "button Submit" vs "按钮 Submit").
    if let (Some((w_role, w_rest)), Some((_, h_rest))) = (
        want_clean.split_once(' '),
        combined.split_once(' '),
    ) {
        if !h_rest.is_empty()
            && (w_rest.trim_matches('"') == h_rest || within_digit_safe(w_rest.trim_matches('"'), h_rest))
        {
            if role_group(w_role) == role_group(&role) || !w_rest.is_empty() {
                return true;
            }
        }
    }
    // Role-only match when the control itself has no name (e.g. unnamed edit field).
    if name.is_empty() {
        if let (Some(wg), Some(hg)) = (role_group(&want_clean), role_group(&role)) {
            if wg == hg {
                return true;
            }
        }
        if !role.is_empty() && want_clean == role {
            return true;
        }
    }
    false
}

/// Render UIA `elements` JSON array into a dense, readable indented text tree (~5-6x smaller than JSON).
/// Filters out empty decorative structural wrappers while preserving all named/valued/actionable/focused/password nodes.
/// When `query` is provided, keeps matching controls (and reports match count).
pub fn format_compact_tree(elements: &[Value], query: Option<&str>) -> (String, usize) {
    let q = query
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase());
    let mut lines = Vec::new();
    let mut shown = 0usize;
    for el in elements {
        let idx = el["index"].as_u64().unwrap_or(0);
        let depth = el["depth"].as_u64().unwrap_or(0).min(12) as usize;
        let name = el["name"].as_str().unwrap_or("").trim();
        let role = el["control_type"].as_str().unwrap_or("").trim();
        let aid = el["automation_id"].as_str().unwrap_or("").trim();
        let value = el["value"].as_str().unwrap_or("").trim();
        let enabled = el["enabled"].as_bool().unwrap_or(true);
        let offscreen = el["offscreen"].as_bool().unwrap_or(false);
        let focused = el["focused"].as_bool().unwrap_or(false);
        let password = el["password"].as_bool().unwrap_or(false);
        let actions: Vec<&str> = el["actions"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();

        // Drop purely decorative unnamed structural containers that carry no actionable info.
        let informative = !name.is_empty()
            || !value.is_empty()
            || !aid.is_empty()
            || !actions.is_empty()
            || focused
            || password;
        if !informative {
            continue;
        }

        if let Some(needle) = &q {
            let hay = format!("{name} {role} {aid} {value}").to_lowercase();
            if !hay.contains(needle) {
                continue;
            }
        }

        let indent = "  ".repeat(depth.min(8));
        let mut line = format!("{indent}{idx} {role}");
        if !name.is_empty() {
            let short_name: String = name.chars().take(120).collect();
            line.push_str(&format!(" \"{short_name}\""));
        }
        if !aid.is_empty() {
            let short_id: String = aid.chars().take(60).collect();
            line.push_str(&format!(" id={short_id}"));
        }
        if password {
            line.push_str(" [password]");
        } else if !value.is_empty() {
            let short_val: String = value.chars().take(120).collect();
            line.push_str(&format!(" val=\"{short_val}\""));
        }
        if let Some(b) = el["bounds"].as_object() {
            let l = b.get("left").and_then(Value::as_i64).unwrap_or(0);
            let t = b.get("top").and_then(Value::as_i64).unwrap_or(0);
            let w = b.get("width").and_then(Value::as_i64).unwrap_or(0);
            let h = b.get("height").and_then(Value::as_i64).unwrap_or(0);
            if w > 0 && h > 0 {
                line.push_str(&format!(" [{l},{t},{w},{h}]"));
            }
        }
        let mut flags = Vec::new();
        if focused {
            flags.push("focused");
        }
        if !enabled {
            flags.push("disabled");
        }
        if offscreen {
            flags.push("offscreen");
        }
        if !password {
            if let Some(state) = el["toggle_state"].as_str() {
                flags.push(match state {
                    "on" => "toggle_state=on",
                    "off" => "toggle_state=off",
                    _ => "toggle_state=mixed",
                });
            }
            if let Some(selected) = el["selected"].as_bool() {
                flags.push(if selected { "selected=true" } else { "selected=false" });
            }
            if let Some(state) = el["expansion_state"].as_str() {
                flags.push(match state {
                    "expanded" => "expansion_state=expanded",
                    "collapsed" => "expansion_state=collapsed",
                    "partial" => "expansion_state=partial",
                    _ => "expansion_state=leaf",
                });
            }
            if let Some(ro) = el["read_only"].as_bool() {
                flags.push(if ro { "read_only=true" } else { "read_only=false" });
            }
        }
        for act in &actions {
            flags.push(*act);
        }
        if !flags.is_empty() {
            line.push_str(&format!(" ({})", flags.join(",")));
        }
        lines.push(line);
        shown += 1;
    }
    (lines.join("\n"), shown)
}

/// Only names and values are text evidence. Indices, automation IDs, rectangles,
/// actions and state flags in the model-facing tree are never proof of displayed text.
pub fn visible_text(accessibility: &Value) -> String {
    let mut text = String::new();
    for item in accessibility["elements"].as_array().into_iter().flatten() {
        if item["password"] == true || item["offscreen"] == true {
            continue;
        }
        for field in ["name", "value"] {
            if let Some(s) = item[field].as_str().filter(|s| !s.is_empty()) {
                for line in s.lines() {
                    text.push('"');
                    text.push_str(line);
                    text.push_str("\"\n");
                }
            }
        }
    }
    text
}

/// Remove leading element index numbers from compact tree lines so comparisons ignore renumbering.
pub fn tree_body_without_indices(tree: &str) -> String {
    tree.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            let rest = trimmed
                .split_once(' ')
                .filter(|(first, _)| !first.is_empty() && first.chars().all(|c| c.is_ascii_digit()))
                .map(|(_, after)| after)
                .unwrap_or(trimmed);
            rest.trim()
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Count occurrences of `needle` inside `haystack` with ASCII alphanumeric token boundaries
/// (so `"5"` does not match inside `"59"`), ignoring invisible BiDi marks.
pub fn count_shown(needle: &str, haystack: &str) -> usize {
    let n = strip_invisible(needle);
    let n = n.trim();
    if n.is_empty() {
        return 0;
    }
    let h = strip_invisible(haystack);
    let check_head = n.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
    let check_tail = n.chars().last().is_some_and(|c| c.is_ascii_alphanumeric());
    let mut count = 0usize;
    let mut start = 0usize;
    while let Some(pos) = h[start..].find(n) {
        let abs = start + pos;
        let end = abs + n.len();
        let head_ok = !check_head
            || h[..abs]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric());
        let tail_ok = !check_tail
            || h[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_ascii_alphanumeric());
        if head_ok && tail_ok {
            count += 1;
        }
        start = abs + n.chars().next().map_or(1, char::len_utf8);
    }
    count
}

/// Whether `needle` appears MORE frequently in `after` than in `before`.
/// Text that was already on screen (like a button label) proves nothing about a step.
pub fn shows_new(needle: &str, before: Option<&str>, after: &str) -> bool {
    let after_body = tree_body_without_indices(after);
    let before_count = before
        .map(|b| count_shown(needle, &tree_body_without_indices(b)))
        .unwrap_or(0);
    count_shown(needle, &after_body) > before_count
}

/// Check whether a `tree_text` expectation could only have matched what the plan itself typed/pressed.
/// Prevents `done: true` from ending a task on echoed input (e.g. Calculator showing "12×7" instead of "84").
pub fn check_is_input(
    needle: &str,
    typed_texts: &[String],
    key_runs: &[String],
    before: Option<&str>,
    after: &str,
) -> bool {
    let clean = strip_invisible(needle);
    let value = clean.trim().trim_matches('"').trim_matches('\'').trim();
    if value.is_empty() {
        return false;
    }
    let mut candidates = vec![value];
    if let Some((_, rest)) = value.split_once(' ') {
        let r = rest.trim().trim_matches('"').trim_matches('\'').trim();
        if !r.is_empty() {
            candidates.push(r);
        }
    }
    for cand in &candidates {
        if typed_texts.iter().any(|t| t.contains(cand)) || key_runs.iter().any(|r| r.contains(cand))
        {
            return true;
        }
    }
    // Also blot out whole entered strings (length >= 2) from both trees and re-check count_shown.
    let mut whole: Vec<String> = Vec::new();
    for t in typed_texts {
        if t.chars().count() >= 2 {
            whole.push(t.clone());
        }
    }
    for r in key_runs {
        if r.chars().count() >= 2 {
            whole.push(r.clone());
        }
        if let Some(stripped) = r.strip_suffix('=') {
            if stripped.chars().count() >= 2 {
                whole.push(stripped.to_string());
            }
        }
    }
    whole.sort_by_key(|s| std::cmp::Reverse(s.len()));
    whole.dedup();
    let blot = |text: &str| {
        let mut s = strip_invisible(text);
        for w in &whole {
            s = s.replace(w, "\0");
        }
        s
    };
    let after_blotted = blot(&tree_body_without_indices(after));
    let before_count = before
        .map(|b| count_shown(needle, &blot(&tree_body_without_indices(b))))
        .unwrap_or(0);
    count_shown(needle, &after_blotted) <= before_count
}

/// Extract up to 3 short diagnostic lines from the tree when a `tree_text` check fails.
/// Never quotes password controls.
pub fn seen_instead(expected: &str, tree: &str) -> Vec<String> {
    let head = strip_invisible(expected)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_lowercase();
    let mut found = Vec::new();
    for line in tree.lines() {
        if line.contains("[password]") {
            continue;
        }
        let body = tree_body_without_indices(line);
        let lower = body.to_lowercase();
        let interesting = (!head.is_empty() && lower.starts_with(&format!("{head} ")))
            || lower.contains("val=\"")
            || lower.starts_with("text ")
            || lower.starts_with("文本 ")
            || lower.starts_with("edit ")
            || lower.starts_with("编辑 ");
        if interesting {
            let short: String = body.chars().take(80).collect();
            if !short.is_empty() && !found.contains(&short) {
                found.push(short);
                if found.len() >= 3 {
                    break;
                }
            }
        }
    }
    found
}

/// Compute a concise diff of compact tree lines between pre-action and post-action snapshots.
/// Caps output to `max_lines` so large UI refreshes stay compact.
pub fn diff_trees(before: &str, after: &str, max_lines: usize) -> Vec<String> {
    let parse_map = |tree: &str| -> (Vec<String>, HashMap<String, usize>) {
        let mut list = Vec::new();
        let mut counts = HashMap::new();
        for line in tree.lines() {
            let norm = tree_body_without_indices(line);
            if !norm.is_empty() {
                *counts.entry(norm.clone()).or_insert(0) += 1;
                list.push(norm);
            }
        }
        (list, counts)
    };
    let (before_list, mut before_counts) = parse_map(before);
    let (after_list, mut after_counts) = parse_map(after);

    let mut diff = Vec::new();
    let mut seen_added = HashSet::new();
    for line in &after_list {
        if let Some(c) = before_counts.get_mut(line) {
            if *c > 0 {
                *c -= 1;
                continue;
            }
        }
        if seen_added.insert(line.clone()) {
            diff.push(format!("+ {}", line.chars().take(120).collect::<String>()));
            if diff.len() >= max_lines {
                return diff;
            }
        }
    }
    let mut seen_removed = HashSet::new();
    for line in &before_list {
        if let Some(c) = after_counts.get_mut(line) {
            if *c > 0 {
                *c -= 1;
                continue;
            }
        }
        if seen_removed.insert(line.clone()) {
            diff.push(format!("- {}", line.chars().take(120).collect::<String>()));
            if diff.len() >= max_lines {
                return diff;
            }
        }
    }
    diff
}

/// Matcher for `computer_state(action="observe", until_text="...")` that avoids matching
/// occurrences embedded inside the agent's own recently typed text (e.g. search box / URL bar).
pub struct AwaitedText {
    needle: String,
    exact_input: bool,
    typed_variants: Vec<String>,
}

impl AwaitedText {
    pub fn new(needle: &str, last_typed: &str) -> Self {
        let needle_clean = strip_invisible(needle).trim().to_string();
        let lower = needle_clean.to_lowercase();
        let mut typed_variants = Vec::new();
        let mut exact_input = false;
        for line in last_typed.lines() {
            let typed = strip_invisible(line).trim().to_lowercase();
            if !lower.is_empty() && typed.contains(&lower) {
                if typed == lower {
                    exact_input = true;
                } else {
                    typed_variants.push(typed.replace(' ', "+"));
                    typed_variants.push(typed.replace(' ', "%20"));
                    typed_variants.push(typed);
                }
            }
        }
        Self { needle: needle_clean, typed_variants, exact_input }
    }

    pub fn check_controls(&self, accessibility: &Value) -> (bool, bool) {
        let mut echo = false;
        for item in accessibility["elements"].as_array().into_iter().flatten() {
            if item["password"] == true || item["offscreen"] == true {
                continue;
            }
            let editable = item["read_only"] == false
                || (item["read_only"].is_null() && item["actions"].as_array()
                    .is_some_and(|actions| actions.iter().any(|a| a == "set_value")));
            for field in ["name", "value"] {
                let Some(value) = item[field].as_str() else { continue };
                let (matched, only_typed) = self.check(value);
                if matched && !(editable && self.exact_input) {
                    return (true, false);
                }
                echo |= only_typed || matched;
            }
        }
        (false, echo)
    }

    /// Returns `(matched, only_in_typed)`.
    pub fn check(&self, shown: &str) -> (bool, bool) {
        if self.needle.is_empty() {
            return (false, false);
        }
        let hay = strip_invisible(shown).to_lowercase();
        let needle_lower = self.needle.to_lowercase();
        if !hay.contains(&needle_lower) {
            return (false, false);
        }
        if self.typed_variants.is_empty() {
            return (true, false);
        }
        let mut stripped = hay;
        for variant in &self.typed_variants {
            stripped = stripped.replace(variant, "\0");
        }
        if stripped.contains(&needle_lower) {
            (true, false)
        } else {
            (false, true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn label_matching_blocks_digit_index_confusion_and_allows_localized_roles() {
        assert!(labels_match("7", "7", "button", "num7Button", 9));
        assert!(labels_match("button 7", "7", "按钮", "num7Button", 9));
        assert!(labels_match("num7Button", "7", "button", "num7Button", 9));
        assert!(labels_match("Submit", "Submit", "button", "", 4));
        assert!(labels_match("text field", "", "编辑", "", 2));

        // Digit safety: "1" must NOT match "12", and button "7" must not match button "8".
        assert!(!labels_match("1", "12", "button", "", 1));
        assert!(!labels_match("7", "8", "button", "", 7));
        assert!(!labels_match("", "7", "button", "", 7));
    }

    #[test]
    fn compact_tree_filters_noise_and_supports_query() {
        let elements = vec![
            json!({"index":0,"depth":0,"name":"","control_type":"pane","automation_id":"","enabled":true,"offscreen":false,"focused":false,"password":false,"value":null,"bounds":{"left":0,"top":0,"width":800,"height":600},"actions":[]}),
            json!({"index":1,"depth":1,"name":"7","control_type":"button","automation_id":"num7","enabled":true,"offscreen":false,"focused":false,"password":false,"value":null,"bounds":{"left":10,"top":20,"width":40,"height":40},"actions":["invoke"]}),
            json!({"index":2,"depth":1,"name":"Secret","control_type":"edit","automation_id":"pwd","enabled":true,"offscreen":false,"focused":true,"password":true,"value":"should_not_show","bounds":{"left":10,"top":70,"width":200,"height":30},"actions":["set_value"]}),
        ];
        let (tree, count) = format_compact_tree(&elements, None);
        assert_eq!(count, 2);
        assert!(!tree.contains("0 pane"));
        assert!(tree.contains("1 button \"7\" id=num7 [10,20,40,40] (invoke)"));
        assert!(tree.contains("[password]"));
        assert!(!tree.contains("should_not_show"));

        let (filtered, fcount) = format_compact_tree(&elements, Some("num7"));
        assert_eq!(fcount, 1);
        assert!(filtered.contains("num7"));
        assert!(!filtered.contains("pwd"));
    }

    #[test]
    fn compact_state_is_visible_but_never_counts_as_ui_text() {
        let data = json!({"elements":[
            {"index":0,"name":"Choice","toggle_state":"off","selected":false,"read_only":true,
             "expansion_state":"collapsed","automation_id":"42","bounds":{"width":84,"height":20}},
            {"index":1,"name":"Hidden","offscreen":true},
            {"index":2,"name":"Password","password":true,"toggle_state":"mixed","value":"secret"}
        ]});
        let (model, _) = format_compact_tree(data["elements"].as_array().unwrap(), None);
        for flag in ["toggle_state=off", "selected=false", "read_only=true", "expansion_state=collapsed"] {
            assert!(model.contains(flag));
        }
        assert!(!model.contains("mixed"));
        assert_eq!(visible_text(&data), "\"Choice\"\n");
        for needle in ["off","42","84","Hidden","secret"] {
            assert_eq!(AwaitedText::new(needle, "").check_controls(&data), (false, false));
        }
    }

    #[test]
    fn exact_search_echo_needs_a_result_outside_the_edit() {
        let awaited = AwaitedText::new("weather", "previous input\nweather");
        let edit = json!({"name":"Search","value":"weather","read_only":false});
        assert_eq!(awaited.check_controls(&json!({"elements":[edit]})), (false, true));
        let result = json!({"name":"Weather forecast","read_only":true});
        assert_eq!(awaited.check_controls(&json!({"elements":[edit,result]})), (true, false));
    }

    #[test]
    fn count_shown_and_input_echo_guard() {
        let before = "1 text \"Display is \u{200e}0\"\n2 button \"7\"\n3 button \"12\"";
        let after_echo = "1 text \"Display is \u{200e}12×7\"\n2 button \"7\"\n3 button \"12\"";
        let after_result = "1 text \"Display is \u{200e}84\"\n2 button \"7\"\n3 button \"12\"";
        assert_eq!(count_shown("7", "57 7 70"), 1);
        assert!(shows_new("12×7", Some(before), after_echo));
        assert!(check_is_input(
            "12×7",
            &[],
            &["12×7=".into()],
            Some(before),
            after_echo
        ));
        assert!(shows_new("84", Some(before), after_result));
        assert!(!check_is_input(
            "84",
            &[],
            &["12×7=".into()],
            Some(before),
            after_result
        ));
    }

    #[test]
    fn awaited_text_ignores_search_box_copy_of_typed_query() {
        let awaited = AwaitedText::new("weather", "tokyo weather forecast");
        assert_eq!(
            awaited.check("edit \"Address\" val=\"https://example.com?q=tokyo+weather+forecast\""),
            (false, true)
        );
        assert_eq!(
            awaited.check("edit val=\"tokyo weather forecast\"\ntext \"Local weather: 18C\""),
            (true, false)
        );
        let exact = AwaitedText::new("hello", "hello");
        assert_eq!(exact.check("edit val=\"hello\""), (true, false));
    }

    #[test]
    fn diff_trees_highlights_added_and_removed_lines() {
        let before = "1 text \"0\"\n2 button \"7\"";
        let after = "1 text \"84\"\n2 button \"7\"\n3 button \"Copy\"";
        let diff = diff_trees(before, after, 10);
        assert!(diff.iter().any(|l| l == "+ text \"84\""));
        assert!(diff.iter().any(|l| l == "+ button \"Copy\""));
        assert!(diff.iter().any(|l| l == "- text \"0\""));
        assert!(!diff.iter().any(|l| l.contains("\"7\"")));
    }
}
