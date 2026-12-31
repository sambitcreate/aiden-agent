//! The Chat group and the Chat details card under it (`appearance-settings.tsx:657-751`).

use aiden_keymap::CommandId;
use aiden_theme::AppearanceConfig;
use aiden_ui::components::controls;
use aiden_ui::components::settings::FieldLayout;
use rune::El;

use super::{
    BROWSER_LINK_OPENING_KEY, BUSY_SEND_KEY, COLLAPSE_KEY, CONTEXT_USAGE_KEY, INLINE_VISUALS_KEY, TOOL_ACTIVITY_KEY,
    WORK_DETAILS_KEY, browser_link_opening_label, copy, inline_visuals_label, select_field, update,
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
    ]);
    crate::widgets::settings_group("appearance-chat", copy::CHAT, None, rows, look)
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
