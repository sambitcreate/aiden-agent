//! Where a routine runs, and what the person's own conversation with the Bot hears of it
//! (`routineId` and `appendRoutineReport` in `main/services/scheduled-bot-routines.ts`).

use super::{BotRoutineExecutorPorts, ScheduledRun, ScheduledTask, routine_title};
use crate::json_file::slice_utf16;

/// Maximum characters of a routine reply written into the main chat (`BOT_ROUTINE_REPORT_MAX_CHARS`).
pub const BOT_ROUTINE_REPORT_MAX_CHARS: usize = 1_200;

/// One conversation of a Bot, as a routine's run names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotRoutineSession<'a> {
    /// The Bot.
    pub bot_id: &'a str,
    /// The routine whose own conversation it is. None for the one the Bot has with the person.
    pub routine_id: Option<&'a str>,
}

impl<'a> BotRoutineSession<'a> {
    /// The conversation the Bot has with the person.
    pub fn main(bot_id: &'a str) -> Self {
        Self { bot_id, routine_id: None }
    }

    /// Where `task` runs. A wake-up belongs to the conversation the Bot set it in.
    pub(super) fn of(task: &'a ScheduledTask, bot_id: &'a str) -> Self {
        Self { bot_id, routine_id: task.wake_up.is_none().then_some(task.id.as_str()) }
    }
}

/// What a routine did, for the person's conversation with the Bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineReport {
    /// The routine.
    pub routine_id: String,
    /// What the person calls it.
    pub routine_name: String,
    /// The run's request id. One run is reported once.
    pub run_id: String,
    /// What the Bot said, at most [`BOT_ROUTINE_REPORT_MAX_CHARS`].
    pub text: String,
    /// `text` is only the start of it.
    pub truncated: bool,
    /// Tools whose failure the answer does not mention.
    pub unverified_tools: Vec<String>,
    /// When the run ended (ms).
    pub at: i64,
}

/// `boundRoutineReportText`: the text, and whether it was cut.
pub fn bound_routine_report_text(text: &str) -> (String, bool) {
    let trimmed = text.trim();
    if trimmed.encode_utf16().count() <= BOT_ROUTINE_REPORT_MAX_CHARS {
        return (trimmed.to_owned(), false);
    }
    let start = slice_utf16(trimmed, BOT_ROUTINE_REPORT_MAX_CHARS - 1);
    (format!("{}…", start.trim_end()), true)
}

/// Whether the person's conversation hears of this run at all.
pub(super) fn has_report(task: &ScheduledTask, run: &ScheduledRun) -> bool {
    task.wake_up.is_none() && run.result == "success" && !run.output.trim().is_empty()
}

/// Reports a success to the person's conversation. The result reaches the person another way too, so
/// a report that can't be written never stops that.
pub(super) fn report_success(
    ports: &dyn BotRoutineExecutorPorts,
    task: &ScheduledTask,
    bot_id: &str,
    request_id: &str,
    run: &ScheduledRun,
) {
    if !has_report(task, run) {
        return;
    }
    let (text, truncated) = bound_routine_report_text(&run.output);
    let report = BotRoutineReport {
        routine_id: task.id.clone(),
        routine_name: routine_title(task),
        run_id: request_id.to_owned(),
        text,
        truncated,
        unverified_tools: run.claim_check.as_ref().map(|check| check.tool_names.clone()).unwrap_or_default(),
        at: run.finished_at,
    };
    if let Err(error) = ports.append_routine_report(bot_id, report) {
        eprintln!("aiden: the report of the routine {} was not written: {error}", task.id);
    }
}
