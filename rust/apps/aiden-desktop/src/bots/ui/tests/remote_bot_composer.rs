//! The message box of a paired computer's Bot: "Send behavior while busy" and ↑ for sent messages
//! (`renderer/main/bots/remote-bot-chat-view.tsx` mounts the shared `Composer`).

use super::*;

/// A paired computer's Bot chat, open, with two messages already sent to the Bot.
fn opened(state: &str) -> (tempfile::TempDir, Harness<App>) {
    use aiden_feature_bots::bot_sidebar::PeerStatusKind;

    let (dir, mut app) = test_app();
    app.appearance.busy_send_behavior = aiden_theme::BusySend::Steer;
    let (host, status, feed) =
        paired_studio_host("host-studio", "Studio", PeerStatusKind::Connected, "bot-remote-1", "Reviewer");
    app.bots_ui.sidebar.bots_data = Some(Vec::new());
    app.bots_ui.sidebar.remote_hosts = vec![host];
    app.bots_ui.sidebar.remote_statuses = vec![status];
    app.bots_ui.sidebar.remote_feeds.insert("host-studio".to_owned(), feed);

    let mut h = Harness::mount(app, crate::view::view, (1280.0, 900.0), true);
    h.update(|s, _| {
        s.navigate(Route::NotFound { pathname: "/host/host-studio/bots/bot-remote-1/chat".to_owned() });
        s.sync();
    });
    h.settle();
    let mut wire = serde_json::json!({
        "botId": "bot-remote-1", "epoch": "epoch-1", "seq": 1, "state": state, "hasOlder": false,
        "approval": null, "handoff": null, "accessRequest": null, "plan": null, "activity": null,
        "queued": [], "question": null,
        "entries": []
    });
    for (n, (role, text)) in
        [("user", "First ask"), ("assistant", "First answer"), ("user", "Second ask"), ("assistant", "Second answer")]
            .into_iter()
            .enumerate()
    {
        wire["entries"].as_array_mut().expect("entries").push(serde_json::json!({
            "type": "message", "id": format!("m-{n}"), "role": role, "text": text,
            "createdAt": format!("2026-12-17T01:0{n}:00.000Z")
        }));
    }
    h.update(|s, tx| {
        let generation = s.bots_ui.remote_bot.as_ref().expect("active remote bot").generation;
        let wire = RemoteBotSessionWire::from_wire(&wire).expect("valid session");
        let inbox = &s.bots_ui.remote_bot_transport.inbox;
        remote_bot_lock(inbox).push(RemoteBotIncoming::Subscribed {
            generation,
            result: Ok(("bot_sub_1".to_owned(), RemoteBotStream::Streaming, None)),
        });
        remote_bot_lock(inbox).push(RemoteBotIncoming::Read { generation, request: 1, result: Ok(Box::new(wire)) });
        assert!(poll_remote_bot(s, tx));
    });
    h.settle();
    (dir, h)
}

fn boxed(h: &Harness<App>) -> String {
    h.state().bots_ui.remote_bot.as_ref().expect("open").edits.composer.text.clone()
}

/// rust-only (`remote-bot-chat-view.tsx:268` and 1075): Enter does what the setting says.
#[test]
fn a_message_to_a_working_paired_mac_bot_follows_the_send_behavior_setting() {
    let (_dir, mut h) = opened("running");
    h.update(|s, tx| {
        crate::app::poll(s, 0.0, tx);
        s.bots_ui.remote_bot_transport.recorded_effects.clear();
    });
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.type_text("Shorter please");
    h.press("Enter");
    h.settle();
    let effects = &h.state().bots_ui.remote_bot_transport.recorded_effects;
    let sent = effects.iter().find_map(|effect| match effect {
        RemoteBotChatEffect::BotSend { body, .. } => Some(body.clone()),
        _ => None,
    });
    let sent = sent.expect("the message was sent");
    assert_eq!((sent["text"].as_str(), sent["whenBusy"].as_str()), (Some("Shorter please"), Some("steer")));
}

/// rust-only (`renderer/components/composer.tsx:3328` with `remote-bot-chat-view.tsx`'s entries).
#[test]
fn up_in_an_empty_paired_mac_bot_box_recalls_the_messages_sent_to_that_bot() {
    let (_dir, mut h) = opened("idle");
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "Second ask");
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "First ask");
    h.press("ArrowDown");
    h.settle();
    assert_eq!(boxed(&h), "Second ask");
    h.press("Escape");
    h.settle();
    assert_eq!(boxed(&h), "", "Escape puts the draft back");
    assert!(h.by_role("listbox", "Message history").is_none());
}
