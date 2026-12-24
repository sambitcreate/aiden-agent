//! The macOS close-on-exec race (R-C-mcp-oauth finding 11): a listener created with plain
//! `socket()` gets `FD_CLOEXEC` only afterwards, so a child spawned on another thread in that
//! window inherits the OAuth loopback port. Production serializes listener creation and every
//! child spawn through `aiden_core::spawn_lock`.

use std::net::TcpListener;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_mcp_oauth::loopback::{
    LoopbackCallback, McpOAuthLoopback, McpOAuthLoopbackOptions, start_mcp_oauth_loopback,
};
use aiden_mcp_oauth::session::CallbackResult;
use aiden_mcp_oauth::signal::AbortSignal;

struct NeverCalled;

impl LoopbackCallback for NeverCalled {
    fn callback(&self, _url: &url::Url) -> Result<CallbackResult, String> {
        Err("no callback expected".to_owned())
    }
}

fn listener_on_free_port() -> (McpOAuthLoopback, u16) {
    let listener = start_mcp_oauth_loopback(McpOAuthLoopbackOptions {
        port: 0,
        redirect_uri: "http://127.0.0.1:0/callback".to_owned(),
        label: "Socket inheritance test".to_owned(),
        timeout: Duration::from_secs(10),
        state: "unused".to_owned(),
        authorization: Arc::new(NeverCalled),
        signal: Some(AbortSignal::new()),
        host: "127.0.0.1".to_owned(),
        render_page: None,
    })
    .expect("loopback listener");
    let port = url::Url::parse(listener.redirect_uri()).expect("redirect URL").port().expect("bound port");
    (listener, port)
}

/// A long-lived child (`sh` execs `sleep`) spawned through the production helper.
fn long_lived_child() -> std::process::Child {
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", "sleep 30"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null());
    aiden_core::spawn_lock::spawn(&mut command).expect("spawn child")
}

#[test]
fn a_spawn_waits_for_a_listener_that_has_not_got_close_on_exec_yet() {
    // Ordering oracle: the spawn helper must not run while listener creation holds the lock. The
    // holder waits until the spawner is about to call the helper, so the interleaving is forced.
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let (started_tx, started_rx) = channel();
    let (attempting_tx, attempting_rx) = channel();
    let holder = {
        let order = Arc::clone(&order);
        std::thread::spawn(move || {
            aiden_core::spawn_lock::with_spawn_lock(|| {
                order.lock().unwrap_or_else(PoisonError::into_inner).push("socket");
                started_tx.send(()).expect("signal the lock holder");
                attempting_rx.recv_timeout(Duration::from_secs(10)).expect("the spawner is ready");
                order.lock().unwrap_or_else(PoisonError::into_inner).push("close-on-exec");
            });
        })
    };
    started_rx.recv_timeout(Duration::from_secs(10)).expect("the holder took the lock");
    attempting_tx.send(()).expect("signal the holder");
    let mut command = std::process::Command::new("/bin/true");
    aiden_core::spawn_lock::with_spawn_lock(|| {
        order.lock().unwrap_or_else(PoisonError::into_inner).push("spawn");
        drop(command.spawn())
    });
    holder.join().expect("the holder finishes");
    assert_eq!(
        order.lock().unwrap_or_else(PoisonError::into_inner).as_slice(),
        ["socket", "close-on-exec", "spawn"],
        "a child spawn never runs in the listener's socket()/FD_CLOEXEC window"
    );
}

#[test]
fn a_spawned_child_does_not_hold_the_sign_in_listener_port() {
    let _serial = crate::support::sockets_and_spawns();
    let (listener, port) = listener_on_free_port();
    let mut child = long_lived_child();
    // The listener closes while the child is alive: if the child had inherited the socket the
    // port would stay bound in the child's descriptor table, not in ours.
    listener.close();
    let rebound = TcpListener::bind(("127.0.0.1", port)).is_ok();
    drop(child.kill());
    drop(child.wait());
    assert!(rebound, "the spawned child must not keep the OAuth callback port bound");
}
