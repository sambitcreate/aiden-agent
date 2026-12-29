//! Commands that move the person: to a page, to an area of the window, to the message box.

use aiden_feature_bot_bubbles::shared::{BotBubbleHost, is_bot_bubbled};
use aiden_kernel::{AppFeedback as _, CommandHandler};
use aiden_keymap::CommandId;
use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_shell_core::focus::FocusRegion;
use aiden_shell_core::route::Route;
use rune::Tx;

use super::on_chat_page;
use crate::app::App;
use crate::bots::ui::{DesktopBotsRoute, parse_bots_route};
use crate::command_palette::{self, PaletteMode};

pub(super) fn handlers() -> Vec<CommandHandler<App>> {
    vec![
        // The Bot list, whichever list the sidebar shows (`navigateToBotList`).
        CommandHandler::new(CommandId::BotsOpen, |s: &mut App, _| {
            if !s.held_by_open_work() {
                s.navigate_to_bot_list();
            }
        })
        .enabled_when(has_bots),
        CommandHandler::new(CommandId::BotsSearch, |s: &mut App, tx| {
            command_palette::open(s, PaletteMode::Bots, tx);
        })
        .enabled_when(has_bots),
        CommandHandler::new(CommandId::BotsBubble, |s: &mut App, _| {
            if let Some(bot_id) = open_bot_to_bubble(s) {
                crate::bots::bubbles::bubble_bot_with_shrink(s, &bot_id, None);
            }
        })
        .enabled_when(|s| open_bot_to_bubble(s).is_some()),
        CommandHandler::new(CommandId::ProfileOpen, |s: &mut App, _| {
            s.go_to(Route::parse(crate::profile_page::PROFILE_PATH));
        }),
        CommandHandler::new(CommandId::FocusSidebar, |s: &mut App, tx| {
            if !focus_area(s, FocusRegion::Sidebar, tx) {
                let platform = KeyboardPlatform::from_host(s.env.platform);
                let words = s.bindings().get(CommandId::SidebarToggle).filter(|key| !key.is_empty()).map_or_else(
                    || "Show the sidebar first.".to_owned(),
                    |key| format!("Show the sidebar first ({}).", pretty_accelerator_for_platform(Some(key), platform)),
                );
                s.toast(&words, None);
            }
        }),
        CommandHandler::new(CommandId::FocusChat, |s: &mut App, tx| {
            if !focus_area(s, FocusRegion::Chat, tx) {
                s.toast("There’s no conversation on this page.", None);
            }
        }),
        CommandHandler::new(CommandId::FocusPanel, |s: &mut App, tx| {
            if !focus_area(s, FocusRegion::Panel, tx) {
                s.toast("No side panel is open.", None);
            }
        }),
        CommandHandler::new(CommandId::ComposerFocus, |_s: &mut App, tx| {
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, true);
        })
        .enabled_when(on_chat_page),
        // `toggleQuickChat` from the palette, as from its system-wide key.
        CommandHandler::new(CommandId::QuickChatToggle, |s: &mut App, _| {
            crate::quick_chat::toggle(s, aiden_shell_core::quick_chat::QuickChatOpenSource::Hotkey);
        }),
    ]
}

fn has_bots(s: &App) -> bool {
    s.services.bots.capabilities.bots
}

/// The Bot whose chat is open, while it can shrink into a bubble.
fn open_bot_to_bubble(s: &App) -> Option<String> {
    let Some(DesktopBotsRoute::Bot { bot_id }) = parse_bots_route(&s.route().path()) else { return None };
    let bubbles = s.services.bots.bubbles.current_state();
    let free = bubbles.host != BotBubbleHost::Off && !is_bot_bubbled(&bubbles, &bot_id);
    free.then_some(bot_id)
}

/// The system-wide key for the message box: the main window comes to the front, and the box of the
/// chat it shows takes the keyboard.
pub(crate) fn focus_composer_from_anywhere(s: &mut App, tx: &mut Tx) {
    crate::dock_badge::open_main_window();
    crate::menu::deliver(s, CommandId::ComposerFocus, tx);
}

/// `focusRegion`: false when the page has no such area.
fn focus_area(s: &App, area: FocusRegion, tx: &mut Tx) -> bool {
    aiden_shell::focus_regions::focus_region(&aiden_shell::split::regions(s), area, tx)
}
