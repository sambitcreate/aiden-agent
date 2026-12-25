//! rust-only: one saved record of handled phone requests for every Remote service of a host, and
//! the streams it saves, across a restart (`main/services/aiden-remote-service-main.ts:701-745`).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_core::FakeClock;
use aiden_json::{Value, json};
use aiden_remote_crypto::OsRandom;
use aiden_remote_host::HostError;
use aiden_remote_host::operations::store::OPERATIONS_FILE;
use aiden_remote_host::operations::{
    ActionError, LedgerError, OperationLedger, OperationScope, ProfileOperations, execute_durable,
};
use aiden_remote_host::streams::journal::{DESKTOP_JOURNAL_FILE, StreamJournal};
use aiden_remote_host::streams::{StreamOptions, StreamService};

fn desktop(root: &std::path::Path) -> ProfileOperations {
    ProfileOperations::desktop(root, Arc::new(FakeClock::new(1_000)), Arc::new(OsRandom))
}

/// Sends the request `key` through one service's owner; `ran` counts the times it was carried out.
async fn send(operations: &OperationLedger, key: &str, ran: &AtomicUsize) -> Result<Value, LedgerError> {
    let scope = OperationScope::new("device-1", "POST /things", "thing-1", key);
    let action = async {
        let id = ran.fetch_add(1, Ordering::SeqCst) + 1;
        Ok::<_, ActionError>(json!({ "id": id }))
    };
    execute_durable(&operations.owner("not prepared", "unrecorded"), &scope, &json!({}), action).await
}

#[tokio::test]
async fn every_service_shares_one_record_that_survives_a_restart() {
    let root = tempfile::tempdir().unwrap();
    let ran = AtomicUsize::new(0);
    let host = desktop(root.path());
    let first = send(&host.open().unwrap(), "request-key-0000001", &ran).await.unwrap();
    // Another service of the same host, opened on its own, knows the request and adds its own.
    assert_eq!(send(&host.open_or_refuse(), "request-key-0000001", &ran).await.unwrap(), first);
    send(&host.open_or_refuse(), "request-key-0000002", &ran).await.unwrap();
    assert_eq!(ran.load(Ordering::SeqCst), 2);

    let restarted = desktop(root.path()).open().unwrap();
    assert_eq!(send(&restarted, "request-key-0000001", &ran).await.unwrap(), first);
    send(&restarted, "request-key-0000002", &ran).await.unwrap();
    assert_eq!(ran.load(Ordering::SeqCst), 2, "neither service's request ran again");
}

#[tokio::test]
async fn a_record_that_cannot_be_read_is_kept_and_nothing_runs_on_a_guess() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join(OPERATIONS_FILE);
    std::fs::write(&file, "{\"version\":1,").unwrap();
    let host = desktop(root.path());
    assert!(host.open().is_err());
    let ran = AtomicUsize::new(0);
    let refused = send(&host.open_or_refuse(), "request-key-0000001", &ran).await.unwrap_err();
    assert!(matches!(&refused, LedgerError::Action(HostError::Service(_))), "{refused:?}");
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"version\":1,", "the file is as it was");

    std::fs::remove_file(&file).unwrap();
    send(&host.open_or_refuse(), "request-key-0000001", &ran).await.unwrap();
    assert_eq!(ran.load(Ordering::SeqCst), 1, "requests work again once the file does");
}

/// The desktop makes its workspace, schedule and Bot services once, at launch: the record they got
/// while the file could not be read works as soon as it can, and knows what the file says.
#[tokio::test]
async fn services_made_while_the_record_was_unreadable_work_once_it_is_repaired() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join(OPERATIONS_FILE);
    let ran = AtomicUsize::new(0);
    let first = send(&desktop(root.path()).open().unwrap(), "request-key-0000001", &ran).await.unwrap();
    let recorded = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{\"version\":1,").unwrap();

    let host = desktop(root.path());
    let (workspaces, bots) = (host.open_or_refuse(), host.open_or_refuse());
    send(&workspaces, "request-key-0000001", &ran).await.unwrap_err();
    send(&bots, "request-key-0000002", &ran).await.unwrap_err();
    assert_eq!(ran.load(Ordering::SeqCst), 1, "nothing runs while the record is unreadable");

    std::fs::write(&file, recorded).unwrap();
    assert_eq!(
        send(&workspaces, "request-key-0000001", &ran).await.unwrap(),
        first,
        "a retry is not carried out again"
    );
    let second = send(&bots, "request-key-0000002", &ran).await.unwrap();
    assert_eq!(ran.load(Ordering::SeqCst), 2);
    // Chats open the record themselves when Remote Access is turned on again: still the same one.
    assert_eq!(send(&host.open().unwrap(), "request-key-0000002", &ran).await.unwrap(), second);
    let restarted = desktop(root.path()).open().unwrap();
    assert_eq!(send(&restarted, "request-key-0000002", &ran).await.unwrap(), second);
    assert_eq!(ran.load(Ordering::SeqCst), 2);
}

fn journal(root: &std::path::Path) -> StreamJournal {
    StreamJournal::new(DESKTOP_JOURNAL_FILE, root)
}

/// The desktop publishes a turn's events from threads that have no async runtime of their own.
#[tokio::test(flavor = "multi_thread")]
async fn streams_published_from_any_thread_are_saved_and_their_approvals_expire() {
    let root = tempfile::tempdir().unwrap();
    let now = Arc::new(|| 1_000i64) as Arc<dyn Fn() -> i64 + Send + Sync>;
    let mut options = StreamOptions::new(now, Arc::new(|_, _| true), Arc::new(|_, _, _, _| true));
    options.approval_lifetime_ms = Some(50);
    options.persist = Some(Arc::new(journal(root.path())).writer());
    let service = StreamService::new(options).unwrap();
    let publisher = service.clone();
    let _running = std::thread::spawn(move || {
        let owner = publisher.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        owner.send("chat:delta", &json!({ "delta": "Half" })).unwrap();
        let approval = json!({ "approvalId": "approval-1", "summary": "Read a file", "toolName": "read_file" });
        owner.send("chat:approval", &approval).unwrap();
        publisher.create("device-2", "stream-2", "chat-2", "turn-2").unwrap();
        owner
    })
    .join()
    .unwrap();
    assert!(service.pending_approval("device-1", "stream-1").unwrap().is_some());
    for _ in 0..200 {
        if service.pending_approval("device-1", "stream-1").unwrap().is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(service.pending_approval("device-1", "stream-1").unwrap().is_none(), "nobody answered in time");
    service.settle_persistence().await.unwrap();

    // The next start drops what an unpaired phone ran, on disk as well.
    let saved = journal(root.path()).restore(&HashSet::from(["device-2".to_owned()])).unwrap();
    for snapshot in [&saved, &journal(root.path()).load().unwrap()] {
        let streams = snapshot.get("streams").and_then(Value::as_array).unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].get("streamId"), Some(&json!("stream-1")));
        assert!(aiden_json::to_string(&streams[0]).contains("Half"));
    }
}
