//! Composer Live button state and rules (`renderer/components/composer-live-button.tsx`,
//! `renderer/lib/live-launcher.ts`).

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;

use aiden_live::live_session_bus::BoxFuture;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, HasPopup};

/// How long an empty draft waits before Send turns into Live.
pub const LIVE_SWAP_DELAY_MS: u64 = 400;
/// Presses this soon after the swap are ignored.
pub const LIVE_PRESS_GUARD_MS: u64 = 350;

/// Inputs that decide whether the composer offers Live.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveLaunchState {
    /// The draft is empty (no text, chips or attachments).
    pub draft_empty: bool,
    /// Live is offered here (platform supports it, gate on).
    pub live_offered: bool,
    /// The chat can start Live.
    pub can_use: bool,
    /// A session is already running.
    pub session_on: bool,
    /// A turn is running (Stop owns the slot).
    pub running: bool,
    /// Dictation is listening or opening the microphone.
    pub dictating: bool,
    /// Setup was completed once.
    pub needs_setup: bool,
    /// Current unix time in milliseconds.
    pub now_ms: u64,
    /// When the slot last changed to `live`.
    pub live_shown_at: u64,
}

impl LiveLaunchState {
    /// Whether Live should replace Send in the primary slot.
    #[must_use]
    pub const fn offers_live(&self) -> bool {
        self.draft_empty && self.live_offered && self.can_use && !self.session_on && !self.running && !self.dictating
    }

    /// The primary action: `stop`, `send`, `live`, or `send` while the swap delay runs.
    #[must_use]
    pub fn primary_action(&self) -> &'static str {
        if self.running {
            return "stop";
        }
        if !self.offers_live() {
            return "send";
        }
        if self.live_shown_at == 0 || self.now_ms.saturating_sub(self.live_shown_at) < LIVE_SWAP_DELAY_MS {
            return "send";
        }
        "live"
    }
}

/// The Live button's name: first use opens setup rather than starting.
#[must_use]
pub fn composer_live_label(needs_setup: bool) -> String {
    if needs_setup { "Set up Aiden Live".to_owned() } else { "Start Aiden Live".to_owned() }
}

/// A press of the composer's Live button; false when it lands in the swap guard.
///
/// `live_shown_at` must be when the button *appeared*, as [`LiveSlotSwap::shown_at`] records it.
/// A time from when Live was first wanted is [`LIVE_SWAP_DELAY_MS`] too early, and the guard then
/// never holds.
#[must_use]
pub fn press_composer_live(live_shown_at: u64, now_ms: u64) -> bool {
    !(live_shown_at > 0 && now_ms.saturating_sub(live_shown_at) < LIVE_PRESS_GUARD_MS)
}

/// `composerPrimaryAction`: what the composer's last button shows (Live or Send).
#[must_use]
pub const fn composer_primary_action(
    live_offered: bool,
    live_session_active: bool,
    draft_has_content: bool,
    running: bool,
    dictating: bool,
) -> &'static str {
    if !live_offered || live_session_active {
        return "send";
    }
    if running || dictating || draft_has_content {
        return "send";
    }
    "live"
}

/// Which action the settled primary slot shows (`useSettledPrimaryAction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotAction {
    /// Send or Stop.
    Send,
    /// Aiden Live.
    Live,
}

/// The settled primary action with its swap delay (`useSettledPrimaryAction`).
///
/// A composer that mounts with Live already offered still starts on Send and reaches Live
/// through the same 400 ms delay, so the press guard always applies. Send wins at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveSlotSwap {
    /// What the inputs want now.
    pub wanted: SlotAction,
    /// What the slot shows (settled action).
    pub action: SlotAction,
    /// When the slot last changed to Live.
    pub shown_at: u64,
    /// When the swap timer is due, while waiting for Live.
    pub timer_due_at: Option<u64>,
}

impl Default for LiveSlotSwap {
    fn default() -> Self {
        Self { wanted: SlotAction::Send, action: SlotAction::Send, shown_at: 0, timer_due_at: None }
    }
}

impl LiveSlotSwap {
    /// Creates a fresh composer slot (always starts on Send).
    pub fn new() -> Self {
        Self::default()
    }

    /// Inputs changed: Send lands at once; Live waits for the swap delay through the timer.
    /// Returns true when a swap timer should be scheduled.
    pub fn update(&mut self, wanted: SlotAction, now_ms: u64) -> bool {
        self.wanted = wanted;
        if wanted == SlotAction::Send {
            self.timer_due_at = None;
            if self.action != SlotAction::Send {
                self.action = SlotAction::Send;
                self.shown_at = now_ms;
            }
            return false;
        }
        if self.action == SlotAction::Live {
            self.timer_due_at = None;
            return false;
        }
        if self.timer_due_at.is_none() {
            self.timer_due_at = Some(now_ms + LIVE_SWAP_DELAY_MS);
            return true;
        }
        false
    }

    /// Fires the swap timer if due; returns true when the slot became Live.
    pub fn fire_timer(&mut self, now_ms: u64) -> bool {
        let Some(due) = self.timer_due_at else { return false };
        if now_ms < due {
            return false;
        }
        self.timer_due_at = None;
        if self.wanted == SlotAction::Live && self.action != SlotAction::Live {
            self.action = SlotAction::Live;
            self.shown_at = now_ms;
            true
        } else {
            false
        }
    }

    /// The action shown this render: Send wins in the same render even before the effect runs.
    #[must_use]
    pub fn shown(&self) -> SlotAction {
        if self.wanted == SlotAction::Send && self.action == SlotAction::Live { SlotAction::Send } else { self.action }
    }

    /// Whether a press is in the guard right after the slot became Live.
    #[must_use]
    pub fn guarded(&self, now_ms: u64) -> bool {
        self.shown() == SlotAction::Live && now_ms.saturating_sub(self.shown_at) < LIVE_PRESS_GUARD_MS
    }

    /// A press of the composer's Live button through the launcher.
    pub fn press_live(&self, now_ms: u64, launcher: &LiveLauncher) -> bool {
        if self.shown() != SlotAction::Live || self.guarded(now_ms) {
            return false;
        }
        launcher.launch()
    }
}

/// The state the dock publishes to the composer launcher (`LiveLaunchState` in
/// `live-launcher.ts`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveLauncherState {
    /// The composer may offer Live.
    pub offered: bool,
    /// A session is connecting, running or closing.
    pub session_active: bool,
    /// The first press opens setup instead of starting a session.
    pub needs_setup: bool,
}

/// `LIVE_LAUNCH_IDLE`.
pub const LIVE_LAUNCH_IDLE: LiveLauncherState =
    LiveLauncherState { offered: false, session_active: false, needs_setup: false };

/// The dock's launch action.
pub type LiveLaunchCallback = Arc<dyn Fn() + Send + Sync>;
/// A listener told when the launch state changes.
pub type LiveLaunchListener = Arc<dyn Fn() + Send + Sync>;
/// A capture that lets go of the microphone before Live starts (`onBeforeStart`).
pub type LiveBeforeStartCallback = Arc<dyn Fn() -> BoxFuture<()> + Send + Sync>;

struct LauncherInner {
    state: LiveLauncherState,
    launcher: Option<LiveLaunchCallback>,
    listeners: Vec<(u64, LiveLaunchListener)>,
    before_start: Vec<(u64, LiveBeforeStartCallback)>,
    next_id: u64,
}

impl Default for LauncherInner {
    fn default() -> Self {
        Self { state: LIVE_LAUNCH_IDLE, launcher: None, listeners: Vec::new(), before_start: Vec::new(), next_id: 0 }
    }
}

/// The composer's Live entry point (`LiveLauncherStore`): the dock publishes whether Live is
/// offered and how to start it; every entry point goes through one path.
#[derive(Clone, Default)]
pub struct LiveLauncher {
    inner: Arc<Mutex<LauncherInner>>,
}

impl fmt::Debug for LiveLauncher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveLauncher").field("state", &self.get()).finish()
    }
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl LiveLauncher {
    /// Creates an idle launcher.
    pub fn new() -> Self {
        Self::default()
    }

    /// The published state (`get`).
    pub fn get(&self) -> LiveLauncherState {
        locked(&self.inner).state
    }

    /// Subscribes to changes; returns a listener id.
    pub fn subscribe(&self, listener: impl Fn() + Send + Sync + 'static) -> u64 {
        let mut inner = locked(&self.inner);
        inner.next_id += 1;
        let id = inner.next_id;
        inner.listeners.push((id, Arc::new(listener)));
        id
    }

    /// Removes a listener.
    pub fn unsubscribe(&self, id: u64) {
        locked(&self.inner).listeners.retain(|(listener, _)| *listener != id);
    }

    /// Publishes the dock's state and launch action; `None` withdraws Live.
    pub fn publish(&self, state: LiveLauncherState, launch: Option<LiveLaunchCallback>) {
        let listeners: Vec<LiveLaunchListener> = {
            let mut inner = locked(&self.inner);
            let next = if launch.is_some() { state } else { LIVE_LAUNCH_IDLE };
            inner.launcher = launch;
            if next == inner.state {
                return;
            }
            inner.state = next;
            inner.listeners.iter().map(|(_, listener)| Arc::clone(listener)).collect()
        };
        for listener in listeners {
            listener();
        }
    }

    /// A press of the composer's Live button; false when Live is not offered.
    pub fn launch(&self) -> bool {
        let launcher = {
            let inner = locked(&self.inner);
            if !inner.state.offered || inner.state.session_active {
                return false;
            }
            inner.launcher.clone()
        };
        let Some(launcher) = launcher else { return false };
        launcher();
        true
    }

    /// Registers a capture that must let go of the microphone before Live starts; returns its id.
    pub fn on_before_start(&self, callback: impl Fn() -> BoxFuture<()> + Send + Sync + 'static) -> u64 {
        let mut inner = locked(&self.inner);
        inner.next_id += 1;
        let id = inner.next_id;
        inner.before_start.push((id, Arc::new(callback)));
        id
    }

    /// Removes a before-start capture.
    pub fn remove_before_start(&self, id: u64) {
        locked(&self.inner).before_start.retain(|(current, _)| *current != id);
    }

    /// Called before setup opens or Live starts: asks every capture to let go at once, then
    /// resolves when the last one has. A slow capture never delays asking the others.
    #[must_use = "Live may take the microphone only once this resolves"]
    pub fn prepare_start(&self) -> BoxFuture<()> {
        let callbacks: Vec<LiveBeforeStartCallback> = {
            let inner = locked(&self.inner);
            inner.before_start.iter().map(|(_, callback)| Arc::clone(callback)).collect()
        };
        let mut waiting: Vec<BoxFuture<()>> = callbacks.iter().map(|callback| callback()).collect();
        Box::pin(std::future::poll_fn(move |cx| {
            waiting.retain_mut(|capture| capture.as_mut().poll(cx).is_pending());
            if waiting.is_empty() { Poll::Ready(()) } else { Poll::Pending }
        }))
    }
}

/// Whether composer dictation can start while Live is active (never at once).
#[must_use]
pub const fn composer_dictation_enabled(live_session_active: bool) -> bool {
    !live_session_active
}

/// Whether a draft has content for the composer's primary slot: spaces alone are still empty.
#[must_use]
pub fn composer_draft_has_content(text: &str) -> bool {
    !text.trim().is_empty()
}

/// Renders the composer Live button in the primary slot.
pub fn composer_live_button<S: 'static>(
    state: &LiveLaunchState,
    on_press: impl Fn(&mut S, &mut rune::Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let label = if state.needs_setup {
        composer_live_label(true)
    } else if state.session_on {
        "Aiden Live is on".to_owned()
    } else {
        composer_live_label(false)
    };
    let accessible = label.clone();
    let needs_setup = state.needs_setup;
    // React `composer.tsx:3958`: solid inverted fill tells voice apart from the accent Send it
    // replaces (`bg-primary text-background hover:bg-primary/85 active:bg-primary/75`).
    let mut button = Button::new("composer-live-button", label)
        .variant(Variant::Filled)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::AUDIO_LINES)
        .icon_only()
        .tint(p.background)
        .on_press(on_press)
        .build(p, t)
        .fill(p.text)
        .hover_fill(p.text.alpha(p.text.a * 0.85))
        .press_fill(p.text.alpha(p.text.a * 0.75))
        .focus_fill(p.text.alpha(p.text.a * 0.85))
        .label(accessible.clone())
        .press_on_return()
        .help(accessible);
    if needs_setup {
        button = button.has_popup(HasPopup::Dialog);
    }
    button
}

/// Presses the composer's primary slot buttons emit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerSlotPress {
    /// Send the draft.
    Send,
    /// Stop the running turn.
    Stop,
    /// Start (or set up) Aiden Live.
    Live,
}

/// What the composer's primary slot shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerSlotView {
    /// The Send button.
    Send {
        /// Disabled when the draft is empty.
        disabled: bool,
    },
    /// The Stop generating button.
    Stop,
    /// The Aiden Live button.
    Live {
        /// First use opens setup.
        needs_setup: bool,
    },
}

impl ComposerSlotView {
    /// Builds the slot view from the production launch state and settled swap.
    #[must_use]
    pub fn from_state(state: &LiveLaunchState, swap: Option<&LiveSlotSwap>) -> Self {
        if state.running {
            return Self::Stop;
        }
        let live = match swap {
            Some(swap) => swap.shown() == SlotAction::Live,
            None => state.primary_action() == "live",
        };
        if live && state.offers_live() {
            Self::Live { needs_setup: state.needs_setup }
        } else {
            Self::Send { disabled: state.draft_empty }
        }
    }
}

/// Renders the composer's primary slot: Send / Stop generating / Aiden Live, matching
/// `composer.tsx`'s single-slot swap.
pub fn composer_slot_view<S: 'static>(
    slot: ComposerSlotView,
    on_press: impl Fn(&mut S, ComposerSlotPress) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    match slot {
        ComposerSlotView::Send { disabled } => {
            let cb = on_press.clone();
            Button::new("composer-send-button", "Send message")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::ARROW_UP)
                .icon_only()
                .disabled(disabled)
                .on_press(move |s: &mut S, _tx| cb(s, ComposerSlotPress::Send))
                .build(p, t)
                .label("Send message")
        }
        ComposerSlotView::Stop => {
            let cb = on_press.clone();
            Button::new("composer-stop-button", "Stop generating")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::SQUARE)
                .icon_only()
                .on_press(move |s: &mut S, _tx| cb(s, ComposerSlotPress::Stop))
                .build(p, t)
                .label("Stop generating")
        }
        ComposerSlotView::Live { needs_setup } => {
            let cb = on_press;
            let state = LiveLaunchState { needs_setup, ..LiveLaunchState::default() };
            composer_live_button(&state, move |s: &mut S, _tx| cb(s, ComposerSlotPress::Live), p, t)
        }
    }
}
