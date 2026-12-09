//! Dictation hotkey press debounce (`main/services/dictation-hotkey.ts`).

/// Minimum milliseconds between accepted dictation hotkey presses.
pub const DICTATION_PRESS_DEBOUNCE_MS: u64 = 30;

/// Ignore OS key chatter; a later press still cancels or stops.
#[must_use]
pub const fn should_accept_dictation_press(last_press_at: u64, now: u64, debounce_ms: u64) -> bool {
    now.saturating_sub(last_press_at) >= debounce_ms
}
