//! Renderer-side silence-stop voice activity detector (`renderer/lib/dictation-vad.ts`).

/// Silence hangover after last speech before firing (ms).
pub const SILENCE_HANGOVER_MS: u64 = 450;
/// Minimum speech duration from start before silence-stop can fire (ms).
pub const SILENCE_MIN_SPEECH_MS: u64 = 180;
/// Initial arming window after reset where samples are ignored (ms).
pub const SILENCE_ARM_MS: u64 = 400;
/// RMS threshold above which a frame counts as speech.
pub const SILENCE_RMS_THRESHOLD: f64 = 0.045;

/// Compute RMS of 8-bit unsigned time-domain analyser samples centered at 128.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn analyser_rms(values: &[u8]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let sum: f64 = values
        .iter()
        .map(|&v| {
            let normalized = (f64::from(v) - 128.0) / 128.0;
            normalized * normalized
        })
        .sum();
    (sum / (values.len() as f64)).sqrt()
}

/// Fires `on_silence` once when speech has been heard and followed by silence for `hangover_ms`.
#[derive(Clone, Debug)]
pub struct SilenceStopDetector {
    started_at: u64,
    last_speech_at: u64,
    heard_speech: bool,
    fired: bool,
    hangover_ms: u64,
    threshold: f64,
}

impl Default for SilenceStopDetector {
    fn default() -> Self {
        Self::new(SILENCE_HANGOVER_MS, SILENCE_RMS_THRESHOLD)
    }
}

impl SilenceStopDetector {
    /// Construct a detector with explicit hangover and RMS threshold.
    #[must_use]
    pub const fn new(hangover_ms: u64, threshold: f64) -> Self {
        Self { started_at: 0, last_speech_at: 0, heard_speech: false, fired: false, hangover_ms, threshold }
    }

    /// Reset detector state at `now_ms`.
    pub fn reset(&mut self, now_ms: u64) {
        self.started_at = now_ms;
        self.last_speech_at = 0;
        self.heard_speech = false;
        self.fired = false;
    }

    /// Feed one RMS sample at `now_ms`; invokes `on_silence` at most once.
    pub fn sample<F: FnOnce()>(&mut self, rms: f64, now_ms: u64, on_silence: F) {
        if self.fired {
            return;
        }
        if self.started_at == 0 {
            self.reset(now_ms);
        }
        if now_ms.saturating_sub(self.started_at) < SILENCE_ARM_MS {
            return;
        }
        if rms >= self.threshold {
            self.heard_speech = true;
            self.last_speech_at = now_ms;
            return;
        }
        if !self.heard_speech {
            return;
        }
        if now_ms.saturating_sub(self.last_speech_at) < self.hangover_ms {
            return;
        }
        if self.last_speech_at.saturating_sub(self.started_at) < SILENCE_MIN_SPEECH_MS {
            return;
        }
        self.fired = true;
        on_silence();
    }
}
