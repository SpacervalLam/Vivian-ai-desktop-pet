//! Gemini 3.8 Expressive TTS 后端（Interactions API）
//!
//! ## 端点
//! - `POST {base}/v1beta/interactions`（默认 `https://generativelanguage.googleapis.com`）
//! - 模型：`gemini-3.8-flash-tts`（默认，表现力强）或 `gemini-3.8-flash-lite-tts`（低延迟）
//!
//! ## 鉴权
//! - 请求头 `x-goog-api-key: <api_key>`
//! - 请求头 `Api-Revision: 2026-05-20`
//!
//! ## 情感与风格控制
//! 通过 `speech_metadata` annotation 的 `style` 字段控制说话语气：
//! 自动将角色当前的 `current_emotion`（如 happy / sad / shy / angry）与用户配置的
//! `gemini_style_prompt` 组合，使桌宠语音随情绪自然变化。
//!
//! ## 输出格式
//! 一元（non-streaming）响应直接返回带 RIFF 头的完整 WAV（`audio/wav`），
//! `rodio` 可直接从内存解码播放。

use base64::Engine as _;
use serde_json::{json, Value};

use crate::error::{VivianError, VivianResult};
use crate::network::http_client::get_global_client;

use super::tts::{TtsConfig, VoiceInfo};
use super::tts_backend::{AudioFormat, TtsBackend, TtsSynthesisResult};

/// 官方入口（可通过 `gemini_endpoint` 覆盖为反代地址）
const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// 默认模型：Gemini 3.8 Flash TTS（支持表现力风格标注与多语种）
const DEFAULT_MODEL: &str = "gemini-3.8-flash-tts";
/// 默认预置音色
const DEFAULT_VOICE: &str = "Kore";

/// 预置音色表（Gemini 3.8 TTS 官方预置音色）
const PREBUILT_VOICES: &[(&str, &str, &str)] = &[
    ("Kore", "Kore (Firm / Clear)", "Female"),
    ("Zephyr", "Zephyr (Bright / Lively)", "Female"),
    ("Aoede", "Aoede (Breezy / Warm)", "Female"),
    ("Leda", "Leda (Youthful / Gentle)", "Female"),
    ("Callirrhoe", "Callirrhoe (Easy-going)", "Female"),
    ("Autonoe", "Autonoe (Bright)", "Female"),
    ("Puck", "Puck (Upbeat / Playful)", "Male"),
    ("Charon", "Charon (Informative / Calm)", "Male"),
    ("Fenrir", "Fenrir (Excitable / Bold)", "Male"),
    ("Orus", "Orus (Firm / Deep)", "Male"),
    ("Enceladus", "Enceladus (Breathy / Soft)", "Male"),
    ("Iapetus", "Iapetus (Clear)", "Male"),
];

pub struct GeminiTtsBackend;

impl GeminiTtsBackend {
    pub fn new() -> Self {
        Self
    }

    fn api_key(config: &TtsConfig) -> VivianResult<&str> {
        config
            .gemini_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| VivianError::Speech("Gemini TTS API Key 未配置".to_string()))
    }

    fn voice(config: &TtsConfig) -> String {
        config
            .gemini_voice
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_VOICE)
            .to_string()
    }

    fn model(config: &TtsConfig) -> String {
        config
            .gemini_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_start_matches("models/"))
            .unwrap_or(DEFAULT_MODEL)
            .to_string()
    }

    fn interactions_endpoint(config: &TtsConfig) -> String {
        let raw = config
            .gemini_endpoint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_BASE_URL)
            .trim_end_matches('/');

        if raw.ends_with("/interactions") {
            return raw.to_string();
        }
        if let Ok(mut url) = reqwest::Url::parse(raw) {
            let path = url.path().trim_end_matches('/');
            if path.is_empty() {
                url.set_path("/v1beta/interactions");
                return url.to_string();
            }
            if path == "/v1" || path == "/v1beta" {
                url.set_path(&format!("{path}/interactions"));
                return url.to_string();
            }
        }
        format!("{raw}/interactions")
    }

    /// 将角色情绪标签映射为自然语言语音风格提示
    fn emotion_to_style(emotion: &str) -> Option<&'static str> {
        match emotion.trim().to_ascii_lowercase().as_str() {
            "happy" | "joy" | "smile" | "cheerful" => Some("cheerful, warm, and friendly"),
            "excited" | "elated" => Some("energetic, upbeat, and enthusiastic"),
            "sad" | "cry" | "melancholy" | "down" => Some("soft, gentle, and slightly melancholic"),
            "angry" | "annoyed" | "tsundere" => Some("firm, sharp, and slightly frustrated"),
            "shy" | "embarrassed" | "blush" => Some("soft, shy, and gentle"),
            "surprised" | "shocked" => Some("lively and pleasantly surprised"),
            "calm" | "relaxed" | "peaceful" => Some("calm, soothing, and relaxed"),
            "worried" | "anxious" | "nervous" => Some("caring and slightly concerned"),
            "sleepy" | "tired" => Some("drowsy, slow, and soft"),
            "playful" | "teasing" => Some("playful and lighthearted"),
            _ => None,
        }
    }

    /// 合并用户配置的风格提示与当前情绪提示
    fn effective_style(config: &TtsConfig) -> Option<String> {
        let base_style = config
            .gemini_style_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let emotion_style = config
            .current_emotion
            .as_deref()
            .and_then(Self::emotion_to_style);

        match (base_style, emotion_style) {
            (Some(b), Some(e)) => Some(format!("{b}; {e}")),
            (Some(b), None) => Some(b.to_string()),
            (None, Some(e)) => Some(e.to_string()),
            (None, None) => None,
        }
    }

    /// 构造 Gemini 3.8 TTS Interactions API 请求体
    fn request_body(config: &TtsConfig, text: &str) -> Value {
        let mut text_block = json!({
            "type": "text",
            "text": text,
        });
        if let Some(style) = Self::effective_style(config) {
            text_block["annotations"] = json!([{
                "type": "speech_metadata",
                "style": style,
            }]);
        }

        json!({
            "model": Self::model(config),
            "input": [{
                "type": "user_input",
                "content": [text_block],
            }],
            "response_format": {
                "type": "audio",
            },
            "generation_config": {
                "speech_config": [
                    { "voice": Self::voice(config) }
                ]
            }
        })
    }

    /// 从 Interactions 响应体中提取最后一个音频块
    fn parse_audio_response(value: &Value) -> VivianResult<TtsSynthesisResult> {
        let mut last_audio: Option<(String, Option<String>)> = None;

        if let Some(steps) = value.get("steps").and_then(|v| v.as_array()) {
            for step in steps {
                if step.get("type").and_then(|v| v.as_str()) != Some("model_output") {
                    continue;
                }
                if let Some(contents) = step.get("content").and_then(|v| v.as_array()) {
                    for item in contents {
                        if item.get("type").and_then(|v| v.as_str()) == Some("audio") {
                            if let Some(data) = item.get("data").and_then(|v| v.as_str()) {
                                let mime = item
                                    .get("mime_type")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string());
                                last_audio = Some((data.to_string(), mime));
                            }
                        }
                    }
                }
            }
        }

        let (b64, mime) = last_audio.ok_or_else(|| {
            VivianError::Speech("Gemini TTS 响应中未包含音频数据".to_string())
        })?;
        let audio = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| VivianError::Speech(format!("Gemini TTS 音频解码失败: {e}")))?;
        if audio.is_empty() {
            return Err(VivianError::Speech("Gemini TTS 返回了空音频".to_string()));
        }

        let format = match mime.as_deref().unwrap_or("audio/wav").to_ascii_lowercase().as_str() {
            m if m.contains("mpeg") || m.contains("mp3") => AudioFormat::Mp3,
            m if m.contains("ogg") || m.contains("opus") => AudioFormat::Ogg,
            m if m.contains("l16") || m.contains("pcm") => AudioFormat::Pcm,
            _ => AudioFormat::Wav,
        };

        Ok(TtsSynthesisResult::new(audio, format))
    }
}

#[async_trait::async_trait]
impl TtsBackend for GeminiTtsBackend {
    fn name(&self) -> &'static str {
        "gemini"
    }

    fn requires_network(&self) -> bool {
        true
    }

    async fn synthesize(&self, text: &str, config: &TtsConfig) -> VivianResult<TtsSynthesisResult> {
        let api_key = Self::api_key(config)?;
        let url = Self::interactions_endpoint(config);
        let body = Self::request_body(config, text);

        let client = get_global_client();
        let resp = client
            .post(&url)
            .header("x-goog-api-key", api_key)
            .header("Api-Revision", "2026-05-20")
            .json(&body)
            .send()
            .await
            .map_err(|e| VivianError::Speech(format!("Gemini TTS 请求失败: {e}")))?;

        let status = resp.status();
        let raw_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let preview: String = raw_text.chars().take(300).collect();
            crate::providers::quota_alerts::record_service_http_error_global(
                &url,
                "gemini-tts",
                "tts",
                status.as_u16(),
                &raw_text,
            );
            return Err(VivianError::Speech(format!(
                "Gemini TTS HTTP {status}: {preview}"
            )));
        }
        crate::providers::quota_alerts::clear_service_alert_global(&url, "gemini-tts");

        let value: Value = serde_json::from_str(&raw_text)
            .map_err(|e| VivianError::Speech(format!("Gemini TTS JSON 解析失败: {e}")))?;
        Self::parse_audio_response(&value)
    }

    async fn list_voices(&self, _config: &TtsConfig) -> VivianResult<Vec<VoiceInfo>> {
        Ok(PREBUILT_VOICES
            .iter()
            .map(|(id, name, _gender)| VoiceInfo {
                id: (*id).to_string(),
                name: (*name).to_string(),
                language: "multilingual".to_string(),
            })
            .collect())
    }

    async fn health_check(&self, config: &TtsConfig) -> bool {
        Self::api_key(config).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_body_includes_speech_metadata_for_emotion_and_style() {
        let mut cfg = TtsConfig::default();
        cfg.gemini_voice = Some("Zephyr".to_string());
        cfg.gemini_style_prompt = Some("anime companion".to_string());
        cfg.current_emotion = Some("happy".to_string());

        let body = GeminiTtsBackend::request_body(&cfg, "Hello there!");
        assert_eq!(body["model"], "gemini-3.8-flash-tts");
        assert_eq!(body["response_format"]["type"], "audio");
        assert_eq!(body["generation_config"]["speech_config"][0]["voice"], "Zephyr");
        assert_eq!(
            body["input"][0]["content"][0]["annotations"][0]["type"],
            "speech_metadata"
        );
        assert_eq!(
            body["input"][0]["content"][0]["annotations"][0]["style"],
            "anime companion; cheerful, warm, and friendly"
        );
    }

    #[test]
    fn parse_audio_response_decodes_wav() {
        let wav = b"RIFF\x24\x00\x00\x00WAVEfmt ";
        let b64 = base64::engine::general_purpose::STANDARD.encode(wav);
        let value = json!({
            "steps": [{
                "type": "model_output",
                "content": [{
                    "type": "audio",
                    "mime_type": "audio/wav",
                    "data": b64
                }]
            }]
        });
        let result = GeminiTtsBackend::parse_audio_response(&value).unwrap();
        assert_eq!(result.format, AudioFormat::Wav);
        assert_eq!(result.audio, wav);
    }

    #[test]
    fn interactions_endpoint_normalizes_base_urls() {
        let mut cfg = TtsConfig::default();
        assert_eq!(
            GeminiTtsBackend::interactions_endpoint(&cfg),
            "https://generativelanguage.googleapis.com/v1beta/interactions"
        );
        cfg.gemini_endpoint = Some("https://proxy.example/v1beta".to_string());
        assert_eq!(
            GeminiTtsBackend::interactions_endpoint(&cfg),
            "https://proxy.example/v1beta/interactions"
        );
    }
}
