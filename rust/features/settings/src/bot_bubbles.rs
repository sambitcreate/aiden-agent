//! Settings → Devices & Bots → Bots (`renderer/components/settings/bot-bubbles-settings.tsx`
//! on `origin/main`, PR #1140 + #1141).
//! Follows `docs/settings-design-system.md`: `SettingsSaveBanner`, `FieldSet` groups (`Bubbles`,
//! `Messaging`, `Related settings`), `Field` rows, trailing `Switch`es, and `FieldRowButton` links.

use aiden_icons::lucide;
use aiden_json::json;
use aiden_settings_core::SettingsSection;
use aiden_theme::generated::SETTINGS;
use aiden_ui::components::controls;
use aiden_ui::components::settings::{FieldLayout, field_row_button_tx};
use rune::{El, Tx, col, el, icon, row, text};

use crate::Look;
use crate::approvals::{
    BOT_MESSAGING_HINT_KEY, BOT_MESSAGING_KEY, BOT_MESSAGING_ROW_KEY, bot_messaging_enabled, mode as approval_mode,
};
use crate::host::SettingsHost;
use crate::save_banner::{SaveOptions, save_banner, save_patch};
use crate::widgets::{field, field_with_hint, info_hint, settings_group};

/// Element keys for the Bots settings tab.
pub const GROUP_KEY: &str = "bot-bubbles-settings";
pub const MESSAGING_GROUP_KEY: &str = "bots-messaging-settings";
pub const RELATED_GROUP_KEY: &str = "bots-related-settings";
pub const ALLOW_KEY: &str = "bot-bubbles-allow";
pub const FLOAT_KEY: &str = "bot-bubbles-float-over-apps";
pub const NO_FLOAT_NOTE_KEY: &str = "bot-bubbles-no-float-note";
pub const RELATED_LIMITS_KEY: &str = "bots-related-spending-limits";
pub const RELATED_APPROVALS_KEY: &str = "bots-related-approvals";

/// Copy, verbatim from `origin/main:renderer/components/settings/bot-bubbles-settings.tsx`.
pub mod copy {
    pub const TITLE: &str = "Bubbles";
    pub const ALLOW_LABEL: &str = "Allow bubbles";
    pub const ALLOW_DESC: &str = "Bot chats can shrink into floating heads you can open from anywhere. Off hides every head and the bubble button.";
    pub const FLOAT_LABEL: &str = "Float over other apps";
    pub const FLOAT_DESC: &str = "Heads stay on top of other apps. Off keeps them inside the Aiden window.";
    pub const NO_FLOAT_NOTE: &str = "On this desktop, heads stay inside the Aiden window.";
    pub const SAVE_ERROR: &str = "Aiden couldn’t save the bubble setting.";
    pub const ALLOW_SAVE_ERROR: &str = "Aiden couldn’t change Allow bubbles.";
    pub const FLOAT_SAVE_ERROR: &str = "Aiden couldn’t change Float over other apps.";
    pub const MESSAGING_TITLE: &str = "Messaging";
    pub const RELATED_TITLE: &str = "Related settings";
    pub const RELATED_LIMITS_TITLE: &str = "Bot spending limits";
    pub const RELATED_LIMITS_DESC: &str = "Monthly caps and routine limits in Context & Limits";
    pub const RELATED_APPROVALS_TITLE: &str = "Approvals";
    pub const RELATED_APPROVALS_DESC: &str = "When Bots ask before acting";
}

/// Stored `botBubblesEnabled` value, defaulting to `true`.
#[must_use]
pub fn current_enabled(host: &dyn SettingsHost) -> bool {
    host.app_settings().and_then(|s| s.extra.get("botBubblesEnabled")).and_then(|v| v.as_bool()) != Some(false)
}

/// Stored `botBubblesFloatOverApps` value, defaulting to `true`.
#[must_use]
pub fn current_float_over_apps(host: &dyn SettingsHost) -> bool {
    host.app_settings().and_then(|s| s.extra.get("botBubblesFloatOverApps")).and_then(|v| v.as_bool()) != Some(false)
}

/// Persist a `botBubblesEnabled` toggle through the shared inline save controller.
pub fn save_enabled(host: &mut dyn SettingsHost, checked: bool) {
    let _ = save_patch(
        host,
        "bots",
        json!({ "botBubblesEnabled": checked }),
        copy::ALLOW_SAVE_ERROR,
        SaveOptions::default(),
    );
}

/// Persist a `botBubblesFloatOverApps` toggle through the shared inline save controller.
pub fn save_float_over_apps(host: &mut dyn SettingsHost, checked: bool) {
    let _ = save_patch(
        host,
        "bots",
        json!({ "botBubblesFloatOverApps": checked }),
        copy::FLOAT_SAVE_ERROR,
        SaveOptions::default(),
    );
}

/// Persist a `botMessaging` toggle (non-optimistic security setting, routed through the inline
/// save banner).
pub fn save_bot_messaging(host: &mut dyn SettingsHost, checked: bool) {
    let _ = save_patch(
        host,
        "bots",
        json!({ "botMessaging": checked }),
        crate::approvals::copy::BOT_MESSAGING_FAILED,
        SaveOptions::non_optimistic(),
    );
}

/// The marker key that scrolls the Bubbles group into view when Settings opens at the `botBubbles`
/// anchor (`SettingsAnchorContext` in `bot-bubbles-settings.tsx`).
pub(crate) fn bubbles_anchor_key(host: &dyn SettingsHost) -> Option<String> {
    let ui = host.settings_ui();
    let request = (ui.section == SettingsSection::BotBubbles).then_some(ui.anchor).flatten()?;
    host.app_settings().is_some().then(|| format!("bots-bubbles-anchor-{request}"))
}

fn format_with_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_bot_monthly_cap(host: &dyn SettingsHost) -> (bool, String) {
    use aiden_limits::spending::{
        SpendingProviderFields, any_spending_limit_set, metered_provider_connected, parse_spending_limits_settings,
    };

    let spending_raw = host.app_settings().and_then(|s| s.extra.get("spendingLimits"));
    let parsed = spending_raw.and_then(parse_spending_limits_settings).unwrap_or_default();
    let summary = match parsed.bot_month_usd {
        Some(amount) if amount.fract() == 0.0 => format!("${} / mo", format_with_commas(amount as u64)),
        Some(amount) => {
            let whole = amount.trunc() as u64;
            let cents = ((amount - whole as f64) * 100.0).round() as u64;
            format!("${}.{cents:02} / mo", format_with_commas(whole))
        }
        None => "No limit".to_owned(),
    };
    let provider_fields: Vec<SpendingProviderFields> = host
        .limits_providers()
        .unwrap_or_default()
        .iter()
        .map(|provider| SpendingProviderFields {
            id: provider.id.clone(),
            base_url: provider.base_url.clone(),
            deployment: provider.deployment.clone(),
            has_key: Some(provider.has_key),
            credential_type: provider.credential_type.clone(),
        })
        .collect();
    let show = host.limits_providers_error()
        || host.limits_settings_error()
        || metered_provider_connected(&provider_fields)
        || any_spending_limit_set(&parsed);
    (show, summary)
}

/// Renders the `Devices & Bots → Bots` tab (`<BotsGeneralSettings />` / `<BotBubblesSettings />`).
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let disabled = host.app_settings().is_none();
    let enabled = current_enabled(host);
    let float_over_apps = current_float_over_apps(host);
    let bot_messaging_on = bot_messaging_enabled(host);
    let reduced = look.m.reduced;

    let allow_switch = controls::switch(
        ALLOW_KEY,
        copy::ALLOW_LABEL,
        enabled,
        move |s: &mut H| {
            if s.app_settings().is_some() {
                let next = !current_enabled(s);
                save_enabled(s, next);
            }
        },
        p,
    );
    let allow_switch = if disabled { allow_switch.disabled(true) } else { allow_switch };
    let allow_row = field(
        &format!("{ALLOW_KEY}-row"),
        copy::ALLOW_LABEL,
        Some(copy::ALLOW_DESC),
        allow_switch,
        FieldLayout::Trailing,
        look,
    );

    let second_row = if host.bot_bubbles_float_over_apps_available() {
        let float_disabled = disabled || !enabled;
        let float_switch = controls::switch(
            FLOAT_KEY,
            copy::FLOAT_LABEL,
            float_over_apps,
            move |s: &mut H| {
                if s.app_settings().is_some() && current_enabled(s) {
                    let next = !current_float_over_apps(s);
                    save_float_over_apps(s, next);
                }
            },
            p,
        );
        let float_switch = if float_disabled { float_switch.disabled(true) } else { float_switch };
        field(
            &format!("{FLOAT_KEY}-row"),
            copy::FLOAT_LABEL,
            Some(copy::FLOAT_DESC),
            float_switch,
            FieldLayout::Trailing,
            look,
        )
    } else {
        col()
            .key(NO_FLOAT_NOTE_KEY)
            .w_full()
            .px(SETTINGS.row_inset)
            .py(12.0)
            .min_h(64.0)
            .justify_center()
            .child(text(copy::NO_FLOAT_NOTE).font(t.small).color(p.text2).max_w(544.0).wrap())
    };

    let bubbles_group = col()
        .w_full()
        .children(bubbles_anchor_key(host).map(|key| {
            el().key(key).size(0.0, 0.0).a11y_hidden().on_mount(move |_: &mut H, tx: &mut Tx| {
                aiden_ui::scroll_into_view::glide_into_view(tx, GROUP_KEY, reduced);
            })
        }))
        .child(settings_group(GROUP_KEY, copy::TITLE, None, vec![allow_row, second_row], look));

    let mut bot_messaging_switch = controls::switch(
        BOT_MESSAGING_KEY,
        crate::approvals::copy::BOT_MESSAGING,
        bot_messaging_on,
        move |s: &mut H| {
            if s.app_settings().is_some() {
                let next = !bot_messaging_enabled(s);
                save_bot_messaging(s, next);
            }
        },
        p,
    );
    if disabled {
        bot_messaging_switch = bot_messaging_switch.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let messaging_row = field_with_hint(
        "approvals-bot-messaging-field",
        crate::approvals::copy::BOT_MESSAGING,
        Some(crate::approvals::copy::BOT_MESSAGING_DESCRIPTION),
        Some(info_hint(
            host,
            BOT_MESSAGING_HINT_KEY,
            "Bot messaging",
            crate::approvals::copy::BOT_MESSAGING_HINT,
            look,
        )),
        row().key(BOT_MESSAGING_ROW_KEY).child(bot_messaging_switch),
        FieldLayout::Trailing,
        look,
    );
    let messaging_group = settings_group(MESSAGING_GROUP_KEY, copy::MESSAGING_TITLE, None, vec![messaging_row], look);

    let (show_spending_limits, monthly_cap_summary) = format_bot_monthly_cap(host);
    let mut related_rows = Vec::new();
    if show_spending_limits {
        let trailing = row()
            .items_center()
            .gap(6.0)
            .child(text(monthly_cap_summary.clone()).font(t.small).color(p.text2))
            .child(icon(&lucide::CHEVRON_RIGHT, 16.0).color(p.text3).a11y_hidden());
        related_rows.push(field_row_button_tx(
            RELATED_LIMITS_KEY,
            None,
            copy::RELATED_LIMITS_TITLE,
            Some(copy::RELATED_LIMITS_DESC),
            Some((trailing, &monthly_cap_summary)),
            |s: &mut H, tx: &mut Tx| crate::shell::open_section(s, SettingsSection::Limits, tx),
            p,
            t,
        ));
    }
    let mode_label = approval_mode(host).label();
    let approvals_trailing = row()
        .items_center()
        .gap(6.0)
        .child(text(mode_label).font(t.small).color(p.text2))
        .child(icon(&lucide::CHEVRON_RIGHT, 16.0).color(p.text3).a11y_hidden());
    related_rows.push(field_row_button_tx(
        RELATED_APPROVALS_KEY,
        None,
        copy::RELATED_APPROVALS_TITLE,
        Some(copy::RELATED_APPROVALS_DESC),
        Some((approvals_trailing, mode_label)),
        |s: &mut H, tx: &mut Tx| crate::shell::open_section(s, SettingsSection::Approvals, tx),
        p,
        t,
    ));
    let related_group = settings_group(RELATED_GROUP_KEY, copy::RELATED_TITLE, None, related_rows, look);

    col()
        .key("bots-general-settings")
        .w_full()
        .children(save_banner::<H>(host, "bots", 16.0, look))
        .child(bubbles_group)
        .child(messaging_group)
        .child(related_group)
}
