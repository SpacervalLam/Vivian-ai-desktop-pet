use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use futures::{SinkExt, StreamExt};
use reqwest::{header::HeaderMap, Upgraded};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_tungstenite::{tungstenite::Message, WebSocketStream};

use super::realtime_socket;
use crate::{
    config::manager::DEFAULT_GEMINI_LIVE_MODEL,
    error::{VivianError, VivianResult},
    network::proxy::ProxyConfig,
};

pub const ENDPOINT: &str = "https://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

pub(super) fn normalized_model(model: &str) -> String {
    let model = model.trim().trim_start_matches("models/");
    if model.is_empty() {
        DEFAULT_GEMINI_LIVE_MODEL.to_string()
    } else {
        model.to_string()
    }
}

pub(super) async fn connect(
    api_key: &str,
    model: &str,
    proxy: &ProxyConfig,
) -> VivianResult<WebSocketStream<Upgraded>> {
    open_socket(ENDPOINT, api_key, model, proxy).await
}

async fn open_socket(
    endpoint: &str,
    api_key: &str,
    model: &str,
    proxy: &ProxyConfig,
) -> VivianResult<WebSocketStream<Upgraded>> {
    realtime_socket::connect(
        endpoint,
        model,
        proxy,
        "Gemini Live",
        HeaderMap::new(),
        &[("key", api_key)],
    )
    .await
}

pub(super) fn setup_payload(
    model: &str,
    voice: &str,
    system_role: &str,
    speaking_style: &str,
) -> Value {
    let model = model.trim().trim_start_matches("models/");
    let model = if model.is_empty() {
        DEFAULT_GEMINI_LIVE_MODEL
    } else {
        model
    };
    let mut config = json!({"responseModalities": ["AUDIO"]});
    if !voice.trim().is_empty() {
        config["speechConfig"] = json!({
            "voiceConfig": {"prebuiltVoiceConfig": {"voiceName": voice.trim()}}
        });
    }
    json!({
        "setup": {
            "model": format!("models/{model}"),
            "generationConfig": config,
            "systemInstruction": {"parts": [{"text": system_role}, {"text": speaking_style}]},
            "inputAudioTranscription": {},
            "outputAudioTranscription": {}
        }
    })
}

pub(super) async fn setup(
    socket: &mut WebSocketStream<Upgraded>,
    model: &str,
    payload: Value,
) -> VivianResult<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        socket
            .send(Message::Text(payload.to_string()))
            .await
            .map_err(|_| VivianError::Network("无法发送 Gemini Live 会话配置".into()))?;
        while let Some(message) = socket.next().await {
            match message {
                Ok(Message::Close(frame)) => {
                    let code = frame.as_ref().map(|frame| frame.code.into());
                    let reason = frame
                        .as_ref()
                        .map(|frame| frame.reason.to_string())
                        .unwrap_or_default();
                    record_close_alert(model, code, &reason, true);
                    return Err(closed(code));
                }
                Ok(message)
                    if decode(&message).is_some_and(|message| message.setup_complete.is_some()) =>
                {
                    crate::providers::quota_alerts::clear_service_alert_global(ENDPOINT, model);
                    return Ok(());
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        Err(closed(None))
    })
    .await
    .map_err(|_| VivianError::Network("等待 Gemini Live 会话就绪超时".into()))?
}

pub(super) fn record_close_alert(model: &str, code: Option<u16>, reason: &str, during_setup: bool) {
    if !reason.trim().is_empty() {
        if crate::providers::quota_alerts::record_service_error_text_global(
            ENDPOINT,
            model,
            "realtime_voice",
            reason,
        )
        .is_some()
        {
            return;
        }
    }
    let fallback_permission = code == Some(1008) || (during_setup && code == Some(1007));
    if fallback_permission {
        crate::providers::quota_alerts::record_quota_failure_global(
            ENDPOINT,
            model,
            "realtime_voice",
            &crate::resilience::LlmErrorKind::PermissionDenied,
        );
    }
}

pub(super) fn closed(code: Option<u16>) -> VivianError {
    let message = match code {
        Some(1007 | 1008) => {
            "Gemini Live 拒绝会话，请检查 API Key、项目权限、地区和模型设置".into()
        }
        Some(code) => format!("Gemini Live 连接已关闭（编号 {code}）"),
        None => "Gemini Live 连接已断开".into(),
    };
    VivianError::Network(message)
}

pub(super) fn audio_payload(pcm: &[u8]) -> String {
    json!({"realtimeInput": {"audio": {
        "data": STANDARD.encode(pcm),
        "mimeType": "audio/pcm;rate=16000"
    }}})
    .to_string()
}

pub(super) fn text_payload(text: &str) -> String {
    json!({"realtimeInput": {"text": text}}).to_string()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ServerMessage {
    pub setup_complete: Option<Value>,
    pub server_content: Option<ServerContent>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ServerContent {
    pub interrupted: bool,
    pub turn_complete: bool,
    pub generation_complete: bool,
    pub input_transcription: Option<Transcript>,
    pub interim_input_transcription: Option<Transcript>,
    pub output_transcription: Option<Transcript>,
    pub model_turn: Option<ModelTurn>,
}

#[derive(Deserialize)]
pub(super) struct Transcript {
    #[serde(default)]
    pub text: String,
    pub finished: Option<bool>,
}

#[derive(Deserialize)]
pub(super) struct ModelTurn {
    #[serde(default)]
    parts: Vec<Part>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Part {
    inline_data: Option<Blob>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Blob {
    mime_type: String,
    data: String,
}

impl ModelTurn {
    pub fn audio(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.parts.iter().filter_map(|part| {
            let blob = part.inline_data.as_ref()?;
            let mut mime = blob.mime_type.split(';');
            if mime.next()?.trim() != "audio/pcm"
                || mime.any(|part| {
                    part.trim()
                        .strip_prefix("rate=")
                        .is_some_and(|rate| rate != "24000")
                })
            {
                return None;
            }
            STANDARD
                .decode(&blob.data)
                .ok()
                .filter(|audio| audio.len() >= 2 && audio.len() % 2 == 0)
        })
    }
}

pub(super) fn decode(message: &Message) -> Option<ServerMessage> {
    match message {
        Message::Text(text) => serde_json::from_str(text).ok(),
        Message::Binary(bytes) => serde_json::from_slice(bytes).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn gemini_live_waits_for_setup_and_exchanges_audio() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/live", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (io, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(
                io,
                |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
                    assert_eq!(
                        request.uri().path_and_query().unwrap().as_str(),
                        "/live?key=test%2Bkey"
                    );
                    Ok(response)
                },
            )
            .await
            .unwrap();
            let setup: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(setup["setup"]["model"], "models/gemini-4-live");
            assert_eq!(
                setup["setup"]["generationConfig"]["responseModalities"],
                json!(["AUDIO"])
            );
            assert_eq!(
                setup["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]
                    ["prebuiltVoiceConfig"]["voiceName"],
                "Kore"
            );
            assert_eq!(setup["setup"]["inputAudioTranscription"], json!({}));
            assert_eq!(setup["setup"]["outputAudioTranscription"], json!({}));
            ws.send(Message::Binary(br#"{"setupComplete":{}}"#.to_vec()))
                .await
                .unwrap();

            let input: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                input["realtimeInput"]["audio"],
                json!({"mimeType":"audio/pcm;rate=16000", "data":"AQD//w=="})
            );
            ws.send(Message::Text(json!({"serverContent":{
                "modelTurn":{"parts":[{"inlineData":{"mimeType":"audio/pcm;rate=24000","data":"AQD//w=="}}]},
                "outputTranscription":{"text":"Hello"}
            }}).to_string())).await.unwrap();
            ws.send(Message::Text(
                json!({"serverContent":{"interrupted":true}}).to_string(),
            ))
            .await
            .unwrap();
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut ws = open_socket(&endpoint, "test+key", DEFAULT_GEMINI_LIVE_MODEL, &ProxyConfig::default())
                .await
                .unwrap();
            setup(
                &mut ws,
                DEFAULT_GEMINI_LIVE_MODEL,
                setup_payload("", "Kore", "Persona", "Style"),
            )
            .await
            .unwrap();
            ws.send(Message::Text(audio_payload(&[1, 0, 255, 255])))
            .await
            .unwrap();
            let content = decode(&ws.next().await.unwrap().unwrap())
                .unwrap()
                .server_content
                .unwrap();
            assert_eq!(content.output_transcription.unwrap().text, "Hello");
            assert_eq!(
                content.model_turn.unwrap().audio().collect::<Vec<_>>(),
                vec![vec![1, 0, 255, 255]]
            );
            let content = decode(&ws.next().await.unwrap().unwrap())
                .unwrap()
                .server_content
                .unwrap();
            assert!(content.interrupted);
            server.await.unwrap();
        })
        .await
        .unwrap();
    }
}
