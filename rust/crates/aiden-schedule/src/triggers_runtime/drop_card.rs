//! The card for a change a task could not run with (`heldDropped`).

use super::{TASK_TRIGGER_RETRIES, TRIGGER_PER_DAY_LIMIT};
use crate::trigger::ScheduledTaskTrigger;
use crate::types::ScheduledTask;

/// Why a held change was dropped (`heldDropped`'s reason).
#[derive(Clone, Copy)]
pub(super) enum DropReason {
    DailyLimit,
    Retries,
}

/// `heldDropped`'s card, word for word (a watch holds "the change").
pub(super) fn drop_card(task: &ScheduledTask, reason: DropReason) -> (String, String) {
    let link = matches!(task.trigger, Some(ScheduledTaskTrigger::Webhook { .. }));
    let (what, were) = if link { ("the calls", "were") } else { ("the change", "was") };
    match reason {
        DropReason::DailyLimit => (
            format!("Today's {TRIGGER_PER_DAY_LIMIT} runs were used up"),
            format!(
                "Scheduled task \"{}\" already ran {TRIGGER_PER_DAY_LIMIT} times today, so {what} it was holding {were} dropped. It runs again tomorrow.",
                task.name
            ),
        ),
        DropReason::Retries => (
            "Couldn't deliver, dropped".to_owned(),
            format!(
                "Scheduled task \"{}\" tried {} times but couldn't deliver (its chat was busy or out of task runs, or the run couldn't start), so {what} it was holding {were} dropped. It runs again on the next {}.",
                task.name,
                TASK_TRIGGER_RETRIES + 1,
                if link { "call" } else { "change" }
            ),
        ),
    }
}
