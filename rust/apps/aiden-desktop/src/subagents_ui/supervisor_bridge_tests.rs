//! Transcripts recorded from a supervised helper, as the helper chat reads them.

use std::sync::{Arc, Mutex};

use aiden_subagents::transcript_store::{
    SubagentObservedEvent, SubagentTranscriptFinishStatus, SubagentTranscriptRecorder,
    SubagentTranscriptRecorderOptions, SubagentTranscriptSink,
};
use aiden_subagents::wire::{SubagentTranscriptUpdateV1, SubagentTranscriptV1};
use futures_util::future::BoxFuture;

use super::to_aj;

/// Saves only what the helper chat reader accepts (`parseSubagentTranscript`), as the desktop
/// sink does.
#[derive(Default)]
struct StrictSink {
    saves: Mutex<Vec<bool>>,
}

impl SubagentTranscriptSink for StrictSink {
    fn persist<'a>(&'a self, transcript: SubagentTranscriptV1, _is_final: bool) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let wire = serde_json::to_value(&transcript).map_err(|e| e.to_string())?;
            let ok = aiden_transcript_core::subagent_transcript::parse_subagent_transcript(&to_aj(&wire)).is_some();
            self.saves.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(ok);
            if ok { Ok(()) } else { Err("The helper transcript could not be saved.".to_owned()) }
        })
    }

    fn publish(&self, _update: SubagentTranscriptUpdateV1) {}
}

/// A helper that thinks, calls a tool that is still running, and later finishes it records a
/// transcript the helper chat can read at every save.
#[tokio::test]
async fn recorded_thinking_and_tool_steps_are_readable_by_the_helper_chat() {
    let sink = Arc::new(StrictSink::default());
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(1_000));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-strict",
        "Read the notes.",
        Arc::clone(&sink) as Arc<dyn SubagentTranscriptSink>,
    );
    let c = Arc::clone(&clock);
    opts.now = Some(Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst)));
    let recorder = SubagentTranscriptRecorder::new(opts);
    let events = [
        SubagentObservedEvent::MessageStart,
        SubagentObservedEvent::ThinkingStart,
        SubagentObservedEvent::ThinkingEnd,
        SubagentObservedEvent::TextDelta("Asking first.".to_owned()),
        SubagentObservedEvent::ToolCallStart { id: "provider-1".to_owned(), name: "contact_supervisor".to_owned() },
        SubagentObservedEvent::MessageEnd { text: "Asking first.".to_owned() },
        SubagentObservedEvent::ToolExecutionStart {
            tool_call_id: "provider-1".to_owned(),
            tool_name: "contact_supervisor".to_owned(),
            args: serde_json::Value::Null,
        },
        SubagentObservedEvent::ToolExecutionStart {
            tool_call_id: "provider-2".to_owned(),
            tool_name: "read_file".to_owned(),
            args: serde_json::json!({ "path": "notes/a.md" }),
        },
        SubagentObservedEvent::ToolExecutionEnd {
            tool_call_id: "provider-2".to_owned(),
            is_error: false,
            line_changes: None,
        },
        SubagentObservedEvent::ToolExecutionEnd {
            tool_call_id: "provider-1".to_owned(),
            is_error: false,
            line_changes: None,
        },
    ];
    for event in &events {
        recorder.observe(event);
        clock.fetch_add(1_000, std::sync::atomic::Ordering::SeqCst);
        recorder.tick().await;
    }
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;
    let saves = sink.saves.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    assert!(saves.len() >= 2, "the recorder saved while the tools ran and at the end: {saves:?}");
    assert!(saves.iter().all(|ok| *ok), "every save is readable: {saves:?}");
}
