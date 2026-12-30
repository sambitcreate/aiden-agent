//! Aiden's window-level Live dock rules (`renderer/components/assistant/assistant-dock.tsx`,
//! `renderer/lib/live-launcher.ts`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_live::live_session_bus::BoxFuture;
use aiden_ui::ShapeExt;
use rune::{El, Tx};

use crate::composer_live_button::{LiveLaunchCallback, LiveLauncher, LiveLauncherState};
use crate::live_ribbon::{LIVE_RIBBON_END_KEY, LiveRibbonMark};

/// What a press of the dock's corner pill does (`liveDockClickAction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveDockClickAction {
    /// Nothing happens (closing or busy).
    None,
    /// Opens the setup dialog.
    Setup,
    /// Starts Live once set up.
    Start,
    /// Opens Aiden Live settings (missing readiness).
    Settings,
    /// Reveals the ribbon's Stop/End button on first press.
    RevealStop,
    /// Stops Live (the End button already has focus).
    Stop,
}

/// `liveDockClickAction`.
#[must_use]
pub fn live_dock_click_action(
    closing: bool,
    active: bool,
    busy: bool,
    setup_completed: bool,
    setup_complete: bool,
    stop_revealed: bool,
) -> LiveDockClickAction {
    if closing {
        return LiveDockClickAction::None;
    }
    if active {
        return if stop_revealed { LiveDockClickAction::Stop } else { LiveDockClickAction::RevealStop };
    }
    if busy {
        return LiveDockClickAction::None;
    }
    if !setup_completed {
        return LiveDockClickAction::Setup;
    }
    if setup_complete { LiveDockClickAction::Start } else { LiveDockClickAction::Settings }
}

/// `liveTriggerLabel`: the corner pill's visible label.
#[must_use]
pub fn live_dock_trigger_label(mark: LiveRibbonMark, closing: bool, stop_revealed: bool) -> String {
    if closing {
        return "Stopping…".to_owned();
    }
    if stop_revealed {
        return "Stop".to_owned();
    }
    match mark {
        LiveRibbonMark::Ready | LiveRibbonMark::Unavailable => "Live",
        LiveRibbonMark::Connecting => "Connecting…",
        LiveRibbonMark::Listening => "Listening",
        LiveRibbonMark::Thinking => "Thinking",
        LiveRibbonMark::Speaking => "Speaking",
        LiveRibbonMark::Acting => "Working",
        LiveRibbonMark::Error => "Disconnected",
    }
    .to_owned()
}

/// The Live snapshot and window capabilities that decide what the dock offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveDockInput {
    /// `live.visible`.
    pub visible: bool,
    /// Settings → Aiden Live switch.
    pub enabled: bool,
    /// Settings → Show Live in the send button.
    pub button_visible: bool,
    /// `capabilities.geminiLive`.
    pub host_supported: bool,
    /// A session is active.
    pub active: bool,
    /// A session is connecting/stopping.
    pub busy: bool,
    /// `live.state === "closing"`.
    pub closing: bool,
    /// The stored `aiden.live.setup-complete` flag.
    pub setup_completed: bool,
    /// `live.setupComplete`.
    pub setup_complete: bool,
    /// `live.available`.
    pub available: bool,
    /// The ribbon currently shows its End button.
    pub ribbon_end_present: bool,
    /// The ribbon's End button is disabled (`live.busy`).
    pub ribbon_end_disabled: bool,
}

impl LiveDockInput {
    /// `sessionActive = live.active || live.busy || closing`.
    #[must_use]
    pub fn session_active(&self) -> bool {
        self.active || self.busy || self.closing
    }

    /// `offered = live.visible && enabled && buttonVisible && hostSupported`.
    #[must_use]
    pub fn offered(&self) -> bool {
        self.visible && self.enabled && self.button_visible && self.host_supported
    }

    /// What the dock publishes to the composer launcher.
    #[must_use]
    pub fn launcher_state(&self) -> LiveLauncherState {
        LiveLauncherState {
            offered: self.offered(),
            session_active: self.session_active(),
            needs_setup: !self.setup_completed,
        }
    }

    /// Publishes the offer and what a press runs to the composer launcher; withdraws Live where
    /// it can't be offered.
    pub fn publish(&self, launcher: &LiveLauncher, launch: LiveLaunchCallback) {
        launcher.publish(self.launcher_state(), self.offered().then_some(launch));
    }
}

/// Where the dock opens settings when readiness is missing.
#[must_use]
pub fn live_dock_settings_section(input: &LiveDockInput) -> &'static str {
    if input.available { "geminiLive" } else { "providers" }
}

/// Effects of pressing the corner pill or the `assistant.open` shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveDockEffect {
    /// Nothing to do.
    None,
    /// Focus moved to the ribbon's End button (first press).
    FocusEnd,
    /// End Live.
    Stop,
    /// Open the setup dialog.
    Setup,
    /// Start Live (through the microphone handoff).
    Start,
    /// Open a Settings section.
    OpenSettings(&'static str),
}

/// Whether the next press of the shortcut ends Live: armed when the first press put focus on the
/// ribbon's End button, disarmed when End loses focus, on Escape, and when the session ends. The
/// dock and the ribbon share it ([`crate::live_ribbon::LiveRibbonState::stop_arm`]).
#[derive(Clone, Debug, Default)]
pub struct LiveStopArm(Arc<AtomicBool>);

impl LiveStopArm {
    /// Whether Stop is armed.
    #[must_use]
    pub fn is_armed(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    /// Arms Stop: End has focus.
    pub fn arm(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    /// Disarms Stop.
    pub fn disarm(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The dock's press rules, shared by the `assistant.open` shortcut, the corner pill and the
/// composer's button (`openPanel`).
#[derive(Clone, Debug, Default)]
pub struct LiveDock {
    /// Whether Stop was revealed on the ribbon.
    pub stop_arm: LiveStopArm,
}

impl LiveDock {
    /// Creates the dock.
    pub fn new() -> Self {
        Self::default()
    }

    /// The session changed: a session that ended has no Stop to arm.
    pub fn sync(&self, input: &LiveDockInput) {
        if !input.active {
            self.stop_arm.disarm();
        }
    }

    /// Decides what a press does. `end_focused` says whether the ribbon's End button has focus:
    /// the first press asks for focus there ([`LiveDockEffect::FocusEnd`]) and only a second press
    /// while End still has it ends Live. With no End button on the ribbon (its answer buttons are
    /// showing) a press never ends Live.
    pub fn press(&self, input: &LiveDockInput, end_focused: bool) -> LiveDockEffect {
        if !input.visible || !input.enabled {
            return LiveDockEffect::None;
        }
        let end_ready = input.ribbon_end_present && !input.ribbon_end_disabled;
        let action = live_dock_click_action(
            input.closing,
            input.active,
            input.busy,
            input.setup_completed,
            input.setup_complete,
            self.stop_arm.is_armed(),
        );
        match action {
            LiveDockClickAction::None => LiveDockEffect::None,
            LiveDockClickAction::Stop if end_ready && end_focused => LiveDockEffect::Stop,
            LiveDockClickAction::Stop | LiveDockClickAction::RevealStop => {
                self.stop_arm.disarm();
                if end_ready { LiveDockEffect::FocusEnd } else { LiveDockEffect::None }
            }
            LiveDockClickAction::Setup => LiveDockEffect::Setup,
            LiveDockClickAction::Start => LiveDockEffect::Start,
            LiveDockClickAction::Settings => LiveDockEffect::OpenSettings(live_dock_settings_section(input)),
        }
    }

    /// [`Self::press`] from a window event: reads End's focus, and on the first press moves focus
    /// there and arms Stop.
    pub fn handle_shortcut(&self, input: &LiveDockInput, tx: &mut Tx) -> LiveDockEffect {
        let end_focused = tx.focused().is_some_and(|key| {
            key == LIVE_RIBBON_END_KEY || key.strip_suffix(LIVE_RIBBON_END_KEY).is_some_and(|path| path.ends_with('/'))
        });
        let effect = self.press(input, end_focused);
        if effect == LiveDockEffect::FocusEnd {
            tx.focus(LIVE_RIBBON_END_KEY, tx.focus_visible());
            self.stop_arm.arm();
        }
        effect
    }

    /// Runs the microphone handoff a `Setup` or `Start` effect needs. `Setup` opens setup at once,
    /// since setup captures nothing until its own Start Live; `Start` waits for the handoff, once
    /// however often it is pressed. Returns the work the host drives to the end, if any.
    #[must_use = "the returned work must be driven, or Live never starts"]
    pub fn run_handoff(
        effect: LiveDockEffect,
        launcher: &LiveLauncher,
        gate: &LiveStartGate,
        open_setup: impl FnOnce(),
        start: impl FnOnce() -> BoxFuture<()> + Send + 'static,
    ) -> Option<BoxFuture<()>> {
        match effect {
            LiveDockEffect::Setup => {
                let handoff = launcher.prepare_start();
                open_setup();
                Some(handoff)
            }
            LiveDockEffect::Start => gate.start_after_handoff(launcher, start),
            _ => None,
        }
    }
}

/// One start attempt: asks for the microphone handoff, then starts Live; a press before that
/// start has finished is the same attempt.
#[derive(Clone, Default)]
pub struct LiveStartGate {
    pending: Arc<AtomicBool>,
}

/// Frees the gate when the attempt ends, including when the host drops it unfinished.
struct PendingStart(Arc<AtomicBool>);

impl Drop for PendingStart {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl LiveStartGate {
    /// Creates an idle gate.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether an attempt is running.
    pub fn is_pending(&self) -> bool {
        self.pending.load(Ordering::SeqCst)
    }

    /// Begins one start attempt: every capture is asked to let go now, and the returned work
    /// starts Live once they have. `None` when an attempt is already running.
    #[must_use = "the returned work must be driven, or Live never starts"]
    pub fn start_after_handoff(
        &self,
        launcher: &LiveLauncher,
        start: impl FnOnce() -> BoxFuture<()> + Send + 'static,
    ) -> Option<BoxFuture<()>> {
        if self.pending.swap(true, Ordering::SeqCst) {
            return None;
        }
        let pending = PendingStart(Arc::clone(&self.pending));
        let handoff = launcher.prepare_start();
        Some(Box::pin(async move {
            let _pending = pending;
            handoff.await;
            start().await;
        }))
    }
}

/// The setup dialog's "Start Live" button (the press waits for dictation to let go of the
/// microphone; the host runs [`LiveStartGate::start_after_handoff`] in its handler).
pub fn live_setup_start_button<S: 'static>(
    on_press: impl Fn(&mut S, &mut rune::Tx) + 'static,
    p: &aiden_ui::Pal,
    t: &aiden_ui::Type,
) -> El {
    use aiden_ui::components::button::{Button, Size, Variant};
    let mut button = Button::new("live-setup-start", "Start Live")
        .variant(Variant::Accent)
        .size(Size::Medium)
        .on_press(on_press)
        .build(p, t);
    button = button.press_on_return();
    button
}

/// What the corner pill shows (`AssistantDockPresentation`'s trigger).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiveCornerPill {
    /// The Live mark's state.
    pub mark: LiveRibbonMark,
    /// `live.state === "closing"`: the pill waits.
    pub closing: bool,
    /// A session is active.
    pub active: bool,
    /// Stop was revealed.
    pub stop_revealed: bool,
    /// Setup was completed once.
    pub setup_completed: bool,
    /// The setup dialog is open (`aria-expanded`).
    pub setup_open: bool,
    /// Microphone level, for the mark.
    pub level: f64,
    /// Reduce Motion holds the mark still.
    pub reduce_motion: bool,
    /// The clock the mark animates on, in seconds.
    pub time: f64,
}

/// `.aiden-live-trigger:active`'s scale.
pub const LIVE_PILL_PRESS_SCALE: f32 = 0.97;

/// The corner pill: the Live mark (or a stop square), a visible label, and an accessible name
/// that contains it ("Listening, Start Aiden Live" when the action names something else).
pub fn live_corner_pill<S: 'static>(
    pill: &LiveCornerPill,
    on_press: impl Fn(&mut S, &mut rune::Tx) + 'static,
    p: &aiden_ui::Pal,
    t: &aiden_ui::Type,
) -> El {
    use aiden_ui::activity_mark::{self, MarkProps};
    use aiden_ui::focus::FocusExt;
    use aiden_ui::pal::{css_mix, to_shadow};
    let showing_stop = pill.stop_revealed && pill.active;
    let label = live_dock_trigger_label(pill.mark, pill.closing, showing_stop);
    let action = if pill.active {
        if pill.stop_revealed { "Stop Aiden Live" } else { "Show Stop Aiden Live button" }
    } else if !pill.setup_completed {
        "Set up Aiden Live"
    } else {
        "Start Aiden Live"
    };
    let accessible = if action.to_lowercase().contains(&label.to_lowercase()) {
        action.to_owned()
    } else {
        format!("{label}, {action}")
    };
    // An error tints the surface and ink (`color-mix(support-red 10%, surface-background)`).
    let red = p.support[0].fill;
    let (fill, hover, ink, mark_ink) = match pill.mark {
        LiveRibbonMark::Error => {
            let fill = css_mix(red, p.background, 10.0);
            (fill, fill, red, red.alpha(red.a * 0.55))
        }
        LiveRibbonMark::Unavailable => (p.background, p.control, p.text2, p.accent.alpha(p.accent.a * 0.55)),
        _ => (p.background, p.control, if pill.closing { p.text2 } else { p.text }, p.accent),
    };
    let glyph = if showing_stop {
        rune::el().key("live-corner-stop-symbol").size(10.0, 10.0).radius(3.0).fill(p.text)
    } else {
        let (mark, active) = crate::live_session::aiden_live_mark(pill.mark);
        let props = MarkProps { mark, size: 20.0, active, level: Some(pill.level) };
        activity_mark::view(props, mark_ink, pill.reduce_motion, pill.time)
    };
    let glyph = rune::el().size(20.0, 20.0).items_center().justify_center().a11y_hidden().child(glyph);
    let mut trigger = rune::row()
        .key("live-corner-trigger")
        .role("button")
        .label(accessible.clone())
        .help(accessible)
        .expanded(pill.setup_open)
        .focusable(!pill.closing)
        .items_center()
        .gap(6.0)
        .h(32.0)
        .pl(8.0)
        .pr(12.0)
        .button_shape()
        .fill(fill)
        .hover_fill(hover)
        .focus_default(p)
        .child(glyph)
        .child(rune::text(label).font(t.semibold).color(ink).nowrap());
    for shadow in p.elevation.popover {
        trigger = trigger.box_shadow(to_shadow(shadow));
    }
    if pill.closing {
        return trigger.disabled(true);
    }
    // `.aiden-live-trigger`: the press gives way over `--motion-duration` and the hover fill eases
    // over `--motion-fast-duration`; neither moves under Reduce Motion.
    let motion = aiden_ui::Motion::new(pill.reduce_motion);
    if !pill.reduce_motion {
        trigger = trigger.press_scale(LIVE_PILL_PRESS_SCALE);
    }
    trigger =
        trigger.hover_motion(motion.popup_exit(), motion.popup_exit()).press_motion(motion.small(), motion.small());
    trigger.press_on_return().on_press(on_press)
}

/// A host-provided dictation stop callback that releases the microphone before Live starts
/// (`onBeforeStart`).
pub fn dictation_handoff(
    callback: impl Fn() + Send + Sync + 'static,
) -> impl Fn() -> BoxFuture<()> + Send + Sync + 'static {
    move || {
        callback();
        Box::pin(async {})
    }
}
