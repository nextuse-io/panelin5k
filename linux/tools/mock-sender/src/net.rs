// SPDX-License-Identifier: GPL-3.0-only
//! Connection setup: scoped IPv6 link-local, SO_BINDTODEVICE, socket options (PROTOCOL.md §1, §3).
use socket2::{Domain, Protocol, SockAddr, Socket, TcpKeepalive, Type};
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6, TcpStream};
use std::time::Duration;

/// Parse `host` or `host%iface` (e.g. `fe80::1%thunderbolt0`); `iface` can also come separately.
pub fn resolve(host: &str, port: u16, iface: Option<&str>) -> io::Result<SocketAddr> {
    let (h, scope) = match host.split_once('%') {
        Some((h, s)) => (h, Some(s)),
        None => (host, iface),
    };
    let ip: IpAddr = h.trim_matches(|c| c == '[' || c == ']').parse()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("bad address {h}: {e}")))?;
    Ok(match ip {
        IpAddr::V6(v6) => {
            let scope_id = match scope {
                Some(s) => if_index(s)?,
                None if is_link_local(&v6) => return Err(io::Error::new(io::ErrorKind::InvalidInput, "link-local address needs %iface or --iface")),
                None => 0,
            };
            SocketAddr::V6(SocketAddrV6::new(v6, port, 0, scope_id))
        }
        v4 => SocketAddr::new(v4, port),
    })
}

fn is_link_local(a: &Ipv6Addr) -> bool { (a.segments()[0] & 0xffc0) == 0xfe80 }

pub fn if_index(name: &str) -> io::Result<u32> {
    if let Ok(n) = name.parse::<u32>() { return Ok(n); }
    let c = std::ffi::CString::new(name).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad iface"))?;
    let i = unsafe { libc::if_nametoindex(c.as_ptr()) };
    if i == 0 { Err(io::Error::new(io::ErrorKind::NotFound, format!("no such interface {name}"))) } else { Ok(i) }
}

/// Connect with the protocol's socket options. `video` raises the buffers to 8 MiB.
pub fn connect(addr: SocketAddr, iface: Option<&str>, video: bool) -> io::Result<TcpStream> {
    let s = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    if let Some(i) = iface {
        // Best effort: unprivileged since Linux 5.7; the scope id already pins link-local routes.
        let _ = s.bind_device(Some(i.as_bytes()));
    }
    s.set_nodelay(true)?;
    if video {
        s.set_send_buffer_size(8 << 20)?;
        s.set_recv_buffer_size(8 << 20)?;
    }
    s.set_tcp_keepalive(&TcpKeepalive::new().with_time(Duration::from_secs(2)).with_interval(Duration::from_secs(1)).with_retries(3))?;
    s.connect_timeout(&SockAddr::from(addr), Duration::from_secs(3))?;
    Ok(s.into())
}

pub fn with_port(a: SocketAddr, port: u16) -> SocketAddr {
    match a {
        SocketAddr::V6(v) => SocketAddr::V6(SocketAddrV6::new(*v.ip(), port, 0, v.scope_id())),
        SocketAddr::V4(v) => SocketAddr::new(IpAddr::V4(*v.ip()), port),
    }
}
