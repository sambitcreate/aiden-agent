//! Settings → Experiments (`renderer/components/settings/experiments-settings.tsx`, `origin/main`
//! `#1128`): opt-in early features users can turn on and test.
//!
//! `draws_own_heading` is `false` for all Settings pages (`#1137`): the single `<h1>` heading is
//! owned by `SettingsPage` in `shell.rs`.
//!
//! port-of: renderer/components/settings/experiments-settings.test.tsx

use aiden_icons::lucide;
use aiden_theme::ChatViewStyle;
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, icon, row, text};

use crate::Look;
use crate::appearance::{flush, retry, update};
use crate::host::SettingsHost;
use crate::widgets::{info_hint, settings_group};

/// Copy, verbatim from `experiments-settings.tsx`.
pub mod copy {
    pub const CHAT: &str = "Chat";
    pub const CHAT_BUBBLES: &str = "Chat bubbles";
    pub const EXPERIMENTAL: &str = "Experimental";
    pub const CHAT_BUBBLES_DESCRIPTION: &str =
        "Show one prompt and reply per magnetic card instead of the classic chat stream.";
    pub const CHAT_BUBBLES_HINT: &str =
        "Includes a left scrubber rail, calm working bubble, opt-in Work Trace, and minimized outcome pills.";
    pub const RETRY: &str = "Retry";
    pub const SAVE_FAILED: &str = "Aiden could not save experiment settings.";
}

/// Element keys.
pub const PAGE_KEY: &str = "experiments-page";
pub const CHAT_BUBBLES_SWITCH_KEY: &str = "experiments-chat-bubbles";
pub const CHAT_BUBBLES_HINT_KEY: &str = "experiments-chat-bubbles-hint";
pub const BANNER_KEY: &str = "experiments-status";
pub const RETRY_KEY: &str = "experiments-retry";

/// Toggles Chat bubbles (`ChatViewStyle::Cards` vs `ChatViewStyle::Classic`) and persists
/// immediately, matching `ExperimentsSettings`.
pub fn set_chat_bubbles_enabled(host: &mut dyn SettingsHost, enabled: bool) {
    let style = if enabled { ChatViewStyle::Cards } else { ChatViewStyle::Classic };
    update(host, |cfg| {
        cfg.chat_view_style = style;
    });
    flush(host);
}

fn error_callout<H: SettingsHost + 'static>(message: &str, can_retry: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut card = row()
        .key(BANNER_KEY)
        .role("alert")
        .w_full()
        .items_center()
        .gap(10.0)
        .px(12.0)
        .py(10.0)
        .mb(16.0)
        .radius(RADII.card)
        .fill(p.status(Tone::Red).surface)
        .child(icon(&lucide::TRIANGLE_ALERT, 16.0).color(p.status(Tone::Red).ink).a11y_hidden())
        .child(text(message.to_owned()).font(t.small).color(p.text).wrap().min_w(0.0).grow(1.0));

    if can_retry {
        card = card.child(
            Button::<H>::new(RETRY_KEY, copy::RETRY)
                .variant(Variant::Filled)
                .size(Size::Small)
                .reduced(look.m.reduced)
                .on_press(|h: &mut H, _tx: &mut Tx| retry(h))
                .build(p, t),
        );
    }
    card
}

/// Settings → Experiments page body (mounted under `SettingsSection::Experiments`).
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let config = host.appearance_config();
    let hydrated = config.is_some();
    let enabled = config.is_some_and(|c| c.chat_view_style == ChatViewStyle::Cards);
    let save_error = host.settings_ui().appearance.save_error.as_deref();
    let can_retry = host.settings_ui().appearance.pending_save.is_some();

    let mut out = col().key(PAGE_KEY).w_full();
    if let Some(error) = save_error {
        let msg = if error.trim().is_empty() { copy::SAVE_FAILED } else { error };
        out = out.child(error_callout::<H>(msg, can_retry, look));
    }

    let label_row = row()
        .items_center()
        .gap(8.0)
        .child(text(copy::CHAT_BUBBLES).font(t.strong_plain).color(p.text))
        .child(badge(copy::EXPERIMENTAL, BadgeColor::Gray, true, p, t))
        .child(info_hint(host, CHAT_BUBBLES_HINT_KEY, "chat bubbles", copy::CHAT_BUBBLES_HINT, look));

    let copy_col = col()
        .min_w(0.0)
        .grow(1.0)
        .child(label_row)
        .child(text(copy::CHAT_BUBBLES_DESCRIPTION).font(t.small).color(p.text2).mt(2.0).max_w(544.0).wrap());

    let mut toggle = switch::<H>(
        CHAT_BUBBLES_SWITCH_KEY,
        copy::CHAT_BUBBLES,
        enabled,
        move |h: &mut H| {
            let next = h.appearance_config().is_none_or(|c| c.chat_view_style != ChatViewStyle::Cards);
            set_chat_bubbles_enabled(h, next);
        },
        p,
    );
    if !hydrated {
        toggle = toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }

    let field_row = row()
        .key("experiments-chat-bubbles-field")
        .role("group")
        .label(copy::CHAT_BUBBLES)
        .items_center()
        .w_full()
        .px(SETTINGS.row_inset)
        .py(12.0)
        .min_h(64.0)
        .gap(SETTINGS.row_gap)
        .child(copy_col)
        .child(row().justify_end().child(toggle));

    out.child(settings_group("experiments-chat-group", copy::CHAT, None, vec![field_row], look))
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use aiden_rune_test::Harness;
    use aiden_theme::ChatViewStyle;

    use super::*;
    use crate::fake::FakeSettingsHost;

    /// ts: Chat bubbles experiment defaults off and toggles chatViewStyle between cards and classic
    #[test]
    fn experiments_chat_bubbles_defaults_off_and_toggles_between_cards_and_classic() {
        let host = FakeSettingsHost::new(aiden_settings_core::SettingsSection::Experiments);
        let mut h = Harness::mount(host, |s, _| page(s, &Look::fallback(false)), (800.0, 480.0), false);
        assert_eq!(h.state().appearance.as_ref().expect("appearance").chat_view_style, ChatViewStyle::Classic);
        let sw = h.by_key(CHAT_BUBBLES_SWITCH_KEY).expect("Chat bubbles switch");
        h.click_node(&sw);
        h.settle();
        assert_eq!(h.state().appearance.as_ref().expect("appearance").chat_view_style, ChatViewStyle::Cards);

        let sw = h.by_key(CHAT_BUBBLES_SWITCH_KEY).expect("Chat bubbles switch");
        h.click_node(&sw);
        h.settle();
        assert_eq!(h.state().appearance.as_ref().expect("appearance").chat_view_style, ChatViewStyle::Classic);
    }

    #[test]
    fn experiments_surfaces_save_error_callout_with_retry_action() {
        let mut host = FakeSettingsHost::new(aiden_settings_core::SettingsSection::Experiments);
        host.fail_appearance_save = Some("Disk full".to_owned());
        let mut h = Harness::mount(host, |s, _| page(s, &Look::fallback(false)), (800.0, 480.0), false);
        let sw = h.by_key(CHAT_BUBBLES_SWITCH_KEY).expect("switch");
        h.click_node(&sw);
        h.settle();
        assert!(h.by_key(BANNER_KEY).is_some(), "error callout shown on save failure");
        assert!(h.by_key(RETRY_KEY).is_some(), "Retry button shown");

        h.update(|s, _| s.fail_appearance_save = None);
        let retry_btn = h.by_key(RETRY_KEY).expect("retry button");
        h.click_node(&retry_btn);
        h.settle();
        assert!(h.by_key(BANNER_KEY).is_none(), "Retry clears save error once save succeeds");
    }
}
