//! rust-only: live output of a running command, from the shell tool to the open transcript panel
//! (main PR #1157 has unit tests for each part of it, and no Playwright test).

use std::path::Path;

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::Object;

const SHOW: &str = "Show command output";
const HIDE: &str = "Hide command output";
/// Printed by the command only: neither the command line nor its description holds it whole.
const LIVE_LINE: &str = "step-2-of-3";
const SECRET: &str = "q7,Zp;0xW3";

/// Every file under `dir` that holds `words`.
fn files_with(dir: &Path, words: &str, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            files_with(&path, words, found);
        } else if std::fs::read(&path).is_ok_and(|bytes| bytes.windows(words.len()).any(|w| w == words.as_bytes())) {
            found.push(path.display().to_string());
        }
    }
}

#[test]
fn a_running_command_shows_its_redacted_output_in_an_open_panel_and_nowhere_else() {
    let options = Options::default().with_workspace("Command output workspace").with_workspace_permission("full");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();

    // The command waits for a file, so that the test sees it run.
    let script = "n=2; printf 'step-1\\n'; printf \"step-$n-of-3\\n\"; \
        printf 'DB_PASSWORD=%s,%s;%s\\n' q7 Zp 0xW3; printf 'on stderr\\n' >&2; \
        i=0; while [ ! -e go ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done; \
        printf \"step-$((n+1))-of-3\\n\"";
    let arguments: Object = [("command", script), ("description", "Run the long check")]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.into()))
        .collect();
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Run the long check.".to_owned(),
            calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
            final_text: "The long check passed.".to_owned(),
        })
        .expect("enqueue the scenario");
    app.send("Run the long check.");

    // Nothing is sent while nobody looks. An open panel gets what was printed before, too.
    app.wait_until("the running step", |a| a.button("Running Run the long check").is_some());
    app.click_button("Running Run the long check");
    app.wait_until("the command's own row", |a| a.button(SHOW).is_some());
    assert!(!app.has_text_containing(LIVE_LINE));
    app.click_button(SHOW);
    app.wait_until("the first lines", |a| a.has_text_containing("on stderr"));
    assert!(!app.state().turns.live.is_empty(), "the command still runs");
    assert!(app.has_text_containing(LIVE_LINE));
    assert!(app.has_text_containing("DB_PASSWORD=[REDACTED]"));
    assert!(!app.has_text_containing(SECRET) && !app.has_text_containing("0xW3\n"));

    // The model has not seen the output yet, so any file with it came from here.
    let mut saved = Vec::new();
    files_with(&app.paths().user_data, LIVE_LINE, &mut saved);
    assert_eq!(saved, Vec::<String>::new(), "live output is not saved");

    std::fs::write(app.workspace_dir().join("go"), "").expect("let the command end");
    app.wait_for_reply("The long check passed.");
    let state = scenario.state();
    assert_eq!(state.error, None, "{state:?}");

    // The finished command keeps its last output for a later look, in the settled reply too.
    if app.button(SHOW).is_none() && app.button(HIDE).is_none() {
        app.click_starting("button", "Ran 1 command");
    }
    if app.button(HIDE).is_some() {
        app.click_button(HIDE);
    }
    app.wait_until("the closed panel", |a| !a.has_text_containing(LIVE_LINE));
    app.click_button(SHOW);
    app.wait_until("the finished output", |a| a.has_text_containing("step-3-of-3"));
    assert!(app.has_text_containing("DB_PASSWORD=[REDACTED]"));
    assert!(!app.has_text_containing(SECRET));

    // Only what keeps a finished tool result has the words: the model's session and the evidence a
    // check needs. The chat, its run journal and the settings do not.
    let mut saved = Vec::new();
    files_with(&app.paths().user_data, LIVE_LINE, &mut saved);
    saved.retain(|path| {
        !path.contains("/pi-compaction-sessions/") && !path.contains("/pi-verification-evidence-blobs/")
    });
    assert_eq!(saved, Vec::<String>::new(), "live output is not saved");
}
