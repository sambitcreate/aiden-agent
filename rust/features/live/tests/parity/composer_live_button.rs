//! port-of: renderer/components/composer-live-button.test.tsx
//!
//! The composer here is a small host around the crate's own slot, swap timer, launcher and dock:
//! the draft is a real text field and time is the harness clock. The desktop composer still has
//! to be wired to them (Wave H2B), and the recorder behind the two dictation cases lives in the
//! desktop app, so those cases cover only the hand-off this crate owns.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_feature_live::composer_live_button::{
    ComposerSlotPress, ComposerSlotView, LIVE_LAUNCH_IDLE, LIVE_PRESS_GUARD_MS, LIVE_SWAP_DELAY_MS, LiveLaunchCallback,
    LiveLaunchState, LiveLauncher, LiveLauncherState, LiveSlotSwap, SlotAction, composer_dictation_enabled,
    composer_draft_has_content, composer_primary_action, composer_slot_view,
};
use aiden_feature_live::live_dock::{
    LiveCornerPill, LiveDock, LiveDockEffect, LiveDockInput, LiveStartGate, dictation_handoff, live_corner_pill,
    live_setup_start_button,
};
use aiden_live::live_session_bus::BoxFuture;
use aiden_rune_test::Harness;
use aiden_ui::components::field::{Focus, input_submitting};
use rune::{Cx, El, TextEdit, Tx, col};

use crate::{click_key, has_popup, is_disabled, test_look};

const READY: LiveLauncherState = LiveLauncherState { offered: true, session_active: false, needs_setup: false };

struct ComposerApp {
    draft: TextEdit,
    focused: bool,
    /// `offerLive`: this chat can use Live.
    offer: bool,
    running: bool,
    dictating: bool,
    launcher: LiveLauncher,
    swap: LiveSlotSwap,
    now_ms: u64,
    sent: Vec<String>,
}

impl ComposerApp {
    fn slot_state(&self) -> LiveLaunchState {
        let launch = self.launcher.get();
        LiveLaunchState {
            draft_empty: !composer_draft_has_content(&self.draft.text),
            live_offered: launch.offered,
            can_use: self.offer,
            session_on: launch.session_active,
            running: self.running,
            dictating: self.dictating,
            needs_setup: launch.needs_setup,
            ..Default::default()
        }
    }

    /// What the host does on every change and every timer.
    fn sync(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
        let state = self.slot_state();
        let wanted = composer_primary_action(
            state.can_use && state.live_offered,
            state.session_on,
            !state.draft_empty,
            state.running,
            state.dictating,
        );
        self.swap.update(if wanted == "live" { SlotAction::Live } else { SlotAction::Send }, now_ms);
        self.swap.fire_timer(now_ms);
    }

    fn send(&mut self) {
        if composer_draft_has_content(&self.draft.text) {
            self.sent.push(self.draft.text.clone());
        }
    }
}

fn composer_view(s: &ComposerApp, _cx: &mut Cx<ComposerApp>) -> El {
    let (p, t) = test_look();
    let field = input_submitting::<ComposerApp>(
        "composer-draft",
        "Message",
        &s.draft,
        |s| &mut s.draft,
        "Ask anything",
        (false, false),
        Focus { focused: s.focused, set: |s, on| s.focused = on },
        Some(|s, _tx| s.send()),
        &p,
        &t,
    );
    let slot = composer_slot_view(
        ComposerSlotView::from_state(&s.slot_state(), Some(&s.swap)),
        |s: &mut ComposerApp, press| match press {
            ComposerSlotPress::Send => s.send(),
            ComposerSlotPress::Stop => s.running = false,
            ComposerSlotPress::Live => {
                let _ = s.swap.press_live(s.now_ms, &s.launcher);
            }
        },
        &p,
        &t,
    );
    col().gap(8.0).child(field).child(slot)
}

/// A composer over a launcher in `state`; the counter is what the launcher really ran.
fn mount(state: LiveLauncherState, change: impl FnOnce(&mut ComposerApp)) -> (Harness<ComposerApp>, Arc<AtomicUsize>) {
    let launches = Arc::new(AtomicUsize::new(0));
    let launcher = LiveLauncher::new();
    let count = Arc::clone(&launches);
    launcher.publish(
        state,
        Some(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }) as LiveLaunchCallback),
    );
    let mut app = ComposerApp {
        draft: TextEdit::new(""),
        focused: false,
        offer: true,
        running: false,
        dictating: false,
        launcher,
        swap: LiveSlotSwap::new(),
        now_ms: 0,
        sent: Vec::new(),
    };
    change(&mut app);
    let mut h = Harness::mount(app, composer_view, (600.0, 200.0), true);
    sync(&mut h);
    (h, launches)
}

fn sync(h: &mut Harness<ComposerApp>) {
    let now = h.now_ms() as u64;
    h.update(|s, _| s.sync(now));
}

fn wait(h: &mut Harness<ComposerApp>, ms: u64) {
    h.advance(ms as f64);
    sync(h);
}

/// Replaces the draft by typing over it in the real field.
fn type_draft(h: &mut Harness<ComposerApp>, text: &str) {
    h.focus("composer-draft");
    h.press("mod+a");
    h.type_text(text);
    assert_eq!(h.state().draft.text, text);
}

fn live_button<S: 'static>(h: &Harness<S>) -> bool {
    h.by_role("button", "Start Aiden Live").is_some() || h.by_role("button", "Set up Aiden Live").is_some()
}

fn send_button<S: 'static>(h: &Harness<S>) -> bool {
    h.by_role("button", "Send message").is_some()
}

/// ts: an empty draft offers Live in Send's place; typing turns it back into Send at once
#[test]
fn an_empty_draft_offers_live_in_sends_place_typing_turns_it_back_into_send_at_once() {
    let (mut h, launches) = mount(READY, |_| {});
    let launched = || launches.load(Ordering::SeqCst);
    // Even a composer that mounts with Live already offered starts on Send.
    assert!(!live_button(&h), "a fresh composer never opens on Live under the pointer");
    assert!(send_button(&h));
    wait(&mut h, LIVE_SWAP_DELAY_MS - 50);
    assert!(!live_button(&h), "Live waits for the whole delay");
    wait(&mut h, 60);
    assert!(live_button(&h));
    assert!(!send_button(&h), "Live takes Send's place rather than sitting beside it");
    // The press guard covers the swap on mount too.
    click_key(&mut h, "composer-live-button");
    assert_eq!(launched(), 0);

    // Enter on an empty box never starts a voice session.
    wait(&mut h, LIVE_PRESS_GUARD_MS + 50);
    h.focus("composer-draft");
    h.press("Enter");
    assert_eq!(launched(), 0);

    // At once: the view follows the draft before the host has synced anything.
    type_draft(&mut h, "hi");
    assert!(!live_button(&h));
    assert!(send_button(&h));
    assert!(!is_disabled(&h, "composer-send-button"));
    sync(&mut h);

    // Spaces alone are still an empty draft, but Live waits before coming back.
    type_draft(&mut h, "   ");
    sync(&mut h);
    assert!(send_button(&h), "clearing the draft keeps Send under the pointer for a moment");
    assert!(!live_button(&h));
    wait(&mut h, LIVE_SWAP_DELAY_MS + 10);
    assert!(live_button(&h));

    // A press that lands right as the button turns into Live was meant for Send.
    click_key(&mut h, "composer-live-button");
    assert_eq!(launched(), 0);
    wait(&mut h, LIVE_PRESS_GUARD_MS + 50);
    click_key(&mut h, "composer-live-button");
    assert_eq!(launched(), 1);
    assert!(h.state().sent.is_empty());
}

/// ts: first use names the setup step
#[test]
fn first_use_names_the_setup_step() {
    let (mut h, _) = mount(LiveLauncherState { needs_setup: true, ..READY }, |_| {});
    wait(&mut h, LIVE_SWAP_DELAY_MS + 10);
    assert!(h.by_role("button", "Set up Aiden Live").is_some());
    assert_eq!(has_popup(&h, "composer-live-button").as_deref(), Some("dialog"));
}

/// ts: Send stays when Live is not offered, the chat can't use it, or a session is already on
#[test]
fn send_stays_when_live_is_not_offered_the_chat_cant_use_it_or_a_session_is_already_on() {
    for (name, state, offer) in [
        ("Live off or hidden in Settings", LiveLauncherState { offered: false, ..READY }, true),
        ("a Bot, remote or design chat", READY, false),
        ("a Live session already running", LiveLauncherState { session_active: true, ..READY }, true),
    ] {
        let (mut h, _) = mount(state, |s| s.offer = offer);
        wait(&mut h, LIVE_SWAP_DELAY_MS + 100);
        assert!(!live_button(&h), "{name}");
        assert!(send_button(&h), "{name}");
        assert!(is_disabled(&h, "composer-send-button"), "{name}");
    }
}

/// ts: a running turn keeps Stop in that place, never Live
#[test]
fn a_running_turn_keeps_stop_in_that_place_never_live() {
    let (mut h, _) = mount(READY, |s| s.running = true);
    wait(&mut h, LIVE_SWAP_DELAY_MS + 100);
    assert!(!live_button(&h));
    assert!(h.by_role("button", "Stop generating").is_some());
}

/// Covers the slot and the hand-off only: the recorder and its transcription are the desktop's.
///
/// ts: dictation and Live never listen at once
#[tokio::test]
async fn dictation_and_live_never_listen_at_once() {
    let (mut h, _) = mount(READY, |s| s.dictating = true);
    wait(&mut h, LIVE_SWAP_DELAY_MS + 100);
    assert!(!live_button(&h), "a recording keeps Send in place");
    assert!(send_button(&h));

    // Starting Live from any entry point asks the recording to finish.
    let finished = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&finished);
    h.state().launcher.on_before_start(dictation_handoff(move || {
        count.fetch_add(1, Ordering::SeqCst);
    }));
    h.state().launcher.prepare_start().await;
    assert_eq!(finished.load(Ordering::SeqCst), 1);

    // The recording over, Live still waits out the swap delay.
    h.update(|s, _| s.dictating = false);
    sync(&mut h);
    assert!(!live_button(&h));
    wait(&mut h, LIVE_SWAP_DELAY_MS + 10);
    assert!(live_button(&h));

    // While Live has the microphone, dictation can't start.
    assert!(composer_dictation_enabled(h.state().launcher.get().session_active));
    h.state().launcher.publish(LiveLauncherState { session_active: true, ..READY }, Some(Arc::new(|| {})));
    assert!(!composer_dictation_enabled(h.state().launcher.get().session_active));
}

/// Covers the launcher's half: a capture with nothing to finish holds nobody up. Closing the late
/// microphone grant is the desktop recorder's job and is not covered here.
///
/// ts: a dictation still opening the microphone is cancelled before Live starts
#[test]
fn a_dictation_still_opening_the_microphone_is_cancelled_before_live_starts() {
    let launcher = LiveLauncher::new();
    let cancelled = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&cancelled);
    launcher.on_before_start(dictation_handoff(move || {
        count.fetch_add(1, Ordering::SeqCst);
    }));
    let mut preparing = launcher.prepare_start();
    assert_eq!(cancelled.load(Ordering::SeqCst), 1, "the capture is asked to let go before anything is awaited");
    assert!(poll_once(&mut preparing), "nothing was captured yet, so Live may go ahead");
}

/// Polls `work` once; true when it finished.
fn poll_once(work: &mut BoxFuture<()>) -> bool {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    work.as_mut().poll(&mut cx).is_ready()
}

/// The dock as the window hosts it: what the launcher runs is [`LiveDock::press`] followed by
/// [`LiveDock::run_handoff`], with the returned work kept for the test to drive.
#[derive(Clone, Default)]
struct DockHost {
    launcher: LiveLauncher,
    dock: LiveDock,
    gate: LiveStartGate,
    setup_opened: Arc<AtomicUsize>,
    started: Arc<AtomicUsize>,
    opened: Arc<Mutex<Vec<&'static str>>>,
    work: Arc<Mutex<Vec<BoxFuture<()>>>>,
}

impl DockHost {
    fn show(&self, input: &LiveDockInput) {
        let (host, pressed) = (self.clone(), input.clone());
        input.publish(&self.launcher, Arc::new(move || host.press(&pressed)));
    }

    fn press(&self, input: &LiveDockInput) {
        let effect = self.dock.press(input, false);
        if let LiveDockEffect::OpenSettings(section) = effect {
            self.opened.lock().unwrap().push(section);
        }
        let work = LiveDock::run_handoff(
            effect,
            &self.launcher,
            &self.gate,
            || {
                self.setup_opened.fetch_add(1, Ordering::SeqCst);
            },
            self.start(),
        );
        self.work.lock().unwrap().extend(work);
    }

    fn start(&self) -> impl FnOnce() -> BoxFuture<()> + Send + 'static {
        let started = Arc::clone(&self.started);
        move || {
            Box::pin(async move {
                started.fetch_add(1, Ordering::SeqCst);
            })
        }
    }

    /// Lets every pending piece of work run as far as it can.
    fn drive(&self) {
        self.work.lock().unwrap().retain_mut(|work| !poll_once(work));
    }

    fn started(&self) -> usize {
        self.started.load(Ordering::SeqCst)
    }

    /// Registers a capture that holds the microphone until the returned sender fires.
    fn hold_microphone(&self) -> tokio::sync::oneshot::Sender<()> {
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let held = Mutex::new(Some(held));
        self.launcher.on_before_start(move || {
            let held = held.lock().unwrap().take();
            Box::pin(async move {
                if let Some(held) = held {
                    let _ = held.await;
                }
            })
        });
        release
    }
}

fn offered_dock() -> LiveDockInput {
    LiveDockInput { visible: true, enabled: true, button_visible: true, host_supported: true, ..Default::default() }
}

/// ts: the dock offers Live to the composer only where it can start, and a press opens setup first
#[test]
fn the_dock_offers_live_to_the_composer_only_where_it_can_start_and_a_press_opens_setup_first() {
    let host = DockHost::default();
    host.show(&LiveDockInput { button_visible: false, ..offered_dock() });
    assert!(!host.launcher.get().offered, "the Settings switch off keeps plain Send");
    assert!(!host.launcher.launch(), "a withdrawn Live can't be launched");

    host.show(&LiveDockInput { host_supported: false, ..offered_dock() });
    assert!(!host.launcher.get().offered, "no Live button where Live can't start");

    host.show(&offered_dock());
    assert_eq!(host.launcher.get(), LiveLauncherState { offered: true, session_active: false, needs_setup: true });
    let dictation_stopped = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&dictation_stopped);
    host.launcher.on_before_start(dictation_handoff(move || {
        count.fetch_add(1, Ordering::SeqCst);
    }));
    assert!(host.launcher.launch());
    host.drive();
    assert_eq!(host.setup_opened.load(Ordering::SeqCst), 1, "the first press opens setup rather than starting");
    assert_eq!(host.started(), 0);
    assert_eq!(dictation_stopped.load(Ordering::SeqCst), 1, "dictation lets go of the microphone first");
}

/// ts: once set up, a press starts Live only after dictation has let go of the microphone
#[test]
fn once_set_up_a_press_starts_live_only_after_dictation_has_let_go_of_the_microphone() {
    let host = DockHost::default();
    host.show(&LiveDockInput { setup_completed: true, setup_complete: true, ..offered_dock() });
    assert!(!host.launcher.get().needs_setup);
    let release = host.hold_microphone();
    assert!(host.launcher.launch());
    host.drive();
    assert_eq!(host.started(), 0, "Live waits while the microphone is still held");
    release.send(()).unwrap();
    host.drive();
    assert_eq!(host.started(), 1);
    assert_eq!(host.setup_opened.load(Ordering::SeqCst), 0);
}

/// ts: setup's Start Live waits for dictation to let go of the microphone, and starts once however often it is pressed
#[test]
fn setups_start_live_waits_for_dictation_to_let_go_of_the_microphone_and_starts_once_however_often_it_is_pressed() {
    fn view(_: &DockHost, _cx: &mut Cx<DockHost>) -> El {
        let (p, t) = test_look();
        live_setup_start_button(
            |s: &mut DockHost, _tx: &mut Tx| {
                let work = s.gate.start_after_handoff(&s.launcher, s.start());
                s.work.lock().unwrap().extend(work);
            },
            &p,
            &t,
        )
    }
    let host = DockHost::default();
    let release = host.hold_microphone();
    let handoffs = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&handoffs);
    host.launcher.on_before_start(dictation_handoff(move || {
        count.fetch_add(1, Ordering::SeqCst);
    }));
    let mut h = Harness::mount(host.clone(), view, (500.0, 200.0), true);
    let confirm = h.by_role("button", "Start Live").expect("setup's Start Live");
    h.click_node(&confirm);
    host.drive();
    h.click_node(&confirm);
    host.drive();
    assert_eq!(host.started(), 0, "Live waits while the microphone is still held");
    assert_eq!(handoffs.load(Ordering::SeqCst), 1, "a second press while waiting is the same attempt");
    release.send(()).unwrap();
    host.drive();
    assert_eq!(host.started(), 1);
    assert!(!host.gate.is_pending(), "the next press is a new attempt");
}

/// ts: AssistantDock offers Live in the send button on Linux without Computer Use, and hides it when geminiLive is off
#[test]
fn assistantdock_offers_live_in_the_send_button_on_linux_without_computer_use_and_hides_it_when_geminilive_is_off() {
    // No Google key yet: Live is unavailable, yet still offered so setup can explain it.
    let host = DockHost::default();
    host.show(&LiveDockInput { available: false, ..offered_dock() });
    assert!(host.launcher.get().offered);
    host.show(&LiveDockInput { host_supported: false, available: false, ..offered_dock() });
    assert_eq!(host.launcher.get(), LIVE_LAUNCH_IDLE);
}

/// ts: after setup, a press with missing microphone readiness opens Aiden Live settings rather than Computer Use
#[test]
fn after_setup_a_press_with_missing_microphone_readiness_opens_aiden_live_settings_rather_than_computer_use() {
    let host = DockHost::default();
    host.show(&LiveDockInput { setup_completed: true, setup_complete: false, available: true, ..offered_dock() });
    assert!(host.launcher.launch());
    assert_eq!(*host.opened.lock().unwrap(), vec!["geminiLive"]);
    assert_eq!(host.started(), 0);
}

// ---- Rust-only: the corner pill's press and name --------------------------------------------

#[test]
fn the_corner_pill_names_its_action_and_waits_while_live_is_stopping() {
    struct PillApp {
        pill: LiveCornerPill,
        presses: usize,
    }
    fn view(s: &PillApp, _cx: &mut Cx<PillApp>) -> El {
        let (p, t) = test_look();
        live_corner_pill(&s.pill, |s: &mut PillApp, _tx| s.presses += 1, &p, &t)
    }
    let pill = LiveCornerPill::default();
    let mut h = Harness::mount(PillApp { pill, presses: 0 }, view, (500.0, 200.0), true);
    let name = |h: &Harness<PillApp>| h.by_key("live-corner-trigger").unwrap().name().unwrap().to_owned();
    assert_eq!(name(&h), "Set up Aiden Live");
    click_key(&mut h, "live-corner-trigger");
    assert_eq!(h.state().presses, 1);
    h.update(|s, _| s.pill.setup_completed = true);
    assert_eq!(name(&h), "Start Aiden Live");
    h.update(|s, _| {
        s.pill.active = true;
        s.pill.stop_revealed = true;
    });
    assert_eq!(name(&h), "Stop Aiden Live");
    h.update(|s, _| s.pill.closing = true);
    assert!(is_disabled(&h, "live-corner-trigger"));
    let _ = h.click("live-corner-trigger");
    assert_eq!(h.state().presses, 1, "a closing session takes no more presses");
}
