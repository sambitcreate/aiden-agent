//! port-of: main/services/browser/pip-feed.test.ts
//!
//! The TS harness's `paint` returns a promise the test settles; here the feed's host records the
//! paint and `finish_paint` settles it (a rejected paint is settled the same way: the feed only
//! ignores the error and pumps). Timers are a list of `{ at, id }` advanced with a fake clock.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_browser::pip_feed::{PipFeed, PipFeedHost, PipSchedulingLease, PipSchedulingLeaseHost};

#[derive(Default)]
struct Host {
    now: AtomicI64,
    viewing: AtomicBool,
    timers: Mutex<Vec<(i64, u64)>>,
    next_timer: AtomicU64,
    painted: Mutex<Vec<String>>,
    acked: Mutex<Vec<u64>>,
    paints: AtomicU64,
}

impl PipFeedHost for Host {
    fn start_paint(&self, base64_jpeg: String) {
        self.painted.lock().unwrap().push(base64_jpeg);
        self.paints.fetch_add(1, Ordering::SeqCst);
    }
    fn ack(&self, session_id: u64) {
        self.acked.lock().unwrap().push(session_id);
    }
    fn viewing(&self) -> bool {
        self.viewing.load(Ordering::SeqCst)
    }
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
    fn set_timer(&self, ms: i64) -> u64 {
        let id = self.next_timer.fetch_add(1, Ordering::SeqCst);
        self.timers.lock().unwrap().push((self.now_ms() + ms, id));
        id
    }
    fn clear_timer(&self, timer_id: u64) {
        self.timers.lock().unwrap().retain(|(_, id)| *id != timer_id);
    }
}

struct Pip {
    feed: PipFeed<Host>,
    host: Arc<Host>,
}

impl Pip {
    fn painted(&self) -> Vec<String> {
        self.host.painted.lock().unwrap().clone()
    }
    fn acked(&self) -> Vec<u64> {
        self.host.acked.lock().unwrap().clone()
    }
    /// `finishPaint(error?)`: a paint must be in progress; resolved or rejected, the feed pumps.
    fn finish_paint(&self) {
        let pending = self.host.paints.load(Ordering::SeqCst);
        assert!(pending > 0, "a paint is in progress");
        self.host.paints.fetch_sub(1, Ordering::SeqCst);
        self.feed.finish_paint();
    }
    fn advance(&self, ms: i64) {
        let now = self.host.now.fetch_add(ms, Ordering::SeqCst) + ms;
        let due: Vec<(i64, u64)> = {
            let mut timers = self.host.timers.lock().unwrap();
            let due = timers.iter().copied().filter(|(at, _)| *at <= now).collect();
            timers.retain(|(at, _)| *at > now);
            due
        };
        for _ in due {
            self.feed.on_timer_fired();
        }
    }
    fn set_viewing(&self, next: bool) {
        self.host.viewing.store(next, Ordering::SeqCst);
    }
}

fn harness(viewing: bool) -> Pip {
    let host = Arc::new(Host { viewing: AtomicBool::new(viewing), ..Host::default() });
    Pip { feed: PipFeed::new(Arc::clone(&host), Some(250)), host }
}

fn strs(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

/// ts: a frame is acknowledged only after it has been painted
#[test]
fn a_frame_is_acknowledged_only_after_it_has_been_painted() {
    let pip = harness(true);
    pip.feed.push(Some("frame-1"), 1, true);
    assert_eq!(pip.painted(), strs(&["frame-1"]));
    assert_eq!(pip.acked(), Vec::<u64>::new(), "Chromium waits for the paint before sending more");
    pip.finish_paint();
    assert_eq!(pip.acked(), vec![1]);
}

/// ts: frames arriving faster than the paint rate collapse to the newest one
#[test]
fn frames_arriving_faster_than_the_paint_rate_collapse_to_the_newest_one() {
    let pip = harness(true);
    pip.feed.push(Some("frame-1"), 1, true);
    pip.finish_paint();
    pip.feed.push(Some("frame-2"), 2, true);
    pip.feed.push(Some("frame-3"), 3, true);
    pip.advance(100);
    assert_eq!(pip.painted(), strs(&["frame-1"]), "no repaint inside the interval");
    assert_eq!(pip.acked(), vec![1], "the waiting frames stay unacknowledged, pausing the encoder");
    pip.advance(150);
    assert_eq!(pip.painted(), strs(&["frame-1", "frame-3"]));
    pip.finish_paint();
    assert_eq!(pip.acked(), vec![1, 2, 3]);
}

/// ts: a hidden or minimized window paints nothing and stalls the screencast until it is shown
#[test]
fn a_hidden_or_minimized_window_paints_nothing_and_stalls_the_screencast_until_it_is_shown() {
    let pip = harness(false);
    pip.feed.push(Some("frame-1"), 1, true);
    pip.feed.push(Some("frame-2"), 2, true);
    pip.advance(1_000);
    assert_eq!(pip.painted(), Vec::<String>::new());
    assert_eq!(pip.acked(), Vec::<u64>::new());
    pip.set_viewing(true);
    pip.feed.resume();
    assert_eq!(pip.painted(), strs(&["frame-2"]), "showing the window paints the newest frame");
    pip.finish_paint();
    assert_eq!(pip.acked(), vec![1, 2]);
}

/// ts: a paint that fails still releases the screencast and the next frame paints
#[test]
fn a_paint_that_fails_still_releases_the_screencast_and_the_next_frame_paints() {
    let pip = harness(true);
    pip.feed.push(Some("frame-1"), 1, true);
    pip.finish_paint(); // rejected with "navigating"
    assert_eq!(pip.acked(), vec![1]);
    pip.advance(250);
    pip.feed.push(Some("frame-2"), 2, true);
    assert_eq!(pip.painted(), strs(&["frame-1", "frame-2"]));
}

/// ts: frames the recording already acknowledged are painted but never acknowledged again
#[test]
fn frames_the_recording_already_acknowledged_are_painted_but_never_acknowledged_again() {
    let pip = harness(true);
    pip.feed.push(Some("frame-1"), 1, false);
    pip.finish_paint();
    assert_eq!(pip.painted(), strs(&["frame-1"]));
    assert_eq!(pip.acked(), Vec::<u64>::new());
}

/// ts: a recording that starts takes back the frames the preview was holding
#[test]
fn a_recording_that_starts_takes_back_the_frames_the_preview_was_holding() {
    let pip = harness(false);
    pip.feed.push(Some("frame-1"), 1, true);
    pip.feed.release_acks();
    assert_eq!(pip.acked(), vec![1]);
}

/// ts: an oversized or empty frame is not painted, but is acknowledged
#[test]
fn an_oversized_or_empty_frame_is_not_painted_but_is_acknowledged() {
    let pip = harness(true);
    pip.feed.push(Some(""), 1, true);
    pip.feed.push(Some(&"x".repeat(8_000_001)), 2, true);
    assert_eq!(pip.painted(), Vec::<String>::new());
    assert_eq!(pip.acked(), vec![1, 2]);
}

/// ts: closing the preview acknowledges what it held and ignores later frames
#[test]
fn closing_the_preview_acknowledges_what_it_held_and_ignores_later_frames() {
    let pip = harness(false);
    pip.feed.push(Some("frame-1"), 1, true);
    pip.feed.dispose();
    assert_eq!(pip.acked(), vec![1]);
    pip.feed.push(Some("frame-2"), 2, true);
    pip.set_viewing(true);
    pip.feed.resume();
    assert_eq!(pip.painted(), Vec::<String>::new());
    assert_eq!(pip.acked(), vec![1, 2]);
}

/// A refcounted acquire whose release is idempotent (`let released = false`).
fn refcounted(counter: &Arc<AtomicI64>) -> Box<dyn FnOnce() + Send> {
    counter.fetch_add(1, Ordering::SeqCst);
    let counter = Arc::clone(counter);
    Box::new(move || {
        counter.fetch_sub(1, Ordering::SeqCst);
    })
}

#[derive(Default)]
struct LeaseHost {
    viewing: Arc<AtomicBool>,
    tab: Arc<AtomicI64>,
    host: Arc<AtomicI64>,
    fail_host: Arc<AtomicBool>,
    resumes: Arc<AtomicI64>,
    window_throttling: Arc<Mutex<Vec<bool>>>,
}

impl PipSchedulingLeaseHost for LeaseHost {
    fn is_viewing(&self) -> bool {
        self.viewing.load(Ordering::SeqCst)
    }
    fn acquire_tab(&self) -> Result<Box<dyn FnOnce() + Send>, String> {
        Ok(refcounted(&self.tab))
    }
    fn acquire_host(&self) -> Result<Box<dyn FnOnce() + Send>, String> {
        if self.fail_host.load(Ordering::SeqCst) {
            return Err("host attach failed".to_owned());
        }
        Ok(refcounted(&self.host))
    }
    fn set_window_background_throttling(&self, allowed: bool) {
        self.window_throttling.lock().unwrap().push(allowed);
    }
    fn on_resume(&self) {
        self.resumes.fetch_add(1, Ordering::SeqCst);
    }
}

fn shared(host: &LeaseHost) -> LeaseHost {
    LeaseHost {
        viewing: Arc::clone(&host.viewing),
        tab: Arc::clone(&host.tab),
        host: Arc::clone(&host.host),
        fail_host: Arc::clone(&host.fail_host),
        resumes: Arc::clone(&host.resumes),
        window_throttling: Arc::clone(&host.window_throttling),
    }
}

fn counts(h: &LeaseHost) -> (i64, i64) {
    (h.tab.load(Ordering::SeqCst), h.host.load(Ordering::SeqCst))
}

/// ts: PipSchedulingLease releases tab throttling and host attachment when minimized/hidden and re-acquires on restore
#[test]
fn pip_scheduling_lease_releases_tab_throttling_and_host_attachment_when_minimized_hidden_and_re_acquires_on_restore() {
    let h = LeaseHost::default();
    h.viewing.store(true, Ordering::SeqCst);
    let mut lease = PipSchedulingLease::new(shared(&h));
    lease.sync().unwrap();
    assert!(lease.is_active());
    assert_eq!(counts(&h), (1, 1));
    assert_eq!(h.resumes.load(Ordering::SeqCst), 1);
    assert_eq!(*h.window_throttling.lock().unwrap(), vec![false]);

    // Duplicate sync while still viewing is a no-op.
    lease.sync().unwrap();
    assert_eq!(counts(&h), (1, 1));

    // Minimizing or hiding releases both leases and throttles the preview window.
    h.viewing.store(false, Ordering::SeqCst);
    lease.sync().unwrap();
    assert!(!lease.is_active());
    assert_eq!(counts(&h), (0, 0));
    assert_eq!(*h.window_throttling.lock().unwrap(), vec![false, true]);

    // Restoring or showing re-acquires both leases and resumes painting.
    h.viewing.store(true, Ordering::SeqCst);
    lease.sync().unwrap();
    assert!(lease.is_active());
    assert_eq!(counts(&h), (1, 1));
    assert_eq!(h.resumes.load(Ordering::SeqCst), 2);
    assert_eq!(*h.window_throttling.lock().unwrap(), vec![false, true, false]);

    // Disposing tears down active leases and ignores later syncs.
    lease.dispose();
    assert!(!lease.is_active());
    assert_eq!(counts(&h), (0, 0));
    lease.sync().unwrap();
    assert_eq!(counts(&h), (0, 0));
}

/// ts: PipSchedulingLease throttles immediately if initial sync starts hidden/minimized and rolls back partial acquire errors
#[test]
fn pip_scheduling_lease_throttles_immediately_if_initial_sync_starts_hidden_minimized_and_rolls_back_partial_acquire_errors()
 {
    let h = LeaseHost::default();
    h.fail_host.store(true, Ordering::SeqCst);
    let mut lease = PipSchedulingLease::new(shared(&h));

    // Starts hidden/minimized before initial sync completes: throttles once, acquires nothing.
    lease.sync().unwrap();
    lease.sync().unwrap();
    assert!(!lease.is_active());
    assert_eq!(counts(&h), (0, 0));
    assert_eq!(*h.window_throttling.lock().unwrap(), vec![true]);

    // If acquireHost throws after acquireTab, tab lease is rolled back cleanly.
    h.viewing.store(true, Ordering::SeqCst);
    let error = lease.sync().unwrap_err();
    assert!(error.contains("host attach failed"), "{error}");
    assert!(!lease.is_active());
    assert_eq!(counts(&h), (0, 0));

    // Subsequent sync succeeds once host attach is healthy.
    h.fail_host.store(false, Ordering::SeqCst);
    lease.sync().unwrap();
    assert!(lease.is_active());
    assert_eq!(counts(&h), (1, 1));
    assert_eq!(*h.window_throttling.lock().unwrap(), vec![true, false]);
}

/// ts: PipSchedulingLease and concurrent recording share refcounted host attachment and throttling cleanly
#[test]
fn pip_scheduling_lease_and_concurrent_recording_share_refcounted_host_attachment_and_throttling_cleanly() {
    let h = LeaseHost::default();
    h.viewing.store(true, Ordering::SeqCst);
    let mut pip_lease = PipSchedulingLease::new(shared(&h));

    // PiP starts visible, then recording starts concurrently.
    pip_lease.sync().unwrap();
    let release_rec_tab = refcounted(&h.tab);
    let release_rec_host = refcounted(&h.host);
    assert_eq!(counts(&h), (2, 2));

    // Minimizing PiP releases PiP's leases, leaving recording's tab + host leases intact.
    h.viewing.store(false, Ordering::SeqCst);
    pip_lease.sync().unwrap();
    assert_eq!(counts(&h), (1, 1));

    // Stopping recording while PiP is still minimized drops both refcounts to 0.
    release_rec_host();
    release_rec_tab();
    assert_eq!(counts(&h), (0, 0));

    pip_lease.dispose();
}
