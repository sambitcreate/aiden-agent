//! The areas of the page that is open (`data-focus-region` in main): the sidebar, the conversation,
//! the message box and the side panel. F6 visits them, and Focus Sidebar, Focus Conversation and
//! Focus Side Panel go to one.

use aiden_feature_settings::host::SettingsHost as _;
use aiden_feature_settings::shell as settings;
use aiden_shell::focus_regions::RegionSpec;
use aiden_shell_core::focus::FocusRegion;
use aiden_shell_core::route::Route;

use crate::app::App;
use crate::bots::ui::{DesktopBotsRoute, parse_bots_route};
use crate::peers::PeerRoute;

/// The areas of this page. The chat list's sidebar is added by the split view, unless this page
/// names its own.
pub(crate) fn regions(s: &App) -> Vec<RegionSpec> {
    let path = s.route().path();
    if matches!(s.route(), Route::Settings { .. }) {
        return vec![settings_sidebar(s)];
    }
    if let Some(route) = parse_bots_route(&path) {
        let mut regions = Vec::new();
        if crate::bots::sidebar::shows_bot_sidebar(s, &path) {
            regions.push(bots_sidebar(s));
        }
        regions.extend(bot_chat(s, &route));
        return regions;
    }
    let remote = crate::peers::active_peer_route(s);
    if remote.is_none() && !matches!(s.route(), Route::Home | Route::Chat { .. }) {
        return Vec::new();
    }
    // A paired computer's page has its own composer slot, and a new chat there no conversation.
    let composer = if remote.is_some() { crate::peers::REMOTE_COMPOSER_KEY } else { "chat-footer" };
    // Composer comes first so `current_region` picks it over `conversation` when the composer dock
    // overlays the scrollport inside `"conversation"`.
    let mut regions =
        vec![RegionSpec::new(FocusRegion::Composer, composer, aiden_feature_composer::COMPOSER_INPUT_KEY)];
    if !matches!(remote, Some(PeerRoute::NewChat { .. })) {
        regions.push(RegionSpec::new(FocusRegion::Chat, "conversation", "conversation"));
    }
    if s.terminal.is_open() {
        regions.push(RegionSpec::new(
            FocusRegion::Panel,
            crate::terminal::TERMINAL_DRAWER_KEY,
            crate::terminal::TERMINAL_INPUT_KEY,
        ));
    }
    // The work surface beside the chat is the same area (`workbench-panel.tsx`); F6 lands on its
    // selected tab.
    if s.environment_ui.tools_presented(s.environment_container_width()) {
        regions.push(RegionSpec::new(
            FocusRegion::Panel,
            crate::environment_ui::TOOLS_SURFACE_KEY,
            crate::environment_ui::selected_strip_key(s),
        ));
    }
    regions
}

/// Settings: the page that is open, or the search while it has words.
fn settings_sidebar(s: &App) -> RegionSpec {
    let ui = s.settings_ui();
    let pages = aiden_settings_core::section::available_settings_pages(&s.settings_capabilities());
    let page = settings::active_page(&pages, ui.section).filter(|_| ui.search.text.trim().is_empty());
    let entry = page.map_or_else(|| settings::SEARCH_KEY.to_owned(), |page| settings::nav_key(page.id));
    RegionSpec {
        region: FocusRegion::Sidebar,
        container: settings::SIDEBAR_SCROLL_KEY.to_owned(),
        entry: (!ui.split.state().collapsed).then_some(entry),
    }
}

/// The Bot list: its current row, or its first button while it has none.
fn bots_sidebar(s: &App) -> RegionSpec {
    use aiden_feature_bots::bot_sidebar::{BACK_KEY, row_key};
    let entry = s.bots_ui.sidebar.row_tab_stop().map_or_else(|| BACK_KEY.to_owned(), |id| row_key(&id));
    RegionSpec {
        region: FocusRegion::Sidebar,
        container: aiden_shell::sidebar::SIDEBAR_KEY.to_owned(),
        entry: (!s.shell.split.state().collapsed).then_some(entry),
    }
}

/// A Bot's chat, here or on a paired computer: its message box, its conversation and its panel.
fn bot_chat(s: &App, route: &DesktopBotsRoute) -> Vec<RegionSpec> {
    match route {
        DesktopBotsRoute::Bot { .. } if s.bots_ui.chat_pane.shows_conversation() => {
            let mut regions = vec![
                RegionSpec::new(FocusRegion::Composer, "bcp-composer-card", "bcp-composer"),
                RegionSpec::new(FocusRegion::Chat, "bcp-transcript", "bcp-transcript"),
            ];
            if s.bots_ui.panel_open {
                regions.push(RegionSpec::new(
                    FocusRegion::Panel,
                    "bot-side-panel",
                    format!("bot-panel-tab-{}", s.bots_ui.panel_tab),
                ));
            }
            regions
        }
        DesktopBotsRoute::RemoteBot { .. }
            if s.bots_ui.remote_bot.as_ref().is_some_and(|active| active.state.shows_conversation()) =>
        {
            vec![
                RegionSpec::new(FocusRegion::Composer, "rb-composer-card", "rb-composer"),
                RegionSpec::new(FocusRegion::Chat, "remote-bot-transcript", "remote-bot-transcript"),
            ]
        }
        _ => Vec::new(),
    }
}
