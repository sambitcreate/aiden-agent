//! Rust-only: a random UUID reads as hidden text about once in 450 (its bytes decode to a path or a
//! key by chance), and every record of a helper under such an id is refused. The ids of chats, turns
//! and workspaces are drawn again until they are safe (`newChatUuid`,
//! renderer/shared/chat-identity.ts:18).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_core::IdSource;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::json;
use aiden_subagents::safe_text::is_safe_subagent_identifier;

use crate::helper_permissions::workflow_stages::run_stage;
use crate::helper_permissions::{Mode, allow_until, call, launch_with, scenario};
use crate::local_host_adapter::{create_chat, open_chat, phone_turn, stream_until_end};
use crate::remote_window_approval::pair;

/// 39 ids that read as hidden text for each safe one.
#[derive(Default)]
struct MostlyUnsafe(AtomicU64);

impl IdSource for MostlyUnsafe {
    fn uuid(&self) -> String {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        let head = if n % 40 == 39 { "00000000-0000-4000" } else { "c5d02fbc-9895-4b00" };
        format!("{head}-8411-{n:012x}")
    }
}

#[test]
fn a_background_helper_runs_and_reports_whatever_ids_the_computer_draws() {
    assert!(!is_safe_subagent_identifier(&MostlyUnsafe::default().uuid()));
    let options = Options { ids: Some(|| Arc::new(MostlyUnsafe::default())), ..Options::default() };
    let mut app = AppHarness::launch(options.with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let prompt = "Safe id test: ask one scout.";
    let task = json!({ "role": "scout", "label": "Check the notes", "task": "Safe id child task" });
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: json!({ "execution": "background", "tasks": [task] }).as_object().unwrap().clone(),
            }],
            final_text: "The scout works in the background.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send(prompt);
    app.wait_for_reply("The scout works in the background.");
    app.wait_until("the helper completes", |a| {
        a.state().open_chat_subagent_views().iter().any(|view| view.label == "Check the notes" && view.terminal)
    });
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();
    assert!(is_safe_subagent_identifier(&chat_id), "{chat_id}");
    assert!(!app.has_text_containing("Invalid private background lifecycle record."));
}

/// A stage of a workflow is refused before it begins when its run has such an id: its person sees no
/// card, and its work is not done. Main draws these ids again too (`allocateSafePrefixedId`,
/// subagent-supervisor-core.ts:1262).
#[test]
fn a_workflow_stage_asks_and_works_whatever_ids_the_computer_draws() {
    for kind in ["wf", "group", "tree", "run", "child"] {
        assert!(!is_safe_subagent_identifier(&format!("{kind}-{}", MostlyUnsafe::default().uuid())), "{kind}");
    }
    let options = Options { ids: Some(|| Arc::new(MostlyUnsafe::default())), ..Options::default() };
    let mut app = launch_with(Mode::Ask, options);
    let task = "Safe id stage task";
    let command = json!({ "command": "echo done > stage-ran.txt" });
    scenario(&app, task, vec![call("run_command", command)], "The stage is done.");
    let cards = run_stage(
        &mut app,
        json!({ "key": "run", "role": "implementer", "label": "Run it", "task": task, "acceptance": "none" }),
        json!({ "workspaceRead": true, "workspaceWrite": true, "shell": true }),
    );
    assert_eq!(cards.len(), 1, "the stage asks once: {cards:?}");
    assert!(app.workspace_dir().join("stage-ran.txt").exists(), "and then works: {cards:?}");
}

const DONE: &str = "The lead has its answer.";

fn unsafe_ids() -> Options {
    for prefix in ["", "goal-", "stream_"] {
        let id = format!("{prefix}{}", MostlyUnsafe::default().uuid());
        assert!(!is_safe_subagent_identifier(&id), "{id}");
    }
    Options { ids: Some(|| Arc::new(MostlyUnsafe::default())), ..Options::default() }
}

/// Scripts the turn that `prompt` starts: it hands one command to a helper.
fn hand_a_command_to_a_helper(app: &AppHarness, prompt: &str) {
    let task = "Safe id helper task";
    scenario(app, task, vec![call("run_command", json!({ "command": "echo done > helper-ran.txt" }))], "Done.");
    let capabilities = json!({ "workspaceRead": true, "workspaceWrite": false, "shell": true });
    let helper = json!({ "role": "scout", "label": "Check the notes", "task": task });
    let arguments = json!({ "execution": "foreground", "capabilities": capabilities, "tasks": [helper] });
    scenario(app, prompt, vec![call("subagent", arguments)], DONE);
}

/// Allows the helper's one card, after which its command has run.
fn allow_the_helper(app: &mut AppHarness) {
    let cards = allow_until(app, DONE);
    assert_eq!(cards.len(), 1, "the helper asks once: {cards:?}");
    assert!(app.workspace_dir().join("helper-ran.txt").exists(), "and then works: {cards:?}");
}

/// Runs a goal whose second round hands a file to a helper, and proves that the helper read it. A
/// round's helpers only read, in the foreground (`chat-turn-tool-policy.ts`), so there is no card.
fn goal_round_with_a_helper(before_the_round: impl FnOnce(&mut AppHarness)) {
    let mut app = launch_with(Mode::Ask, unsafe_ids());
    std::fs::write(app.workspace_dir().join("notes.md"), "the notes say so\n").expect("seed file");
    let review = "You are now checking whether the goal set in this chat is done";
    for (verdict, times) in [("continue", Some(1)), ("done", None)] {
        let answer = format!(r#"{{"verdict": "{verdict}", "reason": "The notes say so."}}"#);
        app.provider.answer_tool_free_completions(review, &answer, times).expect("script a review");
    }
    let task = "Safe id helper task";
    let child = scenario(&app, task, vec![call("read_file", json!({ "path": "notes.md" }))], "Read.");
    let arguments =
        json!({ "execution": "foreground", "tasks": [{ "role": "scout", "label": "Check the notes", "task": task }] });
    let round = scenario(&app, "Keep going · round 2 of 50", vec![call("subagent", arguments)], DONE);
    app.provider.hold_completions();
    app.send("/goal Check the notes");
    app.wait_until("goal bar visible", |a| a.role("group", "Goal: Check the notes").is_some());
    before_the_round(&mut app);
    app.provider.release_completions();
    app.wait_until("the round ends", |_| round.state().completed);
    let read = format!("{:?}", child.state().results);
    assert!(read.contains("the notes say so"), "the helper read the file: {read}; {:?}", round.state());
}

/// A round's stream id is the generation its helpers' grants name, so it is drawn until it is safe
/// (main/handlers/goals.ts:161).
#[test]
fn a_helper_of_a_goals_round_on_screen_works_whatever_ids_the_computer_draws() {
    goal_round_with_a_helper(|_| {});
}

#[test]
fn a_helper_of_a_goals_round_off_screen_works_whatever_ids_the_computer_draws() {
    goal_round_with_a_helper(|app| {
        let chat_id = app.state().open_chat_id().expect("the goal's chat").to_owned();
        app.click_button("New chat in Aiden E2E workspace");
        app.wait_until("another chat on screen", |a| a.state().open_chat_id() != Some(chat_id.as_str()));
    });
}

/// Main draws a phone's stream id unchecked (main/services/aiden-remote-chats.ts:3825).
#[test]
fn a_helper_of_a_phones_turn_asks_and_works_whatever_ids_the_computer_draws() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) =
        pair(launch_with(Mode::Ask, unsafe_ids().with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1")));
    let chat_id = create_chat(port, &credential);
    open_chat(&mut app, &chat_id);
    let prompt = "Safe id test: a helper for the phone.";
    hand_a_command_to_a_helper(&app, prompt);
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-safeid01", prompt);
    allow_the_helper(&mut app);
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the phone's run ends: {events}");
}

/// The chat after the first one takes the id that was drawn when the first one was sent, and a
/// fork takes its own (`newChatUuid`, main/services/chat-fork-service.ts:314).
#[test]
fn a_helper_of_a_second_chat_and_of_a_fork_asks_and_works_whatever_ids_the_computer_draws() {
    let mut app = launch_with(Mode::Ask, unsafe_ids());
    app.send("Hello first chat.");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.click_button("New chat in Aiden E2E workspace");
    app.pump();
    let prompt = "Safe id test: a helper for the second chat.";
    hand_a_command_to_a_helper(&app, prompt);
    app.send(prompt);
    allow_the_helper(&mut app);

    std::fs::remove_file(app.workspace_dir().join("helper-ran.txt")).expect("the helper's file");
    let second = app.state().open_chat_id().expect("the second chat").to_owned();
    app.wait_until("the reply can be forked", |a| a.button("Fork from here").is_some());
    app.click_button("Fork from here");
    app.wait_until("the fork is open", |a| a.state().open_chat_id().is_some_and(|id| id != second));
    let fork = app.state().open_chat_id().expect("the fork").to_owned();
    assert!(is_safe_subagent_identifier(&fork), "{fork}");
}

/// rust-only: a turn after a relaunch was refused ("Pi runtime operation identity was reused.") when the counted
/// ids of these tests started again at an id the profile already held
#[test]
fn an_app_opened_again_makes_new_ids() {
    let app = AppHarness::launch(Options::default());
    let ids = |app: &AppHarness| (0..500).map(|_| app.state().env.ids.uuid()).collect::<Vec<_>>();
    let first = ids(&app);
    let app = app.relaunch();
    let second = ids(&app);
    let app = app.relaunch_after_crash(|_| {});
    let third = ids(&app);
    assert!(second.iter().all(|id| !first.contains(id)));
    assert!(third.iter().all(|id| !first.contains(id) && !second.contains(id)));
}
