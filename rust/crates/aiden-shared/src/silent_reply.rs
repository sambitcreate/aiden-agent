//! When a Bot's reply means "nothing to say" (`isSilentReply` and `mayBecomeSilentReply` in
//! `renderer/shared/bot-live.ts`).

use crate::js::{is_js_whitespace, trim};

/// The exact reply a routine gives when it has nothing new; kept, never shown.
pub const BOT_SILENT_REPLY: &str = "[SILENT]";

/// In UTF-16 units, as JavaScript counts.
const MAX_LENGTH: usize = 32;
const PHRASES: [&str; 5] = ["silent", "no update", "no updates", "routine no update", "no reply"];

fn is_short(text: &str) -> bool {
    text.encode_utf16().count() <= MAX_LENGTH
}

fn opens_like_a_marker(text: &str) -> bool {
    text.starts_with(['(', '[', '<', '{', '`'])
}

/// `no-reply`, `ROUTINE_NO_UPDATE`: words of ASCII letters joined by single `_` or `-`.
fn is_joined_token(text: &str) -> bool {
    text.contains(['_', '-'])
        && text.split(['_', '-']).all(|word| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_alphabetic()))
}

/// Lower case, with every run of anything but ASCII letters and digits as one space.
fn normalized(text: &str) -> String {
    let lower = text.to_lowercase();
    lower
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether `text` is `[SILENT]` or a short marker that looks like it, such as `[silent]`,
/// `[NO_UPDATE]`, `(no update)`, `[[]]` or `<!-- routine_no_update -->`. Short prose is not.
///
/// For the person's own turns compare with [`BOT_SILENT_REPLY`] instead: there only the exact token
/// hides an answer.
pub fn is_silent_reply(text: &str) -> bool {
    let trimmed = trim(text);
    if trimmed.is_empty() || !is_short(trimmed) {
        return false;
    }
    if trimmed == BOT_SILENT_REPLY {
        return true;
    }
    if trimmed.chars().all(|c| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>') || is_js_whitespace(c)) {
        return true;
    }
    (opens_like_a_marker(trimmed) || is_joined_token(trimmed)) && PHRASES.contains(&normalized(trimmed).as_str())
}

/// Whether a reply still being written may become a silent one, so that it is not shown yet.
pub fn may_become_silent_reply(text: &str) -> bool {
    let trimmed = trim(text);
    if !opens_like_a_marker(trimmed) || !is_short(trimmed) {
        return false;
    }
    let words = normalized(trimmed);
    is_silent_reply(trimmed) || PHRASES.iter().any(|phrase| phrase.starts_with(&words))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_that_look_like_silent_are_silent() {
        for text in [
            "[SILENT]",
            " [SILENT]\n",
            "[silent]",
            "(silent)",
            "[[SILENT]]",
            "[NO_UPDATE]",
            "(no update)",
            "no-reply",
            "ROUTINE_NO_UPDATE",
            "{no updates}",
            "`[SILENT]`",
            "[]",
            "[[ ]]",
            "<!-- routine_no_update -->",
        ] {
            assert!(is_silent_reply(text), "{text:?}");
        }
    }

    #[test]
    fn short_prose_is_not_silent() {
        for text in [
            "",
            "  ",
            "silent",
            "No reply.",
            "No updates today.",
            "Silent mode is on.",
            "no--reply",
            "-no-reply",
            "no reply",
            "[Done]",
            "``",
            "[SILENT] extra detail",
            "[SILENT]\nAdditional text",
            "[                 silent                 ]",
        ] {
            assert!(!is_silent_reply(text), "{text:?}");
        }
    }

    #[test]
    fn a_reply_heading_for_silence_waits_and_any_other_shows() {
        for held in [
            "[",
            "[[",
            "[SIL",
            "[silent",
            "[silent]",
            "[[SILENT]]",
            "[NO_UP",
            "[NO_UPDATE]",
            "(no ",
            "(no update)",
            "[[]]",
            "<!-- ",
            "<!-- routine_no",
            "`[SIL",
        ] {
            assert!(may_become_silent_reply(held), "{held:?}");
        }
        let long = format!("[{}]", "a".repeat(33));
        for shown in [
            "",
            "[Done]",
            "[link](https://example.com)",
            "[SILENT] extra detail",
            "No reply.",
            "No updates today.",
            "Silent mode is on.",
            "no-reply",
            &long,
        ] {
            assert!(!may_become_silent_reply(shown), "{shown:?}");
        }
    }
}
