//! Live voice protocol, runtime, app control, and audio cores (v0.5).
#![forbid(unsafe_code)]

pub mod aiden_live_settings;
pub mod assistant_live_controller;
pub mod assistant_live_handlers;
pub mod assistant_live_parse;
pub mod gemini_live;
pub mod live_activity;
pub mod live_app_control;
pub mod live_chat_approvals;
pub mod live_chat_controller;
pub mod live_chat_notes;
pub mod live_chat_tools;
pub mod live_chat_tools_renderer;
pub mod live_open_chat;
pub mod live_pcm_capture;
pub mod live_session_bus;
pub mod live_speech_onsets;
pub mod live_thread_store;
pub mod live_time_stretch;
pub mod live_voice_ending;
pub mod live_voice_phrases;
pub mod media_core;
pub mod media_recorder_stop;
pub mod remote_live_voice;
pub mod remote_live_voice_desktop;
pub mod signal;
pub mod speech_live_core;
pub mod wav_audio;

/// Bytes for session identifiers, which are bearer-like names on the Remote API.
pub(crate) fn random_id_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    if getrandom::fill(&mut bytes).is_err() {
        // Same outcome as Node's `randomBytes`: no identifier is safer than a guessable one.
        panic!("the operating system has no secure random source");
    }
    bytes
}

/// Minimal base64 (standard alphabet, padded) used by the Live wire codecs.
pub mod b64 {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    /// Encode bytes as standard padded base64.
    pub fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b0 = u32::from(chunk[0]);
            let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
            let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
            out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
            if chunk.len() > 1 {
                out.push(ALPHABET[((n >> 6) & 63) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(ALPHABET[(n & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    /// Decode standard padded base64. Returns None on invalid characters or padding.
    pub fn decode(value: &str) -> Option<Vec<u8>> {
        let bytes = value.as_bytes();
        if !bytes.len().is_multiple_of(4) {
            return None;
        }
        let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
        for (index, chunk) in bytes.chunks(4).enumerate() {
            let last = index + 1 == bytes.len() / 4;
            let val = |c: u8| -> Option<u32> {
                match c {
                    b'A'..=b'Z' => Some(u32::from(c - b'A')),
                    b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
                    b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
                    b'+' => Some(62),
                    b'/' => Some(63),
                    _ => None,
                }
            };
            let c0 = val(chunk[0])?;
            let c1 = val(chunk[1])?;
            let pad2 = chunk[2] == b'=';
            let pad3 = chunk[3] == b'=';
            if pad2 && !pad3 {
                return None;
            }
            if (pad2 || pad3) && !last {
                return None;
            }
            let c2 = if pad2 { 0 } else { val(chunk[2])? };
            let c3 = if pad3 { 0 } else { val(chunk[3])? };
            let n = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3;
            out.push(((n >> 16) & 0xff) as u8);
            if !pad2 {
                out.push(((n >> 8) & 0xff) as u8);
            }
            if !pad3 {
                out.push((n & 0xff) as u8);
            }
        }
        Some(out)
    }
}
