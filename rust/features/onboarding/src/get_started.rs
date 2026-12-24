//! Post-onboarding `Get started` strip and `CapabilityStudioDialog`
//! (`renderer/components/onboarding-get-started.tsx`).
//!
//! Shown in empty new chats once onboarding is closed and until dismissed. Uses only existing
//! `aiden-theme` / `aiden-ui` tokens and shared components; no invented colors, spacing, radii,
//! shadows or motion values.

use aiden_core::Platform;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, input};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::components::shell::scroll_area;
use rune::{El, Tx, col, row, text};

use crate::Look;
use crate::gallery::{FeatureGroupId, filter_gallery_features, gallery_view, visible_gallery_features};
use crate::host::OnboardingHost;
use crate::provider::FeatureCapabilities;

/// Lucide `Compass` glyph (`Explore capabilities` button in `#1047` `onboarding-get-started.tsx`).
const COMPASS_ICON: rune::Icon = rune::Icon {
    name: "compass",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m16.24 7.76-1.804 5.411a2 2 0 0 1-1.265 1.265L7.76 16.24l1.804-5.411a2 2 0 0 1 1.265-1.265z"/><circle cx="12" cy="12" r="10"/></g>"#,
};

/// Rune keys for the Get started strip and Capabilities dialog.
pub const GET_STARTED_STRIP_KEY: &str = "onboarding-get-started-strip";
pub const GET_STARTED_OPEN_FOLDER_KEY: &str = "onboarding-get-started-open-folder";
pub const GET_STARTED_TRY_BOT_KEY: &str = "onboarding-get-started-try-bot";
pub const GET_STARTED_EXPLORE_KEY: &str = "onboarding-get-started-explore";
pub const GET_STARTED_DISMISS_KEY: &str = "onboarding-get-started-dismiss";
pub const CAPABILITIES_DIALOG_KEY: &str = "onboarding-capabilities-dialog";
pub const CAPABILITIES_SEARCH_KEY: &str = "onboarding-capabilities-search";
pub const CAPABILITIES_SCROLL_KEY: &str = "onboarding-capabilities-scroll";

/// Key for one category chip in the Capabilities dialog (`all`, `create`, `extend`, `control`).
pub fn category_chip_key(id: &str) -> String {
    format!("onboarding-capabilities-group-{id}")
}

/// Renders `<OnboardingGetStartedStrip />` (`<section data-get-started-strip aria-label="Get started">`).
/// Returns `None` while onboarding is open/loading or after the user dismisses the strip.
pub fn get_started_strip<H: OnboardingHost + 'static>(host: &H, look: &Look) -> Option<El> {
    let ui = host.onboarding_ui();
    if ui.open || !ui.state_ready || ui.get_started_dismissed {
        return None;
    }
    let (p, t) = (&look.p, &look.t);
    let bots_enabled = host.feature_capabilities().is_some_and(|caps| caps.bots);

    let mut actions = row()
        .min_w(0.0)
        .grow(1.0)
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .child(text("Get started").font(t.small_strong).color(p.text2).mr(4.0))
        .child(
            Button::new(GET_STARTED_OPEN_FOLDER_KEY, "Open folder")
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::FOLDER_OPEN)
                .on_press(|s: &mut H, tx: &mut Tx| s.open_folder_from_get_started(tx))
                .build(p, t),
        );

    if bots_enabled {
        actions = actions.child(
            Button::new(GET_STARTED_TRY_BOT_KEY, "Try a Bot")
                .variant(Variant::Muted)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::BOT)
                .on_press(|s: &mut H, tx: &mut Tx| s.open_bot_templates_from_get_started(tx))
                .build(p, t),
        );
    }

    actions = actions.child(
        Button::new(GET_STARTED_EXPLORE_KEY, "Explore capabilities")
            .variant(Variant::Muted)
            .size(Size::Small)
            .icon(&COMPASS_ICON)
            .on_press(|s: &mut H, _tx: &mut Tx| {
                let ui = s.onboarding_ui_mut();
                ui.get_started_capabilities_open = true;
            })
            .build(p, t),
    );

    let dismiss = Button::new(GET_STARTED_DISMISS_KEY, "Dismiss get started")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::X)
        .icon_only()
        .tint(p.text3)
        .on_press(|s: &mut H, _tx: &mut Tx| s.dismiss_get_started())
        .build(p, t);

    Some(
        row()
            .key(GET_STARTED_STRIP_KEY)
            .role("region")
            .label("Get started")
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .radius(RADII.card)
            .fill(p.well)
            .px(14.0)
            .py(10.0)
            .child(actions)
            .child(dismiss),
    )
}

fn search_access<H: OnboardingHost>(host: &mut H) -> &mut rune::TextEdit {
    &mut host.onboarding_ui_mut().get_started_query
}

fn set_search_focus<H: OnboardingHost>(host: &mut H, focused: bool) {
    host.onboarding_ui_mut().get_started_query_focused = focused;
}

fn close_capabilities_dialog<H: OnboardingHost>(host: &mut H, tx: &mut Tx) {
    let ui = host.onboarding_ui_mut();
    ui.get_started_capabilities_open = false;
    ui.get_started_query = rune::TextEdit::new("");
    ui.get_started_query_focused = false;
    ui.get_started_group = None;
    let ring = tx.by_keys();
    tx.focus(GET_STARTED_EXPLORE_KEY, ring);
}

/// Renders `<CapabilityStudioDialog />` (`<Dialog title="Capabilities" size="wide" confirmHidden>`).
pub fn capabilities_dialog<H: OnboardingHost + 'static>(host: &H, look: &Look) -> Option<El> {
    let ui = host.onboarding_ui();
    if !ui.get_started_capabilities_open {
        return None;
    }
    let (p, t) = (&look.p, &look.t);
    let caps = host.feature_capabilities().unwrap_or_else(|| FeatureCapabilities {
        computer_use: host.platform() == Platform::MacOs,
        bots: false,
        bot_computers: false,
        platform: host.platform(),
        design_mode: Some(false),
        design_live: Some(false),
        mcp_server: Some(true),
        child_chats: Some(false),
    });
    let available = visible_gallery_features(&caps);
    let filtered =
        filter_gallery_features(&available, ui.get_started_group, &ui.get_started_query.text, host.platform());

    let search = input(
        CAPABILITIES_SEARCH_KEY,
        "Search capabilities",
        &ui.get_started_query,
        search_access::<H>,
        "Search capabilities…",
        (false, false),
        Focus { focused: ui.get_started_query_focused, set: set_search_focus::<H> },
        p,
        t,
    );

    let mut chips = row().role("group").label("Capability categories").flex_wrap().items_center().gap(6.0);
    let all_active = ui.get_started_group.is_none();
    chips = chips.child(
        Button::new(category_chip_key("all"), "All")
            .size(Size::Small)
            .variant(if all_active { Variant::Filled } else { Variant::Muted })
            .pressed(all_active)
            .on_press(|s: &mut H, _tx: &mut Tx| s.onboarding_ui_mut().get_started_group = None)
            .build(p, t),
    );
    for group in FeatureGroupId::ALL {
        let active = ui.get_started_group == Some(group);
        chips = chips.child(
            Button::new(category_chip_key(group.id()), group.title())
                .size(Size::Small)
                .variant(if active { Variant::Filled } else { Variant::Muted })
                .pressed(active)
                .on_press(move |s: &mut H, _tx: &mut Tx| s.onboarding_ui_mut().get_started_group = Some(group))
                .build(p, t),
        );
    }

    let (vw, vh) = host.viewport();
    // Matches `DialogSize::Wide` (`(vw * 0.92).min(860.0)`) less body padding & scrollbar gutter.
    let dialog_w = (vw * 0.92).min(860.0);
    let gallery_w = (dialog_w - 48.0 - aiden_ui::components::shell::SCROLLBAR_GUTTER - 4.0).max(220.0);
    let max_scroll_h = (vh * 0.52).clamp(220.0, 520.0);

    let gallery_body = if filtered.is_empty() {
        col()
            .w_full()
            .py(24.0)
            .items_center()
            .child(text("No capabilities match your search.").font(t.small).color(p.text3))
    } else {
        gallery_view(&filtered, host.platform(), gallery_w, look)
    };

    let body = col()
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .gap(12.0)
        .child(search)
        .child(chips)
        .child(scroll_area(CAPABILITIES_SCROLL_KEY, gallery_body).w_full().min_w(0.0).max_h(max_scroll_h).pr(4.0));

    let mut state = DialogState::new();
    state.open = true;
    state.opener = Some(GET_STARTED_EXPLORE_KEY.to_owned());

    let footer = dialog_footer(
        DialogActions::<H> {
            key: CAPABILITIES_DIALOG_KEY,
            cancel_label: Some("Close"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(close_capabilities_dialog::<H>),
            on_confirm: Box::new(close_capabilities_dialog::<H>),
        },
        &state,
        p,
        t,
    );

    Some(dialog(
        DialogFrame {
            key: CAPABILITIES_DIALOG_KEY,
            title: "Capabilities",
            description: Some("Explore what Aiden can do across your workspace, models, and automations."),
            size: DialogSize::Wide,
            layer: DialogLayer::default(),
            viewport: host.viewport(),
        },
        &state,
        body,
        Some(footer),
        close_capabilities_dialog::<H>,
        &look.m,
        p,
        t,
    ))
}
