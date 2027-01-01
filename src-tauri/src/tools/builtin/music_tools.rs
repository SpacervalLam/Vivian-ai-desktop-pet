//! Local audio only. Listing has no playback side effects. The caller selects a file.
use crate::music::local;
use crate::tools::types::{
    PermissionResult, Tool, ToolCategory, ToolResult, ToolRiskTier, ToolUseContext,
    ValidationResult,
};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;

pub struct LocalAudioTool;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Search {
        #[serde(default)]
        query: String,
        directory: Option<String>,
        #[serde(default = "default_limit")]
        limit: usize,
    },
    Play {
        path: PathBuf,
    },
    Status {},
    Pause {},
    Resume {},
    Stop {},
}

fn default_limit() -> usize {
    12
}

fn parse(input: &Value) -> Result<Request, String> {
    let request: Request = serde_json::from_value(input.clone()).map_err(|e| e.to_string())?;
    match &request {
        Request::Search {
            directory, limit, ..
        } => {
            if !(1..=50).contains(limit) {
                return Err("limit must be between 1 and 50".into());
            }
            if input.get("directory").is_some()
                && directory
                    .as_ref()
                    .is_none_or(|s| !std::path::Path::new(s).is_absolute())
            {
                return Err("directory must be an absolute path".into());
            }
        }
        Request::Play { path } if !path.is_absolute() || !local::is_audio_path(path) => {
            return Err("play requires an absolute audio file path".into());
        }
        _ => {}
    }
    Ok(request)
}

fn search(query: String, directory: Option<String>, limit: usize) -> ToolResult {
    let dirs = match directory {
        Some(dir) if !std::path::Path::new(&dir).is_dir() => {
            return ToolResult::standard_error(
                "Audio directory not found",
                Some("DirectoryNotFound"),
                None,
            )
        }
        Some(dir) => vec![dir],
        None => local::default_search_dirs()
            .into_iter()
            .filter(|dir| std::path::Path::new(dir).ends_with("Music"))
            .collect(),
    };
    let tracks = local::scan(&dirs);
    let matches: Vec<Value> = if query.trim().is_empty() {
        tracks
            .iter()
            .take(limit)
            .map(|t| json!({"path":t.path,"title":t.title,"artist":t.artist}))
            .collect()
    } else {
        local::search(&tracks, &query, limit)
            .into_iter()
            .map(|t| json!({"path":t.id,"title":t.title,"artist":t.artist}))
            .collect()
    };
    ToolResult::success(
        json!({"directories":dirs,"matches":matches,"scanned":tracks.len(),"limit":limit}),
    )
}

#[async_trait]
impl Tool for LocalAudioTool {
    fn name(&self) -> &str {
        "local_audio"
    }
    fn description(&self) -> &str {
        "Search local audio files (default Music folders), play one exact path, or inspect/control Vivian's own audio stream. Search never plays."
    }
    fn description_in(&self, lang: &str) -> &str {
        match lang {
            "zh" => "检索本地音频文件（默认音乐文件夹），播放指定路径，或查询、控制 Vivian 自己的音频流。检索不会播放。",
            "ja" => "ローカル音声の検索、指定パスの再生、Vivian 内の再生状態の確認と操作。検索のみでは再生しません。",
            _ => self.description(),
        }
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","required":["action"],"additionalProperties":false,"properties":{
            "action":{"type":"string","enum":["search","play","status","pause","resume","stop"]},
            "query":{"type":"string","description":"Search only. Omit to list files."},
            "directory":{"type":"string","description":"Search only. Absolute directory."},
            "limit":{"type":"integer","minimum":1,"maximum":50},
            "path":{"type":"string","description":"Required for play only. Absolute audio file path."}
        }})
    }
    async fn validate_input(&self, input: &Value, _: &ToolUseContext) -> ValidationResult {
        match parse(input) {
            Ok(_) => ValidationResult::success(None),
            Err(error) => ValidationResult::failure(error, 2),
        }
    }
    async fn check_permissions(&self, input: &Value, _: &ToolUseContext) -> PermissionResult {
        if matches!(
            input["action"].as_str(),
            Some("search" | "status" | "pause" | "resume" | "stop")
        ) {
            return PermissionResult::allow();
        }
        PermissionResult::ask(format!(
            "本地音频 {} {}",
            input["action"].as_str().unwrap_or_default(),
            input["path"]
                .as_str()
                .or_else(|| input["directory"].as_str())
                .unwrap_or_default()
        ))
    }
    async fn call(&self, input: Value, _: &ToolUseContext) -> ToolResult {
        let request = match parse(&input) {
            Ok(action) => action,
            Err(error) => {
                return ToolResult::standard_error(&error, Some("InvalidArguments"), None)
            }
        };
        tokio::task::spawn_blocking(move || match request {
            Request::Search {
                query,
                directory,
                limit,
            } => search(query, directory, limit),
            Request::Play { path } => match local::play_path(&path) {
                Ok(outcome) => ToolResult::success(
                    json!({"path":outcome.target,"started":outcome.auto_played}),
                ),
                Err(e) => ToolResult::standard_error(&e, Some("AudioPlaybackFailed"), None),
            },
            _ => {
                let action = input["action"].as_str().unwrap_or_default();
                match local::control_current(if action == "status" {
                    "now_playing"
                } else {
                    action
                }) {
                    Some((title, playing)) => ToolResult::success(
                        json!({"title":title,"playing":playing,"action":action}),
                    ),
                    None if action == "status" => {
                        ToolResult::success(json!({"playing":false,"title":null}))
                    }
                    None => ToolResult::standard_error(
                        "No active local stream",
                        Some("NoLocalStream"),
                        None,
                    ),
                }
            }
        })
        .await
        .unwrap_or_else(|e| ToolResult::error(e.to_string()))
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
    fn should_defer(&self) -> bool {
        true
    }
    fn search_hint(&self) -> &str {
        "audio music mp3 wav local 本地音乐 放歌 播放 音楽"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn search_only_reports_files_and_never_chooses_a_player() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Song.mp3"), b"not playable").unwrap();
        let ctx = ToolUseContext::default();
        for (q, count) in [("absent", 0), ("Song", 1), ("", 1)] {
            let result = LocalAudioTool
                .call(
                    json!({"action":"search","directory":dir.path(),"query":q}),
                    &ctx,
                )
                .await;
            assert!(result.success);
            let data = result.data.unwrap();
            assert_eq!(data["matches"].as_array().unwrap().len(), count);
            assert_eq!(data.as_object().unwrap().len(), 4);
            assert!(!data.to_string().contains("application"));
        }
        for args in [
            json!({}),
            json!({"action":"play","query":"Song"}),
            json!({"action":"play","path":"x.mp3"}),
            json!({"action":"search","limit":0}),
            json!({"action":"search","directory":null}),
            json!({"action":"play","target_app":"player"}),
            json!({"action":"search","index":2}),
        ] {
            assert!(parse(&args).is_err(), "{args}");
        }
    }
}
