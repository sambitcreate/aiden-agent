//! The open Bot's monthly spending limit in its settings tab (`bot-spending-section.tsx`).

use std::rc::Rc;

use aiden_feature_bots_pages::spending_section::{
    BotSpendingLimitChoice, BotSpendingSectionInput, SpendingDefaults, bot_spending_section_controlled,
};
use aiden_limits::spending::{SpendingProviderFields, any_spending_limit_set, metered_provider_connected};
use aiden_ui::{Pal, Type};
use rune::El;

use crate::app::App;

/// What was read for one Bot. `choice: None` with `unread` means the limit couldn't be read.
#[derive(Debug, Default)]
pub struct BotSpendingState {
    bot_id: Option<String>,
    choice: Option<BotSpendingLimitChoice>,
    unread: bool,
    open: bool,
}

impl BotSpendingState {
    /// Whether the list of limits is open.
    pub(super) const fn menu_open(&self) -> bool {
        self.open
    }
}

fn choice_of(limit: Option<Option<f64>>) -> BotSpendingLimitChoice {
    match limit {
        None => BotSpendingLimitChoice::Default,
        Some(None) => BotSpendingLimitChoice::None,
        Some(Some(usd)) => BotSpendingLimitChoice::Amount { usd },
    }
}

fn limit_of(choice: &BotSpendingLimitChoice) -> Option<Option<f64>> {
    match choice {
        BotSpendingLimitChoice::Default => None,
        BotSpendingLimitChoice::None => Some(None),
        BotSpendingLimitChoice::Amount { usd } => Some(Some(*usd)),
    }
}

/// Reads the Bot's own limit when its settings open.
pub(super) fn load(app: &mut App, bot_id: &str) {
    let read = app.services.limits.spending.own_bot_limit(bot_id);
    app.bots_ui.spending = BotSpendingState {
        bot_id: Some(bot_id.to_owned()),
        unread: read.is_err(),
        choice: read.ok().map(choice_of),
        open: false,
    };
}

fn change(app: &mut App, next: &BotSpendingLimitChoice) {
    app.bots_ui.spending.open = false;
    let Some(bot_id) = app.bots_ui.spending.bot_id.clone() else { return };
    // The shown choice only moves once it is saved, so a failure leaves it as it was.
    match app.services.limits.spending.set_bot_limit(&bot_id, limit_of(next)) {
        Ok(_) => app.bots_ui.spending.choice = Some(next.clone()),
        Err(_) => {
            let name = app.bots_ui.computer_tab.bot_name.clone();
            app.toast_error_now(&format!("Couldn’t change {name}’s spending limit."), None);
        }
    }
}

fn input(s: &App, bot_id: &str) -> BotSpendingSectionInput {
    let state = &s.bots_ui.spending;
    let settings = s.services.limits.spending.settings();
    let providers: Vec<SpendingProviderFields> = s
        .providers
        .list
        .iter()
        .map(|provider| SpendingProviderFields {
            id: provider.id.clone(),
            base_url: (!provider.base_url.is_empty()).then(|| provider.base_url.clone()),
            deployment: provider.deployment.clone(),
            has_key: Some(provider.has_key),
            credential_type: provider.credential_type.clone(),
        })
        .collect();
    let settings_error = settings.is_err();
    let limits = settings.unwrap_or_default();
    BotSpendingSectionInput {
        bot_name: s.bots_ui.computer_tab.bot_name.clone(),
        metered_connected: metered_provider_connected(&providers),
        any_limit_set: any_spending_limit_set(&limits),
        providers_error: s.providers.load_error.is_some(),
        settings_error,
        limit_unread: state.unread,
        defaults: SpendingDefaults {
            bot_month_usd: limits.bot_month_usd,
            month_start_day: limits.month_start_day.and_then(|day| u32::try_from(day).ok()).unwrap_or(1),
            ..Default::default()
        },
        choice: state.choice.clone(),
        spent_usd: s
            .bots_ui
            .chat_pane
            .spending
            .as_ref()
            .filter(|spending| spending.owner_id == bot_id)
            .map(|spending| spending.spent_usd),
        ..Default::default()
    }
}

pub(super) fn view(s: &App, p: &Pal, t: &Type) -> Option<El> {
    let bot_id = s.bots_ui.active_bot_id.as_deref()?;
    if s.bots_ui.spending.bot_id.as_deref() != Some(bot_id) {
        return None;
    }
    Some(bot_spending_section_controlled::<App>(
        &input(s, bot_id),
        s.bots_ui.spending.open,
        Rc::new(|app: &mut App| {
            app.bots_ui.spending.open = !app.bots_ui.spending.open;
            app.sync();
        }),
        Rc::new(|app: &mut App, choice: BotSpendingLimitChoice| {
            change(app, &choice);
            app.sync();
        }),
        p,
        t,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots::tools::tests::test_app_with_bot;

    #[test]
    fn a_chosen_limit_is_saved_and_read_back() {
        let (_tmp, mut app, bot) = test_app_with_bot();
        let bot_id = bot.id;
        load(&mut app, &bot_id);
        assert_eq!(app.bots_ui.spending.choice, Some(BotSpendingLimitChoice::Default));

        for choice in [
            BotSpendingLimitChoice::Amount { usd: 10.0 },
            BotSpendingLimitChoice::None,
            BotSpendingLimitChoice::Default,
        ] {
            change(&mut app, &choice);
            app.bots_ui.spending = BotSpendingState::default();
            load(&mut app, &bot_id);
            assert_eq!(app.bots_ui.spending.choice.as_ref(), Some(&choice));
        }
    }
}
