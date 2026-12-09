//! On-device live dictation preview session (`main/services/local-speech-live-core.ts`).
//!
//! Accumulates 16 kHz mono PCM16 chunks as the user speaks, tracks speech pauses to
//! commit finished phrases, and diffs consecutive hypotheses into committed + tentative
//! words so live text can appear in the composer draft before the final decode returns.

use crate::voice_codec::{PcmIpcPayload, pcm16_from_ipc};

/// 16 kHz mono sample rate.
pub const LIVE_SAMPLE_RATE: usize = 16_000;
/// 20 ms frame at 16 kHz.
const FRAME_SAMPLES: usize = 320;
/// Ten minutes, matching `MAX_LIVE_PREVIEW_SAMPLES`.
pub const MAX_LIVE_PREVIEW_SAMPLES: usize = LIVE_SAMPLE_RATE * 600;
/// Ten seconds per push, matching `MAX_LIVE_PREVIEW_PUSH_SAMPLES`.
pub const MAX_LIVE_PREVIEW_PUSH_SAMPLES: usize = LIVE_SAMPLE_RATE * 10;
/// A new decode waits for at least 300 ms of new audio.
const MIN_NEW_SAMPLES: usize = LIVE_SAMPLE_RATE * 3 / 10;
/// Minimum interval between decodes in ms.
pub const MIN_DECODE_INTERVAL_MS: u64 = 400;
/// 600 ms of quiet after speech ends a phrase.
const PAUSE_FRAMES: usize = 30;
/// A phrase needs 200 ms of speech before a pause can end it.
const MIN_SPEECH_FRAMES: usize = 10;
/// Past 20 s without a pause, cut at the quietest recent frame.
const MAX_WINDOW_SAMPLES: usize = LIVE_SAMPLE_RATE * 20;
const FORCED_CUT_SEARCH_FRAMES: usize = 75;
/// Below this RMS (about -40 dBFS) a frame is never speech.
const MIN_SPEECH_RMS: f64 = 300.0;
const FLOOR_WINDOW_FRAMES: usize = 250;

/// Live transcript snapshot (`LiveTranscriptSnapshot`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveTranscriptSnapshot {
    /// Words that held across two decodes, or ended before a pause.
    pub committed: String,
    /// Newest words, which the next decode may still change.
    pub tentative: String,
}

impl LiveTranscriptSnapshot {
    /// Whether both committed and tentative text are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.committed.trim().is_empty() && self.tentative.trim().is_empty()
    }
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

fn normalize_word(word: &str) -> String {
    word.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == '\'').collect()
}

fn same_word(left: &str, right: &str) -> bool {
    normalize_word(left) == normalize_word(right)
}

fn frame_rms(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum / samples.len() as f64).sqrt()
}

/// Stateful live-preview accumulator driven by incoming PCM16 audio chunks and
/// periodic window decodes from the on-device speech worker.
#[derive(Debug, Default)]
pub struct LivePreviewBuffer {
    samples: Vec<i16>,
    window_start: usize,
    phrases: Vec<String>,
    hypothesis: Vec<String>,
    stable_count: usize,
    decoded_up_to: usize,
    last_decode_at_ms: Option<u64>,
    last_decode_ms: u64,
    stopped: bool,
    published: LiveTranscriptSnapshot,
    frame_cursor: usize,
    recent_energy: Vec<f64>,
    quiet_run: usize,
    speech_frames: usize,
    frame_energy: Vec<f64>,
    pending_cut: Option<usize>,
}

impl LivePreviewBuffer {
    /// Create an empty live preview session.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the session is still active.
    #[must_use]
    pub const fn active(&self) -> bool {
        !self.stopped
    }

    /// Stop the session; subsequent pushes and decode completions publish nothing.
    pub fn stop(&mut self) {
        self.stopped = true;
    }

    /// Latest published snapshot.
    #[must_use]
    pub fn snapshot(&self) -> LiveTranscriptSnapshot {
        self.published.clone()
    }

    /// Push raw PCM16 bytes validated through `pcm16_from_ipc`.
    ///
    /// # Errors
    /// Returns the codec validation error if `bytes` is invalid.
    pub fn push_pcm_bytes(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let pcm = pcm16_from_ipc(PcmIpcPayload::Bytes(bytes), MAX_LIVE_PREVIEW_PUSH_SAMPLES)?;
        Ok(self.push_pcm(&pcm))
    }

    /// Append 16 kHz mono PCM16 samples; audio past 10 minutes is ignored.
    pub fn push_pcm(&mut self, pcm: &[i16]) -> usize {
        if self.stopped || pcm.is_empty() {
            return 0;
        }
        let room = MAX_LIVE_PREVIEW_SAMPLES.saturating_sub(self.samples.len());
        let accepted = pcm.len().min(room);
        if accepted == 0 {
            return 0;
        }
        self.samples.extend_from_slice(&pcm[..accepted]);
        self.detect_pauses();
        accepted
    }

    /// If enough new audio and time have elapsed, returns `(window_end, pcm_slice)` to decode.
    #[must_use]
    pub fn next_decode_window(&self, now_ms: u64) -> Option<(usize, Vec<i16>)> {
        if self.stopped {
            return None;
        }
        let target_end = self.pending_cut.unwrap_or(self.samples.len());
        let new_samples = target_end.saturating_sub(self.decoded_up_to);
        if new_samples < MIN_NEW_SAMPLES && self.pending_cut.is_none() {
            return None;
        }
        if let Some(last) = self.last_decode_at_ms {
            let min_wait = MIN_DECODE_INTERVAL_MS.max(self.last_decode_ms.saturating_mul(3) / 2);
            if now_ms.saturating_sub(last) < min_wait {
                return None;
            }
        }
        if target_end <= self.window_start {
            return None;
        }
        Some((target_end, self.samples[self.window_start..target_end].to_vec()))
    }

    /// Record a decode result for a window ending at `window_end`, returning `Some(snapshot)`
    /// if the visible transcript changed.
    pub fn apply_decode(
        &mut self,
        window_end: usize,
        text: &str,
        started_at_ms: u64,
        elapsed_ms: u64,
    ) -> Option<LiveTranscriptSnapshot> {
        if self.stopped {
            return None;
        }
        self.last_decode_at_ms = Some(started_at_ms);
        self.last_decode_ms = elapsed_ms;
        self.decoded_up_to = self.decoded_up_to.max(window_end);

        let next_words = words(text);
        if self.pending_cut == Some(window_end) {
            self.pending_cut = None;
            let phrase = next_words.join(" ");
            if !phrase.is_empty() {
                self.phrases.push(phrase);
            }
            self.window_start = window_end;
            self.hypothesis.clear();
            self.stable_count = 0;
        } else {
            let mut common = 0usize;
            while common < self.hypothesis.len()
                && common < next_words.len()
                && same_word(&self.hypothesis[common], &next_words[common])
            {
                common += 1;
            }
            self.stable_count = common.max(self.stable_count.min(next_words.len()));
            self.hypothesis = next_words;
        }

        let mut committed_parts = self.phrases.clone();
        if self.stable_count > 0 && self.stable_count <= self.hypothesis.len() {
            committed_parts.push(self.hypothesis[..self.stable_count].join(" "));
        }
        let committed = committed_parts.join(" ");
        let tentative = if self.stable_count < self.hypothesis.len() {
            self.hypothesis[self.stable_count..].join(" ")
        } else {
            String::new()
        };

        let next = LiveTranscriptSnapshot { committed, tentative };
        if next != self.published {
            self.published = next.clone();
            Some(next)
        } else {
            None
        }
    }

    fn detect_pauses(&mut self) {
        while self.frame_cursor + FRAME_SAMPLES <= self.samples.len() {
            let rms = frame_rms(&self.samples[self.frame_cursor..self.frame_cursor + FRAME_SAMPLES]);
            self.frame_cursor += FRAME_SAMPLES;
            self.frame_energy.push(rms);
            self.recent_energy.push(rms);
            if self.recent_energy.len() > FLOOR_WINDOW_FRAMES {
                self.recent_energy.remove(0);
            }
            let floor = self.noise_floor();
            let threshold = MIN_SPEECH_RMS.max(floor * 2.5);
            if rms >= threshold {
                self.speech_frames += 1;
                self.quiet_run = 0;
            } else if self.speech_frames >= MIN_SPEECH_FRAMES {
                self.quiet_run += 1;
                if self.quiet_run >= PAUSE_FRAMES && self.pending_cut.is_none() {
                    self.pending_cut = Some(self.frame_cursor);
                    self.speech_frames = 0;
                    self.quiet_run = 0;
                }
            }
            if self.pending_cut.is_none() && self.frame_cursor.saturating_sub(self.window_start) >= MAX_WINDOW_SAMPLES {
                let search = FORCED_CUT_SEARCH_FRAMES.min(self.frame_energy.len());
                let start_idx = self.frame_energy.len().saturating_sub(search);
                let mut best_offset = 0usize;
                let mut best_rms = f64::INFINITY;
                for (i, &e) in self.frame_energy[start_idx..].iter().enumerate() {
                    if e < best_rms {
                        best_rms = e;
                        best_offset = i;
                    }
                }
                let cut_frame = start_idx + best_offset + 1;
                self.pending_cut = Some((cut_frame * FRAME_SAMPLES).min(self.samples.len()));
                self.speech_frames = 0;
                self.quiet_run = 0;
            }
        }
    }

    fn noise_floor(&self) -> f64 {
        if self.recent_energy.is_empty() {
            return 0.0;
        }
        let mut sorted = self.recent_energy.clone();
        sorted.sort_by(f64::total_cmp);
        let idx = (sorted.len() / 10).min(sorted.len() - 1);
        sorted[idx]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_bytes(samples: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(samples * 2);
        for i in 0..samples {
            let s = ((i as f32 * 0.1).sin() * 8_000.0) as i16;
            out.extend_from_slice(&s.to_ne_bytes());
        }
        out
    }

    #[test]
    fn live_preview_validates_pcm_and_stabilizes_repeated_prefix_words() {
        let mut buf = LivePreviewBuffer::new();
        assert!(buf.push_pcm_bytes(&[1, 2, 3]).is_err());
        assert_eq!(buf.push_pcm_bytes(&tone_bytes(6_400)).unwrap(), 6_400);

        let (end1, pcm1) = buf.next_decode_window(1_000).expect("window ready");
        assert_eq!(pcm1.len(), 6_400);
        let snap1 = buf.apply_decode(end1, "on safari", 1_000, 50).expect("first snapshot");
        assert_eq!(snap1, LiveTranscriptSnapshot { committed: String::new(), tentative: "on safari".into() });

        buf.push_pcm_bytes(&tone_bytes(6_400)).unwrap();
        let (end2, _) = buf.next_decode_window(1_500).expect("second window");
        let snap2 = buf.apply_decode(end2, "on Safari now", 1_500, 50).expect("second snapshot");
        assert_eq!(snap2, LiveTranscriptSnapshot { committed: "on Safari".into(), tentative: "now".into() });

        buf.stop();
        assert!(!buf.active());
        assert!(buf.next_decode_window(3_000).is_none());
    }
}
