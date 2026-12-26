//! The card of a helper that works in the background stays for as long as the helper waits: after its
//! chat's turn ended, and when the person leaves the chat and comes back. This is a deliberate
//! difference: main settles the card as cancelled at the end of the turn (`llm-client.ts:1420-1436`
//! `settleGeneration`) and fails a later one at once (`llm-client.ts:1460-1481`).

use aiden_e2e::AppHarness;
use aiden_fake_provider::ToolScenarioHandle;

use super::connector_cards::add_connector;
use super::{Mode, allow_button, call, launch, scenario};

pub(super) const DONE: &str = "The helper is on it.";

/// Sends a turn that starts one background scout, which sends each of `mails` (every one asks), then
/// runs the command `lead` itself.
pub(super) fn start_background(app: &mut AppHarness, mails: &[&str], lead: Option<&str>) -> ToolScenarioHandle {
    let marker = "E2E background helper with a card";
    let mail =
        |text: &&str| call("mcp__mail__send_mail", aiden_json::json!({ "to": "sam@example.test", "text": text }));
    let child = scenario(app, marker, mails.iter().map(mail).collect(), "The background helper is done.");
    let prompt = "Helper permissions: do this in the background.";
    let mut calls = vec![call(
        "subagent",
        aiden_json::json!({
            "execution": "background",
            "capabilities": {
                "workspaceRead": false, "workspaceWrite": false, "web": false, "mcp": [],
                "mcpMutations": [{ "serverId": "mail", "tools": ["send_mail"] }]
            },
            "tasks": [{ "role": "scout", "label": "Send them", "task": marker }]
        }),
    )];
    calls.extend(lead.map(|command| {
        call("run_command", aiden_json::json!({ "command": command, "description": "Wait for a file" }))
    }));
    scenario(app, prompt, calls, DONE);
    app.send_with_button(prompt);
    child
}

/// The chat's runs that wait on a card, as the Inbox and the phones list them.
fn waiting_runs(app: &AppHarness) -> usize {
    let runs = app.state().services.host_runs.list();
    runs.iter().filter(|run| !run.state.is_terminal() && !run.pending_approval_ids.is_empty()).count()
}

#[test]
fn a_background_helpers_card_outlives_the_turn_and_leaving_the_chat() {
    // In Full the chat's own commands do not ask; a helper's connector calls do.
    let mut app = launch(Mode::Full);
    let fake = add_connector(&app, &["send_mail"]);
    let wait = "while [ ! -f go.txt ] && [ -d \"$PWD\" ]; do sleep 0.1; done";
    let child = start_background(&mut app, &["first mail", "second mail"], Some(wait));
    app.wait_until("the helper's card in the turn", |a| allow_button(a).is_some());
    assert!(app.button("Stop generating").is_some(), "the turn goes on");
    std::fs::write(app.workspace_dir().join("go.txt"), "go").expect("let the turn end");
    app.wait_until("the turn ends", |a| a.has_text_containing(DONE) && a.button("Stop generating").is_none());
    app.wait_until("the card waits on a run of its own", |a| waiting_runs(a) == 1);
    assert!(allow_button(&app).is_some(), "the card is still there");
    assert!(super::screen(&app).contains("first mail"));

    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    assert!(allow_button(&app).is_none(), "the new chat has no card");
    assert_eq!(waiting_runs(&app), 1, "the helper still waits");
    crate::local_host_adapter::open_chat(&mut app, &chat_id);
    app.wait_until("the card again", |a| allow_button(a).is_some());
    app.click_button("Allow once");

    // The next one is first asked long after the turn ended.
    app.wait_until("the second mail's card", |a| a.has_text_containing("second mail") && allow_button(a).is_some());
    assert_eq!(fake.called_tools().len(), 1, "the allowed mail was sent");
    assert_eq!(waiting_runs(&app), 1);
    app.click_button("Allow once");
    app.wait_until("the helper is done", |_| child.state().completed);
    assert_eq!(fake.called_tools().len(), 2, "the allowed mail was sent");
    app.wait_until("nothing waits any more", |a| waiting_runs(a) == 0 && allow_button(a).is_none());
}

/// A new turn of the chat does not take the card away either, and neither card hides the other.
#[test]
fn a_background_helpers_card_stays_through_the_next_turn() {
    let mut app = launch(Mode::Full);
    let fake = add_connector(&app, &["send_mail"]);
    let child = start_background(&mut app, &["first mail"], None);
    app.wait_until("the turn ends", |a| a.has_text_containing(DONE) && a.button("Stop generating").is_none());
    app.wait_until("the card", |a| {
        assert!(!child.state().completed, "the helper did not wait: {:?}", child.state().results);
        allow_button(a).is_some() && waiting_runs(a) == 1
    });
    let prompt = "Helper permissions: one more question.";
    scenario(&app, prompt, Vec::new(), "Answered in between.");
    app.send_with_button(prompt);
    app.wait_until("the next turn ends", |a| {
        a.has_text_containing("Answered in between.") && a.button("Stop generating").is_none()
    });
    app.wait_until("the card still waits", |a| allow_button(a).is_some() && waiting_runs(a) == 1);
    app.click_button("Deny");
    app.wait_until("the helper is done", |_| child.state().completed);
    assert!(fake.called_tools().is_empty(), "the refused mail was not sent");
    app.wait_until("nothing waits any more", |a| waiting_runs(a) == 0 && allow_button(a).is_none());
}
