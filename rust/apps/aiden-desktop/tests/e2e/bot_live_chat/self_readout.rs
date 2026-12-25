//! What a Bot reads about itself: its own spending and its access, never the person's totals.

use aiden_e2e::Options;
use aiden_json::json;

use super::outside_content::{ask, call, create_bot, launch, open};

/// rust-only: a Bot tells the person what it spent and what it may do
#[test]
fn a_bot_reads_its_own_spending_and_rules() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, "news");
    create_bot(&app, "other");
    open(&mut app, "news");
    let calls = vec![call("aiden_usage", json!({})), call("bot_list_rules", json!({}))];
    let answers = ask(&mut app, "What may you do, and what did it cost?", calls);
    let [(_, usage), (_, rules)] = answers.as_slice() else { panic!("{answers:?}") };
    assert!(usage.contains("news") && usage.contains("ownBotLimit"), "{usage}");
    for private in ["botMonthSpends", "other", "chatUsd"] {
        assert!(!usage.contains(private), "{private} is not the Bot's to read: {usage}");
    }
    assert!(rules.contains("accessMode") && rules.contains("capabilities"), "{rules}");
}
