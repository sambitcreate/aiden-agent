//! port-of: main/services/pi-session-port.test.ts

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::session::{CompactionAppend, ProjectedSession, SessionPort};
use aiden_agent_testkit::{memory_session, message_text};
use aiden_json::{Value, json};
use std::sync::Arc;

fn user(text: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::user_text(text, timestamp)
}

/// ts: current Pi session port preserves journal context and rollback behavior
#[tokio::test(start_paused = true)]
async fn current_pi_session_port_preserves_journal_context_and_rollback_behavior() {
    let port = memory_session("port-test");
    port.append_message(&user("first", 1.0)).await.unwrap();
    let leaf = port.leaf_id().await.unwrap();
    port.append_message(&user("second", 2.0)).await.unwrap();
    port.move_to(leaf.as_deref()).await.unwrap();
    let texts: Vec<_> = port.build_context().await.unwrap().messages.iter().map(message_text).collect();
    assert_eq!(texts, vec!["first"]);
    assert_eq!(port.entries().await.unwrap().len(), 2);
}

/// ts: large ${source} tails preserve summary, order and subsequent messages
#[tokio::test(start_paused = true)]
async fn large_source_tails_preserve_summary_order_and_subsequent_messages() {
    // The `checkpoint` source; custom entry projectors are not ported (see the ledger).
    let port = memory_session("large-checkpoint");
    port.append_message(&user("old history", 1.0)).await.unwrap();
    let tail: Vec<AgentMessage> = (0..120_000).map(|i| user(&format!("tail {i}"), f64::from(i) + 2.0)).collect();
    port.append_compaction(CompactionAppend {
        id: "checkpoint".to_owned(),
        summary: "durable checkpoint".to_owned(),
        retained_tail: tail.clone(),
        tokens_before: 500_000.0,
        details: None,
        usage: None,
    })
    .await
    .unwrap();
    port.append_message(&user("current request", 200_000.0)).await.unwrap();
    let context = port.build_context().await.unwrap();
    assert_eq!(context.messages.len(), tail.len() + 2);
    match &context.messages[0] {
        AgentMessage::CompactionSummary(summary) => assert_eq!(summary.summary, "durable checkpoint"),
        other => panic!("expected a summary, got {}", other.role()),
    }
    for (index, message) in context.messages[1..=tail.len()].iter().enumerate() {
        assert_eq!(message_text(message), format!("tail {index}"));
    }
    assert_eq!(message_text(context.messages.last().unwrap()), "current request");
    assert_eq!(tail.len(), 120_000);
}

/// ts: entry-projector views do not expose a native Pi session
#[tokio::test(start_paused = true)]
async fn entry_projector_views_do_not_expose_a_native_pi_session() {
    let native = memory_session("projector-port-test");
    native.append_custom_entry("plugin.note.v1", Value::from("remember")).await.unwrap();
    let native: Arc<dyn SessionPort> = native;
    let projected = ProjectedSession::new(native).with_projector(
        "plugin.note.v1",
        Arc::new(|entry| match &entry.kind {
            aiden_agent_runtime::session::EntryKind::Custom { data, .. } => {
                vec![AgentMessage::user_text(format!("Projected: {}", data.as_str().unwrap_or("")), 1.0)]
            }
            _ => Vec::new(),
        }),
    );
    let context = projected.build_context().await.unwrap();
    assert_eq!(message_text(&context.messages[0]), "Projected: remember");
    // The TS case also checks that the JS view object has no `getStorage` property and no own
    // `session` property; Rust's view exposes only SessionPort and keeps its inner session
    // private, so the equivalent check is that neither Debug nor a public accessor leaks it.
    assert!(!format!("{projected:?}").contains("projector-port-test"));
}

/// ts: large ${source} tails preserve summary, order and subsequent messages
#[tokio::test(start_paused = true)]
async fn large_custom_projection_tails_preserve_summary_order_and_subsequent_messages() {
    let port = memory_session("large-custom-projection");
    port.append_message(&user("old history", 1.0)).await.unwrap();
    let tail: Vec<AgentMessage> = (0..120_000).map(|i| user(&format!("tail {i}"), f64::from(i) + 2.0)).collect();
    port.append_compaction(CompactionAppend {
        id: "checkpoint".to_owned(),
        summary: "durable checkpoint".to_owned(),
        retained_tail: Vec::new(),
        tokens_before: 500_000.0,
        details: None,
        usage: None,
    })
    .await
    .unwrap();
    port.append_custom_entry("large.projection", json!(null)).await.unwrap();
    port.append_message(&user("current request", 200_000.0)).await.unwrap();
    let tail_for_view = Arc::new(tail.clone());
    let view = ProjectedSession::new(port)
        .with_projector("large.projection", Arc::new(move |_| tail_for_view.as_ref().clone()));
    let context = view.build_context().await.unwrap();
    assert_eq!(context.messages.len(), tail.len() + 2);
    match &context.messages[0] {
        AgentMessage::CompactionSummary(summary) => assert_eq!(summary.summary, "durable checkpoint"),
        other => panic!("expected a summary, got {}", other.role()),
    }
    for (index, message) in context.messages[1..=tail.len()].iter().enumerate() {
        assert_eq!(message_text(message), format!("tail {index}"));
    }
    assert_eq!(message_text(context.messages.last().unwrap()), "current request");
}
