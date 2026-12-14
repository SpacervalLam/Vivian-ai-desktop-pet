//! Bounded datagram interface between Quinn and an authenticated relay. Only the
//! relay driver touches the network. Quinn never receives a fallback OS socket.
use super::network::{Network, Tunnel};
use super::proxy::Proxy;
use super::transport::address;
use super::*;
use quinn::{
    udp::{RecvMeta, Transmit},
    AsyncUdpSocket, UdpPoller,
};
use reqwest::Url;
use std::{
    fmt,
    future::Future,
    io::{self, IoSliceMut},
    net::SocketAddr,
    pin::Pin,
    sync::Mutex,
    task::{Context, Poll},
};
use tokio::task::JoinHandle;

#[path = "protocol_udp_masque.rs"]
pub(super) mod masque;
#[path = "protocol_udp_plugin.rs"]
pub(super) mod plugin;
#[path = "protocol_udp_socks.rs"]
mod socks;

type Outbound = mpsc::Receiver<Vec<u8>>;
type Inbound = mpsc::Sender<Vec<u8>>;
const QUEUE: usize = 64;
const MAX_PACKET: usize = 65527;

pub(super) struct Lease(JoinHandle<R<()>>);
impl Lease {
    /// Await a driver handshake without losing the task handle on cancellation.
    async fn start(task: JoinHandle<R<()>>, signal: tokio::sync::oneshot::Receiver<()>) -> R<Self> {
        let mut lease = Self(task);
        let deadline = std::time::Duration::from_secs(10);
        tokio::time::timeout(deadline, async {
            tokio::select! {
                biased;
                result=&mut lease.0=> {
                    result.map_err(|_|"relay worker cancelled")??;
                    Err("UDP relay stopped during handshake".to_owned())
                },
                ok=signal=>ok.map_err(|_|"UDP relay handshake rejected".to_owned())
            }
        })
        .await
        .map_err(|_| "UDP relay handshake timeout")??;
        Ok(lease)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.abort()
    }
}
#[derive(Debug)]
struct Relay {
    peer: SocketAddr,
    out: mpsc::Sender<Vec<u8>>,
    incoming: Mutex<mpsc::Receiver<Vec<u8>>>,
}
fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "UDP proxy session ended")
}
type Wait = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;
struct Poller {
    out: mpsc::Sender<Vec<u8>>,
    wait: Mutex<Option<Wait>>,
}
impl fmt::Debug for Poller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UDP proxy poller")
    }
}
impl UdpPoller for Poller {
    fn poll_writable(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let wait = this.wait.get_mut().unwrap_or_else(|p| p.into_inner());
        let fut = wait.get_or_insert_with(|| {
            let sender = this.out.clone();
            Box::pin(async move { sender.reserve_owned().await.map(drop).map_err(|_| closed()) })
        });
        let poll = fut.as_mut().poll(cx);
        if poll.is_ready() {
            *wait = None
        }
        poll
    }
}
impl AsyncUdpSocket for Relay {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Poller {
            out: self.out.clone(),
            wait: Mutex::new(None),
        })
    }
    fn try_send(&self, packet: &Transmit<'_>) -> io::Result<()> {
        if packet.destination != self.peer
            || packet.contents.is_empty()
            || packet.contents.len() > MAX_PACKET
            || packet
                .segment_size
                .is_some_and(|n| n < packet.contents.len())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid QUIC proxy packet",
            ));
        }
        match self.out.try_reserve() {
            Ok(permit) => {
                permit.send(packet.contents.to_vec());
                Ok(())
            }
            Err(mpsc::error::TrySendError::Full(_)) => Err(io::ErrorKind::WouldBlock.into()),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(closed()),
        }
    }
    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut incoming = self.incoming.lock().unwrap_or_else(|p| p.into_inner());
        let (Some(buf), Some(info)) = (bufs.first_mut(), meta.first_mut()) else {
            return Poll::Ready(Err(io::ErrorKind::InvalidInput.into()));
        };
        loop {
            let Some(packet) = std::task::ready!(incoming.poll_recv(cx)) else {
                return Poll::Ready(Err(closed()));
            };
            let len = packet.len();
            if len == 0 || len > buf.len() {
                continue;
            }
            buf[..len].copy_from_slice(&packet);
            *info = RecvMeta {
                addr: self.peer,
                len,
                stride: len,
                ecn: None,
                dst_ip: None,
            };
            return Poll::Ready(Ok(1));
        }
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        // Private in-memory link. No listener, loopback forwarder, or local target DNS.
        Ok(SocketAddr::from(([192, 0, 2, 2], 0)))
    }
}

pub(super) async fn open(
    program: &Program,
    roots: &tokio_rustls::rustls::RootCertStore,
    url: &Url,
    proxy: &str,
) -> R<(quinn::Endpoint, SocketAddr, Lease)> {
    let net = &program.network;
    let (host, port) = address(url)?;
    if port == 0 {
        return Err("invalid UDP target port".into());
    }
    let kind = net.proxy_kind(Some(proxy))?.ok_or("missing UDP proxy")?;
    let (out, requests) = mpsc::channel(QUEUE);
    let (replies, incoming) = mpsc::channel(QUEUE);
    let relay = match kind {
        Tunnel::Socks5 => {
            socks::associate(net, &Proxy::parse(proxy)?, host, port, requests, replies).await?
        }
        Tunnel::ConnectUdp => {
            masque::upgrade(
                net,
                roots,
                &Proxy::parse(proxy)?,
                host,
                port,
                requests,
                replies,
            )
            .await?
        }
        Tunnel::Plugin => {
            plugin::connect(program, roots, proxy, host, port, requests, replies).await?
        }
        Tunnel::Auto => return Err("no UDP tunnel negotiated".into()),
    };
    // Use a documentation address as Quinn's internal routing key. The real
    // authority is bound to the relay and separately authenticated by TLS.
    let peer = SocketAddr::from(([192, 0, 2, 1], port));
    let socket = Arc::new(Relay {
        peer,
        out,
        incoming: Mutex::new(incoming),
    });
    let endpoint = quinn::Endpoint::new_with_abstract_socket(
        quinn::EndpointConfig::default(),
        None,
        socket,
        Arc::new(quinn::TokioRuntime),
    )
    .map_err(|_| "unable to create QUIC tunnel endpoint")?;
    Ok((endpoint, peer, relay))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;
    use std::time::Duration;

    #[tokio::test]
    async fn provider_preset_udp_socket_backpressure_and_shutdown() {
        let peer = SocketAddr::from(([192, 0, 2, 1], 443));
        let (out, mut requests) = mpsc::channel(1);
        let (replies, incoming) = mpsc::channel(4);
        let socket = Arc::new(Relay {
            peer,
            out,
            incoming: Mutex::new(incoming),
        });
        let send = |destination, contents: &[u8], segment_size| {
            socket.try_send(&Transmit {
                destination,
                ecn: None,
                contents,
                segment_size,
                src_ip: None,
            })
        };
        for result in [
            send(SocketAddr::from(([127, 0, 0, 1], 443)), b"x", None),
            send(peer, b"", None),
            send(peer, b"xx", Some(1)),
            send(peer, &vec![0; MAX_PACKET + 1], None),
        ] {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        send(peer, b"one", None).unwrap();
        assert_eq!(
            send(peer, b"two", None).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let mut poller = socket.clone().create_io_poller();
        let wait = poll_fn(|cx| poller.as_mut().poll_writable(cx));
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        assert_eq!(requests.recv().await.unwrap(), b"one");
        tokio::time::timeout(Duration::from_secs(1), wait)
            .await
            .unwrap()
            .unwrap();
        send(peer, b"two", None).unwrap();
        drop(requests);
        assert_eq!(
            send(peer, b"x", None).unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
        replies.send(vec![]).await.unwrap();
        replies.send(vec![0; 64]).await.unwrap();
        replies.send(b"ok".to_vec()).await.unwrap();
        drop(replies);
        let mut buf = [0; 16];
        let mut meta = [RecvMeta::default()];
        let count = poll_fn(|cx| socket.poll_recv(cx, &mut [IoSliceMut::new(&mut buf)], &mut meta))
            .await
            .unwrap();
        assert_eq!(
            (count, meta[0].addr, meta[0].len, meta[0].stride),
            (1, peer, 2, 2)
        );
        assert_eq!(&buf[..2], b"ok");
        let result =
            poll_fn(|cx| socket.poll_recv(cx, &mut [IoSliceMut::new(&mut buf)], &mut meta)).await;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
    }

    #[tokio::test]
    async fn provider_preset_udp_cancel_handshake_aborts_driver() {
        let (ready, signal) = tokio::sync::oneshot::channel();
        let (owned, mut closed) = tokio::sync::mpsc::channel::<()>(1);
        let task = tokio::spawn(async move {
            let _held = (owned, ready);
            std::future::pending::<R<()>>().await
        });
        let mut handshake = Box::pin(Lease::start(task, signal));
        assert!(futures::poll!(&mut handshake).is_pending());
        drop(handshake);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), closed.recv())
                .await
                .unwrap(),
            None
        );
    }
}
