//! Rust-only: what ends the open card of a helper that works in the background. Once the chat is
//! deleted, the helper is stopped or Aiden quits, the card is refused at once in the window and on the
//! paired phones, and the call it asked for never runs. (Neither main nor this app can archive a chat.)

use std::sync::Arc;

use aiden_e2e::AppHarness;

use super::background_cards::start_background;
use super::card_moves::wait_for_card_between_turns;
use super::connector_cards::add_connector;
use super::phone_cards::{answer, run_events, show_full_cards, waiting_run};
use super::{Mode, allow_button, launch};
use crate::remote_window_approval::launch_and_pair;
use crate::session_end_on_delete::{chat_revision, delete_from_phone};

/// Whether any run still offers a card, as the Inbox and the phones list them.
fn a_card_waits(app: &AppHarness) -> bool {
    app.state().services.host_runs.list().iter().any(|run| !run.pending_approval_ids.is_empty())
}

#[test]
fn deleting_the_chat_in_the_window_refuses_a_background_card_everywhere() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    show_full_cards(port, &credential);
    let fake = add_connector(&app, &["send_mail"]);
    start_background(&mut app, &["first mail"], None);
    wait_for_card_between_turns(&mut app, "first mail");
    let run = waiting_run(&app).expect("the card's run");
    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();

    let mut deleted = Ok(());
    app.h.update(|s, _| deleted = aiden_shell::host::SidebarHost::delete_chat(s, &chat_id));
    deleted.expect("the window deletes the chat");
    app.wait_until("the card is refused", |a| !a_card_waits(a) && allow_button(a).is_none());
    let (status, answered) = answer(port, &credential, &run, "deleted-chat-key-0001", "allow");
    assert_ne!(status, 200, "nobody can allow it any more: {answered:?}");
    app.wait_until("the chat is deleted", |a| a.state().services.chats.get(&chat_id).is_ok_and(|chat| chat.is_none()));
    assert!(fake.called_tools().is_empty(), "nothing runs");
}

#[test]
fn deleting_the_chat_from_a_phone_refuses_a_background_card_everywhere() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    show_full_cards(port, &credential);
    let fake = add_connector(&app, &["send_mail"]);
    start_background(&mut app, &["first mail"], None);
    wait_for_card_between_turns(&mut app, "first mail");
    let run = waiting_run(&app).expect("the card's run");
    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();

    let revision = chat_revision(port, &credential, &chat_id);
    let (status, body) = delete_from_phone(port, &credential, &chat_id, &revision);
    assert_eq!(status, 204, "the phone deletes the chat: {body}");
    let (status, answered) = answer(port, &credential, &run, "deleted-chat-key-0002", "allow");
    assert_ne!(status, 200, "nobody can allow it any more: {answered:?}");
    app.wait_until("the card is refused", |a| !a_card_waits(a) && allow_button(a).is_none());
    assert!(fake.called_tools().is_empty(), "nothing runs");
}

#[test]
fn stopping_the_helper_refuses_its_card_everywhere() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    show_full_cards(port, &credential);
    let fake = add_connector(&app, &["send_mail"]);
    start_background(&mut app, &["first mail"], None);
    wait_for_card_between_turns(&mut app, "first mail");
    let run = waiting_run(&app).expect("the card's run");

    app.press("mod+shift+s");
    app.wait_until("the helper can be stopped", |a| a.button("Stop all").is_some());
    app.click_button("Stop all");
    app.wait_until("the card is refused", |a| !a_card_waits(a) && allow_button(a).is_none());
    let events = run_events(port, &credential, &run.0);
    assert!(events.contains("cancelled"), "the phone's card goes with its run: {events}");
    let (status, answered) = answer(port, &credential, &run, "stopped-helper-key-001", "allow");
    assert_ne!(status, 200, "nobody can allow it any more: {answered:?}");
    assert!(fake.called_tools().is_empty(), "nothing runs");
}

#[test]
fn quitting_refuses_a_background_card() {
    let mut app = launch(Mode::Full);
    let fake = add_connector(&app, &["send_mail"]);
    start_background(&mut app, &["first mail"], None);
    wait_for_card_between_turns(&mut app, "first mail");
    let run = waiting_run(&app).expect("the card's run");
    let runs = Arc::clone(&app.state().services.host_runs);
    let approvals = Arc::clone(&app.state().services.acp_approvals);

    let app = app.relaunch_with(|_| {
        assert!(runs.list().iter().all(|run| run.pending_approval_ids.is_empty()), "no surface offers it");
        assert!(!approvals.outlives_turn(&run.1), "the helper no longer waits");
    });
    assert!(allow_button(&app).is_none(), "the card is not asked again");
    assert!(!a_card_waits(&app));
    assert!(fake.called_tools().is_empty(), "nothing runs");
}
