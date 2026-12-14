//! Extended CONNECT (RFC 8441, RFC 9298). The stream is scoped to one QUIC
//! session. Treat HTTP/2 DATA boundaries as unrelated to capsule boundaries.
use super::super::super::transport::Socket;
use super::*;
use bytes::Bytes;
use h2::{RecvStream, SendStream};
use std::future::poll_fn;
use tokio::io::ReadBuf;

struct Data {
    stream: RecvStream,
    pending: Bytes,
}
impl AsyncRead for Data {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        dest: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if dest.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        while self.pending.is_empty() {
            match std::task::ready!(self.stream.poll_data(cx)) {
                None => return Poll::Ready(Ok(())),
                Some(Err(_)) => return Poll::Ready(Err(closed())),
                Some(Ok(bytes)) => self.pending = bytes,
            }
        }
        let n = dest.remaining().min(self.pending.len());
        let chunk = self.pending.split_to(n);
        self.stream
            .flow_control()
            .release_capacity(n)
            .map_err(|_| closed())?;
        dest.put_slice(&chunk);
        Poll::Ready(Ok(()))
    }
}

async fn transmit(stream: &mut SendStream<Bytes>, mut data: Bytes) -> R<()> {
    while !data.is_empty() {
        stream.reserve_capacity(data.len());
        let n = poll_fn(|cx| stream.poll_capacity(cx))
            .await
            .ok_or("HTTP/2 relay ended")?
            .map_err(|_| "HTTP/2 relay send credit failed")?;
        if n == 0 {
            continue;
        }
        stream
            .send_data(data.split_to(n.min(data.len())), false)
            .map_err(|_| "HTTP/2 relay send failed")?;
    }
    Ok(())
}

pub(super) async fn open(
    io: Socket,
    proxy: &Proxy,
    authority: &str,
    path: &str,
    mut requests: Outbound,
    replies: Inbound,
) -> R<Lease> {
    let mut request = http::Request::builder()
        .method(http::Method::CONNECT)
        .version(http::Version::HTTP_2)
        .uri(format!("https://{authority}{path}"))
        .extension(h2::ext::Protocol::from_static("connect-udp"))
        .header("capsule-protocol", "?1");
    if let Some(auth) = proxy.authorization() {
        let mut header =
            http::HeaderValue::from_str(&auth).map_err(|_| "invalid proxy authorization")?;
        header.set_sensitive(true);
        request = request.header(http::header::PROXY_AUTHORIZATION, header);
    }
    let request = request
        .body(())
        .map_err(|_| "invalid CONNECT-UDP request")?;
    let (ready, opened) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let (client, mut conn) = h2::client::handshake(io)
            .await
            .map_err(|_| "HTTP/2 relay handshake failed")?;
        let mut ping = conn
            .ping_pong()
            .ok_or("HTTP/2 readiness check unavailable")?;
        let session = async move {
            // The peer's initial SETTINGS precedes its PONG. Never send
            // :protocol until SETTINGS_ENABLE_CONNECT_PROTOCOL is known.
            ping.ping(h2::Ping::opaque())
                .await
                .map_err(|_| "HTTP/2 settings unavailable")?;
            if !client.is_extended_connect_protocol_enabled() {
                return Err("proxy refused HTTP/2 extended CONNECT".into());
            }
            let mut client = client.ready().await.map_err(|_| "HTTP/2 proxy not ready")?;
            let (response, mut send) = client
                .send_request(request, false)
                .map_err(|_| "HTTP/2 CONNECT-UDP request failed")?;
            let response = response
                .await
                .map_err(|_| "HTTP/2 proxy refused CONNECT-UDP")?;
            let mut header = response.headers().get_all("capsule-protocol").iter();
            if !response.status().is_success()
                || response.body().is_end_stream()
                || header.next().is_some_and(|v| v != "?1")
                || header.next().is_some()
            {
                return Err("proxy refused HTTP/2 CONNECT-UDP".into());
            }
            let mut recv = Data {
                stream: response.into_body(),
                pending: Bytes::new(),
            };
            ready.send(()).map_err(|_| "HTTP/2 relay cancelled")?;
            let reader = async {
                loop {
                    let data = read_packet(&mut recv).await?;
                    if replies.send(data).await.is_err() {
                        return Ok(());
                    }
                }
            };
            let writer = async {
                while let Some(data) = requests.recv().await {
                    transmit(&mut send, capsule(&data)?.into()).await?
                }
                Ok(())
            };
            tokio::select! {result=reader=>result,result=writer=>result}
        };
        tokio::select! {
            result=session=>result,
            _=&mut conn=>Err("HTTP/2 proxy connection ended".into())
        }
    });
    Lease::start(task, opened).await
}
