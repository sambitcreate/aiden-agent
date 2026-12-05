//! Application lifecycle: last-window rules, the lifecycle check that serializes close, reload,
//! quit and onboarding reset, the update-install intent (TS `main/application-lifecycle-core.ts`),
//! and the guarded [`CloseFlow`] machine.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aiden_core::{Clock, Platform};

/// TS `shouldQuitAfterAllWindowsClose`.
#[must_use]
pub fn should_quit_after_all_windows_close(platform: Platform, background_service_running: bool) -> bool {
    platform != Platform::MacOs && !background_service_running
}

/// TS `shouldReleaseAuxiliaryWindows`: only helper windows remain and closing should quit.
#[must_use]
pub fn should_release_auxiliary_windows(
    platform: Platform,
    background_service_running: bool,
    remaining_auxiliary: &[bool],
) -> bool {
    !remaining_auxiliary.is_empty()
        && remaining_auxiliary.iter().all(|auxiliary| *auxiliary)
        && should_quit_after_all_windows_close(platform, background_service_running)
}

/// A queued lifecycle action; an `Err` goes to the check's error handler.
pub type LifecycleAction = Box<dyn FnOnce() -> Result<(), String>>;

struct CheckInner {
    in_flight: Cell<bool>,
    pending: RefCell<Vec<LifecycleAction>>,
    on_error: Box<dyn Fn(String)>,
}

/// TS `LifecycleCheck`: a shared handle (clones share one check).
#[derive(Clone)]
pub struct LifecycleCheck(Rc<CheckInner>);

impl std::fmt::Debug for LifecycleCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LifecycleCheck").field("in_flight", &self.0.in_flight.get()).finish_non_exhaustive()
    }
}

impl LifecycleCheck {
    /// TS `createLifecycleCheck(onError)`.
    pub fn new(on_error: impl Fn(String) + 'static) -> Self {
        Self(Rc::new(CheckInner {
            in_flight: Cell::new(false),
            pending: RefCell::new(Vec::new()),
            on_error: Box::new(on_error),
        }))
    }

    /// True while a close, reload, quit or onboarding reset is being decided.
    #[must_use]
    pub fn in_flight(&self) -> bool {
        self.0.in_flight.get()
    }

    /// Claim the check; false when another lifecycle action holds it.
    pub fn try_begin(&self) -> bool {
        if self.0.in_flight.get() {
            return false;
        }
        self.0.in_flight.set(true);
        true
    }

    /// Run `action` once the check is released, not before.
    pub fn after_release(&self, action: impl FnOnce() -> Result<(), String> + 'static) {
        self.0.pending.borrow_mut().push(Box::new(action));
    }

    /// Release the check, then run the queued actions (errors go to `on_error`).
    pub fn release(&self) {
        self.0.in_flight.set(false);
        let actions = std::mem::take(&mut *self.0.pending.borrow_mut());
        for action in actions {
            if let Err(error) = action() {
                (self.0.on_error)(error);
            }
        }
    }
}

/// TS `whenLifecycleCheckFree`: run `action` once no lifecycle action holds the check.
pub fn when_lifecycle_check_free(check: &LifecycleCheck, action: impl FnOnce() + 'static) {
    if check.in_flight() {
        let again = check.clone();
        check.after_release(move || {
            when_lifecycle_check_free(&again, action);
            Ok(())
        });
    } else {
        action();
    }
}

/// TS `UpdateInstallIntent`: an accepted install either installs as a quit completes or is
/// withdrawn, never left armed.
pub struct UpdateInstallIntent {
    armed: bool,
    retry_pending: bool,
    shutdown_started: Box<dyn Fn() -> bool>,
    on_withdrawn: Box<dyn FnMut()>,
}

impl std::fmt::Debug for UpdateInstallIntent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateInstallIntent")
            .field("armed", &self.armed)
            .field("retry_pending", &self.retry_pending)
            .finish_non_exhaustive()
    }
}

impl UpdateInstallIntent {
    /// TS `createUpdateInstallIntent`.
    pub fn new(shutdown_started: impl Fn() -> bool + 'static, on_withdrawn: impl FnMut() + 'static) -> Self {
        Self {
            armed: false,
            retry_pending: false,
            shutdown_started: Box::new(shutdown_started),
            on_withdrawn: Box::new(on_withdrawn),
        }
    }

    /// Whether an install is armed.
    #[must_use]
    pub const fn armed(&self) -> bool {
        self.armed
    }

    /// Arm the install.
    pub fn arm(&mut self) {
        self.armed = true;
    }

    /// A renderer veto interrupted the quit and scheduled its retry.
    pub fn retry_scheduled(&mut self) {
        self.retry_pending = true;
    }

    /// The retry began.
    pub fn retry_began(&mut self) {
        self.retry_pending = false;
    }

    /// The quit is off for good; ignored while a retry or a shutdown still carries it.
    pub fn withdraw(&mut self) {
        if !self.armed || self.retry_pending || (self.shutdown_started)() {
            return;
        }
        self.armed = false;
        (self.on_withdrawn)();
    }

    /// Hand the install to the quit that is completing.
    pub fn take(&mut self) -> bool {
        std::mem::replace(&mut self.armed, false)
    }
}

/// TS `settleUpdateInstallQuit`, given the settled result of the quit attempt: withdraw unless
/// the quit began.
pub fn settle_update_install_quit(quit: Result<bool, String>, withdraw: impl FnOnce(), on_error: impl FnOnce(String)) {
    let quitting = match quit {
        Ok(quitting) => quitting,
        Err(error) => {
            on_error(error);
            false
        }
    };
    if !quitting {
        withdraw();
    }
}

/// The budget for saving window and app state before a close completes.
pub const CLOSE_STATE_SAVE_BUDGET_MS: u64 = 2_000;

/// What closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseKind {
    /// The main window (title-bar X, `app:window:close`, ⌘W).
    Window,
    /// The app (⌘Q, menu Quit).
    Quit,
}

/// A guard's answer about whether closing may proceed (unsaved editor files, a git operation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardVerdict {
    /// Nothing to protect.
    Allow,
    /// Ask the person; answered with [`CloseEvent::Answer`].
    Ask(String),
}

/// A close guard hook (file editor, git), checked in order.
pub trait CloseGuard {
    /// A stable name for effects and logs.
    fn name(&self) -> &'static str;
    /// Whether closing would lose something.
    fn check(&self, kind: CloseKind) -> GuardVerdict;
}

/// [`CloseFlow`] states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseState {
    /// Nothing in progress.
    Idle,
    /// Waiting for the person's answer to guard `guard`.
    AwaitingAnswer {
        /// What closes.
        kind: CloseKind,
        /// Index of the guard that asked.
        guard: usize,
    },
    /// Saving state until it reports or the budget runs out.
    SavingState {
        /// What closes.
        kind: CloseKind,
        /// Monotonic deadline.
        deadline_ms: u64,
    },
    /// Done: the window is destroyed or the app quits.
    Finished(CloseKind),
}

/// [`CloseFlow`] events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseEvent {
    /// A close or quit was requested.
    Request(CloseKind),
    /// The person answered a guard prompt (`true` closes anyway).
    Answer(bool),
    /// State saving finished.
    StateSaved,
    /// Time passed (checks the save budget).
    Tick,
}

/// [`CloseFlow`] effects for the app to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseEffect {
    /// Show a guard's prompt.
    Ask {
        /// The guard.
        guard: &'static str,
        /// Its message.
        prompt: String,
    },
    /// Start saving window and app state.
    SaveState,
    /// Destroy the main window.
    DestroyWindow,
    /// Quit the app.
    Quit,
    /// The close was cancelled (the person kept the window).
    Cancelled,
    /// A request arrived while a close was already deciding; it was dropped.
    Ignored,
}

/// The guarded close and quit flow: guards in order, then a state save bounded by
/// [`CLOSE_STATE_SAVE_BUDGET_MS`], then destroy or quit. A quit upgrades a window close in
/// progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseFlow {
    state: CloseState,
}

impl Default for CloseFlow {
    fn default() -> Self {
        Self { state: CloseState::Idle }
    }
}

impl CloseFlow {
    /// An idle flow.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The current state.
    #[must_use]
    pub const fn state(&self) -> &CloseState {
        &self.state
    }

    fn check_from(
        &mut self,
        kind: CloseKind,
        start: usize,
        guards: &[&dyn CloseGuard],
        clock: &dyn Clock,
    ) -> Vec<CloseEffect> {
        for (index, guard) in guards.iter().enumerate().skip(start) {
            if let GuardVerdict::Ask(prompt) = guard.check(kind) {
                self.state = CloseState::AwaitingAnswer { kind, guard: index };
                return vec![CloseEffect::Ask { guard: guard.name(), prompt }];
            }
        }
        self.state = CloseState::SavingState {
            kind,
            deadline_ms: (clock.monotonic().as_millis() as u64) + CLOSE_STATE_SAVE_BUDGET_MS,
        };
        vec![CloseEffect::SaveState]
    }

    fn finish(&mut self, kind: CloseKind) -> Vec<CloseEffect> {
        self.state = CloseState::Finished(kind);
        vec![match kind {
            CloseKind::Window => CloseEffect::DestroyWindow,
            CloseKind::Quit => CloseEffect::Quit,
        }]
    }

    /// Advance the machine.
    pub fn step(&mut self, event: CloseEvent, guards: &[&dyn CloseGuard], clock: &dyn Clock) -> Vec<CloseEffect> {
        match (self.state.clone(), event) {
            (CloseState::Idle, CloseEvent::Request(kind)) => self.check_from(kind, 0, guards, clock),
            (CloseState::AwaitingAnswer { kind, guard }, CloseEvent::Answer(proceed)) => {
                if proceed {
                    self.check_from(kind, guard + 1, guards, clock)
                } else {
                    self.state = CloseState::Idle;
                    vec![CloseEffect::Cancelled]
                }
            }
            (CloseState::AwaitingAnswer { kind: CloseKind::Window, guard }, CloseEvent::Request(CloseKind::Quit)) => {
                self.state = CloseState::AwaitingAnswer { kind: CloseKind::Quit, guard };
                Vec::new()
            }
            (CloseState::SavingState { kind, .. }, CloseEvent::StateSaved) => self.finish(kind),
            (CloseState::SavingState { kind, deadline_ms }, CloseEvent::Tick) => {
                if (clock.monotonic().as_millis() as u64) >= deadline_ms { self.finish(kind) } else { Vec::new() }
            }
            (
                CloseState::SavingState { kind: CloseKind::Window, deadline_ms },
                CloseEvent::Request(CloseKind::Quit),
            ) => {
                self.state = CloseState::SavingState { kind: CloseKind::Quit, deadline_ms };
                Vec::new()
            }
            (CloseState::Finished(CloseKind::Window), CloseEvent::Request(kind)) => {
                // A new window (macOS keeps running) closes through a fresh flow.
                self.state = CloseState::Idle;
                self.step(CloseEvent::Request(kind), guards, clock)
            }
            (_, CloseEvent::Request(_)) => vec![CloseEffect::Ignored],
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use aiden_core::FakeClock;

    use super::*;

    struct Guard(&'static str, Option<&'static str>);

    impl CloseGuard for Guard {
        fn name(&self) -> &'static str {
            self.0
        }
        fn check(&self, _: CloseKind) -> GuardVerdict {
            self.1.map_or(GuardVerdict::Allow, |prompt| GuardVerdict::Ask(prompt.to_owned()))
        }
    }

    #[test]
    fn unguarded_close_saves_then_destroys() {
        let clock = FakeClock::new(0);
        let mut flow = CloseFlow::new();
        assert_eq!(flow.step(CloseEvent::Request(CloseKind::Window), &[], &clock), [CloseEffect::SaveState]);
        assert_eq!(flow.step(CloseEvent::StateSaved, &[], &clock), [CloseEffect::DestroyWindow]);
        assert_eq!(flow.state(), &CloseState::Finished(CloseKind::Window));
    }

    #[test]
    fn guards_ask_in_order_and_a_refusal_cancels() {
        let clock = FakeClock::new(0);
        let editor = Guard("editor", Some("Save changes to notes.md?"));
        let git = Guard("git", Some("A rebase is in progress."));
        let guards: [&dyn CloseGuard; 2] = [&editor, &git];
        let mut flow = CloseFlow::new();
        assert_eq!(
            flow.step(CloseEvent::Request(CloseKind::Quit), &guards, &clock),
            [CloseEffect::Ask { guard: "editor", prompt: "Save changes to notes.md?".into() }]
        );
        assert_eq!(
            flow.step(CloseEvent::Answer(true), &guards, &clock),
            [CloseEffect::Ask { guard: "git", prompt: "A rebase is in progress.".into() }]
        );
        assert_eq!(flow.step(CloseEvent::Answer(false), &guards, &clock), [CloseEffect::Cancelled]);
        assert_eq!(flow.state(), &CloseState::Idle);
    }

    #[test]
    fn state_save_is_bounded_by_the_budget() {
        let clock = FakeClock::new(0);
        let mut flow = CloseFlow::new();
        flow.step(CloseEvent::Request(CloseKind::Quit), &[], &clock);
        clock.advance(CLOSE_STATE_SAVE_BUDGET_MS - 1);
        assert!(flow.step(CloseEvent::Tick, &[], &clock).is_empty());
        clock.advance(1);
        assert_eq!(flow.step(CloseEvent::Tick, &[], &clock), [CloseEffect::Quit]);
    }

    #[test]
    fn quit_upgrades_a_window_close_and_repeats_are_ignored() {
        let clock = FakeClock::new(0);
        let editor = Guard("editor", Some("Unsaved"));
        let guards: [&dyn CloseGuard; 1] = [&editor];
        let mut flow = CloseFlow::new();
        flow.step(CloseEvent::Request(CloseKind::Window), &guards, &clock);
        assert_eq!(flow.step(CloseEvent::Request(CloseKind::Window), &guards, &clock), [CloseEffect::Ignored]);
        assert!(flow.step(CloseEvent::Request(CloseKind::Quit), &guards, &clock).is_empty());
        assert_eq!(flow.step(CloseEvent::Answer(true), &guards, &clock), [CloseEffect::SaveState]);
        assert_eq!(flow.step(CloseEvent::StateSaved, &guards, &clock), [CloseEffect::Quit]);
    }

    #[test]
    fn a_new_window_closes_through_a_fresh_flow() {
        let clock = FakeClock::new(0);
        let mut flow = CloseFlow::new();
        flow.step(CloseEvent::Request(CloseKind::Window), &[], &clock);
        flow.step(CloseEvent::StateSaved, &[], &clock);
        assert_eq!(flow.step(CloseEvent::Request(CloseKind::Window), &[], &clock), [CloseEffect::SaveState]);
    }
}
