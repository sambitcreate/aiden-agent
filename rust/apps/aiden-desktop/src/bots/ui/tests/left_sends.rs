//! A message to a paired computer's Bot whose chat the person left before the answer (`send` in
//! `renderer/main/remote-bot-chat-view.tsx:557` runs on after its view is gone).

use aiden_feature_bots_pages::remote_bot_chat_view::RemoteBotAttachment;

use super::remote_bot_composer::{follow, opened};
use super::*;

const CHAT: &str = "/host/host-studio/bots/bot-remote-1/chat";

fn go(h: &mut Harness<App>, path: &str) {
    h.update(|s, _| {
        s.navigate(Route::NotFound { pathname: path.to_owned() });
        s.sync();
    });
}

/// Types `words`, adds one file and sends both.
fn send(h: &mut Harness<App>, words: &str, name: &str, kind: &str, data: &str) {
    h.update(|s, _| {
        let active = s.bots_ui.remote_bot.as_mut().expect("open");
        active.state.host_features.push("bot-attachments-v1".to_owned());
        active.state.add_attachments(vec![RemoteBotAttachment {
            name: name.to_owned(),
            mime_type: if kind == "image" { "image/png" } else { "text/plain" }.to_owned(),
            kind: kind.to_owned(),
            data: data.to_owned(),
        }]);
        s.bots_ui.remote_bot_transport.recorded_effects.clear();
    });
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.type_text(words);
    h.press("Enter");
}

/// Delivers one answer of the paired computer. The real calls reach no computer here, so what they
/// report does not count.
fn answer(h: &mut Harness<App>, item: RemoteBotIncoming) {
    h.update(|s, tx| {
        let mut inbox = remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox);
        inbox.clear();
        inbox.push(item);
        drop(inbox);
        poll_remote_bot(s, tx);
    });
}

fn uploads(h: &Harness<App>) -> Vec<String> {
    let effects = &h.state().bots_ui.remote_bot_transport.recorded_effects;
    let keys = effects.iter().filter_map(|effect| match effect {
        RemoteBotChatEffect::UploadAttachment { send_key, .. } => Some(send_key.clone()),
        _ => None,
    });
    keys.collect()
}

fn messages(h: &Harness<App>) -> Vec<(String, serde_json::Value)> {
    let effects = &h.state().bots_ui.remote_bot_transport.recorded_effects;
    let sent = effects.iter().filter_map(|effect| match effect {
        RemoteBotChatEffect::BotSend { idempotency_key, body, .. } => Some((idempotency_key.clone(), body.clone())),
        _ => None,
    });
    sent.collect()
}

/// The words and the files in the open chat's box.
fn in_the_box(h: &Harness<App>) -> (String, Vec<String>) {
    let active = h.state().bots_ui.remote_bot.as_ref().expect("open");
    let files = active.state.attachments.iter().map(|file| file.name.clone()).collect();
    (active.edits.composer.text.clone(), files)
}

/// rust-only (`remote-bot-chat-view.tsx:594-625`): the picture goes up, and then the message with it,
/// although the person has opened something else, or has come back, meanwhile.
#[test]
fn a_message_with_a_picture_reaches_the_paired_bot_after_the_person_left() {
    for back in [false, true] {
        let (_dir, mut h) = opened("idle");
        send(&mut h, "What is wrong here?", "Pasted image.png", "image", "AAAA");
        let [key] = uploads(&h).try_into().expect("one picture on its way");
        go(&mut h, BOTS_PATH);
        assert!(h.state().bots_ui.remote_bot.is_none());
        if back {
            go(&mut h, CHAT);
            let active = h.state().bots_ui.remote_bot.as_ref().expect("open again");
            assert_eq!(active.state.pending_sends.len(), 1, "the message still shows as on its way");
        }
        assert!(messages(&h).is_empty());
        answer(&mut h, RemoteBotIncoming::PhotoUploaded { send_key: key.clone(), result: Ok(Some("up-1".to_owned())) });
        let body = serde_json::json!({ "text": "What is wrong here?", "attachmentIds": ["up-1"] });
        assert_eq!(messages(&h), [(key.clone(), body)]);

        answer(&mut h, RemoteBotIncoming::SendResult { key, result: Ok(()) });
        go(&mut h, CHAT);
        assert_eq!(in_the_box(&h), (String::new(), Vec::new()));
        assert!(h.state().live_toasts().is_empty());
    }
}

/// rust-only (`composer.tsx:2205-2212`): a message refused after the person left says so, and its words
/// and files are back in that Bot's box, before what waits there.
#[test]
fn a_message_the_paired_mac_refused_after_the_person_left_waits_in_its_box() {
    for back in [false, true] {
        let (_dir, mut h) = opened("idle");
        send(&mut h, "Read this", "note.txt", "text", "Lentils");
        let [(key, _)] = messages(&h).try_into().expect("one message on its way");
        h.type_text("And then?");
        go(&mut h, BOTS_PATH);
        if back {
            go(&mut h, CHAT);
        }
        let error = RemoteCallError::new("unavailable", "Studio is offline.");
        answer(&mut h, RemoteBotIncoming::SendResult { key, result: Err(error) });
        let notices = h.state().live_toasts();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(format!("{notices:?}").contains("Studio is offline."), "{notices:?}");
        go(&mut h, CHAT);
        assert_eq!(in_the_box(&h), ("Read this\n\nAnd then?".to_owned(), vec!["note.txt".to_owned()]));
        let active = h.state().bots_ui.remote_bot.as_ref().expect("open");
        assert!(active.state.pending_sends.is_empty());
    }
}

/// rust-only (`remote-bot-chat-view.tsx:637`): a message the paired computer may have taken goes again
/// under its key, so the Bot never gets it twice.
#[test]
fn a_message_that_may_have_arrived_is_sent_again_under_its_key_after_the_person_left() {
    let (_dir, mut h) = opened("idle");
    send(&mut h, "Read this", "note.txt", "text", "Lentils");
    let [first] = messages(&h).try_into().expect("one message on its way");
    go(&mut h, BOTS_PATH);
    let error = RemoteCallError::new("outcome_unknown", "");
    answer(&mut h, RemoteBotIncoming::SendResult { key: first.0.clone(), result: Err(error) });
    go(&mut h, CHAT);
    h.settle();
    follow(&mut h, "idle");
    h.update(|s, _| s.bots_ui.remote_bot_transport.recorded_effects.clear());
    h.focus(crate::bots::composer_sync::REMOTE_BOX);
    h.press("Enter");
    assert_eq!(messages(&h), [first]);
}

/// The saved words of the paired Bot's box, as an Aiden that opens now would read them.
fn after_a_restart(h: &Harness<App>) -> String {
    let store =
        aiden_composer_core::draft_store::DraftStore::new(UiStateDraftStorage::new(h.state().paths.user_data.clone()));
    store.load(&remote_bot_draft_key("host-studio", "bot-remote-1")).text
}

/// rust-only (`markComposerSubmission` and `settleComposerSubmission`,
/// renderer/lib/composer-draft-store.ts:142-165): when Aiden closes before the paired computer has
/// taken a message, its words are in the box again; once it has them, they are gone.
#[test]
fn the_words_on_their_way_outlive_the_app_until_the_paired_computer_has_them() {
    for left in [false, true] {
        let (_dir, mut h) = opened("idle");
        send(&mut h, "What is wrong here?", "Pasted image.png", "image", "AAAA");
        let [key] = uploads(&h).try_into().expect("one picture on its way");
        assert_eq!(in_the_box(&h).0, "");
        assert_eq!(after_a_restart(&h), "What is wrong here?");
        if left {
            go(&mut h, BOTS_PATH);
            assert_eq!(after_a_restart(&h), "What is wrong here?");
            // Opened again meanwhile, the message shows once: on its way, not in the box.
            go(&mut h, CHAT);
            assert_eq!(in_the_box(&h).0, "");
            go(&mut h, BOTS_PATH);
        }
        answer(&mut h, RemoteBotIncoming::PhotoUploaded { send_key: key.clone(), result: Ok(Some("up-1".to_owned())) });
        assert_eq!(after_a_restart(&h), "What is wrong here?");
        answer(&mut h, RemoteBotIncoming::SendResult { key, result: Ok(()) });
        assert_eq!(after_a_restart(&h), "");
        go(&mut h, CHAT);
        assert_eq!(in_the_box(&h).0, "");
    }
}

/// rust-only (`loadComposerDraft`, renderer/lib/composer-draft-store.ts:121): what was typed since
/// stays the draft while the message goes, and after it arrived.
#[test]
fn words_typed_while_a_message_goes_stay_the_draft() {
    let (_dir, mut h) = opened("idle");
    send(&mut h, "Read this", "note.txt", "text", "Lentils");
    let [(key, _)] = messages(&h).try_into().expect("one message on its way");
    h.type_text("And then?");
    assert_eq!(after_a_restart(&h), "And then?");
    go(&mut h, BOTS_PATH);
    go(&mut h, CHAT);
    assert_eq!(in_the_box(&h).0, "And then?");
    answer(&mut h, RemoteBotIncoming::SendResult { key, result: Ok(()) });
    assert_eq!(in_the_box(&h).0, "And then?");
    assert_eq!(after_a_restart(&h), "And then?");
}

/// rust-only: words nobody sent are on disk after a pause in typing, and at once when Aiden quits
#[test]
fn unsent_words_for_a_paired_bot_outlive_the_app() {
    for quits in [false, true] {
        let (_dir, mut h) = opened("idle");
        let clock = std::sync::Arc::new(aiden_core::FakeClock::new(1_000_000));
        h.update(|s, _| s.env.clock = clock.clone());
        h.focus(crate::bots::composer_sync::REMOTE_BOX);
        h.type_text("Not yet sent");
        assert_eq!(after_a_restart(&h), "", "typing alone writes nothing");
        if quits {
            h.update(|s, _| drop(crate::composer::drafts::save_on_quit(s)));
        } else {
            clock.advance(400);
            h.update(|s, tx| {
                poll_remote_bot(s, tx);
            });
        }
        assert_eq!(after_a_restart(&h), "Not yet sent");
    }
}
