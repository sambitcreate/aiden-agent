//! port-of: tests/e2e/chats-that-run-chats.spec.ts

use std::time::Duration;

use aiden_chat_orchestration::child_chats::completion_delivery::CHILD_COMPLETION_GROUP_MS;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::{STARTED_CHATS_CHIP_KEY, STARTED_CHATS_POPOVER_KEY};
use aiden_json::{Object, Value};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

fn has_text_plain(app: &AppHarness, needle: &str) -> bool {
    app.all("text").into_iter().any(|n| {
        n.name().is_some_and(|raw| {
            let cleaned: String =
                raw.chars().filter(|c| !matches!(c, '\u{2066}' | '\u{2067}' | '\u{2068}' | '\u{2069}')).collect();
            cleaned.contains(needle)
        })
    })
}

fn elements_with_text(app: &AppHarness, needle: &str) -> bool {
    app.has_text_containing(needle) || has_text_plain(app, needle)
}

fn started_chat_notice_count(app: &AppHarness) -> usize {
    app.all("note").into_iter().filter(|e| e.name().is_some_and(|l| l.starts_with("Started chat:"))).count()
}

/// ts: a chat starts two chats: one finishes and wakes it, one waits for you, and Stop all ends it
#[test]
fn a_chat_starts_two_chats_one_finishes_and_wakes_it_one_waits_for_you_and_stop_all_ends_it() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();

    // Ask mode: starting chats and a started chat's file write both come to the person.
    app.h.update(|s, _| {
        let mut patch = aiden_json::Object::new();
        patch.insert("approvalMode", Value::from("ask"));
        s.services.stores.patch_settings(patch).expect("patch settings");
        s.reload_settings();
        s.sync();
    });
    app.pump();

    let tests_task = "E2E started chat: check that the tests pass.";
    let docs_task = "E2E started chat: write the release notes file.";
    let tests_handle = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: tests_task.to_owned(),
            calls: vec![],
            final_text: "All 12 tests pass.".to_owned(),
        })
        .expect("enqueue tests scenario");
    let docs_handle = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: docs_task.to_owned(),
            calls: vec![ScriptedCall {
                name: "write_file".to_owned(),
                arguments: object(aiden_json::json!({ "path": "release-notes.md", "content": "Release notes\n" })),
            }],
            final_text: "The release notes are written.".to_owned(),
        })
        .expect("enqueue docs scenario");
    let prompt = "Chats e2e: split the release check across two chats.";
    let lead_handle = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "child_chats".to_owned(),
                arguments: object(aiden_json::json!({
                    "action": "start",
                    "chats": [
                        { "title": "Run tests", "task": tests_task },
                        { "title": "Write notes", "task": docs_task }
                    ]
                })),
            }],
            final_text: "Started both chats; I'll hear back as each finishes.".to_owned(),
        })
        .expect("enqueue lead scenario");

    app.send(prompt);
    // Starting chats is Consequential: Ask mode asks first.
    app.wait_until("child_chats start approval card", |a| a.button("Allow once").is_some());
    app.click_button("Allow once");
    app.wait_until("lead reply visible", |a| {
        elements_with_text(a, "Started both chats; I'll hear back as each finishes.")
    });
    assert!(lead_handle.state().error.is_none(), "lead error: {:?}", lead_handle.state().error);
    assert!(
        !lead_handle.state().results.is_empty(),
        "lead must receive child_chats tool result: {:?}",
        lead_handle.state().results
    );
    let lead_tool_out = aiden_json::to_string(&lead_handle.state().results[0].1);
    assert!(
        !lead_tool_out.contains("error") && !lead_tool_out.contains("failed"),
        "child_chats tool returned unexpected result: {lead_tool_out}"
    );

    // The tests chat finishes on its own, and its ending wakes the lead with a Started chat notice.
    app.wait_until("tests child chat completed", |_| tests_handle.state().completed);
    assert!(app.try_wait_until(25_000, &|a| started_chat_notice_count(a) >= 1), "Started chat notice visible in lead");
    assert!(docs_handle.state().error.is_none(), "docs error: {:?}", docs_handle.state().error);

    // The docs chat's file write waits for the person, so the chip says it needs you.
    app.wait_until("Started chats chip shows 1 chat working, 1 needs you", |a| {
        a.button("1 chat working, 1 needs you").is_some()
    });
    app.click_button("1 chat working, 1 needs you");
    app.wait_until("Started chats dialog opens", |a| a.role("dialog", "Started chats").is_some());
    let row_count = app
        .h
        .elements()
        .iter()
        .filter(|e| !e.inert && e.key.as_deref().is_some_and(|k| k.contains("started-chat-row-")))
        .count();
    assert_eq!(row_count, 2, "expected 2 started chat rows in dialog");
    assert!(elements_with_text(&app, "Run tests"));
    assert!(elements_with_text(&app, "Done"));
    assert!(elements_with_text(&app, "Write notes"));
    assert!(elements_with_text(&app, "Needs your approval"));

    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.advance(400.0);
        app.pump();
        app.h.settle();
        std::fs::create_dir_all(&dir).unwrap();
        let _ = app.h.snap_to(std::path::Path::new(&dir).join("started-chats-chip.png"));
    }

    // Open goes to the started chat: its header and the lead's message say where it came from.
    app.click_button("Open “Write notes”");
    app.wait_until("started chat lineage header visible", |a| {
        a.h.by_key("chat-started-by-chat-source").is_some() && a.has_text_containing("Started by “")
    });
    assert!(app.has_text_containing("From “"), "lead chat message badge must say From “...”");
    assert!(
        app.state().sidebar.chats.iter().any(|c| c.started_by_chat.is_some()),
        "sidebar chat must carry started_by_chat"
    );
    app.wait_until("Write notes approval card visible", |a| a.button("Allow once").is_some());
    assert!(!docs_handle.state().completed, "docs chat must still be waiting for approval");

    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.advance(400.0);
        app.pump();
        app.h.settle();
        std::fs::create_dir_all(&dir).unwrap();
        let _ = app.h.snap_to(std::path::Path::new(&dir).join("started-chat-lineage.png"));
    }

    // Back in the lead, Stop all ends the waiting chat; a stop the person made wakes nobody.
    app.click_key("chat-started-by-chat-source");
    app.pump();
    app.wait_until("back in lead with Started chats chip", |a| a.button("1 chat working, 1 needs you").is_some());
    let notices_before = started_chat_notice_count(&app);
    app.click_button("1 chat working, 1 needs you");
    app.wait_until("Stop all button visible", |a| a.button("Stop all").is_some());
    app.click_button("Stop all");
    app.wait_until("chip updates to 2 started chats", |a| a.button("2 started chats").is_some());
    if app.h.by_key(STARTED_CHATS_POPOVER_KEY).is_none() {
        app.click_key(STARTED_CHATS_CHIP_KEY);
        app.pump();
    }
    app.wait_until("dialog shows Stopped", |a| elements_with_text(a, "Stopped"));
    assert!(app.button("Stop all").is_none(), "no Stop all once none is working");
    assert!(!docs_handle.state().completed, "stopped docs chat must not have completed");

    // Past the 10-second window in which endings share a notice: still no new one.
    let watch = aiden_e2e::Stopwatch::start();
    while !watch.passed(Duration::from_millis(CHILD_COMPLETION_GROUP_MS + 1_000)) {
        app.pump();
        aiden_e2e::pause(Duration::from_millis(100));
    }
    assert_eq!(started_chat_notice_count(&app), notices_before);
}
