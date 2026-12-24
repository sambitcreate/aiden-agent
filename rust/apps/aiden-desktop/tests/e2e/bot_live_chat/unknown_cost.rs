//! A run whose cost is unknown waits on a card (`BotIssueCard inChat`): the card itself resumes it.

use super::*;

const TITLE: &str = "Review this run before resuming";
/// The card's own button, not the "was interrupted" bar's.
const RESUME: &str = "bcp-issue-card-action-resume_run";
const HINT: &str = aiden_feature_bots_pages::issue_card::bot_issue_card::BOT_DISMISSED_UNKNOWN_COST_HINT;

/// Sends [`QUESTION`] to a hosted model that fails, until the run waits on its card.
fn interrupted() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Bot Unknown Cost E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    // Only a hosted model can cost something, and a server error doesn't say whether this one did.
    let mut providers = app.state().services.providers.all();
    for provider in &mut providers {
        provider.deployment = Some("hosted".to_owned());
    }
    app.state().services.providers.set(providers);
    create_bot(&mut app, "Meal Planner");
    app.wait_until("the self-intro finished", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.entries().is_empty() && !pane.is_running()
    });
    app.provider.fail_completions(QUESTION, 1, 500).expect("scripted failure");
    app.fill("bcp-composer", QUESTION);
    app.press("Enter");
    app.wait_until("the run waits on its card", |a| a.role("group", TITLE).is_some());
    app
}

#[test]
fn the_card_of_a_run_with_an_unknown_cost_resumes_that_run() {
    let mut app = interrupted();
    assert!(app.button("Open chat").is_none(), "this is the chat");
    app.wait_until("the card offers Resume", |a| a.h.by_key(RESUME).is_some());
    app.click_key(RESUME);
    app.wait_until("Aiden asks about the charge", |a| a.h.by_key("bcp-cost-confirm").is_some());
    app.click_key("bcp-cost-confirm");
    app.wait_until("the run finished", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.is_running() && a.role("group", TITLE).is_none()
    });
    assert!(!app.has_text(HINT));
}

#[test]
fn a_dismissed_run_with_an_unknown_cost_says_why_its_card_stays() {
    let mut app = interrupted();
    app.click_button("Dismiss");
    app.wait_until("the card explains itself", |a| a.has_text(HINT));
    assert!(app.role("group", TITLE).is_some());
    assert!(app.h.by_key(RESUME).is_none(), "there is no run left to resume");
}
