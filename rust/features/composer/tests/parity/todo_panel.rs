//! port-of: renderer/components/todo-panel.test.tsx

use aiden_composer_core::todo::{TodoSnapshotView, TodoTaskView, TodoUnavailableReason, TodoViewStatus};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::format::{composer_floating_row_offsets, todo_panel_has_visible_chrome};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;

use super::{all_texts, mount, subtree_texts};

fn unavailable(reason: Option<TodoUnavailableReason>) -> TodoSnapshotView {
    TodoSnapshotView { chat_id: "chat".to_owned(), ready: false, unavailable_reason: reason, tasks: Vec::new() }
}

fn task(id: u64, subject: &str, status: TodoViewStatus) -> TodoTaskView {
    TodoTaskView { id, subject: subject.to_owned(), status, active_form: None, blocked_by: None }
}

fn ready(tasks: Vec<TodoTaskView>) -> TodoSnapshotView {
    TodoSnapshotView { chat_id: "chat-1".to_owned(), ready: true, unavailable_reason: None, tasks }
}

fn render(snapshot: TodoSnapshotView) -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.todo = Some(snapshot);
    mount(host)
}

fn status_text(h: &Harness<FakeComposerHost>) -> Option<String> {
    h.by_key("todo-status").map(|n| {
        assert_eq!(n.info.role, "status");
        n.info.text.clone().unwrap_or_default()
    })
}

/// ts: storage-disabled tracking stays hidden because it requires no user action
#[test]
fn storage_disabled_tracking_stays_hidden() {
    let h = render(unavailable(Some(TodoUnavailableReason::StorageNotEnabled)));
    assert!(h.by_key("todo-floating-row").is_none());
    assert!(!all_texts(&h).iter().any(|t| t.contains("Task tracking not enabled")));
}

/// ts: visible chrome and scroll clearance share the complete snapshot state matrix
#[test]
fn visible_chrome_and_scroll_clearance_share_the_snapshot_state_matrix() {
    let one = |status| ready(vec![task(1, "Checkpoint", status)]);
    assert!(!todo_panel_has_visible_chrome(None));
    assert!(!todo_panel_has_visible_chrome(Some(&unavailable(Some(TodoUnavailableReason::StorageNotEnabled)))));
    assert!(todo_panel_has_visible_chrome(Some(&unavailable(Some(TodoUnavailableReason::InvalidSnapshot)))));
    assert!(todo_panel_has_visible_chrome(Some(&unavailable(None))));
    assert!(!todo_panel_has_visible_chrome(Some(&ready(Vec::new()))));
    assert!(!todo_panel_has_visible_chrome(Some(&one(TodoViewStatus::Deleted))));
    assert!(!todo_panel_has_visible_chrome(Some(&one(TodoViewStatus::Completed))));
    assert!(todo_panel_has_visible_chrome(Some(&one(TodoViewStatus::Pending))));
    assert!(todo_panel_has_visible_chrome(Some(&one(TodoViewStatus::InProgress))));

    assert_eq!(composer_floating_row_offsets(false, None), (0.0, 0.0));
    let (button, content) = composer_floating_row_offsets(true, None);
    assert!(content > button);
    assert!(button > 0.0);
    let (wrapped_button, wrapped_content) = composer_floating_row_offsets(true, Some(80.0));
    assert!(wrapped_content > 80.0);
    assert!(wrapped_button > button);
    assert_eq!(composer_floating_row_offsets(true, Some(0.0)), (button, content));
    // Adapted: the ScrollArea padding assertion belongs to the transcript shell (rendered by
    // aiden-feature-transcript); the offsets above are what it consumes.
}

/// ts: renders a floating elevated progress chip without an inline expanding panel
#[test]
fn renders_a_floating_elevated_progress_chip() {
    let mut implement = task(2, "Implement", TodoViewStatus::InProgress);
    implement.active_form = Some("Writing code".to_owned());
    let mut verify = task(3, "Verify", TodoViewStatus::Pending);
    verify.blocked_by = Some(vec![2]);
    let mut h = render(ready(vec![task(1, "Research", TodoViewStatus::Completed), implement, verify]));
    let chip = h.by_key("todo-chip").expect("the chip");
    assert_eq!(chip.info.label.as_deref(), Some("Tasks: step 2 of 3. Writing code. Focus or hover for full details."));
    let texts = subtree_texts(&h, "todo-chip");
    assert!(texts.contains(&"Step 2 / 3".to_owned()));
    assert!(texts.contains(&"Writing code".to_owned()));
    assert_eq!(status_text(&h).as_deref(), Some("Task progress: 1 of 3 completed. In progress: Writing code."));
    assert!(h.by_key("todo-card").is_none(), "no inline panel until hovered or focused");
    // The chip floats on the popover elevation (shadow-popover): a filled, raised pill.
    assert!(chip.info.fill.a > 0.0);
    h.focus("todo-chip");
    h.settle();
    let list = h.by_role("list", "Tracked tasks").expect("the tracked task list");
    assert!(list.key().ends_with("todo-list"));
    let items: Vec<_> = h.all_by_role("listitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(items, ["Research Completed.", "Implement In progress.", "Verify Pending, blocked by task 2."]);
    assert!(subtree_texts(&h, "todo-list").iter().any(|t| t == "Blocked by #2 Implement"));
}

/// ts: bounds the polite progress announcement even for maximum-length task copy
#[test]
fn bounds_the_polite_progress_announcement() {
    let mut long = task(1, &"S".repeat(480), TodoViewStatus::InProgress);
    long.active_form = Some("A".repeat(320));
    let h = render(ready(vec![long]));
    let announcement = status_text(&h).unwrap_or_default();
    assert_eq!(announcement.chars().count(), 360);
    assert!(announcement.ends_with('…'));
}

/// ts: hides empty and fully completed plans while preserving completion announcement
#[test]
fn hides_empty_and_fully_completed_plans() {
    let empty = render(ready(Vec::new()));
    assert!(empty.by_key("todo-floating-row").is_none());
    let completed = render(ready(vec![task(1, "Done", TodoViewStatus::Completed)]));
    assert!(completed.by_key("todo-chip").is_none());
    assert!(status_text(&completed).unwrap_or_default().contains("All tasks complete"));
}

/// ts: fail-closed state uses a floating warning chip instead of reserving chat height
#[test]
fn fail_closed_state_uses_a_floating_warning_chip() {
    let h = render(unavailable(None));
    assert!(subtree_texts(&h, "todo-chip").contains(&"Tasks unavailable".to_owned()));
    assert!(status_text(&h).unwrap_or_default().contains("could not verify this chat’s private task state"));
    let status = h.by_key("todo-status").expect("status");
    assert_eq!(status.info.role, "status", "announced politely");
}

/// ts: freezes in-progress activity mark when the chat is idle
/// rust-only (`#1093` UI-29): in-progress activity marks freeze when the chat is idle.
#[test]
fn freezes_in_progress_activity_mark_when_the_chat_is_idle() {
    let mut idle_host = FakeComposerHost::new();
    idle_host.snap.has_messages = true;
    idle_host.snap.is_generating = false;
    idle_host.snap.todo = Some(ready(vec![task(1, "Audit GPU", TodoViewStatus::InProgress)]));
    let mut idle = mount(idle_host);
    idle.focus("todo-chip");
    idle.settle();
    assert!(idle.by_key("todo-mark-paused").is_some(), "idle chip mark is paused");
    assert!(idle.by_key("todo-mark-active").is_none());
    assert!(idle.by_key("todo-task-mark-1-paused").is_some(), "idle list mark is paused");

    let mut active_host = FakeComposerHost::new();
    active_host.snap.has_messages = true;
    active_host.snap.is_generating = true;
    active_host.snap.todo = Some(ready(vec![task(1, "Audit GPU", TodoViewStatus::InProgress)]));
    let mut active = mount(active_host);
    active.focus("todo-chip");
    active.settle();
    assert!(active.by_key("todo-mark-active").is_some(), "generating chip mark is active");
    assert!(active.by_key("todo-mark-paused").is_none());
    assert!(active.by_key("todo-task-mark-1-active").is_some(), "generating list mark is active");

    // Background subagents running while the main turn is idle also keep the activity mark animated.
    let mut subagent_host = FakeComposerHost::new();
    subagent_host.snap.has_messages = true;
    subagent_host.snap.is_generating = false;
    subagent_host.snap.has_active_subagents = true;
    subagent_host.snap.todo = Some(ready(vec![task(1, "Audit GPU", TodoViewStatus::InProgress)]));
    let mut subagent = mount(subagent_host);
    subagent.focus("todo-chip");
    subagent.settle();
    assert!(subagent.by_key("todo-mark-active").is_some(), "background subagent keeps chip mark active");
    assert!(subagent.by_key("todo-mark-paused").is_none());
    assert!(subagent.by_key("todo-task-mark-1-active").is_some(), "background subagent keeps list mark active");
}
