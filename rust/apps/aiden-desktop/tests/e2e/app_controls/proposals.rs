//! The cards an agent proposes a change with, in the reply that made them
//! (renderer/components/app-proposal-card.tsx).

use super::*;

fn texts_under(app: &AppHarness, path: &str) -> String {
    let prefix = format!("{path}/");
    let inside = app.h.elements().into_iter().filter(|node| node.path.starts_with(&prefix));
    inside.filter_map(|node| node.text).collect::<Vec<_>>().join("\n")
}

/// The cards the open chat shows, by title, with the text of each.
fn cards(app: &AppHarness) -> Vec<(String, String)> {
    let cards = app.all("region").into_iter().filter(|node| node.key().starts_with("app-proposal-"));
    cards.map(|card| (card.name().unwrap_or_default().to_owned(), texts_under(app, &card.info.path))).collect()
}

/// rust-only: a reply keeps its card: answerable while open, a receipt after an answer and a restart, and
/// a word that the card is gone once the store has dropped it
#[test]
fn a_proposal_card_stays_in_its_reply_through_an_answer_a_restart_and_a_pruned_store() {
    const APPLIED: &str = "Updated spending limits.";
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let prompt = "Proposal test: suggest a spending limit.";
    let limit = json!({ "action": "propose_spending_limit", "chatUsd": 12.5 });
    let scenario = ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![call("aiden_system_proposals", limit)],
        final_text: "A limit to look at.".to_owned(),
    };
    app.provider.enqueue_tool_scenario(scenario).expect("enqueue tool scenario");
    app.fill(COMPOSER_INPUT_KEY, prompt);
    app.click_button("Send message");
    app.wait_until("a card that can be approved", |a| a.button("Save Limits").is_some_and(|b| a.hittable(&b)));

    // The card is part of the conversation: under its reply, above the composer.
    let top = |key: &str| app.h.by_key(key).expect(key).info.rect[1];
    let card = app.all("region").into_iter().find(|node| node.key().starts_with("app-proposal-")).expect("the card");
    let reply = app.role("text", "A limit to look at.").expect("the reply").info.rect[1];
    assert!(reply < card.info.rect[1] && card.info.rect[1] < top(COMPOSER_INPUT_KEY));
    assert!(cards(&app)[0].1.contains("$12.50"), "{:?}", cards(&app));

    app.click_button("Save Limits");
    app.wait_until("the receipt", |a| cards(a).iter().any(|(_, text)| text.contains(APPLIED)));
    assert!(app.button("Save Limits").is_none());

    let mut app = app.relaunch();
    app.wait_until("the receipt after a restart", |a| cards(a).iter().any(|(_, text)| text.contains(APPLIED)));

    let mut app = app.relaunch_with(|profile| {
        std::fs::remove_file(profile.paths.user_data.join("app-proposals.json")).expect("the saved cards");
    });
    app.wait_until("the card without its store", |a| !cards(a).is_empty());
    let gone = cards(&app);
    assert_eq!(gone.len(), 1);
    assert_eq!(gone[0].0, "Update Spending Limits");
    assert!(gone[0].1.contains("Proposal no longer active."), "{gone:?}");
}
