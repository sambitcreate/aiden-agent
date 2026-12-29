//! Helper text that Electron, or an earlier version of this app, saved under narrower credential rules.
//!
//! The helper database is refused whole when a background run holds text its filter would change. So
//! that a wider filter never makes saved history unreadable, such text is filtered again as it is
//! read; new writes still have to be filtered already ([`crate::run_store_v2`]).

use std::collections::HashMap;

use crate::run_store_v2::{
    MAX_BACKGROUND_STEER_CHARS_V2, MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2,
    MutableSubagentRunDatabaseV2,
};
use crate::safe_text::sanitize_subagent_text;
use crate::structured_output::{js_len, js_prefix};

const REMOVED: &str = "[REDACTED TEXT]";

/// `text` filtered again, within `max` characters, or `None` when it already is.
fn filtered_again(text: &str, max: usize) -> Option<String> {
    let mut safe = sanitize_subagent_text(text);
    if safe == text {
        return None;
    }
    for _ in 0..4 {
        // A mask can be longer than what it hides.
        if js_len(&safe) > max {
            safe = js_prefix(&safe, max);
        }
        let again = sanitize_subagent_text(&safe);
        if again == safe && !safe.trim().is_empty() {
            return Some(safe);
        }
        safe = again;
    }
    Some(REMOVED.to_owned())
}

/// Filters the text of every background run again. A run's task is also in its snapshot and its
/// manifest, and stays the same in all of them.
pub(crate) fn filter_saved_text(database: &mut MutableSubagentRunDatabaseV2) {
    let mut tasks: HashMap<String, (String, String)> = HashMap::new();
    for run in &mut database.background_runs {
        if let Some(report) = &mut run.terminal_report
            && let Some(safe) = filtered_again(report, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2)
        {
            *report = safe;
        }
        for steer in &mut run.steering {
            if let Some(safe) = filtered_again(&steer.instruction, MAX_BACKGROUND_STEER_CHARS_V2) {
                steer.instruction = safe;
            }
        }
        if run.snapshot.task_preview == run.manifest.task
            && let Some(safe) = filtered_again(&run.manifest.task, MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2)
        {
            run.snapshot.task_preview.clone_from(&safe);
            let saved = std::mem::replace(&mut run.manifest.task, safe.clone());
            tasks.insert(run.snapshot.run_id.clone(), (saved, safe));
        }
    }
    let replace = |run_id: &str, task: &mut String| {
        if let Some((_, safe)) = tasks.get(run_id).filter(|(saved, _)| saved == task) {
            task.clone_from(safe);
        }
    };
    for snapshot in &mut database.snapshots {
        replace(&snapshot.run_id, &mut snapshot.task_preview);
    }
    for manifest in &mut database.manifests {
        replace(&manifest.run_id, &mut manifest.task);
    }
}
