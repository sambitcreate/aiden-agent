//! port-of: main/services/portable-credential-snapshot.test.ts
//!
//! Ordering and self-deadlock behavior live in portable_config_watch_core.rs; these cover
//! cross-mutation serialization and failure handling.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use aiden_config::{CredentialSnapshotError, PortableCredentialSnapshot};

/// Spin (yielding) until `condition` holds, failing after a generous number of passes.
fn wait_until(what: &str, condition: impl Fn() -> bool) {
    for _ in 0..50_000_000u64 {
        if condition() {
            return;
        }
        thread::yield_now();
    }
    panic!("timed out waiting for {what}");
}

/// ts: concurrent portable mutations run one at a time, each bracketed by its own sync
#[test]
fn concurrent_portable_mutations_run_one_at_a_time_each_bracketed_by_its_own_sync() {
    let events: Arc<Mutex<Vec<&str>>> = Arc::default();
    let snapshot = Arc::new(PortableCredentialSnapshot::new());
    let listener_events = events.clone();
    snapshot.set_listener(move || {
        listener_events.lock().unwrap().push("sync");
        Ok(())
    });
    let (release, gate) = mpsc::channel::<()>();

    let (first_snapshot, first_events) = (snapshot.clone(), events.clone());
    let first = thread::spawn(move || {
        first_snapshot.mutate_and_sync(|| {
            first_events.lock().unwrap().push("first:start");
            gate.recv().unwrap();
            first_events.lock().unwrap().push("first:end");
            Ok::<_, CredentialSnapshotError>(1)
        })
    });
    wait_until("the first mutation to start", || events.lock().unwrap().contains(&"first:start"));
    let (second_snapshot, second_events) = (snapshot.clone(), events.clone());
    let second = thread::spawn(move || {
        second_snapshot.mutate_and_sync(|| {
            second_events.lock().unwrap().push("second");
            Ok::<_, CredentialSnapshotError>(2)
        })
    });
    wait_until("the second mutation to queue", || snapshot.queued_mutations() == 1);
    assert!(!events.lock().unwrap().contains(&"second"), "the second mutation waits for the first");

    release.send(()).unwrap();
    assert_eq!((first.join().unwrap().unwrap(), second.join().unwrap().unwrap()), (1, 2));
    assert_eq!(*events.lock().unwrap(), ["sync", "first:start", "first:end", "sync", "sync", "second", "sync"]);
}

/// ts: a failed mutation rejects to its caller without wedging the queue
#[test]
fn a_failed_mutation_rejects_to_its_caller_without_wedging_the_queue() {
    let syncs = Arc::new(AtomicUsize::new(0));
    let snapshot = PortableCredentialSnapshot::new();
    let counted = syncs.clone();
    snapshot.set_listener(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });

    let failed = snapshot.mutate_and_sync(|| Err::<(), _>(CredentialSnapshotError("save failed".into())));
    assert_eq!(failed.unwrap_err().to_string(), "save failed");
    // The pre-mutation baseline ran; reconciliation is skipped for a write that never landed.
    assert_eq!(syncs.load(Ordering::SeqCst), 1);

    assert_eq!(snapshot.mutate_and_sync(|| Ok::<_, CredentialSnapshotError>("next")).unwrap(), "next");
    assert_eq!(syncs.load(Ordering::SeqCst), 3);
}

/// ts: a failing snapshot sync fails the mutation and the next mutation still runs
#[test]
fn a_failing_snapshot_sync_fails_the_mutation_and_the_next_mutation_still_runs() {
    let fail_next = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mutations = AtomicUsize::new(0);
    let snapshot = PortableCredentialSnapshot::new();
    let failing = fail_next.clone();
    snapshot.set_listener(move || {
        if failing.swap(false, Ordering::SeqCst) {
            return Err(CredentialSnapshotError("snapshot unreadable".into()));
        }
        Ok(())
    });

    let failed = snapshot.mutate_and_sync(|| {
        mutations.fetch_add(1, Ordering::SeqCst);
        Ok::<_, CredentialSnapshotError>(())
    });
    assert_eq!(failed.unwrap_err().to_string(), "snapshot unreadable");
    // The baseline sync failed first, so the mutation must not have run on an unknown baseline.
    assert_eq!(mutations.load(Ordering::SeqCst), 0);

    snapshot
        .mutate_and_sync(|| {
            mutations.fetch_add(1, Ordering::SeqCst);
            Ok::<_, CredentialSnapshotError>(())
        })
        .unwrap();
    assert_eq!(mutations.load(Ordering::SeqCst), 1);
}
