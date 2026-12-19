//! port-of: renderer/lib/slow-model-load.test.ts

use aiden_voice::local_speech::model_state::LocalSpeechModelLifecycle as State;
use aiden_voice::slow_model_load::SlowModelLoadNotice;

/// The test clock: advancing it runs the notice's timer.
#[derive(Default)]
struct Clock {
    now: u64,
    shown: u32,
    notice: SlowModelLoadNotice,
}

impl Clock {
    fn observe(&mut self, state: State) {
        self.notice.observe(&state, self.now);
    }
    fn advance(&mut self, ms: u64) {
        self.now += ms;
        self.shown += u32::from(self.notice.tick(self.now));
    }
}

/// ts: a warm load never shows the notice
#[test]
fn a_warm_load_never_shows_the_notice() {
    let mut c = Clock::default();
    c.observe(State::Loading);
    c.advance(1500);
    c.observe(State::Ready);
    c.advance(5000);
    assert_eq!(c.shown, 0);
}

/// ts: a slow load shows once after 2 s and an idle 'unloaded' does not end it
#[test]
fn a_slow_load_shows_once_after_2_s_and_an_idle_unloaded_does_not_end_it() {
    let mut c = Clock::default();
    c.observe(State::Loading);
    c.advance(1000);
    c.observe(State::Unloaded);
    c.advance(1500);
    assert_eq!(c.shown, 1);
    assert!(c.notice.shown());
    c.observe(State::Loading);
    c.advance(3000);
    assert_eq!(c.shown, 1);
}

/// ts: failure ends the wait without showing
#[test]
fn failure_ends_the_wait_without_showing() {
    let mut c = Clock::default();
    c.observe(State::Loading);
    c.observe(State::Failed("broken".into()));
    c.advance(5000);
    assert_eq!(c.shown, 0);
}

/// ts: disposing mid-load cancels the pending notice
#[test]
fn disposing_mid_load_cancels_the_pending_notice() {
    let mut c = Clock::default();
    c.observe(State::Loading);
    c.advance(1000);
    c.notice.dispose();
    c.advance(5000);
    assert_eq!(c.shown, 0);
    assert!(!c.notice.shown());
}
