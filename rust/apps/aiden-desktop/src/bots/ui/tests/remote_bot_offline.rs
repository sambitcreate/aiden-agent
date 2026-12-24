//! A paired computer's Bot chat while that computer cannot be reached.

use super::*;

#[test]
fn remote_bot_chat_handles_offline_retry_reconnect_and_unpaired_honestly() {
    use aiden_feature_bots::bot_sidebar::PeerStatusKind;

    let (_dir, mut app) = test_app();
    let (host, status, feed) =
        paired_studio_host("host-laptop", "Laptop", PeerStatusKind::Backoff, "bot-offline-1", "Planner");
    app.bots_ui.sidebar.bots_data = Some(Vec::new());
    app.bots_ui.sidebar.remote_hosts = vec![host];
    app.bots_ui.sidebar.remote_statuses = vec![status];
    app.bots_ui.sidebar.remote_feeds.insert("host-laptop".to_owned(), feed);

    let runtime = crate::bots::locked(&app.services.bots.tokio_handle).clone().expect("test runtime");
    app.peers.attach_runtime(runtime);

    let mut h = Harness::mount(
        app,
        |s, cx| {
            let path = s.route().path();
            route_view(s, cx, &path)
        },
        (1280.0, 900.0),
        true,
    );
    h.update(|s, _| {
        s.navigate(Route::NotFound { pathname: "/host/host-laptop/bots/bot-offline-1/chat".to_owned() });
        s.sync();
    });

    // The real stream says why it waits: this host is not in the manager's list
    // (`main/services/peer-host-manager.ts:353`, #1160).
    wait_until(&mut h, "offline failure notice renders", |h| h.by_key("rb-open-failed").is_some());
    assert!(h.by_key("rb-try-again").is_some(), "Try again retry button is shown");
    assert_eq!(
        h.state().bots_ui.remote_bot.as_ref().and_then(|active| active.state.follower.failed.as_deref()),
        Some("This device is disabled or unavailable.")
    );

    // Clicking Try again dispatches a new ReadSession attempt.
    let reads_before = h
        .state()
        .bots_ui
        .remote_bot_transport
        .recorded_effects
        .iter()
        .filter(|e| matches!(e, RemoteBotChatEffect::ReadSession { .. }))
        .count();
    assert!(h.click("rb-try-again"), "Try again button clicks");
    h.settle();
    let reads_after = h
        .state()
        .bots_ui
        .remote_bot_transport
        .recorded_effects
        .iter()
        .filter(|e| matches!(e, RemoteBotChatEffect::ReadSession { .. }))
        .count();
    assert!(reads_after > reads_before, "Try again dispatches a fresh ReadSession");

    // When Laptop reconnects and sends a snapshot, the chat recovers cleanly.
    h.update(|s, tx| {
        s.bots_ui.sidebar.remote_statuses[0].kind = PeerStatusKind::Connected;
        let snapshot = sample_remote_session_wire("bot-offline-1", "idle");
        let event = RemoteBotSessionEvent {
            bot_id: "bot-offline-1".to_owned(),
            epoch: "epoch-1".to_owned(),
            seq: 1,
            kind: aiden_feature_bots_pages::remote_bot_session::RemoteBotEventKind::Snapshot(Box::new(snapshot)),
        };
        let inbox = &s.bots_ui.remote_bot_transport.inbox;
        remote_bot_lock(inbox).push(RemoteBotIncoming::StreamState {
            host_id: "host-laptop".to_owned(),
            bot_id: "bot-offline-1".to_owned(),
            stream: RemoteBotStream::Streaming,
        });
        remote_bot_lock(inbox).push(RemoteBotIncoming::StreamEvent {
            host_id: "host-laptop".to_owned(),
            bot_id: "bot-offline-1".to_owned(),
            event,
        });
        poll_remote_bot(s, tx);
    });
    h.settle();
    assert!(h.by_key("rb-open-failed").is_none(), "offline error clears once snapshot lands");
    assert!(h.by_key("remote-bot-transcript").is_some(), "live transcript renders");

    // Stream dropping into Waiting shows the reconnecting banner without losing transcript.
    h.update(|s, tx| {
        remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox).push(RemoteBotIncoming::StreamState {
            host_id: "host-laptop".to_owned(),
            bot_id: "bot-offline-1".to_owned(),
            stream: RemoteBotStream::Waiting,
        });
        poll_remote_bot(s, tx);
    });
    h.settle();
    assert!(h.by_key("rb-reconnecting").is_some(), "Reconnecting status line renders while stream waits");

    // What the chat has to say shows as the app's own notice, never as text left in the chat.
    h.update(|s, tx| {
        s.bots_ui.sidebar.remote_hosts[0].capabilities.push("bot:activity".to_owned());
        let generation = s.bots_ui.remote_bot.as_ref().expect("active").generation;
        remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox).push(RemoteBotIncoming::WithdrawResult {
            generation,
            submission_id: "sub-1".to_owned(),
            result: Ok("started".to_owned()),
        });
        poll_remote_bot(s, tx);
    });
    h.settle();
    let notices = h.state().live_toasts();
    assert!(notices.iter().any(|title| title == "That message already started, so it stays."), "{notices:?}");
    assert!(h.by_key("rb-toasts").is_none(), "nothing piles up under the composer");

    // Unpairing the host switches cleanly to the unpaired empty state.
    h.update(|s, tx| {
        s.bots_ui.sidebar.remote_hosts.clear();
        poll_remote_bot(s, tx);
    });
    h.settle();
    assert!(h.by_key("rb-unpaired").is_some(), "unpaired host shows honest unpaired screen");
}

#[test]
fn an_open_chat_on_an_unreachable_computer_does_not_keep_the_window_awake() {
    use aiden_feature_bots::bot_sidebar::PeerStatusKind;

    let (_dir, mut app) = test_app();
    let (host, status, feed) =
        paired_studio_host("host-away", "Laptop", PeerStatusKind::Backoff, "bot-away-1", "Planner");
    app.bots_ui.sidebar.bots_data = Some(Vec::new());
    app.bots_ui.sidebar.remote_hosts = vec![host];
    app.bots_ui.sidebar.remote_statuses = vec![status];
    app.bots_ui.sidebar.remote_feeds.insert("host-away".to_owned(), feed);
    let runtime = crate::bots::locked(&app.services.bots.tokio_handle).clone().expect("test runtime");
    app.peers.attach_runtime(runtime);
    let mut h = Harness::mount(
        app,
        |s, cx| {
            let path = s.route().path();
            route_view(s, cx, &path)
        },
        (1280.0, 900.0),
        true,
    );
    h.update(|s, _| {
        s.navigate(Route::NotFound { pathname: "/host/host-away/bots/bot-away-1/chat".to_owned() });
        s.sync();
    });
    wait_until(&mut h, "the reason it cannot open", |h| h.by_key("rb-open-failed").is_some());

    // The conversation was read before the computer went away, so no reason is on screen.
    h.update(|s, tx| {
        let event = RemoteBotSessionEvent {
            bot_id: "bot-away-1".to_owned(),
            epoch: "epoch-1".to_owned(),
            seq: 1,
            kind: aiden_feature_bots_pages::remote_bot_session::RemoteBotEventKind::Snapshot(Box::new(
                sample_remote_session_wire("bot-away-1", "idle"),
            )),
        };
        remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox).push(RemoteBotIncoming::StreamEvent {
            host_id: "host-away".to_owned(),
            bot_id: "bot-away-1".to_owned(),
            event,
        });
        poll_remote_bot(s, tx);
    });
    let mut messages = 0;
    for _ in 0..40 {
        std::thread::park_timeout(std::time::Duration::from_millis(5));
        h.update(|s, tx| {
            messages += remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox).len();
            poll_remote_bot(s, tx);
        });
    }
    assert!(messages <= 1, "each stream message wakes the window; {messages} came while nothing changed");
}
