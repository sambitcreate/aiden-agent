//! Standard base64 helper for Gemini Live PCM sends
//! (`renderer/lib/live-pcm-capture.ts` `bytesToBase64`; the browser PCM encoder,
//! AudioWorklet capture and renderer-to-main send queue are Electron/browser shims replaced
//! natively by `rune::Recorder` and `apps/aiden-desktop/src/live/transcription.rs`).

use crate::b64;

/// Standard base64 of bytes.
#[must_use]
pub fn bytes_to_base64(bytes: &[u8]) -> String {
    b64::encode(bytes)
}
