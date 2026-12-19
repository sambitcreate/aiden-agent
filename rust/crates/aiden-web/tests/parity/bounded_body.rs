//! port-of: main/shared/bounded-body.test.ts
//!
//! The Rust reader hands back bytes or a typed [`BoundedBodyFailure`]; the caller maps it to its
//! own error, which is what `BoundedBodyErrors` did in TypeScript.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_web::search::kit::{BoundedBodyChunk, BoundedBodyFailure, BoundedBodySource, read_bounded_body};

struct Stream {
    declared: Option<u64>,
    chunks: Mutex<VecDeque<BoundedBodyChunk>>,
    stalls: bool,
    pulls: AtomicUsize,
    pulled: Sender<()>,
    cancelled: Sender<()>,
}

struct Observed {
    pulled: Receiver<()>,
    cancelled: Receiver<()>,
}

impl Observed {
    fn was_cancelled(&self) -> bool {
        self.cancelled.recv_timeout(Duration::from_secs(5)).is_ok()
    }
}

fn stream(declared: Option<u64>, stalls: bool, chunks: Vec<BoundedBodyChunk>) -> (Arc<Stream>, Observed) {
    let (pulled_tx, pulled) = channel();
    let (cancelled_tx, cancelled) = channel();
    let source = Stream {
        declared,
        chunks: Mutex::new(chunks.into()),
        stalls,
        pulls: AtomicUsize::new(0),
        pulled: pulled_tx,
        cancelled: cancelled_tx,
    };
    (Arc::new(source), Observed { pulled, cancelled })
}

fn bytes(len: usize) -> BoundedBodyChunk {
    BoundedBodyChunk::Bytes(vec![0; len])
}

impl BoundedBodySource for Stream {
    fn declared_content_length(&self) -> Option<u64> {
        self.declared
    }

    fn next_chunk(&self, abort: &AtomicBool) -> BoundedBodyChunk {
        self.pulls.fetch_add(1, Ordering::SeqCst);
        self.pulled.send(()).ok();
        if self.stalls {
            while !abort.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            return BoundedBodyChunk::Eof;
        }
        self.chunks.lock().unwrap().pop_front().unwrap_or(BoundedBodyChunk::Eof)
    }

    fn cancel(&self) -> Result<(), String> {
        self.cancelled.send(()).map_err(|error| error.to_string())
    }
}

/// ts: reads chunked bodies up to and including the byte limit
#[test]
fn reads_chunked_bodies_up_to_and_including_the_byte_limit() {
    let chunks = vec![
        BoundedBodyChunk::Bytes(vec![1, 2]),
        BoundedBodyChunk::Bytes(vec![3]),
        BoundedBodyChunk::Bytes(vec![4, 5]),
    ];
    let (source, observed) = stream(None, false, chunks);
    assert_eq!(read_bounded_body(source, &AtomicBool::new(false), 5), Ok(vec![1, 2, 3, 4, 5]));
    // The source is gone, so a cancellation would already be queued.
    assert!(observed.cancelled.try_recv().is_err(), "a whole read cancels nothing");
}

/// ts: rejects an oversized declared length before reading and cancels the body
#[test]
fn rejects_an_oversized_declared_length_before_reading_and_cancels_the_body() {
    let (source, observed) = stream(Some(1_000_000), false, vec![bytes(1)]);
    let result = read_bounded_body(Arc::clone(&source), &AtomicBool::new(false), 10);
    assert_eq!(result, Err(BoundedBodyFailure::TooLarge));
    assert!(observed.was_cancelled());
    assert_eq!(source.pulls.load(Ordering::SeqCst), 0);
}

/// ts: rejects a body that streams past the limit despite a small declared length
#[test]
fn rejects_a_body_that_streams_past_the_limit_despite_a_small_declared_length() {
    let (source, observed) = stream(Some(4), false, vec![bytes(6), bytes(6), bytes(6)]);
    let result = read_bounded_body(Arc::clone(&source), &AtomicBool::new(false), 10);
    assert_eq!(result, Err(BoundedBodyFailure::TooLarge));
    assert!(observed.was_cancelled());
    assert!(source.pulls.load(Ordering::SeqCst) < 4, "reader stopped pulling after the limit");
}

/// ts: rejects non-byte chunks and cancels the source
#[test]
fn rejects_non_byte_chunks_and_cancels_the_source() {
    let (source, observed) = stream(None, false, vec![BoundedBodyChunk::Invalid, bytes(1)]);
    assert_eq!(read_bounded_body(source, &AtomicBool::new(false), 10), Err(BoundedBodyFailure::InvalidChunk));
    assert!(observed.was_cancelled());
}

/// ts: caller abort settles a stalled read and cancels the source
#[test]
fn caller_abort_settles_a_stalled_read_and_cancels_the_source() {
    let (source, observed) = stream(None, true, Vec::new());
    let abort = Arc::new(AtomicBool::new(false));
    let reading = {
        let abort = Arc::clone(&abort);
        std::thread::spawn(move || read_bounded_body(source, &abort, 10))
    };
    observed.pulled.recv_timeout(Duration::from_secs(5)).unwrap();
    abort.store(true, Ordering::Release);
    assert_eq!(reading.join().unwrap(), Err(BoundedBodyFailure::Aborted));
    assert!(observed.was_cancelled());

    let (untouched, _observed) = stream(None, false, vec![bytes(1)]);
    let result = read_bounded_body(Arc::clone(&untouched), &AtomicBool::new(true), 10);
    assert_eq!(result, Err(BoundedBodyFailure::Aborted));
    assert_eq!(untouched.pulls.load(Ordering::SeqCst), 0, "an already-aborted read never pulls the source");
}
