//! The composer's chip for scheduled tasks that post into this chat: "Daily build check · next
//! 9:00 AM" (`renderer/components/chat-task-chips.tsx`). It opens the task in Scheduled tasks,
//! where "Use its own chat" moves it out of the conversation.

use std::collections::HashSet;

use aiden_icons::lucide;
use aiden_schedule::types::ScheduledTask;
use aiden_schedule::tz::to_local_datetime;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, Tx};

/// The chip's key.
pub const CHAT_TASK_CHIP_KEY: &str = "composer-chat-tasks";

/// Enabled tasks that post into this chat, soonest first.
#[must_use]
pub fn tasks_posting_in_chat(tasks: &[ScheduledTask], chat_id: &str) -> Vec<ScheduledTask> {
    let mut posting: Vec<ScheduledTask> =
        tasks.iter().filter(|task| task.enabled && task.origin_chat_id.as_deref() == Some(chat_id)).cloned().collect();
    posting.sort_by_key(|task| task.next_run_at.unwrap_or(i64::MAX));
    posting
}

/// "9:00 AM", "tomorrow 9:00 AM" or "Thu 9:00 AM", in this computer's time (`timezone`).
#[must_use]
pub fn next_task_run_label(timestamp: i64, now: i64, timezone: &str) -> String {
    let local = |ms: i64| to_local_datetime(timezone, ms.div_euclid(1_000));
    let (Some(at), Some(today)) = (local(timestamp), local(now)) else { return String::new() };
    let hour = match at.hour() % 12 {
        0 => 12,
        hour => hour,
    };
    let time = format!("{hour}:{:02} {}", at.minute(), if at.hour() < 12 { "AM" } else { "PM" });
    match (at.date() - today.date()).whole_days() {
        days if days <= 0 => time,
        1 => format!("tomorrow {time}"),
        _ => format!("{} {time}", at.weekday().to_string().chars().take(3).collect::<String>()),
    }
}

/// The chip's words: the task (or how many) and when the soonest one runs next.
#[must_use]
pub fn chat_task_chip_label(tasks: &[ScheduledTask], now: i64, timezone: &str) -> String {
    let Some(first) = tasks.first() else { return String::new() };
    let name = if tasks.len() == 1 { first.name.clone() } else { format!("{} scheduled tasks", tasks.len()) };
    match first.next_run_at {
        Some(at) => format!("{name} · next {}", next_task_run_label(at, now, timezone)),
        None => name,
    }
}

/// The chip, or nothing when no task posts here. `on_open` gets the task to select: the only one,
/// or none when several post here.
#[must_use]
pub fn chat_task_chip<S: 'static>(
    tasks: &[ScheduledTask],
    now: i64,
    timezone: &str,
    on_open: impl Fn(&mut S, Option<String>, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let first = tasks.first()?;
    let label = chat_task_chip_label(tasks, now, timezone);
    let only = (tasks.len() == 1).then(|| first.id.clone());
    let chip = Button::<S>::new(CHAT_TASK_CHIP_KEY, label.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::CALENDAR_CLOCK)
        .gap(6.0)
        .padding(8.0)
        .tint(p.text2)
        .aria_label(format!("{label}. Posts in this chat. Open in Scheduled tasks"))
        .on_press(move |s: &mut S, tx| on_open(s, only.clone(), tx))
        .build(p, t);
    Some(chip)
}

/// The delete dialog's line for tasks that post into the chats being deleted: "Daily build check
/// will keep running in its own chat." Empty when none do.
#[must_use]
pub fn chat_delete_task_note(tasks: &[ScheduledTask], chat_ids: &[String]) -> String {
    let ids: HashSet<&str> = chat_ids.iter().map(String::as_str).collect();
    let bound: Vec<&ScheduledTask> =
        tasks.iter().filter(|task| task.origin_chat_id.as_deref().is_some_and(|id| ids.contains(id))).collect();
    match bound.as_slice() {
        [] => String::new(),
        [only] => format!("{} will keep running in its own chat.", only.name),
        [first, second] => format!("{} and {} will keep running in their own chats.", first.name, second.name),
        [first, rest @ ..] => {
            format!("{} and {} other scheduled tasks will keep running in their own chats.", first.name, rest.len())
        }
    }
}
