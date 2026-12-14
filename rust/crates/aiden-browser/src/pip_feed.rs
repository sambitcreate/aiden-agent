//! Picture-in-Picture screencast backpressure feed and scheduling lease
//! (`main/services/browser/pip-feed.ts`).

use std::sync::{Arc, Mutex};

/// Picture-in-Picture paints at most every 250 ms (4 fps).
pub const PIP_FRAME_INTERVAL_MS: i64 = 250;
/// Frames larger than 8,000,000 base64 chars are dropped rather than painted.
pub const PIP_MAX_FRAME_CHARS: usize = 8_000_000;

/// Screencast configuration requested when the tab is not also recording (`PIP_SCREENCAST`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipScreencastConfig {
    /// Encoding format (`"jpeg"`).
    pub format: &'static str,
    /// JPEG quality (`70`).
    pub quality: u32,
    /// Max width (`1280`).
    pub max_width: u32,
    /// Max height (`960`).
    pub max_height: u32,
    /// Every nth frame (`1`).
    pub every_nth_frame: u32,
}

/// Default PiP screencast settings (`PIP_SCREENCAST`).
pub const PIP_SCREENCAST: PipScreencastConfig =
    PipScreencastConfig { format: "jpeg", quality: 70, max_width: 1280, max_height: 960, every_nth_frame: 1 };

/// Host callbacks for [`PipFeed`].
pub trait PipFeedHost: Send + Sync {
    /// Start painting a frame. Call [`PipFeed::finish_paint`] when painting completes (or call it
    /// synchronously for immediate paints).
    fn start_paint(&self, base64_jpeg: String);
    /// Acknowledge a screencast frame session id.
    fn ack(&self, session_id: u64);
    /// Whether the PiP window is currently visible and not minimized.
    fn viewing(&self) -> bool;
    /// Current monotonic timestamp in milliseconds.
    fn now_ms(&self) -> i64;
    /// Schedule a delayed pump in `ms` milliseconds, returning a timer handle id.
    fn set_timer(&self, ms: i64) -> u64;
    /// Cancel a previously scheduled timer handle id.
    fn clear_timer(&self, timer_id: u64);
}

struct PipFeedState {
    latest: Option<String>,
    held_acks: Vec<u64>,
    painting: bool,
    last_paint: Option<i64>,
    timer: Option<u64>,
    disposed: bool,
}

/// Backpressure-aware Picture-in-Picture frame scheduler (`PipFeed`).
pub struct PipFeed<H: PipFeedHost> {
    host: Arc<H>,
    interval_ms: i64,
    state: Mutex<PipFeedState>,
}

impl<H: PipFeedHost> PipFeed<H> {
    /// Create a new PiP feed with optional custom `interval_ms` (default 250 ms).
    pub fn new(host: Arc<H>, interval_ms: Option<i64>) -> Self {
        Self {
            host,
            interval_ms: interval_ms.unwrap_or(PIP_FRAME_INTERVAL_MS),
            state: Mutex::new(PipFeedState {
                latest: None,
                held_acks: Vec::new(),
                painting: false,
                last_paint: None,
                timer: None,
                disposed: false,
            }),
        }
    }

    /// Push a screencast frame. When `hold_ack` is true, ack is held until painted or superseded.
    pub fn push(&self, base64_jpeg: Option<&str>, session_id: u64, hold_ack: bool) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.disposed {
                drop(st);
                if hold_ack {
                    self.host.ack(session_id);
                }
                return;
            }
            if hold_ack {
                st.held_acks.push(session_id);
            }
            if let Some(frame) = base64_jpeg
                && !frame.is_empty()
                && frame.len() <= PIP_MAX_FRAME_CHARS
            {
                st.latest = Some(frame.to_owned());
            }
        }
        self.pump();
    }

    /// Window became visible again; paint any queued newest frame.
    pub fn resume(&self) {
        self.pump();
    }

    /// Notify the feed that the scheduled timer fired.
    pub fn on_timer_fired(&self) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.timer = None;
        }
        self.pump();
    }

    /// Notify the feed that the in-flight `start_paint` call finished (succeeded or failed).
    pub fn finish_paint(&self) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.painting = false;
        }
        self.pump();
    }

    /// Acknowledge all currently held frames immediately.
    pub fn release_acks(&self) {
        let held = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut st.held_acks)
        };
        for sid in held {
            self.host.ack(sid);
        }
    }

    /// Dispose the feed, cancelling any timer and releasing all held acks.
    pub fn dispose(&self) {
        let (timer, held) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.disposed {
                return;
            }
            st.disposed = true;
            st.latest = None;
            (st.timer.take(), std::mem::take(&mut st.held_acks))
        };
        if let Some(tid) = timer {
            self.host.clear_timer(tid);
        }
        for sid in held {
            self.host.ack(sid);
        }
    }

    fn pump(&self) {
        let action = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.disposed || st.painting || st.timer.is_some() {
                return;
            }
            if st.latest.is_none() {
                let held = std::mem::take(&mut st.held_acks);
                PumpAction::ReleaseAcks(held)
            } else if !self.host.viewing() {
                return;
            } else {
                let now = self.host.now_ms();
                let wait = st.last_paint.map(|last| last + self.interval_ms - now).unwrap_or(0);
                if wait > 0 {
                    let tid = self.host.set_timer(wait);
                    st.timer = Some(tid);
                    return;
                }
                let frame = st.latest.take().unwrap_or_default();
                st.painting = true;
                st.last_paint = Some(now);
                PumpAction::Paint(frame)
            }
        };
        match action {
            PumpAction::ReleaseAcks(held) => {
                for sid in held {
                    self.host.ack(sid);
                }
            }
            PumpAction::Paint(frame) => {
                self.host.start_paint(frame);
            }
        }
    }
}

enum PumpAction {
    ReleaseAcks(Vec<u64>),
    Paint(String),
}

/// Host callbacks for [`PipSchedulingLease`].
pub trait PipSchedulingLeaseHost {
    /// Whether the PiP window is visible and not minimized.
    fn is_viewing(&self) -> bool;
    /// Disable background throttling on the source tab; returns a release callback.
    fn acquire_tab(&self) -> Result<Box<dyn FnOnce() + Send>, String>;
    /// Keep a hidden source tab attached to its host window; returns a release callback.
    fn acquire_host(&self) -> Result<Box<dyn FnOnce() + Send>, String>;
    /// Update background throttling on the PiP window itself.
    fn set_window_background_throttling(&self, allowed: bool);
    /// Resume painting queued frames once the preview becomes visible again.
    fn on_resume(&self) {}
}

/// Holds source-tab throttling & host attachment only while PiP is visible (`PipSchedulingLease`).
pub struct PipSchedulingLease<H: PipSchedulingLeaseHost> {
    host: H,
    active: bool,
    synced: bool,
    disposed: bool,
    release_tab: Option<Box<dyn FnOnce() + Send>>,
    release_host: Option<Box<dyn FnOnce() + Send>>,
}

impl<H: PipSchedulingLeaseHost> PipSchedulingLease<H> {
    /// Create a scheduling lease wrapping `host`.
    pub fn new(host: H) -> Self {
        Self { host, active: false, synced: false, disposed: false, release_tab: None, release_host: None }
    }

    /// Borrow underlying host.
    pub fn host(&self) -> &H {
        &self.host
    }

    /// Whether the lease is currently active.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Synchronize lease state with `host.is_viewing()`.
    pub fn sync(&mut self) -> Result<(), String> {
        if self.disposed {
            return Ok(());
        }
        let viewing = self.host.is_viewing();
        if viewing && !self.active {
            self.active = true;
            let tab = match self.host.acquire_tab() {
                Ok(rel) => rel,
                Err(err) => {
                    self.active = false;
                    self.release();
                    return Err(err);
                }
            };
            self.release_tab = Some(tab);
            let host_rel = match self.host.acquire_host() {
                Ok(rel) => rel,
                Err(err) => {
                    self.active = false;
                    self.release();
                    return Err(err);
                }
            };
            self.release_host = Some(host_rel);
            self.host.set_window_background_throttling(false);
            self.synced = true;
            self.host.on_resume();
        } else if !viewing && (self.active || !self.synced) {
            self.synced = true;
            self.active = false;
            self.release();
            self.host.set_window_background_throttling(true);
        }
        Ok(())
    }

    /// Dispose the lease, releasing any acquired tab/host handles.
    pub fn dispose(&mut self) {
        if self.disposed {
            return;
        }
        self.disposed = true;
        self.active = false;
        self.release();
    }

    fn release(&mut self) {
        if let Some(rel) = self.release_tab.take() {
            rel();
        }
        if let Some(rel) = self.release_host.take() {
            rel();
        }
    }
}
