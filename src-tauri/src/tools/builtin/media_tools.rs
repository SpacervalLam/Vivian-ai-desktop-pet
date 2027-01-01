//! Transport controls for one system media session or one explicit media key.

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::tools::types::{
    PermissionResult, Tool, ToolCategory, ToolResult, ToolRiskTier, ToolUseContext,
    ValidationResult,
};
use crate::world::{MusicSource, PlaybackAction};

// VK 常量
const VK_MEDIA_PLAY_PAUSE: u8 = 0xB3;
const VK_MEDIA_NEXT_TRACK: u8 = 0xB0;
const VK_MEDIA_PREV_TRACK: u8 = 0xB1;
const VK_VOLUME_UP: u8 = 0xAF;
const VK_VOLUME_DOWN: u8 = 0xAE;
const VK_VOLUME_MUTE: u8 = 0xAD;

pub(crate) fn effective_media_action(args: &Value) -> String {
    args["action"].as_str().unwrap_or_default().trim().to_owned()
}

/// No file opening, search, or change to the system volume.
pub(crate) fn routine_media_action(input: &Value) -> bool {
    matches!(effective_media_action(input).as_str(),
        "now_playing" | "pause" | "resume" | "stop" | "play_pause" | "next_track" | "previous_track")
}

/// 将 action 字符串映射到 (VK 码, 标签)
fn map_action(action: &str) -> Option<(u8, &'static str)> {
    match action {
        "play_pause" => Some((VK_MEDIA_PLAY_PAUSE, "Play/Pause")),
        "next_track" => Some((VK_MEDIA_NEXT_TRACK, "Next Track")),
        "previous_track" => Some((VK_MEDIA_PREV_TRACK, "Previous Track")),
        "volume_up" => Some((VK_VOLUME_UP, "Volume Up")),
        "volume_down" => Some((VK_VOLUME_DOWN, "Volume Down")),
        "mute" => Some((VK_VOLUME_MUTE, "Mute")),
        _ => None,
    }
}

/// 媒体控制工具：通过 `action` 参数发送对应的媒体键
///

pub struct MediaControlTool;

impl MediaControlTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MediaControlTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for MediaControlTool {
    fn name(&self) -> &str {
        "media_control"
    }

    fn description(&self) -> &str {
        "Control existing playback or system volume. Prefer pause, resume and stop over toggling play_pause. A rejected session command never sends a media key."
    }

    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "控制已有播放或系统音量。暂停用 pause，继续用 resume，停止用 stop。play_pause 和 mute 是切换操作。只操作系统媒体会话或显式指定的媒体键。",
            "ja" => "再生中の曲と音量を操作。停止は stop、一時停止は pause、再開は resume。",
            _ => self.description(),
        }
    }

    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "暂停一下\n继续播放\n下一首\n音量小一点\n别放了\n静音\n现在放的什么歌",
            "en" => "pause it\nresume playback\nnext track\nturn it down\nstop playing\nwhat is playing",
            "ja" => "再生を再開\n一時停止して\n次の曲\n音量を下げて\n再生を止めて",
            _ => "",
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({"type":"object","required":["action"],"properties":{
            "action":{"type":"string","enum":["pause","resume","stop","play_pause","next_track",
                "previous_track","volume_up","volume_down","mute","now_playing"]},
            "media_key":{"type":"boolean","description":"Explicit global key instead of session control, only for play_pause, next_track or previous_track."},
            "target_app":{"type":"string","description":"Optional player ID for playback or now_playing. Omit for system volume and mute."}
        }})
    }

    async fn validate_input(&self, input: &Value, _: &ToolUseContext) -> ValidationResult {
        let action = effective_media_action(input);
        let volume = matches!(action.as_str(), "volume_up" | "volume_down" | "mute");
        let key = input.get("media_key");
        if input.as_object().is_none_or(|obj| obj.keys().any(|k| !matches!(k.as_str(), "action"|"target_app"|"media_key")))
            || key.is_some_and(|v| !v.is_boolean() || !matches!(action.as_str(),"play_pause"|"next_track"|"previous_track"))
            || input.get("target_app").is_some_and(|v| v.as_str().is_none_or(|s| s.trim().is_empty()) || volume || input["media_key"] == true) {
            return ValidationResult::failure("Invalid fields or target for this media action", 2);
        }
        if matches!(action.as_str(), "now_playing"|"pause"|"resume"|"stop") || map_action(&action).is_some() {
            ValidationResult::success(None)
        } else {
            ValidationResult::failure("Select an explicit session or volume action", 2)
        }
    }

    async fn check_permissions(&self, input: &Value, _: &ToolUseContext) -> PermissionResult {
        if routine_media_action(input) { return PermissionResult::allow(); }
        PermissionResult::ask(format!("允许系统媒体操作 {}？", effective_media_action(input)))
    }

    async fn call(&self, args: Value, ctx: &ToolUseContext) -> ToolResult {
        let valid = self.validate_input(&args, ctx).await;
        if !valid.result { return ToolResult::error(valid.message); }
        let action = effective_media_action(&args);
        let target_app = args
            .get("target_app")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if action == "now_playing" {
            return match MusicSource::new().fetch_target(target_app.clone()).await {
                Ok(Some(s)) => ToolResult::success(json!({"title":s.title,"artist":s.artist,
                    "album":s.album,"status":s.status.as_str(),"source_app":s.source_app})),
                Ok(None) => ToolResult::success(json!({"status":null,"target_app":target_app})),
                Err(e) => ToolResult::error(e.to_string()),
            };
        }
        if let Some(pa) = PlaybackAction::parse(&action).filter(|_| args["media_key"] != true) {
            match MusicSource::new().control(pa, target_app.clone()).await {
                Ok(snapshot) => {
                    let now = snapshot.as_ref().map(|s| format!("{} — {}", s.artist, s.title)).unwrap_or_default();
                    let status = snapshot.as_ref().map(|s| s.status.as_str());
                    return ToolResult::standard_success(
                        &format!("播放器已接受 {action}，回读状态 {} {now}", status.unwrap_or("未确认")),
                        Some(json!({"action":action, "via":"smtc", "now_playing":now,
                            "status":status, "target_app":target_app})),
                    );
                }
                Err(error) => {
                    // Never substitute a toggle key for an absolute state change.
                    return ToolResult::standard_error(&error.to_string(), Some("MediaControlFailed"),
                        Some(json!({"action":action,"target_app":target_app})));
                }
            }
        }
        let Some((vk, label)) = map_action(&action) else {
            return ToolResult::standard_error("Unsupported media action", Some("InvalidAction"), None);
        };

        match crate::desktop_native::send_media_key(vk) {
            Ok(()) => ToolResult::standard_success(
                &format!("已发送 {}", label),
                Some(json!({
                    "key": label,
                    "vk": vk,
                    "action": action,
                    "via": "media_key",
                })),
            ),
            Err(e) => ToolResult::standard_error(
                "媒体键发送失败",
                Some(&e),
                Some(json!({ "key": label, "action": action })),
            ),
        }
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Media
    }

    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::FsWrite
    }
}

#[tokio::test]
async fn media_actions_never_guess_a_source_or_toggle_on_failure() {
    let ctx = ToolUseContext::default();
    for input in [json!({}), json!({"query":"Song"}), json!({"action":"play"}),
        json!({"action":"pause","media_key":true}),
        json!({"action":"next_track","target_app":"player","media_key":true})] {
        assert!(!MediaControlTool.validate_input(&input, &ctx).await.result);
    }
    assert!(MediaControlTool.validate_input(&json!({"action":"next_track","media_key":true}), &ctx).await.result);
}

#[test]
fn playback_commands_are_distinct_in_every_locale() {
    for lang in ["zh", "ja", "en"] {
        let schema = MediaControlTool.parameters_schema_in(lang);
        let actions = schema["properties"]["action"]["enum"].as_array().unwrap();
        assert!(!actions.contains(&json!("play")));
        for command in ["pause","resume","stop"] {
            assert!(actions.contains(&json!(command)));
            assert!(PlaybackAction::parse(command).is_some() && map_action(command).is_none());
        }
        assert!(actions.contains(&json!("now_playing")));
        assert_eq!(schema["required"], json!(["action"]));

    }
}
