//! Wire-level integration fixtures. No external DNS server, proxy, CA or real key.
use super::*;
use std::{net::SocketAddr, time::Duration};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

fn tls_server(name: &str, alpn: &str, trust: &mut RootCertStore) -> rustls::ServerConfig {
    let cert = rcgen::generate_simple_self_signed(vec![name.to_owned()]).unwrap();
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
    tls.alpn_protocols = vec![alpn.as_bytes().to_vec()];
    tls
}
fn server() -> (quinn::Endpoint, RootCertStore) {
    let mut trust = RootCertStore::empty();
    let tls = tls_server("llm.invalid", "test/1", &mut trust);
    let cfg = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap(),
    ));
    (
        quinn::Endpoint::server(cfg, "127.0.0.1:0".parse().unwrap()).unwrap(),
        trust,
    )
}
async fn socks_proxy(mut io: TcpStream, remote: SocketAddr) {
    let mut greeting = [0; 3];
    io.read_exact(&mut greeting).await.unwrap();
    assert_eq!(greeting, [5, 1, 2]);
    io.write_all(&[5, 2]).await.unwrap();
    let mut creds = [0; 11];
    io.read_exact(&mut creds).await.unwrap();
    assert_eq!(&creds, b"\x01\x04user\x04p@ss");
    io.write_all(&[1, 0]).await.unwrap();
    let mut cmd = [0; 10];
    io.read_exact(&mut cmd).await.unwrap();
    assert_eq!(cmd, [5, 3, 0, 1, 0, 0, 0, 0, 0, 0]);
    let relay = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let upstream = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    upstream.connect(remote).await.unwrap();
    let mut answer = vec![5, 0, 0, 1, 0, 0, 0, 0];
    answer.extend(relay.local_addr().unwrap().port().to_be_bytes());
    io.write_all(&answer).await.unwrap();
    let mut request = vec![0; 65535];
    let mut response = vec![0; 65535];
    let mut dest = b"\0\0\0\x03\x0bllm.invalid".to_vec();
    dest.extend(remote.port().to_be_bytes());
    let mut source = vec![0, 0, 0, 1, 127, 0, 0, 1];
    source.extend(remote.port().to_be_bytes());
    let mut client = None;
    loop {
        tokio::select! {
            closed=io.read_u8()=>{assert!(closed.is_err());assert!(client.is_some());return}
            datagram=relay.recv_from(&mut request)=>{
                let(n,addr)=datagram.unwrap();
                assert_eq!(&request[..dest.len()],dest.as_slice());
                if let Some(old)=client {assert_eq!(old,addr)}
                client=Some(addr);
                upstream.send(&request[dest.len()..n]).await.unwrap();
            }
            datagram=upstream.recv(&mut response)=>{
                let n=datagram.unwrap();
                let mut packet=source.clone();
                packet.extend_from_slice(&response[..n]);
                relay.send_to(&packet,client.unwrap()).await.unwrap();
            }
        }
    }
}

async fn http_request(io: &mut TcpStream) -> String {
    let mut head = vec![];
    while !head.ends_with(b"\r\n\r\n") {
        head.push(io.read_u8().await.unwrap());
        assert!(head.len() < 4096);
    }
    String::from_utf8(head).unwrap()
}
async fn masque_proxy(mut io: TcpStream, remote: SocketAddr) {
    let head = http_request(&mut io).await;
    assert!(head.starts_with(&format!(
        "GET /.well-known/masque/udp/llm.invalid/{}/ HTTP/1.1\r\n",
        remote.port()
    )));
    assert!(head.contains("Upgrade: connect-udp\r\n"));
    assert!(head.contains("Proxy-Authorization: Basic dXNlcjpwQHNz\r\n"));
    assert!(!head.contains("x-test"));
    let upstream = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    upstream.connect(remote).await.unwrap();
    // Coalesce the response with an unknown capsule and a nonzero datagram context.
    io.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: connect-udp\r\nCapsule-Protocol: ?1\r\n\r\n\x05\x01\x00\x00\x02\x04\x00").await.unwrap();
    let (mut rd, mut wr) = io.into_split();
    let read = async {
        let mut n = 0;
        while let Ok(ty) = rd.read_u8().await {
            assert_eq!(ty, 0);
            let len = rd.read_u8().await.unwrap();
            let len = match len >> 6 {
                0 => len as usize,
                1 => ((len & 63) as usize) * 256 + rd.read_u8().await.unwrap() as usize,
                _ => panic!("unexpected capsule size"),
            };
            assert_eq!(rd.read_u8().await.unwrap(), 0);
            let mut data = vec![0; len - 1];
            rd.read_exact(&mut data).await.unwrap();
            upstream.send(&data).await.unwrap();
            n += 1;
        }
        assert!(n > 0);
    };
    let write = async {
        let mut data = vec![0; 16380];
        loop {
            let n = upstream.recv(&mut data).await.unwrap();
            wr.write_u8(0).await.unwrap();
            wr.write_u16((n as u16 + 1) | 0x4000).await.unwrap();
            wr.write_u8(0).await.unwrap();
            wr.write_all(&data[..n]).await.unwrap();
        }
    };
    tokio::select! {_=read=>(),_=write=>panic!("unexpected UDP proxy exit")}
}
async fn check_relay(kind: &str, datagrams: bool) {
    let (server, mut trust) = server();
    let remote = server.local_addr().unwrap();
    let url = Url::parse(&format!("https://llm.invalid:{}", remote.port())).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut proxy = format!("{kind}://user:p%40ss@{}", listener.local_addr().unwrap());
    let udp = if kind == "tunnel+udp" {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        proxy = format!("tunnel+udp://{}/test-relay", socket.local_addr().unwrap());
        Some(socket)
    } else {
        None
    };
    let outer = if kind == "tunnel+tls" {
        proxy = format!("tunnel+tls://{}/test-relay", listener.local_addr().unwrap());
        Some(tls_server("127.0.0.1", "relay/1", &mut trust))
    } else if kind == "https" {
        Some(tls_server("127.0.0.1", "h2", &mut trust))
    } else {
        None
    };
    let mut m = tests::machine(
        url.to_string(),
        if datagrams { "quic-datagram" } else { "quic" },
        Some(proxy.clone()),
    );
    if matches!(kind, "tunnel+tls" | "tunnel+udp") {
        let p = Arc::make_mut(&mut m.binding)
            .protocol
            .program
            .as_mut()
            .unwrap();
        let mut plugin = custom();
        if udp.is_some() {
            plugin["tunnelPlugin"]["framing"] = json!("datagram");
            plugin["tunnelPlugin"]["alpn"] = json!("");
        }
        p.network = serde_json::from_value(plugin).unwrap();
        p.validate().unwrap();
        p.check_route(url.as_str(), Some(&proxy)).unwrap();
    }
    let h2 = kind == "https";
    if h2 {
        tests::use_timed_session(&mut m);
    }
    let socks = kind == "socks5h";
    let (shutdown, stopping) = tokio::sync::oneshot::channel();
    let relay = tokio::spawn(async move {
        if let Some(socket) = udp {
            return udp_proxy(socket, remote, stopping).await;
        }
        let (io, _) = listener.accept().await.unwrap();
        if let Some(tls) = outer {
            if h2 {
                h2_proxy(io, remote, tls).await
            } else {
                custom_proxy(io, remote, tls, false).await
            }
        } else if socks {
            socks_proxy(io, remote).await
        } else {
            masque_proxy(io, remote).await
        }
    });
    let responder = tokio::spawn(async move {
        let conn = server.accept().await.unwrap().await.unwrap();
        if datagrams {
            let data = conn.read_datagram().await.unwrap();
            assert_eq!(&data[..], b"test");
            conn.send_datagram_wait(Vec::from(br#""ok""#).into())
                .await
                .unwrap();
            return (server, conn);
        }
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        let mut data = [0; 8];
        recv.read_exact(&mut data).await.unwrap();
        assert_eq!(&data, b"\0\0\0\x04test");
        send.write_all(b"\0\0\0\x04\"ok\"").await.unwrap();
        send.finish().unwrap();
        (server, conn)
    });
    let session = quic(&url, m.program(), trust, Some(&proxy)).await.unwrap();
    let (tx, mut rx) = mpsc::channel(4);
    if datagrams {
        m.exchange_datagrams(&session.connection, &url, json!({}), json!({}), &tx)
            .await
            .unwrap();
    } else {
        let socket = session.stream().await.unwrap();
        m.exchange(socket, &url, json!({}), json!({}), &tx)
            .await
            .unwrap();
    }
    let expected = if h2 { "session-ok" } else { "ok" };
    assert!(matches!(rx.recv().await,Some(StreamEvent::Text{content}) if content==expected));
    drop(session);
    let _server = responder.await.unwrap();
    let _ = shutdown.send(());
    // The control stream must not live until the remote QUIC idle timeout.
    tokio::time::timeout(Duration::from_secs(2), relay)
        .await
        .unwrap()
        .unwrap();
}
#[tokio::test]
async fn provider_preset_quic_socks5_udp_associate() {
    tokio::time::timeout(Duration::from_secs(12), check_relay("socks5h", false))
        .await
        .unwrap()
}
#[tokio::test]
async fn provider_preset_quic_masque_capsules() {
    tokio::time::timeout(Duration::from_secs(12), check_relay("http", false))
        .await
        .unwrap()
}
#[tokio::test]
async fn provider_preset_quic_datagram_preserves_boundaries_on_both_relays() {
    for proxy in ["http", "socks5h"] {
        tokio::time::timeout(Duration::from_secs(12), check_relay(proxy, true))
            .await
            .unwrap();
    }
}
#[tokio::test]
async fn provider_preset_quic_proxy_refusal_never_dials_direct() {
    for mode in ["http", "socks5"] {
        let receiver = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("https://{}", receiver.local_addr().unwrap())).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = format!("{mode}://{}", listener.local_addr().unwrap());
        let m = tests::machine(url.to_string(), "quic", Some(proxy.clone()));
        let task = tokio::spawn(async move {
            let (mut io, _) = listener.accept().await.unwrap();
            if mode == "http" {
                let _ = http_request(&mut io).await;
                io.write_all(b"HTTP/1.1 407 Refused\r\n\r\n").await.unwrap();
            } else {
                let mut greeting = [0; 3];
                io.read_exact(&mut greeting).await.unwrap();
                io.write_all(&[5, 0]).await.unwrap();
                let mut cmd = [0; 10];
                io.read_exact(&mut cmd).await.unwrap();
                io.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            }
        });
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            quic(&url, m.program(), roots(), Some(&proxy)),
        )
        .await
        .unwrap();
        assert!(matches!(response,Err(e) if e.contains("refused")));
        task.await.unwrap();
        assert!(receiver.try_recv(&mut [0; 128]).is_err())
    }
}

fn custom() -> V {
    let hello = STANDARD.encode("llm.invalid:443");
    json!({"udpTunnel":"plugin","tunnelPlugin":{
        "id":"test-relay","alpn":"relay/1","framing":"length16",
        "open":{"write":{"$base64":{"$concat":[{"$get":"/event/host"},":",{"$json":{"$get":"/event/port"}}]}},"state":"hello"},
        "send":{"write":{"$get":"/event/bytes"}},
        "receive":{"$if":[{"$eq":[{"$get":"/event/state"},"hello"]},
            {"ready":{"$eq":[{"$get":"/event/bytes"},"b2s="]},"state":"active"},
            {"packet":{"$get":"/event/bytes"}}]},
        "fixtures":[{"host":"llm.invalid","port":443,"steps":[
            {"op":"open","expected":{"write":hello,"state":"hello"}},
            {"op":"receive","bytes":"b2s=","expected":{"ready":true,"state":"active"}},
            {"op":"send","bytes":"AAE=","expected":{"write":"AAE="}},
            {"op":"receive","bytes":"AgM=","expected":{"packet":"AgM="}}
        ]}]
    }})
}

async fn custom_proxy(io: TcpStream, remote: SocketAddr, tls: rustls::ServerConfig, wide: bool) {
    async fn size(rd: &mut (impl AsyncRead + Unpin), wide: bool) -> std::io::Result<u16> {
        if wide {
            assert_eq!(rd.read_u16().await?, 0)
        }
        rd.read_u16().await
    }
    let mut io = tokio_rustls::TlsAcceptor::from(Arc::new(tls))
        .accept(io)
        .await
        .unwrap();
    assert_eq!(io.get_ref().1.alpn_protocol(), Some(&b"relay/1"[..]));
    let mut hello = vec![0; size(&mut io, wide).await.unwrap() as usize];
    io.read_exact(&mut hello).await.unwrap();
    assert_eq!(hello, format!("llm.invalid:{}", remote.port()).as_bytes());
    if wide {
        io.write_u16(0).await.unwrap()
    }
    for byte in b"\0\x02ok" {
        io.write_u8(*byte).await.unwrap();
        io.flush().await.unwrap()
    }
    let upstream = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    upstream.connect(remote).await.unwrap();
    let (mut rd, mut wr) = tokio::io::split(io);
    let reader = async {
        let mut count = 0;
        while let Ok(n) = size(&mut rd, wide).await {
            let mut data = vec![0; n as usize];
            rd.read_exact(&mut data).await.unwrap();
            upstream.send(&data).await.unwrap();
            count += 1;
        }
        assert!(count > 0)
    };
    let writer = async {
        let mut data = vec![0; 65535];
        loop {
            let n = upstream.recv(&mut data).await.unwrap();
            let mut frame = if wide {
                (n as u32).to_be_bytes().to_vec()
            } else {
                (n as u16).to_be_bytes().to_vec()
            };
            frame.extend_from_slice(&data[..n]);
            if wr.write_all(&frame).await.is_err() || wr.flush().await.is_err() {
                return;
            }
        }
    };
    tokio::select! {_=reader=>(),_=writer=>()}
}

#[tokio::test]
async fn provider_preset_quic_custom_tls_relay_with_encrypted_packets() {
    for datagrams in [false, true] {
        tokio::time::timeout(
            Duration::from_secs(12),
            check_relay("tunnel+tls", datagrams),
        )
        .await
        .unwrap()
    }
}
#[test]
fn provider_preset_custom_udp_tunnel_requires_explicit_local_consent_and_both_directions() {
    let endpoint = "https://llm.invalid";
    let mut p = tests::machine(endpoint.into(), "quic", None)
        .program()
        .clone();
    let good = "tunnel+tls://relay.invalid:443/test-relay";
    assert!(p.check_route(endpoint, Some(good)).is_err());
    p.network = serde_json::from_value(custom()).unwrap();
    p.validate().unwrap();
    assert_eq!(p.network_status(endpoint, Some(good))["via"], "test-relay");
    for wrong in [
        None,
        Some("http://proxy.invalid"),
        Some("tunnel+tls://relay.invalid:443/other"),
        Some("tunnel+tls://user:key@relay.invalid:443/test-relay"),
        Some("tunnel+tls://relay.invalid:443/test-relay?key=123"),
        Some("tunnel+tls://relay.invalid/test-relay"),
    ] {
        assert!(p.check_route(endpoint, wrong).is_err());
        assert!(!p
            .network_status(endpoint, wrong)
            .to_string()
            .contains("key"));
    }
    let mut invalid = custom();
    invalid["tunnelPlugin"]["fixtures"][0]["steps"][3]["expected"]["packet"] = json!("AQ==");
    p.network = serde_json::from_value(invalid).unwrap();
    assert!(p.validate().unwrap_err().contains("mismatch"));
    let mut invalid = custom();
    invalid["tunnelPlugin"]["fixtures"][0]["steps"]
        .as_array_mut()
        .unwrap()
        .pop();
    p.network = serde_json::from_value(invalid).unwrap();
    assert!(p.validate().unwrap_err().contains("both directions"));
    let mut invalid = custom();
    invalid["udpTunnel"] = json!("auto");
    p.network = serde_json::from_value(invalid).unwrap();
    assert!(p.validate().is_err());
}

async fn h2_proxy(io: TcpStream, remote: SocketAddr, tls: rustls::ServerConfig) {
    let local = io.local_addr().unwrap();
    let io = tokio_rustls::TlsAcceptor::from(Arc::new(tls))
        .accept(io)
        .await
        .unwrap();
    assert_eq!(io.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
    // Force the client to wait for credit in the middle of its QUIC Initial.
    let mut conn = h2::server::Builder::new()
        .enable_connect_protocol()
        .initial_window_size(384)
        .handshake::<_, bytes::Bytes>(io)
        .await
        .unwrap();
    let (request, mut reply) = conn.accept().await.unwrap().unwrap();
    assert_eq!(request.method(), http::Method::CONNECT);
    assert_eq!(
        request
            .extensions()
            .get::<h2::ext::Protocol>()
            .unwrap()
            .as_str(),
        "connect-udp"
    );
    assert_eq!(
        request.uri().authority().unwrap().as_str(),
        local.to_string()
    );
    assert_eq!(request.uri().scheme_str(), Some("https"));
    assert_eq!(
        request.uri().path(),
        format!("/.well-known/masque/udp/llm.invalid/{}/", remote.port())
    );
    assert_eq!(request.headers()["capsule-protocol"], "?1");
    assert_eq!(
        request.headers()["proxy-authorization"],
        "Basic dXNlcjpwQHNz"
    );
    assert!(!request.headers().contains_key("x-test"));
    let response = http::Response::builder()
        .status(200)
        .header("capsule-protocol", "?1")
        .body(())
        .unwrap();
    let mut send = reply.send_response(response, false).unwrap();
    let mut recv = request.into_body();
    let upstream = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    upstream.connect(remote).await.unwrap();
    let reader = async {
        let mut buf = Vec::new();
        while let Some(Ok(data)) = recv.data().await {
            buf.extend_from_slice(&data);
            recv.flow_control().release_capacity(data.len()).unwrap();
            while buf.len() >= 4 {
                assert_eq!(buf[0], 0);
                let (n, header) = if buf[1] < 64 {
                    (buf[1] as usize, 2)
                } else {
                    ((((buf[1] & 63) as usize) << 8) + buf[2] as usize, 3)
                };
                if buf.len() < header + n {
                    break;
                }
                assert_eq!(buf[header], 0);
                upstream.send(&buf[header + 1..header + n]).await.unwrap();
                buf.drain(..header + n);
            }
        }
    };
    let writer = async {
        let mut data = vec![0; 16380];
        loop {
            let n = upstream.recv(&mut data).await.unwrap();
            let mut rest = (0x4000 | (n as u16 + 1)).to_be_bytes().to_vec();
            rest.push(0);
            rest.extend_from_slice(&data[..n]);
            if send
                .send_data(bytes::Bytes::from_static(b"\0"), false)
                .is_err()
                || send.send_data(rest.into(), false).is_err()
            {
                return;
            }
        }
    };
    tokio::select! {_=reader=>(),_=writer=>(),_=conn.accept()=>()}
}
#[tokio::test]
async fn provider_preset_quic_h2_capsules_with_flow_control() {
    for datagrams in [false, true] {
        tokio::time::timeout(Duration::from_secs(12), check_relay("https", datagrams))
            .await
            .unwrap()
    }
}
#[tokio::test]
async fn provider_preset_quic_h2_rejects_missing_extended_connect_before_any_request() {
    let mut roots = RootCertStore::empty();
    let tls = tls_server("127.0.0.1", "h2", &mut roots);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("https://user:secret@{}", listener.local_addr().unwrap());
    let target = Url::parse("https://llm.invalid/").unwrap();
    let task = tokio::spawn(async move {
        let (io, _) = listener.accept().await.unwrap();
        let io = tokio_rustls::TlsAcceptor::from(Arc::new(tls))
            .accept(io)
            .await
            .unwrap();
        let mut conn = h2::server::handshake(io).await.unwrap();
        assert!(!matches!(conn.accept().await, Some(Ok(_))));
    });
    let m = tests::machine(target.to_string(), "quic", Some(proxy.clone()));
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        quic(&target, m.program(), roots, Some(&proxy)),
    )
    .await
    .unwrap();
    assert!(matches!(result,Err(e) if e.contains("extended CONNECT")&&!e.contains("secret")));
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
}

async fn udp_proxy(
    io: UdpSocket,
    remote: SocketAddr,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) {
    let mut request = vec![0; 65536];
    let mut response = vec![0; 65536];
    let (n, client) = io.recv_from(&mut request).await.unwrap();
    assert_eq!(
        &request[..n],
        format!("llm.invalid:{}", remote.port()).as_bytes()
    );
    let upstream = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    upstream.connect(remote).await.unwrap();
    io.send_to(b"ok", client).await.unwrap();
    let mut sent = 0;
    loop {
        tokio::select! {
            _=&mut stop=>break,
            result=io.recv_from(&mut request)=>{
                let (n,peer)=result.unwrap();
                assert_eq!(peer,client);
                upstream.send(&request[..n]).await.unwrap();
                sent+=1;
            }
            result=upstream.recv(&mut response)=>{
                let n=result.unwrap();
                io.send_to(&response[..n],client).await.unwrap();
            }
        }
    }
    assert!(sent > 0);
    // Closing the session releases its local socket independently of the server.
    while UdpSocket::bind(client).await.is_err() {
        tokio::task::yield_now().await
    }
}
#[tokio::test]
async fn provider_preset_quic_custom_datagram_relay_preserves_quic_and_frees_socket() {
    for datagrams in [false, true] {
        tokio::time::timeout(
            Duration::from_secs(12),
            check_relay("tunnel+udp", datagrams),
        )
        .await
        .unwrap()
    }
}

#[test]
fn provider_preset_quic_preflight_detects_bad_routes_before_dialing() {
    let endpoint = "https://llm.invalid";
    let p = tests::machine(endpoint.into(), "quic", None)
        .program()
        .clone();
    for raw in [
        "http://relay.invalid/bad",
        "https://relay.invalid/{target_host}/{target_host}/{target_port}/",
        "https://relay.invalid/{target_host}/{target_port}/?leak=true",
        "http://bad%3Auser:secret@relay.invalid:443/",
        "socks5://user@relay.invalid",
        "socks5://relay.invalid:0",
        "socks5://relay.invalid/bad",
        "socks5://user:abc%0Axyz@relay.invalid",
        "ftp://relay.invalid",
    ] {
        assert!(p.check_route(endpoint, Some(raw)).is_err(), "{raw}");
        assert!(!p
            .network_status(endpoint, Some(raw))
            .to_string()
            .contains("secret"));
    }
    for bad in [
        "http://service.invalid",
        "https://secret@service.invalid",
        "https://service.invalid:0",
        "bad",
    ] {
        assert!(p.preflight_network(bad).is_err());
    }
    p.check_route(
        endpoint,
        Some("https://relay.invalid/p/{target_host}/{target_port}/"),
    )
    .unwrap();
    p.check_route(endpoint, Some("socks5h://user:pass@relay.invalid"))
        .unwrap();
}
#[test]
fn provider_preset_quic_tunnels_are_isolated_by_id_scheme_and_transport() {
    let mut p = tests::machine("https://llm.invalid".into(), "quic", None)
        .program()
        .clone();
    let standard = "socks5h://proxy.example";
    let first = "tunnel+tls://relay.example:443/test-relay";
    let second = "tunnel+udp://[::1]:5051/other";
    let routes = format!("  {second}\r\n  {first} \r\n");
    assert_eq!(
        p.dedicated_proxy(standard, &routes).unwrap().as_deref(),
        Some(standard)
    );
    assert_eq!(p.dedicated_proxy("", &routes).unwrap(), None);
    p.network = serde_json::from_value(custom()).unwrap();
    assert_eq!(
        p.dedicated_proxy(standard, &routes).unwrap().as_deref(),
        Some(first)
    );
    assert!(p.dedicated_proxy(standard, second).is_err());
    assert!(p.dedicated_proxy("", &format!("{routes}{first}")).is_err());
    assert!(p.dedicated_proxy("", &first.replace("tls", "udp")).is_err());
    assert!(p
        .dedicated_proxy(
            "",
            &first.replace("relay.example", "user:secret@relay.example")
        )
        .is_err());
    let mut custom_udp = custom();
    custom_udp["tunnelPlugin"]["framing"] = json!("datagram");
    custom_udp["tunnelPlugin"]["id"] = json!("other");
    p.network = serde_json::from_value(custom_udp.clone()).unwrap();
    assert!(p.validate().is_err(), "UDP does not negotiate TLS ALPN");
    custom_udp["tunnelPlugin"]["alpn"] = json!("");
    p.network = serde_json::from_value(custom_udp).unwrap();
    p.validate().unwrap();
    assert_eq!(
        p.dedicated_proxy(standard, &routes).unwrap().as_deref(),
        Some(second)
    );
    let tcp = tests::machine("https://llm.invalid".into(), "tcp", None);
    assert!(tcp
        .program()
        .dedicated_proxy(standard, &routes)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn provider_preset_quic_live_tunnel_revision_keeps_existing_session() {
    tokio::time::timeout(Duration::from_secs(12), async {
        let (server, mut roots) = server();
        let remote = server.local_addr().unwrap();
        let url = Url::parse(&format!("https://llm.invalid:{}", remote.port())).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = format!("tunnel+tls://{}/test-relay", listener.local_addr().unwrap());
        let tls = tls_server("127.0.0.1", "relay/1", &mut roots);
        let relay = tokio::spawn(async move {
            let (io, _) = listener.accept().await.unwrap();
            let old = tokio::spawn(custom_proxy(io, remote, tls.clone(), false));
            let (io, _) = listener.accept().await.unwrap();
            custom_proxy(io, remote, tls, true).await;
            old.await.unwrap()
        });
        let m = tests::machine(url.to_string(), "quic-datagram", Some(proxy.clone()));
        let mut active = m.program().clone();
        let mut sessions = Vec::new();
        for framing in ["length16", "length32"] {
            let mut revision = custom();
            revision["tunnelPlugin"]["framing"] = json!(framing);
            active.network = serde_json::from_value(revision).unwrap();
            active.validate().unwrap();
            active.check_route(url.as_str(), Some(&proxy)).unwrap();
            let (client, peer) =
                tokio::join!(quic(&url, &active, roots.clone(), Some(&proxy)), async {
                    server.accept().await.unwrap().await.unwrap()
                });
            sessions.push((client.unwrap(), peer));
        }
        // Exchange application data only after both revisions are live.
        for (index, (session, peer)) in sessions.iter().enumerate().rev() {
            let data = vec![1, index as u8];
            session
                .connection
                .send_datagram_wait(data.clone().into())
                .await
                .unwrap();
            let received = peer.read_datagram().await.unwrap();
            assert_eq!(received.as_ref(), data);
            peer.send_datagram_wait(received).await.unwrap();
            assert_eq!(
                session.connection.read_datagram().await.unwrap().as_ref(),
                data
            );
        }
        drop(sessions);
        relay.await.unwrap();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn provider_preset_session_plugin_waits_for_server_and_replays_timers() {
    let mut machine = tests::machine("http://127.0.0.1:1234".into(), "tcp", None);
    let mut value = serde_json::to_value(machine.program()).unwrap();
    let open = json!({"state":"awaiting"});
    let challenge = json!({"state":"delay","timerMs":15,"writes":[STANDARD.encode(b"ACK")]});
    let send = json!({"state":"sent","writes":["request"]});
    value["transportPlugin"] = json!({"abi":1,"id":"custom-handshake-42","onEvent":
        {"$if":[{"$eq":[{"$get":"/event/op"},"open"]},open,
          {"$if":[{"$eq":[{"$get":"/event/op"},"timer"]},send,
            {"$if":[{"$eq":[{"$get":"/event/frame"},"challenge"]},challenge,
              {"frames":[{"$get":"/event/frame"}]}]}]}]}
    });
    let f = &mut value["fixtures"][0];
    f["received"] = json!(STANDARD.encode(b"\0\0\0\x0b\"challenge\"\0\0\0\x04\"ok\""));
    f["frames"] = json!(["challenge", "ok"]);
    f["transportTrace"] = json!([
        {"op":"open","expected":open},
        {"op":"receive","expected":challenge},
        {"op":"timer","expected":send},
        {"op":"receive","expected":{"frames":["ok"]}}
    ]);
    let program: Program = serde_json::from_value(value.clone()).unwrap();
    program.validate().unwrap();
    for (path, wrong) in [
        ("/transportPlugin/abi", json!(2)),
        ("/fixtures/0/transportTrace/2/op", json!("open")),
        ("/fixtures/0/transportTrace/1/expected/timerMs", json!(0)),
        ("/fixtures/0/transportTrace", json!([])),
    ] {
        let mut bad = value.clone();
        *bad.pointer_mut(path).unwrap() = wrong;
        assert!(
            serde_json::from_value::<Program>(bad)
                .unwrap()
                .validate()
                .is_err(),
            "{path}"
        );
    }
    // Even internally consistent test vectors cannot authorize invalid actions.
    for invalid in [
        json!({"timerMs":0}),
        json!({"timerMs":120001}),
        json!({"writes":["!"]}),
        json!({"writes":vec!["request";17]}),
        json!({"redirect":"https://other.invalid"}),
    ] {
        let mut bad = value.clone();
        bad["transportPlugin"]["onEvent"]["$if"][1] = invalid.clone();
        bad["fixtures"][0]["transportTrace"][0]["expected"] = invalid;
        let error = serde_json::from_value::<Program>(bad)
            .unwrap()
            .validate()
            .unwrap_err();
        assert!(!error.contains("trace mismatch"), "{error}");
    }
    Arc::make_mut(&mut machine.binding).protocol.program = Some(program);
    let (client, mut peer) = tokio::io::duplex(256);
    let (tx, mut rx) = mpsc::channel(4);
    let server = async {
        assert!(
            tokio::time::timeout(Duration::from_millis(15), peer.read_u8())
                .await
                .is_err()
        );
        // A timer interrupts a read halfway through the next length prefix.
        // Those two bytes must remain buffered across the timeout.
        peer.write_all(b"\0\0\0\x0b\"challenge\"\0\0")
            .await
            .unwrap();
        let mut request = [0; 11];
        peer.read_exact(&mut request).await.unwrap();
        assert_eq!(&request, b"ACK\0\0\0\x04test");
        peer.write_all(b"\0\x04\"ok\"").await.unwrap();
    };
    let url = Url::parse("http://127.0.0.1:1234").unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(
            server,
            machine.exchange(Box::new(client), &url, json!({}), json!({}), &tx)
        )
    })
    .await
    .unwrap();
    result.1.unwrap();
    assert!(matches!(rx.recv().await,Some(StreamEvent::Text{content}) if content=="ok"));
    assert!(matches!(rx.recv().await, Some(StreamEvent::Done { .. })));
}
