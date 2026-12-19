//! port-of: main/services/chat-activity-core.test.ts
//!
//! "generation ownership wires activity start, settlement, and reload snapshot" greps the Electron
//! handlers; the desktop's wiring is proved by `apps/aiden-desktop/tests/e2e/chat_activity_core.rs`.

use std::cell::RefCell;
use std::rc::Rc;

use aiden_chat_orchestration::chat_activity::{
    ChatActivityNow, ChatActivityRegistry,
    ChatAttentionKind::{Approval, Input},
};
use aiden_shared::chat_activity::ChatActivitySnapshot;

type Published = Rc<RefCell<Vec<ChatActivitySnapshot>>>;

fn registry() -> (ChatActivityRegistry, Published) {
    let published = Published::default();
    let sink = Rc::clone(&published);
    (ChatActivityRegistry::new(move |snapshot| sink.borrow_mut().push(snapshot)), published)
}

fn active(revision: u64, ids: &[&str]) -> ChatActivitySnapshot {
    ChatActivitySnapshot {
        revision,
        active_chat_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
        ..Default::default()
    }
}

/// ts: chat activity publishes only visible per-chat transitions
#[test]
fn chat_activity_publishes_only_visible_per_chat_transitions() {
    let (mut registry, published) = registry();
    registry.begin("stream-a", "chat-a");
    registry.begin("stream-a", "chat-a");
    registry.begin("stream-b", "chat-a");
    registry.settle("stream-a");
    registry.settle("missing");
    assert_eq!(*published.borrow(), [active(1, &["chat-a"])]);
    assert_eq!(registry.snapshot(), active(1, &["chat-a"]));

    registry.settle("stream-b");
    assert_eq!(published.borrow().last(), Some(&active(2, &[])));
}

/// ts: reusing a stream id settles its old chat before activating the new chat
#[test]
fn reusing_a_stream_id_settles_its_old_chat_before_activating_the_new_chat() {
    let (mut registry, published) = registry();
    registry.begin("stream-a", "chat-a");
    registry.begin("stream-a", "chat-b");
    assert_eq!(*published.borrow(), [active(1, &["chat-a"]), active(2, &[]), active(3, &["chat-b"])]);
}

/// ts: activity snapshots never silently omit concurrently active chats
#[test]
fn activity_snapshots_never_silently_omit_concurrently_active_chats() {
    let (mut registry, _) = registry();
    for index in 0..257 {
        registry.begin(&format!("stream-{index}"), &format!("chat-{index}"));
    }
    let snapshot = registry.snapshot();
    assert_eq!(snapshot.active_chat_ids.len(), 257);
    assert_eq!(snapshot.active_chat_ids[256], "chat-256");
}

/// ts: attention prompts project to chat row signals and clear on answer or settle
#[test]
fn attention_prompts_project_to_chat_row_signals_and_clear_on_answer_or_settle() {
    let (mut registry, published) = registry();
    registry.begin("stream-a", "chat-a");
    registry.request_attention("approval-1", "stream-a", Approval);
    registry.request_attention("approval-2", "stream-a", Approval);
    registry.request_attention("question-1", "stream-a", Input);
    assert_eq!(registry.snapshot().approval_chat_ids, ["chat-a"]);
    assert_eq!(registry.snapshot().input_chat_ids, ["chat-a"]);
    // A second approval in an already-flagged chat is not a visible change.
    assert_eq!(published.borrow().len(), 3);

    registry.resolve_attention("approval-1");
    assert_eq!(registry.snapshot().approval_chat_ids, ["chat-a"]);
    registry.resolve_attention("approval-2");
    assert!(registry.snapshot().approval_chat_ids.is_empty());

    // Settling withdraws anything the stream still holds.
    registry.settle("stream-a");
    assert!(registry.snapshot().active_chat_ids.is_empty());
    assert!(registry.snapshot().input_chat_ids.is_empty());
    assert!(published.borrow().is_sorted_by_key(|snapshot| snapshot.revision));
}

/// ts: prompts from streams the registry does not own are ignored
#[test]
fn prompts_from_streams_the_registry_does_not_own_are_ignored() {
    let (mut registry, published) = registry();
    registry.request_attention("approval-1", "child-stream", Approval);
    registry.resolve_attention("unknown");
    assert!(published.borrow().is_empty());
    assert_eq!(registry.snapshot(), active(0, &[]));
}

/// ts: touch publishes a new revision with the same chats, so listeners reread
#[test]
fn touch_publishes_a_new_revision_with_the_same_chats_so_listeners_reread() {
    let (mut registry, published) = registry();
    registry.begin("stream-a", "chat-a");
    registry.touch();
    assert_eq!(*published.borrow(), [active(1, &["chat-a"]), active(2, &["chat-a"])]);
}

/// ts: background subagents report backgroundSubagentChatIds separately from activeChatIds and clear on settle or chat delete
#[test]
fn background_subagents_report_separately_from_active_chats_and_clear_on_settle_or_chat_delete() {
    let (mut registry, published) = registry();
    registry.begin_background_subagent("run-1", "chat-bg");
    registry.begin_background_subagent("run-2", "chat-bg");
    // A second background run in the same chat is not a visible change.
    assert_eq!(published.borrow().len(), 1);
    assert!(registry.snapshot().active_chat_ids.is_empty());
    assert_eq!(registry.snapshot().background_subagent_chat_ids, ["chat-bg"]);

    registry.settle_background_subagent("run-1");
    assert_eq!(published.borrow().len(), 1);
    assert_eq!(registry.snapshot().background_subagent_chat_ids, ["chat-bg"]);

    registry.settle_background_subagent("run-2");
    assert_eq!(published.borrow().len(), 2);
    assert!(registry.snapshot().background_subagent_chat_ids.is_empty());

    registry.begin_background_subagent("run-3", "chat-bg");
    registry.settle_background_subagents_for_chat("chat-bg");
    assert!(registry.snapshot().background_subagent_chat_ids.is_empty());
}

/// ts: background subagent attention projects into approvalChatIds and inputChatIds and auto-cleans on settle
#[test]
fn background_subagent_attention_projects_into_chat_ids_and_auto_cleans_on_settle() {
    let (mut registry, _) = registry();
    registry.begin_background_subagent("run-q1", "chat-bg");
    registry.request_background_attention("esc-1", "run-q1", "chat-bg", Input);
    assert_eq!(registry.snapshot().input_chat_ids, ["chat-bg"]);
    assert!(registry.snapshot().approval_chat_ids.is_empty());

    registry.request_background_attention("app-1", "run-q1", "chat-bg", Approval);
    assert_eq!(registry.snapshot().approval_chat_ids, ["chat-bg"]);
    assert_eq!(registry.snapshot().input_chat_ids, ["chat-bg"]);

    registry.resolve_background_attention("esc-1");
    assert!(registry.snapshot().input_chat_ids.is_empty());
    assert_eq!(registry.snapshot().approval_chat_ids, ["chat-bg"]);

    // Settling the run clears what it still asks.
    registry.settle_background_subagent("run-q1");
    assert!(registry.snapshot().approval_chat_ids.is_empty());
    assert!(registry.snapshot().background_subagent_chat_ids.is_empty());

    // Settling a chat clears what every run in it still asks.
    registry.begin_background_subagent("run-q2", "chat-bg-2");
    registry.request_background_attention("esc-2", "run-q2", "chat-bg-2", Input);
    assert_eq!(registry.snapshot().input_chat_ids, ["chat-bg-2"]);
    registry.settle_background_subagents_for_chat("chat-bg-2");
    assert!(registry.snapshot().input_chat_ids.is_empty());
}

/// Rust only: the desktop hands over all it runs and waits for; only what changed is published.
#[test]
fn reconciling_begins_settles_and_withdraws_what_changed() {
    let (mut registry, published) = registry();
    let id = str::to_owned;
    let mut now = ChatActivityNow {
        streams: vec![(id("stream-a"), id("chat-a"))],
        background_runs: vec![(id("run-1"), id("chat-bg"))],
        prompts: vec![(id("approval-1"), id("chat-a"), Approval), (id("question-1"), id("chat-idle"), Input)],
    };
    registry.reconcile(&now);
    let snapshot = registry.snapshot();
    assert_eq!(snapshot.active_chat_ids, ["chat-a"]);
    assert_eq!(snapshot.background_subagent_chat_ids, ["chat-bg"]);
    assert_eq!(snapshot.approval_chat_ids, ["chat-a"]);
    assert_eq!(snapshot.input_chat_ids, ["chat-idle"]);

    let seen = published.borrow().len();
    registry.reconcile(&now);
    assert_eq!(published.borrow().len(), seen, "nothing changed");

    // The turn ends with its approval still listed: the chat waits, but nothing runs in it.
    now.streams.clear();
    registry.reconcile(&now);
    assert!(registry.snapshot().active_chat_ids.is_empty());
    assert_eq!(registry.snapshot().approval_chat_ids, ["chat-a"]);

    registry.reconcile(&ChatActivityNow::default());
    assert_eq!(registry.snapshot(), active(registry.snapshot().revision, &[]));
}
