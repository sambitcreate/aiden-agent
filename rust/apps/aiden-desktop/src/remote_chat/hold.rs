//! Content-ready switching to a chat on a paired computer (W3-4).
//!
//! A local chat is read before its route changes, so it never paints empty. A remote chat's
//! messages come over the network: its route used to open at once on a loading skeleton, then swap
//! to the messages a few frames later. [`open`] instead starts the incoming chat's session and
//! leaves the outgoing page painted until the messages are here, for at most [`CONTENT_HOLD_MS`];
//! after that the skeleton shows as before. There is no hold when the chat is already in memory,
//! when its computer can't answer, or under reduced motion. Any other navigation drops it at once.

use std::time::Duration;

use aiden_shell_core::route::Route;
use rune::Tx;

use super::{open_binding, refresh, stop_listening};
use crate::app::App;
use crate::navigation_queue::NavIntent;
use crate::peers::open::OpenedRemoteChat;
use crate::peers::{PeerRoute, active_peer_route};

/// The longest the outgoing page stays painted while the incoming chat loads.
pub const CONTENT_HOLD_MS: u64 = 120;

/// When a held switch ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HoldClock {
    /// Monotonic, so a clock change can't stretch the hold.
    started: Duration,
    /// The navigation this switch belongs to; another one supersedes it.
    intent: NavIntent,
}

/// What to do with a held switch now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldStep {
    /// Keep the outgoing page, and look again after this long.
    Keep { left: Duration },
    /// Show the incoming chat.
    Show,
    /// The person went somewhere else.
    Abort,
}

impl HoldClock {
    fn step(self, now: Duration, ready: bool, intent: NavIntent) -> HoldStep {
        if intent != self.intent {
            return HoldStep::Abort;
        }
        let left = Duration::from_millis(CONTENT_HOLD_MS).saturating_sub(now.saturating_sub(self.started));
        if ready || left.is_zero() { HoldStep::Show } else { HoldStep::Keep { left } }
    }
}

/// A switch waiting for its chat's messages (kept in `RemoteChatUi`).
pub struct ContentHold {
    clock: HoldClock,
    opened: OpenedRemoteChat,
    /// The composer's draft once the chat shows ("Edit in fork").
    prefill: Option<String>,
}

fn chat_route(host_id: &str, chat_id: &str) -> Route {
    Route::parse(&format!("/host/{host_id}/chat/{chat_id}"))
}

/// Opens a chat on a paired computer, holding the current page while its messages load.
pub fn open(app: &mut App, host_id: &str, chat_id: &str, prefill: Option<String>) {
    // Clicking the same row twice keeps the switch that is already under way.
    if let Some(hold) = app.peers.remote_ui.hold.as_mut()
        && hold.clock.intent == app.navigation.intent()
        && hold.opened.is_for(host_id, chat_id)
    {
        hold.prefill = prefill.or(hold.prefill.take());
        return;
    }
    cancel(app);
    app.navigation.cancel_pending();
    let shown = open_binding(app).is_some_and(|(host, chat, _, session, _)| {
        host == host_id && chat == chat_id && session.get_snapshot().error.is_none()
    });
    if shown {
        apply_prefill(app, prefill);
        refresh(app);
        return;
    }
    let opened = app.peers.prepare_remote_chat(host_id, chat_id);
    if opened.ready() || crate::hosts::kit(app).2.reduced {
        show(app, opened, prefill);
        return;
    }
    let clock = HoldClock { started: app.env.clock.monotonic(), intent: app.navigation.intent() };
    app.peers.remote_ui.hold = Some(ContentHold { clock, opened, prefill });
    // The next poll schedules the deadline; not every caller has a `Tx`.
    app.peers.wake_fn()();
}

/// Whether a switch is waiting for its chat's messages.
pub fn holding(app: &App) -> bool {
    app.peers.remote_ui.hold.is_some()
}

/// Ends or continues a held switch. Returns whether the window changed.
pub(super) fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let Some(hold) = app.peers.remote_ui.hold.as_ref() else { return false };
    match hold.clock.step(app.env.clock.monotonic(), hold.opened.ready(), app.navigation.intent()) {
        HoldStep::Keep { left } => {
            tx.wake_after(left);
            false
        }
        HoldStep::Abort => {
            cancel(app);
            false
        }
        HoldStep::Show => {
            if let Some(hold) = app.peers.remote_ui.hold.take() {
                show(app, hold.opened, hold.prefill);
            }
            true
        }
    }
}

fn cancel(app: &mut App) {
    if let Some(hold) = app.peers.remote_ui.hold.take() {
        hold.opened.dispose();
    }
}

fn show(app: &mut App, opened: OpenedRemoteChat, prefill: Option<String>) {
    let route = chat_route(opened.host_id(), opened.chat_id());
    app.peers.adopt_remote_chat(opened);
    app.navigate(route);
    apply_prefill(app, prefill);
    refresh(app);
}

fn apply_prefill(app: &mut App, prefill: Option<String>) {
    if let Some(text) = prefill {
        app.composer.edit = rune::TextEdit::new(&text);
    }
}

/// The window's remote session follows its route. Back, Forward and links change the route without
/// going through [`open`], so the chat they show opens here. A chat that is no longer shown ends
/// its session, as unmounting its view does in main (`useRemoteChatSession`,
/// `remote-chat-view.tsx:1437`): one left running would mark replies nobody saw as read on the
/// other computer.
pub(crate) fn follow_route(app: &mut App) {
    match active_peer_route(app) {
        Some(PeerRoute::Chat { host_id, chat_id }) => {
            if !app.peers.has_opened(&host_id, &chat_id) {
                app.peers.open_remote_chat(&host_id, &chat_id);
            }
        }
        _ => {
            app.peers.close_remote_chat();
            stop_listening(app);
        }
    }
}

#[cfg(test)]
mod tests {
    use aiden_core::Clock as _;
    use aiden_core::FakeClock;

    use super::*;
    use crate::navigation_queue::NavigationState;

    fn held() -> (FakeClock, NavigationState, HoldClock) {
        let clock = FakeClock::new(1_000);
        let nav = NavigationState::default();
        let hold = HoldClock { started: clock.monotonic(), intent: nav.intent() };
        (clock, nav, hold)
    }

    fn keep(ms: u64) -> HoldStep {
        HoldStep::Keep { left: Duration::from_millis(ms) }
    }

    #[test]
    fn the_outgoing_page_stays_until_120_ms_and_not_a_moment_longer() {
        let (clock, nav, hold) = held();
        assert_eq!(hold.step(clock.monotonic(), false, nav.intent()), keep(120));
        clock.advance(119);
        assert_eq!(hold.step(clock.monotonic(), false, nav.intent()), keep(1));
        clock.advance(1);
        assert_eq!(hold.step(clock.monotonic(), false, nav.intent()), HoldStep::Show);
    }

    #[test]
    fn loaded_messages_end_the_hold_early() {
        let (clock, nav, hold) = held();
        clock.advance(30);
        assert_eq!(hold.step(clock.monotonic(), true, nav.intent()), HoldStep::Show);
    }

    #[test]
    fn any_other_navigation_aborts_even_when_the_chat_is_ready_or_late() {
        let (clock, mut nav, hold) = held();
        nav.cancel_pending();
        assert_eq!(hold.step(clock.monotonic(), false, nav.intent()), HoldStep::Abort);
        assert_eq!(hold.step(clock.monotonic(), true, nav.intent()), HoldStep::Abort);
        clock.advance(500);
        assert_eq!(hold.step(clock.monotonic(), false, nav.intent()), HoldStep::Abort);

        // Back and Forward count as a route opened, whatever cancelled the queue.
        let (clock, mut nav, hold) = held();
        nav.route_opens += 1;
        assert_eq!(hold.step(clock.monotonic(), false, nav.intent()), HoldStep::Abort);
    }

    #[test]
    fn a_clock_change_does_not_stretch_the_hold() {
        let (clock, nav, hold) = held();
        clock.set_now_ms(-50_000);
        clock.advance(120);
        assert_eq!(hold.step(clock.monotonic(), false, nav.intent()), HoldStep::Show);
    }
}
