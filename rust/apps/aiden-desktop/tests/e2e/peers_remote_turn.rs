//! rust-only (R-peers): two real desktop apps on loopback. Mac A pairs with Mac B through
//! Settings → Connections → Control other devices, opens Mac B's new-chat page from the sidebar,
//! sends a message from the shared composer, and the turn runs on Mac B (Mac B's fake model
//! answers); Mac A's open remote chat shows Mac B's reply. Then Mac A sends a follow-up into the
//! same remote chat. Mirrors the React flow (`RemoteNewChatView` → `RemoteNewChatControl.start`,
//! `RemoteChatView` → `ChatSessionControl.send`) end to end with no fakes in the app path.
//!
//! Both listeners bind `127.0.0.1` only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`); never the real network or Keychain.

use aiden_core::Clock as _;
use aiden_core::SystemClock;
use aiden_e2e::{AppHarness, Options};
use aiden_fake_provider::E2E_ASSISTANT_RESPONSE;
use aiden_feature_settings::remote_access::{
    PEER_ADD_DEVICE_BTN_KEY, PEER_SETUP_ADDRESS_KEY, PEER_SETUP_CODE_KEY, RemoteBeginPairingResult,
    RemotePairingTransport,
};

fn launch(workspace: &str) -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace(workspace)
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    // Real rustls certificate validity is checked against the wall clock.
    let delta_ms = SystemClock::new().now_ms() - app.clock.now_ms();
    if delta_ms > 0 {
        app.clock.advance(delta_ms as u64);
    }
    app.finish_lm_studio_onboarding();
    app
}

/// Pumps both apps until `pred` holds (Mac B's turn runs on its own runtime but settles in its pump).
fn wait_both(a: &mut AppHarness, b: &mut AppHarness, what: &str, pred: impl Fn(&AppHarness, &AppHarness) -> bool) {
    for _ in 0..3000 {
        a.pump();
        b.pump();
        if pred(a, b) {
            return;
        }
        aiden_e2e::pause(std::time::Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}\nMac A tree: {}", a.h.tree());
}

#[test]
fn a_paired_mac_starts_a_chat_that_runs_on_the_other_mac_and_follows_its_reply() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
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

    let mut mac_a = launch("Laptop project");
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
    wait_both(&mut mac_a, &mut mac_b, "Mac A pairs with Mac B", |a, _| !a.state().peers.cached_hosts.is_empty());
    let host_id = mac_a.state().peers.cached_hosts[0].id.clone();
    if mac_a.button("Done").is_some() {
        mac_a.click_button("Done");
    }

    // The sidebar shows Mac B; its New chat button opens Mac B's new-chat page.
    mac_a.click_button("Back to app");
    wait_both(&mut mac_a, &mut mac_b, "Mac B can run a new chat", |a, _| {
        a.h.by_key(aiden_desktop::peers::NEW_CHAT_MACHINE_TRIGGER_KEY).is_some()
            && a.state().peers.live_statuses().iter().any(|s| {
                s.host_id == host_id && matches!(s.state, aiden_peer::types::PeerSupervisorState::Connected { .. })
            })
    });
    // React's way to a new chat on Mac B: the composer's machine picker, then Mac B's row.
    mac_a.click_key(aiden_desktop::peers::NEW_CHAT_MACHINE_TRIGGER_KEY);
    let host_label = mac_a
        .state()
        .peers
        .sidebar_store
        .data
        .hosts
        .iter()
        .find(|h| h.id == host_id)
        .map(|h| h.label.clone())
        .expect("Mac B is listed");
    mac_a.wait_until("Run this chat on menu", |a| a.role("menuitemradio", &host_label).is_some());
    mac_a.click_role("menuitemradio", &host_label);
    wait_both(&mut mac_a, &mut mac_b, "Mac B's new chat page with a composer", |a, _| {
        a.h.by_key("remote-new-chat-view").is_some() && a.h.by_key(aiden_desktop::peers::REMOTE_COMPOSER_KEY).is_some()
    });

    // Mac B's project list arrives over the host feed and its first project becomes the selection.
    wait_both(&mut mac_a, &mut mac_b, "Mac B's project is chosen", |a, _| {
        let tree = a.h.tree().to_string();
        tree.contains("\"Project on ") && tree.contains(": Studio project\"")
    });

    // Send from Mac A's composer: the turn runs on Mac B.
    mac_a.send("Plan the release from the laptop");
    wait_both(&mut mac_a, &mut mac_b, "Mac B's model ran the turn", |_, b| {
        b.provider
            .requests()
            .iter()
            .any(|r| aiden_json::to_string(&r.body).contains("Plan the release from the laptop"))
    });
    assert!(
        !mac_a
            .provider
            .requests()
            .iter()
            .any(|r| aiden_json::to_string(&r.body).contains("Plan the release from the laptop")),
        "Mac A never ran the turn locally"
    );
    wait_both(&mut mac_a, &mut mac_b, "Mac A follows Mac B's reply in the remote chat", |a, _| {
        a.h.by_key("remote-chat-view").is_some()
            && a.has_text("Plan the release from the laptop")
            && a.has_text(E2E_ASSISTANT_RESPONSE)
    });
    let route = mac_a.state().route().path();
    assert!(route.starts_with(&format!("/host/{host_id}/chat/")), "Mac A shows the remote chat: {route}");

    // A reply that lands while the chat is open here is read here (`markNewestRead`,
    // `remote-chat-session.ts:318`): Mac B's read marker reaches its newest message.
    let chat_id = route.rsplit('/').next().unwrap_or_default().to_owned();
    wait_both(&mut mac_a, &mut mac_b, "Mac B's read marker reaches the reply", |_, b| {
        let chat = b.state().services.chats.get(&chat_id).ok().flatten();
        let newest =
            chat.as_ref().and_then(|c| c.get("messages")).and_then(aiden_json::Value::as_array).and_then(|all| {
                let last = all.last()?;
                let reply = last.get("role").and_then(aiden_json::Value::as_str) == Some("assistant");
                last.get("createdAt").and_then(aiden_json::Value::as_f64).filter(|_| reply)
            });
        let read = b.state().read_marks.store.snapshot().ok().and_then(|markers| markers.read_through(&chat_id));
        // Mac B's own window reads the same marker.
        let unread = b.state().sidebar.chats.iter().find(|row| row.id == chat_id).is_none_or(|row| row.unread);
        newest.is_some() && read == newest && !unread
    });

    // A follow-up in the open remote chat also runs on Mac B. Its reply waits until the chat is no
    // longer open here: a reply that lands in an open chat is read at once (`remote-chat-session.ts:318`).
    mac_b.provider.hold_completions();
    mac_a.send("And the changelog too");
    wait_both(&mut mac_a, &mut mac_b, "the follow-up reaches Mac B", |_, b| {
        b.provider.requests().iter().any(|r| aiden_json::to_string(&r.body).contains("And the changelog too"))
    });
    wait_both(&mut mac_a, &mut mac_b, "Mac A shows the follow-up", |a, _| a.has_text("And the changelog too"));

    // NOTE O-peers7: the chat on Mac B is in Mac A's own outline (TS `combineSidebarRows` +
    // `organizeSidebar`): Mac B's workspace is a group named "<name>, on <Mac B>" that starts
    // collapsed; expanded, it lists the chat with Mac B's globe marker, current while open.
    let host_label = mac_a
        .state()
        .peers
        .sidebar_store
        .data
        .hosts
        .iter()
        .find(|h| h.id == host_id)
        .map(|h| h.label.clone())
        .expect("Mac B is listed");
    let group = format!("Studio project, on {host_label}");
    wait_both(&mut mac_a, &mut mac_b, "Mac B's workspace group in the outline", |a, _| {
        a.role("button", &format!("Expand {group}")).is_some()
    });
    mac_a.click_role("button", &format!("Expand {group}"));
    let marker = format!("On {host_label}");
    wait_both(&mut mac_a, &mut mac_b, "Mac B's chat row with its host marker", |a, _| {
        a.role("img", &marker).is_some()
            && a.all("button").iter().any(|n| n.info.label.as_deref().is_some_and(|l| l.contains(&format!(" {marker}"))))
            // The open remote chat is the outline's current row.
            && aiden_shell::sidebar::SidebarModel::of(a.state()).rows.iter().any(|r| r.current && r.key.starts_with("chat-"))
    });
    let remote_chat_id = mac_a.state().route().path().rsplit('/').next().unwrap_or_default().to_owned();

    // Settings replaces the chat shell: the sidebar store unmounts and stops listening; back in
    // the app it re-reads and the row is still there; pressing it opens the chat on Mac B.
    mac_a.click_button("Settings");
    mac_a.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    assert!(mac_a.state().peers.sidebar_store.rows.is_some(), "the last rows stay cached while the store is unmounted");
    mac_a.click_button("Back to app");
    mac_a.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Home));
    mac_a.pump();
    wait_both(&mut mac_a, &mut mac_b, "the outline lists Mac B's chat again", |a, _| {
        a.all("button").iter().any(|n| n.info.label.as_deref().is_some_and(|l| l.contains(&format!(" {marker}"))))
    });
    mac_b.provider.release_completions();
    // The outline first repaints the row it cached before Settings, which can still read "Working"; the next
    // re-read brings the finished turn, so wait for that state and not only for the row.
    let unread = format!("{marker} Unread");
    wait_both(&mut mac_a, &mut mac_b, "the re-read row shows Mac B's finished turn as unread", |a, _| {
        a.all("button")
            .iter()
            .any(|n| n.info.label.as_deref().is_some_and(|l| l.contains(&format!(" {marker}")) && l.ends_with(&unread)))
    });
    let row = mac_a
        .all("button")
        .into_iter()
        .find(|n| n.info.label.as_deref().is_some_and(|l| l.contains(&format!(" {marker}"))))
        .expect("Mac B's chat row");
    let row_name = row.info.label.clone().unwrap_or_default();
    // No longer open, the chat shows the unread its host reports (TS: the open chat is never unread).
    assert!(row_name.ends_with(&format!("{marker} Unread")), "{row_name}");
    mac_a.click_role("button", &row_name);
    wait_both(&mut mac_a, &mut mac_b, "the row opens the chat on Mac B", |a, _| {
        a.state().route().path() == format!("/host/{host_id}/chat/{remote_chat_id}")
    });

    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        // Wait for the reopened remote chat's transcript and model selection to finish loading
        // before snapping, and settle row-entry growth animations after each theme change.
        wait_both(&mut mac_a, &mut mac_b, "remote chat transcript settled for snap", |a, _| {
            a.state()
                .peers
                .remote_ui
                .pane
                .as_ref()
                .is_some_and(|p| !p.loading_initial && p.transcript.messages.len() >= 4)
        });
        drop(std::fs::create_dir_all(&dir));
        for (mode, suffix) in
            [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")]
        {
            mac_a.h.update(|s, _| {
                s.appearance.mode = mode;
                s.apply_appearance();
            });
            mac_a.advance_clock(400);
            mac_a.pump();
            mac_a.h.settle();
            drop(mac_a.h.snap_to(std::path::Path::new(&dir).join(format!("peers-remote-turn-{suffix}.png"))));
        }
    }
}
