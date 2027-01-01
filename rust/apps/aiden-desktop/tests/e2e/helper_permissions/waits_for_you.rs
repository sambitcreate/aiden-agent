//! rust-only: how a helper that waits on the person's approval reads in the chat and the panel.

use aiden_transcript_core::subagent_view::SubagentViewState;

use aiden_desktop::environment_ui::EnvironmentTab;

use super::{Mode, allow_button, allow_until, call, launch, scenario, shell_only};

/// chat-pane.tsx:1591-1597, message-list.tsx:448-461 and environment-panel-surface.tsx:149-155: it
/// waits on the person, and works again once they answered.
#[test]
fn a_helper_that_waits_for_an_approval_does_not_read_as_working() {
    let mut app = launch(Mode::Ask);
    let command = call("run_command", aiden_json::json!({ "command": "echo waits-for-you" }));
    scenario(&app, "Look for the note", vec![command], "The child is finished.");
    let task = aiden_json::json!({ "role": "scout", "label": "Find the note", "task": "Look for the note" });
    let arguments = aiden_json::json!({ "execution": "foreground", "capabilities": shell_only(), "tasks": [task] });
    scenario(&app, "Hand this over.", vec![call("subagent", arguments)], "The lead has its answer.");
    app.send_with_button("Hand this over.");
    app.wait_until("the helper's card", |a| allow_button(a).is_some());
    app.pump();

    let in_chat = |a: &aiden_e2e::AppHarness| -> Vec<SubagentViewState> {
        let runs = a.state().transcript.live_subagents.iter();
        runs.map(|run| aiden_transcript_core::subagent_view::snapshot_fields(run).state).collect()
    };
    assert_eq!(in_chat(&app), [SubagentViewState::NeedsAttention]);
    let said = |a: &aiden_e2e::AppHarness| {
        a.h.elements().iter().filter(|e| e.text.as_deref().is_some_and(|text| text.contains("Waiting on you"))).count()
    };
    let in_chat_only = said(&app);
    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::Subagents, tx));
    app.wait_until("the panel says so too", |a| said(a) > in_chat_only);

    // The panel lies over the card in a window this narrow.
    app.click_button("Hide Environment");
    allow_until(&mut app, "The lead has its answer.");
    app.wait_until("nothing waits", |a| !a.has_text("Waiting on you"));
}
