//! Behavioral + benchmark tests for B-39 `#1106` (incremental sanitize cache & step offset cache
//! in `SubagentTranscriptRecorder`).
//!
//! port-of: main/services/subagents/subagent-transcript-recorder.test.ts

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_subagents::safe_text::sanitize_subagent_text;
use aiden_subagents::transcript_store::{
    SubagentTranscriptFinishStatus, SubagentTranscriptRecorder, SubagentTranscriptRecorderOptions,
    SubagentTranscriptSink, streaming_visible_text,
};
use aiden_subagents::wire::SubagentTranscriptV1;

#[derive(Default)]
struct CaptureSink {
    final_transcript: Mutex<Option<SubagentTranscriptV1>>,
}

impl SubagentTranscriptSink for CaptureSink {
    fn persist<'a>(
        &'a self,
        transcript: SubagentTranscriptV1,
        is_final: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        if is_final {
            *self.final_transcript.lock().unwrap_or_else(PoisonError::into_inner) = Some(transcript);
        }
        Box::pin(async { Ok(()) })
    }
}

/// ts: incremental sanitize cache fails closed on split-secret redaction and gates retries on uncacheable text
#[tokio::test]
async fn incremental_sanitize_matches_full_sanitization_including_secrets_and_pem_blocks() {
    let sink = Arc::new(CaptureSink::default());
    let recorder =
        SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new("run-1", "Check secrets", sink.clone()));
    recorder.message_started();

    let mut full_raw = String::new();
    for i in 0..40 {
        let paragraph = format!(
            "Paragraph {i}: examining repository structure and verifying configuration details line one.\n\
             Paragraph {i} second line with enough non-whitespace content to establish safe overlap windows.\n\n"
        );
        full_raw.push_str(&paragraph);
        recorder.text_delta(&paragraph);
    }

    // Secret split across two deltas near the tail must still be redacted identically to full scan.
    let part_a = "Found token sk-proj-ABCDEF1234567890";
    let part_b = "XYZ9876543210abcdef in config.\n\n";
    full_raw.push_str(part_a);
    recorder.text_delta(part_a);
    full_raw.push_str(part_b);
    recorder.text_delta(part_b);

    // Multiline PEM block triggers fail-closed full sanitization.
    let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAtest\n-----END RSA PRIVATE KEY-----\n";
    full_raw.push_str(pem);
    recorder.text_delta(pem);

    recorder.message_ended(&full_raw);
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;

    let saved = sink.final_transcript.lock().unwrap().clone().expect("final transcript saved");
    let assistant_text = saved
        .entries
        .iter()
        .find_map(|e| match e {
            aiden_subagents::wire::SubagentTranscriptEntry::Message { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .expect("assistant entry");
    let expected = sanitize_subagent_text(&full_raw).trim_end().to_owned();
    assert_eq!(assistant_text, expected, "incremental sanitize must match full sanitize byte-for-byte");
    assert!(!assistant_text.contains("ABCDEF1234567890XYZ"), "split secret must be redacted");
    assert!(!assistant_text.contains("MIIEowIBAAKCAQEAtest"), "PEM body must be redacted");
}

#[tokio::test]
async fn benchmark_incremental_sanitize_beats_uncached_full_rescan_on_long_stream() {
    let chunks: Vec<String> = (0..180)
        .map(|i| {
            format!(
                "Step {i}: analyzing module dependencies and reviewing build output across crate boundaries.\n\
                 Details for step {i}: verifying invariants, checking imports, and summarizing findings.\n\n"
            )
        })
        .collect();

    // Baseline (uncached): full sanitize_subagent_text on every delta.
    let uncached_start = tokio::time::Instant::now();
    let mut raw = String::new();
    let mut baseline_last = String::new();
    for chunk in &chunks {
        raw.push_str(chunk);
        baseline_last = sanitize_subagent_text(streaming_visible_text(&raw));
    }
    let uncached_us = uncached_start.elapsed().as_micros();

    // Cached (recorder with IncrementalSanitizeCache).
    let sink = Arc::new(CaptureSink::default());
    let recorder =
        SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new("run-bench", "Benchmark", sink.clone()));
    recorder.message_started();
    let cached_start = tokio::time::Instant::now();
    for chunk in &chunks {
        recorder.text_delta(chunk);
    }
    let cached_us = cached_start.elapsed().as_micros();
    recorder.message_ended(&raw);
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;

    let saved = sink.final_transcript.lock().unwrap().clone().unwrap();
    let assistant_text = saved
        .entries
        .iter()
        .find_map(|e| match e {
            aiden_subagents::wire::SubagentTranscriptEntry::Message { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .unwrap();
    assert_eq!(assistant_text, baseline_last.trim_end());
    eprintln!(
        "PERF #1106 transcript_sanitize_cache: uncached_180_deltas={uncached_us}us, cached_180_deltas={cached_us}us"
    );
    assert!(cached_us < uncached_us, "incremental cache ({cached_us}us) must beat full rescan ({uncached_us}us)");
}
