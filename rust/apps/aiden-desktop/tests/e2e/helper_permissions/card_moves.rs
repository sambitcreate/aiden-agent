//! Rust-only: the card of a helper that works in the background while its chat runs another turn. It
//! moves to that turn's run, where the window and the paired phones look for it, and it stays the
//! helper's own: neither the turn's card lifetime nor its Stop answers it.

use aiden_chat_orchestration::owed_turn_approvals::OWED_TURN_PROMPT_LIFETIME_MS;
use aiden_e2e::AppHarness;
use aiden_json::Value;

use super::background_cards::{DONE, start_background};
use super::connector_cards::add_connector;
use super::phone_cards::{answer, events_of, run_events, show_full_cards, waiting_run};
use super::{Mode, allow_button, call, launch, scenario};
use crate::local_host_adapter::{phone_turn, stream_until_end};
use crate::remote_window_approval::{get, launch_and_pair, post, text};

/// The turn has ended and the helper's card for `mail` waits on.
pub(super) fn wait_for_card_between_turns(app: &mut AppHarness, mail: &str) {
    app.wait_until("the turn ends", |a| a.has_text_containing(DONE) && a.button("Stop generating").is_none());
    app.wait_until("the helper's card", |a| {
        allow_button(a).is_some() && a.has_text_containing(mail) && waiting_run(a).is_some()
    });
}

/// The window starts another turn: the phone sees the card on that run and may allow it there.
#[test]
fn a_phone_answers_a_background_card_during_the_windows_next_turn() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    show_full_cards(port, &credential);
    let fake = add_connector(&app, &["send_mail"]);
    let child = start_background(&mut app, &["first mail"], None);
    wait_for_card_between_turns(&mut app, "first mail");
    let between = waiting_run(&app).expect("the card's own run");

    let prompt = "Helper permissions: a long answer in between.";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue");
    app.send_with_button(prompt);
    reply.push("Still writing.");
    app.wait_until("the next turn", |a| a.has_text_containing("Still writing."));
    let run = waiting_run(&app).expect("the card waits on the new turn's run");
    assert_ne!(run.0, between.0);
    let events = run_events(port, &credential, &run.0);
    assert!(events.contains("first mail"), "the phone sees the card during the turn: {events}");
    let (status, answered) = answer(port, &credential, &run, "next-turn-key-window01", "allow");
    assert_eq!(status, 200, "{answered:?}");
    app.wait_until("the helper is done", |_| child.state().completed);
    assert_eq!(fake.called_tools(), ["send_mail"], "the allowed call went out");
    app.wait_until("the window's card leaves", |a| allow_button(a).is_none());
    reply.finish(false);
    app.wait_until("the turn ends", |a| a.button("Stop generating").is_none());
}

/// The approval the phone's own stream waits on.
fn stream_approval(port: u32, credential: &str, stream: &str) -> Option<Value> {
    let (status, body) = get(port, &format!("/streams/{stream}/approval"), credential);
    assert_eq!(status, 200, "{body:?}");
    body.get("approval").filter(|approval| **approval != Value::Null).cloned()
}

/// The phone starts the next turn itself: its stream shows the card, for as long as the helper waits.
#[test]
fn a_phone_answers_a_background_card_during_its_own_next_turn() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    show_full_cards(port, &credential);
    let fake = add_connector(&app, &["send_mail"]);
    let child = start_background(&mut app, &["first mail", "second mail"], None);
    wait_for_card_between_turns(&mut app, "first mail");
    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();

    let prompt = "Helper permissions: the phone asks for more.";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue");
    let stream = phone_turn(port, &credential, &chat_id, "next-turn-key-phone001", prompt);
    reply.push("Still writing.");
    app.wait_until("the phone's turn in the window", |a| a.has_text_containing("Still writing."));
    assert_eq!(waiting_run(&app).expect("the card's run").0, stream);
    let first = stream_approval(port, &credential, &stream).expect("the phone's stream has the card");
    assert!(aiden_json::to_string(&first).contains("first mail"), "{first:?}");
    // Phones drop a card when the stream says it runs again.
    let events = events_of(port, &credential, &format!("/streams/{stream}/events"));
    let asked = events.rfind("approval_required").max(events.rfind("waiting_for_approval"));
    assert!(asked > events.rfind("\"state\":\"running\""), "{events}");

    // Answered in the window: the phone's stream lets go of it, and shows the helper's next one.
    app.click_button("Allow once");
    app.wait_until("the second mail's card", |a| a.has_text_containing("second mail") && allow_button(a).is_some());
    let second = stream_approval(port, &credential, &stream).expect("the second card");
    assert!(aiden_json::to_string(&second).contains("second mail"), "{second:?}");

    // A phone's own cards are refused after five minutes; the helper still waits.
    app.advance_clock(6 * 60_000);
    let waiting = stream_approval(port, &credential, &stream).expect("the card has no such lifetime");
    let (status, answered) = post(
        port,
        &format!("/approvals/{}/respond", text(&waiting, "approvalId")),
        &credential,
        "next-turn-key-phone002",
        &aiden_json::json!({ "decision": "allow" }),
    );
    assert_eq!(status, 200, "{answered:?}");
    app.wait_until("the helper is done", |_| child.state().completed);
    assert_eq!(fake.called_tools(), ["send_mail", "send_mail"], "both allowed calls went out");
    assert!(stream_approval(port, &credential, &stream).is_none());
    reply.finish(false);
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the phone's turn ends: {events}");
}

/// A turn that Aiden starts itself refuses its own cards after five minutes, not the helper's.
#[test]
fn a_background_card_outlives_the_lifetime_of_an_owed_turns_cards() {
    let mut app = launch(Mode::Full);
    let fake = add_connector(&app, &["send_mail"]);
    let child = start_background(&mut app, &["first mail"], None);
    wait_for_card_between_turns(&mut app, "first mail");
    let prompt = "Helper permissions: input nobody read.";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue");
    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();
    crate::owed_turn_approval::start_owed_turn(&app, &chat_id, prompt);
    reply.push("Still writing.");
    app.wait_until("the owed turn", |a| a.has_text_containing("Still writing."));
    let (run, _) = waiting_run(&app).expect("the card waits on the owed turn's run");
    assert!(app.state().services.owed_runs.contains(&run));

    app.advance_clock(OWED_TURN_PROMPT_LIFETIME_MS as u64 + 60_000);
    assert!(waiting_run(&app).is_some() && allow_button(&app).is_some(), "the helper still waits");
    app.click_button("Allow once");
    app.wait_until("the helper is done", |_| child.state().completed);
    assert_eq!(fake.called_tools(), ["send_mail"], "the allowed call went out");
    reply.finish(false);
}

/// A foreground helper that the person moves to the background is a background helper from then on:
/// the card that is open then and the ones it asks for later stay when the turn ends.
#[test]
fn a_helper_moved_to_the_background_keeps_its_cards() {
    let mut app = launch(Mode::Full);
    app.resize((1440.0, 900.0));
    let fake = add_connector(&app, &["send_mail"]);
    let marker = "E2E helper that is moved to the background";
    let mail = |text: &str| call("mcp__mail__send_mail", aiden_json::json!({ "to": "sam@example.test", "text": text }));
    let child = scenario(&app, marker, vec![mail("first mail"), mail("second mail")], "The moved helper is done.");
    let prompt = "Helper permissions: start it here, then let it go on alone.";
    let task = aiden_json::json!({
        "execution": "foreground",
        "capabilities": {
            "workspaceRead": false, "workspaceWrite": false, "web": false, "mcp": [],
            "mcpMutations": [{ "serverId": "mail", "tools": ["send_mail"] }]
        },
        "tasks": [{ "role": "scout", "label": "Send them", "task": marker }]
    });
    scenario(&app, prompt, vec![call("subagent", task)], DONE);
    app.send_with_button(prompt);
    app.wait_until("the helper's card", |a| allow_button(a).is_some());
    app.click_starting("button", "Open Send them.");
    app.wait_until("the helper can move", |a| a.button("Detach Send them to background").is_some());
    app.click_button("Detach Send them to background");
    wait_for_card_between_turns(&mut app, "first mail");
    app.click_button("Allow once");
    app.wait_until("the second mail's card", |a| a.has_text_containing("second mail") && allow_button(a).is_some());
    assert_eq!(fake.called_tools(), ["send_mail"], "the first allowed call went out");
    // A helper that started in the foreground may use the network once (main
    // subagent-foreground-persistence-v2.ts:405), so only the first mail can go out.
    app.click_button("Deny");
    app.wait_until("the helper is done", |_| child.state().completed);
    assert_eq!(fake.called_tools(), ["send_mail"], "nothing runs after a No");
    app.wait_until("nothing waits any more", |a| waiting_run(a).is_none() && allow_button(a).is_none());
}
