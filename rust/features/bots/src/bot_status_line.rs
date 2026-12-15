//! The one calm line a working Bot shows (`renderer/main/bots/bot-status-line.tsx`, spec §5, §6,
//! §14): an activity mark and a word, a hover/focus peek at the current step on the Mac, elapsed
//! time after 20 seconds, and a still-going note after 2 minutes. When nothing has moved for 10
//! minutes the note says so instead, with no card or banner. Screen readers hear it through
//! `BotStatusAnnouncer`, a live region the chat keeps mounted while the line comes and goes, at
//! most once every 2 seconds. Running labels share one second clock (`renderer/lib/second-clock.ts`).

use aiden_ui::activity_mark::{MarkProps, view as activity_mark_view};
use aiden_ui::components::text::{Ink, Step, styled};
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row, text};

use crate::bot_activity::{
    BOT_ANNOUNCE_GAP_MS, BOT_STILL_GOING_AFTER_MS, BOT_TAKING_LONGER_AFTER_MS, BotActivityDisplay, BotAnnouncement,
    BotChatActivityWording, BotLiveActivity, activity_mark, bot_activity_display, bot_elapsed_label,
    next_bot_announcement,
};

pub const BOT_STILL_GOING_TEXT: &str = "Still going. I'll message you when it's done.";
pub const BOT_TAKING_LONGER_TEXT: &str = "This is taking longer than usual. You can stop it from the message box.";

/// What the line shows: the resolved display and the Mac-only step detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotStatusParts {
    pub display: BotActivityDisplay,
    pub detail: Option<String>,
}

/// `botStatusParts`.
pub fn bot_status_parts(activity: &BotLiveActivity, wording: BotChatActivityWording) -> BotStatusParts {
    let display = bot_activity_display(&activity.phase, wording, activity.app.as_deref());
    let detail = if wording == BotChatActivityWording::Follows
        && display.phase != crate::bot_activity::BotActivityPhase::Thinking
    {
        activity.step.as_ref().and_then(|step| step.detail.clone())
    } else {
        None
    };
    BotStatusParts { display, detail }
}

/// `botStatusSpeech`: what the line says to a screen reader: the word, plus the step on the Mac
/// with Follows the work.
pub fn bot_status_speech(activity: &BotLiveActivity, wording: BotChatActivityWording) -> String {
    let parts = bot_status_parts(activity, wording);
    match parts.detail {
        Some(detail) => format!("{}, {detail}", parts.display.word),
        None => parts.display.word,
    }
}

/// The optional parts showing (`onLayoutChange`'s key): elapsed, still-going, taking-longer.
pub fn bot_status_layout_key(activity: &BotLiveActivity, now: i64, quiet_since: Option<i64>) -> String {
    let parts = bot_status_parts(activity, BotChatActivityWording::Follows);
    let elapsed = bot_elapsed_label(activity.started_at as f64, now as f64);
    let working = parts.display.phase != crate::bot_activity::BotActivityPhase::Waiting
        && parts.display.phase != crate::bot_activity::BotActivityPhase::Stopping;
    let still_going = working && now.saturating_sub(activity.started_at) >= BOT_STILL_GOING_AFTER_MS as i64;
    let taking_longer = still_going
        && now.saturating_sub(quiet_since.unwrap_or(activity.started_at).max(activity.started_at))
            >= BOT_TAKING_LONGER_AFTER_MS as i64;
    let mut key = String::new();
    if elapsed.is_some() {
        key.push('e');
    }
    if still_going {
        key.push('s');
    }
    if taking_longer {
        key.push('l');
    }
    key
}

/// Marker attached to the group: `data-bot-status-phase`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotStatusPhaseMarker(pub String);

/// Marker for a follows-the-work group's tab stop (`tabIndex=0` vs omitted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotStatusTabStopMarker(pub bool);

/// What `BotStatusLine` draws: the activity, the wording, the resolved current time and when the
/// turn last showed progress.
#[derive(Clone, Debug)]
pub struct BotStatusLineProps<'a> {
    pub activity: &'a BotLiveActivity,
    pub wording: BotChatActivityWording,
    pub now: i64,
    /// When the turn last showed any progress (an entry, streamed text, a step). Defaults to its
    /// start.
    pub quiet_since: Option<i64>,
}

/// The status line view: the activity mark and word, the step detail on the Mac with Follows the
/// work, elapsed time after 20 seconds, and the still-going/taking-longer note.
pub fn bot_status_line(props: &BotStatusLineProps<'_>, p: &Pal, t: &Type) -> El {
    let parts = bot_status_parts(props.activity, props.wording);
    let elapsed = bot_elapsed_label(props.activity.started_at as f64, props.now as f64);
    // Waiting on the person, or already stopping: "I'll message you when it's done" would mislead.
    let working = parts.display.phase != crate::bot_activity::BotActivityPhase::Waiting
        && parts.display.phase != crate::bot_activity::BotActivityPhase::Stopping;
    let still_going = working && props.now.saturating_sub(props.activity.started_at) >= BOT_STILL_GOING_AFTER_MS as i64;
    let taking_longer = still_going
        && props
            .now
            .saturating_sub(props.quiet_since.unwrap_or(props.activity.started_at).max(props.activity.started_at))
            >= BOT_TAKING_LONGER_AFTER_MS as i64;
    let speech = bot_status_speech(props.activity, props.wording);
    let follows = props.wording == BotChatActivityWording::Follows;

    let mark = activity_mark_view(
        MarkProps { mark: activity_mark(parts.display.phase), size: 20.0, active: working, level: None },
        p.text,
        false,
        0.0,
    );

    let mut words = row()
        .a11y_hidden()
        .min_w(0.0)
        .items_center()
        .gap(1.0)
        .child(text(parts.display.word.clone()).font(t.small).color(p.text2));
    if let Some(detail) = &parts.detail {
        words = words.child(text(format!("· {detail}")).font(t.small).color(p.text3));
    }
    if let Some(elapsed) = &elapsed {
        words = words.child(text(format!("· {elapsed}")).key("bot-status-elapsed").font(t.small).color(p.text3));
    }

    let group = el()
        .key("bot-status-line")
        .role("group")
        .label(speech)
        .data(BotStatusPhaseMarker(parts.display.phase.as_str().to_owned()))
        .data(BotStatusTabStopMarker(follows))
        .focusable(follows)
        .tab_index(if follows { 0 } else { -1 })
        .min_h(24.0)
        .items_center()
        .gap(8.0)
        .child(mark)
        .child(words);

    let mut root = col().key("bot-status-root").min_w(0.0).gap(4.0).child(group);
    if still_going {
        let note = if taking_longer { BOT_TAKING_LONGER_TEXT } else { BOT_STILL_GOING_TEXT };
        root = root
            .child(styled(note, Step::Small, Ink::Tertiary, p, t).key("bot-status-note").role("note").py(4.0).w_full());
    }
    root
}

// ---------------------------------------------------------------------------
// The live region: `BotStatusAnnouncer` with `useAnnouncement`.

const SILENT: BotAnnouncement = BotAnnouncement { text: String::new(), at: i64::MIN / 2 };

/// Clearing is immediate and keeps the last announcement's time, so the gap still holds after it.
fn settle_announcement(shown: &BotAnnouncement, text: &str, now: i64) -> (BotAnnouncement, Option<i64>) {
    if text.is_empty() {
        return if shown.text.is_empty() {
            (shown.clone(), None)
        } else {
            (BotAnnouncement { text: String::new(), at: shown.at }, None)
        };
    }
    let result = next_bot_announcement(Some(shown), text, now, BOT_ANNOUNCE_GAP_MS as i64);
    (result.shown, result.retry_in_ms)
}

/// The announcement state of `BotStatusAnnouncer` (`useAnnouncement`): the first commit is empty
/// so a live region mounted with the text still announces it; the newest wording wins, at most
/// once per `BOT_ANNOUNCE_GAP_MS`; clearing is immediate and keeps the last time.
#[derive(Clone, Debug)]
pub struct BotStatusAnnouncerState {
    armed: bool,
    text: String,
    wanted: String,
    shown: BotAnnouncement,
    timer_due_ms: Option<i64>,
}

impl Default for BotStatusAnnouncerState {
    fn default() -> Self {
        Self { armed: false, text: String::new(), wanted: String::new(), shown: SILENT, timer_due_ms: None }
    }
}

impl BotStatusAnnouncerState {
    /// The first commit: the region is already mounted with no text, before the mount effect arms
    /// it.
    pub fn mount(text: &str) -> Self {
        Self { armed: false, text: text.to_owned(), wanted: String::new(), shown: SILENT, timer_due_ms: None }
    }

    /// A mounted announcer whose mount effect has run, as Testing Library renders it. Returns
    /// whether the shown wording changed.
    pub fn new(text: &str, now_ms: i64) -> Self {
        let mut state = Self::mount(text);
        state.arm(now_ms);
        state
    }

    /// The mount effect (`setArmed(true)`): renders again with the caller's text. Returns whether
    /// the announced wording changed.
    pub fn arm(&mut self, now_ms: i64) -> bool {
        if self.armed {
            return false;
        }
        self.armed = true;
        self.wanted = self.text.clone();
        self.render(now_ms)
    }

    fn render(&mut self, now_ms: i64) -> bool {
        let mut changed = false;
        if self.shown.text != self.wanted {
            let (next, _) = settle_announcement(&self.shown, &self.wanted, now_ms);
            if next != self.shown {
                self.shown = next;
                changed = true;
            }
        }
        // Effect after the render: schedule (or clear) the one timer that releases the newest text.
        if self.shown.text != self.wanted {
            let (_, retry) = settle_announcement(&self.shown, &self.wanted, now_ms);
            let wait = retry.unwrap_or(0);
            self.timer_due_ms = Some(now_ms + wait);
        } else {
            self.timer_due_ms = None;
        }
        changed
    }

    /// A prop change (`rerender`): the newest wording wins once the gap passes. Returns whether
    /// the announced wording changed now.
    pub fn set_text(&mut self, text: &str, now_ms: i64) -> bool {
        self.text = text.to_owned();
        self.wanted = if self.armed { self.text.clone() } else { String::new() };
        self.render(now_ms)
    }

    /// Advances the clock; when the pending timer is due, the newest wording is shown at `now_ms`.
    pub fn tick(&mut self, now_ms: i64) -> bool {
        let Some(due) = self.timer_due_ms else { return false };
        if now_ms < due {
            return false;
        }
        self.timer_due_ms = None;
        self.shown = BotAnnouncement { text: self.wanted.clone(), at: now_ms };
        true
    }

    /// The live region's text.
    pub fn announced(&self) -> &str {
        &self.shown.text
    }

    /// The last announcement and its time.
    pub fn shown(&self) -> &BotAnnouncement {
        &self.shown
    }

    /// The pending release timer, if any.
    pub fn timer_due_ms(&self) -> Option<i64> {
        self.timer_due_ms
    }
}

/// The status line's live region. Keep it mounted for the whole chat and pass `""` while no line
/// shows: a region that mounts together with its text may stay silent.
pub fn bot_status_announcer(state: &BotStatusAnnouncerState, p: &Pal, t: &Type) -> El {
    let announced = state.announced();
    el().key("bot-status-announcement")
        .role("status")
        .child(text(announced.to_owned()).key("bot-status-announcement-text").font(t.small).color(p.text))
}

// ---------------------------------------------------------------------------
// The shared second clock (`renderer/lib/second-clock.ts`).

/// The one wakeup running labels share. A single timer per second while at least one reader is
/// subscribed; staggered readers join the existing timer; fixed previews never subscribe.
#[derive(Clone, Debug)]
pub struct SecondClock {
    now_ms: i64,
    snapshot: i64,
    listeners: Vec<u64>,
    timer_due_ms: Option<i64>,
    scheduled_count: u64,
    next_id: u64,
}

impl Default for SecondClock {
    fn default() -> Self {
        Self::new(0)
    }
}

impl SecondClock {
    pub fn new(now_ms: i64) -> Self {
        Self { now_ms, snapshot: now_ms, listeners: Vec::new(), timer_due_ms: None, scheduled_count: 0, next_id: 1 }
    }

    /// `getSnapshot`.
    pub fn get_snapshot(&self) -> i64 {
        self.snapshot
    }

    /// How many timer timeouts this clock has scheduled (the TS test's `scheduled`).
    pub fn scheduled_count(&self) -> u64 {
        self.scheduled_count
    }

    /// How many timers are pending right now (`pending.size` in the TS test).
    pub fn pending_timers(&self) -> usize {
        usize::from(self.timer_due_ms.is_some())
    }

    fn schedule(&mut self, now_ms: i64) {
        if self.listeners.is_empty() || self.timer_due_ms.is_some() {
            return;
        }
        let delay = 1_000 - now_ms.rem_euclid(1_000);
        self.timer_due_ms = Some(now_ms + delay);
        self.scheduled_count += 1;
    }

    /// `subscribe`: the first reader refreshes the snapshot after an idle period and schedules the
    /// second tick; later readers join the existing timer.
    pub fn subscribe(&mut self, now_ms: i64) -> u64 {
        self.now_ms = now_ms;
        if self.listeners.is_empty() {
            self.snapshot = now_ms;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.listeners.push(id);
        self.schedule(now_ms);
        id
    }

    /// Unsubscribes; the last reader cancels the timer.
    pub fn unsubscribe(&mut self, id: u64) {
        self.listeners.retain(|listener| *listener != id);
        if self.listeners.is_empty() && self.timer_due_ms.is_some() {
            self.timer_due_ms = None;
        }
    }

    /// Runs the timer if it is due at `now_ms`, refreshing the snapshot and rescheduling.
    pub fn advance_to(&mut self, now_ms: i64) -> bool {
        self.now_ms = now_ms;
        let Some(due) = self.timer_due_ms else { return false };
        if now_ms < due {
            return false;
        }
        self.timer_due_ms = None;
        self.snapshot = now_ms;
        self.schedule(now_ms);
        true
    }
}

/// `useNowSecond`: a reader's subscription and frozen/current value. While disabled it holds its
/// fixed value and does not keep the shared clock alive.
#[derive(Clone, Debug)]
pub struct NowSecond {
    enabled: bool,
    subscription: Option<u64>,
    now: i64,
}

impl NowSecond {
    /// Subscribes when `enabled`; otherwise holds `now_ms` without touching the clock.
    pub fn new(clock: &mut SecondClock, enabled: bool, now_ms: i64) -> Self {
        let subscription = enabled.then(|| clock.subscribe(now_ms));
        Self { enabled, subscription, now: if enabled { clock.get_snapshot() } else { now_ms } }
    }

    /// The current display time: the fixed preview time when given, else the clock's snapshot
    /// while subscribed.
    pub fn now(&self, clock: &SecondClock, fixed_now: Option<i64>) -> i64 {
        fixed_now.unwrap_or_else(|| if self.enabled { clock.get_snapshot() } else { self.now })
    }

    /// Reactives' `enabled` change: subscribing schedules the shared clock, unsubscribing cancels
    /// the timer when no reader remains.
    pub fn set_enabled(&mut self, clock: &mut SecondClock, enabled: bool, now_ms: i64) {
        if enabled == self.enabled {
            if enabled && self.subscription.is_none() {
                self.subscription = Some(clock.subscribe(now_ms));
            }
            return;
        }
        if !enabled && let Some(id) = self.subscription.take() {
            clock.unsubscribe(id);
        }
        self.enabled = enabled;
        if enabled {
            self.subscription = Some(clock.subscribe(now_ms));
            self.now = clock.get_snapshot();
        } else {
            self.now = now_ms;
        }
    }

    /// Effect cleanup on unmount: drops the subscription.
    pub fn unmount(&mut self, clock: &mut SecondClock) {
        if let Some(id) = self.subscription.take() {
            clock.unsubscribe(id);
        }
        self.enabled = false;
    }

    pub fn is_subscribed(&self) -> bool {
        self.subscription.is_some()
    }
}
