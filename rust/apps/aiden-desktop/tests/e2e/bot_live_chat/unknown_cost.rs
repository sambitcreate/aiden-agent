//! A run whose cost is unknown waits on a card (`BotIssueCard inChat`): the card itself resumes it.

use super::*;

const TITLE: &str = "Review this run before resuming";
const HINT: &str = aiden_feature_bots::bot_issue_card::BOT_DISMISSED_UNKNOWN_COST_HINT;

/// Sends [`QUESTION`] while the provider fails every request, until the run waits on its card.
fn interrupted() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Bot Unknown Cost E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    create_bot(&mut app, "Meal Planner");
    app.wait_until("the self-intro finished", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.entries().is_empty() && !pane.is_running()
    });
    app.provider
        .fail_completions(QUESTION, std::env::var("T_COUNT").map_or(1, |n| n.parse().unwrap()), 500)
        .expect("scripted failures");
    app.fill("bcp-composer", QUESTION);
    app.press("Enter");
    app.wait_until("the run waits on its card", |a| a.role("group", TITLE).is_some());
    app
}

#[test]
fn the_card_of_a_run_with_an_unknown_cost_resumes_that_run() {
    let mut app = interrupted();
    assert!(app.button("Open chat").is_none(), "this is the chat");
    app.click_button("Resume");
    app.wait_until("the run finished", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.is_running() && a.role("group", TITLE).is_none()
    });
    assert!(!app.has_text(HINT));
}
