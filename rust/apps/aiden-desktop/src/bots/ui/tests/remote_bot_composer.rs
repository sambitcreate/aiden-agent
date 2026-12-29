//! The message box of a paired computer's Bot: messages to a working Bot and ↑ for sent messages
//! (`renderer/main/bots/remote-bot-chat-view.tsx` mounts the shared `Composer`).

use super::*;

/// What the paired computer sends of its Bot's chat, with the first `kept` of four entries.
fn session(state: &str, seq: u64, kept: usize) -> RemoteBotSessionWire {
    let mut wire = serde_json::json!({
        "botId": "bot-remote-1", "epoch": "epoch-1", "seq": seq, "state": state, "hasOlder": false,
        "approval": null, "handoff": null, "accessRequest": null, "plan": null, "activity": null,
        "queued": [], "question": null,
        "entries": []
    });
    for (n, (role, text)) in
        [("user", "First ask"), ("assistant", "First answer"), ("user", "Second ask"), ("assistant", "Second answer")]
            .into_iter()
            .take(kept)
            .enumerate()
    {
        wire["entries"].as_array_mut().expect("entries").push(serde_json::json!({
            "type": "message", "id": format!("m-{n}"), "role": role, "text": text,
            "createdAt": format!("2026-12-17T01:0{n}:00.000Z")
        }));
    }
    RemoteBotSessionWire::from_wire(&wire).expect("valid session")
}

/// A paired computer's Bot chat, open, with two messages already sent to the Bot.
pub(super) fn opened(state: &str) -> (tempfile::TempDir, Harness<App>) {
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
    let wire = session(state, 1, 4);
    h.update(|s, tx| {
        let generation = s.bots_ui.remote_bot.as_ref().expect("active remote bot").generation;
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

/// The one message on its way to the paired computer: its key and what it carries.
fn on_its_way(h: &Harness<App>) -> (String, serde_json::Value) {
    let effects = &h.state().bots_ui.remote_bot_transport.recorded_effects;
    let sent: Vec<_> = effects
        .iter()
        .filter_map(|effect| match effect {
            RemoteBotChatEffect::BotSend { idempotency_key, body, .. } => Some((idempotency_key.clone(), body.clone())),
            _ => None,
        })
        .collect();
    let [sent] = sent.as_slice() else { panic!("one message: {sent:?}") };
    sent.clone()
}

/// Delivers the paired computer's answer to a message.
fn answered(h: &mut Harness<App>, key: &str, result: Result<(), RemoteCallError>) {
    h.update(|s, tx| {
        let generation = s.bots_ui.remote_bot.as_ref().expect("active remote bot").generation;
        let inbox = &s.bots_ui.remote_bot_transport.inbox;
        // The real call has no computer to reach here; only this answer counts.
        remote_bot_lock(inbox).retain(|item| !matches!(item, RemoteBotIncoming::SendResult { .. }));
        remote_bot_lock(inbox).push(RemoteBotIncoming::SendResult { generation, key: key.to_owned(), result });
        assert!(poll_remote_bot(s, tx));
        crate::app::poll(s, 0.0, tx);
    });
    h.settle();
}

/// Electron's answer (`main/services/bot-runtime/bot-session-service.ts:1327` through
/// `aiden-remote-bot-session.ts:2427`): any steer to a Bot is refused.
fn electron_answer(body: &serde_json::Value) -> Result<(), RemoteCallError> {
    if body["whenBusy"] == "steer" {
        let message = "Send this message as a follow-up. Steering cannot mix independently bound model choices.";
        return Err(RemoteCallError::new("remote_error", message).with_status(409).with_remote_code("operation_stale"));
    }
    Ok(())
}

fn message_box(h: &mut Harness<App>, text: &str) {
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.type_text(text);
}

/// rust-only (`remote-bot-chat-view.tsx:1075`): with Steer as the setting a message still reaches a
/// working Bot on a computer that runs the Electron app, and shows as Queued from the start.
#[test]
fn a_message_to_a_working_bot_on_an_electron_mac_arrives_with_steer_as_the_setting() {
    for send in ["Enter", "Meta+Enter"] {
        let (_dir, mut h) = opened("running");
        h.update(|s, tx| {
            crate::app::poll(s, 0.0, tx);
            s.bots_ui.remote_bot_transport.recorded_effects.clear();
        });
        h.settle();
        assert!(h.by_role("button", "Steer response").is_none());
        message_box(&mut h, "Shorter please");
        h.press(send);
        h.settle();
        let (key, body) = on_its_way(&h);
        assert_eq!(body, serde_json::json!({ "text": "Shorter please", "whenBusy": "queue" }));
        let state = &h.state().bots_ui.remote_bot.as_ref().expect("open").state;
        assert!(state.pending_sends.iter().all(|send| send.queued), "it waits for the reply, and says so");
        answered(&mut h, &key, electron_answer(&body));
        assert_eq!(boxed(&h), "", "the words did not come back");
        let state = &h.state().bots_ui.remote_bot.as_ref().expect("open").state;
        assert!(state.toasts.is_empty(), "{:?}", state.toasts);
        assert_eq!(state.pending_sends.len(), 1, "it stays in the chat until the Bot's own entry replaces it");
    }
}

/// rust-only (`closeHistoryForExternalUpdate` at renderer/components/composer.tsx:708): a refused
/// message comes back as the draft, not joined to a message that was only being looked at.
#[test]
fn a_message_a_paired_mac_refuses_while_history_is_open_is_not_lost() {
    let (_dir, mut h) = opened("idle");
    message_box(&mut h, "A long message");
    h.press("Enter");
    h.settle();
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "Second ask");
    let (key, _) = on_its_way(&h);
    answered(&mut h, &key, Err(RemoteCallError::new("remote_error", "The model is not available.")));
    assert_eq!(boxed(&h), "A long message");
    assert!(h.by_role("listbox", "Message history").is_none());
    h.press("Escape");
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "A long message");
}

/// rust-only (the effect at renderer/components/composer.tsx:1373-1385): history follows the Bot's
/// conversation when another device changes it.
#[test]
fn history_closes_when_a_paired_bots_conversation_is_cleared() {
    let (_dir, mut h) = opened("idle");
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "Second ask");
    for (seq, kept, expected) in [(2, 2, "First ask"), (3, 0, "")] {
        h.update(|s, tx| {
            let event = RemoteBotSessionEvent {
                bot_id: "bot-remote-1".to_owned(),
                epoch: "epoch-1".to_owned(),
                seq,
                kind: aiden_feature_bots_pages::remote_bot_session::RemoteBotEventKind::Snapshot(Box::new(session(
                    "idle", seq, kept,
                ))),
            };
            remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox).push(RemoteBotIncoming::StreamEvent {
                host_id: "host-studio".to_owned(),
                bot_id: "bot-remote-1".to_owned(),
                event,
            });
            poll_remote_bot(s, tx);
            crate::app::poll(s, 0.0, tx);
        });
        h.settle();
        assert_eq!(boxed(&h), expected);
    }
    assert!(h.by_role("listbox", "Message history").is_none());
}

/// rust-only (`escapeStopsGeneration` at renderer/components/composer.tsx:3420): Escape closes the
/// history first; from the empty box it then stops the reply.
#[test]
fn escape_in_an_empty_paired_mac_bot_box_stops_the_reply() {
    let (_dir, mut h) = opened("running");
    let stops = |h: &Harness<App>| {
        let effects = &h.state().bots_ui.remote_bot_transport.recorded_effects;
        effects.iter().filter(|effect| matches!(effect, RemoteBotChatEffect::BotStop { .. })).count()
    };
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.press("ArrowUp");
    h.press("Escape");
    h.settle();
    assert_eq!((boxed(&h).as_str(), stops(&h)), ("", 0));
    h.press("Escape");
    h.settle();
    assert_eq!(stops(&h), 1);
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
