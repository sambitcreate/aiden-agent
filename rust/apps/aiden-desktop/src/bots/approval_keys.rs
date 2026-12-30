//! ⌘↩ and ⌘⌫ for the approval a Bot waits for, wherever the keyboard is in the window
//! (`useApprovalShortcuts`, `renderer/lib/approval-shortcuts.ts`): for a Bot here and for a paired
//! computer's.

use aiden_composer_core::keys::{
    ApprovalShortcut, ShortcutTarget, approval_shortcut_for_key, approval_shortcut_target_is_free,
};
use aiden_feature_bots_pages::chat_pane::BotChatPaneAction;
use aiden_feature_bots_pages::remote_bot_chat_view::RemoteBotChatAction;
use rune::{El, Key, KeyEvent, Tx};

use super::composer_sync::{LOCAL_BOX, REMOTE_BOX};
use super::ui::{DesktopBotsRoute, handle_bot_pane_action, handle_remote_bot_action, parse_bots_route};
use crate::app::App;

/// The approval on show in the open Bot chat.
struct Card {
    /// The paired computer the Bot is on.
    host_id: Option<String>,
    bot_id: String,
    wait_id: String,
    can_allow: bool,
}

/// The card the keys answer now. A message box that holds something keeps the keys.
fn card(app: &App) -> Option<Card> {
    match parse_bots_route(&app.route().path())? {
        DesktopBotsRoute::Bot { bot_id } if app.bots_ui.chat_pane.bot_id == bot_id => {
            let wait_id = app.bots_ui.chat_pane.approval_on_keys()?;
            Some(Card { host_id: None, bot_id, wait_id, can_allow: true })
        }
        DesktopBotsRoute::RemoteBot { host_id, bot_id } => {
            let state = &app.bots_ui.remote_bot.as_ref()?.state;
            if state.host_id != host_id || state.bot_id != bot_id || !state.approval_shortcut_offered(false) {
                return None;
            }
            let wait_id = state.approval()?.wait_id.clone();
            Some(Card { host_id: Some(host_id), bot_id, wait_id, can_allow: state.approval_shortcut_offered(true) })
        }
        _ => None,
    }
}

/// A dialog, a menu or a drawer is open on a Bots page: the chat's, the side panel's, the sidebar's or
/// a bubble head's (`typingRedirectBlockedByOverlay`, `renderer/lib/composer-type-focus.ts:130`). A new
/// layer that a Bots page draws is added here, or to the part of the page that draws it.
fn covered(app: &App) -> bool {
    let bots = &app.bots_ui;
    let pane = &bots.chat_pane;
    crate::type_to_compose::overlay_or_drawer_open(app)
        || app.transcript_ui.link_opener.pending.is_some()
        || app.transcript_ui.link_prompt.is_some()
        || app.transcript_ui.link_opener.menu.is_some()
        || app.transcript_ui.mcp_apps.expanded.is_some()
        || bots.create_menu_open
        || bots.create_dialog_open
        || bots.create.templates_open
        || bots.delete_confirm.is_some()
        || bots.peer_exchange.is_some()
        || bots.chat_places.is_some()
        || bots.image_preview.is_some()
        || super::instructions::view(app).is_some()
        || super::side_panel::layer_open(app)
        || bots.sidebar.layer_open()
        || bots.bubble_heads.menu_open
        || bots.chat_header.menu_open
        || pane.cost_consent.is_some()
        || pane.access_menu_open
        || pane.approval_menu_open.is_some()
        || pane.message_menu.is_some()
        || bots.remote_bot.as_ref().is_some_and(|active| {
            let state = &active.state;
            state.access_menu_open || state.more_menu_open || state.message_menu.is_some()
        })
}

/// A terminal, a device or the screen of a Bot's computer takes every key (`isReservedTypingSurface`,
/// `bot-computer-tab.tsx:266`), and so does the page in the Bot's browser: main's window never hears
/// what is pressed in it.
fn types_elsewhere(tx: &Tx) -> bool {
    tx.focus_within(crate::terminal::TERMINAL_DRAWER_KEY)
        || tx.focus_within(aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY)
        || tx.focus_within(aiden_feature_devices::DEVICE_MINI_PLAYER_KEY)
        || tx.focused().is_some_and(|key| key.contains(aiden_feature_bots_pages::computer_tab::SCREEN_KEY_PREFIX))
}

/// Answers the Bot's approval when the key is one of its two and nothing else wants it: no field but
/// an empty message box, no menu and no dialog (`approvalShortcutTargetIsFree`).
pub(crate) fn handle_key(app: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !matches!(ev.key, Key::Enter | Key::Backspace) {
        return false;
    }
    let platform = app.env.platform;
    let dom = aiden_kernel::rune_input::from_tx(ev, tx, platform);
    let Some(shortcut) = approval_shortcut_for_key(&dom.shortcut(), platform) else { return false };
    let Some(card) = card(app) else { return false };
    let message_box = [LOCAL_BOX, REMOTE_BOX].into_iter().any(|key| tx.focus_within(key));
    let target = ShortcutTarget {
        reserved_surface: types_elsewhere(tx),
        editable: tx.text_focused() || crate::commands::is_typing(app, tx),
        message_box,
        overlay_open: covered(app),
    };
    // `card` answers only for an empty message box.
    if !approval_shortcut_target_is_free(target, []) {
        return false;
    }
    let allow = shortcut == ApprovalShortcut::Allow;
    if allow && !card.can_allow {
        return false;
    }
    let Card { host_id, bot_id, wait_id, .. } = card;
    match host_id {
        Some(host) => {
            handle_remote_bot_action(app, &host, &bot_id, RemoteBotChatAction::ApprovalShortcut { wait_id, allow });
        }
        None => handle_bot_pane_action(app, BotChatPaneAction::ApprovalShortcut { wait_id, allow }),
    }
    true
}

/// The page hears the two keys before a focused control in it does.
pub(super) fn heard_first(page: El) -> El {
    page.on_key_preview(|app: &mut App, ev: &KeyEvent, tx: &mut Tx| handle_key(app, ev, tx))
}
