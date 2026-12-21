//! When a terminal's output wakes the app.
//!
//! A shell can print thousands of times a second and the app draws at most one frame per
//! refresh. [`Handoff`] is the slot between them: the first change after the app read the screen
//! wakes it, and further output waits for that read, which shows the newest screen anyway. When
//! the app is measurably behind (its reads trail the wakes by more than 18 ms), wakes for bulk
//! output are also spaced 16–33 ms apart, so it gets time to draw. Output within 150 ms of a
//! keystroke is that keystroke's echo and never waits.
//!
//! The state is a few atomics; neither side ever waits for the other.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aiden_core::Clock;

/// Output this soon after input is its echo and wakes the app at once.
const ECHO_WINDOW_US: u64 = 150_000;
/// Smoothed wake-to-read lag above which bulk output is paced: past one 60 Hz frame.
const PRESSURE_ENTER_US: u32 = 18_000;
/// Smoothed lag below which pacing ends.
const PRESSURE_EXIT_US: u32 = 12_000;
/// A read this long after its wake is the app coming back from idle, not a slow frame.
const MAX_LAG_SAMPLE_US: u64 = 250_000;
/// Bounds of the pause between paced wakes.
const MIN_PACE_US: u64 = 16_000;
const MAX_PACE_US: u64 = 33_000;
/// Fastest rate at which mouse moves go to a program (about 60 a second).
pub const MOUSE_MOVE_INTERVAL_MS: i64 = 16;

/// The app has read the newest screen: the next change wakes it.
const READ: u8 = 0;
/// The app was woken and has not read yet: more output needs no other wake.
const UNREAD: u8 = 1;
/// The screen changed and the wake for it is held back until the pause ends.
const WANTED: u8 = 2;

/// What the output side does after changing the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    /// Wake the app now.
    Wake,
    /// Call [`Handoff::release`] after this long; it says whether to wake then.
    Hold(Duration),
    /// A wake is already out or held: it covers this change.
    Covered,
}

/// The slot between one terminal's output and the app. Times are microseconds on one clock.
#[derive(Debug, Default)]
pub struct Handoff {
    state: AtomicU8,
    pressured: AtomicBool,
    /// Smoothed wake-to-read lag (each sample counts a quarter).
    lag_us: AtomicU32,
    /// The last wake.
    woke_us: AtomicU64,
    /// The last read.
    read_us: AtomicU64,
    /// Bulk output is an echo until this time.
    echo_until_us: AtomicU64,
}

impl Handoff {
    /// The user typed, pasted or clicked: the answer to it is not held back.
    pub fn note_input(&self, now_us: u64) {
        self.echo_until_us.store(now_us.saturating_add(ECHO_WINDOW_US), Ordering::Release);
    }

    /// The screen changed. Call it after the change is visible to a reader.
    pub fn claim(&self, now_us: u64) -> Claim {
        let pause = if now_us < self.echo_until_us.load(Ordering::Acquire) { 0 } else { self.pause_us(now_us) };
        let next = if pause == 0 { UNREAD } else { WANTED };
        match self.state.compare_exchange(READ, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) if pause > 0 => Claim::Hold(Duration::from_micros(pause)),
            Ok(_) => {
                self.woke_us.store(now_us, Ordering::Release);
                Claim::Wake
            }
            // An echo does not wait out the pause bulk output before it started.
            Err(WANTED) if pause == 0 && self.release(now_us) => Claim::Wake,
            Err(_) => Claim::Covered,
        }
    }

    /// A pause ended. True when its change is still unread: wake the app.
    pub fn release(&self, now_us: u64) -> bool {
        let held = self.state.compare_exchange(WANTED, UNREAD, Ordering::AcqRel, Ordering::Acquire).is_ok();
        if held {
            self.woke_us.store(now_us, Ordering::Release);
        }
        held
    }

    /// The app is about to read the screen. Call it before the read, so a change that lands
    /// between the two wakes the app again.
    pub fn read(&self, now_us: u64) {
        let previous = self.state.swap(READ, Ordering::AcqRel);
        let last_read = self.read_us.swap(now_us, Ordering::AcqRel);
        let woke = self.woke_us.load(Ordering::Acquire);
        let lag = now_us.saturating_sub(woke);
        // A wake from before the last read is one whose time the other side is still noting.
        if previous != UNREAD || woke < last_read || lag > MAX_LAG_SAMPLE_US {
            return;
        }
        let smoothed = (u64::from(self.lag_us.load(Ordering::Acquire)) * 3 + lag) / 4;
        let smoothed = u32::try_from(smoothed).unwrap_or(u32::MAX);
        self.lag_us.store(smoothed, Ordering::Release);
        if smoothed > PRESSURE_ENTER_US {
            self.pressured.store(true, Ordering::Release);
        } else if smoothed < PRESSURE_EXIT_US {
            self.pressured.store(false, Ordering::Release);
        }
    }

    /// How much longer bulk output waits before its wake.
    fn pause_us(&self, now_us: u64) -> u64 {
        if !self.pressured.load(Ordering::Acquire) {
            return 0;
        }
        // Three quarters of the lag: the wake lands shortly before the slow frame is done.
        let pace = (u64::from(self.lag_us.load(Ordering::Acquire)) * 3 / 4).clamp(MIN_PACE_US, MAX_PACE_US);
        let since = now_us.saturating_sub(self.woke_us.load(Ordering::Acquire));
        pace.saturating_sub(since)
    }
}

/// Wakes the app for one session through a [`Handoff`].
pub(crate) struct WakePacer {
    handoff: Arc<Handoff>,
    clock: Arc<dyn Clock>,
    on_wake: Arc<dyn Fn() + Send + Sync>,
    /// To the thread that waits out pauses, started by the first one. It ends with this sender.
    holds: OnceLock<Sender<Duration>>,
    /// Whether a [`Self::wake_at`] wake is pending.
    armed: Arc<AtomicBool>,
}

fn micros(clock: &dyn Clock) -> u64 {
    u64::try_from(clock.monotonic().as_micros()).unwrap_or(u64::MAX)
}

/// Waits until `clock` reaches `until`.
fn wait_until(clock: &dyn Clock, until: Duration) {
    while let Some(left) = until.checked_sub(clock.monotonic()).filter(|left| !left.is_zero()) {
        // `park_timeout` may return early.
        std::thread::park_timeout(left);
    }
}

impl WakePacer {
    pub(crate) fn new(clock: Arc<dyn Clock>, on_wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { handoff: Arc::default(), clock, on_wake, holds: OnceLock::new(), armed: Arc::default() }
    }

    /// Wakes the app whatever it has read: the shell ended, or its program changed.
    pub(crate) fn wake_now(&self) {
        (self.on_wake)();
    }

    /// Output reached the screen.
    pub(crate) fn output(&self) {
        match self.handoff.claim(micros(&*self.clock)) {
            Claim::Wake => self.wake_now(),
            Claim::Hold(pause) => {
                let held = self.holds.get_or_init(|| self.start_holding()).send(pause);
                // Without the thread nobody would end the pause.
                if held.is_err() && self.handoff.release(micros(&*self.clock)) {
                    self.wake_now();
                }
            }
            Claim::Covered => {}
        }
    }

    pub(crate) fn note_input(&self) {
        self.handoff.note_input(micros(&*self.clock));
    }

    pub(crate) fn read(&self) {
        self.handoff.read(micros(&*self.clock));
    }

    /// Wakes the app at `deadline`, following it as it moves, or at once when it is gone. A second
    /// call while one is pending does nothing.
    pub(crate) fn wake_at(&self, deadline: impl Fn() -> Option<i64> + Send + 'static) {
        if self.armed.swap(true, Ordering::SeqCst) {
            return;
        }
        let (armed, clock, on_wake) = (Arc::clone(&self.armed), Arc::clone(&self.clock), Arc::clone(&self.on_wake));
        drop(std::thread::Builder::new().name("aiden-terminal-sync".to_owned()).spawn(move || {
            while let Some(wait) = deadline().map(|at| at - clock.now_ms())
                && wait > 0
            {
                // `park_timeout` may return early; the loop reads the deadline again.
                std::thread::park_timeout(Duration::from_millis(u64::try_from(wait).unwrap_or(0) + 1));
            }
            armed.store(false, Ordering::SeqCst);
            on_wake();
        }));
    }

    fn start_holding(&self) -> Sender<Duration> {
        let (tx, rx) = channel::<Duration>();
        let (handoff, clock, on_wake) = (Arc::clone(&self.handoff), Arc::clone(&self.clock), Arc::clone(&self.on_wake));
        drop(std::thread::Builder::new().name("aiden-terminal-pace".to_owned()).spawn(move || {
            for pause in rx {
                wait_until(&*clock, clock.monotonic() + pause);
                if handoff.release(micros(&*clock)) {
                    on_wake();
                }
            }
        }));
        tx
    }
}

/// Caps the mouse moves sent to a program at one per [`MOUSE_MOVE_INTERVAL_MS`]. The newest move
/// inside the interval is kept and sent when it ends, so the program always learns where the
/// pointer stopped. Presses and releases do not go through here; send them after
/// [`Self::take_pending`], so moves and buttons stay in order.
#[derive(Clone, Debug, Default)]
pub struct MouseMoveCap {
    sent_ms: Option<i64>,
    pending: Option<Vec<u8>>,
}

impl MouseMoveCap {
    /// A move to report. Returns it when it may go out now.
    pub fn offer(&mut self, report: Vec<u8>, now_ms: i64) -> Option<Vec<u8>> {
        self.pending = Some(report);
        self.take_due(now_ms)
    }

    /// The kept move, once its interval ended.
    pub fn take_due(&mut self, now_ms: i64) -> Option<Vec<u8>> {
        if self.wake_in_ms(now_ms)? > 0 {
            return None;
        }
        self.sent_ms = Some(now_ms);
        self.pending.take()
    }

    /// The kept move, now: a button report is about to follow it.
    pub fn take_pending(&mut self) -> Option<Vec<u8>> {
        self.pending.take()
    }

    /// Milliseconds until the kept move is due, if there is one.
    pub fn wake_in_ms(&self, now_ms: i64) -> Option<i64> {
        self.pending.as_ref()?;
        Some(self.sent_ms.map_or(0, |sent| (sent + MOUSE_MOVE_INTERVAL_MS - now_ms).clamp(0, MOUSE_MOVE_INTERVAL_MS)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_core::SystemClock;
    use std::sync::Mutex;
    use std::sync::mpsc::RecvTimeoutError;

    /// Reads every wake `lag_us` late until pacing settles; returns the time it ends at.
    fn settle(slot: &Handoff, mut now: u64, lag_us: u64) -> u64 {
        for _ in 0..20 {
            now += 100_000;
            assert_eq!(slot.claim(now), Claim::Wake);
            now += lag_us;
            slot.read(now);
        }
        now
    }

    /// rust-only: a flood between two frames wakes the app once, and the first change after a
    /// read wakes it again.
    #[test]
    fn output_wakes_once_per_read() {
        let slot = Handoff::default();
        assert_eq!(slot.claim(1_000), Claim::Wake);
        for n in 0..1_000 {
            assert_eq!(slot.claim(1_001 + n), Claim::Covered);
        }
        slot.read(3_000);
        assert_eq!(slot.claim(3_001), Claim::Wake);
    }

    /// rust-only: an app that keeps up is never paced; one that trails by more than a frame is,
    /// and pacing ends once it keeps up again.
    #[test]
    fn only_a_lagging_reader_is_paced() {
        let slot = Handoff::default();
        let now = settle(&slot, 0, 17_000);
        assert_eq!(slot.claim(now + 1), Claim::Wake, "17 ms is within a frame");
        slot.read(now + 17_001);

        let now = settle(&slot, now + 20_000, 40_000);
        // The last wake was 40 ms ago, longer than any pause: this one goes out.
        assert_eq!(slot.claim(now), Claim::Wake);
        slot.read(now + 1_000);
        let Claim::Hold(pause) = slot.claim(now + 1_000) else { panic!("bulk output is paced") };
        assert!(pause <= Duration::from_micros(MAX_PACE_US) && pause >= Duration::from_micros(14_000), "{pause:?}");
        assert_eq!(slot.claim(now + 2_000), Claim::Covered);
        assert!(slot.release(now + 40_000), "the held change still needs its wake");
        slot.read(now + 41_000);
        assert!(!slot.release(now + 42_000), "nothing is held any more");

        let now = settle(&slot, now + 100_000, 1_000);
        assert_eq!(slot.claim(now), Claim::Wake);
        slot.read(now + 100);
        assert_eq!(slot.claim(now + 200), Claim::Wake, "pacing ended");
    }

    /// rust-only: a tab read long after its output says nothing about how fast frames are.
    #[test]
    fn coming_back_from_idle_is_not_lag() {
        let slot = Handoff::default();
        let now = settle(&slot, 0, 5_000_000);
        assert_eq!(slot.claim(now), Claim::Wake);
        slot.read(now + 1);
        assert_eq!(slot.claim(now + 2), Claim::Wake);
    }

    /// rust-only: what a key press prints is shown at once under full pressure, also when bulk
    /// output before it is being held.
    #[test]
    fn a_keystrokes_echo_is_never_held() {
        let slot = Handoff::default();
        let now = settle(&slot, 0, 60_000);
        assert_eq!(slot.claim(now), Claim::Wake);
        slot.read(now + 1_000);
        assert!(matches!(slot.claim(now + 2_000), Claim::Hold(_)));
        slot.note_input(now + 3_000);
        assert_eq!(slot.claim(now + 4_000), Claim::Wake, "the echo ends the pause");
        slot.read(now + 5_000);
        assert_eq!(slot.claim(now + 6_000), Claim::Wake);
        slot.read(now + 152_000);
        assert_eq!(slot.claim(now + 152_999), Claim::Wake);
        slot.read(now + 153_000);
        assert!(matches!(slot.claim(now + 153_001), Claim::Hold(_)), "the echo window closed");
    }

    /// rust-only: with a slow reader on another thread, the last change of a burst is always read.
    #[test]
    fn the_last_change_of_a_burst_always_reaches_the_reader() {
        let screen = Arc::new(Mutex::new(0_u32));
        let (tx, rx) = channel();
        let clock = SystemClock::new();
        // The reader may be gone after the last change.
        let on_wake = Arc::new(move || tx.send(()).unwrap_or_default());
        let pacer = Arc::new(WakePacer::new(Arc::new(clock), on_wake));
        let writer = {
            let (screen, pacer) = (Arc::clone(&screen), Arc::clone(&pacer));
            std::thread::spawn(move || {
                for burst in 1..=20_u32 {
                    for n in 0..200 {
                        *screen.lock().expect("screen") = burst * 1_000 + n;
                        pacer.output();
                    }
                    wait_until(&clock, clock.monotonic() + Duration::from_millis(u64::from(burst % 4) * 9));
                }
            })
        };
        let (mut seen, mut wakes) = (0, 0);
        while seen != 20_199 {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(()) => {
                    wakes += 1;
                    // A slow frame, then the read.
                    wait_until(&clock, clock.monotonic() + Duration::from_millis(25));
                    pacer.read();
                    seen = *screen.lock().expect("screen");
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    panic!("no wake for the last change; the reader saw {seen}")
                }
            }
        }
        writer.join().expect("writer");
        assert!(wakes < 100, "4,000 changes took {wakes} wakes");
    }

    /// rust-only: mouse moves go out at most every 16 ms, and the last one always goes out.
    #[test]
    fn mouse_moves_are_capped_and_the_last_one_is_sent() {
        let mut cap = MouseMoveCap::default();
        let mut sent = Vec::new();
        for ms in 0..100_i64 {
            sent.extend(cap.offer(vec![ms as u8], ms).map(|report| (ms, report)));
        }
        let at: Vec<i64> = sent.iter().map(|(ms, _)| *ms).collect();
        assert_eq!(at, [0, 16, 32, 48, 64, 80, 96]);
        assert!(sent.iter().all(|(ms, report)| *report == [*ms as u8]), "each is the newest move");
        assert_eq!(cap.wake_in_ms(99), Some(13));
        assert_eq!(cap.take_due(111), None);
        assert_eq!(cap.take_due(112), Some(vec![99]));
        assert_eq!((cap.take_due(200), cap.wake_in_ms(200)), (None, None));
        // A button press sends the move before it first.
        assert_eq!(cap.offer(vec![1], 113), None);
        assert_eq!(cap.take_pending(), Some(vec![1]));
        assert_eq!(cap.wake_in_ms(114), None);
    }
}
