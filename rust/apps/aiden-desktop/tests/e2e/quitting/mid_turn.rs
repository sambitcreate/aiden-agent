//! rust-only: what a quit keeps when it comes in the middle of work (`runShutdownAndQuit` in
//! main/index.ts, #1144). Main has no end-to-end case for it; its registry's own cases are in
//! `aiden-kernel`. The app is really dropped and launched again over the same profile.

use std::path::Path;

use aiden_desktop::kernel_features::teardown::commit_quit;
use aiden_desktop::menu;
use aiden_desktop::terminal::TERMINAL_TOGGLE_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario, read_json};
use aiden_feature_scheduled::ScheduledViewHost as _;
use aiden_json::{Value, json};
use aiden_shell_core::route::Route;

use crate::scheduled_storage_mcp::{recorded_runs, save_scheduled_task};

const INTERRUPTED: &str = "This reply was interrupted";

pub(super) fn launch(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(options.with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

/// The chat's last saved message, read from the profile while no app runs.
pub(super) fn last_message(user_data: &Path, chat_id: &str) -> Value {
    let chat = read_json(&user_data.join("chats").join(format!("{chat_id}.json")));
    let messages = chat.get("messages").and_then(Value::as_array);
    messages.and_then(|all| all.last()).cloned().unwrap_or_else(|| panic!("the chat has messages: {chat:?}"))
}

pub(super) fn text<'a>(value: &'a Value, path: &[&str]) -> &'a str {
    path.iter().try_fold(value, |value, key| value.get(key)).and_then(Value::as_str).unwrap_or_default()
}

pub(super) fn assert_cut_off_by_the_quit(message: &Value) {
    assert_eq!(text(message, &["role"]), "assistant", "{message:?}");
    assert_eq!(text(message, &["timeline", "status"]), "cancelled", "{message:?}");
    assert_eq!(text(message, &["timeline", "cancellationOrigin"]), "application_shutdown", "{message:?}");
}

#[test]
fn a_reply_the_quit_cut_off_keeps_its_text_and_goes_on_from_it() {
    let mut app = launch(Options::default());
    let prompt = "Write the long report before quitting";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue");
    app.send(prompt);
    reply.push("The first section of the report");
    app.wait_until("streamed text", |a| a.has_text_containing("The first section of the report"));
    let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();

    let mut app = app.relaunch_with(|profile| {
        let message = last_message(&profile.paths.user_data, &chat_id);
        assert_eq!(text(&message, &["content"]), "The first section of the report");
        assert_cut_off_by_the_quit(&message);
    });
    app.wait_until("the cut-off reply", |a| a.has_text_containing("The first section of the report"));
    app.wait_until("the Resume card", |a| a.has_text(INTERRUPTED));

    app.click_button("Resume");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let resumed = app.provider.requests();
    let resumed = resumed.iter().rev().find(|request| {
        let body = aiden_json::to_string(&request.body);
        body.contains("Continue where you left off.")
    });
    let body = aiden_json::to_string(&resumed.expect("the resumed request").body);
    assert!(body.contains("The first section of the report"), "the model reads what it had written: {body}");
}

#[test]
fn a_turn_the_quit_cut_off_between_tools_keeps_its_finished_steps_and_its_waiting_approval() {
    let mut app = launch(Options::default().with_workspace_permission("ask"));
    std::fs::write(app.workspace_dir().join("notes.txt"), "remember the milk").expect("notes");
    let call = |name: &str, arguments: Value| ScriptedCall {
        name: name.to_owned(),
        arguments: arguments.as_object().expect("an object").clone(),
    };
    let prompt = "Read the notes, then write the plan";
    let scenario = ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![
            call("read_file", json!({ "path": "notes.txt" })),
            call("write_file", json!({ "path": "plan.txt", "content": "plan" })),
        ],
        final_text: "This reply never arrives.".to_owned(),
    };
    let handle = app.provider.enqueue_tool_scenario(scenario).expect("scenario");
    app.send(prompt);
    app.wait_until("the approval", |a| a.button("Allow once").is_some());
    assert_eq!(handle.state().results.len(), 1, "the first tool answered: {:?}", handle.state());
    let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();

    let mut app = app.relaunch_with(|profile| {
        let message = last_message(&profile.paths.user_data, &chat_id);
        assert_cut_off_by_the_quit(&message);
        let steps = message.get("timeline").and_then(|timeline| timeline.get("steps")).and_then(Value::as_array);
        let steps: Vec<(&str, &str)> = steps
            .into_iter()
            .flatten()
            .filter(|step| text(step, &["kind"]) != "thinking")
            .map(|step| (text(step, &["toolName"]), text(step, &["status"])))
            .collect();
        assert_eq!(steps.first(), Some(&("read_file", "completed")), "{message:?}");
        assert_eq!(steps.get(1).map(|step| step.0), Some("write_file"), "{message:?}");
        assert!(steps.iter().all(|step| step.1 != "running"), "nothing looks unfinished: {steps:?}");
    });
    app.wait_until("the Resume card", |a| a.has_text(INTERRUPTED));
    assert!(app.role("list", "Saved approval requests").is_some(), "the approval the quit withdrew is named");
    assert!(app.button("Allow once").is_none(), "and never replayed");
    assert!(!app.workspace_dir().join("plan.txt").exists(), "the write never ran");
}

#[test]
fn nothing_new_starts_once_the_quit_is_final() {
    let mut app = launch(Options::default());
    let before = app.provider.requests().len();
    app.h.update(|s, _| assert!(commit_quit(s)));
    app.send("Too late to ask");
    for _ in 0..10 {
        app.pump();
    }
    let requests = app.provider.requests();
    assert_eq!(requests.len(), before, "no model was asked: {:?}", requests.last());
    let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();

    let mut app = app.relaunch_with(|profile| {
        // The prompt is kept and the turn says why it never ran.
        assert_cut_off_by_the_quit(&last_message(&profile.paths.user_data, &chat_id));
    });
    app.wait_until("the prompt", |a| a.has_text_containing("Too late to ask"));
}

/// Main's quit aborts the replies before it stops the scheduler, so the run reads its turn's end:
/// blocked, "Stopped before it finished.", with what was written (schedule-execution.ts:606-614)
/// and the chat it ran in (schedule-execution.ts:956-985). That chat then offers Resume, as any
/// reply a quit cut off (interrupted-reply.ts:20-33).
#[test]
fn a_scheduled_run_the_quit_cut_off_keeps_its_answer_and_goes_on_from_it() {
    let mut app = launch(Options::default());
    let prompt = "Scheduled e2e: quit in the middle of this.";
    let (task_id, _) = save_scheduled_task(&mut app, "Cut off by the quit", prompt);
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue");
    let id = task_id.clone();
    app.h.update(|s, _| s.scheduled_run_now(id.clone()));
    app.wait_until("the run's turn", |a| {
        a.provider.requests().iter().any(|request| aiden_json::to_string(&request.body).contains(prompt))
    });
    reply.push("Half of the scheduled answer");
    app.wait_until("the run's text", |a| {
        a.state().turns.live.values().any(|live| live.text.contains("Half of the scheduled answer"))
    });

    let chat_id = app.state().turns.live.keys().next().expect("the run's chat").clone();

    let mut app = app.relaunch();
    let runs = recorded_runs(&app, &task_id);
    assert_eq!(runs.len(), 1, "the run is recorded once: {runs:?}");
    assert_eq!(text(&runs[0], &["result"]), "blocked", "{runs:?}");
    assert_eq!(text(&runs[0], &["error"]), "Stopped before it finished.", "{runs:?}");
    assert_eq!(text(&runs[0], &["output"]), "Half of the scheduled answer", "{runs:?}");
    assert_eq!(text(&runs[0], &["chatId"]), chat_id, "{runs:?}");
    assert_eq!(runs[0].get("cancelled").and_then(Value::as_bool), Some(true), "{runs:?}");
    let message = last_message(&app.paths().user_data, &chat_id);
    assert_eq!(text(&message, &["content"]), "Half of the scheduled answer");
    assert_cut_off_by_the_quit(&message);

    app.h.update(|s, _| s.navigate(Route::Chat { chat_id: chat_id.clone() }));
    app.wait_until("the Resume card", |a| a.has_text(INTERRUPTED));
}

/// Locks (`uchg`) or unlocks (`nouchg`) the settings: a locked file (Finder's "Locked") still
/// reads, but nothing can take its place.
#[cfg(target_os = "macos")]
pub(super) fn lock_settings(app: &AppHarness, flag: &str) {
    let file = app.paths().user_data.join("settings.json");
    let status = std::process::Command::new("/usr/bin/chflags").arg(flag).arg(&file).status();
    assert!(status.expect("run chflags").success(), "chflags {flag}");
}

/// Computer Use was switched off, but the settings are locked and still say that it is on. The
/// settings can be saved again once `lock_settings(app, "nouchg")` ran.
#[cfg(target_os = "macos")]
pub(super) fn switch_off_that_is_not_saved(app: &mut AppHarness) {
    app.h.update(|s, _| {
        let on = s.services.stores.settings.mutate(|document| {
            let settings = document
                .as_object_mut()
                .and_then(|root| root.get_mut("settings")?.as_object_mut())
                .expect("saved settings");
            settings.insert("computerUseEnabled", Value::Bool(true));
            Ok(())
        });
        on.expect("Computer Use on");
    });
    lock_settings(app, "uchg");
    app.h.update(|s, _| assert!(s.services.computer_use.set_enabled(false).is_err(), "the switch is not saved"));
}

#[cfg(target_os = "macos")]
pub(super) const NOT_SAVED: &str = "Aiden is still open because Computer Use settings could not be saved.";

/// `prepareComputerUseForQuit`: a grant the person took back must not return at the next launch.
#[cfg(target_os = "macos")]
#[test]
fn a_quit_waits_until_computer_use_is_safely_off() {
    let mut app = launch(Options::default());
    let quit_from_the_menu = |app: &mut AppHarness| {
        app.h.update(|s, tx| assert!(menu::popup_pick(s, "role:quit", tx)));
        app.pump();
    };
    switch_off_that_is_not_saved(&mut app);
    quit_from_the_menu(&mut app);
    lock_settings(&app, "nouchg");
    assert!(!app.state().services.quit.is_committed(), "Aiden stays open");
    app.wait_until("the reason", |a| a.has_text(NOT_SAVED));
    // It still works, and quits once the setting can be saved.
    app.send("Still here?");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("the turn settles", |a| a.state().turns.live.is_empty());
    quit_from_the_menu(&mut app);
    assert!(app.state().services.quit.is_committed());
    drop(app.relaunch_with(|profile| {
        let settings = read_json(&profile.paths.user_data.join("settings.json"));
        let enabled = settings.get("settings").and_then(|settings| settings.get("computerUseEnabled"));
        assert_eq!(enabled.and_then(Value::as_bool), Some(false), "{settings:?}");
    }));
}

#[cfg(unix)]
#[test]
fn a_terminal_that_ignores_the_hang_up_does_not_outlive_the_app() {
    let mut app = launch(Options::default());
    app.click_key(TERMINAL_TOGGLE_KEY);
    app.wait_until("a shell", |a| a.state().terminal.panes.first().is_some_and(|pane| pane.shell_pid().is_some()));
    let shell = app.state().terminal.panes[0].shell_pid().expect("a shell");
    app.h.update(|s, _| s.terminal.panes[0].write_input(b"trap '' HUP; echo hang-up-$((40+2))-ignored\n"));
    app.wait_until("the trap", |a| crate::terminal::terminal_output_text(a).contains("hang-up-42-ignored"));
    drop(app.relaunch_with(|_| {
        let members = aiden_worktrees::managed_worktree_session_has_members(i64::from(shell)).expect("audit");
        assert!(!members, "the shell ended before the app did");
    }));
}
