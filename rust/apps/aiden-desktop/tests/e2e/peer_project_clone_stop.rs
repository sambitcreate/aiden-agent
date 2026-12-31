//! Stop on a running project transfer (`PeerProjectCloneDialog`'s Stop →
//! `workspaces:peerCloneCancel`), through two real desktop apps on loopback.
//!
//! Mac A pairs with Mac B (`AIDEN_REMOTE_LOOPBACK_ONLY=1`), Mac B approves a projects folder for
//! paired devices, and Mac A's Git project names an HTTPS remote on 127.0.0.1 that accepts the
//! connection and never answers. Mac A offers "Add this project to another computer…" from the
//! machine menu, approves Mac B's folder and clones: Mac B's real `git clone` then hangs on that
//! remote until Stop. Stop cancels the transfer on Mac A, Mac B kills its `git` child (the
//! request's `aborted`), removes the half-cloned folder and saves no workspace. No fakes in the
//! app path; never the real network or Keychain.

use std::io::Read as _;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use aiden_core::Clock as _;
use aiden_core::SystemClock;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::remote_access::{
    PEER_ADD_DEVICE_BTN_KEY, PEER_SETUP_ADDRESS_KEY, PEER_SETUP_CODE_KEY, RemoteBeginPairingResult,
    RemotePairingTransport,
};

use crate::peers_remote_chat::slow_host::Stalled;

fn launch(workspace: &str) -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace(workspace)
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    let delta_ms = SystemClock::new().now_ms() - app.clock.now_ms();
    if delta_ms > 0 {
        app.clock.advance(delta_ms as u64);
    }
    app.finish_lm_studio_onboarding();
    app
}

fn wait_both(a: &mut AppHarness, b: &mut AppHarness, what: &str, pred: impl Fn(&AppHarness, &AppHarness) -> bool) {
    for _ in 0..3000 {
        a.pump();
        b.pump();
        if pred(a, b) {
            return;
        }
        aiden_e2e::pause(std::time::Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}\nMac A toasts: {:?}\nMac A tree: {}", a.state().toasts, a.h.tree());
}

/// An HTTPS remote that accepts every connection and never answers: `git clone` waits on it
/// until it is killed. Records each accepted connection so the test can see when it closes.
struct SilentRemote {
    port: u16,
    accepted: Arc<Mutex<Vec<TcpStream>>>,
}

impl SilentRemote {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let port = listener.local_addr().unwrap().port();
        let accepted: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
        let keep = Arc::clone(&accepted);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                keep.lock().unwrap().push(stream);
            }
        });
        Self { port, accepted }
    }

    fn connections(&self) -> usize {
        self.accepted.lock().unwrap().len()
    }

    /// Whether every accepted connection was closed by its client (a read sees end of stream).
    fn all_closed(&self) -> bool {
        let streams = self.accepted.lock().unwrap();
        !streams.is_empty()
            && streams.iter().all(|stream| {
                let mut probe = stream.try_clone().expect("clone stream");
                probe.set_nonblocking(true).ok();
                let mut buf = [0_u8; 512];
                loop {
                    match probe.read(&mut buf) {
                        Ok(0) => return true,
                        Ok(_) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return false,
                        Err(_) => return true,
                    }
                }
            })
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git").args(args).current_dir(dir).status().expect("git");
    assert!(status.success(), "git {args:?}");
}

/// Mac A pairs with Mac B through Settings → Connections → Control other devices → Enter setup
/// code, and waits for Mac B to be connected. Returns Mac B's host id.
fn pair(mac_a: &mut AppHarness, mac_b: &mut AppHarness) -> String {
    let (endpoint, manual_code) = {
        let mut out = (String::new(), String::new());
        mac_b.h.update(|state, _| {
            let runtime = &state.services.background.as_ref().expect("Mac B started").runtime;
            let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables on Mac B");
            out.0 = format!("https://127.0.0.1:{}/api/aiden/v1", enabled.status.lan_port);
            let RemoteBeginPairingResult::Bootstrap(bootstrap) =
                state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("pairing window")
            else {
                panic!("a loopback host always builds a bootstrap");
            };
            out.1 = bootstrap.manual_code;
        });
        out
    };
    mac_a.click_button("Settings");
    mac_a.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    mac_a.click_button("Connections");
    mac_a.click_role("tab", "Control other devices");
    mac_a.wait_until("No computers yet", |a| a.has_text("No computers yet"));
    mac_a.click_key(PEER_ADD_DEVICE_BTN_KEY);
    mac_a.click_button("Enter setup code");
    mac_a.fill(PEER_SETUP_ADDRESS_KEY, &endpoint);
    mac_a.fill(PEER_SETUP_CODE_KEY, &manual_code);
    mac_a.click_button("Pair");
    wait_both(mac_a, mac_b, "Mac A pairs with Mac B", |a, _| !a.state().peers.cached_hosts.is_empty());
    let host_id = mac_a.state().peers.cached_hosts[0].id.clone();
    if mac_a.button("Done").is_some() {
        mac_a.click_button("Done");
    }
    mac_a.click_button("Back to app");
    wait_both(mac_a, mac_b, "Mac B connected", |a, _| {
        a.state().peers.live_statuses().iter().any(|s| {
            s.host_id == host_id && matches!(s.state, aiden_peer::types::PeerSupervisorState::Connected { .. })
        })
    });
    mac_a.h.update(|s, _| s.peers.refresh_sync());
    host_id
}

fn snap(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    drop(std::fs::create_dir_all(&dir));
    for (mode, suffix) in [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")] {
        app.h.update(|s, _| {
            s.appearance.mode = mode;
            s.apply_appearance();
            s.sync();
        });
        app.advance_clock(400);
        app.pump();
        drop(app.h.snap_to(Path::new(&dir).join(format!("{name}-{suffix}.png"))));
    }
    app.h.update(|s, _| {
        s.appearance.mode = aiden_theme::AppearanceMode::Light;
        s.apply_appearance();
        s.sync();
    });
}

#[test]
fn stop_ends_a_running_project_transfer_on_the_other_computer() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let remote = SilentRemote::start();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");

    // Mac B approves a projects folder for paired devices (Settings → Remote Access folders).
    let projects = mac_b.root().join("Projects");
    std::fs::create_dir_all(&projects).unwrap();
    let home = mac_b.root().to_path_buf();
    mac_b.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("Mac B started").runtime;
        state.services.remote.add_approved_root(runtime, &projects, &home).expect("Mac B approves Projects");
    });
    let host_id = pair(&mut mac_a, &mut mac_b);

    // Mac A's Git project, whose remote is the silent loopback server.
    let widget = mac_a.root().join("widget");
    std::fs::create_dir_all(&widget).unwrap();
    git(&widget, &["init", "-q"]);
    git(&widget, &["remote", "add", "origin", &format!("https://127.0.0.1:{}/widget.git", remote.port)]);
    mac_a.h.update(|s, _| {
        let id = aiden_desktop::workspaces::create(s, "widget", Some(&widget)).expect("the folder workspace");
        s.reload_workspaces();
        aiden_feature_composer::ComposerHost::select_workspace(s, &id);
        s.sync();
    });
    mac_a.pump();

    // "Add this project to another computer…" from the machine menu.
    let trigger = mac_a.starting_with("button", "Runs on ").expect("the machine picker");
    let trigger = trigger.name().unwrap_or_default().to_owned();
    mac_a.click_role("button", &trigger);
    mac_a.wait_until("the machine menu", |a| a.role("menuitem", "Add this project to another computer…").is_some());
    // Mac B takes its time to list its folders: the dialog is there meanwhile.
    let stalled = Stalled::new(&mac_b);
    mac_a.click_role("menuitem", "Add this project to another computer…");
    mac_a.wait_until("the dialog", |a| a.role("dialog", "Add project to another computer").is_some());
    assert!(mac_a.role("button", "Projects").is_none(), "Mac B has not answered");
    drop(stalled);
    wait_both(&mut mac_a, &mut mac_b, "Mac B's approved folder", |a, _| {
        a.role("dialog", "Add project to another computer").is_some() && a.role("button", "Projects").is_some()
    });
    // The project's address is read next to the folders, so either can be there first.
    let address = format!("https://127.0.0.1:{}/widget.git", remote.port);
    mac_a.wait_until("the project's address", |a| a.has_text_containing(&address));
    let stalled = Stalled::new(&mac_b);
    mac_a.click_role("button", "Projects");
    let place =
        mac_a.state().peers.clone_dialog.as_ref().map(|dialog| (dialog.place.is_some(), dialog.folders_loading));
    assert_eq!(place, Some((true, true)), "the folder is open and its contents are on their way");
    drop(stalled);
    wait_both(&mut mac_a, &mut mac_b, "the folder is chosen", |a, _| !a.is_disabled("button", "Clone project"));
    mac_a.click_role("button", "Clone project");

    // Mac B's `git clone` is running against the silent remote; Mac A shows the transfer.
    wait_both(&mut mac_a, &mut mac_b, "Mac B's git clone reaches the remote", |_, _| remote.connections() > 0);
    assert!(mac_a.has_text("Cloning and copying selected files. This can take up to 90 seconds."));
    assert!(mac_a.button("Stop").is_some());
    assert!(mac_a.is_disabled("button", "Cloning project…"));
    assert!(projects.join("widget").exists() || remote.connections() > 0);
    snap(&mut mac_a, "peers-clone-transfer");

    // Stop cancels the transfer: Mac B kills `git`, removes the partial folder, saves nothing.
    mac_a.click_button("Stop");
    wait_both(&mut mac_a, &mut mac_b, "the dialog settles", |a, _| {
        a.role("button", "Clone project").is_some() && a.all("alert").iter().any(|n| n.name().is_some())
    });
    wait_both(&mut mac_a, &mut mac_b, "Mac B's git clone ended", |_, _| remote.all_closed());
    wait_both(&mut mac_a, &mut mac_b, "Mac B removed the partial clone", |_, _| !projects.join("widget").exists());
    let alert = mac_a.all("alert").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect::<Vec<_>>();
    assert_eq!(
        alert,
        vec![
            "The connection changed before the clone was confirmed. Check the paired computer's project list before trying again."
                .to_owned()
        ],
    );
    assert!(mac_a.role("dialog", "Add project to another computer").is_some(), "the dialog stays open");
    assert!(
        !mac_a.state().route().path().contains(&format!("/host/{host_id}/")),
        "a stopped transfer never opens a chat on the other computer"
    );
    let saved = mac_b.state().workspaces.iter().map(|w| w.name.clone()).collect::<Vec<_>>();
    assert!(!saved.iter().any(|name| name.starts_with("widget")), "Mac B saved no workspace: {saved:?}");
    snap(&mut mac_a, "peers-clone-stopped");

    mac_a.click_button("Cancel");
    mac_a.wait_until("the dialog closes", |a| a.role("dialog", "Add project to another computer").is_none());
}
