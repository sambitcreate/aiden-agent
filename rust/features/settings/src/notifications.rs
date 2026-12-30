//! Settings → Notifications (`renderer/components/settings/notifications-settings.tsx`, #1197):
//! the Message previews switch, a picture of a banner as it looks now, and the way to the quiet
//! hours of scheduled tasks and Bots.
//!
//! The switch is a privacy control: it and the picture change only once the setting is saved.

use aiden_icons::lucide;
use aiden_json::json;
use aiden_settings_core::SettingsSection;
use aiden_theme::generated::RADII;
use aiden_ui::components::controls;
use aiden_ui::components::settings::{FieldLayout, field_row_button_tx};
use rune::{El, TextStyle, Tx, col, icon, row, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::save_banner::{SaveOptions, save_banner, save_patch};
use crate::widgets::{field, settings_group, with_shadows};

/// The scope of this page's saves.
const SCOPE: &str = "notifications";
/// The Message previews switch.
pub const PREVIEWS_KEY: &str = "notifications-previews";
/// The text of the pictured banner.
pub const SAMPLE_BODY_KEY: &str = "notification-banner-preview-body";
/// The row that opens Scheduled tasks.
pub const SCHEDULED_KEY: &str = "notifications-open-scheduled-tasks";
/// The row that opens Bots.
pub const BOTS_KEY: &str = "notifications-open-bots";

/// Copy, verbatim from `notifications-settings.tsx`.
pub mod copy {
    pub const PRIVACY_TITLE: &str = "Privacy";
    pub const PREVIEWS_LABEL: &str = "Message previews";
    pub const PREVIEWS_DESC: &str =
        "Show a single-line summary in notification banners. Turn off to hide content when screen sharing or locked.";
    pub const SAVE_ERROR: &str = "Couldn't save the notification previews setting.";
    pub const SAMPLE_LABEL: &str = "Banner preview";
    pub const SAMPLE_DESC_ON: &str = "How banners appear right now with previews turned on.";
    pub const SAMPLE_DESC_OFF: &str = "How banners appear right now with previews turned off.";
    pub const SAMPLE_REGION: &str = "Desktop notification banner preview";
    pub const SAMPLE_SENDER: &str = "Ada";
    pub const SAMPLE_TIME: &str = "now";
    pub const SAMPLE_BODY_ON: &str = "Drafted the Q3 summary — ready for your review.";
    pub const SAMPLE_BODY_OFF: &str = "Needs your input";
    pub const SCHEDULES_TITLE: &str = "Where schedules live";
    pub const SCHEDULED_TITLE: &str = "Scheduled tasks";
    pub const SCHEDULED_DESC: &str = "Default notify, quiet hours, and daily limit";
    pub const BOTS_TITLE: &str = "Bots";
    pub const BOTS_DESC: &str = "Per-Bot quiet hours and daily limits in each Bot's Settings tab";
}

/// The saved `notificationPreviews`: on unless it was turned off.
#[must_use]
pub fn previews_enabled(host: &dyn SettingsHost) -> bool {
    host.app_settings().and_then(|s| s.extra.get("notificationPreviews")).and_then(|v| v.as_bool()) != Some(false)
}

fn save_previews(host: &mut dyn SettingsHost, on: bool) {
    let _ =
        save_patch(host, SCOPE, json!({ "notificationPreviews": on }), copy::SAVE_ERROR, SaveOptions::non_optimistic());
}

/// The picture of a banner, on the tinted ground the page gives it.
fn sample_banner(previews: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mark = with_shadows(
        row().a11y_hidden().size(36.0, 36.0).items_center().justify_center().radius(RADII.control).fill(p.accent),
        p,
        p.elevation.control,
    )
    .child(icon(&lucide::SPARKLES, 18.0).color(p.accent_foreground));
    // `text-regular-strong` is no class of main's, so the name keeps the page's own 14/21 text.
    let sender = TextStyle { line_height: 21.0, ..t.regular };
    let heading = row()
        .w_full()
        .items_start()
        .justify_between()
        .gap(8.0)
        .child(text(copy::SAMPLE_SENDER).font(sender).color(p.text).truncate().min_w(0.0))
        .child(text(copy::SAMPLE_TIME).font(t.small).color(p.text3).mt(3.0));
    let body = text(if previews { copy::SAMPLE_BODY_ON } else { copy::SAMPLE_BODY_OFF })
        .key(SAMPLE_BODY_KEY)
        .font(t.small)
        .color(p.text2)
        .mt(2.0)
        .truncate();
    let banner = row()
        .key("notification-banner-preview")
        .role("region")
        .label(copy::SAMPLE_REGION)
        .w_full()
        .max_w(360.0)
        .items_start()
        .gap(12.0)
        .padding(14.0)
        .radius(RADII.card)
        .fill(p.popover)
        .child(mark)
        .child(col().grow(1.0).min_w(0.0).child(heading).child(body));
    row()
        .w_full()
        .items_center()
        .justify_center()
        .padding(20.0)
        .radius(RADII.card)
        .fill(p.control.alpha(p.control.a * 0.6))
        .child(with_shadows(banner, p, p.elevation.control))
}

fn link<H: SettingsHost + 'static>(
    key: &str,
    (title, description): (&str, &str),
    section: SettingsSection,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    field_row_button_tx(
        key,
        None,
        title,
        Some(description),
        Some((icon(&lucide::CHEVRON_RIGHT, 16.0).color(p.text3).a11y_hidden(), "")),
        move |s: &mut H, tx: &mut Tx| crate::shell::open_section(s, section, tx),
        p,
        t,
    )
}

/// The Notifications page.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let previews = previews_enabled(host);
    let mut switch = controls::switch(
        PREVIEWS_KEY,
        copy::PREVIEWS_LABEL,
        previews,
        |s: &mut H| {
            if s.app_settings().is_some() {
                let next = !previews_enabled(s);
                save_previews(s, next);
            }
        },
        &look.p,
    );
    if host.app_settings().is_none() {
        switch = switch.disabled(true);
    }
    let previews_row = field(
        "notifications-previews-row",
        copy::PREVIEWS_LABEL,
        Some(copy::PREVIEWS_DESC),
        switch,
        FieldLayout::Trailing,
        look,
    );
    let sample_row = field(
        "notifications-banner-preview-row",
        copy::SAMPLE_LABEL,
        Some(if previews { copy::SAMPLE_DESC_ON } else { copy::SAMPLE_DESC_OFF }),
        sample_banner(previews, look),
        FieldLayout::Vertical,
        look,
    );
    let links = vec![
        link::<H>(SCHEDULED_KEY, (copy::SCHEDULED_TITLE, copy::SCHEDULED_DESC), SettingsSection::ScheduledTasks, look),
        link::<H>(BOTS_KEY, (copy::BOTS_TITLE, copy::BOTS_DESC), SettingsSection::Bots, look),
    ];
    col()
        .key("notifications-settings")
        .w_full()
        .children(save_banner::<H>(host, SCOPE, 16.0, look))
        .child(settings_group("notifications-privacy", copy::PRIVACY_TITLE, None, vec![previews_row, sample_row], look))
        .child(settings_group("notifications-schedules", copy::SCHEDULES_TITLE, None, links, look))
}
