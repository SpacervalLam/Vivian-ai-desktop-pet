//! Windows owns driver installation, code integrity and lifetime. Never accept an
//! image path, service arguments, a download URL or an elevation request from a preset.
use super::*;
use std::{
    fs::File,
    mem::size_of,
    os::windows::{fs::OpenOptionsExt, io::FromRawSocket},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::OnceLock,
};
use windows_sys::Win32::{
    Networking::WinSock as w,
    System::{Services as scm, SystemInformation::GetSystemDirectoryW},
};
use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};

fn catalog() -> R<Vec<w::WSAPROTOCOL_INFOW>> {
    // Retain one Winsock reference for the process, including sockets still held by old routes.
    static READY: OnceLock<bool> = OnceLock::new();
    if !*READY.get_or_init(|| {
        let mut data = w::WSADATA::default();
        // SAFETY: WSADATA is writable and stays alive for the duration of the call.
        unsafe { w::WSAStartup(0x0202, &mut data) == 0 }
    }) {
        return Err("Winsock unavailable".into());
    }
    let mut len = 0;
    // SAFETY: null protocol list requests every installed, visible transport.
    unsafe { w::WSAEnumProtocolsW(null(), null_mut(), &mut len) };
    for _ in 0..3 {
        if len == 0 || len > 4 * 1024 * 1024 {
            return Err("invalid Winsock catalog size".into());
        }
        let mut rows = vec![
            w::WSAPROTOCOL_INFOW::default();
            (len as usize).div_ceil(size_of::<w::WSAPROTOCOL_INFOW>())
        ];
        // SAFETY: the vector is aligned, initialized, and at least len bytes long.
        let count = unsafe { w::WSAEnumProtocolsW(null(), rows.as_mut_ptr(), &mut len) };
        if count >= 0 && count as usize <= rows.len() {
            rows.truncate(count as usize);
            return Ok(rows);
        }
        // SAFETY: no intervening Winsock operation. Retry only if the catalog grew.
        if unsafe { w::WSAGetLastError() } != w::WSAENOBUFS {
            break;
        }
    }
    Err("cannot enumerate installed Winsock transports".into())
}
fn identifier(row: &w::WSAPROTOCOL_INFOW) -> Uuid {
    let guid = row.ProviderId;
    Uuid::from_fields(guid.data1, guid.data2, guid.data3, &guid.data4)
}
fn matches_socket(row: &w::WSAPROTOCOL_INFOW, datagram: bool, protocol: Option<u8>) -> bool {
    let (ty, ip) = if datagram {
        (w::SOCK_DGRAM, w::IPPROTO_UDP)
    } else {
        (w::SOCK_STREAM, w::IPPROTO_TCP)
    };
    row.ProtocolChain.ChainLen == 1
        && row.iSocketType == ty
        && row.iProtocol == protocol.map_or(ip, i32::from)
        && [w::AF_INET as i32, w::AF_INET6 as i32].contains(&row.iAddressFamily)
}
pub(super) fn socket(
    id: Uuid,
    ipv6: bool,
    datagram: bool,
    protocol: Option<u8>,
) -> R<socket2::Socket> {
    let family = if ipv6 { w::AF_INET6 } else { w::AF_INET };
    let row = catalog()?
        .into_iter()
        .find(|r| {
            identifier(r) == id
                && r.iAddressFamily == family as i32
                && matches_socket(r, datagram, protocol)
        })
        .ok_or("requested Winsock provider is not installed for this address family")?;
    // SAFETY: pass a complete OS catalog record, not pointers or protocol data supplied by a plugin.
    let raw = unsafe {
        w::WSASocketW(
            row.iAddressFamily,
            row.iSocketType,
            row.iProtocol,
            &row,
            0,
            w::WSA_FLAG_OVERLAPPED | w::WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if raw == w::INVALID_SOCKET {
        return Err("failed to open the selected Winsock provider".into());
    }
    // SAFETY: the successful call above returned a new, owned SOCKET.
    let s = unsafe { socket2::Socket::from_raw_socket(raw as _) };
    s.set_nonblocking(true)
        .map_err(|_| "driver does not support nonblocking sockets")?;
    Ok(s)
}

struct Handle(scm::SC_HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: each wrapper owns one non-null handle returned by SCM.
        unsafe { scm::CloseServiceHandle(self.0) };
    }
}
impl Handle {
    fn from(raw: scm::SC_HANDLE) -> R<Self> {
        if raw.is_null() {
            return Err("installed driver service not found or access denied".into());
        }
        Ok(Self(raw))
    }
    fn status(&self) -> R<u32> {
        let mut status = scm::SERVICE_STATUS::default();
        // SAFETY: valid service handle, writable output.
        if unsafe { scm::QueryServiceStatus(self.0, &mut status) } == 0 {
            return Err("driver status unavailable".into());
        }
        Ok(status.dwCurrentState)
    }
    fn config(&self) -> R<String> {
        // QueryServiceConfigW documents an 8 KiB maximum. Use u64 storage for pointer alignment.
        let mut storage = [0u64; 1024];
        let mut needed = 0;
        let info = storage.as_mut_ptr().cast::<scm::QUERY_SERVICE_CONFIGW>();
        // SAFETY: the buffer is aligned for QUERY_SERVICE_CONFIGW and fully initialized.
        if unsafe { scm::QueryServiceConfigW(self.0, info, 8192, &mut needed) } == 0 {
            return Err("driver service configuration unavailable".into());
        }
        // SAFETY: a successful call initializes the fixed header.
        let config = unsafe { *info };
        if config.dwServiceType != scm::SERVICE_KERNEL_DRIVER
            || config.dwStartType != scm::SERVICE_DEMAND_START
        {
            return Err("only installed on-demand kernel drivers are accepted".into());
        }
        let offset = (config.lpBinaryPathName as usize).wrapping_sub(info as usize);
        if offset >= 8192 || offset % 2 != 0 {
            return Err("invalid SCM driver path".into());
        }
        // SAFETY: read only the in-buffer UTF-16 slice, never an unchecked external pointer.
        let units = unsafe { std::slice::from_raw_parts(storage.as_ptr().cast::<u16>(), 4096) };
        let path = &units[offset / 2..];
        let len = path
            .iter()
            .position(|c| *c == 0)
            .ok_or("unterminated driver path")?;
        String::from_utf16(&path[..len]).map_err(|_| "invalid SCM driver path".into())
    }
}

fn approved_image(path: &str, sys: &str) -> R<PathBuf> {
    let path = path.to_ascii_lowercase();
    let base = format!(r"{}\drivers\", sys.to_ascii_lowercase());
    let name = [
        r"\systemroot\system32\drivers\",
        r"system32\drivers\",
        r"%systemroot%\system32\drivers\",
        base.as_str(),
    ]
    .iter()
    .find_map(|prefix| path.strip_prefix(*prefix))
    .ok_or("driver outside system drivers directory")?;
    if !name.ends_with(".sys")
        || name.starts_with('.')
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
    {
        return Err("invalid installed driver file name".into());
    }
    Ok(PathBuf::from(sys).join("drivers").join(name))
}
fn pin_image(path: &str, pin: &str) -> R<File> {
    let mut sys = [0u16; 1024];
    // SAFETY: pass the actual capacity in UTF-16 units.
    let n = unsafe { GetSystemDirectoryW(sys.as_mut_ptr(), sys.len() as u32) } as usize;
    if n == 0 || n >= sys.len() {
        return Err("Windows system directory unavailable".into());
    }
    let system = String::from_utf16(&sys[..n]).map_err(|_| "invalid system directory")?;
    let path = approved_image(path, &system)?;
    // Deny write/delete sharing during verification and activation.
    let mut file = File::options()
        .read(true)
        .share_mode(1)
        .open(&path)
        .map_err(|_| "cannot pin driver image")?;
    let actual = path.canonicalize().map_err(|_| "invalid driver path")?;
    let parent = path
        .parent()
        .unwrap()
        .canonicalize()
        .map_err(|_| "invalid system driver directory")?;
    if actual.parent() != Some(parent.as_path())
        || !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 256 * 1024 * 1024)
    {
        return Err("invalid driver image".into());
    }
    let mut digest = Sha256::new();
    std::io::copy(&mut file, &mut digest).map_err(|_| "cannot hash driver image")?;
    if !format!("{:x}", digest.finalize()).eq_ignore_ascii_case(pin) {
        return Err("installed network driver SHA-256 mismatch".into());
    }
    Ok(file)
}

fn check_service(service: &Service, url: &Url, activate: bool) -> R<()> {
    // HKLM is provisioned by the local administrator separately from provider plugins.
    // Read only. The application never installs, reconfigures, stops or replaces a driver.
    let grant = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(format!(r"SOFTWARE\Vivian\NetworkDrivers\{}", service.name))
        .map_err(|_| "network driver has no local administrator grant")?;
    let approved: String = grant
        .get_value("Sha256")
        .map_err(|_| "missing driver hash grant")?;
    let origin: String = grant
        .get_value("Origin")
        .map_err(|_| "missing driver origin grant")?;
    if !approved.eq_ignore_ascii_case(&service.sha256)
        || url.scheme() != "https"
        || origin != url.origin().ascii_serialization()
    {
        return Err("network driver grant does not match endpoint or image".into());
    }
    let name: Vec<_> = service.name.encode_utf16().chain([0]).collect();
    // SAFETY: null parameters select the local active SCM database. No remote or write access.
    let manager =
        Handle::from(unsafe { scm::OpenSCManagerW(null(), null(), scm::SC_MANAGER_CONNECT) })?;
    let query = scm::SERVICE_QUERY_CONFIG | scm::SERVICE_QUERY_STATUS;
    let open = |access| {
        // SAFETY: the validated service identifier is a NUL-terminated local UTF-16 string.
        Handle::from(unsafe { scm::OpenServiceW(manager.0, name.as_ptr(), access) })
    };
    let svc = open(query)?;
    let path = svc.config()?;
    let _pinned = pin_image(&path, &approved)?;
    match svc.status()? {
        scm::SERVICE_RUNNING => return Ok(()),
        scm::SERVICE_STOPPED => (),
        _ => return Err("network driver is changing state".into()),
    }
    let svc = open(query | scm::SERVICE_START)?;
    if !activate {
        return Ok(());
    }
    if svc.config()? != path {
        return Err("network driver registration changed".into());
    }
    // SAFETY: use the existing, pinned and authorized service. No arguments or privilege changes.
    let started = unsafe { scm::StartServiceW(svc.0, 0, null()) };
    if svc.status()? != scm::SERVICE_RUNNING {
        return Err(if started == 0 {
            "Windows refused to start the approved network driver"
        } else {
            "network driver did not become ready"
        }
        .into());
    }
    Ok(())
}
pub(super) fn check_driver(driver: &Driver, url: &Url, activate: bool) -> R<()> {
    if driver.stream_provider.is_some() || driver.datagram_provider.is_some() {
        let rows = catalog()?;
        for (id, udp, protocol) in [
            (driver.stream_provider, false, driver.stream_protocol),
            (driver.datagram_provider, true, driver.datagram_protocol),
        ] {
            if let Some(id) = id {
                if !rows
                    .iter()
                    .any(|row| identifier(row) == id && matches_socket(row, udp, protocol))
                {
                    return Err("configured Windows network provider unavailable".into());
                }
            }
        }
    }
    if let Some(service) = &driver.service {
        check_service(service, url, activate)?
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn provider_preset_driver_matches_only_registered_transport_type_and_protocol() {
        let mut row = w::WSAPROTOCOL_INFOW::default();
        row.ProtocolChain.ChainLen = 1;
        row.iSocketType = w::SOCK_DGRAM;
        row.iAddressFamily = w::AF_INET6 as i32;
        row.iProtocol = 253;
        assert!(matches_socket(&row, true, Some(253)));
        assert!(!matches_socket(&row, true, None));
        assert!(!matches_socket(&row, false, Some(253)));
        row.iSocketType = w::SOCK_RAW;
        assert!(!matches_socket(&row, true, Some(253)));
        row.iSocketType = w::SOCK_DGRAM;
        row.ProtocolChain.ChainLen = 2;
        assert!(!matches_socket(&row, true, Some(253)));
    }
    #[test]
    fn provider_preset_driver_windows_rejects_non_system_images_and_unregistered_grants() {
        let sys = r"C:\Windows\System32";
        let valid = approved_image(r"\SystemRoot\System32\drivers\example.sys", sys).unwrap();
        assert!(valid.ends_with(r"drivers\example.sys"));
        for bad in [
            r"C:\Temp\driver.sys",
            r"\\server\driver.sys",
            r"C:\Windows\System32\drivers\..\other.sys",
            r"\SystemRoot\system32\drivers\abc.sys:xyz.sys",
            r"\SystemRoot\system32\drivers\sub\a.sys",
            r"System32\drivers\other.exe",
            r"System32\drivers\a.sys -arg",
        ] {
            assert!(approved_image(bad, sys).is_err(), "{bad}")
        }
        let driver = Driver {
            service: Some(Service {
                name: format!("test-{}", Uuid::new_v4()),
                sha256: "0".repeat(64),
            }),
            ..Default::default()
        };
        let error =
            check_driver(&driver, &Url::parse("https://test.invalid").unwrap(), false).unwrap_err();
        assert!(error.contains("grant"));
    }
    #[tokio::test]
    async fn provider_preset_driver_windows_selects_installed_stream_and_datagram_providers() {
        let rows = catalog().unwrap();
        let find = |udp| {
            identifier(
                rows.iter()
                    .find(|row| {
                        matches_socket(row, udp, None) && row.iAddressFamily == w::AF_INET as i32
                    })
                    .expect("Windows IP transport"),
            )
        };
        let mut net = Network {
            driver: Some(Driver {
                stream_provider: Some(find(false)),
                datagram_provider: Some(find(true)),
                stream_protocol: Some(6),
                datagram_protocol: Some(17),
                ..Default::default()
            }),
            ..Default::default()
        };
        let url = Url::parse("https://test.invalid").unwrap();
        net.preflight(&url).unwrap();
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut socket = net
            .connect(("127.0.0.1", server.local_addr().unwrap().port()))
            .await
            .unwrap();
        let (mut peer, _) = server.accept().await.unwrap();
        socket.write_all(b"t").await.unwrap();
        assert_eq!(peer.read_u8().await.unwrap(), b't');
        let udp =
            tokio::net::UdpSocket::from_std(net.bind_udp("127.0.0.1".parse().unwrap()).unwrap())
                .unwrap();
        let remote = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        udp.send_to(b"u", remote.local_addr().unwrap())
            .await
            .unwrap();
        let mut buf = [0; 1];
        remote.recv_from(&mut buf).await.unwrap();
        assert_eq!(buf, *b"u");
        net.driver.as_mut().unwrap().stream_provider = Some(Uuid::new_v4());
        assert!(net.preflight(&url).is_err());
        assert!(net
            .connect(("127.0.0.1", server.local_addr().unwrap().port()))
            .await
            .is_err());
    }
}
