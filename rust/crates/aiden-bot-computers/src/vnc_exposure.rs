//! Non-loopback VNC exposure check (`main/services/bot-computers/vnc-exposure.ts`).

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::net::TcpStream;

/// One network interface address for [`vnc_reachable_beyond_loopback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceAddress {
    pub address: IpAddr,
    pub internal: bool,
}

fn system_interfaces() -> Vec<InterfaceAddress> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .map(|iface| InterfaceAddress { address: iface.ip(), internal: iface.is_loopback() })
        .collect()
}

fn is_ipv6_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
        IpAddr::V4(_) => false,
    }
}

/// Whether a VNC port answers on any non-loopback interface address (`vncReachableBeyondLoopback`).
pub async fn vnc_reachable_beyond_loopback(
    port: u16,
    interfaces: Option<&[InterfaceAddress]>,
    timeout: Duration,
) -> bool {
    if port == 0 {
        return false;
    }
    let owned;
    let list = match interfaces {
        Some(slice) => slice,
        None => {
            owned = system_interfaces();
            &owned
        }
    };
    let targets: Vec<SocketAddr> = list
        .iter()
        .filter(|e| !e.internal && !is_ipv6_link_local(e.address))
        .map(|e| SocketAddr::new(e.address, port))
        .collect();
    if targets.is_empty() {
        return false;
    }
    let mut handles = Vec::with_capacity(targets.len());
    for addr in targets {
        handles.push(tokio::spawn(async move {
            matches!(tokio::time::timeout(timeout, TcpStream::connect(addr)).await, Ok(Ok(_)))
        }));
    }
    for handle in handles {
        if matches!(handle.await, Ok(true)) {
            return true;
        }
    }
    false
}
