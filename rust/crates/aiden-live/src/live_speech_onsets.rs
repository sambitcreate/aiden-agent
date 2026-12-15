//! Ported from renderer/lib/live-speech-onsets.test.ts (implementation: `renderer/lib/live-speech-onsets.ts`)

/// Packet level at which speech is assumed.
pub const LIVE_SPEECH_ONSET_LEVEL: f64 = 0.04;
/// Quiet this long ends a stretch of speech.
pub const LIVE_SPEECH_SILENCE_MS: f64 = 500.0;
/// How late a caption may arrive and still be traced to the speech before it.
pub const LIVE_SPEECH_CAPTION_LAG_MS: f64 = 5_000.0;
/// Audio handled after a fence during which a new stretch still counts as begun before it.
pub const LIVE_SPEECH_FENCE_GUARD_MS: f64 = 500.0;
/// Slack on the capture clock read at a fence.
pub const LIVE_SPEECH_CAPTURE_SLACK_MS: f64 = 350.0;
/// Start mark for an utterance whose onset the microphone cannot vouch for.
pub const LIVE_UNTRUSTED_VOICE_START: u64 = 0;

struct SpeechStretch {
    mark: u64,
    started_at: f64,
    ended_at: Option<f64>,
}

/// Tracks where the user's speech began, measured at the microphone.
pub struct LiveSpeechOnsets {
    begin: Box<dyn Fn() -> u64 + Send>,
    audio_ms: f64,
    quiet_from: Option<f64>,
    stretches: Vec<SpeechStretch>,
    heard_through: f64,
    guard_mark: u64,
    guard_until: f64,
    guard_captured_until: f64,
}

impl LiveSpeechOnsets {
    /// Creates an onset tracker; `begin` takes a start mark on the shared counter.
    pub fn new(begin: impl Fn() -> u64 + Send + 'static) -> Self {
        Self {
            begin: Box::new(begin),
            audio_ms: 0.0,
            quiet_from: None,
            stretches: Vec::new(),
            heard_through: -1.0,
            guard_mark: 0,
            guard_until: -1.0,
            guard_captured_until: f64::NEG_INFINITY,
        }
    }

    /// One microphone packet: its level, duration, and optional capture time in seconds.
    pub fn packet(&mut self, level: f64, duration_ms: f64, captured_until: Option<f64>) {
        let started_at = self.audio_ms;
        self.audio_ms += duration_ms.max(0.0);
        let open = self.open();
        if level >= LIVE_SPEECH_ONSET_LEVEL {
            self.quiet_from = None;
            if open.is_none() {
                let mark = if self.may_precede_fence(started_at, duration_ms, captured_until) {
                    self.guard_mark
                } else {
                    (self.begin)()
                };
                self.stretches.push(SpeechStretch { mark, started_at, ended_at: None });
            }
        } else if open.is_some() {
            let quiet_from = *self.quiet_from.get_or_insert(started_at);
            if self.audio_ms - quiet_from >= LIVE_SPEECH_SILENCE_MS {
                if let Some(last) = self.stretches.last_mut()
                    && last.ended_at.is_none()
                {
                    last.ended_at = Some(quiet_from);
                }
                self.quiet_from = None;
            }
        }
        self.prune();
    }

    /// The start mark for an utterance whose first caption arrives now.
    pub fn claim(&mut self) -> Option<u64> {
        self.heard();
        self.prune();
        self.stretches.first().map(|stretch| stretch.mark)
    }

    /// An input caption arrived: the speech heard so far may be in it.
    pub fn heard(&mut self) {
        self.heard_through = self.audio_ms;
    }

    /// A fence was taken, with the capture clock read at that moment when there is one.
    pub fn fenced(&mut self, fence: u64, capture_time: Option<f64>) {
        self.guard_mark = self.guard_mark.max(fence);
        self.guard_until = self.audio_ms + LIVE_SPEECH_FENCE_GUARD_MS;
        if let Some(capture_time) = capture_time
            && capture_time.is_finite()
        {
            self.guard_captured_until =
                self.guard_captured_until.max(capture_time + LIVE_SPEECH_CAPTURE_SLACK_MS / 1_000.0);
        }
    }

    /// An utterance was finished and published.
    pub fn retire_finished(&mut self) {
        let heard_through = self.heard_through;
        self.stretches.retain(|stretch| stretch.ended_at.is_none() || stretch.started_at > heard_through);
    }

    /// Live stopped or the microphone was released.
    pub fn reset(&mut self) {
        self.audio_ms = 0.0;
        self.quiet_from = None;
        self.stretches.clear();
        self.heard_through = -1.0;
        self.guard_mark = 0;
        self.guard_until = -1.0;
        self.guard_captured_until = f64::NEG_INFINITY;
    }

    fn may_precede_fence(&self, started_at: f64, duration_ms: f64, captured_until: Option<f64>) -> bool {
        match captured_until {
            None => started_at < self.guard_until,
            Some(captured_until) if !captured_until.is_finite() => started_at < self.guard_until,
            Some(captured_until) => {
                captured_until - (2.0 * duration_ms.max(0.0)) / 1_000.0 <= self.guard_captured_until
            }
        }
    }

    fn open(&self) -> Option<usize> {
        let last = self.stretches.len().checked_sub(1)?;
        if self.stretches[last].ended_at.is_none() { Some(last) } else { None }
    }

    fn prune(&mut self) {
        let audio_ms = self.audio_ms;
        self.stretches.retain(|stretch| match stretch.ended_at {
            None => true,
            Some(ended_at) => audio_ms - ended_at <= LIVE_SPEECH_CAPTION_LAG_MS,
        });
    }
}
