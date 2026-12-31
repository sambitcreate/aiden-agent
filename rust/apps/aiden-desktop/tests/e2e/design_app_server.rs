//! port-of: tests/e2e/design-app-server.spec.ts
//!
//! Design mode's live app on the real desktop app: the card, the workspace's dev server run by
//! the real npm, and the presence grace that stops it. The TS screenshots have no assertion and
//! are not taken.

pub(crate) mod helpers;

use aiden_design_core::design_app::DesignAppPhase;
use aiden_design_core::design_app::DesignAppProblem;
use aiden_e2e::E2E_WORKSPACE_ID;
use helpers::*;

const DESIGN_CHAT: &str = "Design the landing page";
const SECOND_CHAT: &str = "Another look at the landing page";
const GRACE: &str = "AIDEN_E2E_DESIGN_APP_GRACE_MS";

fn stopped(app: &mut aiden_e2e::AppHarness, chat_id: &str, origin: &str) {
    wait_long(app, "the app to stop", 20_000, |a| phase(a, chat_id) == Some(DesignAppPhase::Stopped));
    wait_long(app, "the server to go", 10_000, |_| !answers(origin));
}

/// ts: turning design mode on shows the run-app card with the script text; Not now starts nothing
#[test]
fn turning_design_mode_on_shows_the_run_app_card_and_not_now_starts_nothing() {
    let mut app = launch(&[(GRACE, "2000")]);
    let predev = format!("echo preparing &&{}echo ready", "\n".repeat(12));
    seed_app(app.workspace_dir(), "node server.mjs", Some(&predev));
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    let card = wait_card(&mut app);
    let text = text_in(&app, &card);
    for part in [
        "node server.mjs",
        "Script predev \u{b7} 13 lines",
        "[11 blank lines]",
        "echo ready",
        "This approves the commands above.",
    ] {
        assert!(text.contains(part), "{part:?} in {text}");
    }
    app.wait_until("Allow to be in view", |a| button_in(a, &card, "Allow").is_some_and(|b| a.hittable(&b)));
    let not_now = button_in(&app, &card, "Not now").expect("Not now");
    app.wait_until("Not now to have focus", |a| a.h.focused_node().is_some_and(|n| n.key() == not_now.key()));

    click_in(&mut app, &card, "Not now");
    app.wait_until("the card to go", |a| run_card(a).is_none());
    app.wait_until("the declined problem", |a| declined(a, &chat_id));
    assert_eq!(phase(&app, &chat_id), Some(DesignAppPhase::Stopped));
}

/// ts: Allow starts the app and it reaches running at http://127.0.0.1:<port>; leaving design mode stops it after the grace period
#[test]
fn allow_starts_the_app_and_leaving_design_mode_stops_it_after_the_grace_period() {
    let mut app = launch(&[(GRACE, "2000")]);
    seed_app(app.workspace_dir(), "node server.mjs", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    let origin = allow_and_run(&mut app, &chat_id);
    assert!(answers(&origin));

    slash(&mut app, "/design off");
    app.wait_until("the canvas to go", |a| canvas(a).is_none());
    stopped(&mut app, &chat_id, &origin);
}

/// rust-only: the app runs without the keys of the person's model providers (`launchEnv` in
/// `design-canvas/main.ts`), and keeps the tokens its own tools sign in with.
#[test]
fn the_app_runs_without_the_model_providers_keys() {
    let mut app = launch(&[
        (GRACE, "2000"),
        ("OPENROUTER_API_KEY", "or-e2e"),
        ("ANTHROPIC_AUTH_TOKEN", "bearer-e2e"),
        ("AWS_BEARER_TOKEN_BEDROCK", "bedrock-e2e"),
        ("GH_TOKEN", "gh-e2e"),
    ]);
    seed_app(app.workspace_dir(), "env > seen-env.txt && node server.mjs", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    allow_and_run(&mut app, &chat_id);
    let seen = std::fs::read_to_string(app.workspace_dir().join("seen-env.txt")).expect("the app's environment");
    assert!(seen.contains("GH_TOKEN=gh-e2e"), "a tool's own token stays");
    for default in ["PAGER=cat", "TERM=dumb", "GIT_TERMINAL_PROMPT=0"] {
        assert!(seen.lines().any(|line| line == default), "{default}");
    }
    for key in ["or-e2e", "bearer-e2e", "bedrock-e2e"] {
        assert!(!seen.contains(key), "{key} reached the app");
    }
}

/// ts: showing the Chat pane in the stacked layout stops the server after the grace period
#[test]
fn showing_the_chat_pane_in_the_stacked_layout_stops_the_server_after_the_grace_period() {
    let mut app = launch(&[(GRACE, "2000")]);
    seed_app(app.workspace_dir(), "node server.mjs", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    let origin = allow_and_run(&mut app, &chat_id);

    // Below 680 px the panes stack, and the Chat pane shows: no canvas is on screen.
    app.resize((640.0, 900.0));
    app.wait_until("the stacked layout's pane switch", |a| a.role("radiogroup", "Design mode view").is_some());
    assert!(canvas(&app).is_none(), "no canvas is on screen");
    assert!(app.has_state("radio", "Chat", "checked"), "Chat is the shown pane");
    stopped(&mut app, &chat_id, &origin);
}

/// ts: a second chat in the same workspace turning design mode on doesn't start a second server or ask again
#[test]
fn a_second_chat_in_the_same_workspace_neither_starts_a_second_server_nor_asks_again() {
    let mut app = launch(&[(GRACE, "15000")]);
    seed_app(app.workspace_dir(), "node server.mjs", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    let origin = allow_and_run(&mut app, &chat_id);
    let first = root_app(&app, &chat_id).expect("the app");

    app.click_button("New Agent");
    choose_workspace(&mut app);
    send_first_message(&mut app, SECOND_CHAT);
    let second = app.state().open_chat_id().expect("the second chat").to_owned();
    assert_ne!(second, chat_id);
    slash(&mut app, "/design");
    app.wait_until("the design canvas", |a| canvas(a).is_some());

    run_for(&mut app, 3_000);
    assert!(run_card(&app).is_none(), "no second card");
    let running: Vec<_> = apps(&app, &second).into_iter().filter(|a| a.phase == DesignAppPhase::Running).collect();
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].origin.as_deref(), Some(origin.as_str()));
    assert_eq!(running[0].revision, first.revision);
    assert!(answers(&origin));
}

/// `gate: workspaceMutationGate` (`design-canvas/main.ts:453`): while the workspace is being changed
/// or deleted a waiting start ends and no other begins; afterwards the app starts as usual.
#[test]
fn no_app_starts_while_its_workspace_is_changing() {
    let mut app = launch(&[(GRACE, "15000")]);
    seed_app(app.workspace_dir(), "node server.mjs", None);
    let chat_id = open_design_chat(&mut app, DESIGN_CHAT);
    wait_card(&mut app);
    let interrupted = |a: &aiden_e2e::AppHarness| {
        root_app(a, &chat_id).is_some_and(|status| status.problem == Some(DesignAppProblem::Interrupted))
    };

    let change = app.state().workspace_changes.mutations.begin(E2E_WORKSPACE_ID).expect("the change");
    app.wait_until("the waiting start to end", |a| run_card(a).is_none() && interrupted(a));
    choose(&mut app, "Start");
    run_for(&mut app, 1_000);
    assert!(run_card(&app).is_none(), "nothing starts during the change");
    assert!(interrupted(&app));

    drop(change);
    choose(&mut app, "Start");
    let origin = allow_and_run(&mut app, &chat_id);
    assert!(answers(&origin));
}
