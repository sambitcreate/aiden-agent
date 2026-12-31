//! port-of: main/services/mcp-admission-queue.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_mcp::admission::{McpAdmissionQueue, McpPendingJournalState, SingleFlight};
use tokio::sync::Semaphore;

struct Gate {
    permits: Arc<Semaphore>,
}

impl Gate {
    fn new() -> Self {
        Self { permits: Arc::new(Semaphore::new(0)) }
    }

    fn handle(&self) -> Arc<Semaphore> {
        self.permits.clone()
    }

    fn release(&self) {
        self.permits.add_permits(1);
    }
}

async fn wait(permits: Arc<Semaphore>) {
    let _ = permits.acquire().await;
}

fn events() -> Arc<Mutex<Vec<String>>> {
    Arc::new(Mutex::new(Vec::new()))
}

fn push(events: &Arc<Mutex<Vec<String>>>, value: &str) {
    events.lock().unwrap().push(value.to_owned());
}

fn snapshot(events: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    events.lock().unwrap().clone()
}

/// rust-only: TS operations are promises and always settle; a Rust caller can be dropped half-way
/// (a turn's discovery budget ran out), which used to block the server until the app restarted
#[tokio::test]
async fn a_caller_dropped_while_running_or_queued_gives_its_place_back() {
    let queue = McpAdmissionQueue::new();
    let soon = std::time::Duration::from_millis(20);
    // Dropped while running: the server's next admission and an exclusive one both still run.
    assert!(tokio::time::timeout(soon, queue.shared("slow", std::future::pending::<()>())).await.is_err());
    assert_eq!(tokio::time::timeout(soon * 50, queue.shared("slow", async { 1 })).await, Ok(1));
    assert_eq!(tokio::time::timeout(soon * 50, queue.exclusive(async { 2 })).await, Ok(2));

    // Dropped while queued behind a running one.
    let gate = Gate::new();
    let running = {
        let (queue, permits) = (queue.clone(), gate.handle());
        tokio::spawn(async move { queue.shared("slow", wait(permits)).await })
    };
    tokio::task::yield_now().await;
    assert!(tokio::time::timeout(soon, queue.shared("slow", async {})).await.is_err(), "it waits its turn");
    assert!(tokio::time::timeout(soon, queue.exclusive(async {})).await.is_err(), "so does an exclusive one");
    gate.release();
    running.await.unwrap();
    assert_eq!(tokio::time::timeout(soon * 50, queue.shared("slow", async { 3 })).await, Ok(3));

    // Dropped while running exclusively.
    assert!(tokio::time::timeout(soon, queue.exclusive(std::future::pending::<()>())).await.is_err());
    assert!(!queue.exclusive_busy());
    assert_eq!(tokio::time::timeout(soon * 50, queue.shared("other", async { 4 })).await, Ok(4));
}

/// ts: admissions for different servers run concurrently while one server's admissions stay ordered
#[tokio::test]
async fn admissions_for_different_servers_run_concurrently_while_one_servers_admissions_stay_ordered() {
    let queue = McpAdmissionQueue::new();
    let slow = Gate::new();
    let events = events();
    let slow_admission = {
        let queue = queue.clone();
        let events = events.clone();
        let permits = slow.handle();
        tokio::spawn(async move {
            queue
                .shared("slow", async move {
                    push(&events, "slow:start");
                    wait(permits).await;
                    push(&events, "slow:end");
                })
                .await;
        })
    };
    let slow_again = {
        let queue = queue.clone();
        let events = events.clone();
        tokio::spawn(async move {
            queue.shared("slow", async { push(&events, "slow-again") }).await;
        })
    };
    let fast = {
        let queue = queue.clone();
        let events = events.clone();
        tokio::spawn(async move {
            queue.shared("fast", async { push(&events, "fast") }).await;
        })
    };
    fast.await.unwrap();
    assert_eq!(snapshot(&events), ["slow:start", "fast"], "a slow server does not hold another server's admission");
    slow.release();
    slow_admission.await.unwrap();
    slow_again.await.unwrap();
    assert_eq!(snapshot(&events), ["slow:start", "fast", "slow:end", "slow-again"]);
}

/// ts: a mutation waits for in-flight admissions and later admissions wait for the mutation
#[tokio::test]
async fn a_mutation_waits_for_in_flight_admissions_and_later_admissions_wait_for_the_mutation() {
    let queue = McpAdmissionQueue::new();
    let admitting = Gate::new();
    let mutating = Gate::new();
    let events = events();
    let first = {
        let queue = queue.clone();
        let events = events.clone();
        let permits = admitting.handle();
        tokio::spawn(async move {
            queue
                .shared("a", async move {
                    push(&events, "admit-a");
                    wait(permits).await;
                    push(&events, "admit-a:end");
                })
                .await;
        })
    };
    let mutation = {
        let queue = queue.clone();
        let events = events.clone();
        let permits = mutating.handle();
        tokio::spawn(async move {
            queue
                .exclusive(async move {
                    push(&events, "mutate");
                    wait(permits).await;
                    push(&events, "mutate:end");
                    "saved"
                })
                .await
        })
    };
    let later = {
        let queue = queue.clone();
        let events = events.clone();
        tokio::spawn(async move {
            queue.shared("b", async { push(&events, "admit-b") }).await;
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(snapshot(&events), ["admit-a"]);
    assert!(queue.exclusive_busy());
    admitting.release();
    first.await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(snapshot(&events), ["admit-a", "admit-a:end", "mutate"]);
    mutating.release();
    assert_eq!(mutation.await.unwrap(), "saved");
    later.await.unwrap();
    assert_eq!(snapshot(&events), ["admit-a", "admit-a:end", "mutate", "mutate:end", "admit-b"]);
    assert!(!queue.exclusive_busy());
}

/// ts: a failed operation does not block the operations queued behind it
#[tokio::test]
async fn a_failed_operation_does_not_block_the_operations_queued_behind_it() {
    let queue = McpAdmissionQueue::new();
    let failed_mutation = queue.exclusive(async { Err::<(), _>("publication failed") }).await;
    let failed_admission = queue.shared("a", async { Err::<(), _>("configuration changed") }).await;
    assert_eq!(failed_mutation.unwrap_err(), "publication failed");
    assert_eq!(failed_admission.unwrap_err(), "configuration changed");
    assert_eq!(queue.shared("a", async { Ok::<_, ()>("admitted") }).await.unwrap(), "admitted");
    assert_eq!(queue.exclusive(async { Ok::<_, ()>("mutated") }).await.unwrap(), "mutated");
}

struct Journal {
    journal: Arc<McpPendingJournalState>,
    file_reads: AtomicUsize,
    pending_on_disk: Mutex<bool>,
}

async fn admit(journal: &Arc<Journal>, reconcile: &Arc<SingleFlight>) {
    if journal.journal.known_empty() {
        return;
    }
    let journal = journal.clone();
    reconcile
        .run(move || async move {
            journal.file_reads.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            let pending = *journal.pending_on_disk.lock().unwrap();
            journal.journal.observed(pending);
            if pending {
                *journal.pending_on_disk.lock().unwrap() = false;
                journal.journal.cleared();
            }
        })
        .await;
}

/// ts: the journal is read until this process knows it is empty, and again after its own write
#[tokio::test]
async fn the_journal_is_read_until_this_process_knows_it_is_empty_and_again_after_its_own_write() {
    let journal = Arc::new(Journal {
        journal: Arc::new(McpPendingJournalState::new()),
        file_reads: AtomicUsize::new(0),
        pending_on_disk: Mutex::new(true),
    });
    let reconcile = Arc::new(SingleFlight::new());

    // Startup: unknown state; concurrent admissions share one read and cleanup.
    tokio::join!(admit(&journal, &reconcile), admit(&journal, &reconcile), admit(&journal, &reconcile));
    assert_eq!(journal.file_reads.load(Ordering::SeqCst), 1);
    admit(&journal, &reconcile).await;
    admit(&journal, &reconcile).await;
    assert_eq!(journal.file_reads.load(Ordering::SeqCst), 1, "no disk read while the journal is known to be empty");

    journal.journal.written();
    *journal.pending_on_disk.lock().unwrap() = true;
    admit(&journal, &reconcile).await;
    assert_eq!(journal.file_reads.load(Ordering::SeqCst), 2);
    journal.journal.uncertain();
    admit(&journal, &reconcile).await;
    assert_eq!(journal.file_reads.load(Ordering::SeqCst), 3, "an I/O failure makes the next admission read again");
}
