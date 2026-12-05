//! port-of: renderer/lib/chat-message-queue.test.ts

use std::cell::Cell;

use aiden_composer_core::queue::{
    ChatMessageQueue, ChatMessageQueues, CommittedRunInput, CompactionHoldOutcome, DeliveryReport, DeliveryStep,
    MAX_QUEUE_SERIALIZED_LENGTH, QueueError, QueuedChatMessage, QueuedMessageOptions, RUN_INPUT_START_RETRY_MS,
    RunInputAdmission, RunInputRejectionReason, SendResult, SteerDraftOutcome, SteerQueuedOutcome,
    admit_run_input_once_started, after_idle, begin_delivery, begin_steer_queued, can_steer_queued_message,
    committed_run_input_notice, deliver_queued_message, finish_delivery, finish_steer_queued,
    queued_messages_serialized_len, steer_draft_or_queue, steer_queued_message, with_committed_run_input,
};
use aiden_json::{Value, json};
use aiden_protocol::{Attachment, ChatMessage};

type TestError = &'static str;

fn message(id: &str) -> QueuedChatMessage {
    QueuedChatMessage::text(id, format!("message {id}"))
}

fn ids(queue: &ChatMessageQueue) -> Vec<String> {
    queue.snapshot().messages.iter().map(|item| item.id.clone()).collect()
}

fn attachment(value: Value) -> Attachment {
    aiden_json::from_value(value).unwrap()
}

fn text_attachment() -> Attachment {
    attachment(
        json!({"id": "file", "name": "notes.txt", "kind": "text", "mimeType": "text/plain", "size": 4, "text": "note"}),
    )
}

fn receipt(value: Value) -> RunInputAdmission {
    aiden_json::from_value(value).unwrap()
}

fn unsaved_not_active() -> RunInputAdmission {
    receipt(json!({"admitted": false, "reason": "run_not_active", "committed": false}))
}

/// The `delivery()` helper: a current route, an idle chat and a send that succeeds.
#[derive(Default)]
struct Delivery {
    sent: Vec<String>,
    errors: usize,
}

impl Delivery {
    fn record(&mut self, report: &DeliveryReport) {
        match report {
            DeliveryReport::Sent(message, result) => {
                self.sent.push(message.id.clone());
                if *result != SendResult::Sent {
                    self.errors += 1;
                }
            }
            DeliveryReport::StillSaving => self.errors += 1,
            DeliveryReport::Idle | DeliveryReport::Deferred => {}
        }
    }

    fn deliver(&mut self, queue: &mut ChatMessageQueue) {
        let report = deliver_queued_message(queue, || true, || true, |_| SendResult::Sent);
        self.record(&report);
    }

    /// The second half of a delivery whose claim happened earlier (an awaited barrier).
    fn resume_after_idle(&mut self, queue: &mut ChatMessageQueue, claimed: &QueuedChatMessage, idle: bool) {
        match after_idle(queue, claimed, idle, true) {
            DeliveryStep::Send(message) => {
                finish_delivery(queue, &message, SendResult::Sent);
                self.sent.push(message.id);
            }
            DeliveryStep::StillSaving => self.errors += 1,
            DeliveryStep::Deferred => {}
        }
    }
}

fn drain(queue: &mut ChatMessageQueue) -> Vec<String> {
    let mut input = Delivery::default();
    for _ in 0..5 {
        input.deliver(queue);
    }
    input.sent
}

/// ts: committed steer shows once in the open chat, even if a reload already has it
#[test]
fn committed_steer_shows_once_in_the_open_chat_even_if_a_reload_already_has_it() {
    let messages: Vec<ChatMessage> =
        aiden_json::from_value(json!([{"id": "m1", "role": "user", "content": "Start", "createdAt": 1}])).unwrap();
    let committed = CommittedRunInput {
        message_id: "m2".into(),
        text: "Prefer bullet points".into(),
        created_at: 2.0,
        input_source: None,
    };
    let shown = with_committed_run_input(&messages, &committed).unwrap();
    let rows: Vec<(String, String, String)> = shown
        .iter()
        .map(|item| {
            let role = aiden_json::to_value(&item.role).unwrap();
            (item.id.clone(), role.as_str().unwrap().to_owned(), item.content.as_str().to_owned())
        })
        .collect();
    assert_eq!(
        rows,
        vec![("m1".into(), "user".into(), "Start".into()), ("m2".into(), "user".into(), "Prefer bullet points".into()),]
    );
    assert_eq!(messages.len(), 1, "the cached chat is not mutated");
    assert_eq!(with_committed_run_input(&shown, &committed).map_or(shown.len(), |next| next.len()), 2);
}

/// ts: queue snapshots retain attachments, skills and visualization independently of the composer
#[test]
fn queue_snapshots_retain_attachments_skills_and_visualization_independently_of_the_composer() {
    let mut queue = ChatMessageQueue::new();
    let mut item = message("one");
    item.attachments = vec![text_attachment()];
    item.options = Some(QueuedMessageOptions { visualize: Some(true), input_source: None });
    queue.add(item.clone()).unwrap();
    item.attachments[0].text = Some("changed".into());
    assert_eq!(queue.snapshot().messages[0].attachments[0].text.as_deref(), Some("note"));
    assert_eq!(queue.snapshot().messages[0].options.as_ref().and_then(|o| o.visualize), Some(true));
    let mut queues = ChatMessageQueues::new();
    assert_eq!(queues.instance("chat-one"), queues.instance("chat-one"));
    assert_ne!(queues.instance("chat-one"), queues.instance("chat-two"));
}

/// ts: FIFO, priority, deleting and keyboard reorder preserve stable identities
#[test]
fn fifo_priority_deleting_and_keyboard_reorder_preserve_stable_identities() {
    let mut queue = ChatMessageQueue::new();
    for id in ["one", "two", "three"] {
        queue.add(message(id)).unwrap();
    }
    queue.move_to("three", 0);
    queue.remove("two");
    assert_eq!(ids(&queue), ["three", "one"]);
    assert_eq!(queue.claim().map(|m| m.id).as_deref(), Some("three"));
    assert_eq!(queue.claim(), None);
    queue.move_to("one", 0);
    queue.remove("three");
    assert!(!queue.edit("one"));
    assert_eq!(queue.snapshot().messages[0].id, "three");
    queue.settle("wrong-id", aiden_composer_core::queue::SettleOutcome::Sent);
    assert_eq!(queue.snapshot().sending_id.as_deref(), Some("three"));
    queue.settle("three", aiden_composer_core::queue::SettleOutcome::Sent);
    assert_eq!(queue.claim().map(|m| m.id).as_deref(), Some("one"));
}

/// ts: discarding a deleted chat clears queued work
#[test]
fn discarding_a_deleted_chat_clears_queued_work() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("old")).unwrap();
    queue.discard();
    assert!(queue.snapshot().messages.is_empty());
    assert_eq!(queue.claim(), None);
}

/// ts: a chat's queue survives remounts and keeps queued work, but an empty one is not retained after its view leaves
#[test]
fn a_chats_queue_survives_remounts_and_keeps_queued_work_but_an_empty_one_is_not_retained_after_its_view_leaves() {
    let mut queues = ChatMessageQueues::new();
    let first = queues.instance("chat-retention");
    // A remount unsubscribes and resubscribes at once; the view must keep hearing commands.
    let remount = queues.queue("chat-retention").subscribe();
    queues.queue("chat-retention").unsubscribe(remount);
    let watching = queues.queue("chat-retention").subscribe();
    queues.run_deferred_release();
    let before = queues.queue("chat-retention").revision();
    queues.queue("chat-retention").pause();
    assert_eq!(queues.queue("chat-retention").revision() - before, 1);
    assert_eq!(queues.instance("chat-retention"), first);
    queues.queue("chat-retention").resume();
    queues.queue("chat-retention").unsubscribe(watching);
    queues.run_deferred_release();
    assert_ne!(queues.instance("chat-retention"), first);

    let held = queues.queue("chat-retention-held");
    let once = held.subscribe();
    held.unsubscribe(once);
    held.add(message("q1")).unwrap();
    let leave = held.subscribe();
    held.unsubscribe(leave);
    queues.run_deferred_release();
    assert_eq!(ids(queues.queue("chat-retention-held")), ["q1"]);
}

/// ts: a send or compaction hold that settles after its view left releases the emptied queue
#[test]
fn a_send_or_compaction_hold_that_settles_after_its_view_left_releases_the_emptied_queue() {
    let mut queues = ChatMessageQueues::new();
    let sending = queues.instance("chat-release-after-send");
    let queue = queues.queue("chat-release-after-send");
    let leave = queue.subscribe();
    queue.add(message("q1")).unwrap();
    let claimed = queue.claim().unwrap();
    queue.unsubscribe(leave);
    queues.run_deferred_release();
    // The send is still in flight, so the chat keeps its queue.
    assert_eq!(queues.instance("chat-release-after-send"), sending);
    queues.queue("chat-release-after-send").settle(&claimed.id, aiden_composer_core::queue::SettleOutcome::Sent);
    queues.run_deferred_release();
    assert_ne!(queues.instance("chat-release-after-send"), sending);

    let compacting = queues.instance("chat-release-after-compaction");
    let queue = queues.queue("chat-release-after-compaction");
    queue.hold_for_compaction();
    let once = queue.subscribe();
    queue.unsubscribe(once);
    queues.run_deferred_release();
    assert_eq!(queues.instance("chat-release-after-compaction"), compacting);
    queues.queue("chat-release-after-compaction").release_compaction_hold(Some(&CompactionHoldOutcome::Compacted));
    queues.run_deferred_release();
    assert_ne!(queues.instance("chat-release-after-compaction"), compacting);
}

/// ts: editing pauses dispatch; cancel preserves the original and save preserves queue position
#[test]
fn editing_pauses_dispatch_cancel_preserves_the_original_and_save_preserves_queue_position() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    queue.add(message("two")).unwrap();
    assert!(queue.edit("two"));
    assert_eq!(queue.claim(), None);
    queue.close_editor();
    assert_eq!(queue.snapshot().messages[1].text, "message two");
    queue.edit("two");
    queue.update(QueuedChatMessage { text: "edited".into(), ..message("two") }).unwrap();
    assert_eq!(queue.snapshot().messages[1].text, "edited");
    assert_eq!(queue.claim().map(|m| m.id).as_deref(), Some("one"));
}

/// ts: a queued message the person edits is no longer marked By voice
#[test]
fn a_queued_message_the_person_edits_is_no_longer_marked_by_voice() {
    let mut queue = ChatMessageQueue::new();
    let voice = |visualize| Some(QueuedMessageOptions { visualize, input_source: Some("voice".into()) });
    queue.add(QueuedChatMessage { options: voice(None), ..message("one") }).unwrap();
    queue.add(QueuedChatMessage { options: voice(Some(true)), ..message("two") }).unwrap();
    queue.edit("one");
    let first = queue.snapshot().messages[0].clone();
    queue.update(QueuedChatMessage { text: "my words now".into(), ..first }).unwrap();
    queue.edit("two");
    let second = queue.snapshot().messages[1].clone();
    queue.update(second).unwrap();
    assert_eq!(queue.snapshot().messages[0].options, None);
    assert_eq!(
        queue.snapshot().messages[1].options,
        Some(QueuedMessageOptions { visualize: Some(true), input_source: None })
    );
}

/// ts: blank and oversized edits leave the editor and original message intact
#[test]
fn blank_and_oversized_edits_leave_the_editor_and_original_message_intact() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    queue.edit("one");
    let blank = queue.update(QueuedChatMessage { text: " ".into(), ..message("one") });
    assert_eq!(blank, Err(QueueError::Empty));
    assert!(blank.unwrap_err().to_string().contains("Add a message"));
    let huge = queue.update(QueuedChatMessage { text: "x".repeat(1024 * 1024 + 1), ..message("one") });
    assert!(huge.unwrap_err().to_string().contains("1 MB"));
    assert_eq!(queue.snapshot().editing_id.as_deref(), Some("one"));
    assert_eq!(queue.snapshot().messages[0].text, "message one");
}

/// ts: queue capacity failures never consume another draft
#[test]
fn queue_capacity_failures_never_consume_another_draft() {
    let mut queue = ChatMessageQueue::new();
    for index in 0..20 {
        queue.add(message(&index.to_string())).unwrap();
    }
    let overflow = queue.add(message("overflow")).unwrap_err();
    assert!(overflow.to_string().contains("queue is full"));
    queue.add(message("0")).unwrap();
    assert_eq!(queue.snapshot().messages.len(), 20);
}

/// A queued image whose serialized queue, with `others`, is exactly `total` characters long.
fn image_filling(id: &str, others: &[QueuedChatMessage], total: usize) -> QueuedChatMessage {
    let shell = QueuedChatMessage {
        attachments: vec![attachment(json!({
            "id": format!("{id}-a"), "name": "photo.png", "kind": "image", "mimeType": "image/png", "size": 1, "data": ""
        }))],
        ..QueuedChatMessage::text(id, format!("image {id}"))
    };
    let mut list = others.to_vec();
    list.push(shell.clone());
    let padding = total.checked_sub(queued_messages_serialized_len(&list)).unwrap();
    let mut filled = shell;
    filled.attachments[0].data = Some("A".repeat(padding));
    list.pop();
    list.push(filled.clone());
    assert_eq!(queued_messages_serialized_len(&list), total);
    filled
}

/// ts: the attachment budget admits a queue at exactly 32 MB serialized and rejects one character more
#[test]
fn the_attachment_budget_admits_a_queue_at_exactly_32_mb_serialized_and_rejects_one_character_more() {
    let first = QueuedChatMessage { text: "keep me".into(), ..message("text") };
    let mut exact = ChatMessageQueue::new();
    exact.add(first.clone()).unwrap();
    exact.add(image_filling("fits", std::slice::from_ref(&first), MAX_QUEUE_SERIALIZED_LENGTH)).unwrap();
    assert_eq!(exact.snapshot().messages.len(), 2);

    let mut over = ChatMessageQueue::new();
    over.add(first.clone()).unwrap();
    let error =
        over.add(image_filling("over", std::slice::from_ref(&first), MAX_QUEUE_SERIALIZED_LENGTH + 1)).unwrap_err();
    assert!(error.to_string().contains("Send or remove attachments"));
    assert_eq!(ids(&over), ["text"]);
}

/// ts: the attachment budget counts an edit's new size, not its old one, and frees space on removal and send
#[test]
fn the_attachment_budget_counts_an_edits_new_size_not_its_old_one_and_frees_space_on_removal_and_send() {
    let mut queue = ChatMessageQueue::new();
    let big = image_filling("big", &[], MAX_QUEUE_SERIALIZED_LENGTH / 2);
    queue.add(big.clone()).unwrap();
    let second = image_filling("second", std::slice::from_ref(&big), MAX_QUEUE_SERIALIZED_LENGTH);
    queue.add(second).unwrap();
    assert_eq!(queue.add(message("third")), Err(QueueError::AttachmentBudget));

    // Shrinking the first message's text by one character makes room for exactly that much.
    queue.edit("big");
    queue.update(QueuedChatMessage { text: big.text[1..].to_owned(), ..big.clone() }).unwrap();
    assert_eq!(queue.snapshot().editing_id, None);
    queue.edit("big");
    let grown = queue.update(QueuedChatMessage { text: format!("{}xx", big.text), ..big.clone() });
    assert_eq!(grown, Err(QueueError::AttachmentBudget));
    queue.update(big.clone()).unwrap();
    assert_eq!(queue.snapshot().messages[0].text, big.text);

    queue.remove("second");
    queue.add(message("third")).unwrap();
    assert_eq!(ids(&queue), ["big", "third"]);

    let mut input = Delivery::default();
    input.deliver(&mut queue);
    let others = vec![queue.snapshot().messages[0].clone()];
    queue.add(image_filling("refill", &others, MAX_QUEUE_SERIALIZED_LENGTH)).unwrap();
    assert_eq!(ids(&queue), ["third", "refill"]);
}

/// ts: main persistence barrier and synchronous claim prevent early or duplicate sends
#[test]
fn main_persistence_barrier_and_synchronous_claim_prevent_early_or_duplicate_sends() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let mut input = Delivery::default();
    // The first pass claims and waits on the barrier; a second pass finds nothing to claim.
    let first = begin_delivery(&mut queue).unwrap();
    input.deliver(&mut queue);
    assert!(input.sent.is_empty());
    input.resume_after_idle(&mut queue, &first, true);
    assert_eq!(input.sent, ["one"]);
    assert!(queue.snapshot().messages.is_empty());
}

/// ts: route/readiness changes defer unsent messages without sending to the next chat
#[test]
fn route_readiness_changes_defer_unsent_messages_without_sending_to_the_next_chat() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let mut sent = Vec::new();
    let report = deliver_queued_message(
        &mut queue,
        || false,
        || true,
        |item| {
            sent.push(item.id.clone());
            SendResult::Sent
        },
    );
    assert_eq!(report, DeliveryReport::Deferred);
    assert!(sent.is_empty());
    assert_eq!(queue.snapshot().messages.len(), 1);
    assert_eq!(queue.snapshot().sending_id, None);
}

/// ts: stop during the saving barrier pauses delivery and explicit resume continues once
#[test]
fn stop_during_the_saving_barrier_pauses_delivery_and_explicit_resume_continues_once() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let mut input = Delivery::default();
    let pending = begin_delivery(&mut queue).unwrap();
    queue.pause();
    input.resume_after_idle(&mut queue, &pending, true);
    input.deliver(&mut queue);
    assert!(input.sent.is_empty());
    queue.resume();
    input.deliver(&mut queue);
    assert_eq!(input.sent, ["one"]);
}

/// ts: definite failures preserve the message and pause all later messages
#[test]
fn definite_failures_preserve_the_message_and_pause_all_later_messages() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    queue.add(message("two")).unwrap();
    let report = deliver_queued_message(&mut queue, || true, || true, |_| SendResult::Failed);
    assert!(matches!(report, DeliveryReport::Sent(_, SendResult::Failed)), "one error is reported");
    assert!(queue.snapshot().paused);
    assert_eq!(queue.snapshot().messages.len(), 2);
    assert_eq!(queue.claim(), None);
}

/// ts: uncertain append outcomes are removed from the queue and never replayed
#[test]
fn uncertain_append_outcomes_are_removed_from_the_queue_and_never_replayed() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    queue.add(message("two")).unwrap();
    deliver_queued_message(&mut queue, || true, || true, |_| SendResult::UnknownAppend);
    assert_eq!(ids(&queue), ["two"]);
    assert!(queue.snapshot().paused);
}

/// ts: a persistence timeout pauses without appending or dropping the queued message
#[test]
fn a_persistence_timeout_pauses_without_appending_or_dropping_the_queued_message() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let mut input = Delivery::default();
    let report = deliver_queued_message(&mut queue, || true, || false, |_| SendResult::Sent);
    input.record(&report);
    assert!(input.sent.is_empty());
    assert_eq!(input.errors, 1);
    assert_eq!(queue.snapshot().messages.len(), 1);
    assert!(queue.snapshot().paused);
}

/// ts: deleting a chat while waiting for persistence invalidates its claimed message
#[test]
fn deleting_a_chat_while_waiting_for_persistence_invalidates_its_claimed_message() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let mut input = Delivery::default();
    let pending = begin_delivery(&mut queue).unwrap();
    queue.discard();
    input.resume_after_idle(&mut queue, &pending, true);
    assert!(input.sent.is_empty());
    assert!(queue.snapshot().messages.is_empty());
}

/// ts: messages queued during compaction deliver in order only after it completes
#[test]
fn messages_queued_during_compaction_deliver_in_order_only_after_it_completes() {
    let mut queue = ChatMessageQueue::new();
    queue.hold_for_compaction();
    for id in ["one", "two", "three"] {
        queue.add(message(id)).unwrap();
    }
    assert!(drain(&mut queue).is_empty(), "nothing is sent while compaction runs");
    assert_eq!(queue.snapshot().messages.len(), 3);

    assert!(!queue.release_compaction_hold(Some(&CompactionHoldOutcome::Compacted)));
    assert_eq!(drain(&mut queue), ["one", "two", "three"]);
    assert!(!queue.snapshot().paused);
}

/// ts: a compaction that was unnecessary or never admitted releases the queue unpaused
#[test]
fn a_compaction_that_was_unnecessary_or_never_admitted_releases_the_queue_unpaused() {
    for reason in ["already_compact", "busy"] {
        let mut queue = ChatMessageQueue::new();
        queue.hold_for_compaction();
        queue.add(message("one")).unwrap();
        let outcome = CompactionHoldOutcome::NotCompacted { reason: reason.into() };
        assert!(!queue.release_compaction_hold(Some(&outcome)));
        assert_eq!(drain(&mut queue), ["one"], "{reason}");
    }
}

/// ts: failed, cancelled or errored compaction keeps queued messages paused until resumed
#[test]
fn failed_cancelled_or_errored_compaction_keeps_queued_messages_paused_until_resumed() {
    let failed = |reason: &str| Some(CompactionHoldOutcome::NotCompacted { reason: reason.into() });
    for outcome in [failed("compaction_failed"), failed("cancelled"), failed("provider_unavailable"), None] {
        let mut queue = ChatMessageQueue::new();
        queue.hold_for_compaction();
        queue.add(message("one")).unwrap();
        queue.add(message("two")).unwrap();
        assert!(queue.release_compaction_hold(outcome.as_ref()));
        assert!(drain(&mut queue).is_empty(), "paused queue does not replay");
        assert_eq!(ids(&queue), ["one", "two"]);
        queue.resume();
        assert_eq!(drain(&mut queue), ["one", "two"]);
    }
}

/// ts: releasing a failed compaction with an empty queue does not pause later sends
#[test]
fn releasing_a_failed_compaction_with_an_empty_queue_does_not_pause_later_sends() {
    let mut queue = ChatMessageQueue::new();
    queue.hold_for_compaction();
    let outcome = CompactionHoldOutcome::NotCompacted { reason: "compaction_failed".into() };
    assert!(!queue.release_compaction_hold(Some(&outcome)));
    queue.add(message("later")).unwrap();
    assert_eq!(queue.claim().map(|m| m.id).as_deref(), Some("later"));
}

/// ts: a delivery waiting for idle defers when compaction takes the chat
#[test]
fn a_delivery_waiting_for_idle_defers_when_compaction_takes_the_chat() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let mut input = Delivery::default();
    let pending = begin_delivery(&mut queue).unwrap();
    queue.hold_for_compaction();
    input.resume_after_idle(&mut queue, &pending, true);
    assert!(input.sent.is_empty());
    assert_eq!(queue.snapshot().sending_id, None);
    assert!(!queue.snapshot().paused);
    queue.release_compaction_hold(Some(&CompactionHoldOutcome::Compacted));
    assert_eq!(drain(&mut queue), ["one"]);
}

/// `forkSummaryHoldsSend` (renderer/shared/chat-copy-contract.ts) for a lineage whose summary
/// is in `state`.
fn fork_summary_holds_send(state: Option<&str>) -> bool {
    matches!(state, Some("pending" | "failed"))
}

/// ts: a fork's follow-ups wait through a pending or failed summary and send in order once it settles
#[test]
fn a_forks_follow_ups_wait_through_a_pending_or_failed_summary_and_send_in_order_once_it_settles() {
    let mut queue = ChatMessageQueue::new();
    queue.hold_for_fork_summary(fork_summary_holds_send(Some("pending")));
    for id in ["one", "two"] {
        queue.add(message(id)).unwrap();
    }
    assert!(drain(&mut queue).is_empty(), "nothing sends while the summary runs");

    // A failed summary still holds: main refuses the send until Retry or Continue.
    queue.hold_for_fork_summary(fork_summary_holds_send(Some("failed")));
    // An unrelated compaction settling does not release the fork's hold.
    queue.hold_for_compaction();
    queue.release_compaction_hold(Some(&CompactionHoldOutcome::Compacted));
    assert!(drain(&mut queue).is_empty());
    assert_eq!(ids(&queue), ["one", "two"]);
    assert!(!queue.snapshot().paused, "held messages are kept, not failed");

    // Continue without summary drops the summary; the queue proceeds in order.
    queue.hold_for_fork_summary(fork_summary_holds_send(None));
    assert_eq!(drain(&mut queue), ["one", "two"]);
}

/// ts: a delivery waiting for idle defers when a fork summary starts holding sends
#[test]
fn a_delivery_waiting_for_idle_defers_when_a_fork_summary_starts_holding_sends() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let mut input = Delivery::default();
    let pending = begin_delivery(&mut queue).unwrap();
    queue.hold_for_fork_summary(true);
    input.resume_after_idle(&mut queue, &pending, true);
    assert!(input.sent.is_empty());
    queue.hold_for_fork_summary(false);
    assert_eq!(drain(&mut queue), ["one"]);
}

/// ts: steering a later queued message sends only its text and leaves the rest in order
#[test]
fn steering_a_later_queued_message_sends_only_its_text_and_leaves_the_rest_in_order() {
    let mut queue = ChatMessageQueue::new();
    for id in ["one", "two", "three"] {
        queue.add(message(id)).unwrap();
    }
    let claimed = begin_steer_queued(&mut queue, "two").unwrap();
    let admitted = vec![claimed.text.clone()];
    // The row is held while admission is in flight, so auto-delivery waits.
    assert_eq!(queue.claim(), None);
    let result: Result<_, TestError> =
        Ok(receipt(json!({"admitted": true, "queue": "steer", "committed": true, "messageId": "m-1"})));
    let outcome = finish_steer_queued(&mut queue, &claimed, result, false);
    assert_eq!(outcome, SteerQueuedOutcome::Admitted);
    assert_eq!(admitted, ["message two"]);
    assert_eq!(ids(&queue), ["one", "three"]);
    assert!(!queue.snapshot().paused);
    assert_eq!(queue.claim().map(|m| m.id).as_deref(), Some("one"));
}

/// ts: an explicit steer works while the queue is paused and keeps it paused
#[test]
fn an_explicit_steer_works_while_the_queue_is_paused_and_keeps_it_paused() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    queue.pause();
    let outcome = steer_queued_message::<TestError>(
        &mut queue,
        "one",
        |_| Ok(receipt(json!({"admitted": true, "queue": "steer", "committed": true, "messageId": "m"}))),
        || false,
    );
    assert_eq!(outcome, SteerQueuedOutcome::Admitted);
    assert!(ids(&queue).is_empty());
    assert!(queue.snapshot().paused);
}

/// ts: a steer committed as history after the run ended is removed, never resent as a turn
#[test]
fn a_steer_committed_as_history_after_the_run_ended_is_removed_never_resent_as_a_turn() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let outcome = steer_queued_message::<TestError>(
        &mut queue,
        "one",
        |_| Ok(receipt(json!({"admitted": false, "reason": "run_not_active", "committed": true, "messageId": "m"}))),
        || false,
    );
    assert_eq!(outcome, SteerQueuedOutcome::Committed(Some(RunInputRejectionReason::RunNotActive)));
    assert!(ids(&queue).is_empty());
    assert!(drain(&mut queue).is_empty());
}

/// ts: input saved as history but not taken by the run reads the same as on the phones
#[test]
fn input_saved_as_history_but_not_taken_by_the_run_reads_the_same_as_on_the_phones() {
    // Mirrors AidenRunInputPresentation.receipt on iOS and Android for committed rejections.
    assert_eq!(
        committed_run_input_notice(Some(RunInputRejectionReason::Cancelled)),
        "Saved to the chat \u{2014} the run was cancelled before it could use it"
    );
    assert_eq!(
        committed_run_input_notice(Some(RunInputRejectionReason::Capacity)),
        "Saved to the chat \u{2014} the run queue was full"
    );
    assert_eq!(
        committed_run_input_notice(Some(RunInputRejectionReason::Invalid)),
        "Saved to the chat \u{2014} it wasn't sent to the run"
    );
    for reason in [Some(RunInputRejectionReason::RunNotActive), None] {
        assert_eq!(
            committed_run_input_notice(reason),
            "Saved to the chat \u{2014} the run ended before it could use it"
        );
    }
}

/// ts: an uncommitted steer rejection keeps the message queued for the normal follow-up
#[test]
fn an_uncommitted_steer_rejection_keeps_the_message_queued_for_the_normal_follow_up() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let outcome = steer_queued_message::<TestError>(
        &mut queue,
        "one",
        |_| Ok(receipt(json!({"admitted": false, "reason": "capacity", "committed": false}))),
        || false,
    );
    assert_eq!(outcome, SteerQueuedOutcome::Rejected(Some(RunInputRejectionReason::Capacity)));
    assert!(!queue.snapshot().paused);
    assert_eq!(drain(&mut queue), ["one"]);
}

/// ts: an unknown steer outcome keeps the message but stops auto-delivery
#[test]
fn an_unknown_steer_outcome_keeps_the_message_but_stops_auto_delivery() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let error: TestError = "outcome requires reconciliation";
    let outcome = steer_queued_message(&mut queue, "one", |_| Err(error), || false);
    assert_eq!(outcome, SteerQueuedOutcome::Unknown(error));
    assert_eq!(ids(&queue), ["one"]);
    assert!(queue.snapshot().paused);
    assert!(drain(&mut queue).is_empty());
}

fn late_steer(id: &str) -> QueuedChatMessage {
    QueuedChatMessage::text(id, format!("guidance {id}"))
}

/// ts: a steer that misses a run finishing up is queued and sent once as the next turn
#[test]
fn a_steer_that_misses_a_run_finishing_up_is_queued_and_sent_once_as_the_next_turn() {
    // After agent_end the run stays open briefly, so the pane still offers Steer, but main
    // refuses the guidance unsaved.
    let mut queue = ChatMessageQueue::new();
    queue.add(message("earlier")).unwrap();
    let run_open = Cell::new(true);
    let attempts = Cell::new(0);
    let outcome = steer_draft_or_queue::<TestError>(
        &mut queue,
        late_steer("late"),
        Some("stream-1"),
        || false,
        |_stream, _text| {
            admit_run_input_once_started(
                || {
                    attempts.set(attempts.get() + 1);
                    Ok(unsaved_not_active())
                },
                || run_open.get(),
                // The run settles while admission waits.
                |_| run_open.set(false),
                &RUN_INPUT_START_RETRY_MS,
            )
        },
    )
    .unwrap();
    assert_eq!(outcome, SteerDraftOutcome::Queued { paused: false });
    assert_eq!(attempts.get(), 1);
    assert_eq!(ids(&queue), ["earlier", "late"], "it waits behind earlier follow-ups");

    // Two delivery passes race once the run settles; each message goes out once.
    let mut input = Delivery::default();
    let first = begin_delivery(&mut queue).unwrap();
    assert_eq!(begin_delivery(&mut queue), None);
    input.resume_after_idle(&mut queue, &first, true);
    for _ in 0..4 {
        input.deliver(&mut queue);
    }
    assert_eq!(input.sent, ["earlier", "late"]);
    assert!(ids(&queue).is_empty());
}

/// ts: a steer after the run already ended is queued without asking the run
#[test]
fn a_steer_after_the_run_already_ended_is_queued_without_asking_the_run() {
    let mut queue = ChatMessageQueue::new();
    let mut admissions = 0;
    let outcome = steer_draft_or_queue::<TestError>(
        &mut queue,
        late_steer("late"),
        None,
        || false,
        |_, _| {
            admissions += 1;
            Ok(unsaved_not_active())
        },
    )
    .unwrap();
    assert_eq!(outcome, SteerDraftOutcome::Queued { paused: false });
    assert_eq!(admissions, 0);
    assert_eq!(drain(&mut queue), ["late"]);
}

/// ts: a late steer into a paused queue waits for Resume
#[test]
fn a_late_steer_into_a_paused_queue_waits_for_resume() {
    let mut queue = ChatMessageQueue::new();
    queue.pause();
    let outcome = steer_draft_or_queue::<TestError>(
        &mut queue,
        late_steer("late"),
        Some("stream-1"),
        || false,
        |_, _| Ok(unsaved_not_active()),
    )
    .unwrap();
    assert_eq!(outcome, SteerDraftOutcome::Queued { paused: true });
    assert!(drain(&mut queue).is_empty());
    queue.resume();
    assert_eq!(drain(&mut queue), ["late"]);
}

/// ts: a steer into a run the person is stopping keeps the draft and sends nothing
#[test]
fn a_steer_into_a_run_the_person_is_stopping_keeps_the_draft_and_sends_nothing() {
    // Stop pressed before Steer: nothing reaches main.
    let mut before = ChatMessageQueue::new();
    let mut admissions = 0;
    let outcome = steer_draft_or_queue::<TestError>(
        &mut before,
        late_steer("late"),
        Some("stream-1"),
        || true,
        |_, _| {
            admissions += 1;
            Ok(unsaved_not_active())
        },
    )
    .unwrap();
    assert_eq!(outcome, SteerDraftOutcome::Rejected(Some(RunInputRejectionReason::Cancelled)));
    assert_eq!(admissions, 0);
    assert!(drain(&mut before).is_empty());

    // Stop pressed while admission waits for the run.
    let mut during = ChatMessageQueue::new();
    let stopping = Cell::new(false);
    let outcome = steer_draft_or_queue::<TestError>(
        &mut during,
        late_steer("late"),
        Some("stream-1"),
        || stopping.get(),
        |_, _| {
            stopping.set(true);
            Ok(unsaved_not_active())
        },
    )
    .unwrap();
    assert_eq!(outcome, SteerDraftOutcome::Rejected(Some(RunInputRejectionReason::Cancelled)));
    assert!(ids(&during).is_empty());
    assert!(drain(&mut during).is_empty());

    // Stop pressed with no stream left to steer.
    let mut ended = ChatMessageQueue::new();
    let outcome = steer_draft_or_queue::<TestError>(
        &mut ended,
        late_steer("late"),
        None,
        || true,
        |_, _| Ok(unsaved_not_active()),
    )
    .unwrap();
    assert!(matches!(outcome, SteerDraftOutcome::Rejected(_)));
    assert!(ids(&ended).is_empty());
}

/// ts: a late steer main already saved, or refused for another reason, is never queued
#[test]
fn a_late_steer_main_already_saved_or_refused_for_another_reason_is_never_queued() {
    let cases = [
        (
            json!({"admitted": false, "reason": "run_not_active", "committed": true, "messageId": "m"}),
            SteerDraftOutcome::Committed(Some(RunInputRejectionReason::RunNotActive)),
        ),
        (
            json!({"admitted": false, "reason": "capacity", "committed": false}),
            SteerDraftOutcome::Rejected(Some(RunInputRejectionReason::Capacity)),
        ),
        (
            json!({"admitted": false, "reason": "cancelled", "committed": false}),
            SteerDraftOutcome::Rejected(Some(RunInputRejectionReason::Cancelled)),
        ),
    ];
    for (answer, expected) in cases {
        let mut queue = ChatMessageQueue::new();
        let answer = receipt(answer);
        let reason = answer.reason;
        let outcome = steer_draft_or_queue::<TestError>(
            &mut queue,
            late_steer("late"),
            Some("stream-1"),
            || false,
            |_, _| Ok(answer),
        )
        .unwrap();
        assert_eq!(outcome, expected);
        assert!(drain(&mut queue).is_empty(), "{reason:?} is not sent as a turn");
    }
    let mut queue = ChatMessageQueue::new();
    let error: TestError = "outcome requires reconciliation";
    let outcome =
        steer_draft_or_queue(&mut queue, late_steer("late"), Some("stream-1"), || false, |_, _| Err(error)).unwrap();
    assert_eq!(outcome, SteerDraftOutcome::Unknown(error));
    assert!(ids(&queue).is_empty());
}

/// ts: a queued row whose steer misses the run stays queued and sends once as the next turn
#[test]
fn a_queued_row_whose_steer_misses_the_run_stays_queued_and_sends_once_as_the_next_turn() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let outcome = steer_queued_message::<TestError>(&mut queue, "one", |_| Ok(unsaved_not_active()), || false);
    assert_eq!(outcome, SteerQueuedOutcome::Rejected(Some(RunInputRejectionReason::RunNotActive)));
    assert!(!queue.snapshot().paused);
    assert_eq!(drain(&mut queue), ["one"]);
}

/// ts: a queued row steered while the person presses Stop reports the stop, not a run that ended
#[test]
fn a_queued_row_steered_while_the_person_presses_stop_reports_the_stop_not_a_run_that_ended() {
    let mut queue = ChatMessageQueue::new();
    queue.add(message("one")).unwrap();
    let stopping = Cell::new(false);
    let outcome = steer_queued_message::<TestError>(
        &mut queue,
        "one",
        |_| {
            stopping.set(true);
            Ok(unsaved_not_active())
        },
        || stopping.get(),
    );
    assert_eq!(outcome, SteerQueuedOutcome::Rejected(Some(RunInputRejectionReason::Cancelled)));
    assert_eq!(ids(&queue), ["one"], "the row stays queued for the person to resend or remove");
}

/// ts: messages a run cannot take as guidance are never offered to admission
#[test]
fn messages_a_run_cannot_take_as_guidance_are_never_offered_to_admission() {
    let mut queue = ChatMessageQueue::new();
    let unsteerable = vec![
        QueuedChatMessage { attachments: vec![text_attachment()], ..QueuedChatMessage::text("file", "see file") },
        QueuedChatMessage {
            options: Some(QueuedMessageOptions { visualize: Some(true), input_source: None }),
            ..QueuedChatMessage::text("visual", "draw it")
        },
        QueuedChatMessage {
            skill_invocation: Some(json!({"name": "s"})),
            ..QueuedChatMessage::text("skill", "run it")
        },
        QueuedChatMessage { attachments: vec![text_attachment()], ..QueuedChatMessage::text("blank", "   ") },
        QueuedChatMessage::text("huge", "x".repeat(200_001)),
    ];
    for item in &unsteerable {
        queue.add(item.clone()).unwrap();
    }
    queue.add(message("editing")).unwrap();
    queue.edit("editing");
    let calls = Cell::new(0);
    let mut targets: Vec<String> = unsteerable.iter().map(|item| item.id.clone()).collect();
    targets.extend(["editing".to_owned(), "missing".to_owned()]);
    for id in &targets {
        let outcome = steer_queued_message::<TestError>(
            &mut queue,
            id,
            |_| {
                calls.set(calls.get() + 1);
                Ok(receipt(json!({"admitted": true, "committed": true})))
            },
            || false,
        );
        assert_eq!(outcome, SteerQueuedOutcome::Unavailable, "{id}");
    }
    assert_eq!(calls.get(), 0);
    assert_eq!(queue.snapshot().messages.len(), unsteerable.len() + 1);
    assert!(can_steer_queued_message(&message("plain")));
}

/// ts: guidance sent while this window's run is still starting waits for the run to take input
#[test]
fn guidance_sent_while_this_windows_run_is_still_starting_waits_for_the_run_to_take_input() {
    // Main answers run_not_active until Pi begins the first turn.
    let mut answers = vec![
        unsaved_not_active(),
        unsaved_not_active(),
        receipt(json!({"admitted": true, "queue": "steer", "committed": true, "messageId": "m1"})),
    ]
    .into_iter();
    let mut waits = Vec::new();
    let result = admit_run_input_once_started::<TestError>(
        || Ok(answers.next().unwrap()),
        || true,
        |ms| waits.push(ms),
        &RUN_INPUT_START_RETRY_MS,
    )
    .unwrap();
    assert_eq!(result, receipt(json!({"admitted": true, "queue": "steer", "committed": true, "messageId": "m1"})));
    assert_eq!(waits.len(), 2);
    assert_eq!(answers.len(), 0);
}

/// ts: guidance for a run that ended, was stopped or never starts still reports it ended
#[test]
fn guidance_for_a_run_that_ended_was_stopped_or_never_starts_still_reports_it_ended() {
    let attempts = Cell::new(0);
    let admit = || {
        attempts.set(attempts.get() + 1);
        Ok::<_, TestError>(unsaved_not_active())
    };
    // The window's run settled: no retry.
    let result = admit_run_input_once_started(admit, || false, |_| {}, &RUN_INPUT_START_RETRY_MS).unwrap();
    assert_eq!(result, unsaved_not_active());
    assert_eq!(attempts.get(), 1);

    // The run ends (or Stop is pressed) while waiting.
    attempts.set(0);
    let live = Cell::new(true);
    let result =
        admit_run_input_once_started(admit, || live.get(), |_| live.set(false), &RUN_INPUT_START_RETRY_MS).unwrap();
    assert_eq!(result, unsaved_not_active());
    assert_eq!(attempts.get(), 1);

    // Waiting is bounded.
    attempts.set(0);
    let result = admit_run_input_once_started(admit, || true, |_| {}, &[1, 1, 1]).unwrap();
    assert_eq!(result, unsaved_not_active());
    assert_eq!(attempts.get(), 4);
}

/// ts: only a run that has not started yet is waited for
#[test]
fn only_a_run_that_has_not_started_yet_is_waited_for() {
    for answer in [
        json!({"admitted": false, "reason": "capacity", "committed": false}),
        json!({"admitted": false, "reason": "cancelled", "committed": false}),
        json!({"admitted": false, "reason": "run_not_active", "committed": true, "messageId": "m"}),
    ] {
        let answer = receipt(answer);
        let attempts = Cell::new(0);
        let result = admit_run_input_once_started::<TestError>(
            || {
                attempts.set(attempts.get() + 1);
                Ok(answer.clone())
            },
            || true,
            |_| {},
            &RUN_INPUT_START_RETRY_MS,
        )
        .unwrap();
        assert_eq!(result, answer);
        assert_eq!(attempts.get(), 1);
    }
}

/// ts: queued messages with grabbed browser elements allow empty text and cannot be steered
#[test]
fn queued_messages_with_grabbed_browser_elements_allow_empty_text_and_cannot_be_steered() {
    let mut queue = ChatMessageQueue::new();
    let element = json!({
        "version": 1,
        "id": "el-q1",
        "label": "<NavBar />",
        "framework": "react",
        "tagName": "nav",
        "selector": "header > nav",
        "htmlSnippet": "<nav></nav>",
        "boundingBox": {"x": 0, "y": 0, "width": 400, "height": 48},
        "pageUrl": "http://localhost:3000/",
        "capturedAt": 1
    });
    let item = QueuedChatMessage { grabbed_elements: Some(vec![element]), ..QueuedChatMessage::text("q-grab", "") };
    queue.add(item.clone()).unwrap();
    assert_eq!(queue.snapshot().messages.len(), 1);
    let stored = &queue.snapshot().messages[0].grabbed_elements.as_ref().unwrap()[0];
    assert_eq!(stored.get("id").and_then(Value::as_str), Some("el-q1"));
    assert!(!can_steer_queued_message(&QueuedChatMessage { text: "Update nav".into(), ..item }));
}
