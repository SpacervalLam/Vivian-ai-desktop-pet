//! Versioned, carrier-independent session ABI. Only the request writer can sign.
//! The same transition interpreter runs in offline replay and live connections.
use super::transport::Socket;
use super::*;
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::{tungstenite::Message, MaybeTlsStream, WebSocketStream};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Plugin {
    abi: u16,
    pub(super) id: String,
    on_event: V,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sample {
    op: Op,
    expected: V,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Op {
    Open,
    Receive,
    Timer,
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Action {
    state: Option<V>,
    writes: Vec<String>,
    frames: Vec<V>,
    timer_ms: Option<u64>,
}
enum Effect {
    Control(Vec<u8>),
    Request,
    Next(V),
    Emit(StreamEvent),
}
#[derive(Default)]
struct Session {
    state: V,
    timer: Option<u64>,
    requested: bool,
    done: bool,
    writes: usize,
}
impl Session {
    fn advance(
        &mut self,
        p: &Program,
        env: &mut V,
        op: Op,
        frame: Option<V>,
        expected: Option<&V>,
    ) -> R<Vec<Effect>> {
        if self.done
            || (op == Op::Timer && self.timer.is_none())
            || (op == Op::Receive) != frame.is_some()
        {
            return Err("invalid session transition".into());
        }
        let action = if let Some(plugin) = &p.transport_plugin {
            let output = p.eval(
                &plugin.on_event,
                &json!({"event":{"op":op,"frame":frame,"state":self.state}}),
            )?;
            if expected.is_some_and(|v| v != &output) {
                return Err("transport plugin trace mismatch".into());
            }
            serde_json::from_value::<Action>(output)
                .map_err(|_| "invalid transport plugin action")?
        } else {
            Action {
                writes: if op == Op::Open {
                    vec!["request".into()]
                } else {
                    vec![]
                },
                frames: frame.into_iter().collect(),
                ..Default::default()
            }
        };
        if action.writes.len() > 16
            || action.frames.len() > 16
            || action.timer_ms.is_some_and(|v| !(10..=120000).contains(&v))
        {
            return Err("transport plugin action limit".into());
        }
        if let Some(state) = action.state {
            let data = serde_json::to_vec(&state).map_err(|_| "session state encoding")?;
            if data.len() > 262144 {
                return Err("session state limit".into());
            }
            self.state = serde_json::from_slice(&data).map_err(|_| "session state depth")?;
        }
        self.timer = action.timer_ms;
        let mut effects = Vec::new();
        for write in action.writes {
            if write == "request" {
                self.requested = true;
                effects.push(Effect::Request)
            } else {
                let bytes = STANDARD
                    .decode(write)
                    .map_err(|_| "invalid control bytes")?;
                if bytes.is_empty() || bytes.len() > 65527 {
                    return Err("control frame length".into());
                }
                effects.push(Effect::Control(bytes))
            }
        }
        for frame in action.frames {
            if self.done {
                return Err("frame after terminal event".into());
            }
            let (events, next) = p.step(env, frame)?;
            for event in events {
                if self.done {
                    return Err("event after terminal event".into());
                }
                self.done = matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
                effects.push(Effect::Emit(event));
            }
            if let Some(body) = next {
                if self.done {
                    return Err("request after terminal event".into());
                }
                effects.push(Effect::Next(body))
            }
        }
        self.writes += effects
            .iter()
            .filter(|e| !matches!(e, Effect::Emit(_)))
            .count();
        if self.writes > 64 {
            return Err("session write limit".into());
        }
        Ok(effects)
    }
}
impl Program {
    pub(super) fn validate_session(&self) -> R<()> {
        if let Some(plugin) = &self.transport_plugin {
            if plugin.abi != 1
                || !(self.raw() || self.transport == "websocket")
                || !(1..=80).contains(&plugin.id.len())
                || !plugin
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                return Err("unsupported transport plugin ABI, id or carrier".into());
            }
        }
        Ok(())
    }
    pub(super) fn replay_session(&self, env: &mut V, f: &Fixture) -> R<Vec<V>> {
        let trace = &f.transport_trace;
        if trace.len() > 128 || self.transport_plugin.is_some() == trace.is_empty() {
            return Err("transport plugin requires an exact trace".into());
        }
        let mut session = Session::default();
        let mut frames = f.frames.iter();
        let mut result = vec![];
        let steps = if trace.is_empty() {
            f.frames.len() + 1
        } else {
            trace.len()
        };
        for i in 0..steps {
            let (op, expected) = match trace.get(i) {
                Some(step) => (step.op, Some(&step.expected)),
                None => (if i == 0 { Op::Open } else { Op::Receive }, None),
            };
            if (op == Op::Open) != (i == 0) {
                return Err("session must start with open".into());
            }
            let frame = if op == Op::Receive {
                Some(frames.next().ok_or("missing session frame")?.clone())
            } else {
                None
            };
            for effect in session.advance(self, env, op, frame, expected)? {
                match effect {
                    Effect::Next(body) => result.push(json!({"next":body})),
                    Effect::Emit(event) => {
                        result.push(serde_json::to_value(event).map_err(|_| "event encoding")?)
                    }
                    _ => (),
                }
            }
        }
        if frames.next().is_some()
            || !session.done
            || !session.requested
            || (self.transport_plugin.is_some() && f.frames.is_empty())
        {
            return Err("incomplete transport plugin trace".into());
        }
        Ok(result)
    }
}

pub(super) enum Channel<'a> {
    Stream(Socket),
    Datagram(&'a quinn::Connection),
    WebSocket(Box<WebSocketStream<MaybeTlsStream<Socket>>>),
}
#[derive(Default)]
struct Input {
    buf: Vec<u8>,
    total: usize,
}
impl Input {
    fn count(&mut self, n: usize) -> R<()> {
        self.total += n;
        if self.total > 8388612 {
            return Err("session input limit".into());
        }
        Ok(())
    }
}
impl Channel<'_> {
    async fn read(&mut self, p: &Program, input: &mut Input) -> R<V> {
        match self {
            Self::Stream(io) => loop {
                if let Some((used, frame)) = p.extract(&input.buf)? {
                    input.buf.drain(..used);
                    return Ok(frame);
                }
                let mut block = [0; 16384];
                let n = io.read(&mut block).await.map_err(|_| "stream read")?;
                if n == 0 {
                    return Err("incomplete protocol stream".into());
                }
                input.count(n)?;
                input.buf.extend_from_slice(&block[..n])
            },
            Self::Datagram(conn) => {
                let data = conn
                    .read_datagram()
                    .await
                    .map_err(|_| "QUIC datagram channel closed")?;
                input.count(data.len())?;
                p.decode_packet(&data)
            }
            Self::WebSocket(ws) => loop {
                let msg = ws
                    .next()
                    .await
                    .ok_or("websocket EOF")?
                    .map_err(|_| "websocket read")?;
                input.count(msg.len())?;
                match msg {
                    Message::Text(s) => return Ok(serde_json::from_str(&s).unwrap_or(V::String(s))),
                    Message::Binary(b) => return Ok(json!({"bytes":STANDARD.encode(b)})),
                    Message::Ping(_) => ws.flush().await.map_err(|_| "websocket pong")?,
                    Message::Close(_) => return Err("websocket ended before Done".into()),
                    _ => (),
                }
            },
        }
    }
    async fn write(&mut self, data: Vec<u8>, binary: bool) -> R<()> {
        match self {
            Self::Stream(io) => {
                io.write_all(&data).await.map_err(|_| "stream write")?;
                io.flush().await.map_err(|_| "stream flush".into())
            }
            Self::Datagram(conn) => {
                let limit = conn
                    .max_datagram_size()
                    .ok_or("peer does not support QUIC DATAGRAM")?;
                if data.len() > limit {
                    return Err(format!(
                        "QUIC DATAGRAM payload exceeds negotiated size ({limit} bytes)"
                    ));
                }
                conn.send_datagram_wait(data.into())
                    .await
                    .map_err(|_| "QUIC datagram send failed".into())
            }
            Self::WebSocket(ws) => {
                let msg = if binary {
                    Message::Binary(data)
                } else {
                    Message::Text(String::from_utf8(data).map_err(|_| "invalid text")?)
                };
                ws.send(msg).await.map_err(|_| "websocket send".into())
            }
        }
    }
}
impl Machine {
    pub(super) async fn run_session(
        &self,
        mut channel: Channel<'_>,
        url: &reqwest::Url,
        mut env: V,
        body: V,
        tx: &mpsc::Sender<StreamEvent>,
    ) -> R<()> {
        let p = self.program();
        let mut session = Session::default();
        let mut input = Input::default();
        let mut op = Op::Open;
        let mut frame = None;
        for _ in 0..32768 {
            for effect in session.advance(p, &mut env, op, frame.take(), None)? {
                match effect {
                    Effect::Emit(event) => tx.send(event).await.map_err(|_| "closed")?,
                    Effect::Control(bytes) => channel.write(bytes, true).await?,
                    command => {
                        let b = if let Effect::Next(next) = &command {
                            next
                        } else {
                            &body
                        };
                        let data = p.payload(b)?;
                        let data = if p.raw() {
                            p.wire(&data, &self.sign(url, &data)?)?
                        } else {
                            data
                        };
                        channel.write(data, p.pack.is_some()).await?
                    }
                }
            }
            if session.done {
                if let Channel::WebSocket(ws) = &mut channel {
                    let _ = ws.as_mut().close(None).await;
                }
                return Ok(());
            }
            let read = channel.read(p, &mut input);
            let received = if let Some(ms) = session.timer {
                tokio::time::timeout(std::time::Duration::from_millis(ms), read)
                    .await
                    .ok()
            } else {
                Some(read.await)
            };
            frame = received.transpose()?;
            op = if frame.is_some() {
                Op::Receive
            } else {
                Op::Timer
            };
        }
        Err("session transition limit".into())
    }
}
