//! port-of: main/services/bot-computers/vnc-exposure.test.ts

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use aiden_bot_computers::vnc_exposure::{InterfaceAddress, vnc_reachable_beyond_loopback};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;

async fn listen(host: &str) -> (tokio::task::JoinHandle<()>, u16) {
    let listener = TcpListener::bind(format!("{host}:0")).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let _ = socket.write_all(b"RFB 003.008\n").await;
        }
    });
    (handle, port)
}

fn external_address() -> Option<IpAddr> {
    if_addrs::get_if_addrs()
        .ok()?
        .into_iter()
        .find(|iface| !iface.is_loopback() && iface.ip().is_ipv4())
        .map(|iface| iface.ip())
}

/// ts: a listener bound to every interface is reachable beyond loopback
#[tokio::test]
async fn a_listener_bound_to_every_interface_is_reachable_beyond_loopback() {
    let Some(addr) = external_address() else {
        return;
    };
    let ifaces = vec![
        InterfaceAddress { address: IpAddr::V4(Ipv4Addr::LOCALHOST), internal: true },
        InterfaceAddress { address: addr, internal: false },
    ];
    let (handle, port) = listen("0.0.0.0").await;
    let reachable = vnc_reachable_beyond_loopback(port, Some(&ifaces), Duration::from_millis(400)).await;
    handle.abort();
    assert!(reachable);
}

/// ts: a loopback-only listener is not, and internal interfaces are never tried
#[tokio::test]
async fn a_loopback_only_listener_is_not_and_internal_interfaces_are_never_tried() {
    let Some(addr) = external_address() else {
        return;
    };
    let loopback = vec![InterfaceAddress { address: IpAddr::V4(Ipv4Addr::LOCALHOST), internal: true }];
    let external = vec![
        InterfaceAddress { address: IpAddr::V4(Ipv4Addr::LOCALHOST), internal: true },
        InterfaceAddress { address: addr, internal: false },
    ];
    let (handle, port) = listen("127.0.0.1").await;
    assert!(!vnc_reachable_beyond_loopback(port, Some(&external), Duration::from_millis(400)).await);
    assert!(!vnc_reachable_beyond_loopback(port, Some(&loopback), Duration::from_millis(400)).await);
    assert!(!vnc_reachable_beyond_loopback(0, Some(&external), Duration::from_millis(400)).await);
    handle.abort();
}
