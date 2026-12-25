//! What a Bot spent counts once, also after Aiden starts again.

use aiden_e2e::{AppHarness, Options};

use super::outside_content::{ask, create_bot, launch, open};

const BOT: &str = "bot-spender";

/// Has the fake model bill each answer as OpenRouter does.
fn billed(app: &mut AppHarness) {
    let mut providers = app.state().services.providers.all();
    for provider in &mut providers {
        provider.deployment = Some("hosted".to_owned());
        if !provider.base_url.contains("/openrouter.ai/") {
            provider.base_url = provider.base_url.replace("/v1", "/openrouter.ai/v1");
        }
    }
    app.state().services.providers.set(providers);
    app.provider.bill_completions(0.25);
}

/// What the Bot spent this month, and how many requests Usage lists.
fn recorded(app: &AppHarness) -> (f64, f64) {
    let limits = &app.state().services.limits;
    let bots = limits.spending.bot_month_spends().expect("the ledger").bots;
    let spent = bots.iter().find(|row| row.bot_id == BOT).map_or(0.0, |row| row.spent_usd);
    (spent, limits.usage.summary("all").expect("the usage").totals.requests)
}

/// rust-only: a relaunch and the first reply after it add only that reply's own cost. Usage does not list
/// a Bot's replies, as in main (`usageStore.record` has no caller for them)
#[test]
fn an_answer_from_before_a_relaunch_is_not_spent_again() {
    let mut app = launch(Options::default().empty());
    billed(&mut app);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    ask(&mut app, "What is in the news?", vec![]);
    ask(&mut app, "And on television?", vec![]);
    let before = recorded(&app);
    assert!(before.0 >= 0.5, "both answers cost something: {before:?}");

    let mut app = app.relaunch();
    billed(&mut app);
    open(&mut app, BOT);
    assert_eq!(recorded(&app), before);
    let asked = app.provider.requests().len();
    ask(&mut app, "And tomorrow?", vec![]);
    let sent = app.provider.requests()[asked..].iter().filter(|r| r.url.ends_with("/chat/completions")).count();
    let added = f64::from(u32::try_from(sent).expect("few requests"));
    assert_eq!(recorded(&app), (before.0 + 0.25 * added, before.1));
}
