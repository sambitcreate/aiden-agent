//! The Chat group and the Chat details card under it (`appearance-settings.tsx:657-751`).

use aiden_keymap::CommandId;
use aiden_theme::{AppearanceConfig, ChatViewStyle};
use aiden_ui::components::controls;
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::text::{BadgeColor, badge};
use rune::{El, Tx, el, row, text};

use super::{
    BROWSER_LINK_OPENING_KEY, BUSY_SEND_KEY, CHAT_BUBBLES_KEY, COLLAPSE_KEY, CONTEXT_USAGE_KEY, INLINE_VISUALS_KEY,
    TOOL_ACTIVITY_KEY, WORK_DETAILS_KEY, browser_link_opening_label, copy, inline_visuals_label, select_field, update,
};
use crate::Look;
use crate::folds::PageFold;
use crate::host::{OpenSelect, SettingsHost};

/// `showsBotToolActivity(config.showToolActivity, bots)`.
pub fn shows_tool_activity(host: &dyn SettingsHost, config: &AppearanceConfig) -> bool {
    config.show_tool_activity.unwrap_or_else(|| host.bots_detailed_activity())
}

pub(super) fn chat_group<H: SettingsHost + 'static>(host: &H, config: &AppearanceConfig, look: &Look) -> El {
    let open = host.settings_ui().open_select;
    let mut rows = vec![select_field(
        host,
        OpenSelect::WorkDetails,
        (WORK_DETAILS_KEY, copy::WORK_DETAILS, copy::WORK_DETAILS_DESCRIPTION),
        config.work_details.label(),
        open,
        look,
    )];
    if let Some(link_pref) = host.browser_link_opening() {
        let desc = if host.platform() == aiden_core::Platform::MacOs {
            copy::LINKS_DESCRIPTION_MAC
        } else {
            copy::LINKS_DESCRIPTION_OTHER
        };
        rows.push(select_field(
            host,
            OpenSelect::BrowserLinkOpening,
            (BROWSER_LINK_OPENING_KEY, copy::LINKS_EMBEDDED, desc),
            browser_link_opening_label(link_pref),
            open,
            look,
        ));
    }
    let busy_send = super::named_by_key(
        host,
        CommandId::ComposerSubmit,
        (copy::BUSY_SEND_DESCRIPTION, copy::BUSY_SEND_DESCRIPTION_NO_KEY),
    );
    rows.extend([
        select_field(
            host,
            OpenSelect::BusySend,
            (BUSY_SEND_KEY, copy::BUSY_SEND, &busy_send),
            config.busy_send_behavior.label(),
            open,
            look,
        ),
        select_field(
            host,
            OpenSelect::InlineVisuals,
            (INLINE_VISUALS_KEY, copy::INLINE_VISUALS, copy::INLINE_VISUALS_DESCRIPTION),
            inline_visuals_label(config.inline_visuals),
            open,
            look,
        ),
        chat_bubbles_field(host, config, look),
    ]);
    crate::widgets::settings_group("appearance-chat", copy::CHAT, None, rows, look)
}

/// Chat bubbles, an experiment: old links to Experiments scroll here.
fn chat_bubbles_field<H: SettingsHost + 'static>(host: &H, config: &AppearanceConfig, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let on = config.chat_view_style == ChatViewStyle::Cards;
    let mut toggle = controls::switch(
        CHAT_BUBBLES_KEY,
        copy::CHAT_BUBBLES,
        on,
        // `update` does nothing before the saved appearance is loaded.
        move |s: &mut H| {
            update(s, |c| c.chat_view_style = if on { ChatViewStyle::Classic } else { ChatViewStyle::Cards });
        },
        p,
    );
    if host.appearance_config().is_none() {
        toggle = toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let reduced = look.m.reduced;
    let anchor = super::experiments_anchor_key(host).map(|key| {
        el().key(key).size(0.0, 0.0).a11y_hidden().on_mount(move |_: &mut H, tx: &mut Tx| {
            aiden_ui::scroll_into_view::glide_into_view(tx, CHAT_BUBBLES_KEY, reduced);
        })
    });
    let hint = crate::widgets::info_hint(
        host,
        "appearance-chat-bubbles-hint",
        copy::CHAT_BUBBLES,
        copy::CHAT_BUBBLES_HINT,
        look,
    );
    let title = row()
        .items_center()
        .gap(6.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(text(copy::CHAT_BUBBLES).font(t.strong_plain).color(p.text).min_w(0.0))
                .child(badge(copy::EXPERIMENTAL, BadgeColor::Gray, true, p, t)),
        )
        .child(hint);
    crate::widgets::field_titled(
        ("appearance-chat-bubbles-row", &format!("{} {}", copy::CHAT_BUBBLES, copy::EXPERIMENTAL)),
        title,
        Some(copy::CHAT_BUBBLES_DESCRIPTION),
        row().justify_end().child(toggle).children(anchor),
        (FieldLayout::Trailing, false),
        look,
    )
}

pub(super) fn chat_details<H: SettingsHost + 'static>(host: &H, config: &AppearanceConfig, look: &Look) -> El {
    let p = &look.p;
    let tool_activity = shows_tool_activity(host, config);
    let summary = format!(
        "{} · Tool activity {} · Context usage {}",
        config.work_details_collapse_timing.label(),
        if tool_activity { "on" } else { "off" },
        if config.show_composer_context_usage { "shown" } else { "hidden" },
    );
    let rows = vec![
        select_field(
            host,
            OpenSelect::CollapseTiming,
            (COLLAPSE_KEY, copy::COLLAPSE, copy::COLLAPSE_DESCRIPTION),
            config.work_details_collapse_timing.label(),
            host.settings_ui().open_select,
            look,
        ),
        crate::widgets::field(
            "appearance-tool-activity-row",
            copy::TOOL_ACTIVITY,
            Some(copy::TOOL_ACTIVITY_DESCRIPTION),
            controls::switch(
                TOOL_ACTIVITY_KEY,
                copy::TOOL_ACTIVITY,
                tool_activity,
                move |s: &mut H| update(s, |c| c.show_tool_activity = Some(!tool_activity)),
                p,
            ),
            FieldLayout::Trailing,
            look,
        ),
        crate::widgets::field(
            "appearance-context-usage-row",
            copy::CONTEXT_USAGE,
            Some(copy::CONTEXT_USAGE_DESCRIPTION),
            controls::switch(
                CONTEXT_USAGE_KEY,
                copy::CONTEXT_USAGE,
                config.show_composer_context_usage,
                |s: &mut H| update(s, |c| c.show_composer_context_usage = !c.show_composer_context_usage),
                p,
            ),
            FieldLayout::Trailing,
            look,
        ),
    ];
    PageFold::ChatDetails.view(host, &summary, false, rows, look)
}
