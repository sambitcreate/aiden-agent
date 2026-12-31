//! rust-only: the files an activity list names open in Files and show in their folder (main #1273),
//! from the chat and from a helper's chat, through the whole app. Main holds the same in
//! `renderer/components/activity-feed.test.tsx` and in its handler `workspaces:revealFile`.

use aiden_core::OpenRequest;
use aiden_desktop::environment_ui::EnvironmentTab;
use aiden_desktop::subagents_ui::ENVIRONMENT_SUBAGENTS_PANEL_KEY;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

fn arguments(value: Value) -> Object {
    let Value::Object(object) = value else { panic!("an object") };
    object
}

fn call(name: &str, value: Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: arguments(value) }
}

/// Runs one turn that makes `calls` and ends with `reply`.
fn turn(app: &mut AppHarness, prompt: &str, calls: Vec<ScriptedCall>, reply: &str) {
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text: reply.to_owned() })
        .expect("a scenario");
    app.send(prompt);
    app.wait_for_reply(reply);
    assert_eq!(scenario.state().error, None);
}

/// Opens the last reply's activity list.
fn open_activity(app: &mut AppHarness) {
    let header = app
        .h
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .rfind(|key| key.contains("-activity") && key.ends_with("-header"))
        .expect("an activity list");
    app.click_key(&header);
    app.pump();
}

/// Clicks the name of a file in the list: a part of the step's text, not an element of its own.
fn open_by_name(app: &mut AppHarness, name: &str) {
    app.wait_until("the file's name", |a| a.button(name).is_some());
    let link = app.button(name).expect("the file's name");
    app.h.click_node(&link);
    app.pump();
}

fn menu(app: &mut AppHarness, path: &str, item: &str) {
    app.click_button(&format!("Actions for {path}"));
    app.pump();
    let row = app.role("menuitem", item).unwrap_or_else(|| panic!("{item} in the menu of {path}"));
    app.h.click_node(&row);
    app.pump();
}

fn shown_file(app: &AppHarness) -> Option<String> {
    let ui = &app.state().environment_ui;
    (ui.tools_open && ui.active_tab == EnvironmentTab::Files).then(|| ui.open_file.clone()).flatten()
}

#[test]
fn a_file_the_chat_names_opens_in_files_and_shows_in_its_folder() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let folder = app.workspace_dir().to_path_buf();
    std::fs::write(folder.join("notes.md"), "first draft\n").expect("notes.md");
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 900.0));
    turn(
        &mut app,
        "Change my notes and add a list.",
        vec![
            call("edit_file", aiden_json::json!({ "path": "notes.md", "old_string": "first", "new_string": "second" })),
            call("write_file", aiden_json::json!({ "path": "lists/added.md", "content": "- one\n" })),
        ],
        "Both are done.",
    );
    open_activity(&mut app);

    open_by_name(&mut app, "notes.md");
    app.wait_until("notes.md opens in Files", |a| shown_file(a).as_deref() == Some("notes.md"));
    assert_eq!(app.state().environment_ui.file_editor.text, "second draft\n");

    menu(&mut app, "lists/added.md", "Open file");
    app.wait_until("the new file opens too", |a| shown_file(a).as_deref() == Some("lists/added.md"));

    menu(&mut app, "lists/added.md", "Show in Finder");
    let real = std::fs::canonicalize(folder.join("lists/added.md")).expect("its real path");
    assert_eq!(app.opener.requests(), vec![OpenRequest::Reveal(real)]);

    // The file is a link out of the workspace now: nothing is shown, and the person is told why.
    let outside = tempfile::NamedTempFile::new().expect("a file elsewhere");
    std::fs::remove_file(folder.join("lists/added.md")).expect("removed");
    std::os::unix::fs::symlink(outside.path(), folder.join("lists/added.md")).expect("a link");
    menu(&mut app, "lists/added.md", "Show in Finder");
    assert_eq!(app.opener.requests().len(), 1, "a link that leads out is not followed");
    app.wait_until("the reason", |a| a.has_text_containing("outside the workspace"));
}

#[test]
fn a_file_a_helper_names_opens_from_its_chat() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let folder = app.workspace_dir().to_path_buf();
    std::fs::write(folder.join("notes.md"), "the notes\n").expect("notes.md");
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 900.0));
    let task = "E2E helper that reads the notes";
    let helper = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: task.to_owned(),
            calls: vec![call("read_file", aiden_json::json!({ "path": "notes.md" }))],
            final_text: "The notes are fine.".to_owned(),
        })
        .expect("a helper scenario");
    let tasks = aiden_json::json!([{ "role": "scout", "label": "Read the notes", "task": task }]);
    turn(
        &mut app,
        "Ask one scout to read my notes.",
        vec![call("subagent", aiden_json::json!({ "execution": "foreground", "tasks": tasks }))],
        "The scout reported back.",
    );
    assert_eq!(helper.state().error, None);
    app.click_starting("button", "Open Read the notes.");
    app.wait_until("the helper's chat", |a| {
        a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some() && a.button("Actions for notes.md").is_some()
    });

    menu(&mut app, "notes.md", "Show in Finder");
    let real = std::fs::canonicalize(folder.join("notes.md")).expect("its real path");
    assert_eq!(app.opener.requests(), vec![OpenRequest::Reveal(real)]);
    open_by_name(&mut app, "notes.md");
    app.wait_until("notes.md opens in Files", |a| shown_file(a).as_deref() == Some("notes.md"));
}
