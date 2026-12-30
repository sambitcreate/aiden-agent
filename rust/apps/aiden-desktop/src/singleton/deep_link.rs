//! Desktop `aiden://chat/<id>` deep-link handler, OS scheme registration, and route dispatch.
//!
//! Treats every incoming URL (macOS `App::on_open_url`, cold-start CLI `argv`, warm-launch
//! `ProcessSingleton` `argv`) as untrusted input:
//! - Only packaged builds register `aiden://` by default (`AIDEN_DEV_DEEP_LINK_PROTOCOL=1` opts in
//!   for development/E2E runs).
//! - Parsing enforces the strict allowlist in `aiden_shared::deep_link` via
//!   `aiden_shell_core::app_navigation::DeepLinkCoordinator`.
//! - Every OS URL arrival brings the main window forward (unhiding/opening if closed on macOS),
//!   matching Electron's `showMainWindow()` behavior for both dispatched and rejected links.
//! - Valid chat IDs are verified via [`aiden_chats::ChatStore::is_openable_regular_chat_id`]
//!   (single source of truth for ordinary saved chats in live workspaces) and checked against
//!   navigation blockers (running Git, unsaved open file edits, pending saves) before navigating.

use aiden_chats::store::ChatStoreError;
use aiden_core::{EnvSnapshot, Platform};
use aiden_shared::deep_link::{AIDEN_PROTOCOL_SCHEME, extract_deep_link_candidate_from_argv};
use aiden_shell_core::app_navigation::{DeepLinkIntake, should_register_deep_link_protocol};
use aiden_shell_core::route::Route;
use aiden_ui::toast::ToastKind;
use rune::{AppHandle, Tx};

use crate::app::App;

/// Error toast when a valid `aiden://chat/<id>` link does not resolve to an openable main-window chat.
pub const CHAT_NOT_FOUND_TOAST: &str =
    "Chat not found. It may have been deleted or isn't available in the main window.";

/// Error toast when an open ordinary chat belongs to a workspace that is no longer present.
pub const MISSING_WORKSPACE_TOAST: &str = "This chat's workspace is no longer available.";

/// Info toast when a running Git operation blocks deep-link navigation.
pub const DEEP_LINK_BLOCKED_GIT_BUSY: &str = "Wait for the current Git operation to finish before navigating.";

/// Info toast when unsaved edits in the Environment file editor block deep-link navigation.
pub const DEEP_LINK_BLOCKED_UNSAVED_FILE: &str = "Save or discard your file edits before navigating.";

/// Info toast when pending saves block deep-link navigation.
pub const DEEP_LINK_BLOCKED_SAVING: &str = "Wait for pending saves to finish before navigating.";

/// Registers `aiden://` as the OS URL scheme handler when running a packaged build or when
/// `AIDEN_DEV_DEEP_LINK_PROTOCOL=1` is explicitly set.
pub fn register_protocol_if_enabled(handle: &AppHandle<App>, env: &EnvSnapshot, platform: Platform) -> bool {
    let takes = takes_over_links(env, platform, std::env::current_exe().ok().as_deref(), cfg!(debug_assertions));
    if takes {
        drop(handle.register_url_scheme(AIDEN_PROTOCOL_SCHEME));
    }
    takes
}

/// Whether this launch becomes the computer's app for `aiden://` links. An installed app on a
/// scratch profile (`--profile-dir`) and a trial copy leave them to the Aiden the person uses.
pub(crate) fn takes_over_links(
    env: &EnvSnapshot,
    platform: Platform,
    executable: Option<&std::path::Path>,
    debug_assertions: bool,
) -> bool {
    let installed = aiden_profile::is_packaged_build_for(platform, executable, debug_assertions)
        && env.get(crate::launch::HEADLESS_ENV).is_none()
        && !crate::launch::trial::is_trial_copy(executable);
    should_register_deep_link_protocol(installed, env)
}

/// Brings the main window forward (unhiding the app and reopening/raising the window if closed).
pub fn bring_window_forward(app: &mut App, tx: Option<&mut Tx>) {
    if let Some(tx) = tx {
        tx.unhide_app();
    }
    app.show_main_window();
}

/// Number of times an OS deep link asked the main window to open/raise (observability for tests).
#[must_use]
pub fn window_open_requests(app: &App) -> usize {
    app.navigation.main_window.open_requests()
}

/// Reason why a deep link must not switch away from the current view right now
/// (`navigationBlockedReason`: running Git operation, unsaved file edits, or pending saves).
#[must_use]
pub fn deep_link_navigation_blocked_reason(app: &App) -> Option<&'static str> {
    if app.environment_ui.git_busy {
        return Some(DEEP_LINK_BLOCKED_GIT_BUSY);
    }
    if app.file_holds() {
        return Some(DEEP_LINK_BLOCKED_UNSAVED_FILE);
    }
    if app.create_images.ui.saving() || app.design_pane.shell.sync.design_saving() {
        return Some(DEEP_LINK_BLOCKED_SAVING);
    }
    None
}

/// Rune `App::on_open_url` hook: always raises/opens the main window and deduplicates a cold-start
/// CLI `argv` link already queued by [`handle_cold_start_argv`].
pub fn on_open_url(app: &mut App, raw_url: &str, tx: &mut Tx) {
    if app.navigation.cold_start_link_dedup.as_deref() == Some(raw_url) {
        app.navigation.cold_start_link_dedup = None;
        bring_window_forward(app, Some(tx));
        return;
    }
    app.navigation.cold_start_link_dedup = None;
    let _ = handle_incoming_url(app, raw_url, Some(tx));
}

/// Handles a single incoming OS URL, raising the main window for both dispatched and rejected links.
pub fn handle_incoming_url(app: &mut App, raw_url: &str, mut tx: Option<&mut Tx>) -> DeepLinkIntake {
    bring_window_forward(app, tx.as_deref_mut());
    let intake = app.navigation.deep_link.handle_incoming_url(raw_url);
    apply_intake(app, &intake, tx);
    intake
}

/// Queues a cold-start `aiden://` argument from process `argv` and remembers it so a duplicate
/// delivery through Rune's launch-time `on_open_url` (Linux / unbundled runs) is ignored once.
pub fn handle_cold_start_argv(app: &mut App, argv: &[String]) -> Option<DeepLinkIntake> {
    if let Some(candidate) = extract_deep_link_candidate_from_argv(argv) {
        app.navigation.cold_start_link_dedup = Some(candidate.to_owned());
    }
    handle_argv(app, argv, None)
}

/// Handles command-line arguments from cold start or a warm `ProcessSingleton` second-instance handoff.
pub fn handle_argv(app: &mut App, argv: &[String], tx: Option<&mut Tx>) -> Option<DeepLinkIntake> {
    let intake = app.navigation.deep_link.handle_argv(argv)?;
    apply_intake(app, &intake, tx);
    Some(intake)
}

/// Marks the desktop shell ready for deep-link navigation and drains any queued launch-time links.
pub fn mark_ready_and_flush(app: &mut App) {
    let pending = app.navigation.deep_link.mark_ready_and_drain();
    for chat_id in pending {
        dispatch_chat_id(app, &chat_id, None);
    }
}

fn apply_intake(app: &mut App, intake: &DeepLinkIntake, tx: Option<&mut Tx>) {
    match intake {
        DeepLinkIntake::Queued { .. } => {}
        DeepLinkIntake::Rejected { summary } => {
            eprintln!("aiden: rejected deep link ({summary})");
        }
        DeepLinkIntake::Dispatch { chat_id } => dispatch_chat_id(app, chat_id, tx),
    }
}

fn dispatch_chat_id(app: &mut App, chat_id: &str, tx: Option<&mut Tx>) {
    app.reload_workspaces();
    let live_workspace_ids: Vec<String> = app.workspaces.iter().map(|w| w.id.clone()).collect();
    let live_refs: Vec<&str> = live_workspace_ids.iter().map(String::as_str).collect();
    let openable = match app.services.chats.is_openable_regular_chat_id(chat_id, &live_refs) {
        Ok(exists) => exists,
        Err(ChatStoreError::Io(err))
            if err.kind() == std::io::ErrorKind::NotFound && !app.paths.user_data.join("chats").exists() =>
        {
            false
        }
        Err(err) => {
            eprintln!("aiden: deep link lookup failed: {err}");
            app.toast_error_now(CHAT_NOT_FOUND_TOAST, None);
            app.sync();
            return;
        }
    };

    if !openable {
        app.toast_error_now(CHAT_NOT_FOUND_TOAST, None);
        app.sync();
        return;
    }

    if app.open_chat_id() != Some(chat_id)
        && let Some(reason) = deep_link_navigation_blocked_reason(app)
    {
        app.toast_now(ToastKind::Info, reason, None);
        app.sync();
        return;
    }

    if let Some(tx) = tx {
        crate::command_palette::close(app, tx);
    } else if let Some(palette) = app.command_palette.take() {
        let mut dialog_state = palette.dialog_state;
        dialog_state.close(&mut app.shell.layers);
    }
    app.reload_chats();
    app.navigate(Route::Chat { chat_id: chat_id.to_owned() });
    app.sync();
}
