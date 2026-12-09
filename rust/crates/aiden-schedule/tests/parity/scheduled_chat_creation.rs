//! port-of: main/services/scheduled-chat-creation.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_schedule::{
    ScheduleStore, ScheduledChatCreateError, ScheduledTaskInput, ScheduledTaskMode, create_scheduled_chat_claim,
};

/// ts: an indeterminate scheduled create preserves its exact recovered chat identity
#[tokio::test]
async fn indeterminate_scheduled_create_preserves_recovered_chat_identity() {
    let store = ScheduleStore::in_memory(Some(Arc::new(|| 1_800_000_000_000)));
    let task = store
        .save(&ScheduledTaskInput {
            name: "Daily review".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            cron: "0 9 * * *".to_owned(),
            timezone: Some("UTC".to_owned()),
            prompt: Some("Review the project.".to_owned()),
            workspace_id: Some("workspace-1".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();

    let create_calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&create_calls);
    let claimed = store
        .ensure_chat_id(&task.id, move |minted| async move {
            let expected = minted.clone();
            create_scheduled_chat_claim(&expected, || async move {
                calls_c.fetch_add(1, Ordering::SeqCst);
                Err(ScheduledChatCreateError::ReconciliationRequired {
                    chat_id: minted,
                    message: "persistent scheduled index failure".to_owned(),
                })
            })
            .await
        })
        .await
        .unwrap();
    assert_eq!(store.get(&task.id).await.unwrap().chat_id.as_deref(), Some(claimed.as_str()));
    assert_eq!(create_calls.load(Ordering::SeqCst), 1);

    // Calling ensure_chat_id again returns the same persisted chat id without creating a second chat.
    let second = store
        .ensure_chat_id(&task.id, |_| async {
            panic!("must not create a second chat once claimed");
        })
        .await
        .unwrap();
    assert_eq!(second, claimed);
}

/// ts: schedule mapping failures happen before chat creation and cannot orphan a chat
#[tokio::test]
async fn schedule_mapping_failures_happen_before_chat_creation() {
    for failure in ["before", "after"] {
        let store = ScheduleStore::in_memory(Some(Arc::new(|| 1_800_000_000_000)));
        let task = store
            .save(&ScheduledTaskInput {
                name: format!("{failure} mapping failure"),
                mode: Some(ScheduledTaskMode::Llm),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                prompt: Some("Review the project.".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let creates = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&creates);
        let message = format!("task mapping {}-commit failure", if failure == "before" { "pre" } else { "post" });
        if failure == "before" {
            let message = message.clone();
            store.set_before_commit(Some(Arc::new(move |_| Err(message.clone()))));
        } else {
            let message = message.clone();
            store.set_after_commit(Some(Arc::new(move |_| Err(message.clone()))));
        }
        let error = store
            .ensure_chat_id(&task.id, move |claimed_chat_id| async move {
                c.fetch_add(1, Ordering::SeqCst);
                Ok(claimed_chat_id)
            })
            .await
            .unwrap_err();
        assert!(error.contains(&message), "{error}");
        assert_eq!(creates.load(Ordering::SeqCst), 0, "a failed claim must never create a chat");
        if failure == "after" {
            // The claim landed before the write reported failure, so the chat identity is kept.
            assert!(store.get(&task.id).await.unwrap().chat_id.is_some());
        } else {
            assert_eq!(store.get(&task.id).await.unwrap().chat_id, None);
        }
    }
    // A missing task fails during mapping before `create` is ever called.
    let store = ScheduleStore::in_memory(Some(Arc::new(|| 1_800_000_000_000)));
    let creates = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&creates);
    let err = store
        .ensure_chat_id("missing-task-id", move |minted| async move {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(minted)
        })
        .await
        .unwrap_err();
    assert!(err.contains("not found"));
    assert_eq!(creates.load(Ordering::SeqCst), 0);
}
