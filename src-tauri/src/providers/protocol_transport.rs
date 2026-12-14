//! A plugin supplies framing and state. Only the configured endpoint can be dialed.
use super::*;
use reqwest::Url;
use tokio::io::{AsyncRead, AsyncWrite};
#[cfg(test)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::{
    rustls::{self, pki_types::ServerName, RootCertStore},
    TlsConnector,
};
pub(super) trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}
pub(super) type Socket = Box<dyn Duplex>;
fn roots() -> RootCertStore {
    RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
}
fn tls_config(roots: RootCertStore) -> rustls::ClientConfig {
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring TLS")
        .with_root_certificates(roots)
        .with_no_client_auth()
}
pub(super) fn address(url: &Url) -> R<(&str, u16)> {
    let host = url
        .host_str()
        .ok_or("missing host")?
        .trim_matches(['[', ']']);
    let port = url.port_or_known_default().ok_or("missing port")?;
    Ok((host, port))
}
pub(super) async fn secure(io: Socket, host: &str, alpn: &str) -> R<Socket> {
    secure_with_roots(io, host, alpn, roots()).await
}
pub(super) async fn secure_with_roots(
    io: Socket,
    host: &str,
    alpn: &str,
    trust: RootCertStore,
) -> R<Socket> {
    let protocols = if alpn.is_empty() {
        vec![]
    } else {
        vec![alpn.as_bytes().to_vec()]
    };
    let (io, selected) = negotiate(io, host, trust, protocols).await?;
    if !alpn.is_empty() && selected.as_deref() != Some(alpn.as_bytes()) {
        return Err("TLS ALPN mismatch".into());
    }
    Ok(io)
}
pub(super) async fn negotiate(
    io: Socket,
    host: &str,
    trust: RootCertStore,
    protocols: Vec<Vec<u8>>,
) -> R<(Socket, Option<Vec<u8>>)> {
    let mut config = tls_config(trust);
    config.alpn_protocols = protocols;
    let name = ServerName::try_from(host.to_owned()).map_err(|_| "invalid TLS host")?;
    let tls = TlsConnector::from(Arc::new(config))
        .connect(name, io)
        .await
        .map_err(|_| "TLS handshake failed")?;
    let selected = tls.get_ref().1.alpn_protocol().map(<[u8]>::to_vec);
    Ok((Box::new(tls), selected))
}
struct QuicSession {
    _endpoint: quinn::Endpoint,
    connection: quinn::Connection,
    _relay: Option<tunnel::Lease>,
}
impl QuicSession {
    async fn stream(&self) -> R<Socket> {
        let (send, recv) = self
            .connection
            .open_bi()
            .await
            .map_err(|_| "QUIC stream failed")?;
        Ok(Box::new(tokio::io::join(recv, send)))
    }
}
impl Drop for QuicSession {
    fn drop(&mut self) {
        self.connection.close(0u32.into(), b"done")
    }
}
async fn quic(
    url: &Url,
    program: &Program,
    roots: RootCertStore,
    proxy: Option<&str>,
) -> R<QuicSession> {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err("QUIC requires an HTTPS authority without credentials".into());
    }
    let (host, port) = address(url)?;
    let net = &program.network;
    let mut tls = tls_config(roots.clone());
    tls.alpn_protocols = vec![program.alpn.as_bytes().to_vec()];
    let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls).map_err(|_| "QUIC TLS")?;
    let mut client = quinn::ClientConfig::new(Arc::new(crypto));
    let (mut endpoint, peer, lease) = if let Some(proxy) = proxy {
        // A proxy may reorder datagrams, but probing the local network MTU
        // cannot tell us the size of encapsulated packets on its remote leg.
        let mut config = quinn::TransportConfig::default();
        config.mtu_discovery_config(None);
        client.transport_config(Arc::new(config));
        let (ep, peer, lease) = tunnel::open(program, &roots, url, proxy).await?;
        (ep, peer, Some(lease))
    } else {
        net.proxy_kind(None)?;
        let mut selected = None;
        for peer in tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| "QUIC DNS")?
        {
            let bind = if peer.is_ipv4() {
                std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
            } else {
                std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
            };
            if let Ok(sock) = net.bind_udp(bind) {
                let ep = quinn::Endpoint::new(
                    quinn::EndpointConfig::default(),
                    None,
                    sock,
                    Arc::new(quinn::TokioRuntime),
                )
                .map_err(|_| "QUIC endpoint")?;
                selected = Some((ep, peer, None));
                break;
            }
        }
        selected.ok_or("no QUIC address compatible with selected network driver")?
    };
    endpoint.set_default_client_config(client);
    let connection = endpoint
        .connect(peer, host)
        .map_err(|_| "QUIC target")?
        .await
        .map_err(|_| "QUIC handshake failed")?;
    Ok(QuicSession {
        _endpoint: endpoint,
        connection,
        _relay: lease,
    })
}

impl Program {
    pub(super) fn raw(&self) -> bool {
        self.transport == "tcp" || self.is_quic()
    }
    pub(super) fn wire(&self, data: &[u8], headers: &reqwest::header::HeaderMap) -> R<Vec<u8>> {
        let mut h = json!({});
        for (k, v) in headers {
            h[k.as_str()] = json!(v.to_str().map_err(|_| "invalid wire header")?)
        }
        let expr = self.send.as_ref().ok_or("missing stream encoder")?;
        let encoded = self.eval(expr, &json!({"bytes":STANDARD.encode(data),"headers":h}))?;
        let mut bytes = STANDARD
            .decode(string(&encoded)?)
            .map_err(|_| "invalid wire bytes")?;
        if bytes.is_empty() || bytes.len() > 8388608 {
            return Err("wire size limit".into());
        }
        match self.framing.as_str() {
            "length32" => {
                let mut framed = (bytes.len() as u32).to_be_bytes().to_vec();
                framed.extend(bytes);
                bytes = framed
            }
            "lines" => bytes.push(10),
            _ => (),
        }
        Ok(bytes)
    }
    pub(super) fn decode_packet(&self, bytes: &[u8]) -> R<V> {
        if bytes.is_empty() || bytes.len() > 65527 {
            return Err("invalid datagram length".into());
        }
        if self.split.is_some() {
            let (n, v) = self.extract(bytes)?.ok_or("incomplete datagram")?;
            if n != bytes.len() {
                return Err("trailing datagram bytes".into());
            }
            Ok(v)
        } else if self.pack.is_some() {
            Ok(json!({"bytes":STANDARD.encode(bytes)}))
        } else {
            serde_json::from_slice(bytes).map_err(|_| "invalid datagram JSON".into())
        }
    }
    pub(super) fn extract(&self, data: &[u8]) -> R<Option<(usize, V)>> {
        if data.is_empty() {
            return Ok(None);
        }
        if let Some(expr) = &self.split {
            let result = self.eval(expr, &json!({"bytes":STANDARD.encode(data)}))?;
            if result.is_null() {
                return Ok(None);
            }
            let n = result["consumed"]
                .as_u64()
                .filter(|n| *n > 0 && *n <= data.len() as u64)
                .ok_or("invalid frame length")?;
            return Ok(Some((
                n as usize,
                result.get("frame").ok_or("missing frame")?.clone(),
            )));
        }
        let (n, frame) = if self.framing == "lines" {
            let Some(end) = data.iter().position(|b| *b == 10) else {
                return Ok(None);
            };
            (end + 1, &data[..end])
        } else {
            if data.len() < 4 {
                return Ok(None);
            }
            let len = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
            if len > 8388608 {
                return Err("frame length limit".into());
            }
            if data.len() < len + 4 {
                return Ok(None);
            }
            (len + 4, &data[4..len + 4])
        };
        let v = if self.pack.is_some() {
            json!({"bytes":STANDARD.encode(frame)})
        } else {
            serde_json::from_slice(frame).map_err(|_| "invalid JSON frame")?
        };
        Ok(Some((n, v)))
    }
}
impl Machine {
    pub(super) async fn stream_transport(
        &self,
        url: Url,
        env: V,
        body: V,
        tx: &mpsc::Sender<StreamEvent>,
    ) -> R<()> {
        let p = self.program();
        if p.is_quic() {
            let session = quic(&url, p, roots(), self.base.proxy.as_deref()).await?;
            if p.transport == "quic-datagram" {
                return self
                    .exchange_datagrams(&session.connection, &url, env, body, tx)
                    .await;
            }
            let io = session.stream().await?;
            return self.exchange(io, &url, env, body, tx).await;
        }
        let (host, _) = address(&url)?;
        let local = host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
        if url.scheme() != "https"
            && !(url.scheme() == "http" && local && self.base.proxy.is_none())
        {
            return Err("plaintext TCP only allowed on direct loopback".into());
        }
        let mut io = proxy::dial(&url, self.base.proxy.as_deref(), &p.network).await?;
        if url.scheme() == "https" {
            io = secure(io, host, &p.alpn).await?
        }
        self.exchange(io, &url, env, body, tx).await
    }
    async fn exchange_datagrams(
        &self,
        conn: &quinn::Connection,
        url: &Url,
        env: V,
        body: V,
        tx: &mpsc::Sender<StreamEvent>,
    ) -> R<()> {
        self.run_session(session::Channel::Datagram(conn), url, env, body, tx)
            .await
    }
    async fn exchange(
        &self,
        io: Socket,
        url: &Url,
        env: V,
        body: V,
        tx: &mpsc::Sender<StreamEvent>,
    ) -> R<()> {
        self.run_session(session::Channel::Stream(io), url, env, body, tx)
            .await
    }
}

#[cfg(test)]
#[path = "protocol_relay_tests.rs"]
mod relay_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use futures::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    // The exact same session definition runs on message and stream carriers.
    pub(super) fn use_timed_session(machine: &mut Machine) {
        let mut candidate = serde_json::to_value(machine.program()).unwrap();
        candidate["transportPlugin"] = json!({"abi":1,"id":"unlisted-vendor-session","onEvent":
            {"$if":[{"$eq":[{"$get":"/event/op"},"open"]},{"timerMs":10,"state":"session-"},
                {"$if":[{"$eq":[{"$get":"/event/op"},"timer"]},{"writes":["request"]},
                    {"frames":[{"$concat":[{"$get":"/event/state"},{"$get":"/event/frame"}]}]}]}]}
        });
        candidate["fixtures"][0]["transportTrace"] = json!([
            {"op":"open","expected":{"timerMs":10,"state":"session-"}},
            {"op":"timer","expected":{"writes":["request"]}},
            {"op":"receive","expected":{"frames":["session-ok"]}}
        ]);
        candidate["fixtures"][0]["events"][0]["content"] = json!("session-ok");
        let plugin: Program = serde_json::from_value(candidate).unwrap();
        plugin.validate().unwrap();
        Arc::make_mut(&mut machine.binding).protocol.program = Some(plugin);
    }
    pub(super) fn machine(endpoint: String, transport: &str, proxy: Option<String>) -> Machine {
        let sent = STANDARD.encode(b"\0\0\0\x04test");
        let received = STANDARD.encode(b"\0\0\0\x04\"ok\"");
        let mut value = json!({"codec":"program","auth":"program","path":"/test","program":{
        "transport":transport,"encode":{},"headers":{"x-test":{"$get":"/key"}},"evidence":["x-test"],
        "rules":[{"emit":[{"type":"Text","content":{"$get":"/frame"}},{"type":"Done","finish_reason":"stop"}]}],
        "fixtures":[{"input":{},"body":{},"headers":{"x-test":"test"},"frames":["ok"],"events":[{"type":"Text","content":"ok"},{"type":"Done","finish_reason":"stop"}]}]
        }});
        let p = &mut value["program"];
        if transport != "websocket" {
            p["send"] = json!({"$base64":{"$get":"/headers/x-test"}});
            p["framing"] = json!("length32");
            p["fixtures"][0]["sent"] = json!(sent);
            p["fixtures"][0]["received"] = json!(received);
        }
        if matches!(transport, "quic" | "quic-datagram") {
            p["alpn"] = json!("test/1")
        }
        if transport == "quic-datagram" {
            p["framing"] = json!("");
            let fixture = &mut p["fixtures"][0];
            fixture.as_object_mut().unwrap().remove("received");
            fixture["sent"] = json!(STANDARD.encode("test"));
            fixture["datagrams"] = json!([STANDARD.encode(r#""ok""#)]);
        }
        let protocol: super::super::super::native_protocol::NativeProtocol =
            serde_json::from_value(value).unwrap();
        protocol.validate().unwrap();
        let config = ProviderConfig {
            base_url: endpoint.clone(),
            model: "a".into(),
            api_key: "test".into(),
        };
        Machine::new(
            Arc::new(NativeBinding { endpoint, protocol }),
            &config,
            "",
            "",
            0.2,
            100,
            proxy,
            None,
        )
    }
    #[tokio::test]
    async fn provider_preset_program_tcp_frames() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let m = machine(format!("http://{}", l.local_addr().unwrap()), "tcp", None);
        let task = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut data = [0; 8];
            s.read_exact(&mut data).await.unwrap();
            assert_eq!(&data, b"\0\0\0\x04test");
            s.write_all(&[0, 0]).await.unwrap();
            tokio::task::yield_now().await;
            s.write_all(b"\0\x04\"ok\"").await.unwrap();
        });
        assert_eq!(m.call_chat(vec![]).await.unwrap(), "ok");
        task.await.unwrap();
        assert!(m.program().extract(&[0, 0]).unwrap().is_none());
        assert!(m.program().extract(&[255; 4]).is_err());
        assert_eq!(
            m.program()
                .extract(b"\0\0\0\x04\"ok\"\0\0\0\x04\"ok\"")
                .unwrap()
                .unwrap()
                .0,
            8
        );
    }
    #[tokio::test]
    async fn provider_preset_program_websocket_tunnels() {
        for kind in ["http", "socks5h", "refuse"] {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap();
            let proxy = if kind == "socks5h" {
                format!("socks5h://{addr}")
            } else {
                format!("http://user:pass@{addr}")
            };
            let mut m = machine("http://service.invalid".into(), "websocket", Some(proxy));
            if kind == "socks5h" {
                use_timed_session(&mut m)
            }
            let task = tokio::spawn(async move {
                let (mut s, _) = l.accept().await.unwrap();
                if kind == "socks5h" {
                    let mut greeting = [0; 3];
                    s.read_exact(&mut greeting).await.unwrap();
                    assert_eq!(greeting, [5, 1, 0]);
                    s.write_all(&[5, 0]).await.unwrap();
                    let mut head = [0; 5];
                    s.read_exact(&mut head).await.unwrap();
                    assert_eq!(&head[..4], &[5, 1, 0, 3]);
                    let mut host = vec![0; head[4] as usize];
                    s.read_exact(&mut host).await.unwrap();
                    assert_eq!(host, b"service.invalid");
                    assert_eq!(s.read_u16().await.unwrap(), 80);
                    s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80])
                        .await
                        .unwrap();
                } else {
                    let mut bytes = vec![];
                    while !bytes.ends_with(b"\r\n\r\n") {
                        bytes.push(s.read_u8().await.unwrap())
                    }
                    let text = String::from_utf8(bytes).unwrap();
                    assert!(text.starts_with("CONNECT service.invalid:80 HTTP/1.1"));
                    assert!(text.contains("Proxy-Authorization: Basic dXNlcjpwYXNz"));
                    assert!(!text.contains("x-test"));
                    if kind == "refuse" {
                        s.write_all(b"HTTP/1.1 407 Refused\r\n\r\n").await.unwrap();
                        return;
                    }
                    s.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                }
                let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
                assert!(ws.next().await.unwrap().unwrap().is_text());
                ws.send(tokio_tungstenite::tungstenite::Message::Text(
                    "\"ok\"".into(),
                ))
                .await
                .unwrap();
            });
            let result =
                tokio::time::timeout(std::time::Duration::from_secs(5), m.call_chat(vec![]))
                    .await
                    .unwrap();
            task.await.unwrap();
            if kind == "refuse" {
                assert!(result.unwrap_err().to_string().contains("proxy refused"))
            } else {
                assert_eq!(
                    result.unwrap(),
                    if kind == "socks5h" {
                        "session-ok"
                    } else {
                        "ok"
                    }
                )
            }
        }
    }
    #[tokio::test]
    async fn provider_preset_program_quic_alpn() {
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let mut trust = RootCertStore::empty();
        trust.add(cert.cert.der().clone()).unwrap();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der());
        let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], key.into())
        .unwrap();
        tls.alpn_protocols = vec![b"test/1".to_vec()];
        let cfg = quinn::ServerConfig::with_crypto(Arc::new(
            quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap(),
        ));
        let server = quinn::Endpoint::server(cfg, "127.0.0.1:0".parse().unwrap()).unwrap();
        let url = Url::parse(&format!("https://{}", server.local_addr().unwrap())).unwrap();
        let m = machine(url.to_string(), "quic", None);
        let task = tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            let mut data = [0; 8];
            recv.read_exact(&mut data).await.unwrap();
            assert_eq!(&data, b"\0\0\0\x04test");
            send.write_all(b"\0\0\0\x04\"ok\"").await.unwrap();
            send.finish().unwrap();
            conn.closed().await;
        });
        let session = quic(&url, m.program(), trust, None).await.unwrap();
        let io = session.stream().await.unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        m.exchange(io, &url, json!({}), json!({}), &tx)
            .await
            .unwrap();
        assert!(matches!(rx.recv().await,Some(StreamEvent::Text{content}) if content=="ok"));
        drop(session);
        task.await.unwrap();
    }
}
