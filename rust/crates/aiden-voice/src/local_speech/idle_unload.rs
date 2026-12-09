//! Idle unload policy for the on-device speech recognizer
//! (`main/services/local-speech-idle-unload.ts`).

/// Lease token returned by [`LocalSpeechIdleUnloader::begin`]; idempotent on drop/end.
#[derive(Clone, Copy, Debug)]
pub struct IdleLease {
    ended: bool,
}

/// Tracks active model leases and arms/cancels an idle unload timer when the last lease ends.
pub struct LocalSpeechIdleUnloader {
    active: usize,
    loaded: bool,
    armed_delay_ms: Option<u64>,
    revision: u64,
}

impl Default for LocalSpeechIdleUnloader {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalSpeechIdleUnloader {
    /// Create a fresh unloader with no model loaded.
    #[must_use]
    pub const fn new() -> Self {
        Self { active: 0, loaded: false, armed_delay_ms: None, revision: 0 }
    }

    /// Number of active leases.
    #[must_use]
    pub const fn in_flight(&self) -> usize {
        self.active
    }

    /// Whether an idle unload timer is currently armed.
    #[must_use]
    pub const fn armed(&self) -> bool {
        self.armed_delay_ms.is_some()
    }

    /// Delay of the currently armed unload timer, if any.
    #[must_use]
    pub const fn armed_delay_ms(&self) -> Option<u64> {
        self.armed_delay_ms
    }

    fn cancel_timer(&mut self) {
        self.revision += 1;
        self.armed_delay_ms = None;
    }

    /// Acquire a busy lease, cancelling any pending unload timer.
    pub fn begin(&mut self) -> IdleLease {
        self.cancel_timer();
        self.active += 1;
        self.loaded = true;
        IdleLease { ended: false }
    }

    /// Release a lease (idempotent). When the last lease ends, returns a revision token
    /// for arming the idle timer via [`Self::finish_arm`].
    pub fn end(&mut self, lease: &mut IdleLease) -> Option<u64> {
        if lease.ended {
            return None;
        }
        lease.ended = true;
        self.active = self.active.saturating_sub(1);
        if self.active == 0 { Some(self.begin_arm()) } else { None }
    }

    /// Start reading the idle period to reconfigure after a Settings change.
    /// Returns `None` if work is in flight or no model is loaded.
    pub fn begin_reconfigure(&mut self) -> Option<u64> {
        if self.active > 0 || !self.loaded {
            return None;
        }
        Some(self.begin_arm())
    }

    fn begin_arm(&mut self) -> u64 {
        self.cancel_timer();
        self.revision
    }

    /// Complete arming the timer for `revision` with the resolved `idle_ms` (`None` = never).
    /// Stale revisions (e.g. a new lease started while reading settings) are ignored.
    pub fn finish_arm(&mut self, revision: u64, idle_ms: Option<u64>) {
        if revision != self.revision || self.active > 0 || !self.loaded {
            return;
        }
        self.armed_delay_ms = idle_ms;
    }

    /// Fire the armed idle timer. Returns `true` if the caller should now unload the worker.
    pub fn fire_timer(&mut self) -> bool {
        if self.armed_delay_ms.take().is_none() || self.active > 0 || !self.loaded {
            return false;
        }
        self.loaded = false;
        true
    }

    /// The model was released externally (crash, shutdown, model delete).
    pub fn forget(&mut self) {
        self.cancel_timer();
        self.loaded = false;
    }
}
