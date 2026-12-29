//! Main's filter as the floor below the rules of this app: they get what main shows, and can only hide more.
//!
//! Main replaces the whole text when one part of it is unsafe. This app keeps the sentences of such a text that
//! cannot hold a value, so that one line does not hide a report (`.orch/ELECTRON-DEFECTS.md`).

use crate::masking::main_filter::{ENCODED_TEXT_REDACTION, PATH_MASK, Shown, Surface, normalized, shown_by_main};
use crate::masking::shown_by_both::{shown_by_both, words};
use crate::masking::unchanged_texts::{Rules, filter_once};
use crate::safe_text::{ts_is_recovery_phrase, without_ansi};

/// How often the rules may change what they made of the text themselves.
const MAX_ROUNDS: usize = 5;

/// What both main and the rules of this app (`own`) show of `value`. Each of them reads the text itself: what one
/// writes in place of a value would mislead the other. Neither changes the result once more. `own` is always the
/// same for a surface: what it leaves as it is is not read twice.
pub(crate) fn above_main(value: &str, surface: Surface, own: impl Fn(&str) -> String) -> String {
    filter_once(value, Rules::Both, surface, || read_above_main(value, surface, own), |shown| shown == value)
        .unwrap_or_else(|| value.to_owned())
}

fn read_above_main(value: &str, surface: Surface, own: impl Fn(&str) -> String) -> String {
    let plain = without_ansi(value);
    let mut text = plain.replace("\r\n", "\n").replace('\r', "\n");
    // Main reads the colors of a terminal as text, and hides more for them.
    if plain.len() < value.len()
        && let Shown::Nothing(placeholder) = shown_by_main(value, surface)
    {
        text = only_sentences(&text, placeholder);
    }
    if !surface.hide_paths
        && let Shown::Nothing(placeholder) = shown_by_main(value, Surface { hide_paths: true, ..surface })
        && !matches!(shown_by_main(value, surface), Shown::Nothing(_))
    {
        // Main hides the text for a path beside a tab or the like. A report keeps its paths, and here no values.
        text = hide_lines(&text, placeholder, may_be_value_line);
    }
    let mut placeholder = ENCODED_TEXT_REDACTION;
    for _ in 0..MAX_ROUNDS {
        let safe = match shown_with_paths(&text, surface) {
            Shown::Text(safe) => safe,
            Shown::Unread(safe) => {
                // Main's patterns hold here too. Only what it would have decoded is not known.
                let lines = hide_lines(&text, ENCODED_TEXT_REDACTION, may_be_value_line);
                if lines != text {
                    text = lines;
                    continue;
                }
                safe
            }
            Shown::Nothing(mask) => {
                placeholder = mask;
                let sentences = only_sentences(&text, mask);
                if sentences != text {
                    text = sentences;
                    continue;
                }
                sentences
            }
        };
        let shown = own(&text);
        // The rules of this app too can refuse the whole text for one line of it.
        if shown.starts_with("[REDACTED") && shown.trim_end().find(']') == Some(shown.trim_end().len() - 1) {
            let sentences = only_sentences(&text, shown.trim_end());
            if sentences != text && sentences.trim() != shown.trim_end() {
                text = sentences;
                continue;
            }
        }
        // Neither hides anything. Main still drops marks: `mcp__mail__send` is `mcpmailsend` there.
        if shown == text && safe == normalized(&text) {
            return text;
        }
        let mine = shown_by_both(&shown, &safe);
        // Main decodes `&#112;`, `%70` and `pass**word**`, and its words are others then.
        let is_mine = mine == shown || has_same_words(&text, &normalized(&text));
        if is_mine && mine == text {
            return mine;
        }
        // The masks of this app may be no text that main shows, and its own are.
        let is_shown = |text: &str| !matches!(shown_with_paths(text, surface), Shown::Nothing(_));
        let next = if is_mine && is_shown(&mine) { mine } else { shown_by_both(&safe, &shown) };
        if next == text {
            return next;
        }
        text = next;
    }
    placeholder.to_owned()
}

/// Main's text. It may hide nearly all for a path that a report keeps (`"/session" : "/bots"`), and only the paths
/// when they are gone.
fn shown_with_paths(text: &str, surface: Surface) -> Shown {
    let shown = shown_by_main(text, surface);
    if !surface.hide_paths
        && matches!(shown, Shown::Nothing(_))
        && let Shown::Text(safe) = shown_by_main(text, Surface { hide_paths: true, ..surface })
    {
        return Shown::Text(safe);
    }
    shown
}

fn has_same_words(a: &str, b: &str) -> bool {
    let (of_a, of_b) = (words(a), words(b));
    of_a.len() == of_b.len() && of_a.into_iter().zip(of_b).all(|(in_a, in_b)| a[in_a] == b[in_b])
}

/// `text` with `placeholder` in place of every line that may hold a value or its name.
fn only_sentences(text: &str, placeholder: &str) -> String {
    hide_lines(text, placeholder, |line| !is_sentence(line))
}

/// `text` with `placeholder` in place of every line that `hides`, and of the one below a label.
fn hide_lines(text: &str, placeholder: &str, hides: impl Fn(&str) -> bool) -> String {
    let mut shown: Vec<&str> = Vec::new();
    // Whether the last line with text ends as a label does: the next one may be its value.
    let mut is_named = false;
    for line in text.split(['\n', '\r', '\u{2028}', '\u{2029}']) {
        let is_blank = line.trim().is_empty();
        let hides = !is_blank && line != placeholder && (is_named || hides(line));
        if line.contains(char::is_alphanumeric) {
            let end = line.trim_end_matches(|ch: char| !ch.is_alphanumeric() && !matches!(ch, ':' | '='));
            let name = end.trim_end_matches([':', '=']);
            is_named = name.len() + 1 == end.len() && !name.split_whitespace().next_back().is_some_and(is_opaque);
        }
        if !hides && line != placeholder {
            shown.push(if is_blank { "" } else { line });
            continue;
        }
        // One placeholder for what was hidden together, blank lines in between included.
        let filled = shown.iter().rposition(|line| !line.is_empty()).filter(|at| shown[*at] == placeholder);
        match filled {
            Some(at) => shown.truncate(at + 1),
            None => shown.push(placeholder),
        }
    }
    shown.join("\n")
}

/// Whether a value may stand in a line of a report: not in ordinary text, source code and paths.
fn may_be_value_line(line: &str) -> bool {
    let line = line.trim();
    let is_path = |word: &str| word.contains(['/', '\\']) && !word.contains(r"\n") && path_of_report(word) == word;
    let of_word = |byte: u8| byte.is_ascii_alphanumeric() || b"+/=_.-\"'`*>".contains(&byte);
    line.split_whitespace().any(|word| !is_path(word) && (is_opaque(word) || word.contains(r"\n")))
        || line.split([':', '=']).any(|part| part.split_whitespace().next_back().is_some_and(names_credential))
        || has_word_list(line)
        || (!is_path(line) && line.bytes().any(|byte| byte.is_ascii_alphanumeric()) && line.bytes().all(of_word))
}

/// Whether a line is a sentence of plain words: none of them can be a value, and none names a credential.
fn is_sentence(line: &str) -> bool {
    /// Words of a sentence that no recovery phrase has: its words have three letters or more.
    const JOINTS: &[&str] =
        &["a", "an", "the", "is", "are", "was", "were", "to", "of", "in", "on", "at", "by", "it", "as", "no", "be"];
    const MAX_WORD: usize = 20;
    let words = || line.split_whitespace().map(|word| word.trim_matches(|ch: char| !ch.is_alphanumeric()));
    let is_plain = |word: &str| {
        let digits = word.bytes().filter(u8::is_ascii_digit).count();
        let parts = || word.split(['-', '\'', '’', '/']);
        word.chars().count() <= MAX_WORD
            && (digits <= 3 && (digits == word.len() || (digits > 0 && word.len() <= 4))
                || parts().all(|part| part.chars().all(char::is_alphabetic) && has_plain_case(part)))
            && !parts().any(names_credential)
    };
    // `Nothing \*else\* was found.`
    let has_backslash = line.split('\\').skip(1).any(|rest| !rest.starts_with(|ch: char| ch.is_ascii_punctuation()));
    words().count() >= 2
        && line.trim_end().ends_with(['.', ':', '!', '?'])
        && words().all(is_plain)
        && (words().any(|word| JOINTS.iter().any(|joint| word.eq_ignore_ascii_case(joint)))
            || (words().count() >= 3
                && line.starts_with(char::is_uppercase)
                && line.trim_end().ends_with(['.', '!', '?'])))
        && !line.trim().contains(|ch: char| ch.is_control())
        && !line.contains(['=', '%', '&', '$', '<', '[', '"', '`'])
        && !line.trim_end().trim_end_matches(':').contains(':')
        && !has_backslash
        && !has_word_list(line)
}

/// What a report shows of an absolute path that main hides with the rest of its line. The path stays, and what
/// follows it as long as nothing there can be a value.
pub(crate) fn path_of_report(found: &str) -> String {
    let bytes = found.as_bytes();
    let is_drive = bytes.get(1) == Some(&b':');
    let host = found.strip_prefix(r"\\").map(|rest| rest.split('\\').next().unwrap_or_default());
    let is_share = host.is_some_and(|host| {
        host.len() > 1
            && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".-_$".contains(&byte))
            && found[2 + host.len()..].strip_prefix('\\').is_some_and(|rest| rest.starts_with(char::is_alphanumeric))
            && !found.split('\\').any(is_opaque)
            // `\\nname\nnext` is two written line breaks.
            && !found.split('\\').filter(|part| !part.is_empty()).all(|part| part.starts_with(['n', 'r', 't']))
            && !found.split('\\').any(|part| matches!(part, "n" | "r" | "t"))
    });
    if host.is_some() && !is_share {
        // The written line breaks of a JSON string, and no path.
        return PATH_MASK.to_owned();
    }
    let ends = |ch: char| ch.is_whitespace() || (ch == '\\' && !is_drive && !is_share);
    let (path, rest) = found.split_at(found.find(ends).unwrap_or(found.len()));
    let mut named = false;
    let may_hold_value = |part: &str| {
        let holds = named && is_opaque(part);
        named = names_credential(part);
        holds
    };
    // `/src/main.rs:12:3` and `file:///src`.
    let mut places = path[if is_drive { 2 } else { 0 }..].split(':').skip(1);
    // `x:\nq7Zp0xW3vN8mT2` is a written line break.
    let after_drive = if is_drive { found[2..].trim_start_matches('\\') } else { "" };
    if after_drive.starts_with(['n', 'r', 't'])
        && (bytes[0].is_ascii_lowercase() || after_drive.split('\\').any(is_opaque))
    {
        return PATH_MASK.to_owned();
    }
    if places.any(|place| {
        !place.starts_with("//") && !place.bytes().all(|byte| byte.is_ascii_digit() || b"-.,".contains(&byte))
    }) || path.contains('=')
        || path.split(['/', '\\', ':']).any(may_hold_value)
    {
        return PATH_MASK.to_owned();
    }
    let mut words = rest.split(|ch: char| ch.is_whitespace() || matches!(ch, '\\' | '/'));
    let is_label = |rest: &str| {
        let mut parts = rest.split([':', '=']);
        parts.next_back();
        parts.any(|part| part.split_whitespace().next_back().is_some_and(names_credential))
    };
    if is_label(rest) || rest.contains(r"\n") || words.any(is_opaque) || is_word_list(rest) {
        return format!("{path} {PATH_MASK}");
    }
    found.to_owned()
}

/// A word of letters and digits as keys and passwords are, or a long number.
pub(crate) fn is_opaque(word: &str) -> bool {
    word.split(|ch: char| !ch.is_alphanumeric()).any(|part| {
        let digits = part.bytes().filter(u8::is_ascii_digit).count();
        // `utf8`, `ed25519`, `step12`: only the end has digits.
        let numbered = part.trim_end_matches(|ch: char| ch.is_ascii_digit()).chars().all(char::is_alphabetic);
        if digits == part.len() { digits >= 6 } else { digits > 0 && part.len() >= 8 && !numbered }
    })
}

/// Words in small letters and nothing else, as a recovery phrase has them.
fn is_word_list(text: &str) -> bool {
    let words = text.split_whitespace();
    ts_is_recovery_phrase(text)
        || (words.clone().count() >= 6
            && words
                .clone()
                .all(|word| (3..=8).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_lowercase())))
}

/// Eight words in small letters in a row that all could be of a recovery phrase.
fn has_word_list(line: &str) -> bool {
    let is_part = |word: &str| (3..=8).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_lowercase());
    let mut row = 0;
    line.split_whitespace().any(|word| {
        row = if is_part(word.trim_end_matches(',')) { row + 1 } else { 0 };
        row == 8
    })
}

/// `word`, `Word` or `WORD`.
fn has_plain_case(word: &str) -> bool {
    let mut letters = word.chars();
    let first = letters.next();
    letters.clone().all(|letter| !letter.is_uppercase())
        || (first.is_some_and(char::is_uppercase) && letters.all(|letter| !letter.is_lowercase()))
}

fn names_credential(word: &str) -> bool {
    const PARTS: &[&str] = &[
        "auth",
        "bearer",
        "code",
        "cookie",
        "credential",
        "cvv",
        "key",
        "login",
        "mnemonic",
        "otp",
        "passw",
        "passp",
        "passc",
        "passk",
        "phrase",
        "pin",
        "pwd",
        "secret",
        "seed",
        "session",
        "signature",
        "token",
        "wallet",
    ];
    let word = word.to_lowercase();
    PARTS.iter().any(|part| if part.len() > 3 { word.contains(part) } else { word.trim_end_matches('s') == *part })
}
