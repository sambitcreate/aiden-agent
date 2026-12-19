//! port-of: main/services/design-canvas/app-server/app-ports.test.ts

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use aiden_core::{Clock, SystemClock};
use aiden_design_canvas::app_server_a::app_ports::{ChooseAppPortInput, choose_app_port, default_port_probe};
use tokio::net::TcpListener;

async fn listen(ip: IpAddr, port: u16) -> std::io::Result<(TcpListener, u16)> {
    let listener = TcpListener::bind(SocketAddr::new(ip, port)).await?;
    let bound = listener.local_addr()?.port();
    Ok((listener, bound))
}

async fn free_port() -> u16 {
    let (listener, port) = listen(IpAddr::V4(Ipv4Addr::LOCALHOST), 0).await.unwrap();
    drop(listener);
    port
}

async fn has_ipv6_loopback() -> bool {
    match listen(IpAddr::V6(Ipv6Addr::LOCALHOST), 0).await {
        Ok((listener, _)) => {
            drop(listener);
            true
        }
        Err(_) => false,
    }
}

/// ts: the sticky port is used when free
#[tokio::test]
async fn the_sticky_port_is_used_when_free() {
    let _guard = crate::port_test_guard().await;
    let sticky = free_port().await;
    let chosen = choose_app_port(ChooseAppPortInput { sticky: Some(sticky), fallback: 1, probe: None, os_port: None })
        .await
        .unwrap();
    assert_eq!(chosen, sticky);
}

/// ts: a sticky port in use falls back to the framework default, then to an OS port
#[tokio::test]
async fn a_sticky_port_in_use_falls_back_to_the_framework_default_then_to_an_os_port() {
    let _guard = crate::port_test_guard().await;
    let (taken_listener, taken_port) = listen(IpAddr::V4(Ipv4Addr::LOCALHOST), 0).await.unwrap();
    let fallback = free_port().await;
    assert_eq!(
        choose_app_port(ChooseAppPortInput { sticky: Some(taken_port), fallback, probe: None, os_port: None })
            .await
            .unwrap(),
        fallback
    );
    let (also_listener, also_port) = listen(IpAddr::V4(Ipv4Addr::LOCALHOST), 0).await.unwrap();
    let chosen = choose_app_port(ChooseAppPortInput {
        sticky: Some(taken_port),
        fallback: also_port,
        probe: None,
        os_port: None,
    })
    .await
    .unwrap();
    assert_ne!(chosen, taken_port);
    assert_ne!(chosen, also_port);
    assert!(chosen > 0);
    assert!(default_port_probe(chosen).await);
    drop(also_listener);
    drop(taken_listener);
}

/// ts: a port held on the wildcard address counts as in use
#[tokio::test]
async fn a_port_held_on_the_wildcard_address_counts_as_in_use() {
    let _guard = crate::port_test_guard().await;
    let (wildcard, port) = listen(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0).await.unwrap();
    assert!(!default_port_probe(port).await);
    let chosen =
        choose_app_port(ChooseAppPortInput { sticky: None, fallback: port, probe: None, os_port: None }).await.unwrap();
    assert_ne!(chosen, port);
    drop(wildcard);
}

/// ts: a port held on ::1 only counts as in use
#[tokio::test]
async fn a_port_held_on_ipv6_loopback_only_counts_as_in_use() {
    let _guard = crate::port_test_guard().await;
    if !has_ipv6_loopback().await {
        return;
    }
    let (v6, port) = listen(IpAddr::V6(Ipv6Addr::LOCALHOST), 0).await.unwrap();
    assert!(!default_port_probe(port).await);
    drop(v6);
}

/// ts: the probe finishes within a second when nothing answers
#[tokio::test]
async fn the_probe_finishes_within_a_second_when_nothing_answers() {
    let _guard = crate::port_test_guard().await;
    let port = free_port().await;
    let clock = SystemClock::new();
    let started = clock.monotonic();
    assert!(default_port_probe(port).await);
    let elapsed_ms = (clock.monotonic() - started).as_millis();
    assert!(elapsed_ms < 1_000, "{elapsed_ms} ms");
}
