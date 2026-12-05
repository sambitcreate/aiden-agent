//! port-of: main/services/shortcut-transaction-core.test.ts

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use aiden_desktop::core::shortcut_transaction::{Prepared, ShortcutTransactionQueue, TransactionError};

/// Keys in insertion order, like a JS object.
type Doc = Vec<(String, i64)>;

fn doc(items: &[(&str, i64)]) -> Doc {
    items.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
}

fn keys(doc: &Doc) -> String {
    doc.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(",")
}

fn with(previous: &Doc, key: &str, value: i64) -> Doc {
    let mut next: Doc = previous.iter().filter(|(k, _)| k != key).cloned().collect();
    next.push((key.to_owned(), value));
    next
}

/// ts: serializes read, apply, and persistence so concurrent mutations cannot lose updates
#[test]
fn serializes_read_apply_and_persistence_so_concurrent_mutations_cannot_lose_updates() {
    let queue = Arc::new(ShortcutTransactionQueue::new());
    let disk = Arc::new(Mutex::new(Doc::new()));
    let runtime = Arc::new(Mutex::new(Doc::new()));
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(Some(release_rx)));

    let mutate = |key: &'static str, value: i64, wait: bool| {
        let (queue, disk, runtime) = (queue.clone(), disk.clone(), runtime.clone());
        let (started, release) = (started_tx.clone(), release_rx.clone());
        std::thread::spawn(move || {
            let read_disk = disk.clone();
            queue
                .transact(
                    move || Ok(read_disk.lock().unwrap().clone()),
                    move |previous: &Doc| {
                        let next = with(previous, key, value);
                        let written = next.clone();
                        Ok(Prepared {
                            next,
                            value: key,
                            persist: Box::new(move || {
                                if wait {
                                    started.send(()).unwrap();
                                    let rx = release.lock().unwrap().take().unwrap();
                                    rx.recv().unwrap();
                                }
                                *disk.lock().unwrap() = written;
                                Ok(())
                            }),
                        })
                    },
                    move |next: &Doc| {
                        *runtime.lock().unwrap() = next.clone();
                        Ok(format!("{next:?}"))
                    },
                )
                .unwrap()
        })
    };

    let first = mutate("focus", 1, true);
    started_rx.recv().unwrap();
    let second = mutate("assistant", 2, false);
    release_tx.send(()).unwrap();
    first.join().unwrap();
    second.join().unwrap();

    let disk = disk.lock().unwrap().clone();
    assert_eq!(disk, doc(&[("focus", 1), ("assistant", 2)]));
    assert_eq!(*runtime.lock().unwrap(), disk);
}

/// ts: a failed persistence rollback completes before the next successful transaction
#[test]
fn a_failed_persistence_rollback_completes_before_the_next_successful_transaction() {
    let queue = ShortcutTransactionQueue::new();
    let disk = Arc::new(Mutex::new(doc(&[("original", 1)])));
    let runtime = Arc::new(Mutex::new(disk.lock().unwrap().clone()));
    let operations = Arc::new(Mutex::new(Vec::<String>::new()));
    let apply = |runtime: Arc<Mutex<Doc>>, operations: Arc<Mutex<Vec<String>>>| {
        move |next: &Doc| {
            *runtime.lock().unwrap() = next.clone();
            operations.lock().unwrap().push(format!("apply {}", keys(next)));
            Ok::<(), String>(())
        }
    };

    let failed_ops = operations.clone();
    let failed = queue.transact(
        || Ok(disk.lock().unwrap().clone()),
        move |previous: &Doc| {
            Ok(Prepared {
                next: with(previous, "failed", 1),
                value: (),
                persist: Box::new(move || {
                    failed_ops.lock().unwrap().push("persist failed".to_owned());
                    Err("disk full".to_owned())
                }),
            })
        },
        apply(runtime.clone(), operations.clone()),
    );
    let ok_disk = disk.clone();
    let ok_ops = operations.clone();
    let successful = queue.transact(
        || Ok(disk.lock().unwrap().clone()),
        move |previous: &Doc| {
            let next = with(previous, "successful", 1);
            let written = next.clone();
            Ok(Prepared {
                next,
                value: (),
                persist: Box::new(move || {
                    *ok_disk.lock().unwrap() = written;
                    ok_ops.lock().unwrap().push("persist successful".to_owned());
                    Ok(())
                }),
            })
        },
        apply(runtime.clone(), operations.clone()),
    );

    assert!(matches!(failed, Err(TransactionError::Failed(ref e)) if e.contains("disk full")));
    assert!(successful.is_ok());
    let runtime = runtime.lock().unwrap().clone();
    assert_eq!(runtime, doc(&[("original", 1), ("successful", 1)]));
    assert_eq!(runtime, *disk.lock().unwrap());
    assert_eq!(
        *operations.lock().unwrap(),
        vec![
            "apply original,failed",
            "persist failed",
            "apply original",
            "apply original,successful",
            "persist successful",
        ]
    );
}

/// ts: reports both persistence and rollback failures when runtime cannot be restored
#[test]
fn reports_both_persistence_and_rollback_failures_when_runtime_cannot_be_restored() {
    let queue = ShortcutTransactionQueue::new();
    let applies = Mutex::new(0);
    let result = queue.transact(
        || Ok(1),
        |_previous: &i32| Ok(Prepared { next: 2, value: (), persist: Box::new(|| Err("disk full".to_owned())) }),
        |_next: &i32| {
            let mut count = applies.lock().unwrap();
            *count += 1;
            if *count == 2 { Err("accelerator unavailable".to_owned()) } else { Ok(()) }
        },
    );
    let message = match result {
        Err(TransactionError::Rollback(error)) => error.to_string(),
        other => panic!("expected a rollback failure, got {other:?}"),
    };
    assert!(message.contains("disk full") && message.contains("accelerator unavailable"), "{message}");
}

/// rust-only: transactions that queue up while one runs apply in the order they arrived, as the
/// TS promise chain does, so an older settings write never lands after a newer one.
#[test]
fn queued_transactions_apply_in_arrival_order() {
    use aiden_desktop::core::shortcut_transaction::ShortcutTransactionQueue;
    let queue = std::sync::Arc::new(ShortcutTransactionQueue::new());
    let applied = std::sync::Arc::new(std::sync::Mutex::new(Vec::<&str>::new()));
    let (release, hold) = std::sync::mpsc::channel::<()>();
    let blocker = {
        let queue = queue.clone();
        std::thread::spawn(move || queue.run(|| hold.recv().unwrap()))
    };
    while queue.pending() < 1 {
        std::thread::yield_now();
    }
    let mut writers = Vec::new();
    for (index, name) in ["first", "second", "third"].into_iter().enumerate() {
        let (lane, applied) = (queue.clone(), applied.clone());
        writers.push(std::thread::spawn(move || lane.run(|| applied.lock().unwrap().push(name))));
        // Each writer is waiting in line before the next one arrives.
        while queue.pending() < index as u64 + 2 {
            std::thread::yield_now();
        }
    }
    release.send(()).unwrap();
    blocker.join().unwrap();
    for writer in writers {
        writer.join().unwrap();
    }
    assert_eq!(*applied.lock().unwrap(), vec!["first", "second", "third"]);
    assert_eq!(queue.pending(), 0);
}
