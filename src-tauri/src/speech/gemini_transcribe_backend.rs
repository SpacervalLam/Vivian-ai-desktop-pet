//! Gemini 3.5 Transcribe 云端语音识别后端（Interactions API）
//!
//! - 调用 Gemini Interactions API `POST {base}/v1beta/interactions`，模型默认 `gemini-3.5-transcribe`
//! - 支持 `smart`（智能去口癖/自动标点与自我纠正）与 `verbatim`（逐字稿）两种模式
//! - 通过 `cpal` 采集麦克风音频，重采样到 16kHz 单声道 16-bit PCM 并封装为 WAV 内联发送
//! - 不支持流式 partial（HTTP 一次性返回）

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::error::{VivianError, VivianResult};
use crate::network::http_client::get_global_client;

use super::asr::{AsrBackendType, AsrConfig, AsrEngine, AsrEvent};

/// Gemini 3.5 Transcribe 后端专属配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeminiTranscribeConfig {
    /// Gemini API Key（必填，请求头 `x-goog-api-key`）
    #[serde(default)]
    pub api_key: String,
    /// API 端点（默认 `https://generativelanguage.googleapis.com`）
    #[serde(default = "default_base_url")]
    pub base_url: String,
    /// 转写模型（默认 `gemini-3.5-transcribe`）
    #[serde(default = "default_model")]
    pub model: String,
    /// 转写模式：`smart`（智能润色与标点）或 `verbatim`（逐字稿）
    #[serde(default = "default_mode")]
    pub mode: String,
    /// 单次请求最大音频时长（秒）
    #[serde(default = "default_max_audio_seconds")]
    pub max_audio_seconds: u32,
}

fn default_base_url() -> String {
    "https://generativelanguage.googleapis.com".to_string()
}

fn default_model() -> String {
    "gemini-3.5-transcribe".to_string()
}

fn default_mode() -> String {
    "smart".to_string()
}

fn default_max_audio_seconds() -> u32 {
    30
}

impl Default for GeminiTranscribeConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            base_url: default_base_url(),
            model: default_model(),
            mode: default_mode(),
            max_audio_seconds: default_max_audio_seconds(),
        }
    }
}

/// Gemini 3.5 Transcribe 后端实例
pub struct GeminiTranscribeBackend {
    config: AsrConfig,
    gemini_cfg: GeminiTranscribeConfig,
    available: bool,
    is_running: bool,
    event_tx: Option<broadcast::Sender<AsrEvent>>,
    capture_thread: Option<std::thread::JoinHandle<()>>,
    stop_flag: Option<Arc<AtomicBool>>,
    buffer: Arc<RwLock<VecDeque<i16>>>,
}

impl GeminiTranscribeBackend {
    pub fn from_config(config: AsrConfig, gemini_cfg: GeminiTranscribeConfig) -> Self {
        Self {
            config,
            gemini_cfg,
            available: true,
            is_running: false,
            event_tx: None,
            capture_thread: None,
            stop_flag: None,
            buffer: Arc::new(RwLock::new(VecDeque::with_capacity(16000 * 30))),
        }
    }

    fn interactions_endpoint(&self) -> String {
        let raw = self.gemini_cfg.base_url.trim().trim_end_matches('/');
        if raw.is_empty() {
            return "https://generativelanguage.googleapis.com/v1beta/interactions".to_string();
        }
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

    fn build_request_body(&self, wav: &[u8]) -> Value {
        let model = self
            .gemini_cfg
            .model
            .trim()
            .trim_start_matches("models/");
        let model = if model.is_empty() {
            "gemini-3.5-transcribe"
        } else {
            model
        };
        let mode = match self.gemini_cfg.mode.trim().to_ascii_lowercase().as_str() {
            "verbatim" => "verbatim",
            _ => "smart",
        };
        let audio_b64 = base64::engine::general_purpose::STANDARD.encode(wav);

        json!({
            "model": model,
            "input": [
                {
                    "type": "audio",
                    "data": audio_b64,
                    "mime_type": "audio/wav"
                }
            ],
            "generation_config": {
                "transcription_config": {
                    "mode": mode
                }
            }
        })
    }

    fn parse_transcript_response(value: &Value) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(steps) = value.get("steps").and_then(|v| v.as_array()) {
            for step in steps {
                if step.get("type").and_then(|v| v.as_str()) != Some("model_output") {
                    continue;
                }
                if let Some(contents) = step.get("content").and_then(|v| v.as_array()) {
                    for item in contents {
                        if item.get("type").and_then(|v| v.as_str()) == Some("text") {
                            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                                let trimmed = t.trim();
                                if !trimmed.is_empty() {
                                    parts.push(trimmed.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
        parts.join(" ").trim().to_string()
    }

    fn start_capture(&mut self) -> VivianResult<()> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        use cpal::{SampleFormat, SampleRate, StreamConfig};

        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| VivianError::Speech("未找到麦克风设备".to_string()))?;
        let mut supported_configs = device
            .supported_input_configs()
            .map_err(|e| VivianError::Speech(format!("查询麦克风配置失败: {e}")))?;
        let supported = supported_configs
            .next()
            .ok_or_else(|| VivianError::Speech("麦克风无可用配置".to_string()))?;
        let sample_format = supported.sample_format();
        let desired_rate = SampleRate(16000);
        let actual_rate = if supported.min_sample_rate().0 <= desired_rate.0
            && supported.max_sample_rate().0 >= desired_rate.0
        {
            16000u32
        } else {
            supported.max_sample_rate().0
        };
        let stream_config = StreamConfig {
            channels: supported.channels(),
            sample_rate: SampleRate(actual_rate),
            buffer_size: cpal::BufferSize::Default,
        };
        let stop_flag = Arc::new(AtomicBool::new(false));
        let buffer = self.buffer.clone();
        let stop_for_thread = stop_flag.clone();
        let stop_for_loop = stop_flag.clone();

        let max_samples = (self.gemini_cfg.max_audio_seconds.max(1) * 16000) as usize;
        let err_fn = |e: cpal::StreamError| {
            tracing::error!("麦克风采集错误: {e}");
        };

        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        let mut endpoint = crate::speech::endpoint::Endpoint::new(
            16000,
            &self.config.vad,
            self.config.silence_timeout_ms,
            self.event_tx.clone(),
        );
        let mut capture = super::pcm::PcmCapture::new(actual_rate, 16000, supported.channels());
        let handle = std::thread::spawn(move || {
            let stream = match sample_format {
                SampleFormat::I16 => device.build_input_stream(
                    &stream_config,
                    move |data: &[i16], _: &_| {
                        if stop_for_thread.load(Ordering::SeqCst) {
                            return;
                        }
                        let mut buf = buffer.write();
                        let remaining = max_samples.saturating_sub(buf.len());
                        let converted = capture.convert(data, |s: i16| s);
                        let converted = endpoint.filter(&converted);
                        buf.extend(converted.into_iter().take(remaining));
                    },
                    err_fn,
                    None,
                ),
                SampleFormat::U16 => device.build_input_stream(
                    &stream_config,
                    move |data: &[u16], _: &_| {
                        if stop_for_thread.load(Ordering::SeqCst) {
                            return;
                        }
                        let mut buf = buffer.write();
                        let remaining = max_samples.saturating_sub(buf.len());
                        let converted = capture.convert(data, |s: u16| (s as i32 - 32768) as i16);
                        let converted = endpoint.filter(&converted);
                        buf.extend(converted.into_iter().take(remaining));
                    },
                    err_fn,
                    None,
                ),
                SampleFormat::F32 => device.build_input_stream(
                    &stream_config,
                    move |data: &[f32], _: &_| {
                        if stop_for_thread.load(Ordering::SeqCst) {
                            return;
                        }
                        let mut buf = buffer.write();
                        let remaining = max_samples.saturating_sub(buf.len());
                        let converted =
                            capture.convert(data, |s: f32| (s.clamp(-1.0, 1.0) * 32767.0) as i16);
                        let converted = endpoint.filter(&converted);
                        buf.extend(converted.into_iter().take(remaining));
                    },
                    err_fn,
                    None,
                ),
                _ => {
                    tracing::error!("不支持的采样格式: {:?}", sample_format);
                    let _ = ready_tx.send(Err("不支持的采样格式".into()));
                    return;
                }
            };
            let stream = match stream {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!("构建输入流失败: {e}");
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            };
            if let Err(e) = stream.play() {
                tracing::error!("启动麦克风采集失败: {e}");
                let _ = ready_tx.send(Err(e.to_string()));
                return;
            }
            let _ = ready_tx.send(Ok(()));
            while !stop_for_loop.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            drop(stream);
        });

        match ready_rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            status => {
                stop_flag.store(true, Ordering::SeqCst);
                return Err(VivianError::Speech(format!("麦克风启动失败: {status:?}")));
            }
        }
        self.stop_flag = Some(stop_flag);
        self.capture_thread = Some(handle);
        Ok(())
    }

    fn build_wav(samples: &[i16]) -> Vec<u8> {
        let num_channels: u16 = 1;
        let sample_rate: u32 = 16000;
        let bits_per_sample: u16 = 16;
        let data_len = samples.len() * 2;
        let byte_rate = sample_rate * num_channels as u32 * bits_per_sample as u32 / 8;
        let block_align = num_channels * bits_per_sample / 8;
        let mut out = Vec::with_capacity(44 + data_len);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&num_channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits_per_sample.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data_len as u32).to_le_bytes());
        for &s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    async fn recognize(&self, wav: Vec<u8>) -> VivianResult<String> {
        let api_key = self.gemini_cfg.api_key.trim();
        if api_key.is_empty() {
            return Err(VivianError::Speech(
                "Gemini Transcribe API Key 未配置".to_string(),
            ));
        }
        let url = self.interactions_endpoint();
        let body = self.build_request_body(&wav);
        let resp = get_global_client()
            .post(&url)
            .header("x-goog-api-key", api_key)
            .header("Api-Revision", "2026-05-20")
            .json(&body)
            .send()
            .await
            .map_err(|e| VivianError::Network(format!("Gemini Transcribe 请求失败: {e}")))?;
        let status = resp.status();
        let raw = resp
            .text()
            .await
            .map_err(|e| VivianError::Network(format!("读取 Gemini Transcribe 响应失败: {e}")))?;
        if !status.is_success() {
            let preview: String = raw.chars().take(300).collect();
            crate::providers::quota_alerts::record_service_http_error_global(
                &url,
                &self.gemini_cfg.model,
                "asr",
                status.as_u16(),
                &raw,
            );
            return Err(VivianError::Speech(format!(
                "Gemini Transcribe 识别失败 ({status}): {preview}"
            )));
        }
        crate::providers::quota_alerts::clear_service_alert_global(&url, &self.gemini_cfg.model);
        let value: Value = serde_json::from_str(&raw).map_err(|e| {
            VivianError::Serialization(format!("解析 Gemini Transcribe 响应失败: {e}"))
        })?;
        Ok(Self::parse_transcript_response(&value))
    }
}

#[async_trait]
impl AsrEngine for GeminiTranscribeBackend {
    async fn initialize(&mut self) -> VivianResult<bool> {
        if self.gemini_cfg.api_key.trim().is_empty() {
            tracing::warn!("Gemini Transcribe API Key 未配置，后端标记为不可用");
            self.available = false;
            return Ok(false);
        }
        tracing::info!(
            "Gemini Transcribe 后端初始化完成: model={}, mode={}",
            self.gemini_cfg.model,
            self.gemini_cfg.mode
        );
        Ok(true)
    }

    async fn start_recording(&mut self) -> VivianResult<()> {
        if !self.available {
            return Err(VivianError::NotImplemented(
                "Gemini Transcribe 后端不可用".to_string(),
            ));
        }
        if self.is_running {
            return Ok(());
        }
        self.start_capture()?;
        self.is_running = true;
        if let Some(tx) = &self.event_tx {
            let _ = tx.send(AsrEvent::Started);
        }
        tracing::info!("Gemini Transcribe 录音已启动");
        Ok(())
    }

    async fn stop_recording(&mut self) -> VivianResult<()> {
        if let Some(flag) = &self.stop_flag {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(handle) = self.capture_thread.take() {
            let _ = handle.join();
        }
        self.stop_flag = None;
        self.is_running = false;

        let samples: Vec<i16> = {
            let mut buf = self.buffer.write();
            buf.drain(..).collect()
        };
        if samples.is_empty() {
            if let Some(tx) = &self.event_tx {
                let _ = tx.send(AsrEvent::Stopped);
            }
            return Ok(());
        }
        let wav = Self::build_wav(&samples);

        let recognition = self.recognize(wav).await;
        let failure = recognition.as_ref().err().map(|e| e.to_string());
        match recognition {
            Ok(text) => {
                if !text.is_empty() {
                    if let Some(tx) = &self.event_tx {
                        let _ = tx.send(AsrEvent::final_result(text, 0.9));
                    }
                }
            }
            Err(e) => {
                tracing::error!("Gemini Transcribe 识别失败: {e}");
                if let Some(tx) = &self.event_tx {
                    let _ = tx.send(AsrEvent::error(format!("{e}")));
                }
            }
        }
        if let Some(tx) = &self.event_tx {
            let _ = tx.send(AsrEvent::Stopped);
        }
        tracing::info!("Gemini Transcribe 录音已停止");
        failure.map_or(Ok(()), |error| Err(VivianError::Speech(error)))
    }

    async fn transcribe(&self, audio: &[f32]) -> VivianResult<String> {
        let samples: Vec<i16> = audio
            .iter()
            .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();
        let wav = Self::build_wav(&samples);
        self.recognize(wav).await
    }

    fn is_available(&self) -> bool {
        self.available
    }

    fn supports_silence_detection(&self) -> bool {
        true
    }

    fn supports_partial_results(&self) -> bool {
        false
    }

    fn dispose(&mut self) {
        if let Some(flag) = &self.stop_flag {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(handle) = self.capture_thread.take() {
            let _ = handle.join();
        }
        self.stop_flag = None;
        self.is_running = false;
        self.available = false;
    }

    fn backend_type(&self) -> AsrBackendType {
        AsrBackendType::GeminiTranscribe
    }

    fn set_event_sender(&mut self, sender: broadcast::Sender<AsrEvent>) {
        self.event_tx = Some(sender);
    }
}

impl std::fmt::Debug for GeminiTranscribeBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeminiTranscribeBackend")
            .field("base_url", &self.gemini_cfg.base_url)
            .field("model", &self.gemini_cfg.model)
            .field("mode", &self.gemini_cfg.mode)
            .field("available", &self.available)
            .field("is_running", &self.is_running)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gemini_transcribe_defaults() {
        let cfg = GeminiTranscribeConfig::default();
        assert_eq!(cfg.base_url, "https://generativelanguage.googleapis.com");
        assert_eq!(cfg.model, "gemini-3.5-transcribe");
        assert_eq!(cfg.mode, "smart");
        let backend = GeminiTranscribeBackend::from_config(AsrConfig::default(), cfg);
        assert_eq!(backend.backend_type(), AsrBackendType::GeminiTranscribe);
        assert!(backend.supports_silence_detection());
        assert!(!backend.supports_partial_results());
    }

    #[test]
    fn test_build_request_body_smart_and_verbatim() {
        let mut cfg = GeminiTranscribeConfig::default();
        cfg.mode = "verbatim".to_string();
        let backend = GeminiTranscribeBackend::from_config(AsrConfig::default(), cfg);
        let body = backend.build_request_body(b"RIFFtest");
        assert_eq!(body["model"], "gemini-3.5-transcribe");
        assert_eq!(body["input"][0]["type"], "audio");
        assert_eq!(body["input"][0]["mime_type"], "audio/wav");
        assert_eq!(
            body["generation_config"]["transcription_config"]["mode"],
            "verbatim"
        );
    }

    #[test]
    fn test_parse_transcript_response() {
        let value = json!({
            "steps": [{
                "type": "model_output",
                "content": [
                    { "type": "text", "text": "Hello Vivian!" }
                ]
            }]
        });
        assert_eq!(
            GeminiTranscribeBackend::parse_transcript_response(&value),
            "Hello Vivian!"
        );
    }

    #[tokio::test]
    async fn test_gemini_transcribe_initialize_no_key() {
        let mut backend = GeminiTranscribeBackend::from_config(
            AsrConfig::default(),
            GeminiTranscribeConfig::default(),
        );
        assert!(!backend.initialize().await.unwrap());
    }
}
