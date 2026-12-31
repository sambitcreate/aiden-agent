//! What a Bot spent counts once, also after Aiden starts again.

use std::sync::Arc;

use aiden_bots::memory::review::BotMemoryReviewOutcome;
use aiden_e2e::{AppHarness, Options};

use super::outside_content::{ask, create_bot, launch, open};
use super::pause_and_stop::{running, say_notes};

const BOT: &str = "bot-spender";

/// Has the fake model bill each answer as OpenRouter does.
pub(super) fn billed(app: &mut AppHarness) {
    let mut providers = app.state().services.providers.all();
    for provider in &mut providers {
        provider.deployment = Some("hosted".to_owned());
        provider.base_url = provider.base_url.replace("/v1", "/openrouter.ai/v1");
    }
    app.state().services.providers.set(providers);
    // Saved too: a relaunch reads it again, and the Bot keeps the model it was given.
    let save = |document: &mut aiden_json::Value| {
        let providers = document.as_object_mut().and_then(|document| document.get_mut("providers"));
        for provider in providers.and_then(aiden_json::Value::as_array_mut).expect("providers") {
            let provider = provider.as_object_mut().expect("a provider");
            let base = provider.get("baseUrl").and_then(aiden_json::Value::as_str).expect("its address");
            let base = base.replace("/v1", "/openrouter.ai/v1");
            provider.insert("baseUrl", base.into());
            provider.insert("deployment", "hosted".into());
        }
        Ok(())
    };
    app.state().services.stores.portable.update(save, &|| true, None).expect("save the provider");
    app.provider.bill_completions(0.25);
}

/// What the Bot spent this month, and how many requests Usage lists.
fn recorded(app: &AppHarness) -> (f64, f64) {
    let limits = &app.state().services.limits;
    let bots = limits.spending.bot_month_spends().expect("the ledger").bots;
    let spent = bots.iter().find(|row| row.bot_id == BOT).map_or(0.0, |row| row.spent_usd);
    (spent, limits.usage.summary("all").expect("the usage").totals.requests)
}

/// rust-only: a relaunch and the first reply after it add only that reply's own cost. The Bot also keeps the
/// model it was given: its provider was there all the time. Usage does not list a Bot's replies, as in main
/// (`usageStore.record` has no caller for them)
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
    open(&mut app, BOT);
    app.wait_until("the earlier chat", |a| a.has_text_containing("Done with: And on television?"));
    assert_eq!(recorded(&app), before);
    let asked = app.provider.requests().len();
    ask(&mut app, "And tomorrow?", vec![]);
    let sent = app.provider.requests()[asked..].iter().filter(|r| r.url.ends_with("/chat/completions")).count();
    let added = f64::from(u32::try_from(sent).expect("few requests"));
    assert_eq!(recorded(&app), (before.0 + 0.25 * added, before.1));
}

/// rust-only: a crash right after an answer was saved leaves its request open in the ledger though its cost
/// is known. The memory review that follows records it, as the next reply would, and goes on
#[test]
fn a_memory_review_records_what_a_crash_left_open() {
    let mut app = launch(Options::default().empty());
    billed(&mut app);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    say_notes(&mut app, BOT);
    app.provider.hold_completions();
    let ledger = app.state().paths.user_data.join("spending.json");
    let asked = app.provider.requests().len();
    app.fill("bcp-composer", "One more thing.");
    app.press("Enter");
    app.wait_until("the last request", |a| a.provider.requests().len() > asked);
    let at_crash = std::fs::read(&ledger).expect("the ledger");
    app.provider.release_completions();
    app.wait_until("its answer", |a| !running(a, BOT));
    let all = recorded(&app).0;

    let app = app.relaunch_after_crash(|profile| {
        std::fs::write(profile.paths.user_data.join("spending.json"), at_crash).expect("what the crash left");
    });
    assert!(recorded(&app).0 < all, "its cost is not in the ledger: {:?} of {all}", recorded(&app));
    let asked = app.provider.requests().len();
    let review = Arc::clone(&app.state().services.bots.runtime.services.memory_review);
    let outcome = std::thread::spawn(move || review.run_now(BOT)).join().expect("the review");
    assert!(matches!(outcome, BotMemoryReviewOutcome::Reviewed { .. }), "{outcome:?}");
    let reviews = f64::from(u32::try_from(app.provider.requests().len() - asked).expect("few requests"));
    assert_eq!(recorded(&app).0, all + 0.25 * reviews);
}
