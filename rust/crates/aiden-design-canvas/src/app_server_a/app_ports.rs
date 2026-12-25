//! Picks the loopback port a design app's dev server runs on (`app-ports.ts`).

use std::future::Future;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::time::Duration;

use tokio::net::TcpStream;

const CONNECT_WAIT_MS: u64 = 250;

fn is_free_connect_error(err: &std::io::Error) -> bool {
    if matches!(err.kind(), ErrorKind::ConnectionRefused | ErrorKind::AddrNotAvailable | ErrorKind::NetworkUnreachable)
    {
        return true;
    }
    if let Some(raw) = err.raw_os_error() {
        // EAFNOSUPPORT (47 on macOS/BSD, 97 on Linux), EADDRNOTAVAIL (49/99), ENETUNREACH (51/101), ECONNREFUSED (61/111).
        if matches!(raw, 47 | 49 | 51 | 61 | 97 | 99 | 101 | 111) {
            return true;
        }
    }
    false
}

/// Whether a connect to `addr` finds a listener; a refusal or an unreachable address means none.
async fn answers(addr: SocketAddr) -> bool {
    match tokio::time::timeout(Duration::from_millis(CONNECT_WAIT_MS), TcpStream::connect(addr)).await {
        Ok(Ok(_stream)) => true,
        Ok(Err(err)) => !is_free_connect_error(&err),
        // No refusal in time is not proof the port is free.
        Err(_elapsed) => true,
    }
}

async fn listen_once(ip: std::net::IpAddr, port: u16) -> Option<u16> {
    let listener = aiden_core::spawn_lock::bind_nonblocking(SocketAddr::new(ip, port)).ok()?;
    let bound = listener.local_addr().ok()?.port();
    drop(listener);
    Some(bound)
}

/// Free means nothing answers a connect to `127.0.0.1:<p>` or `[::1]:<p>` within 250 ms
/// and a test listen on `127.0.0.1:<p>` succeeds.
pub async fn default_port_probe(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let v4_addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port);
    let v6_addr = SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port);
    let (v4, v6) = tokio::join!(answers(v4_addr), answers(v6_addr));
    if v4 || v6 {
        return false;
    }
    listen_once(Ipv4Addr::LOCALHOST.into(), port).await == Some(port)
}

/// A port the OS hands out for `127.0.0.1:0`.
pub async fn default_os_port() -> Result<u16, String> {
    listen_once(Ipv4Addr::LOCALHOST.into(), 0)
        .await
        .filter(|&port| port > 0)
        .ok_or_else(|| "No free loopback port was found.".to_owned())
}

/// Injectable port-probing hooks for [`choose_app_port_with`].
pub type PortProbeFn = Box<dyn Fn(u16) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;
/// Injectable OS-port hook for [`choose_app_port_with`].
pub type OsPortFn = Box<dyn Fn() -> Pin<Box<dyn Future<Output = Result<u16, String>> + Send>> + Send + Sync>;

/// Input to [`choose_app_port`].
pub struct ChooseAppPortInput {
    /// Previously recorded sticky port, if any.
    pub sticky: Option<u16>,
    /// Framework default port.
    pub fallback: u16,
    /// Optional custom probe (defaults to [`default_port_probe`]).
    pub probe: Option<PortProbeFn>,
    /// Optional custom OS port allocator (defaults to [`default_os_port`]).
    pub os_port: Option<OsPortFn>,
}

/// Picks a free loopback port: `sticky`, else `fallback`, else an OS ephemeral port.
pub async fn choose_app_port(input: ChooseAppPortInput) -> Result<u16, String> {
    let probe = async |port: u16| -> bool {
        match &input.probe {
            Some(f) => f(port).await,
            None => default_port_probe(port).await,
        }
    };
    let os_port = async || -> Result<u16, String> {
        match &input.os_port {
            Some(f) => f().await,
            None => default_os_port().await,
        }
    };
    for candidate in [input.sticky, Some(input.fallback)].into_iter().flatten() {
        if probe(candidate).await {
            return Ok(candidate);
        }
    }
    // An OS port is free by construction, but another process may still hold it on [::1].
    for _ in 0..5 {
        let port = os_port().await?;
        if probe(port).await {
            return Ok(port);
        }
    }
    os_port().await
}
