//! port-of: renderer/lib/cloud-transcription-chunks.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};

use aiden_tts::{ChunkRunOptions, TranscribeError, transcribe_cloud_chunks};
use aiden_voice::wav_audio::{CloudChunk, is_retryable_cloud_failure, plan_cloud_chunks};

/// A low rate keeps the fixtures small; the planner scales with it.
const RATE: usize = 1_000;

/// Loud audio with silent gaps (in seconds) at the given offsets.
fn speech(seconds: usize, pauses: &[(usize, usize)]) -> Vec<i16> {
    let mut samples: Vec<i16> =
        (0..seconds * RATE).map(|index| if index.is_multiple_of(2) { 16_000 } else { -16_000 }).collect();
    for (from, to) in pauses {
        samples[from * RATE..to * RATE].fill(0);
    }
    samples
}

#[track_caller]
fn covers(chunks: &[CloudChunk], total: usize) {
    assert_eq!(chunks.first().map(|chunk| chunk.start), Some(0));
    assert_eq!(chunks.last().map(|chunk| chunk.end), Some(total));
    assert!(chunks.windows(2).all(|pair| pair[1].start == pair[0].end));
}

fn failed(message: &str) -> TranscribeError {
    TranscribeError::Other(message.to_owned())
}

/// Waits until the run is told to stop, as a request in flight does.
fn until_aborted(is_aborted: &dyn Fn() -> bool) -> Result<String, TranscribeError> {
    while !is_aborted() {
        std::thread::yield_now();
    }
    Err(TranscribeError::Aborted)
}

/// ts: a minute or less is one chunk, and silence-free audio is cut at the maximum length
#[test]
fn a_minute_or_less_is_one_chunk_and_silence_free_audio_is_cut_at_the_maximum_length() {
    let whole = plan_cloud_chunks(&speech(60, &[]), RATE);
    assert_eq!(whole.len(), 1);
    covers(&whole, 60 * RATE);
    assert!(plan_cloud_chunks(&[], RATE).is_empty());

    let chunks = plan_cloud_chunks(&speech(200, &[]), RATE);
    covers(&chunks, 200 * RATE);
    for chunk in &chunks[..chunks.len() - 1] {
        let length = chunk.end - chunk.start;
        assert!((45 * RATE..=90 * RATE).contains(&length), "chunk of {length} samples");
    }
}

/// ts: cuts land inside pauses between 45 and 90 seconds into each chunk
#[test]
fn cuts_land_inside_pauses_between_45_and_90_seconds_into_each_chunk() {
    let chunks = plan_cloud_chunks(&speech(180, &[(30, 31), (70, 71), (140, 141)]), RATE);
    covers(&chunks, 180 * RATE);
    // The pause at 30 s is too early; 70 s and then 140 s are the cuts.
    assert_eq!(chunks.len(), 3);
    assert!(chunks[0].end > 70 * RATE && chunks[0].end < 71 * RATE);
    assert!(chunks[1].end > 140 * RATE && chunks[1].end < 141 * RATE);
}

/// ts: a cut never leaves a tiny final chunk
#[test]
fn a_cut_never_leaves_a_tiny_final_chunk() {
    let chunks = plan_cloud_chunks(&speech(95, &[(88, 89)]), RATE);
    covers(&chunks, 95 * RATE);
    let last = &chunks[chunks.len() - 1];
    assert!(last.end - last.start >= 10 * RATE);
}

/// ts: chunks run at most three at a time and their texts join in order
#[test]
fn chunks_run_at_most_three_at_a_time_and_their_texts_join_in_order() {
    let (in_flight, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
    // The first three only go on once all three are in flight.
    let together = Barrier::new(3);
    let text = transcribe_cloud_chunks(7, ChunkRunOptions::default(), |index, _, _| {
        peak.fetch_max(in_flight.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        if index < 3 {
            together.wait();
        }
        // Later chunks finish first, so the order of the texts is the run's own work.
        (0..7 - index).for_each(|_| std::thread::yield_now());
        in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(if index == 3 { "  ".to_owned() } else { format!(" part {index} ") })
    });
    assert_eq!(peak.into_inner(), 3);
    assert_eq!(text.as_deref(), Ok("part 0 part 1 part 2 part 4 part 5 part 6"));
}

/// ts: a rate-limited chunk is retried once; a second failure or a final error rejects and stops the rest
#[test]
fn a_rate_limited_chunk_is_retried_once_a_second_failure_or_a_final_error_rejects_and_stops_the_rest() {
    let attempts = Mutex::new(Vec::new());
    let text = transcribe_cloud_chunks(2, ChunkRunOptions::default(), |index, attempt, _| {
        attempts.lock().expect("attempts").push((index, attempt));
        if (index, attempt) == (1, 0) {
            return Err(failed("Transcription failed: 429 Too Many Requests"));
        }
        Ok(format!("t{index}"))
    });
    assert_eq!(text.as_deref(), Ok("t0 t1"));
    let mut attempts = attempts.into_inner().expect("attempts");
    attempts.retain(|(index, _)| *index == 1);
    assert_eq!(attempts, [(1, 0), (1, 1)]);

    let started = Mutex::new(Vec::new());
    let options = ChunkRunOptions { concurrency: 2, ..Default::default() };
    let rejected = transcribe_cloud_chunks(6, options, |index, _, is_aborted| {
        started.lock().expect("started").push(index);
        if index == 0 {
            return Err(failed("Transcription failed: 400 Bad Request"));
        }
        until_aborted(is_aborted)
    });
    assert_eq!(rejected, Err(failed("Transcription failed: 400 Bad Request")));
    assert!(!started.into_inner().expect("started").contains(&5), "no new chunk starts after a final failure");

    let tries = AtomicUsize::new(0);
    let rejected = transcribe_cloud_chunks(1, ChunkRunOptions::default(), |_, _, _| {
        tries.fetch_add(1, Ordering::SeqCst);
        Err(failed("Transcription failed: 503 Service Unavailable"))
    });
    assert_eq!(rejected, Err(failed("Transcription failed: 503 Service Unavailable")));
    assert_eq!(tries.into_inner(), 2);
}

/// ts: cancelling the caller's signal stops chunked transcription
#[test]
fn cancelling_the_callers_signal_stops_chunked_transcription() {
    let aborted = Arc::new(AtomicBool::new(false));
    let options = ChunkRunOptions { aborted: Some(&aborted), ..Default::default() };
    let in_flight = Barrier::new(4);
    let run = std::thread::scope(|scope| {
        let run = scope.spawn(|| {
            transcribe_cloud_chunks(3, options, |_, _, is_aborted| {
                in_flight.wait();
                until_aborted(is_aborted)
            })
        });
        in_flight.wait();
        aborted.store(true, Ordering::SeqCst);
        run.join().expect("the run ends")
    });
    assert_eq!(run, Err(TranscribeError::Aborted));
}

/// ts: only rate limits, server errors and network failures are worth a retry
#[test]
fn only_rate_limits_server_errors_and_network_failures_are_worth_a_retry() {
    for message in [
        "Transcription failed: 429 Too Many Requests",
        "Error invoking remote method 'voice:transcribe': Error: Transcription failed: 502 Bad Gateway",
        "fetch failed",
    ] {
        assert!(is_retryable_cloud_failure(message), "{message}");
    }
    for message in ["Transcription failed: 401 Unauthorized", "Voice transcription timed out after 120 s."] {
        assert!(!is_retryable_cloud_failure(message), "{message}");
    }
    // Cancellation and timeouts are their own errors here, so their words never reach the rule.
    for final_error in [TranscribeError::Aborted, TranscribeError::Timeout] {
        let tries = AtomicUsize::new(0);
        let outcome = transcribe_cloud_chunks(1, ChunkRunOptions::default(), |_, _, _| {
            tries.fetch_add(1, Ordering::SeqCst);
            Err(final_error.clone())
        });
        assert_eq!(outcome, Err(final_error));
        assert_eq!(tries.into_inner(), 1);
    }
}
