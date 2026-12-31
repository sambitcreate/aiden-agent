//! Desktop Inbox triage store wiring, Undo toast, snooze-wake on approval, and Dock badge driver.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use aiden_chats::triage::{ChatTriageStore, TriageEntry, TriagePatch, TriageResult};
use aiden_core::Clock;
use aiden_peer::hosts::host_chat_adapter::{HostChatAdapter as _, HostChatControlError};
use aiden_peer::hosts::remote_host_adapter::{self, RemoteHostAdapter};
use aiden_peer::hosts::sidebar_remote_groups::RemoteSidebarChat;
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell_core::dock_badge::{
    InboxBadgeActivity, InboxBadgeDriver, InboxBadgeInput, InboxBadgeLocal, InboxBadgeLocalChat, inbox_badge_count,
};
use aiden_shell_core::dock_icon::{DockIconSurface, apply_dock_icon};
use aiden_shell_core::inbox::{
    ChatTriageEntry, ChatTriagePatch, ChatTriageResult, ClockFormat, InboxReadBoundary, InboxTriageController,
    InboxTriageKind, InboxTriageRow, InboxTriageTarget, PendingTriageWrite, TriageWriteOutcome, inbox_shortcut_targets,
};
use aiden_shell_core::route::Route;
use aiden_shell_core::sidebar::organize::{LOCAL_SIDEBAR_HOST_ID, SidebarView, project_order_key};
use aiden_ui::toast::{ToastAction, ToastKind, ToastSpec};

use crate::app::App;

/// Action id for the Inbox triage Undo toast button.
pub const INBOX_UNDO_TOAST_ACTION: &str = "inbox-triage-undo";

fn to_shell_entry(e: &TriageEntry) -> ChatTriageEntry {
    ChatTriageEntry {
        revision: e.revision,
        updated_at: e.updated_at,
        pinned_at: e.pinned_at,
        done_at: e.done_at,
        snoozed_until: e.snoozed_until,
    }
}

fn to_store_patch(p: &ChatTriagePatch) -> TriagePatch {
    TriagePatch { pinned: p.pinned, done: p.done, snooze_until: p.snooze_until, restore_done_at: p.restore_done_at }
}

fn to_shell_result(r: TriageResult) -> ChatTriageResult {
    match r {
        TriageResult::Ok(entry) => ChatTriageResult::Ok(to_shell_entry(&entry)),
        TriageResult::RevisionConflict { entry, current_revision } => ChatTriageResult::RevisionConflict {
            entry: entry.as_ref().map(to_shell_entry),
            current_revision: Some(current_revision),
        },
        TriageResult::Invalid => ChatTriageResult::Invalid,
    }
}

/// Recorded Dock icon state (used on macOS and in headless tests without stealing focus).
#[derive(Debug, Default)]
pub struct DesktopDockIcon {
    pub current: String,
    pub visible: bool,
    /// The icon last handed to AppKit; `None` until the main window is bound. Startup restores
    /// the saved icon before Rune opens the window, so it is pushed again once the window exists.
    pub native: Option<String>,
}

impl DesktopDockIcon {
    /// Hand `current` to AppKit when the window is bound and it has not been applied yet.
    fn push_native(&mut self) {
        // Only touch AppKit in a real windowed macOS app, never in headless tests.
        #[cfg(target_os = "macos")]
        if MAIN_WINDOW.get().is_some() && self.native.as_deref() != Some(self.current.as_str()) {
            const AIDEN_ICON: &[u8] = include_bytes!("../../../../resources/app-icon.png");
            const MONOCHROME_ICON: &[u8] = include_bytes!("../../../../resources/app-icon-monochrome.png");
            let bytes = if self.current == "monochrome" { MONOCHROME_ICON } else { AIDEN_ICON };
            if rune::set_app_icon_choice(rune::AppIcon::Image(bytes.to_vec())).is_ok() {
                self.native = Some(self.current.clone());
            }
        }
    }
}

impl DockIconSurface for DesktopDockIcon {
    fn set_icon(&mut self, icon: &str) {
        self.current = icon.to_owned();
        self.push_native();
    }
    fn is_visible(&self) -> bool {
        self.visible
    }
    fn show(&mut self) {
        self.visible = true;
    }
}

/// Apply the saved `appearance.dock_icon` preference (`main/index.ts` `restoreDockIconPreference`).
pub fn sync_dock_icon(app: &mut App) {
    let want = app.appearance.dock_icon.as_str();
    if app.inbox.dock_icon.current != want {
        apply_dock_icon(&mut app.inbox.dock_icon, want);
    } else {
        // The window may have been bound after startup restored the saved icon.
        app.inbox.dock_icon.push_native();
    }
}

/// Detect the OS 12/24-hour clock format (TS `Intl.DateTimeFormat().resolvedOptions().hour12`).
/// The environment comes from the launch's one [`aiden_core::EnvSnapshot`].
pub fn detect_system_clock_format(env: &aiden_core::EnvSnapshot) -> ClockFormat {
    if let Some(lc_time) = env.non_empty("LC_TIME") {
        return ClockFormat::from_locale(lc_time);
    }
    let locale_env = ["LC_ALL", "LANG"].iter().find_map(|key| env.non_empty(key)).map(str::to_owned);
    static OS_CLOCK: std::sync::OnceLock<ClockFormat> = std::sync::OnceLock::new();
    *OS_CLOCK.get_or_init(|| {
        #[cfg(target_os = "macos")]
        {
            let read = |key: &str| {
                let mut defaults = std::process::Command::new("defaults");
                let limit = std::time::Duration::from_secs(2);
                aiden_core::run_bounded_command(defaults.args(["read", "-g", key]), limit, 64 * 1024).ok()
            };
            if read("AppleICUForce24HourTime").is_some_and(|value| value.trim() == "1") {
                return ClockFormat::Hour24;
            }
            if read("AppleICUForce12HourTime").is_some_and(|value| value.trim() == "1") {
                return ClockFormat::Hour12;
            }
            if let Some(locale) = read("AppleLocale")
                && !locale.trim().is_empty()
            {
                return ClockFormat::from_locale(locale.trim());
            }
        }
        locale_env.as_deref().map_or(ClockFormat::Hour12, ClockFormat::from_locale)
    })
}

/// `formatHistoryTime`: hour and minute of each sent message on this computer's clock, as it writes
/// them.
pub(crate) fn label_history_times(app: &App, entries: &mut [aiden_composer_core::history::HistoryEntry]) {
    let zone = aiden_schedule::system_timezone();
    for entry in entries {
        let at = entry.created_at.filter(|at| at.is_finite() && *at > 0.0);
        let local = at.and_then(|at| aiden_schedule::tz::to_local_datetime(&zone, (at / 1_000.0) as i64));
        entry.time_label = local.map(|local| {
            let (hour, minute) = (local.hour().into(), local.minute().into());
            aiden_shell_core::inbox::format_clock_time(hour, minute, app.inbox.clock_format)
        });
    }
}

/// `navigator.language`: the Mac's language and region, or the shell's locale; `None` when neither
/// says.
pub fn detect_system_locale(env: &aiden_core::EnvSnapshot) -> Option<String> {
    let shell = ["LC_ALL", "LANG"].iter().find_map(|key| env.non_empty(key));
    static OS_LOCALE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let system = OS_LOCALE.get_or_init(|| {
        #[cfg(target_os = "macos")]
        {
            let mut defaults = std::process::Command::new("defaults");
            let limit = std::time::Duration::from_secs(2);
            let read = aiden_core::run_bounded_command(defaults.args(["read", "-g", "AppleLocale"]), limit, 64 * 1024);
            if let Ok(locale) = read {
                return language_tag(&locale);
            }
        }
        None
    });
    system.clone().or_else(|| language_tag(shell?))
}

/// `en_US@calendar=…` and `en_US.UTF-8` as a language tag; the C locale names no language.
fn language_tag(locale: &str) -> Option<String> {
    let name = locale.split(['.', '@']).next()?.trim().replace('_', "-");
    (!name.is_empty() && name != "C" && name != "POSIX").then_some(name)
}

/// A local approval prompt settled when leaving its chat (`DetachedPromptLog` -> Unavailable row).
#[derive(Debug, Clone)]
pub struct DetachedApproval {
    pub summary: String,
    pub since: f64,
}

/// Where the Needs you count goes (`BadgeSurface`): the real app writes the Dock tile through
/// Rune; tests and headless runs, which bind no window, only record [`InboxDesktopState::badge_count`].
pub trait BadgeSurface {
    /// Show `count`, or clear the badge at zero.
    fn show(&mut self, count: usize);
}

/// The main window's handle, bound by [`bind_main_window`] once Rune creates the native window.
/// Headless runs never bind it, so their badge writes reach no OS surface.
static MAIN_WINDOW: std::sync::OnceLock<rune::WindowHandle> = std::sync::OnceLock::new();

/// `App::on_window`: remember the first (main) window for the Dock badge.
pub fn bind_main_window(window: &rune::WindowHandle) {
    // Later windows (Quick Chat) never replace the main one: the Dock badge is the app's.
    MAIN_WINDOW.set(window.clone()).ok();
}

/// Brings the Aiden window to the front, opening it again if it was closed. Without a native
/// window (tests) nothing happens.
pub(crate) fn open_main_window() {
    if let Some(window) = MAIN_WINDOW.get() {
        window.open();
    }
}

/// `main/runtime-mode.ts` `isPackagedRuntime()`: whether this process is a packaged production
/// build that owns the OS Dock / launcher badge. The one definition lives in `aiden-profile`,
/// shared with the launch profile (`is_packaged_build_for`), so a release binary run outside a
/// macOS `.app` is unpackaged for both.
use aiden_profile::is_packaged_runtime;

/// `badgeSurface(process.platform, app)` on Rune: macOS sets the Dock tile's `badgeLabel`
/// (`WindowHandle::set_taskbar`, summed over the app's windows; only the main window reports);
/// Linux's launcher count (Unity `LauncherEntry`) is not built in Rune, so the call does nothing
/// there, as on launchers that are not Unity-style in TS.
pub struct RuneBadgeSurface {
    packaged: bool,
}

impl BadgeSurface for RuneBadgeSurface {
    fn show(&mut self, count: usize) {
        // `startInboxDockBadge({ packaged: isPackagedRuntime() })`: unpackaged and development
        // builds keep their own Dock tile and never overwrite it with the Inbox count.
        if !self.packaged {
            return;
        }
        if let Some(window) = MAIN_WINDOW.get() {
            let count = u32::try_from(count).unwrap_or(u32::MAX);
            let description = if count == 1 { "1 needs you".to_owned() } else { format!("{count} need you") };
            window.set_taskbar(rune::Taskbar::new().badge(count, description));
        }
    }
}

/// Desktop-owned Inbox triage & Dock badge state.
pub struct InboxDesktopState {
    pub triage_store: Arc<ChatTriageStore>,
    pub ctrl: InboxTriageController,
    pub badge_driver: InboxBadgeDriver,
    /// Last badge count published to the platform surface (0 = cleared).
    pub badge_count: usize,
    /// Every count published to the surface, in order (the seam tests read).
    pub badge_writes: Vec<usize>,
    /// The platform surface; `None` where the platform has no badge (`badgeSurface` → null).
    pub badge_surface: Option<Box<dyn BadgeSurface>>,
    /// `dockBadge` (Settings → Appearance → Sidebar): whether the app icon shows the count.
    pub dock_badge: bool,
    pub dock_icon: DesktopDockIcon,
    /// System 12/24-hour clock format for Snooze toasts and row status.
    pub clock_format: ClockFormat,
    /// Local approvals detached when leaving a chat mid-approval (dismissed on return).
    pub detached_approvals: HashMap<String, DetachedApproval>,
    /// Last `(chat_id, approval_id)` that took initial Deny focus on open.
    pub last_focused_approval: Option<(String, String)>,
}

/// Where the `dockBadge` sidebar preference is saved (`aiden-agent.sidebar.v1:*`, D12).
pub const DOCK_BADGE_UI_STATE_KEY: &str = "aiden-agent.sidebar.v1:dockBadge";

impl InboxDesktopState {
    /// Load `chat-triage.json` from `user_data` and initialize the Inbox controller + badge driver.
    pub fn new(
        user_data: PathBuf,
        clock: Arc<dyn Clock>,
        env: &aiden_core::EnvSnapshot,
        changes: &crate::remote_api::inbox_hints::RemoteChanges,
    ) -> Self {
        let saved = crate::ui_state::load_from(&user_data);
        let store = Arc::new(ChatTriageStore::new(user_data, Some(clock), Some(changes.chat_listener())));
        let initial = store
            .snapshot()
            .map(|snap| snap.chats.into_iter().map(|(id, e)| (id, to_shell_entry(&e))).collect())
            .unwrap_or_default();
        let mut dock_icon = DesktopDockIcon { current: String::new(), visible: true, native: None };
        apply_dock_icon(&mut dock_icon, "aiden");
        let dock_badge = saved.get(DOCK_BADGE_UI_STATE_KEY).and_then(aiden_json::Value::as_str) != Some("false");
        // `startInboxDockBadge`: platforms with no badge start nothing (`badgeCount`: macOS, Linux).
        let packaged = is_packaged_runtime(env);
        let badge_surface: Option<Box<dyn BadgeSurface>> =
            matches!(aiden_core::Platform::current(), aiden_core::Platform::MacOs | aiden_core::Platform::Linux)
                .then(|| Box::new(RuneBadgeSurface { packaged }) as Box<dyn BadgeSurface>);
        Self {
            triage_store: store,
            ctrl: InboxTriageController::new(initial),
            badge_driver: InboxBadgeDriver::default(),
            badge_count: 0,
            badge_writes: Vec::new(),
            badge_surface,
            dock_badge,
            dock_icon,
            clock_format: detect_system_clock_format(env),
            detached_approvals: HashMap::new(),
            last_focused_approval: None,
        }
    }

    /// The driver asked to show `count` (it only asks when the count changed).
    fn publish(&mut self, count: usize) {
        self.badge_count = count;
        self.badge_writes.push(count);
        if let Some(surface) = self.badge_surface.as_mut() {
            surface.show(count);
        }
    }

    /// Reload local triage snapshot from disk into the controller.
    pub fn reload_snapshot(&mut self) {
        if let Ok(snap) = self.triage_store.snapshot() {
            let map: HashMap<String, ChatTriageEntry> =
                snap.chats.into_iter().map(|(id, e)| (id, to_shell_entry(&e))).collect();
            self.ctrl.set_local_snapshot(map, None);
        }
    }
}

fn triage_row(chat_id: &str) -> InboxTriageRow {
    InboxTriageRow {
        target: InboxTriageTarget {
            key: project_order_key(LOCAL_SIDEBAR_HOST_ID, chat_id),
            host_id: LOCAL_SIDEBAR_HOST_ID.to_owned(),
            chat_id: chat_id.to_owned(),
        },
        reported: None,
        read_through: None,
    }
}

/// A paired computer's chat for triage, with the entry its summary reports.
pub fn remote_triage_row(chat: &RemoteSidebarChat) -> InboxTriageRow {
    InboxTriageRow {
        target: InboxTriageTarget {
            key: chat.key.clone(),
            host_id: chat.host_id.clone(),
            chat_id: chat.chat_id.clone(),
        },
        reported: chat.triage.as_ref().map(crate::peer_sidebar::shell_triage),
        read_through: Some(InboxReadBoundary {
            last_assistant_at: chat.last_assistant_at.map(|t| t as f64),
            last_assistant_message_id: chat.last_assistant_message_id.clone(),
        }),
    }
}

/// `sendWrites`: this computer's go to `chat-triage.json`, a paired computer's over one connection
/// each. `then` gets the outcomes in the writes' order: at once when all are this computer's,
/// otherwise in a later poll, when the other computers have answered.
fn send_writes(
    app: &mut App,
    writes: Vec<PendingTriageWrite>,
    then: impl FnOnce(&mut App, Vec<TriageWriteOutcome>) + Send + 'static,
) {
    let mut adapters: HashMap<String, Option<Arc<RemoteHostAdapter>>> = HashMap::new();
    let mut remote = Vec::new();
    let mut outcomes = Vec::with_capacity(writes.len());
    for (at, w) in writes.into_iter().enumerate() {
        let target = w.row.target;
        if target.host_id == LOCAL_SIDEBAR_HOST_ID {
            let patch = to_store_patch(&w.patch);
            outcomes.push(match app.inbox.triage_store.set(&target.chat_id, &patch, Some(w.if_revision)) {
                Ok(res) => TriageWriteOutcome::Result(to_shell_result(res)),
                Err(err) => TriageWriteOutcome::Error(err.to_string()),
            });
            continue;
        }
        // Stands for the answer until it arrives.
        outcomes.push(TriageWriteOutcome::Error(crate::peer_sidebar::UNPAIRED.to_owned()));
        let adapter = adapters
            .entry(target.host_id)
            .or_insert_with_key(|host_id| crate::peer_sidebar::open_adapter(app, host_id));
        if let Some(adapter) = adapter {
            let patch = remote_host_adapter::ChatTriagePatch {
                pinned: w.patch.pinned,
                done: w.patch.done,
                restore_done_at: w.patch.restore_done_at.map(|t| t as i64),
                snooze_until: w.patch.snooze_until.map(|until| until.map(|t| t as i64)),
            };
            remote.push((at, Arc::clone(adapter), target.chat_id, patch, w.if_revision as u64));
        }
    }
    if remote.is_empty() {
        return then(app, outcomes);
    }
    let request = async move {
        for (at, adapter, chat_id, patch, revision) in remote {
            adapter.ready().await;
            let sent = adapter.set_triage(&chat_id, patch, Some(revision)).await;
            if let Some(outcome) = outcomes.get_mut(at) {
                *outcome = remote_outcome(sent);
            }
        }
        for adapter in adapters.into_values().flatten() {
            adapter.dispose();
        }
        outcomes
    };
    crate::remote_chat::background::run(app, request, move |app, _tx, outcomes| then(app, outcomes));
}

fn remote_outcome(sent: Result<remote_host_adapter::ChatTriageResult, HostChatControlError>) -> TriageWriteOutcome {
    match sent {
        Ok(remote_host_adapter::ChatTriageResult::Ok(entry)) => {
            TriageWriteOutcome::Result(ChatTriageResult::Ok(crate::peer_sidebar::shell_triage(&entry)))
        }
        Ok(remote_host_adapter::ChatTriageResult::RevisionConflict { current_revision }) => {
            TriageWriteOutcome::Result(ChatTriageResult::RevisionConflict {
                entry: None,
                current_revision: current_revision.map(|r| r as f64),
            })
        }
        Err(err) => TriageWriteOutcome::Error(err.message),
    }
}

/// Apply an Inbox triage action (Pin/Unpin/Done/Undone/Snooze/Unsnooze), write to
/// `chat-triage.json`, and show the Undo toast.
pub fn apply_triage(app: &mut App, chat_id: &str, kind: InboxTriageKind, until: Option<f64>) {
    let mut row = triage_row(chat_id);
    let chat = app.sidebar.chats.iter().find(|c| c.id == chat_id);
    row.read_through =
        chat.map(|c| InboxReadBoundary { last_assistant_at: c.last_assistant_at, last_assistant_message_id: None });
    let unseen_failure = chat.is_some_and(|c| c.failed && c.unread);
    act(app, row, kind, until, unseen_failure);
}

/// [`apply_triage`] on a paired computer's chat.
pub fn apply_remote_triage(app: &mut App, host_id: &str, chat_id: &str, kind: InboxTriageKind, until: Option<f64>) {
    let Some(chat) = crate::peer_sidebar::remote_chat(app, host_id, chat_id) else { return };
    act(app, remote_triage_row(&chat), kind, until, chat.last_run_failed && chat.unread);
}

/// `triage.act`. Done or Snooze on unseen failed output also marks it read once the triage landed,
/// or the row would stay in Needs you; Undo doesn't reverse the read.
fn act(app: &mut App, row: InboxTriageRow, kind: InboxTriageKind, until: Option<f64>, unseen_failure: bool) {
    let now = app.now() as f64;
    let mark_read = unseen_failure && matches!(kind, InboxTriageKind::Done | InboxTriageKind::Snooze);
    let (token, writes) = app.inbox.ctrl.begin_act(kind, vec![row], until, mark_read, now);
    send_writes(app, writes, move |app, outcomes| {
        let now = app.now() as f64;
        let (utc_offset_ms, clock) = (app.sidebar.utc_offset_ms, app.inbox.clock_format);
        let effects = app.inbox.ctrl.finish_act(token, outcomes, now, utc_offset_ms, clock);
        for row in effects.rows_to_mark_read {
            mark_triaged_read(app, row.target);
        }
        app.inbox.reload_snapshot();
        for msg in effects.error_toasts {
            app.toast_error_now(&msg, None);
        }
        if let Some(toast) = app.inbox.ctrl.triage_toast.clone() {
            let spec = ToastSpec {
                kind: if toast.is_error { ToastKind::Error } else { ToastKind::Normal },
                title: toast.title,
                action: toast
                    .has_undo
                    .then(|| ToastAction { label: "Undo".to_owned(), id: INBOX_UNDO_TOAST_ACTION.to_owned() }),
                ..ToastSpec::default()
            };
            app.toasts.push(spec, crate::app::toast_height(false), now);
        }
        crate::peer_sidebar::refresh_rows(app);
        app.sync();
    });
    // The row moves at once; another computer's answer settles it.
    crate::peer_sidebar::refresh_rows(app);
}

/// `markRead(row)` once its triage landed.
fn mark_triaged_read(app: &mut App, target: InboxTriageTarget) {
    if target.host_id == LOCAL_SIDEBAR_HOST_ID {
        mark_chat_read(app, &target.chat_id);
    } else if let Some(chat) = crate::peer_sidebar::remote_chat(app, &target.host_id, &target.chat_id) {
        return crate::peer_sidebar::send_chat_read(app, chat, move |app, read| {
            if let Err(message) = read {
                let message = app.inbox.ctrl.mark_read_failed(&target.key, &message);
                app.toast_error_now(&message, None);
            }
            app.inbox.ctrl.settle_reads(&[target.key]);
        });
    }
    app.inbox.ctrl.settle_reads(&[target.key]);
}

/// Undo the latest Inbox triage batch when the user clicks the Undo toast action.
pub fn undo_triage(app: &mut App) {
    let now = app.now() as f64;
    let Some((token, writes)) = app.inbox.ctrl.begin_undo(now) else {
        return;
    };
    send_writes(app, writes, move |app, outcomes| {
        app.inbox.ctrl.finish_undo(token, outcomes);
        app.inbox.reload_snapshot();
        if let Some(toast) = app.inbox.ctrl.triage_toast.clone() {
            app.toast_now(if toast.is_error { ToastKind::Error } else { ToastKind::Normal }, &toast.title, None);
        }
        crate::peer_sidebar::refresh_rows(app);
        app.sync();
    });
    crate::peer_sidebar::refresh_rows(app);
}

/// Handle a toast action button click. Returns `true` if handled.
pub fn toast_action(app: &mut App, action_id: &str) -> bool {
    if action_id != INBOX_UNDO_TOAST_ACTION {
        return false;
    }
    undo_triage(app);
    true
}

/// Record a detached local approval prompt (shows `Unavailable` in the Inbox until the chat reopens).
pub fn record_detached_approval(app: &mut App, chat_id: &str, summary: String) {
    let since = app.now() as f64;
    app.inbox.detached_approvals.insert(chat_id.to_owned(), DetachedApproval { summary, since });
}

/// Dismiss a chat's detached approval prompt when returning to the chat (`chats:dismissDetachedAttention`).
pub fn clear_detached_approval(app: &mut App, chat_id: &str) -> bool {
    let local = app.inbox.detached_approvals.remove(chat_id).is_some();
    app.dismiss_detached_attention(chat_id) || local
}

/// `chats:pendingAttention(ids)` for the listed chats, by chat id (the Inbox's and the Dock
/// badge's one source for approval, question, detached, interrupted, goal and working waits).
fn pending_attention_by_chat(
    app: &App,
) -> HashMap<String, aiden_chat_orchestration::pending_attention::ChatPendingAttention> {
    let ids: Vec<aiden_json::Value> =
        app.sidebar.chats.iter().filter(|c| !c.draft).map(|c| aiden_json::Value::from(c.id.as_str())).collect();
    let mut by_chat = HashMap::new();
    for chunk in ids.chunks(aiden_chat_orchestration::pending_attention::CHAT_PENDING_ATTENTION_MAX_IDS) {
        // An unreadable source leaves those rows without attention details; the live row state
        // still files them.
        if let Ok(rows) = app.pending_attention(Some(&aiden_json::Value::Array(chunk.to_vec()))) {
            for row in rows {
                by_chat.insert(row.chat_id.clone(), row);
            }
        }
    }
    by_chat
}

/// Mark `chat_id` read through its newest persisted readable message (Inbox quick action).
pub fn mark_chat_read(app: &mut App, chat_id: &str) {
    let Ok(chat) = app.services.chats.get(chat_id) else {
        return;
    };
    let messages: Vec<aiden_json::Value> = chat
        .as_ref()
        .and_then(|c| c.get("messages"))
        .and_then(aiden_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let through = aiden_chats::latest_readable_message_id(Some(&messages));
    let target = chat.as_ref().map(|_| (chat_id, messages.as_slice()));
    // A marker that cannot be written leaves the row unread; nothing else to undo.
    aiden_chats::mark_chat_read_through(&app.read_marks.store, target, through.as_deref()).ok();
    app.sync();
}

/// `chat-pane.tsx` `approvalShouldTakeFocus`: when a chat opens with a pending approval (and the
/// person isn't typing in a text field or inside an overlay), move initial focus to Deny.
pub fn tick_approval_focus(app: &mut App, tx: &mut rune::Tx) -> bool {
    let Some(chat_id) = app.open_chat_id().map(str::to_owned) else {
        app.inbox.last_focused_approval = None;
        return false;
    };
    let Some(pending) = app.approvals.pending.as_ref() else {
        app.inbox.last_focused_approval = None;
        return false;
    };
    let key = (chat_id, pending.approval_id.clone());
    if app.inbox.last_focused_approval.as_ref() == Some(&key) {
        return false;
    }
    let typing = crate::commands::is_text_field(tx.focused());
    let overlay_open = app.modal_open() || app.shell.overlay_open();
    app.inbox.last_focused_approval = Some(key);
    if aiden_composer_core::type_focus::approval_should_take_focus(
        aiden_composer_core::type_focus::ApprovalFocusContext { typing, overlay_open },
    ) {
        tx.focus("approval-deny", tx.focus_visible());
        return true;
    }
    false
}

/// Sync triage entries, read markers, live approval/question/detached attention details onto
/// `app.sidebar.chats`, wake snoozed chats on live approvals/questions, record
/// `inbox_last_active_order`, and update the Dock badge driver.
pub fn sync_inbox(app: &mut App) {
    let now = app.now() as f64;
    let open_id = app.open_chat_id().map(str::to_owned);
    app.sidebar.clock_format = app.inbox.clock_format;
    sync_dock_icon(app);

    // 1. If a snoozed chat now waits on an approval or question, end its snooze on disk.
    let mut woke_any = false;
    for chat in &app.sidebar.chats {
        if matches!(chat.state, ChatRowState::NeedsApproval | ChatRowState::NeedsInput) {
            let row = triage_row(&chat.id);
            if app.inbox.ctrl.entry_for(&row).and_then(|e| e.snoozed_until).is_some_and(|u| u > now)
                && app.inbox.triage_store.wake(&chat.id).unwrap_or(false)
            {
                woke_any = true;
            }
        }
    }
    if woke_any {
        app.inbox.reload_snapshot();
    }

    // 2. Attach triage entries, read-marker unread state, and attention details
    // (`chats:pendingAttention`, falling back to the live card for its summary).
    let markers = app.read_marks.store.snapshot().ok();
    let attention = pending_attention_by_chat(app);
    for chat in &mut app.sidebar.chats {
        if chat.draft {
            continue;
        }
        let row = triage_row(&chat.id);
        chat.triage = app.inbox.ctrl.entry_for(&row);
        chat.unread = open_id.as_deref() != Some(chat.id.as_str())
            && aiden_shared::chat_row_state::is_chat_unread(
                chat.last_assistant_at,
                markers.as_ref(),
                &chat.id,
                chat.last_assistant_sequence,
            );
        use aiden_chat_orchestration::pending_attention::ChatPendingAttentionKind as Kind;
        let wait = attention.get(&chat.id);
        chat.run_started_at =
            wait.and_then(|w| w.run_started_at).or_else(|| app.turns.live.get(&chat.id).map(|l| l.started_at));
        let summary = wait.map(|w| w.summary.clone()).filter(|s| !s.is_empty());
        match chat.state {
            ChatRowState::NeedsApproval => {
                let pending = if chat.id == app.approvals_owner {
                    app.approvals.pending.as_ref()
                } else {
                    app.approvals_by_chat.get(&chat.id).and_then(|a| a.pending.as_ref())
                };
                let wait = wait.filter(|w| w.kind == Kind::Approval);
                chat.attention = None;
                chat.attention_summary = wait.and(summary).or_else(|| pending.map(|p| p.summary.clone()));
                chat.attention_since =
                    wait.and_then(|w| w.since).or_else(|| app.turns.approval_since.get(&chat.id).copied());
            }
            ChatRowState::NeedsInput => {
                let wait = wait.filter(|w| w.kind == Kind::Question);
                chat.attention = None;
                chat.attention_summary = wait.and(summary).or_else(|| {
                    app.turns
                        .pending_questions
                        .get(&chat.id)
                        .and_then(|p| p.questions.first().map(|q| q.question.clone()))
                });
                chat.attention_since =
                    wait.and_then(|w| w.since).or_else(|| app.turns.question_since.get(&chat.id).copied());
            }
            _ => {
                let kind = wait.and_then(|w| match w.kind {
                    Kind::Detached => Some(aiden_shell_core::inbox::InboxAttention::Detached),
                    Kind::Interrupted => Some(aiden_shell_core::inbox::InboxAttention::Interrupted),
                    Kind::Goal => Some(aiden_shell_core::inbox::InboxAttention::Goal),
                    Kind::Approval | Kind::Question | Kind::Working => None,
                });
                chat.attention = kind;
                chat.attention_summary = kind.and(summary);
                chat.attention_since = kind.and_then(|_| wait.and_then(|w| w.since));
            }
        }
    }

    // 3. Remember the last Inbox selectable order that contained the open chat.
    if app.shell.view == SidebarView::Inbox {
        let selectable = aiden_shell::sidebar::SidebarModel::of(app).selectable;
        if let Some(open_id) = open_id.as_deref()
            && selectable.iter().any(|id| id == open_id)
        {
            app.shell.inbox_last_active_order = selectable;
        }
    }

    // 4. `useInboxDockBadgeSync`: show only while the Inbox is the view and its switch is on,
    // on a platform with a badge; the driver recounts on every change and clears when off.
    let enabled = app.inbox.badge_surface.is_some() && app.shell.view == SidebarView::Inbox && app.inbox.dock_badge;
    let a = app.inbox.badge_driver.set_enabled(enabled);
    if let Some(n) = a.show {
        app.inbox.publish(n);
    }
    if enabled {
        let inv = app.inbox.badge_driver.invalidate();
        if let Some(n) = inv.show {
            app.inbox.publish(n);
        }
        if app.inbox.badge_driver.timer_fired() {
            let count = compute_local_badge_count(app, now, markers);
            let done = app.inbox.badge_driver.count_finished(Ok(count));
            if let Some(n) = done.show {
                app.inbox.publish(n);
            }
        }
    }
}

/// `useInboxDockBadge().setEnabled`: save `dockBadge` and apply it at once.
pub fn set_dock_badge_preference(app: &mut App, enabled: bool) {
    app.inbox.dock_badge = enabled;
    crate::ui_state::persist(app, DOCK_BADGE_UI_STATE_KEY, if enabled { "true" } else { "false" });
    app.sync();
}

fn compute_local_badge_count(
    app: &App,
    now: f64,
    markers: Option<aiden_shared::chat_row_state::ChatReadMarkersSnapshot>,
) -> usize {
    let workspace_ids: HashSet<String> = app.workspaces.iter().map(|w| w.id.clone()).collect();
    let mut active_chat_ids = Vec::new();
    let mut approval_chat_ids = Vec::new();
    let mut input_chat_ids = Vec::new();
    let mut chats = Vec::with_capacity(app.sidebar.chats.len());
    for c in &app.sidebar.chats {
        if c.draft {
            continue;
        }
        match c.state {
            ChatRowState::NeedsApproval => {
                active_chat_ids.push(c.id.clone());
                approval_chat_ids.push(c.id.clone());
            }
            ChatRowState::NeedsInput => {
                active_chat_ids.push(c.id.clone());
                input_chat_ids.push(c.id.clone());
            }
            ChatRowState::Working => {
                active_chat_ids.push(c.id.clone());
            }
            ChatRowState::Idle => {}
        }
        chats.push(InboxBadgeLocalChat {
            id: c.id.clone(),
            workspace_id: Some(c.workspace_id.clone()),
            bot_id: None,
            has_feature_owner: false,
            updated_at: c.last_activity_at,
            last_assistant_at: c.last_assistant_at,
            last_assistant_sequence: c.last_assistant_sequence,
            last_assistant_failed: c.failed,
        });
    }
    let pending: HashMap<String, aiden_shell_core::inbox::ChatPendingAttention> = pending_attention_by_chat(app)
        .into_iter()
        .map(|(chat_id, wait)| {
            let row = aiden_shell_core::inbox::ChatPendingAttention {
                chat_id: chat_id.clone(),
                kind: wait.kind.as_str().to_owned(),
                summary: wait.summary,
                since: wait.since,
                run_started_at: wait.run_started_at,
                count: wait.count,
            };
            (chat_id, row)
        })
        .collect();
    let local = InboxBadgeLocal {
        chats,
        workspace_ids,
        activity: InboxBadgeActivity { active_chat_ids, approval_chat_ids, input_chat_ids },
        markers,
        triage: app.inbox.ctrl.local.clone(),
        pending,
        bots_needing_you: Vec::new(),
    };
    inbox_badge_count(&InboxBadgeInput { now, local: &local, peers: &[] })
}

/// Step to previous/next chat in Inbox view using `inbox_shortcut_targets` + `inbox_last_active_order`.
/// Returns `true` if in Inbox view (handled).
pub fn step_inbox_chat(app: &mut App, previous: bool) -> bool {
    if app.shell.view != SidebarView::Inbox {
        return false;
    }
    let keys = aiden_shell::sidebar::SidebarModel::of(app).selectable;
    let last_order = &app.shell.inbox_last_active_order;
    let targets = inbox_shortcut_targets(
        &keys,
        |k| Some(k.to_owned()),
        app.open_chat_id(),
        (!last_order.is_empty()).then_some(last_order.as_slice()),
    );
    let target = if previous { targets.previous } else { targets.next };
    if let Some(id) = target {
        app.go_to(Route::Chat { chat_id: id });
    }
    true
}
