//! port-of: main/services/telegram/telegram-queue.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_telegram::queue::{QueueLane, QueuedTelegramTurn, TelegramQueue, TelegramQueueGates, classify_message};

struct MutableGates {
    active: AtomicBool,
    pending: AtomicBool,
}

impl MutableGates {
    fn new() -> Arc<Self> {
        Arc::new(Self { active: AtomicBool::new(false), pending: AtomicBool::new(false) })
    }
}

impl TelegramQueueGates for MutableGates {
    fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
    fn has_pending_dispatch(&self) -> bool {
        self.pending.load(Ordering::SeqCst)
    }
}

fn turn(lane: QueueLane, text: &str) -> QueuedTelegramTurn {
    QueuedTelegramTurn::simple(lane, text, 1)
}

/// ts: dequeue order is control, then priority, then default
#[test]
fn dequeue_order_is_control_then_priority_then_default() {
    let gates = MutableGates::new();
    let mut queue = TelegramQueue::new(gates);
    queue.enqueue(turn(QueueLane::Default, "d1")).unwrap();
    queue.enqueue(turn(QueueLane::Priority, "p1")).unwrap();
    queue.enqueue(turn(QueueLane::Control, "c1")).unwrap();

    assert_eq!(queue.size(), 3);
    assert_eq!(queue.dequeue().unwrap().text, "c1");
    assert_eq!(queue.dequeue().unwrap().text, "p1");
    assert_eq!(queue.dequeue().unwrap().text, "d1");
    assert_eq!(queue.dequeue(), None);
}

/// ts: gates block non-control lanes when isActive() is true
#[test]
fn gates_block_non_control_lanes_when_is_active_is_true() {
    let gates = MutableGates::new();
    let mut queue = TelegramQueue::new(gates.clone());
    queue.enqueue(turn(QueueLane::Priority, "p1")).unwrap();
    queue.enqueue(turn(QueueLane::Default, "d1")).unwrap();
    gates.active.store(true, Ordering::SeqCst);

    assert_eq!(queue.peek(), None);
    assert_eq!(queue.dequeue(), None);
    assert_eq!(queue.size(), 2);

    gates.active.store(false, Ordering::SeqCst);
    assert_eq!(queue.peek().unwrap().text, "p1");
    assert_eq!(queue.dequeue().unwrap().text, "p1");
}

/// ts: gates block non-control lanes when hasPendingDispatch() is true
#[test]
fn gates_block_non_control_lanes_when_has_pending_dispatch_is_true() {
    let gates = MutableGates::new();
    let mut queue = TelegramQueue::new(gates.clone());
    queue.enqueue(turn(QueueLane::Priority, "p1")).unwrap();
    queue.enqueue(turn(QueueLane::Default, "d1")).unwrap();
    gates.pending.store(true, Ordering::SeqCst);

    assert_eq!(queue.peek(), None);
    assert_eq!(queue.dequeue(), None);
    assert_eq!(queue.size(), 2);

    gates.pending.store(false, Ordering::SeqCst);
    assert_eq!(queue.dequeue().unwrap().text, "p1");
}

/// ts: control lane bypasses gates and peeks even when active
#[test]
fn control_lane_bypasses_gates_and_peeks_even_when_active() {
    let gates = MutableGates::new();
    let mut queue = TelegramQueue::new(gates.clone());
    queue.enqueue(turn(QueueLane::Default, "d1")).unwrap();
    queue.enqueue(turn(QueueLane::Control, "c1")).unwrap();
    gates.active.store(true, Ordering::SeqCst);
    gates.pending.store(true, Ordering::SeqCst);

    assert_eq!(queue.peek().unwrap().text, "c1");
    assert_eq!(queue.dequeue().unwrap().text, "c1");
    assert_eq!(queue.peek(), None);
    assert_eq!(queue.dequeue(), None);
    assert_eq!(queue.size(), 1);
}

/// ts: drainControl() removes and returns all control items
#[test]
fn drain_control_removes_and_returns_all_control_items() {
    let mut queue = TelegramQueue::new(MutableGates::new());
    queue.enqueue(turn(QueueLane::Control, "c1")).unwrap();
    queue.enqueue(turn(QueueLane::Control, "c2")).unwrap();
    queue.enqueue(turn(QueueLane::Default, "d1")).unwrap();
    assert_eq!(queue.size(), 3);

    let drained: Vec<String> = queue.drain_control().into_iter().map(|t| t.text).collect();
    assert_eq!(drained, vec!["c1".to_owned(), "c2".to_owned()]);
    assert_eq!(queue.size(), 1);
    assert!(queue.drain_control().is_empty());
}

/// ts: clear() empties all lanes
#[test]
fn clear_empties_all_lanes() {
    let mut queue = TelegramQueue::new(MutableGates::new());
    queue.enqueue(turn(QueueLane::Control, "c1")).unwrap();
    queue.enqueue(turn(QueueLane::Priority, "p1")).unwrap();
    queue.enqueue(turn(QueueLane::Default, "d1")).unwrap();
    assert!(!queue.is_empty());

    queue.clear();
    assert_eq!(queue.size(), 0);
    assert!(queue.is_empty());
    assert_eq!(queue.peek(), None);
}

/// ts: classifyMessage routes slash commands to control and the rest to default
#[test]
fn classify_message_routes_slash_commands_to_control_and_rest_to_default() {
    assert_eq!(classify_message("/start"), QueueLane::Control);
    assert_eq!(classify_message("/stop"), QueueLane::Control);
    assert_eq!(classify_message("/status"), QueueLane::Control);
    assert_eq!(classify_message("hello"), QueueLane::Default);
    assert_eq!(classify_message("   /start"), QueueLane::Control);
    assert_eq!(classify_message("   hello"), QueueLane::Default);
}

/// ts: FIFO ordering within the control lane
#[test]
fn fifo_ordering_within_control_lane() {
    let mut queue = TelegramQueue::new(MutableGates::new());
    queue.enqueue(turn(QueueLane::Control, "c1")).unwrap();
    queue.enqueue(turn(QueueLane::Control, "c2")).unwrap();
    queue.enqueue(turn(QueueLane::Control, "c3")).unwrap();

    assert_eq!(queue.dequeue().unwrap().text, "c1");
    assert_eq!(queue.dequeue().unwrap().text, "c2");
    assert_eq!(queue.dequeue().unwrap().text, "c3");
    assert_eq!(queue.dequeue(), None);
}

/// ts: FIFO ordering within the priority lane
#[test]
fn fifo_ordering_within_priority_lane() {
    let mut queue = TelegramQueue::new(MutableGates::new());
    queue.enqueue(turn(QueueLane::Priority, "p1")).unwrap();
    queue.enqueue(turn(QueueLane::Priority, "p2")).unwrap();

    assert_eq!(queue.dequeue().unwrap().text, "p1");
    assert_eq!(queue.dequeue().unwrap().text, "p2");
}

/// ts: FIFO ordering within the default lane
#[test]
fn fifo_ordering_within_default_lane() {
    let mut queue = TelegramQueue::new(MutableGates::new());
    queue.enqueue(turn(QueueLane::Default, "d1")).unwrap();
    queue.enqueue(turn(QueueLane::Default, "d2")).unwrap();
    queue.enqueue(turn(QueueLane::Default, "d3")).unwrap();

    assert_eq!(queue.dequeue().unwrap().text, "d1");
    assert_eq!(queue.dequeue().unwrap().text, "d2");
    assert_eq!(queue.dequeue().unwrap().text, "d3");
}

/// ts: queue bounds reject excess work without dropping accepted prompts
#[test]
fn queue_bounds_reject_excess_work_without_dropping_accepted_prompts() {
    let mut queue = TelegramQueue::new(MutableGates::new());
    for i in 0..20 {
        queue.enqueue(turn(QueueLane::Default, &format!("prompt-{i}"))).unwrap();
    }
    let err = queue.enqueue(turn(QueueLane::Priority, "overflow")).unwrap_err();
    assert!(err.to_string().contains("queue is full"));
    assert_eq!(queue.size(), 20);
    assert_eq!(queue.dequeue().unwrap().text, "prompt-0");
    queue.enqueue(turn(QueueLane::Priority, "replacement")).unwrap();
    assert_eq!(queue.dequeue().unwrap().text, "replacement");
}

/// ts: queue deduplicates exact source and preserves FIFO when editing
#[test]
fn queue_deduplicates_exact_source_and_preserves_fifo_when_editing() {
    let mut queue = TelegramQueue::new(MutableGates::new());
    let mut first_in = turn(QueueLane::Default, "first");
    first_in.source_message_id = Some(1);
    let first = queue.enqueue(first_in).unwrap();

    let mut retry = turn(QueueLane::Default, "retry");
    retry.source_message_id = Some(1);
    queue.enqueue(retry).unwrap();

    let mut second = turn(QueueLane::Default, "second");
    second.source_message_id = Some(2);
    queue.enqueue(second).unwrap();

    assert_eq!(queue.size(), 2);
    let mut edited = first.clone();
    edited.text = "edited".into();
    assert!(queue.replace(first.id.unwrap(), edited).unwrap());
    assert_eq!(queue.dequeue().unwrap().text, "edited");
    assert_eq!(queue.dequeue().unwrap().text, "second");
}

/// ts: oversized queue edits preserve the old prompt and position
#[test]
fn oversized_queue_edits_preserve_old_prompt_and_position() {
    let mut queue = TelegramQueue::new(MutableGates::new());
    let first = queue.enqueue(turn(QueueLane::Default, "first")).unwrap();
    queue.enqueue(turn(QueueLane::Default, "second")).unwrap();

    let mut huge = first.clone();
    huge.text = "x".repeat(32 * 1024 * 1024);
    let err = queue.replace(first.id.unwrap(), huge).unwrap_err();
    assert!(err.to_string().contains("queue is full"));
    assert_eq!(queue.dequeue().unwrap().text, "first");
    assert_eq!(queue.dequeue().unwrap().text, "second");
}

/// ts: Interrupt takes precedence over existing priority follow-ups
#[test]
fn interrupt_takes_precedence_over_existing_priority_follow_ups() {
    let mut queue = TelegramQueue::new(MutableGates::new());
    queue.enqueue(turn(QueueLane::Priority, "older continuation")).unwrap();
    let mut replacement = turn(QueueLane::Priority, "replacement");
    replacement.dispatch_next = true;
    queue.enqueue(replacement).unwrap();
    assert_eq!(queue.dequeue().unwrap().text, "replacement");
    assert_eq!(queue.dequeue().unwrap().text, "older continuation");
}
