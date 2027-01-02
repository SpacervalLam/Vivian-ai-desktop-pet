//! Defaults affect discovery only. Registry scope and the session allowlist remain authoritative.
pub const WORK: &[&str] = &[
    "read_file",
    "write_file",
    "edit_file",
    "run_command",
    "tool_search",
    "use_skill",
    "web_search",
    "work_ask_user",
];
pub const TASK: &[&str] = &[
    "tool_search",
    "use_skill",
    // Launch and playback are common first steps. Offering their schemas does
    // not select a tool or bypass the caller's permission and mode filters.
    "open_application",
    "open_url",
    "media_control",
    "computer_state",
    "computer_plan",
    "computer_action",
    "web_search",
    "read_file",
    "delegate_to_work_agent",
];
pub const CHAT: &[&str] = &[
    "tool_search",
    "search_memory",
    "save_memory",
    "ask_user",
    "continue_thinking",
];
pub const GROUPS: &[(&str, &[&str])] = &[
    (
        "desktop",
        &[
            "take_screenshot",
            "computer_state",
            "computer_plan",
            "computer_action",
            "global_input",
        ],
    ),
    (
        "apps",
        &["open_application", "close_application", "open_url"],
    ),
    ("media", &["media_control", "local_audio"]),
    ("wallpaper", &["wallpaper_control"]),
    (
        "browser",
        &[
            "mcp__browser__tabs",
            "mcp__browser__execute",
            "mcp__browser__receipt",
            "mcp__browser__task_tab",
            "mcp__browser__snapshot",
            "mcp__browser__click",
            "mcp__browser__screenshot",
            "mcp__browser__visual",
        ],
    ),
    (
        "files",
        &[
            "read_file",
            "write_file",
            "edit_file",
            "glob",
            "grep_search",
        ],
    ),
    ("web", &["web_search", "image_search", "read_content", "share_link"]),
    (
        "memory",
        &["search_memory", "save_memory", "memory_md", "write_diary"],
    ),
    ("skills", &["use_skill", "create_skill"]),
    (
        "work",
        &[
            "run_command",
            "work_todo_write",
            "work_ask_user",
            "work_delegate",
            "read_spilled_result",
        ],
    ),
    (
        "tasks",
        &[
            "list_todo",
            "manage_todo",
            "schedule_reminder",
            "manage_scheduled",
            "schedule_wakeup",
        ],
    ),
    (
        "terminal",
        &[
            "run_job",
            "manage_job",
            "terminal_open",
            "terminal_send",
            "terminal_read",
        ],
    ),
    (
        "pet",
        &[
            "set_presence_state",
            "dock_to_edge",
            "toggle_watch_mode",
            "get_pet_interactions",
        ],
    ),
    (
        "communication",
        &[
            "send_image",
            "send_chat_message",
            "show_widget",
            "notify_companion",
        ],
    ),
    (
        "agent",
        &[
            "delegate_to_work_agent",
            "get_work_status",
            "control_work_session",
            "ask_user",
            "talk_to_character",
            "get_roommate_status",
        ],
    ),
];

/// Replace multiple deferred names with one searchable group. Singletons and
/// extensions keep their exact names, even when no group has been defined.
pub fn compact_groups<'a>(
    names: impl Iterator<Item = &'a str>,
) -> Vec<(&'static str, &'static [&'static str])> {
    let names: std::collections::HashSet<_> = names.collect();
    GROUPS
        .iter()
        .copied()
        .filter(|(_, members)| {
            members
                .iter()
                .filter(|name| names.contains(**name))
                .take(2)
                .count()
                == 2
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn group_index_preserves_singletons_and_stays_within_search_limit() {
        assert!(compact_groups(["local_audio", "custom"].into_iter()).is_empty());
        assert_eq!(
            compact_groups(["media_control", "local_audio"].into_iter())[0].0,
            "media"
        );
        let mut seen = std::collections::HashSet::new();
        for (_, members) in GROUPS {
            assert!(members.len() <= 8);
            for name in *members {
                assert!(seen.insert(name), "{name}");
            }
        }
    }
}
