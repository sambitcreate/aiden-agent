//! Settings → Bots → Bubbles (`renderer/components/settings/bot-bubbles-settings.tsx`).
//! Follows `docs/settings-design-system.md`: one `FieldSet`, `Field` rows, trailing `Switch`es.

use aiden_json::json;
use aiden_theme::generated::SETTINGS;
use aiden_ui::components::controls;
use aiden_ui::components::settings::FieldLayout;
use rune::{El, col, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::widgets::{field, settings_group};

/// Element keys for the Bot Bubbles settings page.
pub const GROUP_KEY: &str = "bot-bubbles-settings";
pub const ALLOW_KEY: &str = "bot-bubbles-allow";
pub const FLOAT_KEY: &str = "bot-bubbles-float-over-apps";
pub const NO_FLOAT_NOTE_KEY: &str = "bot-bubbles-no-float-note";

/// Copy, verbatim from `renderer/components/settings/bot-bubbles-settings.tsx`.
pub mod copy {
    pub const TITLE: &str = "Bubbles";
    pub const ALLOW_LABEL: &str = "Allow bubbles";
    pub const ALLOW_DESC: &str = "Bot chats can shrink into floating heads you can open from anywhere. Off hides every head and the bubble button.";
    pub const FLOAT_LABEL: &str = "Float over other apps";
    pub const FLOAT_DESC: &str = "Heads stay on top of other apps. Off keeps them inside the Aiden window.";
    pub const NO_FLOAT_NOTE: &str = "On this desktop, heads stay inside the Aiden window.";
    pub const SAVE_ERROR: &str = "Aiden couldn’t save the bubble setting.";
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

/// Persist a `botBubblesEnabled` toggle.
pub fn save_enabled(host: &mut dyn SettingsHost, checked: bool) {
    if let Err(err) = host.save_settings(&json!({ "botBubblesEnabled": checked })) {
        let msg = if err.trim().is_empty() { copy::SAVE_ERROR } else { &err };
        host.toast_error(msg, None);
    }
}

/// Persist a `botBubblesFloatOverApps` toggle.
pub fn save_float_over_apps(host: &mut dyn SettingsHost, checked: bool) {
    if let Err(err) = host.save_settings(&json!({ "botBubblesFloatOverApps": checked })) {
        let msg = if err.trim().is_empty() { copy::SAVE_ERROR } else { &err };
        host.toast_error(msg, None);
    }
}

/// Renders the `Bubbles` settings page (`<BotBubblesSettings />`).
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let disabled = host.app_settings().is_none();
    let enabled = current_enabled(host);
    let float_over_apps = current_float_over_apps(host);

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

    settings_group(GROUP_KEY, copy::TITLE, None, vec![allow_row, second_row], look)
}
