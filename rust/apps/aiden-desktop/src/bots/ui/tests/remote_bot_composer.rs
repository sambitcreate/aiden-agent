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
    follow(&mut h, state);
    (dir, h)
}

/// The paired computer shares the chat that just opened.
pub(super) fn follow(h: &mut Harness<App>, state: &str) {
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
        let inbox = &s.bots_ui.remote_bot_transport.inbox;
        // The real call has no computer to reach here; only this answer counts.
        remote_bot_lock(inbox).retain(|item| !matches!(item, RemoteBotIncoming::SendResult { .. }));
        remote_bot_lock(inbox).push(RemoteBotIncoming::SendResult { key: key.to_owned(), result });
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

/// A message that is only looked at with the up arrow is nobody's draft when the person leaves.
#[test]
fn a_message_that_was_only_looked_at_does_not_become_the_paired_bots_draft() {
    let (_dir, mut h) = opened("idle");
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.press("ArrowUp");
    h.settle();
    assert_eq!(boxed(&h), "Second ask");
    h.update(|s, _| {
        s.navigate(Route::NotFound { pathname: "/bots".to_owned() });
        s.sync();
    });
    h.settle();
    assert!(h.state().bots_ui.remote_bot.is_none(), "the chat was left");
    h.update(|s, _| {
        s.navigate(Route::NotFound { pathname: "/host/host-studio/bots/bot-remote-1/chat".to_owned() });
        s.sync();
    });
    h.settle();
    follow(&mut h, "idle");
    assert_eq!(boxed(&h), "");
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

/// rust-only (`handlePaste` and `handleDrop` at renderer/components/composer.tsx:2920 and 2953, which
/// `remote-bot-chat-view.tsx` mounts): files and pictures reach a paired computer's Bot.
#[test]
fn files_pasted_and_dropped_reach_a_paired_macs_bot() {
    let (dir, mut h) = opened("idle");
    h.update(|s, tx| {
        crate::app::poll(s, 0.0, tx);
        s.bots_ui.remote_bot_transport.recorded_effects.clear();
    });
    h.settle();
    let attached = |h: &Harness<App>| -> Vec<(String, String)> {
        let active = h.state().bots_ui.remote_bot.as_ref().expect("open");
        active.state.attachments.iter().map(|file| (file.name.clone(), file.kind.clone())).collect()
    };
    let icon = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../resources/app-icon.png");
    let picture = rune::ClipboardImage::from_png(std::fs::read(icon).expect("the app icon")).expect("a picture");
    message_box(&mut h, "Use these.");
    h.rt.paste_content(rune::ClipboardContent::default().with_image(picture));
    h.settle();
    assert_eq!(attached(&h), [("Pasted image.png".to_owned(), "image".to_owned())]);
    assert_eq!(boxed(&h), "Use these.");

    let note = dir.path().join("pantry.txt");
    std::fs::write(&note, "Lentils and rice").expect("write a note");
    let rect = h.by_key("rb-composer-card").expect("the message box").info.rect;
    let middle = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
    let sign = |h: &Harness<App>| h.by_key("rb-composer-drop-sign").is_some();
    h.rt.drag_files(vec![note.clone()], Some(middle));
    h.advance(16.0);
    assert!(sign(&h), "the box says that it takes them");
    h.rt.drag_files_leave();
    h.advance(16.0);
    assert!(!sign(&h));
    h.rt.drag_files(vec![note.clone()], Some(middle));
    h.advance(16.0);
    h.rt.drop_files(vec![note], Some(middle));
    h.advance(16.0);
    assert!(!sign(&h), "they are in the box now");
    assert_eq!(attached(&h)[1], ("pantry.txt".to_owned(), "text".to_owned()));

    let menu = dir.path().join("menu.pdf");
    std::fs::write(&menu, aiden_testkit::pdf::pdf(&["Soup"])).expect("write a PDF");
    h.rt.drop_files(vec![menu], Some(middle));
    h.advance(16.0);
    assert_eq!(attached(&h).len(), 2, "a paired computer's Bot takes no PDF either");
    let refusal = "Bots take photos and text files for now.";
    assert!(h.elements().iter().any(|element| element.text.as_deref() == Some(refusal)));

    // The paired chat's own limits hold.
    let many = (0..30).map(|i| {
        let path = dir.path().join(format!("more-{i}.txt"));
        std::fs::write(&path, "more").expect("write a note");
        path
    });
    h.rt.drop_files(many.collect(), Some(middle));
    h.advance(16.0);
    assert_eq!(attached(&h).len(), aiden_shared::attachment_contract::MAX_ATTACHMENTS_PER_MESSAGE);

    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.press("Enter");
    h.settle();
    // The picture goes up first; the message with the files' words follows it.
    let ui = &h.state().bots_ui;
    let pictures = ui.remote_bot_transport.recorded_effects.iter().filter(|effect| {
        matches!(effect, RemoteBotChatEffect::UploadAttachment { body, .. } if body["mimeType"] == "image/png")
    });
    assert_eq!(pictures.count(), 1);
    let active = ui.remote_bot.as_ref().expect("open");
    let [sent] = active.state.pending_sends.as_slice() else { panic!("one message on its way") };
    assert!(sent.text.starts_with("Use these.") && sent.text.contains("Lentils and rice"));
    assert!(active.state.attachments.is_empty(), "the box is empty after the send");
}

/// The paired Bot waits for an answer to one tool call.
fn asks(h: &mut Harness<App>, seq: u64, wait_id: &str) {
    use aiden_feature_bots_pages::remote_bot_session::{RemoteBotApproval, RemoteBotEventKind};
    let approval = RemoteBotApproval {
        wait_id: wait_id.to_owned(),
        tool_call_id: wait_id.to_owned(),
        tool_name: "shell".to_owned(),
        summary: format!("Run {wait_id}"),
        can_allow: true,
    };
    h.update(|s, tx| {
        let event = RemoteBotSessionEvent {
            bot_id: "bot-remote-1".to_owned(),
            epoch: "epoch-1".to_owned(),
            seq,
            kind: RemoteBotEventKind::Approval(Some(approval)),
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
}

/// ⌘↩ (`allow`) or ⌘⌫ as a window host delivers it.
fn answer_key(h: &mut Harness<App>, allow: bool, repeat: bool) {
    // The app under test runs as on a Mac (`base_app`).
    let mods = rune::Mods { cmd: true, logo: true, ..rune::Mods::default() };
    let (code, key) = if allow {
        (rune::PhysicalKeyCode::Enter, rune::Key::Enter)
    } else {
        (rune::PhysicalKeyCode::Backspace, rune::Key::Backspace)
    };
    let consumed_mods = rune::Mods::default();
    let input = rune::PhysicalInput::Key { key: code, mods, pressed: true, repeat, text: None, consumed_mods };
    h.rt.physical_key_input(input, rune::KeyEvent { key, mods }, None);
    h.settle();
}

/// The answers sent to the paired computer: which approval, and what was said.
fn answers(h: &Harness<App>) -> Vec<(String, String)> {
    let effects = &h.state().bots_ui.remote_bot_transport.recorded_effects;
    let sent = effects.iter().filter_map(|effect| match effect {
        RemoteBotChatEffect::RespondApproval { resource_id, body, .. } => {
            Some((resource_id.clone(), body["decision"].as_str().unwrap_or_default().to_owned()))
        }
        _ => None,
    });
    sent.collect()
}

fn said(wait_id: &str, decision: &str) -> (String, String) {
    (wait_id.to_owned(), decision.to_owned())
}

/// rust-only (`approvalShortcutForKey` refuses a repeat, renderer/lib/approval-shortcuts.ts:24): a held
/// ⌘↩ allows the approval it was pressed on, never the paired Bot's next one.
#[test]
fn a_held_key_answers_only_the_paired_card_it_was_pressed_on() {
    let (_dir, mut h) = opened("running");
    asks(&mut h, 2, "wait-1");
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    answer_key(&mut h, true, false);
    assert_eq!(answers(&h), [said("wait-1", "allow")]);
    asks(&mut h, 3, "wait-2");
    assert!(h.by_key("rb-approval-card").is_some(), "the next approval is on show");
    answer_key(&mut h, true, true);
    answer_key(&mut h, true, true);
    assert_eq!(answers(&h), [said("wait-1", "allow")], "the held key did not allow the next one");

    // A press that was made on the first card does nothing to the second.
    for action in [
        RemoteBotChatAction::ApprovalShortcut { wait_id: "wait-1".to_owned(), allow: true },
        RemoteBotChatAction::AnswerApproval { wait_id: "wait-1".to_owned(), decision: "allow".to_owned() },
    ] {
        h.update(|s, _| handle_remote_bot_action(s, "host-studio", "bot-remote-1", action));
    }
    assert_eq!(answers(&h), [said("wait-1", "allow")]);
    answer_key(&mut h, true, false);
    assert_eq!(answers(&h), [said("wait-1", "allow"), said("wait-2", "allow")], "a new press answers it");
}

/// rust-only (`approvalShortcutTargetIsFree`, renderer/lib/approval-shortcuts.ts:67-79): the two keys
/// answer a paired Bot from anywhere on its page, but not from the find field or with words in the box.
#[test]
fn the_approval_keys_answer_a_paired_bot_from_the_whole_page() {
    let (_dir, mut h) = opened("running");
    asks(&mut h, 2, "wait-1");
    h.focus("rb-voice");
    let away = h.focused().expect("a button has the keyboard");
    assert!(away.contains("rb-voice"), "{away}");
    answer_key(&mut h, false, false);
    assert_eq!(answers(&h), [said("wait-1", "deny")]);

    asks(&mut h, 3, "wait-2");
    h.press("mod+f");
    h.settle();
    h.type_text("ask");
    answer_key(&mut h, true, false);
    answer_key(&mut h, false, false);
    assert_eq!(answers(&h).len(), 1, "the find field has the keys");
    h.press("Escape");
    h.settle();

    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.type_text("Hm");
    h.focus("rb-voice");
    answer_key(&mut h, true, false);
    assert_eq!(answers(&h).len(), 1, "the message box holds words");
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.press("Backspace");
    h.press("Backspace");
    h.focus("rb-voice");
    answer_key(&mut h, true, false);
    assert_eq!(answers(&h), [said("wait-1", "deny"), said("wait-2", "allow")]);
}
