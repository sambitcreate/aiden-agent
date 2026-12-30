//! What a desktop banner may say (`main/services/notification-preview.ts`, #1197).
//!
//! With previews off, only the title and a fixed phrase. With previews on, the start of the text
//! as one plain line: no Markdown, no characters that turn the reading order, and no credentials.

use std::sync::LazyLock;

use regex::Regex;

use crate::credential_text::sanitize_credential_text;

/// How much of a text is read, in UTF-16 units.
pub const NOTIFICATION_PREVIEW_MAX_SCAN_CHARS: usize = 8192;
/// The longest title.
pub const NOTIFICATION_TITLE_MAX_CHARS: usize = 80;
/// The longest body.
pub const NOTIFICATION_BODY_MAX_CHARS: usize = 120;

/// `NotificationEventCategory`: what happened, which decides the fixed phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationCategory {
    NeedsInput,
    Error,
    TimedOut,
    ScheduledTask,
    BotUpdate,
    GoalDone,
    GoalPaused,
}

impl NotificationCategory {
    /// `fixedNotificationBody`: the phrase shown with previews off, or when the text is empty.
    #[must_use]
    pub const fn fixed_body(self) -> &'static str {
        match self {
            Self::NeedsInput => "Needs your input",
            Self::Error => "Stopped with an error",
            Self::TimedOut => "Timed out",
            Self::ScheduledTask | Self::BotUpdate | Self::GoalDone | Self::GoalPaused => "New update in chat",
        }
    }
}

/// `FormattedNotificationPayload`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedNotification {
    pub title: String,
    pub body: String,
}

/// `formatNotificationPayload`: a title and a body as a banner may show them.
#[must_use]
pub fn format_notification(
    title: &str,
    title_fallback: &str,
    body: &str,
    category: NotificationCategory,
    previews: bool,
) -> FormattedNotification {
    FormattedNotification {
        title: format_notification_title(title, title_fallback),
        body: format_notification_body(body, category, previews, NOTIFICATION_BODY_MAX_CHARS),
    }
}

/// `sanitizeNotificationTitle`: the title is cleaned also when previews are off.
#[must_use]
pub fn format_notification_title(raw: &str, fallback: &str) -> String {
    let line = plain_notification_line(raw);
    clip(if line.is_empty() { fallback } else { &line }, NOTIFICATION_TITLE_MAX_CHARS)
}

/// `formatNotificationBody`.
#[must_use]
pub fn format_notification_body(raw: &str, category: NotificationCategory, previews: bool, max: usize) -> String {
    if !previews {
        return category.fixed_body().to_owned();
    }
    let line = plain_notification_line(raw);
    if line.is_empty() { category.fixed_body().to_owned() } else { clip(&line, max) }
}

/// The start of `raw` as one line without Markdown and credentials, not cut yet.
#[must_use]
pub fn plain_notification_line(raw: &str) -> String {
    let plain = strip_markdown(&strip_bidi_and_control(scanned(raw)));
    sanitize_credential_text(&plain).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first [`NOTIFICATION_PREVIEW_MAX_SCAN_CHARS`] UTF-16 units, without half a character.
fn scanned(raw: &str) -> &str {
    let mut units = 0;
    for (at, character) in raw.char_indices() {
        units += character.len_utf16();
        if units > NOTIFICATION_PREVIEW_MAX_SCAN_CHARS {
            return &raw[..at];
        }
    }
    raw
}

fn strip_bidi_and_control(text: &str) -> String {
    text.chars()
        .filter(|&c| {
            let bidi = matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}');
            !bidi && (matches!(c, '\t' | '\n' | '\r') || !c.is_control())
        })
        .collect()
}

#[allow(clippy::unwrap_used, reason = "constant patterns, all compiled by the tests")]
fn pattern(source: &str) -> Regex {
    Regex::new(source).unwrap()
}

macro_rules! patterns {
    ($($name:ident = $source:literal;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| pattern($source));)*
    };
}

patterns! {
    FENCE = r"^(?:`{3,}|~{3,})[^\n]*$";
    RULE = r"^(?:[-*_]\s*){3,}$";
    QUOTE = r"^\s*(?:>\s?)+";
    HEADING = r"^\s*#{1,6}\s+";
    BULLET = r"^\s*[-*+]\s+";
    IMAGE = r#"!\[([^\]]*)\]\([^)\s]*(?:\s+"[^"]*")?\)"#;
    LINK = r#"\[([^\]]+)\]\([^)\s]*(?:\s+"[^"]*")?\)"#;
    CODE = r"`+([^`\n]+)`+";
    STRONG = r"\*\*([^*\n]+)\*\*";
    STRUCK = r"~~([^~\n]+)~~";
    STRONG_LINE = r#"(^|[\s(\[{"'])__([^_\n]+)__"#;
    EMPHASIS = r#"(^|[\s(\[{"'])\*([^*\n]+)\*"#;
    EMPHASIS_LINE = r#"(^|[\s(\[{"'])_([^_\n]+)_"#;
}

/// `stripMarkdownLinear`.
fn strip_markdown(text: &str) -> String {
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = raw.trim();
        if FENCE.is_match(trimmed) || RULE.is_match(trimmed) {
            continue;
        }
        let line = QUOTE.replace(raw, "");
        let line = HEADING.replace(&line, "");
        lines.push(BULLET.replace(&line, "").into_owned());
    }
    let mut out = lines.join("\n");
    for mark in [&IMAGE, &LINK, &CODE] {
        out = mark.replace_all(&out, "$1").into_owned();
    }
    out.retain(|c| c != '`');
    for mark in [&STRONG, &STRUCK] {
        out = mark.replace_all(&out, "$1").into_owned();
    }
    for mark in [&STRONG_LINE, &EMPHASIS, &EMPHASIS_LINE] {
        out = unwrap_at_word_ends(mark, &out);
    }
    out
}

/// Unwraps `mark` where a word ends behind it, so `snake_case` names stay whole.
fn unwrap_at_word_ends(mark: &Regex, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut from) = (0, 0);
    while let Some(found) = mark.captures_at(text, from) {
        let (Some(whole), Some(before), Some(inner)) = (found.get(0), found.get(1), found.get(2)) else { break };
        let ends = text[whole.end()..].chars().next().is_none_or(|next| {
            next.is_whitespace() || matches!(next, ')' | ']' | '}' | '"' | '\'' | '.' | ',' | '!' | '?' | ';' | ':')
        });
        if ends {
            out.push_str(&text[copied..whole.start()]);
            out.push_str(before.as_str());
            out.push_str(inner.as_str());
            copied = whole.end();
            from = whole.end();
        } else {
            // The next try starts one character on, as a failed look-ahead does.
            from = whole.start() + text[whole.start()..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// `clipAtWordBoundary`: at most `max` characters, cut between words when half the room or more is used.
fn clip(text: &str, max: usize) -> String {
    let points: Vec<char> = text.chars().collect();
    if points.len() <= max {
        return text.to_owned();
    }
    let limit = max.saturating_sub(1);
    let slice = &points[..limit];
    let end = if points[limit] == ' ' {
        limit
    } else {
        slice.iter().rposition(|&c| c == ' ').filter(|&space| space > 0 && space >= limit / 2).unwrap_or(limit)
    };
    let kept: String = slice[..end].iter().collect();
    format!("{}…", kept.trim_end())
}
