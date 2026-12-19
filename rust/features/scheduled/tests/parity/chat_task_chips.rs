//! port-of: renderer/components/chat-task-chips.test.ts

use aiden_feature_scheduled::chat_task_chips::{
    CHAT_TASK_CHIP_KEY, chat_delete_task_note, chat_task_chip, chat_task_chip_label, next_task_run_label,
    tasks_posting_in_chat,
};
use aiden_rune_test::Harness;
use aiden_schedule::types::ScheduledTask;
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use pretty_assertions::assert_eq;
use rune::{Cx, El};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// Sunday 22 November 2026, 8:00 AM in UTC.
const NOW: i64 = 1_795_334_400_000;
const SOON: i64 = NOW + HOUR;
const LATER: i64 = SOON + DAY;

fn task(id: &str, name: &str, origin_chat_id: Option<&str>, next_run_at: Option<i64>) -> ScheduledTask {
    let mut task: ScheduledTask = serde_json::from_value(serde_json::json!({
        "id": id, "name": name, "enabled": true, "mode": "llm", "cron": "0 9 * * *", "timezone": "UTC",
        "permission": "read-only", "prompt": "hello", "notify": false, "createdAt": 1, "updatedAt": 1,
    }))
    .unwrap();
    task.origin_chat_id = origin_chat_id.map(str::to_owned);
    task.next_run_at = next_run_at;
    task
}

struct Chips {
    tasks: Vec<ScheduledTask>,
    /// What the press asked Scheduled tasks to select.
    opened: Option<Option<String>>,
}

fn chips_view(s: &Chips, _: &mut Cx<Chips>) -> El {
    let (p, t) = (Pal::fallback(Scheme::Dark), Type::at(14.0, 13.0));
    chat_task_chip(&s.tasks, NOW, "UTC", |s: &mut Chips, id, _| s.opened = Some(id), &p, &t).unwrap()
}

/// ts: the composer chip lists only enabled tasks posting into this chat, soonest first
#[test]
fn the_composer_chip_lists_only_enabled_tasks_posting_into_this_chat_soonest_first() {
    let mut off = task("d", "Task d", Some("chat-1"), Some(SOON));
    off.enabled = false;
    let tasks = [
        task("a", "Weekly notes", Some("chat-1"), Some(LATER)),
        task("b", "Daily build check", Some("chat-1"), Some(SOON)),
        task("c", "Task c", Some("chat-2"), Some(SOON)),
        off,
        task("e", "Task e", None, Some(SOON)),
    ];
    let posting = tasks_posting_in_chat(&tasks, "chat-1");
    assert_eq!(posting.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
    assert_eq!(chat_task_chip_label(&posting, NOW, "UTC"), "2 scheduled tasks · next 9:00 AM");
    assert_eq!(chat_task_chip_label(&posting[1..], NOW, "UTC"), "Weekly notes · next tomorrow 9:00 AM");
    assert_eq!(chat_task_chip_label(&[task("x", "No next run", None, None)], NOW, "UTC"), "No next run");
    assert_eq!(chat_task_chip_label(&[], NOW, "UTC"), "");
    // Days are counted in this computer's zone: 9:00 AM UTC on Thursday is 1:00 AM in Los Angeles.
    assert_eq!(next_task_run_label(SOON + 4 * DAY, NOW, "UTC"), "Thu 9:00 AM");
    assert_eq!(next_task_run_label(SOON + 4 * DAY, NOW, "America/Los_Angeles"), "Thu 1:00 AM");

    // The chip opens the only task, and just the list when several post here.
    for (tasks, label, selected) in [
        (&posting[1..], "Weekly notes · next tomorrow 9:00 AM", Some("a".to_owned())),
        (&posting[..], "2 scheduled tasks · next 9:00 AM", None),
    ] {
        let mut h = Harness::mount(Chips { tasks: tasks.to_vec(), opened: None }, chips_view, (500.0, 80.0), true);
        let chip = h.by_key(CHAT_TASK_CHIP_KEY).unwrap();
        assert_eq!(
            chip.info.label.as_deref(),
            Some(format!("{label}. Posts in this chat. Open in Scheduled tasks").as_str())
        );
        assert!(h.click(CHAT_TASK_CHIP_KEY));
        assert_eq!(h.state().opened, Some(selected));
    }
}

/// ts: deleting a chat says which tasks will keep running in their own chats
#[test]
fn deleting_a_chat_says_which_tasks_will_keep_running_in_their_own_chats() {
    let tasks = [
        task("a", "Daily build check", Some("chat-1"), None),
        task("b", "Inbox brief", Some("chat-2"), None),
        task("c", "Release notes", Some("chat-3"), None),
        task("d", "Unbound", None, None),
    ];
    let note = |ids: &[&str]| chat_delete_task_note(&tasks, &ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>());
    assert_eq!(note(&["chat-9"]), "");
    assert_eq!(note(&["chat-1"]), "Daily build check will keep running in its own chat.");
    assert_eq!(note(&["chat-1", "chat-2"]), "Daily build check and Inbox brief will keep running in their own chats.");
    assert_eq!(
        note(&["chat-1", "chat-2", "chat-3"]),
        "Daily build check and 2 other scheduled tasks will keep running in their own chats."
    );
}
