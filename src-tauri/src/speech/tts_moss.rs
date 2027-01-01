//! MOSS single-speaker HTTP synthesis. The speech runtime reads a streaming
//! WAV container, while MOSS sends raw little-endian PCM.
use super::{
    tts::{TtsConfig, VoiceInfo},
    tts_backend::{AudioFormat, TtsBackend, TtsSynthesisResult},
};
use crate::{
    error::{VivianError, VivianResult},
    network::http_client::get_global_client,
};
use reqwest::{Response, Url};
use serde_json::{json, Value};
use vivian_speech_runtime::streaming::AudioWriter;

pub struct MossBackend;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    async fn fixture() -> (TcpListener, TtsConfig) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = TtsConfig {
            moss_key: Some("test-only".into()),
            moss_voice: Some("voice-a".into()),
            moss_endpoint: Some(format!(
                "http://{}/v1/audio/speech",
                listener.local_addr().unwrap()
            )),
            ..Default::default()
        };
        (listener, config)
    }

    async fn request(listener: &TcpListener, path: &str) -> TcpStream {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        loop {
            assert!(socket.read_buf(&mut bytes).await.unwrap() > 0);
            let raw = String::from_utf8_lossy(&bytes);
            if !raw.contains("\r\n\r\n") {
                continue;
            }
            if raw.starts_with("POST") && !raw.ends_with('}') {
                continue;
            }
            assert!(raw.starts_with(path), "{raw}");
            assert!(raw
                .to_lowercase()
                .contains("authorization: bearer test-only"));
            if raw.starts_with("POST") {
                let body: Value =
                    serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
                assert_eq!(body["voice_id"], "voice-a");
                assert_eq!(body["stream"], true);
                assert_eq!(body["response_format"], "pcm");
            }
            break;
        }
        socket
    }

    #[tokio::test]
    async fn voice_scopes_use_their_own_cursors() {
        let (listener, config) = fixture().await;
        let worker = tokio::spawn(async move {
            for scope in ["public", "private"] {
                for (suffix, more) in [("", true), ("&after=a%2Bb", false)] {
                    let mut socket = request(
                        &listener,
                        &format!("GET /v1/audio/voices/{scope}?limit=150{suffix} "),
                    )
                    .await;
                    let body = json!({"data":[{"id":format!("{scope}-{more}"), "name":"foo"}],"next_cursor":"a+b","has_more":more}).to_string();
                    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                }
            }
        });
        for private in [false, true] {
            let items = voices(&config, private).await.unwrap();
            assert_eq!(items.len(), 2);
            assert_eq!(
                items[1].id,
                if private {
                    "private-false"
                } else {
                    "public-false"
                }
            );
        }
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn first_samples_arrive_before_last_packet_and_odd_boundaries_are_preserved() {
        let (listener, config) = fixture().await;
        let (writer, mut reader) = vivian_speech_runtime::streaming::pipe(Default::default());
        let (first, received) = tokio::sync::oneshot::channel();
        let playback = tokio::task::spawn_blocking(move || {
            let mut bytes = [0; 46];
            reader.read_exact(&mut bytes).unwrap();
            assert_eq!(&bytes[0..4], b"RIFF");
            assert_eq!(&bytes[24..28], &32000u32.to_le_bytes());
            assert_eq!(&bytes[44..], &[1, 2]);
            first.send(()).unwrap();
            let mut tail = Vec::new();
            reader.read_to_end(&mut tail).unwrap();
            assert_eq!(tail, [3, 4, 5, 6]);
        });
        let worker = tokio::spawn(async move {
            let mut socket = request(&listener, "POST /v1/audio/speech ").await;
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nX-Audio-Sample-Rate: 32000\r\nContent-Length: 6\r\n\r\n\x01\x02\x03").await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(3), received)
                .await
                .unwrap()
                .unwrap();
            socket.write_all(&[4, 5, 6]).await.unwrap();
        });
        MossBackend
            .stream_audio("hello", &config, writer)
            .await
            .unwrap();
        worker.await.unwrap();
        playback.await.unwrap();
    }
}

fn error(reason: &str) -> VivianError {
    VivianError::Speech(format!("MOSS TTS · {reason}"))
}

fn settings(config: &TtsConfig) -> VivianResult<(String, &str)> {
    let key = config.moss_key.as_deref().unwrap_or_default().trim();
    if key.is_empty() || !key.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(error("请填写有效的 API Key，无需 Bearer 前缀"));
    }
    let address = config
        .moss_endpoint
        .as_deref()
        .unwrap_or("https://api.moss.cn/v1")
        .trim();
    let url = Url::parse(address).map_err(|_| error("API 地址无效"))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || (local && url.scheme() == "http"))
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(error("请使用无凭证和查询参数的 HTTPS 地址"));
    }
    let mut base = url.as_str().trim_end_matches('/').to_string();
    if url.path() == "/" {
        base.push_str("/v1");
    }
    if let Some(prefix) = base.strip_suffix("/audio/speech") {
        base = prefix.to_owned();
    }
    Ok((base, key))
}

async fn send(req: reqwest::RequestBuilder) -> VivianResult<Response> {
    let response = req
        .send()
        .await
        .map_err(|_| error("连接失败，请检查地址、代理或网络"))?;
    if !response.status().is_success() {
        let hint = match response.status().as_u16() {
            401 | 403 => "请检查 API Key 和访问权限",
            400 | 422 => "请检查模型、音色 ID 和文本",
            429 => "请求频率或额度受限",
            _ => "请检查服务地址和账户状态",
        };
        return Err(error(&format!(
            "HTTP {}，{hint}",
            response.status().as_u16()
        )));
    }
    Ok(response)
}

pub async fn voices(config: &TtsConfig, private: bool) -> VivianResult<Vec<VoiceInfo>> {
    let (base, key) = settings(config)?;
    let scope = if private { "private" } else { "public" };
    let client = get_global_client();
    let mut cursor = String::new();
    let mut result = Vec::new();
    let mut seen = std::collections::HashSet::new();
    loop {
        let mut req = client
            .get(format!("{base}/audio/voices/{scope}"))
            .bearer_auth(key)
            .query(&[("limit", "150")]);
        if !cursor.is_empty() {
            req = req.query(&[("after", &cursor)]);
        }
        let page: Value = send(req)
            .await?
            .json()
            .await
            .map_err(|_| error("无法解析音色列表"))?;
        for row in page["data"]
            .as_array()
            .ok_or_else(|| error("缺少音色列表"))?
        {
            let field = |name: &str| row[name].as_str().filter(|s| !s.is_empty());
            let Some(id) = field("id").or_else(|| field("voice_id")) else {
                continue;
            };
            result.push(VoiceInfo {
                id: id.into(),
                name: field("name")
                    .or_else(|| field("voice_name"))
                    .unwrap_or(id)
                    .into(),
                language: field("language").unwrap_or_default().into(),
            });
        }
        if page["has_more"] != true {
            return Ok(result);
        }
        cursor = page["next_cursor"].as_str().unwrap_or_default().to_owned();
        if cursor.is_empty() || !seen.insert(cursor.clone()) || seen.len() > 100 {
            return Err(error("音色分页异常"));
        }
    }
}

fn header(rate: u32) -> Vec<u8> {
    let mut bytes = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    bytes.extend(rate.to_le_bytes());
    bytes.extend((rate * 2).to_le_bytes());
    bytes.extend(b"\x02\0\x10\0data\0\0\0\0");
    bytes
}

pub fn finalize(audio: &mut [u8]) {
    if audio.len() < 44 {
        return;
    }
    let n = audio.len() as u32;
    audio[4..8].copy_from_slice(&(n - 8).to_le_bytes());
    audio[40..44].copy_from_slice(&(n - 44).to_le_bytes());
}

fn rate(response: &Response) -> VivianResult<u32> {
    let h = response.headers();
    let mime = h
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !mime.starts_with("audio/pcm")
        && !mime.starts_with("audio/raw")
        && !mime.starts_with("application/octet-stream")
    {
        return Err(error("返回的内容不是 PCM 音频"));
    }
    let value = [
        "x-audio-sample-rate",
        "x-sample-rate",
        "x-pcm-sample-rate",
        "x-audio-sample-rate-hz",
    ]
    .iter()
    .find_map(|k| h.get(*k)?.to_str().ok())
    .or_else(|| {
        mime.split(';').find_map(|p| {
            let (k, v) = p.trim().split_once('=')?;
            matches!(k, "rate" | "sample_rate" | "samplerate").then_some(v)
        })
    });
    value
        .unwrap_or("24000")
        .parse()
        .ok()
        .filter(|n| (8000..=96000).contains(n))
        .ok_or_else(|| error("PCM 采样率无效"))
}

async fn synth(
    text: &str,
    config: &TtsConfig,
    stream: Option<AudioWriter>,
) -> VivianResult<Vec<u8>> {
    let (base, key) = settings(config)?;
    let voice = config.moss_voice.as_deref().unwrap_or_default().trim();
    let model = config
        .moss_model
        .as_deref()
        .unwrap_or("moss-tts-1.5-flash")
        .trim();
    if voice.is_empty() || model.is_empty() || text.trim().is_empty() {
        return Err(error("请填写模型、音色 ID 和文本"));
    }
    let req = get_global_client().post(format!("{base}/audio/speech")).bearer_auth(key).json(&json!({
        "model":model, "voice_id":voice, "input":text, "stream":true, "stream_format":"audio", "response_format":"pcm"
    }));
    let mut response = send(req).await?;
    let mut audio = header(rate(&response)?);
    let mut size = 0usize;
    while let Some(bytes) = response.chunk().await.map_err(|_| error("音频流中断"))? {
        if bytes.is_empty() {
            continue;
        }
        size += bytes.len();
        if size > 64 * 1024 * 1024 {
            return Err(error("单次合成过长，请分段朗读"));
        }
        audio.extend_from_slice(&bytes);
        if let Some(writer) = &stream {
            let even = audio.len() & !1;
            if even > 0 {
                writer
                    .write(&audio[..even])
                    .await
                    .map_err(VivianError::Speech)?;
                audio.drain(..even);
            }
        }
    }
    if size == 0 || size % 2 != 0 {
        return Err(error("PCM 音频为空或不完整"));
    }
    if stream.is_none() {
        finalize(&mut audio);
    }
    Ok(audio)
}

#[async_trait::async_trait]
impl TtsBackend for MossBackend {
    fn name(&self) -> &'static str {
        "moss"
    }
    fn supports_streaming(&self) -> bool {
        true
    }
    async fn synthesize(&self, text: &str, config: &TtsConfig) -> VivianResult<TtsSynthesisResult> {
        Ok(TtsSynthesisResult::new(
            synth(text, config, None).await?,
            AudioFormat::Wav,
        ))
    }
    async fn stream_audio(
        &self,
        text: &str,
        config: &TtsConfig,
        writer: AudioWriter,
    ) -> VivianResult<()> {
        synth(text, config, Some(writer)).await.map(|_| ())
    }
    async fn list_voices(&self, config: &TtsConfig) -> VivianResult<Vec<VoiceInfo>> {
        voices(config, false).await
    }
}
