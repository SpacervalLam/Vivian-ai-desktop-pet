//! HTTP/1.1 Upgrade, HTTP/2 Extended CONNECT and DATAGRAM capsules (RFC 9298, RFC 9297).
use super::*;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[path = "protocol_udp_h2.rs"]
mod http2;

pub(in super::super) fn path(proxy: &Proxy, host: &str, port: u16) -> R<String> {
    let endpoint = proxy.url.path();
    if proxy.url.fragment().is_some()
        || proxy.url.query().is_some()
        || host.is_empty()
        || port == 0
        || host.contains('%')
    {
        return Err("invalid CONNECT-UDP proxy path".into());
    }
    let host = host.replace(':', "%3A");
    if endpoint == "/" || endpoint.is_empty() {
        return Ok(format!("/.well-known/masque/udp/{host}/{port}/"));
    }
    // Only the locally configured path can override the RFC default. The plugin
    // cannot modify the proxy authority, credentials or request path.
    let template = endpoint
        .replace("%7B", "{")
        .replace("%7D", "}")
        .replace("%7b", "{")
        .replace("%7d", "}");
    if template.matches("{target_host}").count() != 1
        || template.matches("{target_port}").count() != 1
    {
        return Err("CONNECT-UDP path must contain {target_host} and {target_port}".into());
    }
    let path = template
        .replace("{target_host}", &host)
        .replace("{target_port}", &port.to_string());
    if path.contains(['{', '}'])
        || path.starts_with("//")
        || path.len() > 2048
        || !path.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err("invalid CONNECT-UDP template".into());
    }
    Ok(path)
}

fn put_varint(n: usize, out: &mut Vec<u8>) {
    if n < 64 {
        out.push(n as u8)
    } else if n < 16384 {
        out.extend(((n as u16) | 0x4000).to_be_bytes())
    } else {
        out.extend(((n as u32) | 0x8000_0000).to_be_bytes())
    }
}

async fn varint<Rd: AsyncRead + Unpin>(rd: &mut Rd) -> R<u64> {
    let mut n = rd.read_u8().await.map_err(|_| "truncated capsule")?;
    let len = 1usize << (n >> 6);
    n &= 63;
    let mut v = n as u64;
    for _ in 1..len {
        v = (v << 8)
            | rd.read_u8()
                .await
                .map_err(|_| "truncated variable-length integer")? as u64
    }
    Ok(v)
}

async fn read_packet<Rd: AsyncRead + Unpin>(rd: &mut Rd) -> R<Vec<u8>> {
    loop {
        let kind = varint(rd).await?;
        let len = varint(rd).await?;
        if kind != 0 {
            // Discard unknown extensions without allocating their declared size.
            if tokio::io::copy(&mut (&mut *rd).take(len), &mut tokio::io::sink())
                .await
                .map_err(|_| "invalid extension capsule")?
                != len
            {
                return Err("truncated extension capsule".into());
            }
            continue;
        }
        if !(1..=65535).contains(&len) {
            return Err("invalid DATAGRAM capsule size".into());
        }
        let mut bytes = vec![0; len as usize];
        rd.read_exact(&mut bytes)
            .await
            .map_err(|_| "truncated DATAGRAM capsule")?;
        let mut rest = bytes.as_slice();
        if varint(&mut rest).await? != 0 || rest.is_empty() {
            continue;
        }
        if rest.len() > MAX_PACKET {
            return Err("invalid UDP payload size".into());
        }
        return Ok(rest.to_vec());
    }
}

fn capsule(payload: &[u8]) -> R<Vec<u8>> {
    if payload.len() > MAX_PACKET {
        return Err("UDP payload limit".into());
    }
    let mut buf = Vec::with_capacity(payload.len() + 6);
    buf.push(0);
    put_varint(payload.len() + 1, &mut buf);
    buf.push(0);
    buf.extend_from_slice(payload);
    Ok(buf)
}
async fn write_packet<Wr: AsyncWrite + Unpin>(wr: &mut Wr, payload: &[u8]) -> R<()> {
    let buf = capsule(payload)?;
    wr.write_all(&buf)
        .await
        .map_err(|_| "CONNECT-UDP send failed")?;
    wr.flush()
        .await
        .map_err(|_| "CONNECT-UDP flush failed".into())
}

pub(super) async fn upgrade(
    net: &Network,
    trust: &tokio_rustls::rustls::RootCertStore,
    proxy: &Proxy,
    host: &str,
    port: u16,
    mut requests: Outbound,
    replies: Inbound,
) -> R<Lease> {
    let path = path(proxy, host, port)?;
    let mut authority = proxy.url.host_str().ok_or("missing proxy host")?.to_owned();
    if let Some(port) = proxy.url.port() {
        authority.push_str(&format!(":{port}"))
    }
    let mut io = if proxy.url.scheme() == "https" {
        let peer = proxy.peer();
        let raw = net.connect(peer).await?;
        let (io, selected) = super::super::transport::negotiate(
            Box::new(raw),
            peer.0,
            trust.clone(),
            vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        )
        .await?;
        if selected.as_deref() == Some(b"h2") {
            return http2::open(io, proxy, &authority, &path, requests, replies).await;
        }
        io
    } else {
        proxy.http_socket(net).await?
    };
    let auth = proxy.basic();
    let request=format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: Upgrade\r\nUpgrade: connect-udp\r\nCapsule-Protocol: ?1\r\n{auth}\r\n");
    io.write_all(request.as_bytes())
        .await
        .map_err(|_| "CONNECT-UDP request failed")?;
    io.flush().await.map_err(|_| "CONNECT-UDP flush failed")?;
    proxy::accept(&mut io, true).await?;
    let (mut rd, mut wr) = tokio::io::split(io);
    Ok(Lease(tokio::spawn(async move {
        // Do not cancel a partial capsule read to send the next datagram.
        let writer = async {
            while let Some(data) = requests.recv().await {
                write_packet(&mut wr, &data).await?
            }
            Ok(())
        };
        let reader = async {
            loop {
                let data = read_packet(&mut rd).await?;
                if replies.send(data).await.is_err() {
                    return Ok(());
                }
            }
        };
        tokio::select! {result=reader=>result,result=writer=>result}
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn provider_preset_udp_capsule_varint_boundaries_and_truncation() {
        for n in [1, 62, 63, 64, 16382, 16383, 16384, MAX_PACKET] {
            let data = vec![42; n];
            let bytes = capsule(&data).unwrap();
            let mut input = bytes.as_slice();
            assert_eq!(read_packet(&mut input).await.unwrap(), data);
            assert!(input.is_empty());
            assert!(read_packet(&mut &bytes[..bytes.len() - 1]).await.is_err());
        }
        assert!(capsule(&vec![0; MAX_PACKET + 1]).is_err());
        for mut malformed in [
            &[0, 0][..],
            &[0, 1, 64],
            &[0, 128, 1, 0, 0],
            &[5, 2, 3],
            &[192, 0],
        ] {
            assert!(read_packet(&mut malformed).await.is_err())
        }
    }
}
