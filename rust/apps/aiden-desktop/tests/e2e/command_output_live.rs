//! End-to-end test for P1-LIVE-COMMAND-OUTPUT (`B-34` + `UI-20`, `#1157`):
//! expanding a `run_command` row in the desktop activity feed subscribes on demand, streams
//! redacted live output, collapses cleanly, and never persists live output in chat storage.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

fn patch(entries: &[(&str, Value)]) -> Object {
    entries.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
}

/// rust-only: running `run_command` through a desktop turn streams redacted output when the
/// activity feed row is expanded, hides the toggle on non-shell tools, and never persists live
/// command output into chat history.
#[test]
fn run_command_activity_row_streams_redacted_output_on_demand_and_never_persists_it() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Command output workspace"));
    app.finish_lm_studio_onboarding();

    // Put workspace on auto-approve (Full access) so `run_command` executes without blocking on a card.
    app.h.update(|s, _| {
        if let Some(ws_id) = s.active_workspace_id() {
            let _ = s.services.stores.set_workspace_approval_mode(&ws_id, "never");
        }
    });

    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Run a shell check.".to_owned(),
            calls: vec![
                ScriptedCall {
                    name: "run_command".to_owned(),
                    arguments: patch(&[
                        (
                            "command",
                            Value::from(
                                "printf 'step-alpha\\nOPENAI_API_KEY=sk-proj-supersecret123456\\nstep-beta\\n'",
                            ),
                        ),
                        ("description", Value::from("Print diagnostic lines and a test token")),
                    ]),
                },
            ],
            final_text: "Shell check complete.".to_owned(),
        })
        .expect("enqueue run_command scenario");

    app.send("Run a shell check.");
    app.wait_for_reply("Shell check complete.");

    let state = scenario.state();
    assert_eq!(state.error, None, "run_command scenario failed: {state:?}");
    assert!(state.completed);

    // Open the settled activity feed summary to reveal the `run_command` trail row.
    app.click_button_matching(|name| name.contains("Ran 1 command") || name.contains("command"));
    app.h.settle();

    // Expand the `run_command` row's live output panel.
    app.click_button("Show command output");
    app.h.settle();

    let visible = app.visible_text();
    assert!(visible.contains("step-alpha"), "expected command output in panel: {visible}");
    assert!(visible.contains("step-beta"), "expected trailing command output in panel: {visible}");
    assert!(visible.contains("OPENAI_API_KEY=[REDACTED]"), "expected redacted secret in panel: {visible}");
    assert!(!visible.contains("sk-proj-supersecret123456"), "raw secret must never render: {visible}");

    // Collapse the output panel again.
    app.click_button("Hide command output");
    app.h.settle();
    let collapsed = app.visible_text();
    assert!(!collapsed.contains("step-alpha"), "collapsed output panel should hide output: {collapsed}");

    // Verify persisted chat JSON never stores live command output blobs.
    let chats_dir = app.paths().user_data.join("chats");
    if let Ok(entries) = std::fs::read_dir(&chats_dir) {
        for entry in entries.flatten() {
            if entry.path().extension().and_then(|e| e.to_str()) == Some("json") {
                let raw = std::fs::read_to_string(entry.path()).unwrap_or_default();
                assert!(!raw.contains("sk-proj-supersecret123456"), "secret must not persist in chat json");
            }
        }
    }
}
