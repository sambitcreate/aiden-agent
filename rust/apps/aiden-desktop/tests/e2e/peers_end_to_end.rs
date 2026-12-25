//! Real two-loopback-host desktop E2E: pairs the desktop app (`AppHarness`) against a second
//! live loopback `DesktopRemoteHost` TLS listener via Settings → Connections → Control other
//! devices, verifies the sidebar host chip/status, navigates `/host/<id>/new` and
//! `/host/<id>/chat/<id>`, and forgets the paired computer cleanly.

use std::path::Path;
use std::sync::Arc;

use aiden_core::{Clock as _, Platform, SystemClock};
use aiden_desktop::remote_access::{DesktopRemoteConfig, DesktopRemoteHost};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::remote_access::{
    PEER_ADD_DEVICE_BTN_KEY, PEER_SETUP_ADDRESS_KEY, PEER_SETUP_CODE_KEY, RemoteBeginPairingResult,
    RemotePairingTransport,
};
use aiden_profile::RuntimeProfileId;
use aiden_shell_core::route::Route;
use aiden_testkit::TempRoot;

fn snap_both_themes(app: &mut AppHarness, stem: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else {
        return;
    };
    drop(std::fs::create_dir_all(&dir));
    for (mode, suffix) in [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")] {
        app.h.update(|s, _| {
            s.appearance.mode = mode;
            s.apply_appearance();
        });
        app.advance_clock(400);
        app.pump();
        drop(app.h.snap_to(Path::new(&dir).join(format!("{stem}-{suffix}.png"))));
    }
    app.h.update(|s, _| {
        s.appearance.mode = aiden_theme::AppearanceMode::Light;
        s.apply_appearance();
    });
    app.pump();
}

#[test]
fn desktop_pairs_with_second_loopback_host_and_opens_remote_routes() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();

    // 1. Launch the desktop app (Mac A) and align its FakeClock to wall clock so
    // real rustls TLS cert validity (checked against wall clock) matches both hosts' pairing windows.
    let mut app = AppHarness::launch(
        Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    let delta_ms = SystemClock::new().now_ms() - app.clock.now_ms();
    if delta_ms > 0 {
        app.clock.advance(delta_ms as u64);
    }
    app.finish_lm_studio_onboarding();

    // 2. Start a real second Aiden host on loopback HTTPS with an active setup code.
    let remote_root = TempRoot::new();
    let host_rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("host rt");
    let host_b = Arc::new(DesktopRemoteHost::new(DesktopRemoteConfig {
        user_data: remote_root.path().to_path_buf(),
        app_version: "0.1.0".into(),
        platform: Platform::current(),
        clock: app.h.state().env.clock.clone(),
        profile: RuntimeProfileId::Development,
        loopback_only: true,
        diagnostics: None,
    }));
    let _ = host_b.set_enabled(&host_rt, true).expect("enable host B");
    let snap_b = host_b.snapshot(Some(&host_rt));
    assert!(snap_b.status.running, "host B listener must be running");
    let endpoint_b = format!("https://127.0.0.1:{}/api/aiden/v1", snap_b.status.lan_port);
    let pairing = host_b.begin_pairing(&host_rt, RemotePairingTransport::Lan).expect("begin pairing on host B");
    let manual_code = match pairing {
        RemoteBeginPairingResult::Bootstrap(b) => b.manual_code,
        other => panic!("expected Bootstrap pairing result, got {other:?}"),
    };

    // Pair with host B via Settings → Control other devices.

    app.click_button("Settings");
    app.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Connections");
    app.wait_until("Control other devices tab", |a| a.role("tab", "Control other devices").is_some());
    app.click_role("tab", "Control other devices");
    app.wait_until("No computers yet", |a| a.has_text("No computers yet"));

    app.click_key(PEER_ADD_DEVICE_BTN_KEY);
    app.wait_until("Enter setup code", |a| a.button("Enter setup code").is_some());
    app.click_button("Enter setup code");
    app.wait_until("setup form", |a| a.h.by_key(PEER_SETUP_ADDRESS_KEY).is_some());
    app.fill(PEER_SETUP_ADDRESS_KEY, &endpoint_b);
    app.fill(PEER_SETUP_CODE_KEY, &manual_code);
    app.click_button("Pair");

    // 3. Pairing succeeds over real loopback TLS and persists, encrypted, to
    // `<userData>/paired-hosts.json` (TS `EncryptedPeerHostStorage`, file mode 0600).
    app.wait_until("paired confirmation or host list", |a| !a.state().peers.cached_hosts.is_empty());
    let paired_id = app.state().peers.cached_hosts[0].id.clone();
    let paired_file = app.paths().user_data.join(aiden_desktop::peer_storage::PAIRED_HOSTS_FILE);
    let saved = std::fs::read_to_string(&paired_file).expect("paired computer must persist to paired-hosts.json");
    let document = aiden_json::parse(&saved).expect("paired-hosts.json is JSON");
    assert_eq!(document.get("version").and_then(aiden_json::Value::as_i64), Some(1));
    assert!(document.get("ciphertext").and_then(aiden_json::Value::as_str).is_some_and(|c| !c.is_empty()));
    for plaintext in ["credential", "deviceId", "serverSpkiSha256", "endpoint", paired_id.as_str()] {
        assert!(!saved.contains(plaintext), "paired-hosts.json holds no plaintext {plaintext}");
    }
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&paired_file).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "paired-hosts.json is private");
    }
    assert!(!app.paths().user_data.join("peer-hosts.json").exists(), "nothing is written in plaintext");
    // Mac B lists this computer under its host name (TS `os.hostname().slice(0, 80) || "Aiden desktop"`).
    let expected_name = aiden_desktop::peers::peer_device_name(&aiden_profile::singleton::HostProbe::hostname(
        &aiden_profile::singleton::RealHost,
    ));
    host_b.refresh(&host_rt);
    let names: Vec<String> = host_b.snapshot(Some(&host_rt)).devices.into_iter().map(|device| device.name).collect();
    assert!(names.contains(&expected_name), "Mac B records this computer as {expected_name:?}, got {names:?}");
    assert!(!names.iter().any(|name| name == "This Mac"), "never a fixed \"This Mac\"");

    // Close the add sheet if the Paired step is showing.
    if app.button("Done").is_some() {
        app.click_button("Done");
    }
    app.pump();
    snap_both_themes(&mut app, "peers-settings-paired");

    // 4. Leave Settings and verify sidebar shows the paired host chip + remote routes render cleanly.
    app.h.update(|s, _| {
        s.navigate(Route::Home);
    });
    app.pump();
    // The paired computer can run a new chat: the composer's machine picker appears (React
    // lists a paired Mac's rows in the outline, and only an unavailable one in the status list).
    app.wait_until("the machine picker offers the paired computer", |a| {
        a.h.by_key(aiden_desktop::peers::NEW_CHAT_MACHINE_TRIGGER_KEY).is_some()
            && a.state().peers.sidebar_store.data.hosts.iter().any(|h| h.id == paired_id)
    });
    snap_both_themes(&mut app, "peers-sidebar-home");

    // Navigate to /host/<id>/new and /host/<id>/chat/<id>.
    let new_route = format!("/host/{paired_id}/new");
    app.h.update(|s, _| {
        s.peers.open_remote_new_chat(&paired_id);
        s.navigate(Route::parse(&new_route));
    });
    app.pump();
    app.wait_until("remote new chat view", |a| a.h.by_key("remote-new-chat-view").is_some());
    snap_both_themes(&mut app, "peers-remote-new-chat");

    let chat_route = format!("/host/{paired_id}/chat/chat-demo");
    app.h.update(|s, _| {
        s.peers.open_remote_chat(&paired_id, "chat-demo");
        s.navigate(Route::parse(&chat_route));
    });
    app.pump();
    app.wait_until("remote chat view", |a| a.h.by_key("remote-chat-view").is_some());
    snap_both_themes(&mut app, "peers-remote-chat-view");

    // 5. Clean up host B listener.
    drop(app);
    host_b.stop_and_settle(host_rt.handle());
}

/// NOTE O-peers2: the Add device sheet finds the other computer through the real LAN browse
/// (`browseBonjour`: a private mDNS responder, here scoped to 127.0.0.1 and to a service type of this
/// test process, so that no real Aiden and no other test run is found) and pairs by connection
/// request. The window stays live while the other computer decides: the sheet shows "Compare codes"
/// with the same match code the other computer shows, and pairs once it allows.
#[test]
fn lan_discovery_finds_the_other_computer_and_a_connection_request_shows_its_match_code() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut app = AppHarness::launch(
        Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    let delta_ms = SystemClock::new().now_ms() - app.clock.now_ms();
    if delta_ms > 0 {
        app.clock.advance(delta_ms as u64);
    }
    app.finish_lm_studio_onboarding();

    // Mac B: Remote Access on loopback, accepting connection requests.
    let remote_root = TempRoot::new();
    let host_rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("host rt");
    let host_b = Arc::new(DesktopRemoteHost::new(DesktopRemoteConfig {
        user_data: remote_root.path().to_path_buf(),
        app_version: "0.1.0".into(),
        platform: Platform::current(),
        clock: app.h.state().env.clock.clone(),
        profile: RuntimeProfileId::Development,
        loopback_only: true,
        diagnostics: None,
    }));
    host_b.set_accept_pairing_requests(true).expect("accept requests on host B");
    let _ = host_b.set_enabled(&host_rt, true).expect("enable host B");
    // Mac B opens its own pairing window (Connect a device), which admits connection requests.
    let _ = host_b.begin_pairing(&host_rt, RemotePairingTransport::Lan).expect("open pairing on host B");
    let snap_b = host_b.snapshot(Some(&host_rt));
    assert!(snap_b.status.running, "host B listener must be running");

    // Mac B's record, announced on loopback only and under this process's own service type.
    let responder = mdns_sd::ServiceDaemon::new().expect("responder");
    responder.disable_interface(mdns_sd::IfKind::All).expect("scope");
    responder.enable_interface(mdns_sd::IfKind::LoopbackV4).expect("loopback");
    responder.set_multicast_loop_v4(true).expect("loop");
    let port = u16::try_from(snap_b.status.lan_port).expect("port");
    let info = mdns_sd::ServiceInfo::new(
        &aiden_peer::loopback_test_service_type(),
        "Studio Mac [e2e]",
        // Not a valid DNS name for the probe (`normalizeDnsName` drops it), so discovery only
        // dials the 127.0.0.1 address and never resolves a `.local` name on the real network.
        "aiden_e2e_host.local.",
        "127.0.0.1",
        port,
        &[("v", "1"), ("instance", snap_b.instance_id.as_str())][..],
    )
    .expect("service info");
    responder.register(info).expect("announce host B");

    app.click_button("Settings");
    app.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Connections");
    app.wait_until("Control other devices tab", |a| a.role("tab", "Control other devices").is_some());
    app.click_role("tab", "Control other devices");
    app.wait_until("No computers yet", |a| a.has_text("No computers yet"));
    app.click_key(PEER_ADD_DEVICE_BTN_KEY);
    app.wait_until("Add device", |a| a.has_text("Add device"));

    // The browse finds Mac B and the probe lists it, alone, with Connect. The button names Mac B as Mac
    // B names itself: this test machine's host name, on a Mac without its ".local".
    let connect = format!("Connect to {}", snap_b.display_name);
    app.wait_until("Mac B listed with Connect", |a| a.button(&connect).is_some());
    let listed: Vec<_> = app
        .h
        .all_by_role("button")
        .into_iter()
        .filter(|n| n.name().is_some_and(|name| name.starts_with("Enter setup code for ")))
        .collect();
    assert_eq!(listed.len(), 1, "only Mac B is found: {}", app.h.tree());
    snap_both_themes(&mut app, "peers-add-device-found");
    app.click_button(&connect);

    // The click returned before Mac B answered: the sheet is waiting, then compares codes.
    app.wait_until("Mac B shows the request", |_| !host_b.pairing_request_prompts().is_empty());
    let prompt = host_b.pairing_request_prompts().remove(0);
    // The request names this computer by its whole host name, never a fixed "This Mac".
    let this_device = aiden_desktop::peers::peer_device_name(&aiden_profile::singleton::HostProbe::hostname(
        &aiden_profile::singleton::RealHost,
    ));
    assert_eq!(prompt.device_name, this_device);
    app.wait_until("Compare codes", |a| a.has_text("Compare codes"));
    let digits = prompt.match_code.chars().map(String::from).collect::<Vec<_>>().join(" ");
    assert!(
        app.role("img", &format!("Match code {digits}")).is_some(),
        "this Mac shows the same match code as Mac B ({})",
        prompt.match_code
    );
    assert!(app.has_text_containing("shows this code, then choose Allow there."));
    assert!(app.button("Cancel").is_some(), "a waiting attempt offers Cancel");
    snap_both_themes(&mut app, "peers-add-device-compare-codes");

    // Mac B allows: this Mac pairs and lists it.
    host_b.respond_pairing_request(&host_rt, &prompt.request_id, true).expect("allow on host B");
    app.wait_until("paired", |a| !a.state().peers.cached_hosts.is_empty() && a.has_text("Paired"));
    assert!(app.has_text_containing("is paired"), "the paired step names Mac B");
    assert!(app.has_text("Its chats and workspaces appear in the sidebar while it’s connected."));
    assert!(app.button("Done").is_some());
    snap_both_themes(&mut app, "peers-add-device-paired");
    app.click_button("Done");

    responder.shutdown().ok();
    drop(app);
    host_b.stop_and_settle(host_rt.handle());
}
