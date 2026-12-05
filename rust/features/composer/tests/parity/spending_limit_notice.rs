//! port-of: renderer/components/spending/spending-limit-notice.test.tsx

use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{SpendingState, SpendingStatus};
use pretty_assertions::assert_eq;

use super::{button_names, mount, states, subtree_texts};

fn base(state: SpendingState, spent: f64) -> SpendingStatus {
    SpendingStatus {
        bot_name: Some("Ada".to_owned()),
        bot: true,
        period: "month".to_owned(),
        limit_usd: 20.0,
        extra_usd: 0.0,
        spent_usd: spent,
        state,
    }
}

fn mount_with(status: SpendingStatus, allowing: bool) -> aiden_rune_test::Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.spending = Some(status);
    host.state.spending_allowing = allowing;
    mount(host)
}

/// ts: under its limit a Bot shows nothing; nearing it, one quiet line and no action
#[test]
fn under_its_limit_a_bot_shows_nothing_nearing_it_one_quiet_line() {
    let under = mount_with(base(SpendingState::Under, 2.0), false);
    assert!(under.by_key("spending-notice").is_none());

    let nearing = mount_with(base(SpendingState::Nearing, 17.0), false);
    assert_eq!(subtree_texts(&nearing, "spending-notice"), ["Ada has used $17.00 of its $20.00 limit this month."]);
    assert!(button_names(&nearing, "spending-notice").is_empty());
    assert!(nearing.all_by_role("alert").is_empty());
}

/// ts: at its limit the Bot's chat announces it and offers Allow more and Change limits
#[test]
fn at_its_limit_the_bots_chat_offers_allow_more_and_change_limits() {
    let mut reached = mount_with(base(SpendingState::Reached, 20.4), false);
    let alert = reached.by_role("alert", "Spending limit reached").expect("the reached notice is announced");
    assert!(alert.key().ends_with("spending-notice"));
    let texts = subtree_texts(&reached, "spending-notice").join(" ");
    assert!(texts.contains("Ada reached its $20.00 spending limit this month."), "{texts}");
    assert!(texts.contains("It has spent $20.40."), "{texts}");
    assert_eq!(button_names(&reached, "spending-notice"), ["Change limits", "Allow $20.00 more"]);
    assert!(reached.click("spending-allow-more"));
    reached.settle();
    assert_eq!(reached.state().allow_more, 1);

    let busy = mount_with(base(SpendingState::Reached, 20.4), true);
    assert!(
        states(&busy, "button", "Allow $20.00 more").contains(&"disabled".to_owned()),
        "a second tap waits for the first"
    );
}
