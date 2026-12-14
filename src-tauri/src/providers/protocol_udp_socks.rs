//! SOCKS5 UDP ASSOCIATE (RFC 1928). Hold the control stream for exactly one QUIC session.
use super::*;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
};

async fn handshake(io: &mut TcpStream, proxy: &Proxy) -> R<SocketAddr> {
    let peer = io
        .peer_addr()
        .map_err(|_| "SOCKS5 control peer unavailable")?;
    let auth = if proxy.user.is_empty() { 0 } else { 2 };
    let error = |_: io::Error| "SOCKS5 UDP negotiation failed";
    io.write_all(&[5, 1, auth]).await.map_err(error)?;
    let mut reply = [0u8; 2];
    io.read_exact(&mut reply).await.map_err(error)?;
    if reply != [5, auth] {
        return Err("SOCKS5 authentication method rejected".into());
    }
    if auth == 2 {
        let u = proxy.user.as_bytes();
        let p = proxy.password.as_bytes();
        if p.is_empty() {
            return Err("SOCKS5 requires a non-empty password".into());
        }
        let mut data = vec![1, u.len() as u8];
        data.extend_from_slice(u);
        data.push(p.len() as u8);
        data.extend_from_slice(p);
        io.write_all(&data).await.map_err(error)?;
        io.read_exact(&mut reply).await.map_err(error)?;
        if reply != [1, 0] {
            return Err("SOCKS5 authentication failed".into());
        }
    }
    // Before the relay address is known the external source address is unknown.
    let mut associate = vec![5, 3, 0, if peer.is_ipv4() { 1 } else { 4 }];
    associate.resize(if peer.is_ipv4() { 10 } else { 22 }, 0);
    io.write_all(&associate).await.map_err(error)?;
    let mut response = [0; 4];
    io.read_exact(&mut response).await.map_err(error)?;
    if response[..3] != [5, 0, 0] {
        return Err("proxy refused SOCKS5 UDP ASSOCIATE".into());
    }
    let ip = match response[3] {
        1 => IpAddr::V4(Ipv4Addr::from(io.read_u32().await.map_err(error)?)),
        4 => IpAddr::V6(Ipv6Addr::from(io.read_u128().await.map_err(error)?)),
        3 => {
            let mut name = vec![0; io.read_u8().await.map_err(error)? as usize];
            io.read_exact(&mut name).await.map_err(error)?;
            if !name.eq_ignore_ascii_case(proxy.peer().0.as_bytes()) {
                return Err("unrecognized SOCKS5 relay host".into());
            }
            peer.ip()
        }
        _ => return Err("invalid SOCKS5 relay address".into()),
    };
    let port = io.read_u16().await.map_err(error)?;
    if port == 0 {
        return Err("SOCKS5 returned an invalid UDP port".into());
    }
    let ip = if ip.is_unspecified() { peer.ip() } else { ip };
    // Never let an untrusted reply redirect packets to an unrelated address.
    if ip != peer.ip()
        && !tokio::net::lookup_host(proxy.peer())
            .await
            .map_err(error)?
            .any(|v| v.ip() == ip)
    {
        return Err("SOCKS5 relay is not part of the configured proxy".into());
    }
    Ok(SocketAddr::new(ip, port))
}

fn prefix(host: &str, port: u16) -> R<Vec<u8>> {
    let mut header = vec![0, 0, 0];
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            header.push(1);
            header.extend(ip.octets())
        }
        Ok(IpAddr::V6(ip)) => {
            header.push(4);
            header.extend(ip.octets())
        }
        Err(_) if (1..=255).contains(&host.len()) => {
            header.extend([3, host.len() as u8]);
            header.extend_from_slice(host.as_bytes())
        }
        _ => return Err("invalid SOCKS5 UDP destination".into()),
    }
    header.extend(port.to_be_bytes());
    Ok(header)
}

fn payload<'a>(packet: &'a [u8], target: &[u8]) -> Option<&'a [u8]> {
    if packet.get(..3)? != [0, 0, 0] {
        return None;
    }
    let n = match *packet.get(3)? {
        1 => 10,
        4 => 22,
        3 => 7 + *packet.get(4)? as usize,
        _ => return None,
    };
    let source = packet.get(..n)?;
    if source[n - 2..] != target[target.len() - 2..] {
        return None;
    }
    // A domain request may be answered with a resolved IP address. QUIC
    // authenticates that peer under the original authority, never the proxy name.
    if target[3] != 3 || source[3] == 3 {
        if !source.eq_ignore_ascii_case(target) || (target[3] != 3 && source != target) {
            return None;
        }
    }
    packet.get(n..).filter(|p| !p.is_empty())
}

pub(super) async fn associate(
    net: &Network,
    proxy: &Proxy,
    host: &str,
    port: u16,
    mut requests: Outbound,
    replies: Inbound,
) -> R<Lease> {
    let target = prefix(host, port)?;
    let mut control = net.connect(proxy.peer()).await?;
    let relay = handshake(&mut control, proxy).await?;
    let ip = if relay.is_ipv4() {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V6(Ipv6Addr::UNSPECIFIED)
    };
    let socket = UdpSocket::from_std(net.bind_udp(ip)?).map_err(|_| "SOCKS5 UDP bind")?;
    socket
        .connect(relay)
        .await
        .map_err(|_| "SOCKS5 UDP relay connection failed")?;
    Ok(Lease(tokio::spawn(async move {
        let mut buffer = vec![0; 65536];
        loop {
            tokio::select! {
                biased;
                _=control.read_u8()=>return Err("SOCKS5 UDP control channel closed".into()),
                _=replies.closed()=>return Ok(()),
                data=requests.recv()=>{
                    let Some(data)=data else{return Ok(())};
                    let mut packet=Vec::with_capacity(target.len()+data.len());
                    packet.extend_from_slice(&target);
                    packet.extend(data);
                    if packet.len()>MAX_PACKET{return Err("SOCKS5 UDP packet too large".into())}
                    socket.send(&packet).await.map_err(|_|"SOCKS5 UDP send failed")?;
                }
                result=socket.recv(&mut buffer)=>{
                    let len=result.map_err(|_|"SOCKS5 UDP read failed")?;
                    if let Some(bytes)=payload(&buffer[..len],&target){
                        // Bounded UDP queue: congestion is handled as packet loss.
                        let _=replies.try_send(bytes.to_vec());
                    }
                }
            }
        }
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_preset_udp_socks_filters_truncation_fragments_and_wrong_sources() {
        for host in ["api.example", "127.0.0.1", "::1"] {
            let target = prefix(host, 443).unwrap();
            let mut packet = target.clone();
            packet.extend_from_slice(b"ok");
            assert_eq!(payload(&packet, &target), Some(&b"ok"[..]));
            for n in 0..=target.len() {
                assert!(payload(&packet[..n], &target).is_none())
            }
            for index in [0, 1, 2, 3, target.len() - 1] {
                let mut bad = packet.clone();
                bad[index] ^= 1;
                assert!(payload(&bad, &target).is_none())
            }
        }
        let mut other = prefix("other.example", 443).unwrap();
        other.push(1);
        assert!(payload(&other, &prefix("api.example", 443).unwrap()).is_none())
    }
}
