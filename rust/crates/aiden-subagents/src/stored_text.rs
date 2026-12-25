//! Helper text in the files that Electron and this app share.
//!
//! Both refuse a file of helper runs when its text is not what their own filter would leave.
//! - Text that Electron, or an earlier version of this app, saved under narrower credential rules is
//!   filtered again as it is read ([`filter_saved_run`], [`filter_saved_database`]); new
//!   writes still have to be filtered already.
//! - What this app masks is written so that main's filter leaves it alone ([`as_electron_masks`]).

use std::sync::LazyLock;

use aiden_shared::credential_text::mask_every_listed_assignment;
use regex::Regex;
use serde_json::Value;

use crate::run_store_v2::{MAX_BACKGROUND_STEER_CHARS_V2, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2};
use crate::safe_text::{sanitize_subagent_snapshot_text, sanitize_subagent_text};
use crate::structured_output::{js_len, js_prefix};
use crate::wire::{
    MAX_SUBAGENT_ACTIVITY_CHARS, MAX_SUBAGENT_ERROR_CHARS, MAX_SUBAGENT_LABEL_CHARS, MAX_SUBAGENT_LATEST_TEXT_CHARS,
    MAX_SUBAGENT_TASK_PREVIEW_CHARS, MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS, MAX_SUBAGENT_WARNING_CHARS,
};

const REMOVED: &str = "[REDACTED TEXT]";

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

/// `text` filtered again, within `max` characters, or `None` when it already is.
fn filtered_again(text: &str, max: usize, filter: impl Fn(&str) -> String) -> Option<String> {
    let mut safe = filter(text);
    if safe == text {
        return None;
    }
    for _ in 0..4 {
        // A mask can be longer than what it hides.
        if js_len(&safe) > max {
            safe = js_prefix(&safe, max);
        }
        let again = filter(&safe);
        if again == safe && !safe.trim().is_empty() {
            return Some(safe);
        }
        safe = again;
    }
    Some(REMOVED.to_owned())
}

/// Filters a saved text again. False when nothing but a mask is left of it: the whole text hid a
/// secret, which no version of the filter lets through.
fn refilter(text: &mut Value, max: usize, filter: impl Fn(&str) -> String) -> bool {
    let Some(safe) = text.as_str().and_then(|text| filtered_again(text, max, filter)) else { return true };
    let readable = !(safe.starts_with("[REDACTED") && safe.find(']') == Some(safe.len() - 1));
    *text = Value::String(safe);
    readable
}

/// A task is in a run, in its manifest and, for a background run, in both again under the other
/// filter. One filter for all of them keeps the copies equal.
fn filter_task(text: &str) -> String {
    sanitize_subagent_text(&sanitize_subagent_snapshot_text(text))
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
            readable &= refilter(text, max, sanitize_subagent_snapshot_text);
        }
    }
    if let Some(task) = run.get_mut("taskPreview") {
        readable &= refilter(task, MAX_SUBAGENT_TASK_PREVIEW_CHARS, filter_task);
    }
    for warning in run.get_mut("warnings").and_then(Value::as_array_mut).into_iter().flatten() {
        readable &= refilter(warning, MAX_SUBAGENT_WARNING_CHARS, sanitize_subagent_snapshot_text);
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
            refilter(report, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2, sanitize_subagent_text);
        }
        for steer in items(run, "steering") {
            if let Some(instruction) = steer.get_mut("instruction") {
                refilter(instruction, MAX_BACKGROUND_STEER_CHARS_V2, sanitize_subagent_text);
            }
        }
    }
}

fn filter_saved_manifest(manifest: &mut Value) {
    if let Some(task) = manifest.get_mut("task") {
        refilter(task, MAX_SUBAGENT_TASK_PREVIEW_CHARS, filter_task);
    }
}
