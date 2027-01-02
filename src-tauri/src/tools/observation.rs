//! Classify actual tool effects, never words from the conversation. Mixed
//! dispatchers expose only their non-mutating operations during observation.
use serde_json::Value;

fn read_actions(name: &str) -> &'static [&'static str] {
    match name {
        "wallpaper_control" => &["list"],
        "media_control" => &["now_playing"],
        "local_audio" => &["search", "status"],
        "manage_todo" | "manage_scheduled" => &["list", "get"],
        "computer_state" => &["list", "applications", "observe", "foreground_app", "active_window", "memory_usage"],
        "edit_file" => &["view"],
        _ => &[],
    }
}

pub(crate) fn has_read_mode(name: &str, read_only: bool) -> bool {
    read_only || name == "take_screenshot" || !read_actions(name).is_empty()
}

pub(crate) fn permits(name: &str, args: &Value, read_only: bool) -> bool {
    if name == "take_screenshot" {
        return ["save", "copy_to_clipboard"].iter()
            .all(|field| args.get(*field).is_none_or(|value| value == false));
    }
    let actions = read_actions(name);
    if actions.is_empty() { return read_only; }
    args["action"].as_str().is_some_and(|action| actions.contains(&action))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn observation_cannot_turn_into_a_write() {
        assert!(permits("new_read_tool", &json!({}), true));
        assert!(!permits("new_change_tool", &json!({"action":"list"}), false));
        assert!(permits("edit_file", &json!({"action":"view"}), false));
        assert!(!permits("edit_file", &json!({"action":"replace"}), false));
        assert!(permits("take_screenshot", &json!({}), false));
        assert!(!permits("take_screenshot", &json!({"save":true}), false));
        assert!(!permits("take_screenshot", &json!({"copy_to_clipboard":true}), false));
        assert!(!permits("computer_state", &json!({"action":"guide"}), true));
        assert!(permits("computer_state", &json!({"action":"observe"}), true));
    }
}
