//! Rust-only: what a helper had written when Aiden quit is on disk before the app is gone. Main
//! waits for it in `main/index.ts:951-965` and `:1145-1158`.

use aiden_desktop::quick_view::{QUICK_VIEW_SUBAGENTS_OPEN_KEY, QUICK_VIEW_TOGGLE_KEY};
use aiden_desktop::subagents_ui::ENVIRONMENT_SUBAGENTS_PANEL_KEY;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::Value;

use crate::local_host_adapter::open_chat;

/// Starts one helper, waits until its first words show, and leaves its reply open.
fn quit_with_a_helper_mid_reply(execution: &str) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.resize((1440.0, 900.0));
    let task = "E2E helper that the quit stops";
    let child = app.provider.enqueue_streamed_reply(task).expect("enqueue the helper");
    let prompt = "Quit test: ask one scout to look at the notes.";
    let arguments = aiden_json::json!({
        "execution": execution,
        "tasks": [{ "role": "scout", "label": "Read the notes", "task": task }]
    });
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: arguments.as_object().expect("json object").clone(),
            }],
            final_text: "The scout is on it.".to_owned(),
        })
        .expect("enqueue the turn");
    app.send_with_button(prompt);
    child.push("Reading the notes folder now.");
    app.wait_until("the helper row", |a| a.starting_with("button", "Open Read the notes.").is_some());
    app.click_starting("button", "Open Read the notes.");
    app.wait_until("the helper's chat", |a| a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some());
    let run_id = app.state().open_chat_subagent_views().first().map(|v| v.run_id.clone()).expect("the run");
    child.push(" The last words before the quit.");
    // A reply that is still open keeps its unfinished last word to itself, so only the save at the
    // helper's end has "quit.".
    if execution == "foreground" {
        app.wait_until("the helper's last words", |a| a.has_text_containing("The last words before the"));
        assert!(!app.has_text_containing("before the quit."));
    }
    app.h.advance(1_000.0);
    app.pump();

    // The next launch settles what an unfinished run left behind, so look before it does.
    let chat = app.state().open_chat_id().expect("the open chat").to_owned();
    let mut app = app.relaunch_with(|profile| {
        let runs = files_under(&profile.paths.user_data, "subagent-runs");
        let states = runs.iter().filter_map(|text| state_of(text, &run_id)).collect::<Vec<_>>();
        assert!(!states.is_empty() && states.iter().all(|state| state == "interrupted"), "saved as {states:?}");
        let transcripts = files_under(&profile.paths.user_data, "subagent-transcripts");
        assert!(
            transcripts.iter().any(|text| text.contains("The last words before the quit.")),
            "the saved conversation: {transcripts:?}"
        );
    });
    open_chat(&mut app, &chat);
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.wait_until("Quick View's helpers", |a| a.h.by_key(QUICK_VIEW_SUBAGENTS_OPEN_KEY).is_some());
    app.click_key(QUICK_VIEW_SUBAGENTS_OPEN_KEY);
    let row = "Read the notes, scout, Stopped";
    app.wait_until("the saved helper row", |a| a.starting_with("treeitem", row).is_some());
    app.click_starting("treeitem", row);
    app.wait_until("the saved conversation", |a| a.has_text_containing("The last words before the quit."));
    assert!(app.has_text_containing("Scout · Stopped"), "the helper's state");
}

/// Every file in the profile's folders named `prefix…`.
fn files_under(user_data: &std::path::Path, prefix: &str) -> Vec<String> {
    let mut folders: Vec<_> = std::fs::read_dir(user_data)
        .expect("the profile")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .map(|entry| entry.path())
        .collect();
    let mut texts = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            match entry.path() {
                path if path.is_dir() => folders.push(path),
                path => texts.extend(std::fs::read_to_string(path)),
            }
        }
    }
    texts
}

fn state_of(store: &str, run_id: &str) -> Option<String> {
    let store = aiden_json::parse(store).ok()?;
    let runs = store.get("snapshots").and_then(Value::as_array)?;
    let run = runs.iter().find(|run| run.get("runId").and_then(Value::as_str) == Some(run_id))?;
    run.get("state").and_then(Value::as_str).map(str::to_owned)
}

#[test]
fn a_foreground_helper_stopped_by_the_quit_keeps_its_last_words_and_its_end() {
    quit_with_a_helper_mid_reply("foreground");
}

#[test]
fn a_background_helper_stopped_by_the_quit_keeps_its_last_words() {
    quit_with_a_helper_mid_reply("background");
}
