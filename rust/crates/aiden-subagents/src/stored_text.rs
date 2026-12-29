//! Helper text in the files that Electron and this app share.
//!
//! Both refuse a file of helper runs when its text is not what their own filter would leave, and
//! Electron then opens none of the runs in it.
//! - Text that Electron, or an earlier version of this app, saved under other rules is filtered again
//!   as it is read ([`filter_saved_run`], [`filter_saved_database`]).
//! - What this app saves goes through main's own filter as well ([`saved_as_main_reads_it`]). Main
//!   hides more than this app shows: `**Status**: done`, or a path in a report. The window, the chat
//!   and the model keep the readable text.
//!
//! Where a filter would hide a whole text, only the lines that cause it are hidden
//! ([`Filter::settled_by_lines`]).

use serde_json::Value;

use crate::masking::main_filter::{
    CONTROL_SPLIT_REDACTION, ENCODED_TEXT_REDACTION, MARKDOWN_CONTENT_REDACTION, Shown, Surface, shown_by_main,
};
use crate::run_store_v2::{
    BackgroundSubagentRunV2, MAX_BACKGROUND_STEER_CHARS_V2, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2,
    SubagentPrivateRunManifestV2, parse_background_subagent_run_v2, parse_mutable_subagent_private_run_manifest_v2,
};
use crate::safe_text::{mask_snapshot_values, mask_values, sanitize_subagent_snapshot_text, sanitize_subagent_text};
use crate::structured_output::{js_len, js_prefix};
use crate::wire::{
    MAX_SUBAGENT_ACTIVITY_CHARS, MAX_SUBAGENT_ERROR_CHARS, MAX_SUBAGENT_LABEL_CHARS, MAX_SUBAGENT_LATEST_TEXT_CHARS,
    MAX_SUBAGENT_TASK_PREVIEW_CHARS, MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS, MAX_SUBAGENT_WARNING_CHARS,
    SubagentRunSnapshotV2, parse_subagent_run_snapshot_v2,
};

const REMOVED: &str = "[REDACTED TEXT]";
/// The places hidden one by one in a text. What follows the last of them is hidden as a whole.
const MAX_HIDDEN_PARTS: usize = 64;

/// The filter a text is saved through.
#[derive(Clone, Copy)]
struct Filter {
    /// All of it. It hides more than a value for one place that a mask would not cover.
    whole: fn(&str) -> String,
    /// Only the masks it puts in place of a value.
    values: fn(&str) -> String,
    /// The filters of main that must leave the text as it is.
    main: &'static [Surface],
}

const MAIN_SNAPSHOT: Surface = Surface { saved: true, hide_paths: true };
const MAIN_REPORT: Surface = Surface { saved: false, hide_paths: true };

const SNAPSHOT: Filter =
    Filter { whole: sanitize_subagent_snapshot_text, values: mask_snapshot_values, main: &[MAIN_SNAPSHOT] };
const REPORT: Filter =
    Filter { whole: sanitize_subagent_text, values: |text| mask_values(text, true), main: &[MAIN_REPORT] };
/// A task is in a run, in its manifest and, for a background run, in both again under the other
/// filter. One filter for all of them keeps the copies equal.
const TASK: Filter = Filter {
    whole: |text| sanitize_subagent_text(&sanitize_subagent_snapshot_text(text)),
    values: |text| mask_values(&mask_snapshot_values(text), true),
    main: &[MAIN_SNAPSHOT, MAIN_REPORT],
};

/// How often the masks of the filters may lead to more of them.
const MAX_ROUNDS: usize = 8;

/// How many parts of `text` a filter hid because of what is beside a value.
fn hidden_parts(text: &str) -> usize {
    [MARKDOWN_CONTENT_REDACTION, ENCODED_TEXT_REDACTION, CONTROL_SPLIT_REDACTION]
        .iter()
        .map(|mask| text.matches(mask).count())
        .sum()
}

impl Filter {
    /// `text` with the next masks in it, or as it is when there are none to put. `None` when more than
    /// a value would go.
    fn masked(self, text: &str) -> Option<String> {
        let safe = (self.whole)(text);
        if safe != text {
            return (hidden_parts(&safe) <= hidden_parts(text)).then_some(safe);
        }
        for surface in self.main {
            match shown_by_main(text, *surface) {
                Shown::Text(shown) if shown == text => {}
                Shown::Text(shown) => return Some(shown),
                Shown::Unread(_) | Shown::Nothing(_) => return None,
            }
        }
        Some(safe)
    }

    /// The text it leaves, within `max` characters, that it would leave as it is the next time.
    /// `None` when there is none, or when it hides more than the values.
    fn settled(self, text: &str, max: usize) -> Option<String> {
        let mut safe = text.to_owned();
        for _ in 0..MAX_ROUNDS {
            // A mask can be longer than what it hides.
            if js_len(&safe) > max {
                safe = js_prefix(&safe, max);
            }
            let next = self.masked(&safe)?;
            if next == safe {
                return (!safe.trim().is_empty()).then_some(safe);
            }
            safe = next;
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
        filter_saved_background_run(run);
    }
}

/// Filters every text of a saved background run again.
fn filter_saved_background_run(run: &mut Value) {
    if let Some(snapshot) = run.get_mut("snapshot") {
        filter_saved_run(snapshot);
    }
    if let Some(manifest) = run.get_mut("manifest") {
        filter_saved_manifest(manifest);
    }
    if let Some(report) = run.get_mut("terminalReport") {
        refilter(report, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2, REPORT);
    }
    for steer in run.get_mut("steering").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(instruction) = steer.get_mut("instruction") {
            refilter(instruction, MAX_BACKGROUND_STEER_CHARS_V2, REPORT);
        }
    }
}

fn filter_saved_manifest(manifest: &mut Value) {
    if let Some(task) = manifest.get_mut("task") {
        refilter(task, MAX_SUBAGENT_TASK_PREVIEW_CHARS, TASK);
    }
}

/// `record` as it goes into a shared file: `filter` applied to its texts. `parse` reads it back.
pub(crate) fn saved_as_main_reads_it<T: Clone + serde::Serialize>(
    record: &T,
    filter: impl Fn(&mut Value),
    parse: impl Fn(&Value) -> Option<T>,
) -> Option<T> {
    let mut saved = serde_json::to_value(record).ok()?;
    let given = saved.clone();
    filter(&mut saved);
    if saved == given { Some(record.clone()) } else { parse(&saved) }
}

/// A run and its manifest with the texts that Electron accepts in the shared file.
/// The caller goes on with the readable ones.
pub(crate) fn saved_run_and_manifest(
    snapshot: &SubagentRunSnapshotV2,
    manifest: &SubagentPrivateRunManifestV2,
) -> Option<(SubagentRunSnapshotV2, SubagentPrivateRunManifestV2)> {
    let filter_run = |run: &mut Value| {
        filter_saved_run(run);
    };
    let run = saved_as_main_reads_it(snapshot, filter_run, parse_subagent_run_snapshot_v2)?;
    Some((
        run,
        saved_as_main_reads_it(manifest, filter_saved_manifest, parse_mutable_subagent_private_run_manifest_v2)?,
    ))
}

/// The same for a background run.
pub(crate) fn saved_background_run(run: &BackgroundSubagentRunV2) -> Option<BackgroundSubagentRunV2> {
    saved_as_main_reads_it(run, filter_saved_background_run, parse_background_subagent_run_v2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_accepted(text: &str, surface: Surface) -> bool {
        matches!(shown_by_main(text, surface), Shown::Text(shown) if shown == text)
    }

    /// Ordinary lines that main's filter refuses or changes.
    const ORDINARY: &[&str] = &[
        "NOTE: the build is slow",
        "ERROR: no such file",
        "HTTP: 404",
        "**Status**: done",
        "a*b*c",
        "module__name__x",
        "Fish &amp; chips",
        "It costs \\$5 or $6.",
        "See /Users/bob/project/src/main.rs for it",
        "![shot](https://example.com/a.png)",
        "C:\\work\\file.txt",
        "%70%61ss",
    ];

    /// rust-only: Electron opens no run of a file when its filter would change one text of it.
    #[test]
    fn main_leaves_every_saved_text_as_it_is() {
        let mut refused = Vec::new();
        let mut check = |text: &str| {
            for (name, filter) in [("snapshot", SNAPSHOT), ("report", REPORT), ("task", TASK)] {
                let saved = filtered_again(text, 4_000, filter).unwrap_or_else(|| text.to_owned());
                if !filter.main.iter().all(|surface| is_accepted(&saved, *surface))
                    || filtered_again(&saved, 4_000, filter).is_some()
                {
                    refused.push(format!("[{name}] {text:?}\n  saved {saved:?}"));
                }
            }
        };
        for text in ORDINARY {
            check(text);
            check(&format!("The first line.\n\n{text}\n\nThe last line."));
        }
        let fixture = aiden_testkit::repo_file("rust/parity/fixtures/foundation/helper-floor.json");
        let fixture: Value = serde_json::from_str(&fixture).unwrap();
        for row in fixture["rows"].as_array().unwrap().iter().step_by(5) {
            check(row["text"].as_str().unwrap());
        }
        assert!(refused.is_empty(), "{}\n{}", refused.len(), refused.join("\n"));
    }

    /// rust-only: one line that main refuses does not take the answer around it.
    #[test]
    fn the_lines_around_a_refused_one_stay_in_the_file() {
        for text in ORDINARY {
            let saved = filtered_again(&format!("The first line.\n\n{text}\n\nThe last line."), 4_000, SNAPSHOT);
            let saved = saved.unwrap_or_default();
            assert!(
                saved.starts_with("The first line.\n\n") && saved.ends_with("\n\nThe last line."),
                "{text}: {saved}"
            );
        }
    }
}
