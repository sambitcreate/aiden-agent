//! `renderer/lib/user-message-fold.ts`: when a sent prompt folds behind "Show full message".

/// Lines a folded prompt keeps visible.
pub const USER_MESSAGE_FOLD_LINES: f64 = 6.0;
/// Fold only when at least this many more lines would be hidden.
pub const MIN_HIDDEN_LINES: f64 = 2.0;
/// Roughly six lines of bubble text at the default chat width (UTF-16 units).
pub const FIRST_PAINT_FOLD_CHARS: usize = 320;

/// `userMessageMayFold`: the first-paint guess, before the bubble's wrapped height is known.
pub fn user_message_may_fold(content: &str) -> bool {
    if aiden_core::utf16_len(content) > FIRST_PAINT_FOLD_CHARS {
        return true;
    }
    let lines = 1 + content.matches('\n').count();
    lines as f64 >= USER_MESSAGE_FOLD_LINES + MIN_HIDDEN_LINES
}

/// `userMessageFolds`: whether a laid-out body of this full height folds at this line height.
pub fn user_message_folds(content_height: f64, line_height: f64) -> bool {
    if line_height.is_nan() || line_height <= 0.0 || content_height.is_nan() || content_height <= 0.0 {
        return false;
    }
    content_height > line_height * (USER_MESSAGE_FOLD_LINES + MIN_HIDDEN_LINES - 0.5)
}
