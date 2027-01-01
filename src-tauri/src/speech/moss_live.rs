//! MOSS Live speech-only mode. No tagged video frames, server sandbox or tool delegation.
use std::{collections::VecDeque, time::Duration};

use futures::{SinkExt, Stream, StreamExt};
use parking_lot::RwLock;
use reqwest::{
    header::{HeaderMap, HeaderValue, AUTHORIZATION},
    Upgraded,
};
use serde_json::{json, Value};
use tokio::time::timeout;
use tokio_tungstenite::{
    tungstenite::{Error as WsError, Message},
    WebSocketStream,
};

use super::{realtime_socket, realtime_voice::RealtimeEvent};
use crate::{
    config::moss_live::MossLiveConfig,
    error::{VivianError, VivianResult},
    network::proxy::ProxyConfig,
};

type Socket = WebSocketStream<Upgraded>;
type Queue = RwLock<VecDeque<f32>>;

fn error(reason: &str) -> VivianError {
    VivianError::Speech(format!("MOSS Live · {reason}"))
}

fn frame(value: Value) -> Message {
    Message::Text(value.to_string())
}

pub fn mic(enabled: bool) -> Message {
    frame(json!({"action":"mic_state","enabled":enabled}))
}

pub fn close_frame() -> Message {
    frame(json!({"action":"session.close"}))
}

pub fn text_query(text: &str) -> VivianResult<Message> {
    if text.trim().is_empty() || text.chars().count() > 4000 {
        return Err(error("文本请求需为 1 到 4000 个字符"));
    }
    Ok(frame(
        json!({"action":"response.create","response":{"instructions":text}}),
    ))
}

fn decode(raw: &str) -> VivianResult<Value> {
    let value: Value = serde_json::from_str(raw).map_err(|_| error("服务端返回了无效的 JSON"))?;
    if value["action"] == "error"
        || value["data"]
            .get("error")
            .is_some_and(|e| !e.is_null() && e != "" && e != false)
    {
        // A gateway error may echo credentials or user content. Expose only known categories.
        return Err(error(match value["action"].as_str() {
            Some("media.configured") => "音频格式协商失败",
            Some("session.updated") => "人设或会话设置被拒绝",
            _ => "服务端拒绝请求，请核对权限、模型和音色 ID",
        }));
    }
    Ok(value)
}

async fn exchange(socket: &mut Socket, request: Value, expected: &str) -> VivianResult<Value> {
    socket
        .send(frame(request))
        .await
        .map_err(|_| error("发送配置失败"))?;
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => {
                let reply = decode(&text)?;
                if reply["action"] == expected {
                    return Ok(reply);
                }
                if reply["action"] == "session.closed" {
                    return Err(error("设置期间会话已关闭"));
                }
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            _ => return Err(error("配置确认前连接已断开，请检查 API 地址和权限")),
        }
    }
}

async fn configure(
    socket: &mut Socket,
    voice: &str,
    persona: Option<(&str, &str, &str)>,
) -> VivianResult<()> {
    let attached = exchange(
        socket,
        json!({"action":"attach_session","session_id": null}),
        "session_attached",
    )
    .await?;
    if attached["data"]["session_id"]
        .as_str()
        .unwrap_or_default()
        .is_empty()
    {
        return Err(error("未收到有效的会话 ID"));
    }
    if !voice.is_empty() {
        let changed = exchange(
            socket,
            json!({"action":"change_voice","voice_name":voice}),
            "voice_changed",
        )
        .await
        .map_err(|_| error("音色切换失败，请检查音色 ID 和访问权限"))?;
        if changed["data"]["name"] != voice {
            return Err(error("服务端确认的音色与请求不一致"));
        }
    }
    let mut session = json!({"reply_language":"auto"});
    if let Some((name, role, style)) = persona {
        session["persona"] =
            json!({"name":name,"prompt":role.chars().take(8000).collect::<String>()});
        session["instructions"] = json!(style.chars().take(16000).collect::<String>());
    }
    exchange(
        socket,
        json!({"action":"session.update","session":session}),
        "session.updated",
    )
    .await?;
    let reply = exchange(
        socket,
        json!({
            "action":"media.configure", "playback":"client", "input_audio":{"format":"pcm16"},
            "output_audio":{"format":"pcm16","sample_rate":24000}
        }),
        "media.configured",
    )
    .await?;
    let data = &reply["data"];
    if data["output_audio"]["sample_rate"] != 24000
        || data["output_audio"]["format"] != "pcm16"
        || data["playback"] != "client"
        || data["input_audio"]["format"] != "pcm16"
    {
        return Err(error(
            "服务端未确认 PCM16 输入、24 kHz 输出和客户端播放回执",
        ));
    }
    if persona.is_some() {
        socket
            .send(mic(true))
            .await
            .map_err(|_| error("麦克风输入协商失败"))?;
    }
    Ok(())
}

pub async fn connect(
    config: &MossLiveConfig,
    proxy: &ProxyConfig,
    persona: Option<(&str, &str, &str)>,
) -> VivianResult<Socket> {
    config.validate().map_err(error)?;
    let endpoint = config.http_endpoint().map_err(error)?;
    let mut headers = HeaderMap::new();
    let mut bearer = HeaderValue::from_str(&format!("Bearer {}", config.api_key.trim()))
        .map_err(|_| error("API Key 格式无效"))?;
    bearer.set_sensitive(true);
    headers.insert(AUTHORIZATION, bearer);
    let model = config.model.trim();
    let mut socket = timeout(
        Duration::from_secs(10),
        realtime_socket::connect(
            &endpoint,
            model,
            proxy,
            "MOSS Live",
            headers,
            &[("model", model)],
        ),
    )
    .await
    .map_err(|_| error("连接超时，请检查地址和网络"))??;
    let result = timeout(
        Duration::from_secs(15),
        configure(&mut socket, config.voice.trim(), persona),
    )
    .await
    .unwrap_or_else(|_| Err(error("会话配置超时")));
    if let Err(err) = result {
        let _ = timeout(Duration::from_secs(1), socket.send(close_frame())).await;
        return Err(err);
    }
    Ok(socket)
}

pub async fn wait_closed(
    reader: &mut (impl Stream<Item = Result<Message, WsError>> + Unpin),
) -> VivianResult<()> {
    timeout(Duration::from_secs(5), async {
        while let Some(Ok(message)) = reader.next().await {
            match message {
                Message::Text(text) if decode(&text)?["action"] == "session.closed" => {
                    return Ok(())
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        Err(error("未收到会话结束回执"))
    })
    .await
    .map_err(|_| error("等待会话结束回执超时"))?
}

pub async fn test_connection(config: &MossLiveConfig, proxy: &ProxyConfig) -> VivianResult<()> {
    // Exercise the same authentication, voice and codec negotiation as a call.
    // A probe never sends a persona, user audio, or mic_state enabled.
    let mut socket = connect(config, proxy, None).await?;
    timeout(Duration::from_secs(2), socket.send(close_frame()))
        .await
        .map_err(|_| error("关闭测试会话超时"))?
        .map_err(|_| error("关闭测试会话失败"))?;
    wait_closed(&mut socket).await
}

#[derive(Default)]
pub struct Turn {
    run: String,
    turn: String,
    next_chunk: Option<String>,
    chunks: VecDeque<(String, usize, usize)>,
    queued: usize,
    done: bool,
    speaking: bool,
    pub receipts: Vec<Message>,
}

impl Turn {
    fn receipt(&self, action: &str) -> Value {
        json!({"action":action,"run_id":self.run,"turn_id":self.turn})
    }

    fn reset(&mut self, emit: &mut impl FnMut(RealtimeEvent)) {
        if self.speaking {
            emit(RealtimeEvent::AiAudioFinished);
        }
        let receipts = std::mem::take(&mut self.receipts);
        *self = Self {
            receipts,
            ..Default::default()
        };
    }

    // All playback offsets are mono PCM samples at the negotiated 24 kHz.
    fn progress(&mut self, remaining: usize) -> usize {
        let played = self.queued.saturating_sub(remaining);
        while self
            .chunks
            .front()
            .is_some_and(|(_, _, end)| *end <= played)
        {
            let (id, _, _) = self.chunks.pop_front().unwrap();
            let mut ack = self.receipt("playback.chunk.completed");
            ack["chunk_id"] = json!(id);
            self.receipts.push(frame(ack));
        }
        self.chunks
            .front()
            .map_or(0, |(_, start, _)| played.saturating_sub(*start))
    }

    fn stop(&mut self, queue: &Queue, speaker: bool, emit: &mut impl FnMut(RealtimeEvent)) {
        let mut buf = queue.write();
        let partial = if speaker { self.progress(buf.len()) } else { 0 };
        buf.clear();
        drop(buf);
        let mut ack = self.receipt("playback.stopped");
        ack["played_audio_ms"] = json!(partial as f64 / 24.0);
        self.receipts.push(frame(ack));
        self.reset(emit);
    }

    pub fn tick(&mut self, queue: &Queue, speaker: bool, emit: &mut impl FnMut(RealtimeEvent)) {
        if self.run.is_empty() {
            return;
        }
        if !speaker {
            self.stop(queue, false, emit);
            return;
        }
        self.progress(queue.read().len());
        if self.done && self.chunks.is_empty() {
            self.receipts
                .push(frame(self.receipt("playback.completed")));
            self.reset(emit);
        }
    }

    pub fn receive(
        &mut self,
        message: Message,
        queue: &Queue,
        speaker: bool,
        emit: &mut impl FnMut(RealtimeEvent),
    ) -> VivianResult<bool> {
        let raw = match message {
            Message::Binary(pcm) => {
                // A late packet after response.audio.stop has no valid context.
                let Some(id) = self.next_chunk.take() else {
                    return Ok(true);
                };
                if pcm.len() % 2 != 0 {
                    return Err(error("PCM 音频长度异常"));
                }
                let mut buf = queue.write();
                let end = self.queued + pcm.len() / 2;
                if buf.len() + pcm.len() / 2 > 24000 * 10 {
                    return Err(error("音频播放积压过多"));
                }
                buf.extend(
                    pcm.chunks_exact(2)
                        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0),
                );
                drop(buf);
                self.chunks.push_back((id, self.queued, end));
                self.queued = end;
                if !self.speaking && !pcm.is_empty() {
                    self.speaking = true;
                    emit(RealtimeEvent::AiAudioStarted);
                }
                return Ok(true);
            }
            Message::Text(raw) => raw,
            Message::Close(_) => return Err(error("服务端关闭了连接")),
            _ => return Ok(true),
        };
        let event = decode(&raw)?;
        let data = &event["data"];
        let text = || data["text"].as_str().unwrap_or_default().to_owned();
        let run = data["run_id"].as_str().unwrap_or_default();
        let turn = data["turn_id"].as_str().unwrap_or_default();
        let current = !run.is_empty() && self.run == run && self.turn == turn;
        match event["action"].as_str().unwrap_or_default() {
            "input.transcript.updated" => emit(RealtimeEvent::AsrPartial { text: text() }),
            "input.transcript.done" | "input.transcript.revised" => {
                emit(RealtimeEvent::AsrFinal { text: text() })
            }
            // MOSS sends snapshots, never append them as deltas.
            "output.transcript.updated" | "output.transcript.done" => {
                emit(RealtimeEvent::AiTextDone { text: text() })
            }
            "response.audio.started" => {
                if run.is_empty() || turn.is_empty() {
                    return Err(error("缺少音频回复标识"));
                }
                if !self.run.is_empty() {
                    self.stop(queue, speaker, emit);
                }
                self.run = run.to_owned();
                self.turn = turn.to_owned();
            }
            "response.audio.context" if current => {
                self.next_chunk = Some(
                    data["chunk_id"]
                        .as_str()
                        .ok_or_else(|| error("缺少音频片段标识"))?
                        .to_owned(),
                );
            }
            "response.audio.done" if current => self.done = true,
            "response.audio.stop" if current => self.stop(queue, speaker, emit),
            "response.interrupted" if current || self.run.is_empty() => {
                if current {
                    queue.write().clear();
                    self.reset(emit);
                }
                emit(RealtimeEvent::AiTextDone { text: text() });
            }
            "session.closed" => return Ok(false),
            _ => {}
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::tungstenite::handshake::server::Request;

    #[test]
    fn defaults_and_gateway_validation() {
        let mut config: MossLiveConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(
            config.http_endpoint().unwrap(),
            "https://api.moss.cn/v1/realtime"
        );
        assert_eq!(config.model, "moss-live-1.1");
        assert!(config.validate().is_err());
        config.api_key = "private-test-secret".into();
        assert!(!format!("{config:?}").contains("private-test-secret"));
        for invalid in [
            "ws://remote.invalid",
            "wss://example.org/?key=x",
            "https://user@example.org",
            "file:///tmp/a",
        ] {
            config.endpoint = invalid.into();
            assert!(config.validate().is_err());
        }
        config.endpoint = "https://example.org/v1".into();
        assert_eq!(
            config.http_endpoint().unwrap(),
            "https://example.org/v1/realtime"
        );
        config.endpoint = "wss://example.org/gateway/live".into();
        assert_eq!(
            config.http_endpoint().unwrap(),
            "https://example.org/gateway/live"
        );
    }

    async fn next(socket: &mut WebSocketStream<TcpStream>) -> Value {
        let message = socket.next().await.unwrap().unwrap();
        serde_json::from_str(message.to_text().unwrap()).unwrap()
    }

    async fn server(listener: TcpListener, real: bool, invalid_voice: bool) {
        let (io, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_hdr_async(io, |request: &Request, response| {
            assert_eq!(
                request.uri().path_and_query().unwrap().as_str(),
                "/v1/realtime?model=custom%2Bmodel"
            );
            assert_eq!(request.headers()["authorization"], "Bearer test-key");
            Ok(response)
        })
        .await
        .unwrap();
        assert_eq!(
            next(&mut socket).await,
            json!({"action":"attach_session","session_id":null})
        );
        socket
            .send(frame(
                json!({"action":"session_attached","data":{"session_id":"test"}}),
            ))
            .await
            .unwrap();
        assert_eq!(
            next(&mut socket).await,
            json!({"action":"change_voice","voice_name":"voice-1"})
        );
        if invalid_voice {
            socket
                .send(frame(
                    json!({"action":"error","data":{"error":{"message":"test-key"}}}),
                ))
                .await
                .unwrap();
            assert_eq!(next(&mut socket).await["action"], "session.close");
            return;
        }
        socket
            .send(frame(
                json!({"action":"voice_changed","data":{"name":"voice-1"}}),
            ))
            .await
            .unwrap();
        let update = next(&mut socket).await;
        assert_eq!(update["action"], "session.update");
        assert_eq!(update["session"].get("persona").is_some(), real);
        if real {
            assert_eq!(update["session"]["persona"]["name"], "Vivian");
        }
        socket
            .send(frame(
                json!({"action":"session.updated","data":{"error":""}}),
            ))
            .await
            .unwrap();
        let media = next(&mut socket).await;
        assert_eq!(media["action"], "media.configure");
        assert_eq!(media["output_audio"]["sample_rate"], 24000);
        assert_eq!(media["playback"], "client");
        socket
            .send(frame(json!({"action":"media.configured","data":media})))
            .await
            .unwrap();
        if real {
            assert_eq!(
                next(&mut socket).await,
                json!({"action":"mic_state","enabled":true})
            );
            assert_eq!(
                socket.next().await.unwrap().unwrap(),
                Message::Binary(vec![0; 640])
            );
        }
        // A probe must go straight to close without enabling or sending microphone data.
        assert_eq!(next(&mut socket).await["action"], "session.close");
        socket
            .send(frame(
                json!({"action":"session.closed","data":{"usage":{}}}),
            ))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn probe_and_call_share_negotiation_and_reject_invalid_voice() {
        for (real, invalid_voice) in [(false, false), (true, false), (false, true)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let config = MossLiveConfig {
                endpoint: format!("ws://{}", listener.local_addr().unwrap()),
                api_key: "test-key".into(),
                model: "custom+model".into(),
                voice: "voice-1".into(),
            };
            let worker = tokio::spawn(server(listener, real, invalid_voice));
            if real {
                let mut socket = connect(
                    &config,
                    &ProxyConfig::default(),
                    Some(("Vivian", "persona", "style")),
                )
                .await
                .unwrap();
                socket.send(Message::Binary(vec![0; 640])).await.unwrap();
                socket.send(close_frame()).await.unwrap();
                wait_closed(&mut socket).await.unwrap();
            } else {
                let result = test_connection(&config, &ProxyConfig::default()).await;
                if invalid_voice {
                    assert!(!format!("{:?}", result.unwrap_err()).contains("test-key"));
                } else {
                    result.unwrap();
                }
            }
            worker.await.unwrap();
        }
    }

    #[tokio::test]
    async fn rejects_http_auth_failure_without_echoing_key() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = MossLiveConfig {
            endpoint: format!("ws://{}", listener.local_addr().unwrap()),
            api_key: "bad-secret".into(),
            ..Default::default()
        };
        tokio::spawn(async move {
            let (mut io, _) = listener.accept().await.unwrap();
            io.read(&mut [0; 2048]).await.unwrap();
            io.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 10\r\n\r\nbad-secret")
                .await
                .unwrap();
        });
        let result = test_connection(&config, &ProxyConfig::default()).await;
        let reason = format!("{:?}", result.unwrap_err());
        assert!(reason.contains("401") && !reason.contains("bad-secret"));
    }

    #[test]
    fn playback_reports_drain_and_partial_interruption_without_late_audio() {
        for interrupt in [true, false] {
            let mut turn = Turn::default();
            let queue = Queue::default();
            let mut emit = |_| {};
            let event = |action: &str| {
                frame(json!({"action":action,"data":{"run_id":"r","turn_id":"t","chunk_id":"c"}}))
            };
            turn.receive(event("response.audio.started"), &queue, true, &mut emit)
                .unwrap();
            turn.receive(event("response.audio.context"), &queue, true, &mut emit)
                .unwrap();
            turn.receive(Message::Binary(vec![1; 960]), &queue, true, &mut emit)
                .unwrap();
            turn.receive(event("response.audio.done"), &queue, true, &mut emit)
                .unwrap();
            turn.tick(&queue, true, &mut emit);
            assert!(turn.receipts.is_empty());
            if interrupt {
                queue.write().drain(..240);
                turn.receive(event("response.audio.stop"), &queue, true, &mut emit)
                    .unwrap();
                turn.receive(Message::Binary(vec![9; 960]), &queue, true, &mut emit)
                    .unwrap();
                assert!(queue.read().is_empty());
                let stopped = decode(turn.receipts[0].to_text().unwrap()).unwrap();
                assert_eq!(stopped["action"], "playback.stopped");
                assert_eq!(stopped["played_audio_ms"], 10.0);
            } else {
                queue.write().clear();
                turn.tick(&queue, true, &mut emit);
                assert_eq!(turn.receipts.len(), 2);
                assert_eq!(
                    decode(turn.receipts[0].to_text().unwrap()).unwrap()["action"],
                    "playback.chunk.completed"
                );
                assert_eq!(
                    decode(turn.receipts[1].to_text().unwrap()).unwrap()["action"],
                    "playback.completed"
                );
            }
        }
    }
}
