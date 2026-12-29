//! The rules of a redactor on a text whose names and quotes stand behind backslashes.
//!
//! Main takes the backslashes out of a whole text before it reads it (`normalizeMarkdownEscapes`,
//! `renderer/shared/subagent-safe-text.ts`). Here a line keeps them unless a secret is found below them.

use aiden_shared::credential_text::without_markdown_escapes;

/// `value` after `hide`, which replaces the secrets of every line. A line with a secret that is found below its
/// backslashes is shown without them, as main shows it.
pub(crate) fn hide_below_escapes(value: &str, hide: impl Fn(&str) -> String) -> String {
    let mut safe = value.to_owned();
    // Before the text itself is read: there a backslash belongs to the value, which then ends at its first blank.
    // Main removes one backslash, and refuses a text that hides a secret below more of them.
    for whole_run in [false, true] {
        let Some(read) = without_markdown_escapes(&safe, whole_run) else { continue };
        let shown = hide(&read);
        if shown == read {
            continue;
        }
        safe = with_shown_lines(&safe, &read, &shown);
    }
    hide(&safe)
}

/// `text` with the lines of `shown` that differ from those of `read`, which is `text` without its backslashes.
fn with_shown_lines(text: &str, read: &str, shown: &str) -> String {
    let [text, read, shown] = [text, read, shown].map(|text| text.split('\n').collect::<Vec<_>>());
    if text.len() != read.len() {
        return shown.join("\n");
    }
    let mut lines = shown.clone();
    if shown.len() == read.len() {
        for (at, line) in lines.iter_mut().enumerate() {
            if *line == read[at] {
                *line = text[at];
            }
        }
        return lines.join("\n");
    }
    // Lines of a hidden block are gone: the ones in front of it and behind it stay.
    let front = read.iter().zip(&shown).take_while(|(read, shown)| read == shown).count();
    let most = read.len().min(shown.len()) - front;
    let behind = read.iter().rev().zip(shown.iter().rev()).take(most).take_while(|(read, shown)| read == shown).count();
    lines[..front].copy_from_slice(&text[..front]);
    let (to, from) = (lines.len() - behind, text.len() - behind);
    lines[to..].copy_from_slice(&text[from..]);
    lines.join("\n")
}
