//! Warm-streak hover preview for sidebar chat rows (`W3-5`).
//!
//! State machine: `Idle -> Hovering(750 ms) -> Showing <-> Warm(500 ms)`.
//!
//! - Cold hover waits [`COLD_DELAY_MS`] (750 ms) before revealing the preview card.
//! - Once showing, gliding to another chat row switches in 0 ms; leaving enters a
//!   [`WARM_WINDOW_MS`] (500 ms) warm window where hovering another row reveals immediately (0 ms).
//! - Interior `RefCell` storage keeps `Idle <-> Hovering` and `Warm -> Idle` transitions
//!   completely free of view dirtying until a preview actually appears or hides.
//! - Suppressed during drag, rename/delete dialogs, open menus, sidebar scrolling, touch taps,
//!   collapsed sidebar, or window blur.
//! - Renders only existing local metadata (full title, workspace/branch, status, last-active
//!   time) with zero network or VM side effects.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aiden_shared::chat_row_state::ChatRowState;
use aiden_theme::generated::RADII;
use aiden_ui::pal::to_shadow;
use aiden_ui::space::{S1, S2, S3};
use rune::{Cx, El, ScrollPos, Tx, col, row, text};

use crate::chat_row::RowFocus;
use crate::host::{ShellUiAccess, SidebarChat, SidebarHost};
use crate::look::Look;

/// Cold hover delay before the first preview card opens.
pub const COLD_DELAY_MS: f64 = 750.0;
/// Warm-streak window after leaving a showing row during which the next hover opens at 0 ms.
pub const WARM_WINDOW_MS: f64 = 500.0;
/// Element key of the floating hover preview card.
pub const HOVER_PREVIEW_KEY: &str = "sidebar-hover-preview";

const CARD_WIDTH: f32 = 264.0;
const CARD_MAX_HEIGHT: f32 = 128.0;
const CARD_GAP_X: f32 = 8.0;
const VIEWPORT_MARGIN: f32 = 8.0;

/// Target chat row tracked by [`HoverPreview`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoverPreviewTarget {
    pub chat_id: String,
    pub row_key: String,
}

/// Lifecycle phase of [`HoverPreview`].
#[derive(Clone, Debug, Default, PartialEq)]
pub enum HoverPreviewPhase {
    #[default]
    Idle,
    Hovering {
        target: HoverPreviewTarget,
        due_ms: f64,
    },
    Showing {
        target: HoverPreviewTarget,
    },
    Warm {
        until_ms: f64,
    },
}

/// Outcome of a state-machine transition.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HoverPreviewUpdate {
    /// True only when the visible preview card appeared, switched rows, or hid.
    pub dirty: bool,
    /// Delay (ms) after which `tick(now_ms)` should be polled to show a cold hover.
    pub wake_in_ms: Option<f64>,
}

/// Suppression flags checked before arming or showing a preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HoverPreviewSuppression {
    pub dragging: bool,
    pub dialog_open: bool,
    pub menu_open: bool,
    pub touch: bool,
    pub collapsed: bool,
}

impl HoverPreviewSuppression {
    #[must_use]
    pub const fn any(self) -> bool {
        self.dragging || self.dialog_open || self.menu_open || self.touch || self.collapsed
    }
}

#[derive(Debug, Default)]
struct HoverPreviewInner {
    phase: RefCell<HoverPreviewPhase>,
    last_scroll_y: Cell<Option<f32>>,
    scroll_suppressed: Cell<bool>,
}

/// Interior-mutable, zero-idle-dirty warm-streak hover preview state machine.
#[derive(Clone, Debug, Default)]
pub struct HoverPreview {
    inner: Rc<HoverPreviewInner>,
}

impl HoverPreview {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn phase(&self) -> HoverPreviewPhase {
        self.inner.phase.borrow().clone()
    }

    /// Currently visible preview target, or `None` when idle/pending/warm.
    #[must_use]
    pub fn showing(&self) -> Option<HoverPreviewTarget> {
        match &*self.inner.phase.borrow() {
            HoverPreviewPhase::Showing { target } => Some(target.clone()),
            HoverPreviewPhase::Idle | HoverPreviewPhase::Hovering { .. } | HoverPreviewPhase::Warm { .. } => None,
        }
    }

    /// Pending cold-hover deadline (ms), if any.
    #[must_use]
    pub fn due_ms(&self) -> Option<f64> {
        match *self.inner.phase.borrow() {
            HoverPreviewPhase::Hovering { due_ms, .. } => Some(due_ms),
            HoverPreviewPhase::Idle | HoverPreviewPhase::Showing { .. } | HoverPreviewPhase::Warm { .. } => None,
        }
    }

    /// Pointer entered a chat row at `now_ms`.
    pub fn enter(
        &self,
        chat_id: &str,
        row_key: &str,
        now_ms: f64,
        suppression: HoverPreviewSuppression,
    ) -> HoverPreviewUpdate {
        if suppression.any() {
            return self.suppress();
        }
        // Moving onto a row after scrolling clears the scroll latch; a new hover starts cleanly.
        self.inner.scroll_suppressed.set(false);
        let next = HoverPreviewTarget { chat_id: chat_id.to_owned(), row_key: row_key.to_owned() };
        let mut phase = self.inner.phase.borrow_mut();
        match &*phase {
            HoverPreviewPhase::Showing { target } if *target == next => HoverPreviewUpdate::default(),
            HoverPreviewPhase::Showing { .. } => {
                *phase = HoverPreviewPhase::Showing { target: next };
                HoverPreviewUpdate { dirty: true, wake_in_ms: None }
            }
            HoverPreviewPhase::Warm { until_ms } if now_ms <= *until_ms => {
                *phase = HoverPreviewPhase::Showing { target: next };
                HoverPreviewUpdate { dirty: true, wake_in_ms: None }
            }
            HoverPreviewPhase::Hovering { target, .. } if *target == next => HoverPreviewUpdate::default(),
            HoverPreviewPhase::Idle | HoverPreviewPhase::Hovering { .. } | HoverPreviewPhase::Warm { .. } => {
                *phase = HoverPreviewPhase::Hovering { target: next, due_ms: now_ms + COLD_DELAY_MS };
                HoverPreviewUpdate { dirty: false, wake_in_ms: Some(COLD_DELAY_MS) }
            }
        }
    }

    /// Pointer left `row_key` at `now_ms`.
    pub fn leave(&self, row_key: &str, now_ms: f64) -> HoverPreviewUpdate {
        let mut phase = self.inner.phase.borrow_mut();
        match &*phase {
            HoverPreviewPhase::Showing { target } if target.row_key == row_key => {
                *phase = HoverPreviewPhase::Warm { until_ms: now_ms + WARM_WINDOW_MS };
                HoverPreviewUpdate { dirty: true, wake_in_ms: None }
            }
            HoverPreviewPhase::Hovering { target, .. } if target.row_key == row_key => {
                *phase = HoverPreviewPhase::Idle;
                HoverPreviewUpdate { dirty: false, wake_in_ms: None }
            }
            _ => HoverPreviewUpdate::default(),
        }
    }

    /// Advances the cold-hover timer to `now_ms`.
    pub fn tick(&self, now_ms: f64, suppression: HoverPreviewSuppression) -> HoverPreviewUpdate {
        if suppression.any() || self.inner.scroll_suppressed.get() {
            return self.suppress();
        }
        let mut phase = self.inner.phase.borrow_mut();
        match &*phase {
            HoverPreviewPhase::Hovering { target, due_ms } if now_ms >= *due_ms => {
                let target = target.clone();
                *phase = HoverPreviewPhase::Showing { target };
                HoverPreviewUpdate { dirty: true, wake_in_ms: None }
            }
            HoverPreviewPhase::Hovering { due_ms, .. } => {
                HoverPreviewUpdate { dirty: false, wake_in_ms: Some((*due_ms - now_ms).max(1.0)) }
            }
            HoverPreviewPhase::Warm { until_ms } if now_ms > *until_ms => {
                *phase = HoverPreviewPhase::Idle;
                HoverPreviewUpdate::default()
            }
            HoverPreviewPhase::Idle | HoverPreviewPhase::Showing { .. } | HoverPreviewPhase::Warm { .. } => {
                HoverPreviewUpdate::default()
            }
        }
    }

    /// Suppresses any pending, showing, or warm state (drag, dialog, menu, scroll, touch, blur).
    pub fn suppress(&self) -> HoverPreviewUpdate {
        let mut phase = self.inner.phase.borrow_mut();
        let was_showing = matches!(*phase, HoverPreviewPhase::Showing { .. });
        if !matches!(*phase, HoverPreviewPhase::Idle) {
            *phase = HoverPreviewPhase::Idle;
        }
        HoverPreviewUpdate { dirty: was_showing, wake_in_ms: None }
    }

    /// Called when the sidebar list scrolls; dismisses any pending or showing preview.
    pub fn on_scroll(&self, y: f32) -> bool {
        let prev = self.inner.last_scroll_y.replace(Some(y));
        if prev.is_some_and(|p| (p - y).abs() > 0.5) {
            self.inner.scroll_suppressed.set(true);
            return self.suppress().dirty;
        }
        false
    }
}

/// Computes current suppression flags from shell UI state.
#[must_use]
pub fn shell_suppression<H: ShellUiAccess>(h: &H, touch: bool) -> HoverPreviewSuppression {
    let ui = h.ui();
    HoverPreviewSuppression {
        dragging: ui.dragging_project.is_some() || ui.divider_drag.is_some(),
        dialog_open: ui.dialog.is_some(),
        menu_open: ui.menu.is_some(),
        touch,
        collapsed: ui.split.state().collapsed,
    }
}

/// Combined row hover handler: maintains `ui.hovered_row` and drives [`HoverPreview`].
pub fn row_hover<H: SidebarHost>(chat_id: &str, row_key: &str) -> RowFocus<H> {
    let chat_id = chat_id.to_owned();
    let row_key = row_key.to_owned();
    Rc::new(move |s: &mut H, on: bool, tx: &mut Tx| {
        let now_ms = tx.clock() * 1000.0;
        let suppression = shell_suppression(s, tx.touch_tap());
        let ui = s.ui_mut();
        if on {
            ui.hovered_row = Some(row_key.clone());
            let update = ui.hover_preview.enter(&chat_id, &row_key, now_ms, suppression);
            if let Some(delay_ms) = update.wake_in_ms {
                tx.wake_at(tx.clock() + delay_ms / 1000.0);
            }
        } else {
            if ui.hovered_row.as_deref() == Some(row_key.as_str()) {
                ui.hovered_row = None;
            }
            let _ = ui.hover_preview.leave(&row_key, now_ms);
        }
    })
}

/// Scroll-offset callback that suppresses active/pending hover previews while the sidebar scrolls.
pub fn scroll_suppressor(preview: &HoverPreview) -> impl Fn(ScrollPos) + 'static {
    let preview = preview.clone();
    move |pos: ScrollPos| {
        let _ = preview.on_scroll(pos.offset[1]);
    }
}

/// Advances the sidebar hover preview timer on poll and schedules the next wakeup if armed.
/// Returns `true` only when visible preview state changed.
pub fn tick<H: ShellUiAccess>(s: &mut H, now_ms: f64, tx: &mut Tx) -> bool {
    let suppression = shell_suppression(s, false);
    let update = s.ui().hover_preview.tick(now_ms, suppression);
    if let Some(wait_ms) = update.wake_in_ms {
        let clamped = wait_ms.clamp(1.0, 1_000.0);
        tx.wake_after(std::time::Duration::from_millis(clamped as u64));
    }
    update.dirty
}

/// Cancels any active or pending hover preview (e.g. window blur).
pub fn cancel<H: ShellUiAccess>(s: &mut H) -> bool {
    s.ui().hover_preview.suppress().dirty
}

/// Human-readable local status label for a sidebar chat.
#[must_use]
pub fn chat_status_label(chat: &SidebarChat) -> &'static str {
    if chat.draft {
        return "Unsent draft";
    }
    match chat.state {
        ChatRowState::NeedsApproval => "Needs approval",
        ChatRowState::NeedsInput => "Waiting for answer",
        ChatRowState::Working => "Working",
        ChatRowState::Idle => {
            if chat.failed {
                "Failed"
            } else if chat.busy {
                "Updating"
            } else if chat.unread {
                "Unread"
            } else {
                "Idle"
            }
        }
    }
}

/// Compact relative last-active time formatted from local timestamps (ms).
#[must_use]
pub fn format_last_active(now_ms: f64, last_activity_at: f64) -> String {
    if !now_ms.is_finite() || !last_activity_at.is_finite() || last_activity_at <= 0.0 {
        return "Just now".to_owned();
    }
    let elapsed_s = ((now_ms - last_activity_at).max(0.0) / 1000.0).floor() as u64;
    if elapsed_s < 60 {
        "Just now".to_owned()
    } else if elapsed_s < 3_600 {
        format!("{}m ago", elapsed_s / 60)
    } else if elapsed_s < 86_400 {
        format!("{}h ago", elapsed_s / 3_600)
    } else if elapsed_s < 86_400 * 7 {
        format!("{}d ago", elapsed_s / 86_400)
    } else {
        format!("{}w ago", elapsed_s / (86_400 * 7))
    }
}

fn resolve_workspace_line<H: SidebarHost>(h: &H, chat: &SidebarChat) -> Option<String> {
    let ws_name = if let Some(remote) = &chat.remote {
        let proj = h
            .remote_sidebar()
            .and_then(|r| r.projects.iter().find(|p| p.workspace_id == chat.workspace_id || p.key == chat.workspace_id))
            .map(|p| p.name.as_str());
        match proj {
            Some(name) if !name.trim().is_empty() => Some(format!("{name} · {}", remote.host_label)),
            _ => Some(remote.host_label.clone()),
        }
    } else {
        h.sidebar()
            .workspaces
            .iter()
            .find(|w| w.id == chat.workspace_id && !w.no_workspace)
            .map(|w| w.name.clone())
            .filter(|n| !n.trim().is_empty())
    };
    let branch = chat.worktree_branch.as_deref().filter(|b| !b.trim().is_empty()).or_else(|| {
        h.sidebar()
            .workspaces
            .iter()
            .find(|w| w.id == chat.workspace_id)
            .and_then(|w| w.worktree_branch.as_deref())
            .filter(|b| !b.trim().is_empty())
    });
    match (ws_name, branch) {
        (Some(ws), Some(br)) => Some(format!("{ws} · {br}")),
        (Some(ws), None) => Some(ws),
        (None, Some(br)) => Some(br.to_owned()),
        (None, None) => None,
    }
}

/// Floating hover preview card mounted in the shell overlay layer (outside the sidebar
/// `region_with` boundary so hover timing never invalidates the sidebar subtree).
pub fn overlay<H: SidebarHost>(h: &H, cx: &Cx<H>, look: &Look) -> Option<El> {
    if shell_suppression(h, false).any() {
        return None;
    }
    let ui = h.ui();
    let target = ui.hover_preview.showing()?;
    let data = h.sidebar();
    let chat = data
        .chats
        .iter()
        .find(|c| c.id == target.chat_id)
        .or_else(|| h.remote_sidebar().and_then(|r| r.chats.iter().find(|c| c.id == target.chat_id)))?;

    let p = &look.p;
    let t = &look.t;
    let sidebar_right = ui.split.state().rendered_width();
    let (vw, vh) = ui.viewport;
    let row_rect = cx.window_layout(&target.row_key);
    let x = (sidebar_right + CARD_GAP_X).min((vw - CARD_WIDTH - VIEWPORT_MARGIN).max(VIEWPORT_MARGIN));
    let raw_y = row_rect.map_or(72.0, |r| r[1]);
    let y = raw_y.clamp(VIEWPORT_MARGIN, (vh - CARD_MAX_HEIGHT - VIEWPORT_MARGIN).max(VIEWPORT_MARGIN));

    let title_text = if chat.draft { "New chat" } else { chat.title.as_str() };
    let workspace_line = resolve_workspace_line(h, chat);
    let status = chat_status_label(chat);
    let last_active = format_last_active(data.now, chat.last_activity_at);

    let mut card = col()
        .key(HOVER_PREVIEW_KEY)
        .role("tooltip")
        .label(title_text.to_owned())
        .w(CARD_WIDTH)
        .max_w(CARD_WIDTH)
        .px(S3)
        .py(S2)
        .gap(S1)
        .radius(RADII.card)
        .fill(p.popover)
        .absolute(x, y)
        .paint_order(45)
        .child(text(title_text.to_owned()).font(t.small_strong).color(p.text).wrap().max_lines(3));

    if let Some(ws) = workspace_line {
        card = card.child(text(ws).font(t.small).color(p.text2).truncate());
    }

    card = card.child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(S2)
            .child(text(status.to_owned()).font(t.mini).color(p.text3))
            .child(text(last_active).font(t.mini).color(p.text3)),
    );

    for shadow in p.elevation.popover {
        card = card.box_shadow(to_shadow(shadow));
    }

    Some(card)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeClock {
        now_ms: f64,
    }

    impl FakeClock {
        fn new(start_ms: f64) -> Self {
            Self { now_ms: start_ms }
        }
        fn advance(&mut self, delta_ms: f64) -> f64 {
            self.now_ms += delta_ms;
            self.now_ms
        }
    }

    #[test]
    fn cold_hover_waits_750ms_and_never_dirties_while_pending() {
        let mut clock = FakeClock::new(1_000.0);
        let hp = HoverPreview::new();
        let none = HoverPreviewSuppression::default();

        let enter = hp.enter("c1", "chat-c1", clock.now_ms, none);
        assert!(!enter.dirty, "entering cold hover must not dirty view state");
        assert_eq!(enter.wake_in_ms, Some(COLD_DELAY_MS));
        assert_eq!(hp.showing(), None);

        // At 749 ms still pending, still zero dirtying.
        let before = hp.tick(clock.advance(749.0), none);
        assert!(!before.dirty);
        assert_eq!(hp.showing(), None);
        assert_eq!(before.wake_in_ms, Some(1.0));

        // At 750 ms preview becomes visible and dirties once.
        let at_due = hp.tick(clock.advance(1.0), none);
        assert!(at_due.dirty);
        assert_eq!(at_due.wake_in_ms, None);
        assert_eq!(hp.showing().map(|t| t.chat_id), Some("c1".to_owned()));
    }

    #[test]
    fn quick_hover_and_leave_before_750ms_never_dirties() {
        let mut clock = FakeClock::new(0.0);
        let hp = HoverPreview::new();
        let none = HoverPreviewSuppression::default();

        let enter = hp.enter("c1", "chat-c1", clock.now_ms, none);
        assert!(!enter.dirty);
        let leave = hp.leave("chat-c1", clock.advance(300.0));
        assert!(!leave.dirty);
        assert_eq!(hp.phase(), HoverPreviewPhase::Idle);
        let tick = hp.tick(clock.advance(1_000.0), none);
        assert!(!tick.dirty);
        assert_eq!(tick.wake_in_ms, None);
    }

    #[test]
    fn warm_streak_switches_at_0ms_within_500ms_and_resets_after_500ms() {
        let mut clock = FakeClock::new(10_000.0);
        let hp = HoverPreview::new();
        let none = HoverPreviewSuppression::default();

        // Cold open c1.
        let _ = hp.enter("c1", "chat-c1", clock.now_ms, none);
        assert!(hp.tick(clock.advance(COLD_DELAY_MS), none).dirty);
        assert_eq!(hp.showing().map(|t| t.chat_id), Some("c1".to_owned()));

        // Direct glide from c1 -> c2 switches immediately (0 ms).
        let glide = hp.enter("c2", "chat-c2", clock.advance(10.0), none);
        assert!(glide.dirty);
        assert_eq!(glide.wake_in_ms, None);
        assert_eq!(hp.showing().map(|t| t.chat_id), Some("c2".to_owned()));

        // Leave c2 -> Warm for 500 ms (no idle wakeup timer required).
        let leave = hp.leave("chat-c2", clock.advance(20.0));
        assert!(leave.dirty);
        assert_eq!(leave.wake_in_ms, None);
        assert_eq!(hp.showing(), None);

        // Enter c3 at +499 ms -> 0 ms warm hit!
        let warm_hit = hp.enter("c3", "chat-c3", clock.advance(499.0), none);
        assert!(warm_hit.dirty);
        assert_eq!(warm_hit.wake_in_ms, None);
        assert_eq!(hp.showing().map(|t| t.chat_id), Some("c3".to_owned()));

        // Leave c3, wait 501 ms (> 500 ms) -> cold again (750 ms, zero dirty).
        let _ = hp.leave("chat-c3", clock.advance(10.0));
        let cold_again = hp.enter("c4", "chat-c4", clock.advance(501.0), none);
        assert!(!cold_again.dirty);
        assert_eq!(cold_again.wake_in_ms, Some(COLD_DELAY_MS));
        assert_eq!(hp.showing(), None);
    }

    #[test]
    fn drag_dialog_menu_scroll_and_touch_suppress_preview() {
        let mut clock = FakeClock::new(5_000.0);
        let hp = HoverPreview::new();
        let none = HoverPreviewSuppression::default();

        // Open preview first.
        let _ = hp.enter("c1", "chat-c1", clock.now_ms, none);
        assert!(hp.tick(clock.advance(COLD_DELAY_MS), none).dirty);
        assert!(hp.showing().is_some());

        // Dragging suppresses and hides immediately.
        let drag = HoverPreviewSuppression { dragging: true, ..none };
        assert!(hp.tick(clock.advance(10.0), drag).dirty);
        assert_eq!(hp.phase(), HoverPreviewPhase::Idle);

        // Open menu blocks enter.
        let menu = HoverPreviewSuppression { menu_open: true, ..none };
        let res = hp.enter("c1", "chat-c1", clock.advance(10.0), menu);
        assert!(!res.dirty);
        assert_eq!(res.wake_in_ms, None);
        assert_eq!(hp.phase(), HoverPreviewPhase::Idle);

        // Rename/delete dialog blocks enter.
        let dialog = HoverPreviewSuppression { dialog_open: true, ..none };
        assert_eq!(hp.enter("c1", "chat-c1", clock.advance(10.0), dialog).wake_in_ms, None);

        // Touch tap blocks enter.
        let touch = HoverPreviewSuppression { touch: true, ..none };
        assert_eq!(hp.enter("c1", "chat-c1", clock.advance(10.0), touch).wake_in_ms, None);

        // Scroll dismisses a showing preview and suppresses until next hover.
        let _ = hp.enter("c1", "chat-c1", clock.advance(10.0), none);
        assert!(hp.tick(clock.advance(COLD_DELAY_MS), none).dirty);
        assert!(!hp.on_scroll(0.0));
        assert!(hp.on_scroll(48.0), "scrolling must dismiss showing preview");
        assert_eq!(hp.phase(), HoverPreviewPhase::Idle);
    }

    #[test]
    fn format_last_active_covers_local_time_ranges() {
        let now = 1_700_000_000_000.0;
        assert_eq!(format_last_active(now, now - 15_000.0), "Just now");
        assert_eq!(format_last_active(now, now - 5.0 * 60_000.0), "5m ago");
        assert_eq!(format_last_active(now, now - 3.0 * 3_600_000.0), "3h ago");
        assert_eq!(format_last_active(now, now - 2.0 * 86_400_000.0), "2d ago");
        assert_eq!(format_last_active(now, now - 14.0 * 86_400_000.0), "2w ago");
    }
}
