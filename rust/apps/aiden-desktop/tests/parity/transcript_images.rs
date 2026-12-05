//! port-of: main/handlers/transcript-images.test.ts
//!
//! The TS handler resolves the sender's owner itself; in Rust the caller resolves it and hands the
//! handler a `DocumentOwner`, so `invoke` below does that resolution the way the TS fixture does.
//! The fetches block on channels the test releases, standing in for pending promises.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use aiden_desktop::core::transcript_images::{AbortSignal, DocumentOwner, TranscriptImageHandler, Unsubscribe};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Image {
    mime_type: &'static str,
    data: &'static str,
}

const IMAGE: Image = Image { mime_type: "image/png", data: "verified" };

type Listener = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct OwnerState {
    invalid: AtomicBool,
    next_listener: AtomicUsize,
    listeners: Mutex<BTreeMap<usize, Arc<Listener>>>,
}

/// The fixture's renderer document; clones share it.
#[derive(Clone, Default)]
struct Owner(Arc<OwnerState>);

impl DocumentOwner for Owner {
    fn id(&self) -> u64 {
        1
    }
    fn document_id(&self) -> String {
        "doc-1".to_owned()
    }
    fn is_destroyed(&self) -> bool {
        self.0.invalid.load(Ordering::SeqCst)
    }
    fn on_invalidated(&self, listener: Listener) -> Unsubscribe {
        let id = self.0.next_listener.fetch_add(1, Ordering::SeqCst);
        self.0.listeners.lock().unwrap().insert(id, Arc::new(listener));
        let owner = self.clone();
        Box::new(move || {
            owner.0.listeners.lock().unwrap().remove(&id);
        })
    }
}

impl Owner {
    fn invalidate(&self) {
        self.0.invalid.store(true, Ordering::SeqCst);
        let listeners: Vec<_> = self.0.listeners.lock().unwrap().values().cloned().collect();
        for listener in listeners {
            listener();
        }
    }
    fn listener_count(&self) -> usize {
        self.0.listeners.lock().unwrap().len()
    }
}

struct Fixture {
    handler: Arc<TranscriptImageHandler>,
    owner: Owner,
}

impl Fixture {
    fn new() -> Self {
        Self { handler: Arc::new(TranscriptImageHandler::new()), owner: Owner::default() }
    }

    /// `invoke(url, event)` with an immediate fetch, through the registered handler: the
    /// fixture's `owner(event)` resolves only the active document, as the TS fixture's does.
    fn invoke_now(
        &self,
        event: &str,
        fetch: impl FnOnce(AbortSignal) -> Result<Image, String>,
    ) -> Result<Image, String> {
        let owner = self.owner.clone();
        self.handler.handle(
            event,
            move |event: &str| if event == "active" { Ok(owner) } else { Err("Foreign sender".to_owned()) },
            fetch,
        )
    }

    /// `invoke(url)` with a fetch that waits for the returned sender; `started` fires with its
    /// signal once the fetch is running.
    fn invoke_pending(
        &self,
        started: mpsc::Sender<AbortSignal>,
    ) -> (JoinHandle<Result<Image, String>>, mpsc::Sender<Image>) {
        let (finish, done) = mpsc::channel::<Image>();
        let (handler, owner) = (self.handler.clone(), self.owner.clone());
        let join = std::thread::spawn(move || {
            handler.load(&owner, move |signal| {
                started.send(signal).unwrap();
                done.recv().map_err(|e| e.to_string())
            })
        });
        (join, finish)
    }
}

/// ts: image IPC refuses foreign/stale documents and revokes pending work on reload
#[test]
fn image_ipc_refuses_foreign_stale_documents_and_revokes_pending_work_on_reload() {
    let attempts = AtomicUsize::new(0);
    let fetch = |_signal: AbortSignal| {
        attempts.fetch_add(1, Ordering::SeqCst);
        Ok(IMAGE)
    };
    let immediate = Fixture::new();
    assert!(immediate.invoke_now("foreign", fetch).unwrap_err().contains("Foreign"));
    immediate.owner.invalidate();
    assert!(immediate.invoke_now("active", fetch).unwrap_err().contains("no longer active"));
    assert_eq!(attempts.load(Ordering::SeqCst), 0);

    let pending = Fixture::new();
    let (started_tx, started) = mpsc::channel();
    let (result, finish) = pending.invoke_pending(started_tx);
    let signal = started.recv().unwrap();
    pending.owner.invalidate();
    assert!(signal.aborted());
    finish.send(IMAGE).unwrap();
    assert!(result.join().unwrap().unwrap_err().contains("no longer active"));
    assert_eq!(pending.owner.listener_count(), 0);
}

/// ts: image IPC bounds simultaneous requests and releases slots after completion
#[test]
fn image_ipc_bounds_simultaneous_requests_and_releases_slots_after_completion() {
    let fixture = Fixture::new();
    let (started_tx, started) = mpsc::channel();
    let pending: Vec<_> = (0..4).map(|_| fixture.invoke_pending(started_tx.clone())).collect();
    for _ in 0..4 {
        started.recv().unwrap();
    }
    let extra = fixture.invoke_now("active", |_| Ok(IMAGE));
    assert!(extra.unwrap_err().contains("Wait for"));
    let finishes: Vec<_> = pending.iter().map(|(_, finish)| finish.clone()).collect();
    for finish in finishes {
        finish.send(IMAGE).unwrap();
    }
    let results: Vec<_> = pending.into_iter().map(|(join, _)| join.join().unwrap()).collect();
    assert_eq!(results, vec![Ok(IMAGE); 4]);

    let (next, finish) = fixture.invoke_pending(started_tx);
    started.recv().unwrap();
    finish.send(IMAGE).unwrap();
    assert_eq!(next.join().unwrap(), Ok(IMAGE));
    assert_eq!(fixture.owner.listener_count(), 0);
    assert_eq!(fixture.handler.in_flight(), 0);
}

/// rust-only: a fetch that panics still gives its slot back and stops watching the document
/// (TS releases in `finally`), so later loads are not refused.
#[test]
fn a_panicking_fetch_releases_its_slot_and_listener() {
    let fixture = Fixture::new();
    for _ in 0..8 {
        let handler = fixture.handler.clone();
        let owner = fixture.owner.clone();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            handler.load(&owner, |_| -> Result<Image, String> { panic!("the fetch failed") })
        }));
        assert!(outcome.is_err());
    }
    assert_eq!(fixture.handler.in_flight(), 0);
    assert_eq!(fixture.owner.listener_count(), 0);
    assert_eq!(fixture.invoke_now("active", |_| Ok(IMAGE)), Ok(IMAGE));
}
