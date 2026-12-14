//! Local transport policy. Plugin code never supplies a file, proxy URL or socket address.
//! Driver handles and relay channels are per request, so hot reload cannot retarget them.
use super::*;
use reqwest::Url;
use std::net::{IpAddr, SocketAddr, UdpSocket as StdUdp};
use tokio::net::TcpStream;
use uuid::Uuid;

#[cfg(windows)]
#[path = "protocol_windows.rs"]
mod platform;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Tunnel {
    #[default]
    Auto,
    Socks5,
    ConnectUdp,
    Plugin,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Network {
    #[serde(skip_serializing_if = "is_auto")]
    pub(super) udp_tunnel: Tunnel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tunnel_plugin: Option<tunnel::plugin::Plugin>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) require_proxy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) driver: Option<Driver>,
}
fn is_auto(t: &Tunnel) -> bool {
    *t == Tunnel::Auto
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Driver {
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_provider: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    datagram_provider: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_protocol: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    datagram_protocol: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    service: Option<Service>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    name: String,
    sha256: String,
}

impl Network {
    pub(super) fn is_default(&self) -> bool {
        self == &Self::default()
    }
    fn plugin_udp(&self) -> bool {
        self.tunnel_plugin.as_ref().is_some_and(|p| p.datagram())
    }
    pub(super) fn validate(&self, transport: &str) -> R<()> {
        let datagrams = matches!(transport, "quic" | "quic-datagram");
        if !datagrams && self.udp_tunnel != Tunnel::Auto {
            return Err("UDP tunnel requires a QUIC transport".into());
        }
        if (self.udp_tunnel == Tunnel::Plugin) != self.tunnel_plugin.is_some() {
            return Err("custom UDP tunnel requires both udpTunnel=plugin and tunnelPlugin".into());
        }
        let Some(driver) = &self.driver else {
            return Ok(());
        };
        if *driver == Driver::default()
            || !matches!(transport, "websocket" | "tcp" | "quic" | "quic-datagram")
            || (!datagrams && driver.datagram_provider.is_some())
            || driver
                .stream_protocol
                .is_some_and(|p| p == 0 || p == 255 || driver.stream_provider.is_none())
            || driver
                .datagram_protocol
                .is_some_and(|p| p == 0 || p == 255 || driver.datagram_provider.is_none())
            || (matches!(self.udp_tunnel, Tunnel::Plugin | Tunnel::ConnectUdp)
                && !self.plugin_udp()
                && driver.datagram_provider.is_some())
            || (self.plugin_udp() && driver.stream_provider.is_some())
            || [driver.stream_provider, driver.datagram_provider]
                .into_iter()
                .flatten()
                .any(|id| id.is_nil())
        {
            return Err("invalid installed network driver selection".into());
        }
        if let Some(s) = &driver.service {
            if !(1..=96).contains(&s.name.len())
                || !s.name.as_bytes()[0].is_ascii_alphanumeric()
                || !s
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                || s.name.ends_with('.')
                || s.name.contains("..")
                || s.sha256.len() != 64
                || !s.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("driver requires a service identifier and SHA-256 pin".into());
            }
        }
        Ok(())
    }

    pub(super) fn proxy_kind(&self, proxy: Option<&str>) -> R<Option<Tunnel>> {
        let Some(raw) = proxy else {
            if self.require_proxy || self.udp_tunnel != Tunnel::Auto {
                return Err("protocol requires a configured proxy".into());
            }
            return Ok(None);
        };
        let url = Url::parse(raw).map_err(|_| "invalid proxy URL")?;
        let kind = match url.scheme() {
            "tunnel+tls" | "tunnel+udp" if self.udp_tunnel == Tunnel::Plugin => {
                self.tunnel_plugin
                    .as_ref()
                    .ok_or("missing UDP tunnel plugin")?
                    .check_proxy(&url)?;
                Tunnel::Plugin
            }
            "socks5" | "socks5h" => Tunnel::Socks5,
            "http" | "https" => Tunnel::ConnectUdp,
            _ => return Err("unsupported UDP proxy scheme".into()),
        };
        if self.udp_tunnel != Tunnel::Auto && self.udp_tunnel != kind {
            return Err("configured proxy does not match the required UDP tunnel".into());
        }
        Ok(Some(kind))
    }

    /// Preflight is read-only. No service starts or connections when inspecting or updating presets.
    pub(super) fn preflight(&self, url: &Url) -> R<()> {
        if let Some(driver) = &self.driver {
            #[cfg(windows)]
            platform::check_driver(driver, url, false)?;
            #[cfg(not(windows))]
            {
                let _ = (driver, url);
                return Err("selected Windows network driver unavailable on this platform".into());
            }
        }
        Ok(())
    }
    pub(super) fn check_route(&self, url: &Url, transport: &str, proxy: Option<&str>) -> R<()> {
        self.validate(transport)?;
        if let Some(raw) = proxy.filter(|_| self.udp_tunnel != Tunnel::Plugin) {
            let proxy = proxy::Proxy::parse(raw)?;
            if matches!(transport, "quic" | "quic-datagram")
                && matches!(proxy.url.scheme(), "http" | "https")
            {
                let (host, port) = super::transport::address(url)?;
                tunnel::masque::path(&proxy, host, port)?;
            } else if !matches!(proxy.url.path(), "" | "/") {
                return Err("this proxy does not take a path".into());
            }
        }
        if self.require_proxy && proxy.is_none() {
            return Err("protocol requires a configured proxy".into());
        }
        if matches!(transport, "quic" | "quic-datagram") {
            let tunnel = self.proxy_kind(proxy)?;
            if let Some(driver) = self.driver.as_ref() {
                if tunnel.is_none() && driver.stream_provider.is_some() {
                    return Err("QUIC stream provider requires a proxy connection".into());
                }
                if tunnel == Some(Tunnel::ConnectUdp) && driver.datagram_provider.is_some() {
                    return Err("selected UDP relay uses a stream only".into());
                }
            }
        }
        Ok(())
    }
    pub(super) async fn activate(&self, url: &Url, transport: &str, proxy: Option<&str>) -> R<()> {
        self.check_route(url, transport, proxy)?;
        if let Some(driver) = self.driver.clone() {
            let url = url.clone();
            #[cfg(windows)]
            tokio::task::spawn_blocking(move || platform::check_driver(&driver, &url, true))
                .await
                .map_err(|_| "driver activation worker stopped")??;
            #[cfg(not(windows))]
            {
                let _ = (driver, url);
                return Err("selected Windows network driver unavailable on this platform".into());
            }
        }
        Ok(())
    }
    pub(super) async fn connect(&self, peer: (&str, u16)) -> R<TcpStream> {
        let Some((id, protocol)) = self
            .driver
            .as_ref()
            .and_then(|d| Some((d.stream_provider?, d.stream_protocol)))
        else {
            return TcpStream::connect(peer)
                .await
                .map_err(|_| "stream connection failed".into());
        };
        #[cfg(windows)]
        {
            for addr in tokio::net::lookup_host(peer)
                .await
                .map_err(|_| "stream DNS failed")?
            {
                let Ok(socket) = platform::socket(id, addr.is_ipv6(), false, protocol) else {
                    continue;
                };
                let stream = tokio::net::TcpSocket::from_std_stream(socket.into());
                if let Ok(io) = stream.connect(addr).await {
                    return Ok(io);
                }
            }
        }
        #[cfg(not(windows))]
        let _ = (id, protocol);
        Err("selected stream provider could not connect".into())
    }
    pub(super) async fn connected_udp(&self, peer: (&str, u16)) -> R<tokio::net::UdpSocket> {
        for addr in tokio::net::lookup_host(peer)
            .await
            .map_err(|_| "UDP proxy DNS failed")?
        {
            let ip = if addr.is_ipv6() {
                IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
            } else {
                IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
            };
            let Ok(socket) = self.bind_udp(ip) else {
                continue;
            };
            let socket =
                tokio::net::UdpSocket::from_std(socket).map_err(|_| "UDP link unavailable")?;
            if socket.connect(addr).await.is_ok() {
                return Ok(socket);
            }
        }
        Err("cannot connect to UDP relay with the selected network driver".into())
    }
    pub(super) fn bind_udp(&self, ip: IpAddr) -> R<StdUdp> {
        let addr = SocketAddr::new(ip, 0);
        if let Some((id, protocol)) = self
            .driver
            .as_ref()
            .and_then(|d| Some((d.datagram_provider?, d.datagram_protocol)))
        {
            #[cfg(windows)]
            {
                let socket = platform::socket(id, ip.is_ipv6(), true, protocol)?;
                socket
                    .bind(&addr.into())
                    .map_err(|_| "driver UDP bind failed")?;
                return Ok(socket.into());
            }
            #[cfg(not(windows))]
            {
                let _ = (id, protocol);
                return Err("installed datagram provider unavailable".into());
            }
        }
        let s = StdUdp::bind(addr).map_err(|_| "UDP bind failed")?;
        s.set_nonblocking(true)
            .map_err(|_| "UDP nonblocking mode")?;
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_preset_network_rejects_unapproved_targets_and_wrong_proxy_kind() {
        for bad in [
            json!({"driver":{"path":"ignored.sys"}}),
            json!({"driver":{"service":{"name":"example","sha256":"abc","args":[]}}}),
            json!({"udpTunnel":"dynamic-library"}),
            json!({"proxy":"http://other.invalid"}),
            json!({"driver":{"streamProvider":"other.dll"}}),
        ] {
            assert!(serde_json::from_value::<Network>(bad).is_err())
        }
        for bad in ["../bad", "abc\\driver", "a..b", "a.sys -v", "example:", ""] {
            let net: Network = serde_json::from_value(
                json!({"driver":{"service":{"name":bad,"sha256":"a".repeat(64)}}}),
            )
            .unwrap();
            assert!(net.validate("quic").is_err());
        }
        let net: Network = serde_json::from_value(json!({"udpTunnel":"socks5"})).unwrap();
        assert!(net.validate("tcp").is_err());
        assert!(net.proxy_kind(None).is_err());
        assert!(net.proxy_kind(Some("http://proxy.test:8080")).is_err());
        assert_eq!(
            net.proxy_kind(Some("socks5h://proxy.test:1080")).unwrap(),
            Some(Tunnel::Socks5)
        );
        let required = Network {
            require_proxy: true,
            ..Default::default()
        };
        assert!(required.proxy_kind(None).is_err());
        assert_eq!(
            required.proxy_kind(Some("https://proxy.test")).unwrap(),
            Some(Tunnel::ConnectUdp)
        );
        assert_eq!(Network::default().proxy_kind(None).unwrap(), None);
    }
}
