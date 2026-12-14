//! A custom relay sees only the public authority, its own state and encrypted
//! QUIC packets. The outer peer and the enabled protocol ID come from local
//! settings. This context deliberately has no provider or proxy credentials.
use super::super::transport::{secure_with_roots, Socket};
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MAX_FRAME: usize = 131072;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Plugin {
    pub(in super::super) id: String,
    #[serde(default)]
    alpn: String,
    #[serde(default)]
    framing: Framing,
    open: V,
    send: V,
    receive: V,
    fixtures: Vec<Conversation>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Framing {
    #[default]
    Length32,
    Length16,
    Datagram,
    Custom,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Conversation {
    host: String,
    port: u16,
    steps: Vec<Sample>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    op: Op,
    #[serde(default)]
    bytes: String,
    expected: V,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Op {
    Open,
    Send,
    Receive,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct Action {
    state: Option<V>,
    ready: bool,
    consumed: Option<usize>,
    write: Option<String>,
    packet: Option<String>,
}
#[derive(Default)]
struct Output {
    consumed: usize,
    write: Option<Vec<u8>>,
    packet: Option<Vec<u8>>,
}

struct Session {
    state: V,
    ready: bool,
    host: String,
    port: u16,
}
impl Session {
    fn new(host: &str, port: u16) -> Self {
        Self {
            state: V::Null,
            ready: false,
            host: host.to_owned(),
            port,
        }
    }
    fn apply(
        &mut self,
        p: &Program,
        plugin: &Plugin,
        op: Op,
        bytes: &[u8],
        expected: Option<&V>,
    ) -> R<Output> {
        if bytes.len() > MAX_FRAME || (op == Op::Receive && bytes.len() > plugin.max_frame()) {
            return Err("tunnel input limit".into());
        }
        let expr = match op {
            Op::Open if !self.ready && bytes.is_empty() => &plugin.open,
            Op::Send if self.ready && (1..=MAX_PACKET).contains(&bytes.len()) => &plugin.send,
            Op::Receive if !bytes.is_empty() => &plugin.receive,
            _ => return Err("invalid tunnel transition".into()),
        };
        let event = json!({"host":self.host,"port":self.port,"op":op,"state":self.state,"bytes":STANDARD.encode(bytes)});
        let result = p.eval(expr, &json!({"event":event}))?;
        if expected.is_some_and(|v| *v != result) {
            return Err("UDP tunnel fixture mismatch".into());
        }
        if result.is_null() && op == Op::Receive && plugin.framing == Framing::Custom {
            return Ok(Output::default());
        }
        let action: Action =
            serde_json::from_value(result).map_err(|_| "invalid UDP tunnel action")?;
        if let Some(state) = action.state {
            if serde_json::to_vec(&state)
                .map_err(|_| "tunnel state encoding")?
                .len()
                > 32768
            {
                return Err("UDP tunnel state limit".into());
            }
            self.state = state;
        }
        self.ready |= action.ready;
        let consumed = if op == Op::Receive && plugin.framing == Framing::Custom {
            action
                .consumed
                .filter(|n| *n > 0 && *n <= bytes.len())
                .ok_or("invalid tunnel frame size")?
        } else {
            if action.consumed.is_some() {
                return Err("unexpected tunnel consumption".into());
            }
            bytes.len()
        };
        let decode = |text: String, max: usize| -> R<Vec<u8>> {
            let v = STANDARD
                .decode(text)
                .map_err(|_| "invalid tunnel action bytes")?;
            if v.is_empty() || v.len() > max {
                return Err("UDP tunnel action length".into());
            }
            Ok(v)
        };
        let packet = action.packet.map(|s| decode(s, MAX_PACKET)).transpose()?;
        let write = action
            .write
            .map(|s| decode(s, plugin.max_frame()))
            .transpose()?;
        if (op != Op::Receive || !self.ready) && packet.is_some()
            || op == Op::Send && write.is_none()
        {
            return Err("invalid UDP tunnel packet direction".into());
        }
        Ok(Output {
            consumed,
            write,
            packet,
        })
    }
}

impl Plugin {
    pub(in super::super) fn datagram(&self) -> bool {
        self.framing == Framing::Datagram
    }
    fn scheme(&self) -> &'static str {
        if self.datagram() {
            "tunnel+udp"
        } else {
            "tunnel+tls"
        }
    }
    fn max_frame(&self) -> usize {
        match self.framing {
            Framing::Datagram => MAX_PACKET,
            Framing::Length16 => 65535,
            _ => MAX_FRAME,
        }
    }
    pub(in super::super) fn validate(&self, p: &Program) -> R<()> {
        if self.id.is_empty()
            || self.id.len() > 80
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            || self.alpn.len() > 255
            || (self.datagram() && !self.alpn.is_empty())
            || !self.alpn.bytes().all(|b| b.is_ascii_graphic())
            || !(1..=8).contains(&self.fixtures.len())
        {
            return Err("invalid custom UDP tunnel".into());
        }
        for fixture in &self.fixtures {
            if !(3..=64).contains(&fixture.steps.len())
                || fixture.host.is_empty()
                || fixture.port == 0
            {
                return Err("invalid UDP tunnel conversation".into());
            }
            let mut session = Session::new(&fixture.host, fixture.port);
            let (mut sent, mut received) = (false, false);
            for (i, sample) in fixture.steps.iter().enumerate() {
                if (i == 0) != (sample.op == Op::Open) {
                    return Err("UDP fixture must start with open".into());
                }
                let data = STANDARD
                    .decode(&sample.bytes)
                    .map_err(|_| "invalid UDP fixture bytes")?;
                let output = session.apply(p, self, sample.op, &data, Some(&sample.expected))?;
                sent |= sample.op == Op::Send;
                received |= output.packet.is_some();
            }
            if !session.ready || !sent || !received {
                return Err("UDP tunnel fixture must confirm both directions".into());
            }
        }
        Ok(())
    }
    pub(in super::super) fn check_proxy(&self, url: &Url) -> R<()> {
        if url.as_str().len() > 4096
            || url.scheme() != self.scheme()
            || url
                .host_str()
                .is_none_or(|host| host.is_empty() || host.contains('%'))
            || !matches!(url.port(), Some(1..=65535))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path().strip_prefix('/') != Some(self.id.as_str())
        {
            return Err(format!(
                "set the dedicated QUIC proxy to {}://host:port/{} matching this plugin",
                self.scheme(),
                self.id
            ));
        }
        Ok(())
    }

    fn frame<'a>(&self, buf: &'a [u8]) -> R<Option<(usize, &'a [u8])>> {
        let (header, n) = match self.framing {
            Framing::Datagram | Framing::Custom => return Ok((!buf.is_empty()).then_some((0, buf))),
            Framing::Length16 if buf.len() >= 2 => {
                (2, u16::from_be_bytes(buf[..2].try_into().unwrap()) as usize)
            }
            Framing::Length32 if buf.len() >= 4 => {
                (4, u32::from_be_bytes(buf[..4].try_into().unwrap()) as usize)
            }
            _ => return Ok(None),
        };
        if n == 0 || n > MAX_FRAME {
            return Err("invalid outer UDP tunnel length".into());
        }
        Ok(buf.get(header..header + n).map(|data| (header, data)))
    }
    async fn write(&self, link: &mut Link, out: &Output) -> R<()> {
        if let Some(data) = &out.write {
            let socket = match link {
                Link::Datagram(socket) => {
                    let n = socket
                        .send(data)
                        .await
                        .map_err(|_| "UDP tunnel send failed")?;
                    if n != data.len() {
                        return Err("partial UDP tunnel send".into());
                    }
                    return Ok(());
                }
                Link::Stream(socket) => socket,
            };
            let err = |_: io::Error| "UDP tunnel write failed";
            match self.framing {
                Framing::Length16 => socket.write_u16(data.len() as u16).await.map_err(err)?,
                Framing::Length32 => socket.write_u32(data.len() as u32).await.map_err(err)?,
                Framing::Custom => (),
                Framing::Datagram => return Err("missing datagram link".into()),
            }
            socket.write_all(data).await.map_err(err)?;
            socket.flush().await.map_err(err)?;
        }
        Ok(())
    }
}
enum Link {
    Stream(Socket),
    Datagram(tokio::net::UdpSocket),
}
impl Link {
    async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Stream(s) => s.read(buf).await,
            Self::Datagram(s) => s.recv(buf).await,
        }
    }
}

pub(super) async fn connect(
    p: &Program,
    roots: &tokio_rustls::rustls::RootCertStore,
    proxy: &str,
    host: &str,
    port: u16,
    requests: Outbound,
    replies: Inbound,
) -> R<Lease> {
    let adapter = p
        .network
        .tunnel_plugin
        .as_ref()
        .ok_or("missing UDP tunnel plugin")?;
    let url = Url::parse(proxy).map_err(|_| "invalid UDP proxy URL")?;
    adapter.check_proxy(&url)?;
    let peer = address(&url)?;
    let socket = if adapter.datagram() {
        Link::Datagram(p.network.connected_udp(peer).await?)
    } else {
        let stream = p.network.connect(peer).await?;
        Link::Stream(
            secure_with_roots(Box::new(stream), peer.0, &adapter.alpn, roots.clone()).await?,
        )
    };
    attach(p, socket, host, port, requests, replies).await
}

async fn attach(
    program: &Program,
    mut socket: Link,
    host: &str,
    port: u16,
    mut requests: Outbound,
    replies: Inbound,
) -> R<Lease> {
    let p = program.clone();
    let mut session = Session::new(host, port);
    let (ready, opened) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let plugin = p
            .network
            .tunnel_plugin
            .as_ref()
            .ok_or("missing tunnel plugin")?;
        let first = session.apply(&p, plugin, Op::Open, &[], None)?;
        plugin.write(&mut socket, &first).await?;
        let mut signal = Some(ready);
        let mut buf = Vec::new();
        let mut block = vec![0u8; if plugin.datagram() { 65536 } else { 8192 }];
        for _ in 0..131072 {
            if session.ready {
                if let Some(tx) = signal.take() {
                    tx.send(()).map_err(|_| "UDP tunnel cancelled")?
                }
            }
            if let Some((header, frame)) = plugin.frame(&buf)? {
                let output = session.apply(&p, plugin, Op::Receive, frame, None)?;
                if output.consumed > 0 {
                    buf.drain(..header + output.consumed);
                    plugin.write(&mut socket, &output).await?;
                    if let Some(packet) = output.packet {
                        replies.send(packet).await.map_err(|_| "closed")?
                    }
                    continue;
                }
            }
            if buf.len() >= MAX_FRAME + 4 {
                return Err("incomplete UDP tunnel frame exceeds limit".into());
            }
            let space = block.len().min(MAX_FRAME + 4 - buf.len());
            tokio::select! {
                _=replies.closed()=>return Ok(()),
                packet=requests.recv(),if session.ready=>{
                    let Some(data)=packet else{return Ok(())};
                    let output=session.apply(&p,plugin,Op::Send,&data,None)?;
                    plugin.write(&mut socket,&output).await?;
                }
                n=socket.read(&mut block[..space])=>{
                    let n=n.map_err(|_|"UDP tunnel read failed")?;
                    if plugin.datagram()&&(n==0||n>MAX_PACKET){continue}
                    if n==0{return Err("UDP tunnel ended".into())}
                    buf.extend_from_slice(&block[..n]);
                }
            }
        }
        Err("UDP tunnel transition limit".into())
    });
    Lease::start(task, opened).await
}
