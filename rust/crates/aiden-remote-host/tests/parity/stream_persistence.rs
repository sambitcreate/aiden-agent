//! rust-only: how the stream journal is saved when a write fails or a reply grows large
//! (`main/services/aiden-remote-streams.ts:916-959`, which main has no test for).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_host::HostError;
use aiden_remote_host::streams::{StreamOptions, StreamService};
use tokio::sync::Semaphore;

fn options() -> StreamOptions {
    StreamOptions::new(Arc::new(|| 1_000), Arc::new(|_, _| true), Arc::new(|_, _, _, _| true))
}

/// Lets a write that has started settle without letting any timer fire.
async fn after_pending_writes() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
}

/// The disk is full for one write, and the reply ends while that write is still going on: the
/// ending gets a write of its own, so the phone does not read it as cut off after a restart.
#[tokio::test(start_paused = true)]
async fn a_reply_that_ends_while_a_write_fails_is_still_saved() {
    let (gate, saved) = (Arc::new(Semaphore::new(0)), Arc::new(Mutex::new(Vec::<Value>::new())));
    let writes = Arc::new(AtomicUsize::new(0));
    let reported = Arc::new(Mutex::new(Vec::new()));
    let mut options = options();
    options.on_persistence_error = Some(Arc::new({
        let reported = Arc::clone(&reported);
        move |error| reported.lock().unwrap().push(error.to_string())
    }));
    options.persist = Some(Arc::new({
        let (gate, saved, writes) = (Arc::clone(&gate), Arc::clone(&saved), Arc::clone(&writes));
        move |write| {
            let (gate, saved) = (Arc::clone(&gate), Arc::clone(&saved));
            let failing = writes.fetch_add(1, Ordering::SeqCst) == 0;
            Box::pin(async move {
                if failing {
                    gate.acquire().await.unwrap().forget();
                    return Err(HostError::msg("no space left"));
                }
                saved.lock().unwrap().extend(write.archive);
                Ok(())
            })
        }
    }));
    let service = StreamService::new(options).unwrap();
    let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    owner.send("chat:delta", &json!({ "delta": "Half" })).unwrap();
    after_pending_writes().await;
    assert_eq!(writes.load(Ordering::SeqCst), 1, "the first write is going on");
    owner.send("chat:done", &json!({ "chat": { "messages": [] } })).unwrap();
    gate.add_permits(1);
    after_pending_writes().await;

    let saved = saved.lock().unwrap().last().cloned().expect("the ending was written");
    let stream = &saved.get("streams").and_then(Value::as_array).unwrap()[0];
    assert_eq!(stream.get("state"), Some(&json!("done")));
    service.settle_persistence().await.unwrap();
    assert_eq!(writes.load(Ordering::SeqCst), 2, "one more write, not a loop");
    assert_eq!(*reported.lock().unwrap(), ["no space left"], "the host hears of the failed write");
}

/// A service that counts its journal writes, and the count.
fn counted() -> (StreamService, Arc<AtomicUsize>) {
    let writes = Arc::new(AtomicUsize::new(0));
    let mut options = options();
    options.persist = Some(Arc::new({
        let writes = Arc::clone(&writes);
        move |_| {
            writes.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
    }));
    (StreamService::new(options).unwrap(), writes)
}

/// Lets `ms` go by, and the writes that become due.
async fn pass(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    after_pending_writes().await;
}

/// A step that is written at once saves the running text too: the text after it waits its full
/// second, not what was left of the wait before.
#[tokio::test(start_paused = true)]
async fn an_immediate_write_ends_the_wait_that_was_going_on() {
    let (service, writes) = counted();
    let owner = service.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    owner.send("chat:delta", &json!({ "delta": "One" })).unwrap();
    after_pending_writes().await;
    owner.send("chat:delta", &json!({ "delta": " two" })).unwrap();
    pass(500).await;
    owner.send("chat:tool", &json!({ "phase": "call", "toolName": "read_file" })).unwrap();
    after_pending_writes().await;
    let before = writes.load(Ordering::SeqCst);
    owner.send("chat:delta", &json!({ "delta": "Three" })).unwrap();
    pass(900).await;
    assert_eq!(writes.load(Ordering::SeqCst), before, "the earlier wait is over");
    pass(200).await;
    assert_eq!(writes.load(Ordering::SeqCst), before + 1);
}

/// Running text is written every second; with 256 KiB of it every two, and from 1 MiB every four.
#[tokio::test(start_paused = true)]
async fn a_large_running_reply_is_saved_less_often() {
    let (service, writes) = counted();
    let mut owners = Vec::new();
    for (index, (added_kib, seconds)) in [(1, 1), (300, 2), (400, 2), (400, 4)].into_iter().enumerate() {
        let owner = service.create("device-1", &format!("stream-{index}"), "chat-1", &format!("turn-{index}")).unwrap();
        owner.send("chat:delta", &json!({ "delta": "Start" })).unwrap();
        for _ in 0..added_kib / 100 {
            owner.send("chat:delta", &json!({ "delta": "x".repeat(100 * 1_024) })).unwrap();
        }
        // Ends the wait that began before the text had grown.
        service.settle_persistence().await.unwrap();
        after_pending_writes().await;
        let before = writes.load(Ordering::SeqCst);
        owner.send("chat:delta", &json!({ "delta": "more" })).unwrap();
        pass(seconds * 1_000 - 100).await;
        assert_eq!(writes.load(Ordering::SeqCst), before, "step {index} waits {seconds} s");
        pass(200).await;
        assert_eq!(writes.load(Ordering::SeqCst), before + 1, "step {index} is then written once");
        owners.push(owner);
    }
}
