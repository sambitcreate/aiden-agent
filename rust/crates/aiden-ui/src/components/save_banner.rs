//! The inline "couldn't save" banner of a settings section
//! (`renderer/components/settings/settings-save-banner.tsx`).

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use rune::{El, Tx, col, icon, row, text};

use super::button::{Button, Size, Variant};
use crate::pal::Tone;
use crate::{Pal, Type};

/// What a [`settings_save_banner`] says (`SettingsSaveBannerProps`).
#[derive(Clone, Copy, Debug)]
pub struct SaveBanner<'a> {
    /// The heading.
    pub title: &'a str,
    /// The authored failure copy with the reason after it.
    pub error: &'a str,
    /// Whether Retry shows.
    pub can_retry: bool,
    /// Whether a retry runs now (Retry is disabled).
    pub retrying: bool,
    /// Space under the banner.
    pub mb: f32,
}

/// `<SettingsSaveBanner />`: a soft red `Callout` (`role="alert"`) with the alert glyph, title and
/// detail, then Retry and Dismiss. The controls are `<key>-retry` and `<key>-dismiss`.
pub fn settings_save_banner<S: 'static>(
    key: &str,
    banner: &SaveBanner<'_>,
    on_retry: impl Fn(&mut S, &mut Tx) + 'static,
    on_dismiss: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let status = p.status(Tone::Red);
    let mut actions = row().items_center().gap(6.0);
    if banner.can_retry {
        actions = actions.child(
            Button::new(format!("{key}-retry"), "Retry")
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(banner.retrying)
                .on_press(on_retry)
                .build(p, t),
        );
    }
    actions = actions.child(
        Button::new(format!("{key}-dismiss"), "Dismiss")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::X)
            .icon_only()
            .on_press(on_dismiss)
            .build(p, t),
    );
    let copy = col()
        .min_w(0.0)
        .grow(1.0)
        .gap(2.0)
        .child(text(banner.title.to_owned()).font(t.small_strong).color(status.ink).wrap())
        .child(text(banner.error.to_owned()).font(t.small).color(status.ink).wrap());
    row()
        .key(key.to_owned())
        .role("alert")
        .w_full()
        .items_start()
        .justify_between()
        .gap(12.0)
        .padding(12.0)
        .mb(banner.mb)
        .radius(RADII.card)
        .fill(status.surface)
        .child(
            row()
                .min_w(0.0)
                .grow(1.0)
                .items_start()
                .gap(10.0)
                .child(icon(&lucide::CIRCLE_ALERT, 16.0).color(status.ink).mt(2.0).a11y_hidden())
                .child(copy),
        )
        .child(actions)
}
