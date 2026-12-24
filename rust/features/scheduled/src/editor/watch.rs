//! The fields of a "When something changes" task.

use aiden_schedule::trigger::{
    SCHEDULED_TASK_WATCH_INTERVALS, ScheduledTaskTrigger, ScheduledTaskWatchSource, format_watch_interval,
    parse_watch_url,
};
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::settings::FieldLayout;
use rune::El;

use super::checks::check_fields;
use super::controls::{Opt, field_error, opt, row_field, select_control, url_access, url_focus};
use super::review::editor_submit;
use super::validation::Expiry;
use super::{EditorSelect, ScheduledEditorState};
use crate::host::{ScheduledLook, ScheduledViewHost};

/// What a "When something changes" task checks, and how often (`WatchTriggerFields`).
pub(super) fn watch_fields<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    trigger: &ScheduledTaskTrigger,
    full: bool,
    now_ms: i64,
    look: &ScheduledLook,
) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let ScheduledTaskTrigger::Watch { source, every_minutes, every_seconds, .. } = trigger else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let kind = match source {
        ScheduledTaskWatchSource::Url { .. } => "url",
        ScheduledTaskWatchSource::Script { .. } => "script",
        ScheduledTaskWatchSource::Codemode { .. } => "codemode",
    };
    rows.push(row_field(
        "sched-editor-check",
        "Check",
        Some("An address is fetched without your cookies or sign-ins. A script runs from the project's .aiden/scripts folder; it reports something by printing it. A JS check runs in QuickJS with 0 LLM tokens."),
        select_control::<H>(ed, EditorSelect::WatchSource, kind, "", &[opt("url", "A web address"), opt("script", "A project script"), opt("codemode", "JS check (Codemode)")], false, look),
        FieldLayout::Split,
        look,
    ));
    let mut url_invalid = false;
    match source {
        ScheduledTaskWatchSource::Url { url } => {
            url_invalid = !url.trim().is_empty() && parse_watch_url(url).is_none();
            rows.push(row_field(
                "sched-editor-address",
                "Address",
                Some("https, or http only on this computer."),
                input_submitting::<H>(
                    "sched-editor-url",
                    "Address to watch",
                    &ed.watch_url,
                    url_access::<H>,
                    "https://example.com/status",
                    (url_invalid, false),
                    Focus { focused: ed.focused == Some("url"), set: url_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                ),
                FieldLayout::Split,
                look,
            ));
        }
        ScheduledTaskWatchSource::Codemode { .. } => rows.extend(check_fields::<H>(ed, look)),
        ScheduledTaskWatchSource::Script { script } => {
            let options: Vec<Opt> = ed.scripts.iter().map(|s| opt(s.clone(), s.clone())).collect();
            rows.push(row_field(
                "sched-editor-watch-script-field",
                "Script",
                Some(if full {
                    "It can keep notes between checks in the file named by AIDEN_CHECK_STATE (up to 8 KB)."
                } else {
                    "A script watch runs unattended, so the task needs Full permission below."
                }),
                select_control::<H>(
                    ed,
                    EditorSelect::WatchScript,
                    script,
                    if ed.scripts.is_empty() { "No scripts found" } else { "Choose a script" },
                    &options,
                    false,
                    look,
                ),
                FieldLayout::Split,
                look,
            ));
        }
    }
    if matches!(source, ScheduledTaskWatchSource::Codemode { .. }) {
        rows.extend(codemode_interval_fields::<H>(ed, *every_minutes, *every_seconds, now_ms, look));
        return rows;
    }
    let mut intervals: Vec<u32> = SCHEDULED_TASK_WATCH_INTERVALS.to_vec();
    if !intervals.contains(every_minutes) {
        intervals.push(*every_minutes);
    }
    intervals.sort_unstable();
    let options: Vec<Opt> = intervals.iter().map(|m| opt(m.to_string(), format_watch_interval(*m))).collect();
    rows.push(row_field(
        "sched-editor-check-every",
        "Check every",
        Some("Runs at most once every 5 minutes and 48 times a day."),
        select_control::<H>(ed, EditorSelect::WatchEvery, &every_minutes.to_string(), "", &options, false, look),
        FieldLayout::Split,
        look,
    ));
    if url_invalid {
        rows.push(field_error("Use an https address, or http only on this computer.", look));
    }
    rows
}

/// How often a JavaScript check runs: from every 15 seconds while the task has an end, else from
/// every minute.
fn codemode_interval_fields<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    every_minutes: u32,
    every_seconds: Option<u32>,
    now_ms: i64,
    look: &ScheduledLook,
) -> Vec<El> {
    let sub_minute = every_seconds.filter(|seconds| *seconds < 60);
    // An end that has passed or is too far away unlocks nothing: the task could not be saved.
    let has_end = ed.expiry(now_ms) == Expiry::Valid;
    let mut seconds = vec![15, 30];
    seconds.extend(sub_minute.filter(|value| ![15, 30].contains(value)));
    seconds.sort_unstable();
    let mut minutes = vec![1, 2];
    minutes.extend(SCHEDULED_TASK_WATCH_INTERVALS);
    minutes.push(every_minutes.max(1));
    minutes.sort_unstable();
    minutes.dedup();
    let mut options: Vec<Opt> = seconds
        .into_iter()
        .map(|value| {
            let label = if has_end {
                format!("{value} seconds")
            } else {
                format!("{value} seconds (requires Stop automatically)")
            };
            Opt { disabled: !has_end, ..opt(format!("s:{value}"), label) }
        })
        .collect();
    options.extend(minutes.into_iter().map(|value| opt(format!("m:{value}"), format_watch_interval(value))));
    let value = sub_minute.map_or_else(|| format!("m:{}", every_minutes.max(1)), |value| format!("s:{value}"));
    let mut rows = vec![row_field(
        "sched-editor-check-every",
        "Check every",
        Some(if has_end {
            "Zero-token JS checks can run as often as every 15 seconds while Stop automatically is set."
        } else {
            "Set “Stop automatically” below to unlock 15s and 30s checks."
        }),
        select_control::<H>(ed, EditorSelect::WatchEvery, &value, "", &options, false, look),
        FieldLayout::Split,
        look,
    )];
    if sub_minute.is_some() && !has_end {
        rows.push(field_error("Sub-minute JS checks require a Stop automatically date and time.", look));
    }
    rows
}
