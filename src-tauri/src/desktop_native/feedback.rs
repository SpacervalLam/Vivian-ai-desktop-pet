use super::{parse_keys, Action};
use super::{Deadline, Duration, Instant, Pixels, Value};
use crate::desktop_contract::verify_observation;
use serde_json::json;
use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::LazyLock;

// Only compare the bound window. Owned dialogs have independent coordinates and IDs.
pub(super) fn fingerprint(images: &[Pixels], id: &str) -> Option<u64> {
    let image = images.first().filter(|p| p.name == id)?;
    Some(digest(&image.bytes))
}

fn digest(value: impl Hash) -> u64 {
    static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    KEY.hash_one(value)
}

// Neither raw typed text nor UI labels are kept in the repeat history.
// Only fields that affect the input count. In particular, snapshot IDs change
// on every read and the model can vary verification or capture options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Input {
    key: u64,
    kind: &'static str,
}

impl Input {
    pub fn from_action(a: &Action) -> Option<Self> {
        let point = if let Some(index) = a.element_index {
            (Some(index), None, None)
        } else {
            (None, a.x, a.y)
        };
        let (kind, key) = match a.action.as_str() {
            "click" => (
                "click",
                digest((point, a.button.as_deref().unwrap_or("left"))),
            ),
            "key" => {
                let keys = parse_keys(a.keys.as_deref()?).ok()?;
                (if keys == [13] { "enter" } else { "key" }, digest(keys))
            }
            "scroll" => ("scroll", digest((point, a.steps, a.horizontal))),
            "secondary" => ("secondary", digest((a.element_index, &a.secondary_action))),
            "type" => ("type", digest((a.element_index, &a.text))),
            "set_value" => ("set_value", digest((a.element_index, &a.text))),
            "drag" => ("drag", digest((point, a.to_x, a.to_y))),
            _ => return None,
        };
        Some(Self { key, kind })
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Evidence {
    image: Option<u64>,
    controls: Option<u64>,
    dialogs: Option<u64>,
    window: u64,
    incomplete: bool,
}

impl Evidence {
    pub fn capture(data: &Value, images: &[Pixels], id: &str, dialogs: Option<&[i64]>) -> Self {
        Self {
            image: fingerprint(images, id),
            controls: data["accessibility"]
                .as_object()
                .map(|_| digest(&data["accessibility"])),
            dialogs: dialogs.map(|ids| {
                digest((
                    ids,
                    images
                        .iter()
                        .filter(|p| p.name != id)
                        .map(|p| digest(&p.bytes))
                        .collect::<Vec<_>>(),
                ))
            }),
            window: digest(&data["window"]),
            incomplete: !data["capture_error"].is_null() || !data["accessibility_error"].is_null(),
        }
    }

    fn change(self, after: Self) -> &'static str {
        if self.incomplete || after.incomplete {
            return "unknown";
        }
        let mut comparable = false;
        for (a, b) in [
            (self.image, after.image),
            (self.controls, after.controls),
            (self.dialogs, after.dialogs),
        ] {
            if let (Some(old), Some(new)) = (a, b) {
                if old != new {
                    return "changed";
                }
                comparable = true;
            }
        }
        if self.window != after.window {
            return "changed";
        }
        if comparable && self == after {
            "unchanged"
        } else {
            "unknown"
        }
    }
}

#[derive(Clone, Copy)]
struct Attempt {
    input: Input,
    count: u8,
    at: Instant,
}

#[derive(Clone, Copy, Default)]
pub(super) struct State {
    evidence: Evidence,
    attempt: Option<Attempt>,
}

impl State {
    // A read-only refresh must not clear a warning unless the evidence changes.
    pub fn refresh(self, evidence: Evidence) -> Self {
        let attempt = if self.evidence.change(evidence) == "unchanged" {
            self.attempt
        } else {
            None
        };
        Self { evidence, attempt }
    }

    fn repeats(self, input: Input) -> u8 {
        self.attempt
            .filter(|a| a.input == input && a.at.elapsed() < Duration::from_secs(30))
            .map_or(0, |a| a.count)
    }

    pub fn blocked(self, input: Option<Input>) -> bool {
        input.is_some_and(|i| self.repeats(i) >= 2)
    }

    pub fn needs_recheck(self, input: Option<Input>, after: Self, deadline: &Deadline) -> bool {
        input.is_some_and(|i| matches!(i.kind, "click" | "enter" | "secondary"))
            && self.evidence.change(after.evidence) == "unchanged"
            && deadline.check().is_ok()
            && deadline.until.saturating_duration_since(Instant::now())
                > Duration::from_millis(1500)
    }

    pub fn record(&mut self, before: Self, input: Option<Input>, verified: bool) -> Value {
        let change = before.evidence.change(self.evidence);
        self.attempt = input
            .filter(|_| !verified && change == "unchanged")
            .map(|input| Attempt {
                input,
                count: before.repeats(input) + 1,
                at: Instant::now(),
            });
        let count = self.attempt.map_or(0, |a| a.count);
        json!({
            "change": change,
            "action": input.map(|i| i.kind),
            "unchanged_attempts": count,
            "next_repeat_blocked": count >= 2,
            "window_image_changed": before.evidence.image.zip(self.evidence.image).map(|(a,b)| a != b),
            "controls_changed": before.evidence.controls.zip(self.evidence.controls).map(|(a,b)| a != b),
            "dialogs_changed": before.evidence.dialogs.zip(self.evidence.dialogs).map(|(a,b)| a != b),
        })
    }
}

// Retry only the read, never the operation. Keep the last complete sample for
// the receipt and leave time for one capture on the shared desktop worker.
pub(super) fn sample<T>(
    verify: Option<&Value>,
    deadline: &Deadline,
    mut read: impl FnMut() -> Result<(Value, T), String>,
) -> Result<(Value, T), String> {
    let start = Instant::now();
    let mut attempts = 0;
    loop {
        deadline.check()?;
        let (mut data, controls) = read()?;
        let Some(condition) = verify else {
            return Ok((data, controls));
        };
        attempts += 1;
        data["verification_samples"] = Value::from(attempts);
        let delay = Duration::from_millis(100 * attempts);
        if verify_observation(&data, condition)["passed"] == true
            || !data["accessibility_error"].is_null()
            || attempts >= 4
            || start.elapsed() + delay > Duration::from_millis(900)
            || deadline.until.saturating_duration_since(Instant::now())
                <= delay + Duration::from_millis(500)
        {
            return Ok((data, controls));
        }
        std::thread::sleep(delay);
    }
}

/// A failed wait, missing tree or popup needs visual context. Explicit choices always win.
pub(super) fn capture_pixels(requested: Option<bool>, data: &Value, passed: bool, popup: bool) -> bool {
    requested.unwrap_or_else(|| {
        !passed || popup || data["accessibility"]["truncated"] == true
            || data["accessibility"]["tree"].as_str().is_none_or(|s| s.trim().is_empty())
            || !data["accessibility_error"].is_null()
    })
}

pub(crate) fn next_step(data: &Value) -> &'static str {
    if data.get("plan_completed").is_some() {
        if data["pressed_risky"] == true {
            return "A pressed control mutated to a risky label mid-plan and execution stopped immediately. Inspect the latest state and ask the user before proceeding.";
        }
        if data["pressed_changed"] == true {
            return "A pressed control's label changed unexpectedly mid-plan and execution stopped. Inspect the latest state before any further input.";
        }
        if data["repeat_blocked"] == true {
            return "First step repeated a failed click on an unchanged screen. Inspect controls and choose a different target or approach.";
        }
        if data["plan_completed"] == true && data["goal_verified"] == true {
            return "Plan completed and the final check verified the outcome. Report the verified result to the user.";
        }
        if data["input_echo_warning"].is_string() {
            return "The final match may only echo the input. Check an independent result before reporting completion.";
        }
        if data["plan_completed"] == true && data["observation"]["data"]["final_check"]["passed"] == false {
            return "The final observation no longer proves the requested condition. Inspect the latest state or wait with until_control. Do not repeat the input.";
        }
        if data["plan_completed"] == true {
            return "Plan completed. Inspect the fresh observation and accessibility_diff before declaring the goal finished or submitting another plan.";
        }
        return "Plan stopped early at a failed check. Inspect step_results, seen_instead, and the fresh observation before planning the next step; do not blindly replay the failed step.";
    }
    let receipt = data.get("action_result").unwrap_or(data);
    match receipt["delivery"].as_str() {
        Some("virtual_pointer") => return "Only Vivian's virtual pointer was positioned. No input was sent. Locate again before any click.",
        Some("window_message") if receipt["region_changed"] != true =>
            return "Window messages were dispatched once but no local change was confirmed. The app may require raw input. Stop without retry or foreground fallback.",
        Some("window_message") =>
            return "Local pixels changed after one background action. Check independent evidence before claiming success. Do not automatically repeat.",
        _ => {}
    }
    if data["action_result"]["input_sent"] == false || data["input_sent"] == false {
        return "The checkbox already had the requested state. No toggle was sent. Check the latest evidence before continuing.";
    }
    if data.get("observation").is_none() {
        "Input ran once. Observation was disabled. Use computer_state to check the outcome before further input."
    } else if data["observation"]["success"] != true {
        "Input ran once. Inspect again with computer_state before further input. Never replay it based on missing evidence."
    } else if data["feedback"]["next_repeat_blocked"] == true {
        "This input ran twice without observed change. A third identical input will be blocked. Inspect focus, controls and dialogs or report the blocker."
    } else if data["feedback"]["dialogs_changed"] == true {
        "An owned dialog changed. Inspect the screenshots list and observe the dialog in its own window before interacting with it."
    } else if data["verification"]["passed"] == false {
        "Postcondition not confirmed. Inspect controls and dialogs or observe again. Do not repeat input automatically."
    } else if data["verification"]["passed"] == true {
        "Only the requested postcondition is confirmed. Check remaining requirements before declaring success."
    } else if data["feedback"]["change"] == "unchanged" {
        match data["feedback"]["action"].as_str() {
            Some("enter") => "No observed reaction to Enter. Check field focus, validation and the submit button. Do not assume submission or press Enter again automatically.",
            Some("click" | "secondary") => "No observed reaction. Check whether the intended control is enabled and use its latest element index. Do not assume success or click again automatically.",
            Some("scroll") => "No observed movement. Check for the end of the page or another scrollable area.",
            _ => "No observed change. Inspect the target and focus before proceeding. Do not repeat input automatically.",
        }
    } else if data["feedback"]["change"] == "unknown" {
        "Before and after evidence is not comparable. Check the latest observation before any further input."
    } else {
        "Evaluate fresh evidence before another input. A visual change or passed postcondition alone does not verify the goal."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{atomic::AtomicBool, Arc};

    #[test]
    fn automatic_capture_only_skips_pixels_for_usable_verified_state() {
        let good = json!({"accessibility":{"tree":"check box","truncated":false}});
        assert!(!capture_pixels(None, &good, true, false));
        assert!(capture_pixels(None, &good, true, true));
        assert!(capture_pixels(None, &good, false, false));
        assert!(capture_pixels(None, &Value::Null, true, false));
        assert!(capture_pixels(Some(true), &good, true, false));
        assert!(!capture_pixels(Some(false), &Value::Null, false, true));
        let truncated = json!({"accessibility":{"tree":"partial","truncated":true}});
        assert!(capture_pixels(None, &truncated, true, false));
    }

    fn deadline(ms: u64) -> Deadline {
        Deadline {
            until: Instant::now() + Duration::from_millis(ms),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    fn action(value: Value) -> Option<Input> {
        Input::from_action(&serde_json::from_value(value).unwrap())
    }

    fn frame(image: u64) -> State {
        State::default().refresh(Evidence {
            image: Some(image),
            ..Default::default()
        })
    }

    #[test]
    fn unchanged_repeats_survive_read_only_refresh_but_not_progress_or_expiry() {
        let click = action(json!({"action":"click","x":23,"y":37,"screenshot_id":"old"}));
        let same =
            action(json!({"action":"click","button":"left","x":23,"y":37,"screenshot_id":"new"}));
        let mut second = frame(7);
        let first = second.record(frame(7), click, false);
        assert_eq!(first["unchanged_attempts"], 1);
        assert!(!second.blocked(same));
        let refreshed = second.refresh(second.evidence);
        let mut third = frame(7);
        let warning = third.record(refreshed, same, false);
        assert_eq!(warning["next_repeat_blocked"], true);
        assert!(third.blocked(click));
        assert!(!third.blocked(action(json!({"action":"click","x":24,"y":37}))));
        assert!(!third.blocked(action(
            json!({"action":"click","button":"right","x":23,"y":37})
        )));
        assert!(!third.refresh(frame(8).evidence).blocked(click));
        third.attempt.as_mut().unwrap().at -= Duration::from_secs(31);
        assert!(!third.blocked(click));
    }

    #[test]
    fn page_changes_and_successful_checks_never_accumulate_strikes() {
        let scroll = action(json!({"action":"scroll","steps":3,"x":2,"y":3}));
        let mut previous = frame(0);
        for page in 1..6 {
            let mut next = frame(page);
            let reaction = next.record(previous, scroll, false);
            assert_eq!(reaction["change"], "changed");
            assert!(!next.blocked(scroll));
            previous = next;
        }
        let mut same = previous;
        assert_eq!(same.record(previous, scroll, true)["unchanged_attempts"], 0);
    }

    #[test]
    fn compare_controls_and_dialogs_without_confusing_popup_with_main_image() {
        let state = |label: &str, popups: &[i64]| {
            State::default().refresh(Evidence::capture(
                &json!({"accessibility":{"elements":[{"name":label}]}}),
                &[Pixels::png("main".into(), vec![42])],
                "main",
                Some(popups),
            ))
        };
        let before = state("Search", &[]);
        let controls = state("Results", &[]).record(before, None, false);
        assert_eq!(controls["change"], "changed");
        assert_eq!(controls["controls_changed"], true);
        assert_eq!(controls["window_image_changed"], false);
        let dialog = state("Search", &[17]).record(before, None, false);
        assert_eq!(dialog["dialogs_changed"], true);
        assert_eq!(dialog["change"], "changed");
        assert_eq!(dialog["window_image_changed"], false);
        assert!(
            next_step(&json!({"observation":{"success":true},"feedback":dialog}))
                .contains("dialog")
        );
    }

    #[test]
    fn incomplete_evidence_and_disabled_observations_are_not_no_change() {
        let enter = action(json!({"action":"key","keys":"RETURN"}));
        assert_eq!(enter, action(json!({"action":"key","keys":"enter"})));
        let mut incomplete = frame(1);
        incomplete.evidence.incomplete = true;
        for mut next in [incomplete, State::default()] {
            let status = next.record(frame(1), enter, false);
            assert_eq!(status["change"], "unknown");
            assert_eq!(status["unchanged_attempts"], 0);
            assert!(!frame(1).needs_recheck(enter, next, &deadline(5000)));
        }
        assert!(next_step(&json!({})).contains("disabled"));
        assert!(next_step(&json!({"observation":{"success":false}})).contains("Never replay"));
    }

    #[test]
    fn slow_submit_rechecks_only_with_budget_and_matching_evidence() {
        let enter = action(json!({"action":"key","keys":"Enter"}));
        let before = frame(1);
        assert!(before.needs_recheck(enter, frame(1), &deadline(5000)));
        assert!(!before.needs_recheck(enter, frame(1), &deadline(1000)));
        assert!(!before.needs_recheck(enter, frame(2), &deadline(5000)));
        let reaction = frame(1).record(before, enter, false);
        assert!(
            next_step(&json!({"observation":{"success":true},"feedback":reaction}))
                .contains("Enter")
        );
    }

    #[test]
    fn typing_history_does_not_echo_text() {
        let input = action(json!({"action":"type","text":"sensitive test contents"}));
        let status = frame(1).record(frame(1), input, false);
        assert!(!status.to_string().contains("sensitive"));
        assert_ne!(input, action(json!({"action":"type","text":"other"})));
    }

    #[test]
    fn delayed_control_returns_matching_sample_and_indices() {
        let condition = json!({"property":"value","automation_id":"search","expected":"done"});
        let mut reads = 0;
        let (data, index) = sample(Some(&condition), &deadline(5000), || {
            reads += 1;
            let value = if reads == 1 { "loading" } else { "done" };
            Ok((
                json!({"accessibility":{"elements":[{"automation_id":"search","value":value}]}}),
                reads,
            ))
        })
        .unwrap();
        assert_eq!(index, 2);
        assert_eq!(data["verification_samples"], 2);
        assert_eq!(verify_observation(&data, &condition)["passed"], true);
    }

    #[test]
    fn stops_on_match_error_or_limited_budget() {
        let condition = json!({"property":"window_title","expected":"Saved"});
        for (data, ms) in [
            (json!({"window":{"title":"Saved"}}), 5000),
            (json!({"accessibility_error":"unavailable"}), 5000),
            (json!({}), 450),
        ] {
            let (result, ()) =
                sample(Some(&condition), &deadline(ms), || Ok((data.clone(), ()))).unwrap();
            assert_eq!(result["verification_samples"], 1);
        }
        let (data, ()) = sample(None, &deadline(5000), || Ok((json!({}), ()))).unwrap();
        assert_eq!(data, json!({}));
    }

    #[test]
    fn persistent_mismatch_is_bounded_and_remains_unverified() {
        let condition = json!({"property":"window_title","expected":"Saved"});
        let (data, ()) = sample(Some(&condition), &deadline(5000), || {
            Ok((json!({"window":{"title":"Pending"}}), ()))
        })
        .unwrap();
        assert_eq!(data["verification_samples"], 4);
        assert_eq!(verify_observation(&data, &condition)["passed"], false);
    }

    #[test]
    fn cancelled_request_does_not_read() {
        let d = deadline(5000);
        d.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        assert!(sample::<()>(None, &d, || panic!("unexpected read")).is_err());
    }

    #[test]
    fn missing_capture_and_popup_are_not_window_evidence() {
        let pixels = |name: &str, byte| Pixels::png(name.into(), vec![byte]);
        assert_eq!(fingerprint(&[], "a"), None);
        assert_eq!(fingerprint(&[pixels("a-popup-1", 1)], "a"), None);
        let before = fingerprint(&[pixels("a", 1)], "a");
        assert_eq!(before, fingerprint(&[pixels("b", 1)], "b"));
        assert_ne!(before, fingerprint(&[pixels("b", 2)], "b"));
    }
}
