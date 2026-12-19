//! port-of: main/services/loopback-ports.test.ts
//!
//! Ports are `u16`, so the TS cases for 70 000 and 1.5 cannot be written; `0` still can.

use std::net::TcpListener;

use aiden_core::loopback_ports::{
    LoopbackPorts, aiden_loopback_ports, register_listening_port, register_loopback_url_port,
};

/// ts: ports are added, held per holder, and removed
#[test]
fn ports_are_added_held_per_holder_and_removed() {
    let ports = LoopbackPorts::default();
    ports.add(5000);
    ports.add(5000);
    ports.add(6000);
    let mut held = ports.ports();
    held.sort_unstable();
    assert_eq!(held, [5000, 6000]);
    ports.delete(5000);
    assert!(ports.has(5000), "a second holder keeps it");
    ports.delete(5000);
    assert!(!ports.has(5000));
    ports.add(0);
    assert_eq!(ports.ports(), [6000]);
}

/// ts: registerListeningPort registers a listening server's port until it is removed
#[test]
fn register_listening_port_registers_a_listening_server_s_port_until_it_is_removed() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let registration = register_listening_port(port);
    assert!(aiden_loopback_ports().has(port));
    drop(registration);
    assert!(!aiden_loopback_ports().has(port));
    // A server that never bound has no port to register.
    drop(register_listening_port(0));
    assert!(!aiden_loopback_ports().has(0));
}

/// ts: an updater feed URL on loopback registers its port, and nothing else does
#[test]
fn an_updater_feed_url_on_loopback_registers_its_port_and_nothing_else_does() {
    let registration = register_loopback_url_port("http://127.0.0.1:61234");
    assert!(aiden_loopback_ports().has(61_234));
    drop(registration);
    assert!(!aiden_loopback_ports().has(61_234));

    for feed in [
        "https://updates.example.com/feed",
        "http://10.0.0.2:61235",
        "http://127.0.0.1",
        "http://127.0.0.1:80",
        "not a url",
        "",
    ] {
        assert!(register_loopback_url_port(feed).is_none(), "{feed:?}");
    }
}

/// ts: an updater feed on localhost or [::1] registers too
#[test]
fn an_updater_feed_on_localhost_or_1_registers_too() {
    let registrations =
        [register_loopback_url_port("http://localhost:61236/"), register_loopback_url_port("http://[::1]:61237/")];
    assert!(aiden_loopback_ports().has(61_236));
    assert!(aiden_loopback_ports().has(61_237));
    drop(registrations);
    assert!(!aiden_loopback_ports().has(61_236));
    assert!(!aiden_loopback_ports().has(61_237));
}
