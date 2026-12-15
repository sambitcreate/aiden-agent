//! port-of: main/services/bot-mutation-gate.test.ts

use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use aiden_bots::BotMutationGate;

/// ts: bot lifecycle mutations cannot interleave with bot-bound chat creation
#[test]
fn bot_lifecycle_mutations_cannot_interleave_with_bot_bound_chat_creation() {
    let gate = Arc::new(BotMutationGate::new());
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (attempt_tx, attempt_rx) = mpsc::channel::<()>();

    let create_gate = gate.clone();
    let create_order = order.clone();
    let creating = thread::spawn(move || {
        create_gate.run("bot-1", || {
            create_order.lock().unwrap().push("create-start");
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            create_order.lock().unwrap().push("create-end");
        });
    });
    started_rx.recv().unwrap();

    let archive_gate = gate.clone();
    let archive_order = order.clone();
    let archiving = thread::spawn(move || {
        attempt_tx.send(()).unwrap();
        archive_gate.run("bot-1", || {
            archive_order.lock().unwrap().push("archive");
        });
    });
    attempt_rx.recv().unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["create-start"]);
    release_tx.send(()).unwrap();
    creating.join().unwrap();
    archiving.join().unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["create-start", "create-end", "archive"]);
}
