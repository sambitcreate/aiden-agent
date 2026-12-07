//! Inbox Dock / launcher badge counter and driver (TS `main/services/inbox-dock-badge.ts`).
//!
//! Counts how many distinct rows sit in Needs you using the exact same `inbox_state`
//! placement rules as the sidebar.

use std::collections::{HashMap, HashSet};

use aiden_shared::chat_row_state::{
    ChatReadMarkersSnapshot, ChatRowState, ChatRowStateSignals, chat_row_state, is_chat_unread,
};

use crate::inbox::state::{
    ChatSurfaceInput, ChatTriageEntry, INBOX_RECENT_WINDOW_MS, InboxSection, InboxShelf, InboxSignals,
    apply_triage_signals, inbox_state, is_local_inbox_chat,
};
use crate::inbox::view::ChatPendingAttention;

const LOCAL_HOST_KEY: &str = "local";

/// `INBOX_BADGE_DEBOUNCE_MS`.
pub const INBOX_BADGE_DEBOUNCE_MS: u64 = 250;
/// `INBOX_BADGE_REQUEST_CHANNEL`.
pub const INBOX_BADGE_REQUEST_CHANNEL: &str = "app:setInboxDockBadge";

/// Local chat summary for `inbox_badge_count`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxBadgeLocalChat {
    pub id: String,
    pub workspace_id: Option<String>,
    pub bot_id: Option<String>,
    pub has_feature_owner: bool,
    pub updated_at: f64,
    pub last_assistant_at: Option<f64>,
    pub last_assistant_sequence: Option<f64>,
    pub last_assistant_failed: bool,
}

/// Activity snapshot for `inbox_badge_count`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InboxBadgeActivity {
    pub active_chat_ids: Vec<String>,
    pub approval_chat_ids: Vec<String>,
    pub input_chat_ids: Vec<String>,
}

/// Local host inputs for `inbox_badge_count`.
#[derive(Debug, Clone, Default)]
pub struct InboxBadgeLocal {
    pub chats: Vec<InboxBadgeLocalChat>,
    pub workspace_ids: HashSet<String>,
    pub activity: InboxBadgeActivity,
    pub markers: Option<ChatReadMarkersSnapshot>,
    pub triage: HashMap<String, ChatTriageEntry>,
    pub pending: HashMap<String, ChatPendingAttention>,
    pub bots_needing_you: Vec<String>,
}

/// Peer host connection state kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerConnectionKind {
    Connected,
    Connecting,
    Backoff,
    Blocked,
}

/// Peer host status for `inbox_badge_count`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxBadgePeerStatus {
    pub host_id: String,
    pub state: PeerConnectionKind,
    pub stale: bool,
}

/// Peer summary row for `inbox_badge_count`.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxBadgePeerSummary {
    pub id: String,
    pub workspace_id: Option<String>,
    pub row_state: ChatRowState,
    pub unread: bool,
    pub last_run_failed: bool,
    pub last_assistant_at: Option<f64>,
    pub triage: Option<ChatTriageEntry>,
}

/// Peer run state for `inbox_badge_count`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxBadgePeerRun {
    pub chat_id: String,
    pub state: ChatRowState,
    pub unread: bool,
}

/// Peer bot row for `inbox_badge_count`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxBadgePeerBot {
    pub id: String,
    pub needs_you: bool,
    pub failed: bool,
}

/// Peer feed snapshot for `inbox_badge_count`.
#[derive(Debug, Clone, Default)]
pub struct InboxBadgePeerFeed {
    pub host_id: String,
    pub stale: bool,
    pub summaries: Vec<InboxBadgePeerSummary>,
    pub runs: Vec<InboxBadgePeerRun>,
    pub bots: Vec<InboxBadgePeerBot>,
}

/// One paired peer input.
#[derive(Debug, Clone)]
pub struct InboxBadgePeer {
    pub status: InboxBadgePeerStatus,
    pub feed: Option<InboxBadgePeerFeed>,
}

/// `InboxBadgeInput`.
pub struct InboxBadgeInput<'a> {
    pub now: f64,
    pub local: &'a InboxBadgeLocal,
    pub peers: &'a [InboxBadgePeer],
}

fn needs_you(signals: &InboxSignals, now: f64) -> bool {
    inbox_state(signals, now, INBOX_RECENT_WINDOW_MS, false).shelf == InboxShelf::Section(InboxSection::NeedsYou)
}

fn peer_online(peer: &InboxBadgePeer) -> Option<&InboxBadgePeerFeed> {
    if peer.status.state != PeerConnectionKind::Connected || peer.status.stale {
        return None;
    }
    let feed = peer.feed.as_ref()?;
    if feed.host_id != peer.status.host_id || feed.stale {
        return None;
    }
    Some(feed)
}

/// `inboxBadgeCount(input)`.
#[must_use]
pub fn inbox_badge_count(input: &InboxBadgeInput<'_>) -> usize {
    let now = input.now;
    let local = input.local;
    let mut counted: HashSet<String> = HashSet::new();
    let active: HashSet<&str> = local.activity.active_chat_ids.iter().map(String::as_str).collect();
    let approval: HashSet<&str> = local.activity.approval_chat_ids.iter().map(String::as_str).collect();
    let question: HashSet<&str> = local.activity.input_chat_ids.iter().map(String::as_str).collect();

    for chat in &local.chats {
        let surface = ChatSurfaceInput {
            workspace_id: chat.workspace_id.as_deref(),
            bot_id: chat.bot_id.as_deref(),
            has_feature_owner: chat.has_feature_owner,
        };
        if !is_local_inbox_chat(surface, |id| local.workspace_ids.contains(id)) {
            continue;
        }
        let attention = local.pending.get(&chat.id).and_then(ChatPendingAttention::as_inbox_attention);
        let row_state = chat_row_state(ChatRowStateSignals {
            active: active.contains(chat.id.as_str()),
            needs_approval: approval.contains(chat.id.as_str()),
            needs_input: question.contains(chat.id.as_str()),
        });
        let unread =
            is_chat_unread(chat.last_assistant_at, local.markers.as_ref(), &chat.id, chat.last_assistant_sequence);
        let mut signals = InboxSignals {
            row_state,
            unread,
            failed: chat.last_assistant_failed,
            attention,
            is_open: false,
            host_online: true,
            updated_at: chat.updated_at,
            last_assistant_at: chat.last_assistant_at,
            last_assistant_message_id: None,
            attention_since: None,
            run_started_at: None,
            pinned_at: None,
            done_at: None,
            snoozed_until: None,
        };
        apply_triage_signals(&mut signals, local.triage.get(&chat.id));
        if needs_you(&signals, now) {
            counted.insert(format!("{LOCAL_HOST_KEY}\0chat\0{}", chat.id));
        }
    }

    for bot_id in &local.bots_needing_you {
        counted.insert(format!("{LOCAL_HOST_KEY}\0bot\0{bot_id}"));
    }

    for peer in input.peers {
        let Some(feed) = peer_online(peer) else {
            continue;
        };
        let mut latest_runs: HashMap<&str, &InboxBadgePeerRun> = HashMap::new();
        for run in &feed.runs {
            latest_runs.insert(run.chat_id.as_str(), run);
        }
        for row in &feed.summaries {
            if !row.workspace_id.as_deref().is_some_and(|w| !w.trim().is_empty()) {
                continue;
            }
            let run = latest_runs.get(row.id.as_str()).copied();
            let row_state = match run {
                Some(r) if r.state != ChatRowState::Idle => r.state,
                _ => row.row_state,
            };
            let host_unread = row.unread || run.is_some_and(|r| r.unread);
            let mut signals = InboxSignals {
                row_state,
                unread: host_unread,
                failed: row.last_run_failed,
                attention: None,
                is_open: false,
                host_online: true,
                updated_at: 0.0,
                last_assistant_at: row.last_assistant_at,
                last_assistant_message_id: None,
                attention_since: None,
                run_started_at: None,
                pinned_at: None,
                done_at: None,
                snoozed_until: None,
            };
            apply_triage_signals(&mut signals, row.triage.as_ref());
            if needs_you(&signals, now) {
                counted.insert(format!("{}\0chat\0{}", feed.host_id, row.id));
            }
        }
        for bot in &feed.bots {
            if bot.needs_you || bot.failed {
                counted.insert(format!("{}\0bot\0{}", feed.host_id, bot.id));
            }
        }
    }

    counted.len()
}

/// Platform app icon surface (`BadgeApp`).
pub trait BadgeApp {
    /// macOS Dock badge text (`app.dock.setBadge`), if available.
    fn has_dock(&self) -> bool {
        false
    }
    fn set_dock_badge(&mut self, _text: &str) {}
    /// Linux Unity launcher count (`app.setBadgeCount`), if available.
    fn has_badge_count(&self) -> bool {
        false
    }
    fn set_badge_count(&mut self, _count: usize) -> bool {
        false
    }
}

/// Platform-selected badge writer (`BadgeSurface`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeSurfaceKind {
    MacOsDock,
    LinuxLauncher,
}

/// `badgeSurface(platform, app)`: selects macOS Dock or Linux launcher, or `None`.
#[must_use]
pub fn badge_surface_kind(platform: &str, app: &dyn BadgeApp) -> Option<BadgeSurfaceKind> {
    if platform == "darwin" && app.has_dock() {
        return Some(BadgeSurfaceKind::MacOsDock);
    }
    if platform == "linux" && app.has_badge_count() {
        return Some(BadgeSurfaceKind::LinuxLauncher);
    }
    None
}

/// Write `count` to the selected `BadgeSurfaceKind`.
pub fn show_badge(kind: BadgeSurfaceKind, app: &mut dyn BadgeApp, count: usize) {
    match kind {
        BadgeSurfaceKind::MacOsDock => {
            if count > 0 {
                app.set_dock_badge(&count.to_string());
            } else {
                app.set_dock_badge("");
            }
        }
        BadgeSurfaceKind::LinuxLauncher => {
            let _ = app.set_badge_count(count);
        }
    }
}

/// `DistinctFailureReporter`: reports a failure once until a different failure or a success.
#[derive(Debug, Default)]
pub struct DistinctFailureReporter {
    last: Option<String>,
}

impl DistinctFailureReporter {
    /// Returns `true` if `error_key` should be reported (differs from last reported).
    pub fn failed(&mut self, error_key: &str) -> bool {
        if self.last.as_deref() == Some(error_key) {
            return false;
        }
        self.last = Some(error_key.to_owned());
        true
    }

    /// Resets failure suppression after a successful count.
    pub fn succeeded(&mut self) {
        self.last = None;
    }
}

/// Explicit state machine for `createInboxBadgeDriver`.
///
/// The caller owns the timer and async count execution:
/// - `set_enabled` / `invalidate` / `dispose` return `BadgeDriverActions`.
/// - When the debounce timer fires, call `timer_fired()`; if it returns `true`, start counting.
/// - When the count finishes, call `count_finished(Ok(n) | Err(msg))`.
#[derive(Debug, Default)]
pub struct InboxBadgeDriver {
    enabled: bool,
    disposed: bool,
    timer_armed: bool,
    counting: bool,
    again: bool,
    shown: Option<usize>,
    failures: DistinctFailureReporter,
}

/// Actions emitted by `InboxBadgeDriver` transitions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BadgeDriverActions {
    /// Write this count to the badge surface, if `Some`.
    pub show: Option<usize>,
    /// Arm the debounce timer.
    pub schedule_timer: bool,
    /// Cancel any pending debounce timer.
    pub cancel_timer: bool,
    /// Report this error message once.
    pub report_error: Option<String>,
}

impl InboxBadgeDriver {
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    #[must_use]
    pub const fn timer_armed(&self) -> bool {
        self.timer_armed
    }

    /// `setEnabled(next)`.
    pub fn set_enabled(&mut self, next: bool) -> BadgeDriverActions {
        let mut actions = BadgeDriverActions::default();
        if self.disposed || next == self.enabled {
            return actions;
        }
        self.enabled = next;
        if self.enabled {
            self.schedule(&mut actions);
        } else {
            self.cancel(&mut actions);
            self.show_count(0, &mut actions);
        }
        actions
    }

    /// `invalidate()`.
    pub fn invalidate(&mut self) -> BadgeDriverActions {
        let mut actions = BadgeDriverActions::default();
        self.schedule(&mut actions);
        actions
    }

    /// `dispose()`.
    pub fn dispose(&mut self) -> BadgeDriverActions {
        let mut actions = BadgeDriverActions::default();
        if self.disposed {
            return actions;
        }
        self.cancel(&mut actions);
        if self.enabled {
            self.show_count(0, &mut actions);
        }
        self.enabled = false;
        self.disposed = true;
        actions
    }

    /// Debounce timer fired. Returns `true` if the caller should start a count now.
    pub fn timer_fired(&mut self) -> bool {
        self.timer_armed = false;
        if !self.enabled || self.disposed {
            return false;
        }
        if self.counting {
            self.again = true;
            return false;
        }
        self.counting = true;
        true
    }

    /// The in-flight count finished with `Ok(count)` or `Err(error_message)`.
    pub fn count_finished(&mut self, result: Result<usize, &str>) -> BadgeDriverActions {
        let mut actions = BadgeDriverActions::default();
        self.counting = false;
        match result {
            Ok(count) => {
                self.failures.succeeded();
                if self.enabled && !self.disposed {
                    self.show_count(count, &mut actions);
                }
            }
            Err(err) => {
                if self.failures.failed(err) {
                    actions.report_error = Some(err.to_owned());
                }
            }
        }
        if self.again {
            self.again = false;
            self.schedule(&mut actions);
        }
        actions
    }

    fn schedule(&mut self, actions: &mut BadgeDriverActions) {
        if !self.enabled || self.disposed || self.timer_armed {
            return;
        }
        self.timer_armed = true;
        actions.schedule_timer = true;
    }

    fn cancel(&mut self, actions: &mut BadgeDriverActions) {
        if self.timer_armed {
            self.timer_armed = false;
            actions.cancel_timer = true;
        }
        self.again = false;
    }

    fn show_count(&mut self, count: usize, actions: &mut BadgeDriverActions) {
        if self.shown == Some(count) {
            return;
        }
        self.shown = Some(count);
        actions.show = Some(count);
    }
}

/// `registerInboxBadgeRequest` handler logic: only the main window's boolean request applies.
pub fn handle_inbox_badge_request(
    is_main_window: bool,
    enabled: &aiden_json::Value,
    mut apply: impl FnMut(bool),
) -> Result<(), &'static str> {
    if !is_main_window {
        return Ok(());
    }
    let Some(flag) = enabled.as_bool() else {
        return Err("Expected a boolean.");
    };
    apply(flag);
    Ok(())
}
