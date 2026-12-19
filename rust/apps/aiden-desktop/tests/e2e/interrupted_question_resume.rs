//! port-of: tests/e2e/interrupted-question-resume.spec.ts

use std::path::Path;

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario, read_optional_json};
use aiden_json::{Value, json};

const QUESTION: &str = "Which database should the new service use?";
const BEFORE_RESTART: &str = "Question from before a restart";
const ANSWERING: &str = "Answering the question you asked before Aiden restarted";
const INTERRUPTED: &str = "This reply was interrupted";
const TASK: &str = "Workspace brief";

fn launch() -> AppHarness {
    let options = Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app
}

fn run_tool(app: &mut AppHarness, prompt: &str, name: &str, arguments: &Value, final_text: &str) {
    let arguments = arguments.as_object().expect("tool arguments").clone();
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: name.to_owned(), arguments }],
            final_text: final_text.to_owned(),
        })
        .expect("scenario");
    app.send(prompt);
}

fn ask(app: &mut AppHarness, prompt: &str, final_text: &str) {
    let arguments = json!({
        "questions": [{
            "question": QUESTION,
            "header": "Database",
            "options": [
                { "label": "Postgres", "description": "Matches the rest of the stack." },
                { "label": "SQLite", "description": "Simplest to run." },
            ],
        }],
    });
    run_tool(app, prompt, "ask_user_question", &arguments, final_text);
    app.wait_until("the question", asking);
}

fn asking(app: &AppHarness) -> bool {
    app.role("heading", QUESTION).is_some()
}

fn saved_waits(user_data: &Path) -> String {
    std::fs::read_to_string(user_data.join("interrupted-waits.json")).unwrap_or_default()
}

fn task_count(user_data: &Path) -> usize {
    let tasks = read_optional_json(&user_data.join("schedules.json")).unwrap_or_else(|| json!([]));
    let named = |task: &&Value| task.get("name").and_then(Value::as_str) == Some(TASK);
    tasks.as_array().expect("schedules.json lists tasks").iter().filter(named).count()
}

/// ts: a question waiting at a ${ending} is asked again after relaunch, and the answer starts a new turn
#[test]
fn a_question_waiting_at_an_ending_is_asked_again_after_relaunch_and_the_answer_starts_a_new_turn() {
    for ending in ["crash", "quit"] {
        let mut app = launch();
        let prompt = format!("Set up the new service before the {ending}");
        ask(&mut app, &prompt, "This reply never arrives.");

        let mut app = if ending == "crash" { app.relaunch_after_crash(|_| {}) } else { app.relaunch() };
        app.wait_until("the prompt", |a| a.has_text_containing(&prompt));
        app.wait_until("the recovered question", |a| a.role("status", BEFORE_RESTART).is_some() && asking(a));
        // The question replaces the plain Resume card, so only one of them can send.
        assert!(!app.has_text(INTERRUPTED), "{ending}");
        // Never automatic: nothing is sent until the person answers.
        app.advance_clock(1_000);
        assert!(!app.has_text_containing(ANSWERING), "{ending}");

        app.click_starting("button", "2 SQLite");
        app.click_button("Submit");
        app.wait_until("the answer as a new turn", |a| a.has_text_containing(ANSWERING));
        assert!(app.has_text_containing("Answer: SQLite"), "{ending}");
        app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
        assert!(app.role("status", BEFORE_RESTART).is_none(), "{ending}");
        assert!(!app.has_text(INTERRUPTED), "{ending}");
    }
}

/// ts: closing a question from before a restart leaves the plain Resume card
#[test]
fn closing_a_question_from_before_a_restart_leaves_the_plain_resume_card() {
    let mut app = launch();
    ask(&mut app, "Ask me something, then I quit", "This reply never arrives.");

    let mut app = app.relaunch();
    app.wait_until("the recovered question", asking);
    app.click_button("Close questionnaire");
    app.wait_until("the Resume card", |a| a.has_text(INTERRUPTED));
    assert!(!asking(&app));

    // Dismissed for good: another relaunch does not ask again.
    let mut app = app.relaunch();
    app.wait_until("the Resume card again", |a| a.has_text(INTERRUPTED));
    assert!(!asking(&app));
}

/// ts: a question withdrawn by a window reload is not kept on disk
///
/// The Rust window has no page to reload. Leaving for Settings takes the chat off the window in the
/// same way: the card is withdrawn while Aiden keeps running.
#[test]
fn a_question_withdrawn_by_a_window_reload_is_not_kept_on_disk() {
    let mut app = launch();
    ask(&mut app, "Ask me something, then I reload", "The reply went on without an answer.");
    let user_data = app.paths().user_data.clone();
    app.wait_until("the saved question", |_| saved_waits(&user_data).contains(QUESTION));

    app.click_button("Settings");
    app.wait_until("Settings", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Back to app");
    // The reply goes on without an answer, so a later crash must not offer the question again.
    app.wait_until("the rest of the reply", |a| a.has_text_containing("The reply went on without an answer."));
    app.wait_until("the question off the disk", |_| !saved_waits(&user_data).contains(QUESTION));
}

/// ts: recovery shows a saved approval without replaying it (${approved ? "already executed" : "still pending"})
#[test]
fn recovery_shows_a_saved_approval_without_replaying_it() {
    for approved in [false, true] {
        let mut app = launch();
        let user_data = app.paths().user_data.clone();
        let arguments = json!({
            "action": "create",
            "name": TASK,
            "cron": "0 9 * * 1-5",
            "timezone": "America/New_York",
            "prompt": "Summarize important workspace changes without modifying files.",
        });
        let prompt = "Make me a weekday workspace brief";
        run_tool(&mut app, prompt, "schedule_task", &arguments, "This reply never arrives.");
        app.wait_until("the approval", |a| a.button("Allow once").is_some());
        app.wait_until("the saved approval", |_| saved_waits(&user_data).contains(TASK));

        let app = if approved {
            let saved = saved_waits(&user_data);
            app.provider.hold_completions();
            app.click_button("Allow once");
            app.wait_until("the created task", |_| task_count(&user_data) == 1);
            // The old disk snapshot a crash leaves before the wait's removal is committed.
            app.relaunch_after_crash(|_| {
                std::fs::write(user_data.join("interrupted-waits.json"), &saved).expect("restore the saved wait");
            })
        } else {
            app.relaunch()
        };
        let mut app = app;
        app.wait_until("the Resume card", |a| a.has_text(INTERRUPTED));
        assert!(app.has_text_containing("Check whether the action ran before trying it again."), "{approved}");
        assert!(app.role("list", "Saved approval requests").is_some(), "{approved}");
        assert!(app.has_text_containing("Create scheduled task \"Workspace brief\""), "{approved}");
        assert!(app.button("Allow once").is_none(), "{approved}");
        assert_eq!(task_count(app.paths().user_data.as_path()), usize::from(approved));
    }
}
