//! Shared helpers for the Bot capability parity test modules.

use aiden_bots::capability::shared::sha256_hex;

/// SHA-256 hex of a UTF-8 string.
pub fn digest(value: &str) -> String {
    sha256_hex(value.as_bytes())
}

/// Whether `text` has the uppercase hex shape `[a-f0-9]{64}`.
pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
