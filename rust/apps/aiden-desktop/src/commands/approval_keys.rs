//! ⌘↩ and ⌘⌫ for the approval a chat waits for, wherever the keyboard is in the window
//! (`useApprovalShortcuts`, `renderer/lib/approval-shortcuts.ts`): for a chat here and for a paired
//! computer's. A Bot's card has its own ([`crate::bots::approval_keys`]).

use aiden_feature_approvals::ApprovalsHost;
use aiden_shell_core::route::Route;
use rune::{El, Key, KeyEvent, Tx};

use crate::app::App;

/// A dialog, a menu or a link's question of the transcript is open.
pub(crate) fn transcript_layer_open(app: &App) -> bool {
    let transcript = &app.transcript_ui;
    transcript.link_opener.pending.is_some()
        || transcript.link_prompt.is_some()
        || transcript.link_opener.menu.is_some()
        || transcript.mcp_apps.expanded.is_some()
}

/// A terminal or a device takes every key (`isReservedTypingSurface`,
/// `renderer/lib/composer-type-focus.ts:117`), and so does the page in the browser: main's window
/// never hears what is pressed in it.
pub(crate) fn types_elsewhere(tx: &Tx) -> bool {
    tx.focus_within(crate::terminal::TERMINAL_DRAWER_KEY)
        || tx.focus_within(aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY)
        || tx.focus_within(aiden_feature_devices::DEVICE_MINI_PLAYER_KEY)
}

/// The surfaces beside the chat that take every key: a device's screen, the design canvas and the
/// file editor.
fn types_beside_the_chat(tx: &Tx) -> bool {
    tx.focus_within(aiden_feature_devices::panel::DEVICES_SCREEN_KEY)
        || tx.focus_within(aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY)
        || tx.focus_within(crate::environment_ui::files::FILE_SCROLL_KEY)
}

/// The card is drawn: in the open chat, in the expanded helper's chat when the helper asks, or in a
/// chat of a paired computer.
fn on_show(app: &App) -> bool {
    if crate::peers::active_peer_route(app).is_some() {
        return app.remote_approvals().is_some();
    }
    matches!(app.route(), Route::Home | Route::Chat { .. }) && !crate::subagents_ui::expanded_helper_hides_the_card(app)
}

/// A dialog, a menu or a list is open over the chat (`typingRedirectBlockedByOverlay`,
/// `renderer/lib/composer-type-focus.ts:130`). A new layer that can open while a chat is on screen is
/// added here, or to the part of the window that draws it.
fn covered(app: &App) -> bool {
    let environment = &app.environment_ui;
    let artifacts = &app.artifacts_ui;
    crate::type_to_compose::overlay_or_drawer_open(app)
        || transcript_layer_open(app)
        || app.design_pane.shell.presentation.is_some()
        || app.models_ui.popover.open
        || app.models_ui.picker.open
        || app.workspace_folder.continue_menu.is_some()
        || app.peers.remote_ui.menu.is_some()
        || app.peers.remote_ui.dialog.is_some()
        || app.terminal.context_menu.is_some()
        || app.terminal.pending_close.is_some()
        || app.devices.tab_menu.is_some()
        || app.browser.ui.layer_open()
        || environment.workbench.menu_open
        || environment.branch_picker_open
        || environment.create_branch_open
        || environment.create_worktree_open
        || environment.workspace_settings_open
        || app.github_pr.popover_open
        || artifacts.menu_open
        || artifacts.select_open
        || artifacts.new_page.is_some()
        || artifacts.approve.is_some()
        || artifacts.confirm_action.is_some()
        || artifacts.delete.is_some()
        || artifacts.rename.is_some()
        || artifacts.history.is_some()
        || artifacts.import_preview.is_some()
        || !crate::app_controls::app_controls_overlays(app).is_empty()
        || !crate::git_review_ui::dialogs(app).is_empty()
        || !crate::github_pr::dialogs(app).is_empty()
        || crate::dictation::recorded_retry_dialog(app).is_some()
}

/// Answers the chat's approval when the key is one of its two and nothing else wants it: no field but
/// an empty message box, no menu and no dialog (`approvalShortcutTargetIsFree`).
pub(crate) fn handle_key(app: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !matches!(ev.key, Key::Enter | Key::Backspace) || app.approvals().pending.is_none() || !on_show(app) {
        return false;
    }
    let mut target = app.shortcut_target(tx.focused());
    target.editable |= tx.text_focused() || crate::commands::is_typing(app, tx);
    target.reserved_surface |= types_elsewhere(tx) || types_beside_the_chat(tx);
    target.overlay_open |= covered(app);
    aiden_feature_approvals::answer_with_key(app, ev, target, tx)
}

/// The page hears the two keys before a focused control in it does.
pub(crate) fn heard_first(page: El) -> El {
    page.on_key_preview(|app: &mut App, ev: &KeyEvent, tx: &mut Tx| handle_key(app, ev, tx))
}
