//! Multi-step checked desktop plan schema, validation, sequence risk analysis,
//! and repeated failed-click guard (inspired by checked local-loop computer use).
use super::{parse_keys, safety, WindowTarget};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::LazyLock;

pub const MAX_PLAN_STEPS: usize = 12;
pub const MAX_STEP_TYPE_UTF16: usize = 200;
pub const MAX_WAIT_SECONDS: f64 = 10.0;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlanExpect {
    None,
    TreeText {
        text: String,
    },
    Control {
        property: String,
        #[serde(default)]
        automation_id: Option<String>,
        expected: Value,
        #[serde(default)]
        contains: bool,
    },
    ScreenChange,
    RegionChange,
}

impl Default for PlanExpect {
    fn default() -> Self {
        Self::None
    }
}

impl PlanExpect {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::TreeText { .. } => "tree_text",
            Self::Control { .. } => "control",
            Self::ScreenChange => "screen_change",
            Self::RegionChange => "region_change",
        }
    }

    pub fn is_verifying(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub fn validate(&self, step: &PlanStep) -> Result<(), String> {
        match self {
            Self::None | Self::ScreenChange => Ok(()),
            Self::TreeText { text } => {
                if text.trim().is_empty() || text.chars().count() > 200 {
                    Err("expect.text must be 1..=200 non-empty characters".into())
                } else {
                    Ok(())
                }
            }
            Self::Control { property, automation_id, expected, contains } =>
                crate::desktop_contract::validate_condition(
                    property, automation_id.as_deref(), expected, *contains,
                ),
            Self::RegionChange => {
                if !matches!(step.kind.as_str(), "click" | "double_click" | "scroll") {
                    return Err("region_change is only valid on click, double_click, or scroll steps".into());
                }
                if step.element_index.is_none() && (step.x.is_none() || step.y.is_none()) {
                    return Err("region_change requires (x, y) or element_index".into());
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct PlanStep {
    pub kind: String,
    pub title: String,
    pub element_index: Option<usize>,
    pub label: Option<String>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub button: Option<String>,
    pub text: Option<String>,
    pub keys: Option<String>,
    pub scroll_steps: Option<i32>,
    pub horizontal: bool,
    pub secondary_action: Option<String>,
    pub seconds: Option<f64>,
    pub risky: bool,
    pub expect: PlanExpect,
}

impl PlanStep {
    pub fn goes_to_focus(&self) -> bool {
        self.element_index.is_none() && matches!(self.kind.as_str(), "type" | "key")
    }

    pub fn single_char_press(&self) -> Option<String> {
        match self.kind.as_str() {
            "click" | "double_click" => {
                let label = self.label.as_deref()?;
                let clean = super::tree::strip_invisible(label);
                let last = clean.split_whitespace().last()?.trim_matches('"');
                (last.chars().count() == 1).then(|| last.to_string())
            }
            "key" => {
                let k = self.keys.as_deref()?.trim();
                (k.chars().count() == 1).then(|| k.to_string())
            }
            _ => None,
        }
    }

    pub fn validate(&self, index: usize, background: bool) -> Result<(), String> {
        let n = index + 1;
        if self.title.trim().is_empty() || self.title.chars().count() > 120 {
            return Err(format!("step {n}: title must be 1..=120 characters"));
        }
        if !matches!(
            self.kind.as_str(),
            "click" | "double_click" | "type" | "set_value" | "key" | "scroll" | "secondary" | "wait"
        ) {
            return Err(format!("step {n}: unknown kind '{}'", self.kind));
        }
        if self.element_index.is_some()
            && self.label.as_deref().is_none_or(|l| l.trim().is_empty())
        {
            return Err(format!(
                "step {n}: provide `label` alongside `element_index` so the target can be verified"
            ));
        }
        if self.element_index.is_some() && (self.x.is_some() || self.y.is_some()) {
            return Err(format!(
                "step {n}: specify either element_index or x/y, not both"
            ));
        }
        if background {
            let allowed_bg = match self.kind.as_str() {
                "wait" => true,
                "click" | "set_value" | "secondary" => self.element_index.is_some(),
                _ => false,
            };
            if !allowed_bg {
                return Err(format!(
                    "step {n}: background mode supports UIA element click/set_value/secondary and wait only"
                ));
            }
        }
        match self.kind.as_str() {
            "click" | "double_click" => {
                if self.element_index.is_none() && (self.x.is_none() || self.y.is_none()) {
                    return Err(format!("step {n}: click requires element_index or x/y"));
                }
                if let Some(btn) = self.button.as_deref() {
                    if !matches!(btn, "left" | "right" | "middle" | "double") {
                        return Err(format!("step {n}: invalid mouse button '{btn}'"));
                    }
                }
            }
            "type" => {
                let text = self
                    .text
                    .as_deref()
                    .ok_or_else(|| format!("step {n}: type requires text"))?;
                if text.is_empty() {
                    return Err(format!("step {n}: type text cannot be empty"));
                }
                let utf16_len = text.encode_utf16().count();
                if utf16_len > MAX_STEP_TYPE_UTF16 {
                    return Err(format!(
                        "step {n}: type text is {utf16_len} UTF-16 units (max {MAX_STEP_TYPE_UTF16}); split into multiple steps"
                    ));
                }
            }
            "set_value" => {
                if self.element_index.is_none() {
                    return Err(format!("step {n}: set_value requires element_index and label"));
                }
                let text = self
                    .text
                    .as_deref()
                    .ok_or_else(|| format!("step {n}: set_value requires text"))?;
                if text.chars().count() > 4000 {
                    return Err(format!("step {n}: set_value text exceeds 4000 characters"));
                }
            }
            "key" => {
                let keys = self
                    .keys
                    .as_deref()
                    .filter(|k| !k.trim().is_empty())
                    .ok_or_else(|| format!("step {n}: key requires keys"))?;
                parse_keys(keys).map_err(|e| format!("step {n}: {e}"))?;
            }
            "scroll" => {
                if self.element_index.is_none() && (self.x.is_none() || self.y.is_none()) {
                    return Err(format!("step {n}: scroll requires element_index or x/y"));
                }
                if !self
                    .scroll_steps
                    .is_some_and(|s| (-30..=30).contains(&s) && s != 0)
                {
                    return Err(format!("step {n}: scroll_steps must be -30..=30 (non-zero)"));
                }
            }
            "secondary" => {
                if self.element_index.is_none() {
                    return Err(format!("step {n}: secondary requires element_index and label"));
                }
                if !matches!(
                    self.secondary_action.as_deref(),
                    Some("invoke" | "toggle" | "check" | "uncheck" | "expand" | "collapse" | "select")
                ) {
                    return Err(format!(
                        "step {n}: secondary_action must be invoke/toggle/check/uncheck/expand/collapse/select"
                    ));
                }
            }
            "wait" => {
                let secs = self
                    .seconds
                    .ok_or_else(|| format!("step {n}: wait requires seconds"))?;
                if !secs.is_finite() || secs <= 0.0 || secs > MAX_WAIT_SECONDS {
                    return Err(format!(
                        "step {n}: wait seconds must be between 0 and {MAX_WAIT_SECONDS}"
                    ));
                }
            }
            _ => unreachable!(),
        }
        self.expect
            .validate(self)
            .map_err(|e| format!("step {n}: {e}"))
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct PlanRequest {
    pub window: Option<WindowTarget>,
    pub screenshot_id: Option<String>,
    pub steps: Vec<PlanStep>,
    pub background: bool,
    #[serde(default = "default_true")]
    pub include_text: bool,
    pub include_screenshot: Option<bool>,
    pub done: bool,
    pub summary: Option<String>,
    #[serde(skip)]
    pub check_non_sensitive_target: bool,
}

impl Default for PlanRequest {
    fn default() -> Self {
        Self {
            window: None,
            screenshot_id: None,
            steps: Vec::new(),
            background: false,
            include_text: true,
            include_screenshot: None,
            done: false,
            summary: None,
            check_non_sensitive_target: false,
        }
    }
}

fn default_true() -> bool {
    true
}

impl PlanRequest {
    pub fn validate(&self) -> Result<(), String> {
        if self.window.is_none() {
            return Err("window={id,pid} from computer_state is required".into());
        }
        if self.screenshot_id.as_deref().is_none_or(str::is_empty) {
            return Err("Observe using computer_state first; screenshot_id is required".into());
        }
        if self.steps.is_empty() || self.steps.len() > MAX_PLAN_STEPS {
            return Err(format!(
                "steps must contain 1..={MAX_PLAN_STEPS} steps (got {})",
                self.steps.len()
            ));
        }
        let mut focus_uncertain = false;
        for (i, step) in self.steps.iter().enumerate() {
            step.validate(i, self.background)?;
            if step.goes_to_focus() && focus_uncertain {
                return Err(format!(
                    "step {}: typing or keying into focus after an unchecked click/focus-changing step is unsafe; add an expect check or specify element_index",
                    i + 1
                ));
            }
            if step.expect.is_verifying() {
                focus_uncertain = false;
            } else {
                let changes_focus_blindly = match step.kind.as_str() {
                    "click" | "double_click" => step.element_index.is_none(),
                    "key" => step.keys.as_deref().is_some_and(|k| {
                        safety::is_focus_activate_chord(k)
                            || safety::is_focus_move_chord(k)
                            || safety::normalize_chord(k).is_ok_and(|n| n == "esc")
                    }),
                    _ => false,
                };
                if changes_focus_blindly {
                    focus_uncertain = true;
                }
            }
        }
        if self.done && !self.include_text && !matches!(
            self.steps.last().map(|s| &s.expect),
            Some(PlanExpect::Control { property, .. }) if property == "window_title"
        ) {
            return Err("done=true needs include_text for final control or tree verification".into());
        }
        if self.done && !matches!(self.steps.last().map(|s| &s.expect), Some(PlanExpect::TreeText { .. } | PlanExpect::Control { .. })) {
            return Err("done=true requires the last step to have a tree_text or control expect check".into());
        }
        Ok(())
    }

    /// Analyze static step-level and sequence-level risks before execution (without needing COM).
    /// Returns the first risky reason found, if any.
    pub fn static_risk_reason(&self, has_password_field: bool, initial_focus_is_password: bool) -> Option<String> {
        let mut selected_all = false;
        let mut moved_focus_since_check = false;
        let mut screen_changed = false;
        let mut focus_known_safe = !initial_focus_is_password;
        for (i, step) in self.steps.iter().enumerate() {
            let n = i + 1;
            if step.risky {
                return Some(format!("step {n} marked risky ({})", step.title));
            }
            if safety::sensitive_context_text(&step.title) {
                return Some(format!("step {n} title looks risky ({})", step.title));
            }
            if let Some(label) = step.label.as_deref() {
                if safety::is_risky_control(label, "", "", false) {
                    return Some(format!("step {n} label looks risky ({label})"));
                }
            }
            if step.kind == "type" && step.text.as_deref().is_some_and(|s| s.contains(['\r', '\n'])) {
                return Some(format!("step {n}: typing a line break presses Enter"));
            }
            if step.kind == "key" {
                if let Some(keys) = step.keys.as_deref() {
                    if let Some(reason) = safety::risky_chord_reason(keys, step.element_index.is_some()) {
                        return Some(format!("step {n}: {reason}"));
                    }
                    if selected_all && safety::is_delete_chord(keys) {
                        return Some(format!(
                            "step {n}: deletes after select-all (may erase entire field/document)"
                        ));
                    }
                    if moved_focus_since_check && safety::is_focus_activate_chord(keys) {
                        return Some(format!(
                            "step {n}: activates unobserved focus moved by Tab"
                        ));
                    }
                    if screen_changed && safety::is_focus_activate_chord(keys) {
                        return Some(format!(
                            "step {n}: activates focused/default control after screen_change"
                        ));
                    }
                    if safety::is_select_all_chord(keys) {
                        selected_all = true;
                    }
                    if safety::is_focus_move_chord(keys) {
                        moved_focus_since_check = true;
                        focus_known_safe = false;
                    }
                }
            }
            if step.goes_to_focus() && has_password_field && !focus_known_safe {
                return Some(format!(
                    "step {n}: sends input to unknown focus in a window with a password field"
                ));
            }
            if step.element_index.is_some() && matches!(step.kind.as_str(), "click" | "double_click" | "type") {
                focus_known_safe = true;
            } else if matches!(step.kind.as_str(), "click" | "double_click") {
                focus_known_safe = false;
            }
            if matches!(step.expect, PlanExpect::ScreenChange) {
                screen_changed = true;
            }
            if step.expect.is_verifying() {
                moved_focus_since_check = false;
            }
        }
        None
    }
}

/// Extract typed texts and consecutive single-char key/button runs from executed plan steps
/// for `tree::check_is_input`.
pub fn collect_entered(steps: &[PlanStep]) -> (Vec<String>, Vec<String>) {
    let mut typed = Vec::new();
    let mut runs = Vec::new();
    let mut current_run = String::new();
    for step in steps {
        if let Some(ch) = step.single_char_press() {
            current_run.push_str(&ch);
            continue;
        }
        if !current_run.is_empty() {
            runs.push(std::mem::take(&mut current_run));
        }
        if matches!(step.kind.as_str(), "type" | "set_value") {
            if let Some(text) = step.text.as_deref() {
                let clean = super::tree::strip_invisible(text).trim().to_string();
                if !clean.is_empty() {
                    typed.push(clean);
                }
            }
        }
    }
    if !current_run.is_empty() {
        runs.push(current_run);
    }
    (typed, runs)
}

/// Re-evaluate the last condition against the actual returned observation.
/// A transient match in the polling loop is insufficient to finish the task.
pub fn final_check(steps: &[PlanStep], before_text: &str, data: &Value) -> Value {
    use serde_json::json;
    let Some(step) = steps.last() else { return json!({"passed":false}) };
    let (typed, runs) = collect_entered(steps);
    match &step.expect {
        PlanExpect::TreeText { text } => {
            let after = super::tree::visible_text(&data["accessibility"]);
            let matched = super::tree::shows_new(text, Some(before_text), &after);
            let echo = matched && super::tree::check_is_input(text, &typed, &runs, Some(before_text), &after);
            json!({"passed": matched && !echo, "input_echo": echo, "kind":"tree_text"})
        }
        PlanExpect::Control { property, expected, .. } => {
            let condition = serde_json::to_value(&step.expect).unwrap_or_default();
            let mut result = crate::desktop_contract::verify_observation(data, &condition);
            if result["passed"] == true && matches!(property.as_str(), "value" | "name" | "window_title")
                && expected.as_str().is_some_and(|s| !s.is_empty()
                    && typed.iter().chain(&runs).any(|t| t.contains(s)))
            {
                result["input_echo"] = json!(true);
                result["passed"] = json!(false);
            }
            result
        }
        _ => json!({"passed":false}),
    }
}

fn digest(value: impl Hash) -> u64 {
    static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    KEY.hash_one(value)
}

/// Remembers a click that changed the UI but whose `expect` check failed, preventing blind replay.
#[derive(Debug, Default, Clone, Copy)]
pub struct FailedClickGuard {
    last: Option<(u64, u64)>,
}

impl FailedClickGuard {
    pub fn record(&mut self, owner: &str, window: WindowTarget, step: &PlanStep, tree_body: &str) {
        if matches!(step.kind.as_str(), "click" | "double_click") {
            let key = digest((owner, window.id, window.pid, step.element_index, step.x, step.y, tree_body));
            let expect_key = digest(serde_json::to_string(&step.expect).unwrap_or_default());
            self.last = Some((key, expect_key));
        }
    }

    pub fn clear(&mut self) {
        self.last = None;
    }

    pub fn is_repeat(&self, owner: &str, window: WindowTarget, first: &PlanStep, tree_body: &str) -> bool {
        let Some((prev_key, prev_expect)) = self.last else {
            return false;
        };
        if !matches!(first.kind.as_str(), "click" | "double_click") {
            return false;
        }
        let key = digest((owner, window.id, window.pid, first.element_index, first.x, first.y, tree_body));
        if key != prev_key {
            return false;
        }
        let expect_key = digest(serde_json::to_string(&first.expect).unwrap_or_default());
        if expect_key == prev_expect {
            return true;
        }
        if let PlanExpect::TreeText { text } = &first.expect {
            return super::tree::count_shown(text, tree_body) > 0;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_plan(steps: Value) -> PlanRequest {
        serde_json::from_value(json!({
            "window": {"id": 100, "pid": 42},
            "screenshot_id": "snap-1",
            "steps": steps
        }))
        .unwrap()
    }

    #[test]
    fn validates_label_requirement_and_done_proof() {
        let missing_label = sample_plan(json!([
            {"kind": "click", "title": "Press 7", "element_index": 3, "expect": {"kind": "none"}}
        ]));
        assert!(missing_label.validate().is_err());

        let ok = sample_plan(json!([
            {"kind": "click", "title": "Press 7", "element_index": 3, "label": "7", "expect": {"kind": "none"}},
            {"kind": "click", "title": "Press =", "element_index": 5, "label": "=", "expect": {"kind": "tree_text", "text": "84"}}
        ]));
        assert!(ok.validate().is_ok());

        let mut bad_done = ok.clone();
        bad_done.steps[1].expect = PlanExpect::None;
        bad_done.done = true;
        assert!(bad_done.validate().is_err());
    }

    #[test]
    fn verified_states_use_typed_conditions_and_unique_non_secret_controls() {
        for (property, expected) in [
            ("toggle_state", json!("mixed")), ("selected", json!(true)),
            ("expansion_state", json!("collapsed")), ("read_only", json!(false)),
        ] {
            let plan = sample_plan(json!([{"kind":"wait", "seconds":0.1, "title":"Wait for state",
                "expect":{"kind":"control","automation_id":"id","property":property,"expected":expected}}]));
            plan.validate().unwrap();
            let mut el = json!({"automation_id":"id","password":false});
            el[property] = expected;
            let mut data = json!({"accessibility":{"elements":[el]}});
            assert_eq!(final_check(&plan.steps, "", &data)["passed"], true);
            data["accessibility"]["elements"][0]["password"] = json!(true);
            assert_eq!(final_check(&plan.steps, "", &data)["passed"], false);
            let ambiguous = json!({"accessibility":{"elements":[el,el]}});
            assert_eq!(final_check(&plan.steps, "", &ambiguous)["passed"], false);
        }
        for (property, expected, contains) in [
            ("toggle_state", json!("no"), false), ("selected", json!("true"), false),
            ("expansion_state", json!("expanded"), true), ("read_only", Value::Null, false),
            ("value", json!(""), true),
        ] {
            assert!(crate::desktop_contract::validate_condition(
                property, Some("field"), &expected, contains,
            ).is_err());
        }
    }

    #[test]
    fn final_condition_rejects_transient_results_prior_steps_and_input_echo() {
        let plan = sample_plan(json!([
            {"kind":"set_value","title":"Fill","element_index":1,"label":"Search","text":"draft"},
            {"kind":"click","title":"Go","element_index":2,"label":"Go",
             "expect":{"kind":"tree_text","text":"Ready"}}
        ]));
        let data = json!({"accessibility":{"elements":[{"name":"Ready"}]}});
        let before = super::super::tree::visible_text(&data["accessibility"]);
        assert_eq!(final_check(&plan.steps, "", &data)["passed"], true);
        assert_eq!(final_check(&plan.steps, &before, &data)["passed"], false);
        assert_eq!(final_check(&plan.steps, "", &Value::Null)["passed"], false);
        for condition in [
            json!({"kind":"tree_text","text":"draft"}),
            json!({"kind":"control","property":"value","automation_id":"box","expected":"draft"}),
        ] {
            let mut steps = plan.steps.clone();
            steps.last_mut().unwrap().expect = serde_json::from_value(condition).unwrap();
            let echo = json!({"accessibility":{"elements":[{"automation_id":"box","value":"draft"}]}});
            let result = final_check(&steps, "", &echo);
            assert_eq!(result["passed"], false);
            assert_eq!(result["input_echo"], true);
        }
    }

    #[test]
    fn sequence_risks_catch_select_all_delete_and_blind_tab_enter() {
        let erase = sample_plan(json!([
            {"kind": "key", "title": "Select all", "keys": "ctrl+a", "expect": {"kind": "none"}},
            {"kind": "key", "title": "Clear", "keys": "backspace", "expect": {"kind": "none"}}
        ]));
        assert!(erase.static_risk_reason(false, false).is_some());
        let multiline = sample_plan(json!([
            {"kind":"type","title":"Draft","text":"hello\n","expect":{"kind":"none"}}
        ]));
        assert!(multiline.static_risk_reason(false, false).is_some());

        let tab_enter = sample_plan(json!([
            {"kind": "key", "title": "Next", "keys": "tab", "expect": {"kind": "screen_change"}},
            {"kind": "key", "title": "Press", "keys": "enter", "expect": {"kind": "none"}}
        ]));
        assert!(tab_enter.static_risk_reason(false, false).is_some());

        let pwd_focus = sample_plan(json!([
            {"kind": "click", "title": "Click canvas", "x": 20, "y": 20, "expect": {"kind": "screen_change"}},
            {"kind": "type", "title": "Type text", "text": "abc", "expect": {"kind": "none"}}
        ]));
        assert!(pwd_focus.static_risk_reason(true, false).is_some());
    }

    #[test]
    fn background_plan_rejects_global_hid_steps() {
        let mut bg = sample_plan(json!([
            {"kind": "click", "title": "Coord click", "x": 10, "y": 20, "expect": {"kind": "none"}}
        ]));
        bg.background = true;
        assert!(bg.validate().is_err());

        let mut bg_uia = sample_plan(json!([
            {"kind": "set_value", "title": "Fill query", "element_index": 2, "label": "Search", "text": "hello", "expect": {"kind": "none"}},
            {"kind": "click", "title": "Click search", "element_index": 3, "label": "Go", "expect": {"kind": "screen_change"}}
        ]));
        bg_uia.background = true;
        assert!(bg_uia.validate().is_ok());
    }

    #[test]
    fn failed_click_guard_blocks_exact_repeat_only() {
        let mut guard = FailedClickGuard::default();
        let w = WindowTarget { id: 1, pid: 2 };
        let step: PlanStep = serde_json::from_value(json!({
            "kind": "click", "title": "Press 7", "element_index": 3, "label": "7",
            "expect": {"kind": "tree_text", "text": "7"}
        }))
        .unwrap();
        guard.record("vivian:s1", w, &step, "text \"7\"");
        assert!(guard.is_repeat("vivian:s1", w, &step, "text \"7\""));
        assert!(!guard.is_repeat("vivian:s1", w, &step, "text \"14\""));
        assert!(!guard.is_repeat("vivian:s2", w, &step, "text \"7\""));
    }
}
