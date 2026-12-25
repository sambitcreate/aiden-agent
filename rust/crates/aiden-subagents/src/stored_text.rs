//! Helper text in the files that Electron and this app share.
//!
//! Both refuse a file of helper runs when its text is not what their own filter would leave.
//! - Text that Electron, or an earlier version of this app, saved under narrower credential rules is
//!   filtered again as it is read ([`filter_saved_run`], [`filter_saved_database`]); new
//!   writes still have to be filtered already.
//!   Where the filter would hide a whole text, only the lines that cause it are hidden
//!   ([`Filter::settled_by_lines`]).
//! - What this app masks is written so that main's filter leaves it alone ([`as_electron_masks`]).

use std::sync::LazyLock;

use aiden_shared::credential_text::mask_every_listed_assignment;
use regex::Regex;
use serde_json::Value;

use crate::run_store_v2::{MAX_BACKGROUND_STEER_CHARS_V2, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2};
use crate::safe_text::{
    ENCODED_TEXT_REDACTION, MARKDOWN_CONTENT_REDACTION, mask_snapshot_values, mask_values,
    sanitize_subagent_snapshot_text, sanitize_subagent_text,
};
use crate::structured_output::{js_len, js_prefix};
use crate::wire::{
    MAX_SUBAGENT_ACTIVITY_CHARS, MAX_SUBAGENT_ERROR_CHARS, MAX_SUBAGENT_LABEL_CHARS, MAX_SUBAGENT_LATEST_TEXT_CHARS,
    MAX_SUBAGENT_TASK_PREVIEW_CHARS, MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS, MAX_SUBAGENT_WARNING_CHARS,
};

const REMOVED: &str = "[REDACTED TEXT]";
/// The places hidden one by one in a text. What follows the last of them is hidden as a whole.
const MAX_HIDDEN_PARTS: usize = 64;

/// Masks the names main masks, and frees a masked name from the marks around it, whose other half
/// often went with the value: main reads `` `API_KEY: [REDACTED] `` as a disguised name and refuses it.
pub(crate) fn as_electron_masks(text: &str) -> String {
    static OPENED_NAME: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r#"(?m)(^|[\s:=,;{}\[\]])([(`*~"']+)([A-Za-z0-9_.-]+)[`*~]*([ \t]*[:=][ \t]*\[REDACTED)"#).ok()
    });
    let masked = mask_every_listed_assignment(text);
    let Some(opened) = OPENED_NAME.as_ref().filter(|_| masked.contains("[REDACTED")) else { return masked };
    opened
        .replace_all(&masked, |found: &regex::Captures<'_>| {
            let bracket = if found[2].contains('(') { "( " } else { "" };
            format!("{}{bracket}{}{}", &found[1], &found[3], &found[4])
        })
        .into_owned()
}

/// `indentedEnvironmentValueEnd`: the end of the indented lines below the line break at `end`, which
/// belong to the value above. Blank lines count only when more indented lines follow.
pub(crate) fn indented_block_end(value: &str, end: usize) -> usize {
    let mut block_end = end;
    let Some(first) = value[end..].find('\n') else { return end };
    let mut at = end + first + 1;
    for line in value[at..].split_inclusive('\n') {
        let text = line.trim_end_matches(['\r', '\n']);
        if text.starts_with([' ', '\t']) {
            block_end = at + text.len();
        } else if !text.is_empty() || block_end == end {
            break;
        }
        at += line.len();
    }
    block_end
}

/// The filter a text is saved through.
#[derive(Clone, Copy)]
struct Filter {
    /// All of it. It hides a whole text for one place that a mask would not cover.
    whole: fn(&str) -> String,
    /// Only the masks it puts in place of a value.
    values: fn(&str) -> String,
}

const SNAPSHOT: Filter = Filter { whole: sanitize_subagent_snapshot_text, values: mask_snapshot_values };
const REPORT: Filter = Filter { whole: sanitize_subagent_text, values: |text| mask_values(text, false) };
/// A task is in a run, in its manifest and, for a background run, in both again under the other
/// filter. One filter for all of them keeps the copies equal.
const TASK: Filter = Filter {
    whole: |text| sanitize_subagent_text(&sanitize_subagent_snapshot_text(text)),
    values: |text| mask_values(&mask_snapshot_values(text), false),
};

impl Filter {
    /// The text it leaves, within `max` characters, that it would leave as it is the next time.
    /// `None` when there is none, or when it hides the whole text for a part of it.
    fn settled(self, text: &str, max: usize) -> Option<String> {
        let mut safe = (self.whole)(text);
        if safe == text {
            return Some(safe);
        }
        for _ in 0..4 {
            if [MARKDOWN_CONTENT_REDACTION, ENCODED_TEXT_REDACTION].contains(&safe.as_str()) {
                return None;
            }
            // A mask can be longer than what it hides.
            if js_len(&safe) > max {
                safe = js_prefix(&safe, max);
            }
            let again = (self.whole)(&safe);
            if again == safe && !safe.trim().is_empty() {
                return Some(safe);
            }
            safe = again;
        }
        None
    }

    /// `text` with only the lines hidden for which this filter would hide all of it: an answer that
    /// Electron shows must not be lost for one line of it.
    fn settled_by_lines(self, text: &str, max: usize) -> String {
        let masked = (self.values)(text);
        let mut lines: Vec<&str> = masked.split('\n').collect();
        let settles = |lines: &[&str]| self.settled(&lines.join("\n"), max).is_some();
        let mut settled_lines = 0;
        for _ in 0..MAX_HIDDEN_PARTS {
            if let Some(safe) = self.settled(&lines.join("\n"), max) {
                return safe;
            }
            // The first line that the lines above it cannot be shown with.
            let mut end = lines.len();
            while end - settled_lines > 1 {
                let middle = settled_lines + (end - settled_lines) / 2;
                if settles(&lines[..middle]) { settled_lines = middle } else { end = middle }
            }
            let mut hidden = lines_refused_with_the_last(&lines[..end], settles);
            for line in hidden.clone() {
                // The first lines of a wrapped secret can be refused without the rest of it.
                if ends_in_a_long_word(lines[line]) {
                    let rest = lines[line + 1..].iter().take_while(|next| is_one_word(next.trim())).count();
                    hidden.extend(line + 1..=line + rest);
                }
            }
            settled_lines = settled_lines.min(hidden[0]);
            hidden.sort_unstable();
            hidden.dedup();
            // One mask for lines that follow each other.
            for &line in hidden.iter().rev() {
                if hidden.contains(&(line + 1)) {
                    lines.remove(line + 1);
                }
                lines[line] = REMOVED;
            }
        }
        lines.truncate(settled_lines);
        lines.push(REMOVED);
        self.settled(&lines.join("\n"), max).unwrap_or_else(|| REMOVED.to_owned())
    }
}

/// The last of `lines`, and those of the lines above it without which it could be shown: a secret can
/// be wrapped over several. In order, never empty.
fn lines_refused_with_the_last(lines: &[&str], settles: impl Fn(&[&str]) -> bool) -> Vec<usize> {
    let last = lines.len() - 1;
    let refused = |above: &[usize]| {
        let mut shown: Vec<&str> = above.iter().map(|line| lines[*line]).collect();
        shown.push(lines[last]);
        !settles(&shown)
    };
    let mut above: Vec<usize> = (0..last).collect();
    let mut step = above.len();
    while step > 0 && !above.is_empty() {
        let mut at = 0;
        while at < above.len() {
            let mut fewer = above.clone();
            fewer.drain(at..above.len().min(at + step));
            if refused(&fewer) { above = fewer } else { at += step }
        }
        step /= 2;
    }
    above.push(last);
    above
}

/// One unbroken word in the letters that encodings use.
fn is_one_word(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "+/_=%\\&#;.-".contains(c))
}

fn ends_in_a_long_word(line: &str) -> bool {
    line.split_whitespace().next_back().is_some_and(|word| word.len() >= 12 && is_one_word(word))
}

/// `text` filtered again, within `max` characters, or `None` when it already is.
fn filtered_again(text: &str, max: usize, filter: Filter) -> Option<String> {
    let safe = filter.settled(text, max).unwrap_or_else(|| {
        // Neither app saves a control character, and one can split a secret.
        if text.contains(|c: char| c.is_control() && c != '\n') {
            return REMOVED.to_owned();
        }
        filter.settled_by_lines(text, max)
    });
    (safe != text).then_some(safe)
}

/// Filters a saved text again. False when nothing but a mask is left of it: the whole text hid a
/// secret, which no version of the filter lets through.
fn refilter(text: &mut Value, max: usize, filter: Filter) -> bool {
    let Some(safe) = text.as_str().and_then(|text| filtered_again(text, max, filter)) else { return true };
    let readable = !(safe.starts_with("[REDACTED") && safe.find(']') == Some(safe.len() - 1));
    *text = Value::String(safe);
    readable
}

/// Filters every text of a saved run (V1 or V2) again. False when one of them was all secret.
pub(crate) fn filter_saved_run(run: &mut Value) -> bool {
    let mut readable = true;
    for (key, max) in [
        ("label", MAX_SUBAGENT_LABEL_CHARS),
        ("activity", MAX_SUBAGENT_ACTIVITY_CHARS),
        ("latestText", MAX_SUBAGENT_LATEST_TEXT_CHARS),
        ("terminalMarkdown", MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS),
        ("error", MAX_SUBAGENT_ERROR_CHARS),
    ] {
        if let Some(text) = run.get_mut(key) {
            readable &= refilter(text, max, SNAPSHOT);
        }
    }
    if let Some(task) = run.get_mut("taskPreview") {
        readable &= refilter(task, MAX_SUBAGENT_TASK_PREVIEW_CHARS, TASK);
    }
    for warning in run.get_mut("warnings").and_then(Value::as_array_mut).into_iter().flatten() {
        readable &= refilter(warning, MAX_SUBAGENT_WARNING_CHARS, SNAPSHOT);
    }
    readable
}

/// Filters every text of a saved V2 database again.
pub(crate) fn filter_saved_database(database: &mut Value) {
    fn items<'a>(database: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> {
        database.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten()
    }
    for run in items(database, "snapshots") {
        filter_saved_run(run);
    }
    for manifest in items(database, "manifests") {
        filter_saved_manifest(manifest);
    }
    for run in items(database, "backgroundRuns") {
        if let Some(snapshot) = run.get_mut("snapshot") {
            filter_saved_run(snapshot);
        }
        if let Some(manifest) = run.get_mut("manifest") {
            filter_saved_manifest(manifest);
        }
        if let Some(report) = run.get_mut("terminalReport") {
            refilter(report, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2, REPORT);
        }
        for steer in items(run, "steering") {
            if let Some(instruction) = steer.get_mut("instruction") {
                refilter(instruction, MAX_BACKGROUND_STEER_CHARS_V2, REPORT);
            }
        }
    }
}

fn filter_saved_manifest(manifest: &mut Value) {
    if let Some(task) = manifest.get_mut("task") {
        refilter(task, MAX_SUBAGENT_TASK_PREVIEW_CHARS, TASK);
    }
}
