//! F-D on a paired phone: a helper's card carries what it decides on. A phone that shows full cards
//! sees the exact command and may allow it; one that does not is told to use the computer
//! (`aiden-remote-host-run-service.ts` `phoneMayAllow`). Nobody can allow a run's whole grant there.

use std::process::Command;

use aiden_e2e::AppHarness;
use aiden_json::Value;

use super::{call, scenario, shell_only};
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
    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();
    let runs = app.state().services.host_runs.list();
    let run = runs
        .into_iter()
        .find(|run| run.chat_id == chat_id && !run.pending_approval_ids.is_empty())
        .expect("the run waits on the helper's card");
    (run.run_id.clone(), run.pending_approval_ids[0].clone())
}

fn answer(port: u32, credential: &str, run: &(String, String), key: &str, decision: &str) -> (u16, Value) {
    post(
        port,
        &format!("/runs/{}/approvals/{}/respond", run.0, run.1),
        credential,
        key,
        &aiden_json::json!({ "decision": decision }),
    )
}

/// What the phone's live view of the run has sent so far.
fn run_events(port: u32, credential: &str, run_id: &str) -> String {
    let output = Command::new("curl")
        .args(["-s", "-k", "-N", "--max-time", "3", "-H", "aiden-protocol-version: 1", "-H"])
        .arg(format!("authorization: Bearer {credential}"))
        .arg(format!("https://127.0.0.1:{port}/api/aiden/v1/runs/{run_id}/events"))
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
