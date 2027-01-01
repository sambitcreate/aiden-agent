//! Rust-only: what a helper, a workflow stage and a started chat's helper may do without asking, in
//! Ask, Auto and Full, driven through the real `subagent` tool against the loopback fake provider.
//! The rules are main's (`f50cd3847e`):
//!
//! - `subagent-foreground-persistence-v2.ts` / `subagent-background-bridge.ts`
//!   `implementerRunGrant: role === "implementer"`: only an implementer gets one grant for its run.
//!   Every shell command and file change of another role asks on its own, in Full too
//!   (`subagent-shell-broker-v2.ts` `beforeToolCall`).
//! - `parentPermission`: Full only when the workspace and the turn are both Full, so a started
//!   chat's lower approval limit reaches its helpers.
//! - `subagent-child-runner.ts` 783-800: the project's own language server runs only for an
//!   implementer with shell access in Full with an acceptance gate.

mod background_cards;
mod card_ends;
mod card_moves;
mod connector_cards;
mod evidence;
mod phone_cards;
mod started_chat;
mod waits_for_you;
pub(crate) mod web_search;
pub(crate) mod workflow_stages;

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_fake_provider::ToolScenarioHandle;
use aiden_json::{Object, Value};

pub(crate) use evidence::Cards;

pub(crate) fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

/// The three ways a workspace can be set up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Ask,
    Auto,
    Full,
}

pub(crate) const MODES: [Mode; 3] = [Mode::Ask, Mode::Auto, Mode::Full];

/// An app past onboarding whose workspace runs in `mode`.
pub(crate) fn launch(mode: Mode) -> AppHarness {
    launch_with(mode, Options::default())
}

/// [`launch`] with other `options`.
pub(crate) fn launch_with(mode: Mode, options: Options) -> AppHarness {
    let permission = if mode == Mode::Full { "full" } else { "ask" };
    let mut app =
        AppHarness::launch(options.with_workspace("Aiden E2E workspace").with_workspace_permission(permission));
    evidence::follow_cards(&app);
    app.finish_lm_studio_onboarding();
    let global = match mode {
        Mode::Ask => "ask",
        Mode::Auto => "auto",
        Mode::Full => return app,
    };
    // Onboarding gives the starter workspace its own mode; follow the global one set here.
    app.h.update(|s, _| {
        aiden_feature_composer::ComposerHost::change_workspace_approvals(
            s,
            aiden_feature_composer::ComposerApprovalsPatch { approval_mode: Some(None), permission: None },
        )
        .expect("follow global mode");
        s.services.settings.set(&aiden_json::json!({ "approvalMode": global })).expect("mode saved");
    });
    app.pump();
    app
}

pub(crate) fn call(name: &str, arguments: Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: object(arguments) }
}

pub(crate) fn scenario(
    app: &AppHarness,
    prompt: &str,
    calls: Vec<ScriptedCall>,
    final_text: &str,
) -> ToolScenarioHandle {
    app.provider
        .enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text: final_text.to_owned() })
        .expect("enqueue scenario")
}

/// The allow button of the approval card on screen (`chat-approval-card.tsx:786-801`: "Allow for
/// run" for an implementer's run grant, else "Allow once", with a warning when an earlier try of the
/// same connector call never answered).
pub(crate) fn allow_button(app: &AppHarness) -> Option<&'static str> {
    ["Allow once", "Allow for run", "Allow once after unknown outcome"]
        .into_iter()
        .find(|name| app.button(name).is_some())
}

/// What the open card shows: the texts of every live element, joined.
fn screen(app: &AppHarness) -> String {
    app.h.elements().iter().filter(|e| !e.inert).filter_map(|e| e.text.clone()).collect::<Vec<_>>().join("\n")
}

/// Allows every card until `done` is on screen. Returns each card as `(allow label, screen text)`.
pub(crate) fn allow_until(app: &mut AppHarness, done: &str) -> Cards {
    let mut cards = Vec::new();
    loop {
        evidence::wait_for_helpers(app, "a card or the end of the turn", |a| {
            allow_button(a).is_some() || a.has_text_containing(done)
        });
        let Some(label) = allow_button(app) else {
            return Cards { allowed: cards, story: evidence::what_happened(app) };
        };
        cards.push((label.to_owned(), screen(app)));
        assert!(cards.len() < 12, "cards never end: {cards:?}");
        app.click_button(label);
        app.pump();
    }
}

/// Runs one foreground helper with `calls` and allows its cards; returns the cards and the child.
fn run_helper(
    app: &mut AppHarness,
    role: &str,
    capabilities: Value,
    calls: Vec<ScriptedCall>,
) -> (Cards, ToolScenarioHandle) {
    let marker = format!("E2E helper permission child ({role})");
    let child = scenario(app, &marker, calls, "The child is finished.");
    let prompt = format!("Helper permissions: hand this to a {role}.");
    scenario(
        app,
        &prompt,
        vec![call(
            "subagent",
            aiden_json::json!({
                "execution": "foreground",
                "capabilities": capabilities,
                "tasks": [{ "role": role, "label": "Check the notes", "task": marker }]
            }),
        )],
        "The lead has its answer.",
    );
    app.send_with_button(&prompt);
    let cards = allow_until(app, "The lead has its answer.");
    let state = child.state();
    assert!(state.error.is_none() && state.completed, "{state:?}: {cards:?}");
    (cards, child)
}

fn shell_only() -> Value {
    aiden_json::json!({ "workspaceRead": true, "workspaceWrite": false, "shell": true, "web": false, "mcp": [] })
}

/// F-A: a scout's every command waits for its own card with the exact command, whatever the mode.
#[test]
fn each_command_of_a_helper_that_is_no_implementer_asks_with_the_command_shown() {
    for mode in MODES {
        let mut app = launch(mode);
        let calls = vec![
            call("run_command", aiden_json::json!({ "command": "echo first-scout-command" })),
            call("run_command", aiden_json::json!({ "command": "echo second-scout-command" })),
        ];
        let (cards, child) = run_helper(&mut app, "scout", shell_only(), calls);
        let told = child.state().results;
        assert_eq!(cards.len(), 2, "{mode:?}: one card for each command: {cards:?}, {told:?}");
        for (card, command) in cards.iter().zip(["echo first-scout-command", "echo second-scout-command"]) {
            assert_eq!(card.0, "Allow once", "{mode:?}");
            assert!(card.1.contains(command), "{mode:?}: the card shows `{command}`: {}", card.1);
        }
        let results = aiden_json::to_string(&child.state().results[1].1);
        assert!(results.contains("second-scout-command"), "{mode:?}: {results}");
    }
}

/// F-A: a reviewer's every file change waits for its own card with the path and the change.
#[test]
fn each_file_change_of_a_helper_that_is_no_implementer_asks_with_the_change_shown() {
    for mode in MODES {
        let mut app = launch(mode);
        let capabilities = aiden_json::json!({ "workspaceRead": true, "workspaceWrite": true, "shell": false, "web": false, "mcp": [] });
        let calls = vec![
            call("write_file", aiden_json::json!({ "path": "first-note.md", "content": "first reviewer line\n" })),
            call("write_file", aiden_json::json!({ "path": "second-note.md", "content": "second reviewer line\n" })),
        ];
        let (cards, _child) = run_helper(&mut app, "reviewer", capabilities, calls);
        assert_eq!(cards.len(), 2, "{mode:?}: one card for each change: {cards:?}");
        for (card, (path, line)) in
            cards.iter().zip([("first-note.md", "first reviewer line"), ("second-note.md", "second reviewer line")])
        {
            assert_eq!(card.0, "Allow once", "{mode:?}");
            assert!(card.1.contains(path) && card.1.contains(line), "{mode:?}: {}", card.1);
        }
        assert_eq!(
            std::fs::read_to_string(app.workspace_dir().join("second-note.md")).expect("written"),
            "second reviewer line\n"
        );
    }
}

/// An implementer keeps main's one grant for its run: a single "Allow for run" card in Ask and
/// Auto, none in Full.
#[test]
fn an_implementers_commands_share_one_grant_for_the_run() {
    for mode in MODES {
        let mut app = launch(mode);
        let calls = vec![
            call("run_command", aiden_json::json!({ "command": "echo first-implementer-command" })),
            call("run_command", aiden_json::json!({ "command": "echo second-implementer-command" })),
        ];
        let (cards, _child) = run_helper(&mut app, "implementer", shell_only(), calls);
        if mode == Mode::Full {
            assert!(cards.is_empty(), "{cards:?}");
        } else {
            assert_eq!(cards.len(), 1, "{mode:?}: {cards:?}");
            assert_eq!(cards[0].0, "Allow for run", "{mode:?}");
        }
    }
}

/// The two cards of an implementer whose work a command checks. Its shell ends before the check and
/// takes the grant for the run with it (`subagent-child-runner.ts:1803-1813`,
/// `subagent-shell.ts:661`), so the check shows its own command, and runs once it was allowed.
fn assert_check_was_asked_and_ran(app: &AppHarness, cards: &Cards) {
    let labels: Vec<&str> = cards.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(labels, ["Allow for run", "Allow once"], "{cards:?}");
    assert!(cards[1].1.contains("cp made.txt checked.txt"), "the card shows the check: {cards:?}");
    assert!(app.workspace_dir().join("checked.txt").exists(), "the check ran");
}

#[test]
fn an_implementers_acceptance_check_asks_with_its_command_and_runs() {
    let mut app = launch(Mode::Ask);
    let marker = "E2E implementer with a check";
    let commands = vec![call("run_command", aiden_json::json!({ "command": "echo made > made.txt" }))];
    scenario(&app, marker, commands, "Made it.\nACCEPTANCE: passed");
    let prompt = "Helper permissions: make it and check it.";
    scenario(
        &app,
        prompt,
        vec![call(
            "subagent",
            aiden_json::json!({
                "execution": "foreground",
                "capabilities": shell_only(),
                "tasks": [{
                    "role": "implementer", "label": "Make it", "task": marker,
                    "acceptance": { "mode": "verified", "verify": { "command": "cp made.txt checked.txt", "timeoutMs": 5000 }, "reviewRequired": false }
                }]
            }),
        )],
        "The lead has its answer.",
    );
    app.send_with_button(prompt);
    let cards = allow_until(&mut app, "The lead has its answer.");
    assert_check_was_asked_and_ran(&app, &cards);
}

/// A task of several lines, longer than a row shows, starts and is kept like any other
/// (`subagent-foreground-persistence-v2.ts:1514` `task: canonical.taskPreview`).
#[test]
fn a_helper_with_a_long_task_of_several_lines_runs_and_is_saved() {
    let mut app = launch(Mode::Ask);
    let marker = "E2E helper with a long task";
    let child = scenario(&app, marker, Vec::new(), "Read every point.");
    let task = format!("{marker}\n\n{}", "- Read this point of the plan with care.\n".repeat(12));
    let prompt = "Helper permissions: hand over the whole plan.";
    let lead = scenario(
        &app,
        prompt,
        vec![call(
            "subagent",
            aiden_json::json!({
                "execution": "foreground",
                "tasks": [{ "role": "scout", "label": "Long task", "task": task }]
            }),
        )],
        "The lead has its answer.",
    );
    app.send_with_button(prompt);
    app.wait_until("the turn ends", |a| a.has_text_containing("The lead has its answer."));
    assert!(child.state().completed, "{:?}", lead.state().results);
    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();
    let store = app.state().services.subagent_tools.run_store_v2.clone().expect("V2 run store");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    app.wait_until("the run is saved", |_| {
        runtime.block_on(store.list_by_chat(&chat_id)).is_ok_and(|runs| runs.iter().any(|run| run.label == "Long task"))
    });
}
