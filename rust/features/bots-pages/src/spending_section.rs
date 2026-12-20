//! Bot Profile → Spending section (`renderer/main/bots/bot-spending-section.tsx`).

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::{Pal, Type};
use rune::{Align, El, Side, col, el, icon, row, text};
use serde::{Deserialize, Serialize};

/// Dollar presets offered by `SpendingAmountSelect` (`SPENDING_LIMIT_PRESETS_USD`).
pub const SPENDING_LIMIT_PRESETS_USD: &[f64] = &[1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0];

/// A Bot's monthly spending limit choice (`BotSpendingLimitChoice`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotSpendingLimitChoice {
    Default,
    None,
    Amount { usd: f64 },
}

/// Provider entry inspected for metered billing (`meteredProviderConnected`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendingProviderInfo {
    pub id: String,
    #[serde(default)]
    pub has_key: bool,
    #[serde(default)]
    pub credential_type: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
}

/// Global spending defaults from settings.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SpendingDefaults {
    pub bot_month_usd: Option<f64>,
    pub mac_month_usd: Option<f64>,
    pub month_start_day: u32,
}

/// Inputs driving `BotSpendingSection` visibility and rendering.
#[derive(Debug, Clone, Default)]
pub struct BotSpendingSectionInput {
    pub bot_name: String,
    pub providers: Vec<SpendingProviderInfo>,
    /// The app already found a provider that bills per request among all its providers.
    pub metered_connected: bool,
    /// Any default limit is set, for chats, Bots or routine runs (`anySpendingLimitSet`).
    pub any_limit_set: bool,
    pub providers_error: bool,
    pub settings_error: bool,
    pub limit_unread: bool,
    pub defaults: SpendingDefaults,
    pub choice: Option<BotSpendingLimitChoice>,
    pub spent_usd: Option<f64>,
}

/// Returns `true` when any connected provider bills per request (`meteredProviderConnected`).
pub fn metered_provider_connected(providers: &[SpendingProviderInfo]) -> bool {
    providers.iter().any(|p| {
        if !p.has_key {
            return false;
        }
        if p.credential_type.as_deref() == Some("oauth") {
            return false;
        }
        if p.credential_type.as_deref() == Some("api_key") {
            return true;
        }
        if let Some(url) = &p.base_url {
            let lower = url.to_ascii_lowercase();
            let is_local = lower.contains("127.0.0.1") || lower.contains("localhost") || lower.contains("[::1]");
            return !is_local && p.credential_type.is_some();
        }
        false
    })
}

/// Whether the Spending section should be shown (`bot-spending-section.tsx:69-77`).
pub fn should_show_bot_spending_section(input: &BotSpendingSectionInput) -> bool {
    let any_default_limit =
        input.any_limit_set || input.defaults.bot_month_usd.is_some() || input.defaults.mac_month_usd.is_some();
    let bot_override =
        matches!(input.choice, Some(BotSpendingLimitChoice::None | BotSpendingLimitChoice::Amount { .. }));
    input.providers_error
        || input.settings_error
        || input.limit_unread
        || input.metered_connected
        || metered_provider_connected(&input.providers)
        || any_default_limit
        || bot_override
        || input.spent_usd.is_some()
}

/// `$5.00`, `$0.42`, `$1,250.00`; an amount under a cent reads `less than $0.01` (`formatUsd`).
pub fn format_usd(amount: f64) -> String {
    if !amount.is_finite() || amount <= 0.0 {
        return "$0.00".to_owned();
    }
    if amount < 0.005 {
        return "less than $0.01".to_owned();
    }
    let cents = (amount * 100.0).round() as u64;
    let whole = cents / 100;
    let frac = cents % 100;
    let digits = whole.to_string();
    let mut grouped = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    format!("${grouped}.{frac:02}")
}

pub fn ordinal_day(day: u32) -> String {
    let d = day.clamp(1, 31);
    let suffix = match d % 100 {
        11..=13 => "th",
        _ => match d % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        },
    };
    format!("{d}{suffix}")
}

fn choice_display(choice: Option<&BotSpendingLimitChoice>, defaults: &SpendingDefaults) -> String {
    match choice {
        None | Some(BotSpendingLimitChoice::Default) => {
            let inner = defaults.bot_month_usd.map(format_usd).unwrap_or_else(|| "no limit".to_owned());
            format!("Default ({inner})")
        }
        Some(BotSpendingLimitChoice::None) => "No limit".to_owned(),
        Some(BotSpendingLimitChoice::Amount { usd }) => format_usd(*usd),
    }
}

/// Choice values offered by the selector (`SpendingAmountSelect`).
pub fn spending_choice_values(choice: Option<&BotSpendingLimitChoice>) -> Vec<BotSpendingLimitChoice> {
    let mut values = vec![BotSpendingLimitChoice::Default, BotSpendingLimitChoice::None];
    let mut amounts: Vec<f64> = SPENDING_LIMIT_PRESETS_USD.to_vec();
    if let Some(BotSpendingLimitChoice::Amount { usd }) = choice
        && *usd > 0.0
        && !amounts.iter().any(|preset| (preset - usd).abs() < 1e-9)
    {
        amounts.push(*usd);
        amounts.sort_by(|a, b| a.total_cmp(b));
    }
    for usd in amounts {
        values.push(BotSpendingLimitChoice::Amount { usd });
    }
    values
}

/// Choice label in the selector.
fn choice_option_label(choice: &BotSpendingLimitChoice, defaults: &SpendingDefaults) -> String {
    choice_display(Some(choice), defaults)
}

/// Controlled `BotSpendingSection` with its open selector and change callback.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn bot_spending_section_controlled<S: 'static>(
    input: &BotSpendingSectionInput,
    open: bool,
    on_toggle: crate::SimpleCallback<S>,
    on_change: crate::ActionCallback<S, BotSpendingLimitChoice>,
    p: &Pal,
    t: &Type,
) -> El {
    if !should_show_bot_spending_section(input) {
        return el();
    }
    let start_day = ordinal_day(if input.defaults.month_start_day == 0 { 1 } else { input.defaults.month_start_day });
    let spent = input.spent_usd.map(|u| format!("{} spent this month. ", format_usd(u))).unwrap_or_default();
    let desc = format!("{spent}The month starts over on the {start_day}. Routines count too.");
    let label = format!("{}’s monthly spending limit", input.bot_name);
    let current = choice_display(input.choice.as_ref(), &input.defaults);
    let disabled = input.choice.is_none();

    let cb_toggle = on_toggle.clone();
    let trigger = row()
        .key("bot-spending-limit-select")
        .role("combobox")
        .label(label.clone())
        .items_center()
        .gap(6.0)
        .px(10.0)
        .py(6.0)
        .radius(RADII.control)
        .fill(p.input)
        .border(1.0, p.border_field)
        .hover_fill(p.control_hover)
        .disabled(disabled)
        .focusable(!disabled)
        .child(text(current).font(t.small).color(p.text))
        .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden());
    let trigger = if disabled { trigger } else { trigger.on_press(move |s: &mut S| cb_toggle(s)) };
    let mut control = col().gap(4.0).child(trigger);
    if open && !disabled {
        let mut list = crate::with_shadows(
            col()
                .key("bot-spending-limit-options")
                .role("listbox")
                .label(label)
                .gap(2.0)
                .padding(4.0)
                .radius(RADII.popover)
                .fill(p.popover)
                .border(1.0, p.border_field)
                .anchored("bot-spending-limit-select".to_owned(), Side::Bottom, Align::End, 4.0)
                .raise(),
            p.elevation.popover,
        );
        for choice in spending_choice_values(input.choice.as_ref()) {
            let option_label = choice_option_label(&choice, &input.defaults);
            let selected = match (&choice, input.choice.as_ref()) {
                (BotSpendingLimitChoice::Default, None | Some(BotSpendingLimitChoice::Default)) => true,
                (BotSpendingLimitChoice::None, Some(BotSpendingLimitChoice::None)) => true,
                (BotSpendingLimitChoice::Amount { usd: a }, Some(BotSpendingLimitChoice::Amount { usd: b })) => {
                    (a - b).abs() < 1e-9
                }
                _ => false,
            };
            let cb = on_change.clone();
            let choice_for_press = choice.clone();
            let mut opt = row()
                .key(format!("bot-spending-limit-option-{}", option_label.replace(['$', ',', ' ', '(', ')'], "-")))
                .role("option")
                .label(option_label.clone())
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(RADII.control)
                .hover_fill(p.list_hover)
                .checked(selected)
                .focusable(true)
                .on_press(move |s: &mut S| cb(s, choice_for_press.clone()))
                .child(text(option_label).font(t.small).color(p.text));
            if selected {
                opt = opt.child(icon(&lucide::CHECK, 14.0).color(p.accent).a11y_hidden());
            }
            list = list.child(opt);
        }
        control = control.child(list);
    }

    field_set(
        "bot-spending-section",
        "Spending",
        None,
        vec![field(
            "bot-spending-monthly-limit",
            "Monthly limit",
            Some(&desc),
            control,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        )],
        Chrome::Settings,
        p,
        t,
    )
}

/// Renders `BotSpendingSection` (`bot-spending-section.tsx`). Returns an empty element when hidden.
pub fn bot_spending_section(input: &BotSpendingSectionInput, p: &Pal, t: &Type) -> El {
    if !should_show_bot_spending_section(input) {
        return el();
    }
    let start_day = ordinal_day(if input.defaults.month_start_day == 0 { 1 } else { input.defaults.month_start_day });
    let spent = input.spent_usd.map(|u| format!("{} spent this month. ", format_usd(u))).unwrap_or_default();
    let desc = format!("{spent}The month starts over on the {start_day}. Routines count too.");
    let label = format!("{}’s monthly spending limit", input.bot_name);
    let current = choice_display(input.choice.as_ref(), &input.defaults);

    let combobox = row()
        .key("bot-spending-limit-select")
        .role("combobox")
        .label(label)
        .items_center()
        .gap(6.0)
        .px(10.0)
        .py(6.0)
        .radius(RADII.control)
        .fill(p.input)
        .border(1.0, p.border_field)
        .disabled(input.choice.is_none())
        .child(text(current).font(t.small).color(p.text))
        .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden());

    field_set(
        "bot-spending-section",
        "Spending",
        None,
        vec![field(
            "bot-spending-monthly-limit",
            "Monthly limit",
            Some(&desc),
            combobox,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        )],
        Chrome::Settings,
        p,
        t,
    )
}
