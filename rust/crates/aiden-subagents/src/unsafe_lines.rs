//! Hides the lines of a text that no redactor can make safe, and keeps the others.
//!
//! Main replaces the whole text (`renderer/shared/subagent-safe-text.ts`), so one line of a report hides
//! all of it (`.orch/ELECTRON-DEFECTS.md`).

use std::ops::Range;

/// Longer text is not searched for the lines that hide something together.
const MAX_SEARCHED_BYTES: usize = 128 * 1024;
/// The most groups of lines that are searched for.
const MAX_GROUPS: usize = 4;

/// `text` with `placeholder` in place of every line that `is_unsafe`, and of every group of lines that is
/// so together. A wrapped encoding goes on beyond the lines that give it away: the lines around them go too,
/// up to one that `is_prose`. All of the text is replaced when that is not enough.
pub(crate) fn hide_unsafe_lines(
    text: &str,
    placeholder: &str,
    is_prose: fn(&str) -> bool,
    is_unsafe: impl Fn(&str) -> bool,
) -> String {
    if !is_unsafe(text) {
        return text.to_owned();
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.len() == 1 {
        return placeholder.to_owned();
    }
    let mut at = 0;
    while at < lines.len() {
        if is_unsafe(lines[at]) {
            let part = is_encoded_part(lines[at]);
            at = hide_group(&mut lines, at..at + 1, placeholder, |line| part && is_encoded_part(line));
        }
        at += 1;
    }
    for _ in 0..=MAX_GROUPS {
        let shown = lines.join("\n");
        if !is_unsafe(&shown) {
            return shown;
        }
        if shown.len() > MAX_SEARCHED_BYTES {
            break;
        }
        // The shortest beginning that is unsafe, and the shortest end of it.
        let end = first(1, lines.len(), |end| is_unsafe(&lines[..end].join("\n")));
        let start = end - first(1, end, |rest| is_unsafe(&lines[end - rest..end].join("\n")));
        hide_group(&mut lines, start..end, placeholder, |line| !line.is_empty() && !is_prose(line));
    }
    placeholder.to_owned()
}

/// Put `placeholder` in the place of these lines and of those next to them that `belong`. Returns its place.
fn hide_group<'a>(
    lines: &mut Vec<&'a str>,
    group: Range<usize>,
    placeholder: &'a str,
    belongs: impl Fn(&str) -> bool,
) -> usize {
    // `K=[REDACTED]` may be the end of an encoding.
    let belongs = |line: &&&str| **line == placeholder || line.split('[').next().is_some_and(&belongs);
    let start = group.start - lines[..group.start].iter().rev().take_while(belongs).count();
    let end = group.end + lines[group.end..].iter().take_while(belongs).count();
    lines.splice(start..end, [placeholder]);
    start
}

/// One word of the letters that encodings use, whatever is around it.
fn is_encoded_part(line: &str) -> bool {
    let word = line.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '=');
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+/=_-".contains(&byte))
}

/// The first number in `low..=high` for which `holds`, when it holds for every later one and for `high`.
fn first(mut low: usize, mut high: usize, holds: impl Fn(usize) -> bool) -> usize {
    while low < high {
        let middle = usize::midpoint(low, high);
        if holds(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    high
}

/// `clean` of `text`, whose control characters show as spaces. A line that would show another credential
/// without them (`pass\u{1}word=x`) becomes `placeholder`.
pub(crate) fn clean_without_control_splits(
    text: &str,
    placeholder: &str,
    is_control: fn(char) -> bool,
    clean: impl Fn(&str) -> String,
) -> String {
    let spaced = |text: &str| text.replace(is_control, " ");
    let shown = clean(&spaced(text));
    if !text.contains(is_control) {
        return shown;
    }
    let squash = |text: &str| -> String { text.chars().filter(|ch| !ch.is_whitespace()).collect() };
    let is_split = |text: &str, shown: &str| squash(&clean(&text.replace(is_control, ""))) != squash(shown);
    if !is_split(text, &shown) {
        return shown;
    }
    let hide = |line: &str| {
        let split = line.contains(is_control) && is_split(line, &clean(&spaced(line)));
        if split { placeholder.to_owned() } else { line.to_owned() }
    };
    let text = text.split('\n').map(hide).collect::<Vec<_>>().join("\n");
    let shown = clean(&spaced(&text));
    if is_split(&text, &shown) { placeholder.to_owned() } else { shown }
}
