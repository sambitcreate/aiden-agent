//! Bounded, owner-scoped session audio retention for read aloud (`main/services/tts/audio-store.ts`).

use crate::gemini_wire::TtsWireAudioMime;
use crate::settings::TTS_LIMITS;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTtsAudio {
    pub bytes: Vec<u8>,
    pub mime_type: TtsWireAudioMime,
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Debug, Clone)]
struct AudioEntry {
    audio: StoredTtsAudio,
    job_id: String,
    read_through: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsAudioReadResult {
    pub bytes: Vec<u8>,
    pub mime_type: TtsWireAudioMime,
    pub sample_rate: u32,
    pub channels: u16,
    pub segment_bytes: usize,
    pub next_offset: usize,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TtsAudioStoreError {
    #[error("Segment audio exceeds the retained size limit.")]
    SegmentTooLarge,
    #[error("audio_buffer_limit")]
    AudioBufferLimit,
}

#[derive(Debug, Default)]
pub struct TtsAudioStore {
    entries: HashMap<(String, usize), AudioEntry>,
    total_bytes: usize,
}

impl TtsAudioStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn retained_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn put(
        &mut self,
        job_id: &str,
        segment: usize,
        audio: StoredTtsAudio,
        already_consumed: bool,
    ) -> Result<(), TtsAudioStoreError> {
        if audio.bytes.len() > TTS_LIMITS.segment_audio_max_bytes {
            return Err(TtsAudioStoreError::SegmentTooLarge);
        }
        let key = (job_id.to_owned(), segment);
        let existing_len = self.entries.get(&key).map_or(0, |entry| entry.audio.bytes.len());
        let required = self.total_bytes - existing_len + audio.bytes.len();
        if required > TTS_LIMITS.session_audio_max_bytes {
            return Err(TtsAudioStoreError::AudioBufferLimit);
        }
        if let Some(old) = self.entries.remove(&key) {
            self.total_bytes -= old.audio.bytes.len();
        }
        let len = audio.bytes.len();
        let read_through = if already_consumed { len } else { 0 };
        self.entries.insert(key, AudioEntry { audio, job_id: job_id.to_owned(), read_through });
        self.total_bytes += len;
        Ok(())
    }

    pub fn has(&self, job_id: &str, segment: usize) -> bool {
        self.entries.contains_key(&(job_id.to_owned(), segment))
    }

    pub fn read(
        &mut self,
        job_id: &str,
        segment: usize,
        offset: usize,
        max_bytes: usize,
    ) -> Option<TtsAudioReadResult> {
        if max_bytes == 0 {
            return None;
        }
        let entry = self.entries.get_mut(&(job_id.to_owned(), segment))?;
        let limit = max_bytes.min(TTS_LIMITS.audio_read_max_bytes);
        let total = entry.audio.bytes.len();
        if offset >= total {
            return Some(TtsAudioReadResult {
                bytes: Vec::new(),
                mime_type: entry.audio.mime_type,
                sample_rate: entry.audio.sample_rate,
                channels: entry.audio.channels,
                segment_bytes: total,
                next_offset: total,
                complete: true,
            });
        }
        let end = (offset + limit).min(total);
        let slice = entry.audio.bytes[offset..end].to_vec();
        if offset <= entry.read_through {
            entry.read_through = entry.read_through.max(end);
        }
        Some(TtsAudioReadResult {
            bytes: slice,
            mime_type: entry.audio.mime_type,
            sample_rate: entry.audio.sample_rate,
            channels: entry.audio.channels,
            segment_bytes: total,
            next_offset: end,
            complete: end >= total,
        })
    }

    /// Strict JS-like read that also rejects negative, NaN, infinite, or fractional offsets/sizes.
    pub fn read_checked(
        &mut self,
        job_id: &str,
        segment: usize,
        offset: f64,
        max_bytes: f64,
    ) -> Option<TtsAudioReadResult> {
        if !offset.is_finite()
            || offset < 0.0
            || offset.fract() != 0.0
            || !max_bytes.is_finite()
            || max_bytes <= 0.0
            || max_bytes.fract() != 0.0
        {
            return None;
        }
        self.read(job_id, segment, offset as usize, max_bytes as usize)
    }

    pub fn release_job(&mut self, job_id: &str) {
        let keys: Vec<(String, usize)> =
            self.entries.iter().filter(|(_, entry)| entry.job_id == job_id).map(|(k, _)| k.clone()).collect();
        for key in keys {
            if let Some(entry) = self.entries.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.audio.bytes.len());
            }
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }
}
