//! F-D on a paired phone: a helper's card carries what it decides on. A phone that shows full cards
//! sees the exact command and may allow it; one that does not is told to use the computer
//! (`aiden-remote-host-run-service.ts` `phoneMayAllow`). Nobody can allow a run's whole grant there.

use std::process::Command;

use aiden_e2e::AppHarness;
use aiden_json::Value;

use super::background_cards::start_background;
use super::connector_cards::add_connector;
use super::{call, scenario, shell_only};
use crate::local_host_adapter::{create_chat, open_chat, phone_turn, stream_until_end};
use crate::remote_window_approval::{launch_and_pair, post, text};

const DONE: &str = "The lead has its answer.";

/// Starts one helper that runs `command` and waits for its card; returns the run and the card's id.
fn ask_for_command(app: &mut AppHarness, role: &str, command: &str) -> (String, String) {
    let marker = format!("E2E phone card child ({role})");
    scenario(
        app,
        &marker,
        vec![call("run_command", aiden_json::json!({ "command": command }))],
        "The child is finished.",
    );
    let prompt = format!("Helper permissions: a {role} for the phone.");
    scenario(
        app,
        &prompt,
        vec![call(
            "subagent",
            aiden_json::json!({
                "execution": "foreground",
                "capabilities": shell_only(),
                "tasks": [{ "role": role, "label": "Check the notes", "task": marker }]
            }),
        )],
        DONE,
    );
    app.send_with_button(&prompt);
    app.wait_until("the helper's card", |a| super::allow_button(a).is_some());
    waiting_run(app).expect("the run waits on the helper's card")
}

/// The run of the open chat that waits on a card, with the card's id.
pub(super) fn waiting_run(app: &AppHarness) -> Option<(String, String)> {
    let chat_id = app.state().open_chat_id()?;
    let mut runs = app.state().services.host_runs.list().into_iter();
    let run =
        runs.find(|run| run.chat_id == chat_id && !run.state.is_terminal() && !run.pending_approval_ids.is_empty())?;
    Some((run.run_id.clone(), run.pending_approval_ids[0].clone()))
}

/// The phone shows full cards from here on.
pub(super) fn show_full_cards(port: u32, credential: &str) {
    let accepts = aiden_json::json!({"accepts": ["runs:control", "runs:observe", "approval:cards"]});
    let (status, negotiated) = post(port, "/device/capabilities", credential, "negotiate-key-cards003", &accepts);
    assert_eq!(status, 200, "negotiate: {negotiated:?}");
}

pub(super) fn answer(port: u32, credential: &str, run: &(String, String), key: &str, decision: &str) -> (u16, Value) {
    post(
        port,
        &format!("/runs/{}/approvals/{}/respond", run.0, run.1),
        credential,
        key,
        &aiden_json::json!({ "decision": decision }),
    )
}

/// What the phone's live view of the run has sent so far.
pub(super) fn run_events(port: u32, credential: &str, run_id: &str) -> String {
    events_of(port, credential, &format!("/runs/{run_id}/events"))
}

/// What the event stream at `path` has sent so far.
pub(super) fn events_of(port: u32, credential: &str, path: &str) -> String {
    let output = Command::new("curl")
        .args(["-s", "-k", "-N", "--max-time", "3", "-H", "aiden-protocol-version: 1", "-H"])
        .arg(format!("authorization: Bearer {credential}"))
        .arg(format!("https://127.0.0.1:{port}/api/aiden/v1{path}"))
        .output()
        .expect("curl runs");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn a_phone_sees_a_helpers_exact_command_before_it_may_allow_it() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    let command = "echo phone-allowed > phone.txt";
    let run = ask_for_command(&mut app, "scout", command);

    let (status, refused) = answer(port, &credential, &run, "helper-card-key-0001", "allow");
    assert_eq!(status, 403, "a phone that cannot show the command may not allow it: {refused:?}");

    let (status, negotiated) = post(
        port,
        "/device/capabilities",
        &credential,
        "negotiate-key-cards001",
        &aiden_json::json!({"accepts": ["runs:control", "runs:observe", "approval:cards"]}),
    );
    assert_eq!(status, 200, "negotiate: {negotiated:?}");
    let events = run_events(port, &credential, &run.0);
    assert!(events.contains(command), "the phone's card shows the command: {events}");

    let (status, answered) = answer(port, &credential, &run, "helper-card-key-0002", "allow");
    assert_eq!(status, 200, "{answered:?}");
    assert_eq!(text(&answered, "decision"), "allow");
    app.wait_until("the turn ends", |a| a.has_text_containing(DONE));
    assert!(app.button("Allow once").is_none(), "the window's card leaves");
    assert!(app.workspace_dir().join("phone.txt").exists(), "the allowed command ran");
}

#[test]
fn a_phone_may_refuse_a_run_grant_but_not_allow_it() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    let (status, _) = post(
        port,
        "/device/capabilities",
        &credential,
        "negotiate-key-cards002",
        &aiden_json::json!({"accepts": ["runs:control", "runs:observe", "approval:cards"]}),
    );
    assert_eq!(status, 200);
    let run = ask_for_command(&mut app, "implementer", "echo never > never.txt");
    let (status, refused) = answer(port, &credential, &run, "helper-grant-key-0001", "allow");
    assert_eq!(status, 403, "{refused:?}");
    let (status, denied) = answer(port, &credential, &run, "helper-grant-key-0002", "deny");
    assert_eq!(status, 200, "{denied:?}");
    app.wait_until("the turn ends", |a| a.has_text_containing(DONE));
    assert!(!app.workspace_dir().join("never.txt").exists(), "the refused command did not run");
}

/// A background helper's card reaches the phone after the turn ended too: the one that was open then,
/// and one that is first asked later.
#[test]
fn a_phone_answers_a_background_helpers_cards_after_the_turn_ended() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    show_full_cards(port, &credential);
    let fake = add_connector(&app, &["send_mail"]);
    let child = start_background(&mut app, &["first mail", "second mail"], None);
    app.wait_until("the turn ends", |a| {
        a.has_text_containing(super::background_cards::DONE) && a.button("Stop generating").is_none()
    });
    let mut answered = Vec::new();
    for (number, text) in ["first mail", "second mail"].into_iter().enumerate() {
        app.wait_until("a card that waits", |a| {
            super::allow_button(a).is_some()
                && waiting_run(a).is_some_and(|(_, id)| !answered.contains(&id))
                && a.has_text_containing(text)
        });
        let run = waiting_run(&app).expect("the card's run");
        let events = run_events(port, &credential, &run.0);
        assert!(events.contains(text), "the phone's card shows what is sent: {events}");
        let (status, answer) = answer(port, &credential, &run, &format!("background-card-key-000{number}"), "allow");
        assert_eq!(status, 200, "{answer:?}");
        answered.push(run.1);
    }
    app.wait_until("the helper is done", |_| child.state().completed);
    assert_eq!(fake.called_tools(), ["send_mail", "send_mail"], "the allowed calls went out");
    app.wait_until("the window's card leaves", |a| super::allow_button(a).is_none());
}

/// The window only looks at a phone's run (`chat-pane.tsx` detaches its own cards): when it leaves
/// the chat, the helper's card stays with the phone.
#[test]
fn leaving_the_chat_in_the_window_keeps_a_phones_own_helper_card() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    show_full_cards(port, &credential);
    let chat_id = create_chat(port, &credential);
    open_chat(&mut app, &chat_id);
    let marker = "E2E helper of a phone's turn";
    let command = "echo phone-run > phone-run.txt";
    scenario(&app, marker, vec![call("run_command", aiden_json::json!({ "command": command }))], "The child is done.");
    let prompt = "Helper permissions: a helper for the phone's own turn.";
    scenario(
        &app,
        prompt,
        vec![call(
            "subagent",
            aiden_json::json!({
                "execution": "foreground",
                "capabilities": shell_only(),
                "tasks": [{ "role": "scout", "label": "Check the notes", "task": marker }]
            }),
        )],
        DONE,
    );
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-helper001", prompt);
    app.wait_until("the helper's card in the window", |a| super::allow_button(a).is_some());
    let run = waiting_run(&app).expect("the phone's run waits");
    assert_eq!(run.0, stream);
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    let (status, answered) = answer(port, &credential, &run, "phone-helper-key-0001", "allow");
    assert_eq!(status, 200, "{answered:?}");
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the phone's run ends: {events}");
    assert!(app.workspace_dir().join("phone-run.txt").exists(), "the allowed command ran");
}
