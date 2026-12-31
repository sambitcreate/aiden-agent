//! port-of: renderer/main/bots/bot-spending-section.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::panel_fields::{PanelLook, PanelSelect};
use aiden_feature_bots_pages::spending_section::{
    BotSpendingLimitChoice, BotSpendingSectionInput, SpendingProviderInfo, bot_spending_section,
};
use rune::{Cx, El};

use super::{all_text, has_role_name, kit, mount_with};

fn free_providers() -> Vec<SpendingProviderInfo> {
    vec![SpendingProviderInfo {
        id: "ollama".to_owned(),
        has_key: true,
        credential_type: None,
        base_url: Some("http://127.0.0.1:11434/v1".to_owned()),
    }]
}

fn metered_providers() -> Vec<SpendingProviderInfo> {
    vec![SpendingProviderInfo {
        id: "openai".to_owned(),
        has_key: true,
        credential_type: Some("api_key".to_owned()),
        base_url: Some("https://api.openai.com/v1".to_owned()),
    }]
}

struct State {
    input: BotSpendingSectionInput,
    select: PanelSelect,
    saved: Vec<BotSpendingLimitChoice>,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, m) = kit();
    let section = bot_spending_section(
        &s.input,
        (&s.select, |st: &mut State| &mut st.select),
        Rc::new(|st: &mut State, next: BotSpendingLimitChoice| {
            st.input.choice = Some(next.clone());
            st.saved.push(next);
        }),
        PanelLook { m: &m, p: &p, t: &t },
    );
    rune::el().children(section)
}

fn state_with(input: BotSpendingSectionInput) -> State {
    State { input, select: PanelSelect::default(), saved: Vec::new() }
}

fn base_input() -> BotSpendingSectionInput {
    BotSpendingSectionInput {
        bot_name: "Ada".to_owned(),
        providers: free_providers(),
        choice: Some(BotSpendingLimitChoice::Default),
        ..Default::default()
    }
}

/// ts: with only free providers and no limit, the section stays out of the way
#[test]
fn with_only_free_providers_and_no_limit_the_section_stays_out_of_the_way() {
    let h = mount_with(state_with(base_input()), view);
    assert!(!has_role_name(&h, "combobox", "Ada’s monthly spending limit"));
    assert!(!all_text(&h).contains("Spending"));
}

/// ts: a provider that bills by the request, or the Bot's own limit, shows it
#[test]
fn a_provider_that_bills_by_the_request_or_the_bots_own_limit_shows_it() {
    let mut with_metered = base_input();
    with_metered.providers = metered_providers();
    let h1 = mount_with(state_with(with_metered), view);
    assert!(has_role_name(&h1, "combobox", "Ada’s monthly spending limit"));

    let mut with_limit = base_input();
    with_limit.choice = Some(BotSpendingLimitChoice::Amount { usd: 5.0 });
    let h2 = mount_with(state_with(with_limit), view);
    assert!(has_role_name(&h2, "combobox", "Ada’s monthly spending limit"));
    assert!(all_text(&h2).contains("$5.00"));
}

/// ts: settings or a Bot limit that can't be read show the section rather than hide a limit
#[test]
fn settings_or_a_bot_limit_that_cant_be_read_show_the_section_rather_than_hide_a_limit() {
    let mut settings_fail = base_input();
    settings_fail.settings_error = true;
    let h1 = mount_with(state_with(settings_fail), view);
    assert!(has_role_name(&h1, "combobox", "Ada’s monthly spending limit"));

    let mut limit_fail = base_input();
    limit_fail.limit_unread = true;
    limit_fail.choice = None;
    let h2 = mount_with(state_with(limit_fail), view);
    assert!(has_role_name(&h2, "combobox", "Ada’s monthly spending limit"));
}

/// rust-only: the selector offers the presets and saves the chosen limit when picked (React's SpendingAmountSelect)
#[test]
fn the_selector_offers_the_presets_and_saves_the_chosen_limit_when_picked() {
    let mut input = base_input();
    input.providers = metered_providers();
    input.defaults.bot_month_usd = Some(10.0);
    input.spent_usd = Some(3.5);
    let mut h = mount_with(state_with(input), view);
    assert!(all_text(&h).contains("Default ($10.00)"));
    assert!(all_text(&h).contains("$3.50 spent this month."));

    h.click("bot-spending-limit-select");
    h.settle();
    assert!(has_role_name(&h, "listbox", "Ada’s monthly spending limit"));
    let options = all_text(&h);
    assert!(options.contains("No limit"), "got: {options}");
    assert!(options.contains("$5.00"), "got: {options}");
    assert!(options.contains("$500.00"), "got: {options}");

    let no_limit = h.by_role("option", "No limit").expect("No limit option");
    h.click_node(&no_limit);
    h.settle();
    assert_eq!(h.state().saved, vec![BotSpendingLimitChoice::None]);
    assert!(!has_role_name(&h, "listbox", "Ada’s monthly spending limit"));
}
