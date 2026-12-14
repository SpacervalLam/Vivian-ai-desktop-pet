//! Proxy endpoints and credentials are taken exclusively from the local application.
use super::network::Network;
use super::transport::{address, secure, Socket};
use super::*;
use reqwest::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(super) struct Proxy {
    pub(super) url: Url,
    pub(super) user: String,
    pub(super) password: String,
}
impl Proxy {
    pub(super) fn parse(raw: &str) -> R<Self> {
        if raw.len() > 4096 || raw.chars().any(char::is_control) {
            return Err("invalid proxy URL".into());
        }
        let url = Url::parse(raw).map_err(|_| "invalid proxy URL")?;
        if !matches!(url.scheme(), "socks5" | "socks5h" | "http" | "https")
            || url.host().is_none()
            || url.port() == Some(0)
            || url.query().is_some()
            || url.fragment().is_some()
            || url.host_str().is_some_and(|h| h.contains('%'))
        {
            return Err("unsupported proxy endpoint".into());
        }
        let decode = |s: &str| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8()
                .map(|v| v.into_owned())
                .map_err(|_| "invalid proxy credentials")
        };
        let user = decode(url.username())?;
        let password = decode(url.password().unwrap_or_default())?;
        let socks = matches!(url.scheme(), "socks5" | "socks5h");
        if user.len() > 255
            || password.len() > 255
            || user.is_empty() && !password.is_empty()
            || (socks && !user.is_empty() && password.is_empty())
            || (!socks && user.contains(':'))
            || user.chars().chain(password.chars()).any(char::is_control)
        {
            return Err("invalid proxy credential length".into());
        }
        Ok(Self {
            url,
            user,
            password,
        })
    }
    pub(super) fn peer(&self) -> (&str, u16) {
        (
            self.url.host_str().unwrap().trim_matches(['[', ']']),
            self.url.port_or_known_default().unwrap_or(1080),
        )
    }
    pub(super) fn authorization(&self) -> Option<String> {
        (!self.user.is_empty()).then(|| {
            format!(
                "Basic {}",
                STANDARD.encode(format!("{}:{}", self.user, self.password))
            )
        })
    }
    pub(super) fn basic(&self) -> String {
        self.authorization()
            .map(|value| format!("Proxy-Authorization: {value}\r\n"))
            .unwrap_or_default()
    }
    pub(super) async fn http_socket(&self, net: &Network) -> R<Socket> {
        let peer = self.peer();
        let socket: Socket = Box::new(net.connect(peer).await?);
        if self.url.scheme() == "https" {
            secure(socket, peer.0, "").await
        } else {
            Ok(socket)
        }
    }
}

/// Read exactly through the end of the header. The peer may have already written
/// WebSocket, TLS, or capsule bytes in the same packet.
pub(super) async fn accept(socket: &mut Socket, udp: bool) -> R<()> {
    let mut data = Vec::with_capacity(512);
    while data.len() < 16384 {
        data.push(
            socket
                .read_u8()
                .await
                .map_err(|_| "truncated proxy response")?,
        );
        if !data.ends_with(b"\r\n\r\n") {
            continue;
        }
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut response = httparse::Response::new(&mut headers);
        if !response.parse(&data).is_ok_and(|s| s.is_complete()) {
            return Err("invalid proxy response".into());
        }
        if !udp {
            return match response.code {
                Some(200..=299) => Ok(()),
                _ => Err("proxy refused CONNECT".into()),
            };
        }
        let values = |name: &str| {
            response
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case(name))
                .filter_map(|h| std::str::from_utf8(h.value).ok())
                .map(str::trim)
                .collect::<Vec<_>>()
        };
        let upgrade = values("upgrade");
        let capsule = values("capsule-protocol");
        if response.version != Some(1)
            || response.code != Some(101)
            || !values("connection")
                .iter()
                .flat_map(|v| v.split(','))
                .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
            || upgrade.len() != 1
            || !upgrade[0].eq_ignore_ascii_case("connect-udp")
            || (!capsule.is_empty() && capsule != ["?1"])
        {
            return Err("proxy refused CONNECT-UDP upgrade".into());
        }
        return Ok(());
    }
    Err("proxy header limit".into())
}

pub(super) async fn dial(url: &Url, proxy: Option<&str>, net: &Network) -> R<Socket> {
    let target = address(url)?;
    let Some(raw) = proxy else {
        return Ok(Box::new(net.connect(target).await?));
    };
    let proxy = Proxy::parse(raw)?;
    if matches!(proxy.url.scheme(), "socks5" | "socks5h") {
        use tokio_socks::tcp::Socks5Stream;
        let io = net.connect(proxy.peer()).await?;
        let sock = if proxy.user.is_empty() {
            Socks5Stream::connect_with_socket(io, target).await
        } else {
            Socks5Stream::connect_with_password_and_socket(io, target, &proxy.user, &proxy.password)
                .await
        };
        return Ok(Box::new(
            sock.map_err(|_| "SOCKS5 tunnel failed")?.into_inner(),
        ));
    }
    let mut socket = proxy.http_socket(net).await?;
    let authority = format!("{}:{}", url.host_str().unwrap(), target.1);
    let auth = proxy.basic();
    socket
        .write_all(
            format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n{auth}\r\n").as_bytes(),
        )
        .await
        .map_err(|_| "proxy CONNECT failed")?;
    accept(&mut socket, false).await?;
    Ok(socket)
}
