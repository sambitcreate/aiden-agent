//! port-of: main/services/subagents/subagent-transcript-recorder.test.ts

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::transcript_store::{
    SUBAGENT_TRANSCRIPT_FINAL_SAVE_ATTEMPTS, SUBAGENT_TRANSCRIPT_RETRIES_BEFORE_PAUSE, SubagentObservedEvent,
    SubagentTranscriptFinishStatus, SubagentTranscriptRecorder, SubagentTranscriptRecorderOptions,
    SubagentTranscriptRecordings, SubagentTranscriptSink, streaming_visible_text,
};
use aiden_subagents::wire::{
    SubagentTranscriptEntry, SubagentTranscriptUpdateV1, SubagentTranscriptV1, accumulate_subagent_transcript_update,
    merge_subagent_transcript, subagent_transcript_bytes,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

fn fake_key() -> String {
    ["sk", "proj", "Q7wX2mN9pL4kR8tV1yB6cZ3hJ5gF0dS7aE2uI9oP"].join("-")
}

#[derive(Default)]
struct MemorySinkState {
    saved: Vec<(SubagentTranscriptV1, bool)>,
    published: Vec<SubagentTranscriptUpdateV1>,
    order: Vec<String>,
    failing: bool,
    fail_only_final: bool,
    fail_final_msg: Option<String>,
    attempts: usize,
    final_attempts: usize,
}

struct MemorySink {
    state: Arc<Mutex<MemorySinkState>>,
}

impl SubagentTranscriptSink for MemorySink {
    fn persist<'a>(
        &'a self,
        transcript: SubagentTranscriptV1,
        is_final: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let mut st = self.state.lock().unwrap();
            st.attempts += 1;
            if is_final {
                st.final_attempts += 1;
            }
            if st.failing && (!st.fail_only_final || is_final) {
                if is_final && let Some(ref msg) = st.fail_final_msg {
                    return Err(msg.clone());
                }
                return Err("disk full".to_owned());
            }
            st.order.push(format!("persist:{}", transcript.revision));
            st.saved.push((transcript, is_final));
            Ok(())
        })
    }

    fn publish(&self, update: SubagentTranscriptUpdateV1) {
        let mut st = self.state.lock().unwrap();
        st.order.push(format!("publish:{}", update.revision));
        st.published.push(update);
    }
}

fn messages(transcript: &SubagentTranscriptV1) -> Vec<(&str, Vec<Value>, Option<i64>)> {
    transcript
        .entries
        .iter()
        .skip(1)
        .map(|entry| match entry {
            SubagentTranscriptEntry::Message { text, steps, finished_at, .. } => {
                (text.as_str(), steps.iter().map(|s| serde_json::to_value(s).unwrap()).collect(), *finished_at)
            }
            SubagentTranscriptEntry::Task { .. } => panic!("expected message entry"),
        })
        .collect()
}

/// ts: a helper run of a task, two tool calls and an answer is recorded in order
#[tokio::test]
async fn a_helper_run_of_a_task_two_tool_calls_and_an_answer_is_recorded_in_order() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Find where the retry limit is read.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    );
    let c = Arc::clone(&clock);
    opts.now = Some(Arc::new(move || c.load(Ordering::SeqCst)));
    let recorder = SubagentTranscriptRecorder::new(opts);

    let events = vec![
        SubagentObservedEvent::MessageStart,
        SubagentObservedEvent::TextDelta("I will read ".to_owned()),
        SubagentObservedEvent::TextDelta("the config files.".to_owned()),
        SubagentObservedEvent::MessageEnd { text: "I will read the config files.".to_owned() },
        SubagentObservedEvent::ToolExecutionStart {
            tool_call_id: "provider-a".to_owned(),
            tool_name: "read_file".to_owned(),
            args: json!({ "path": "src/config.ts" }),
        },
        SubagentObservedEvent::ToolExecutionStart {
            tool_call_id: "provider-b".to_owned(),
            tool_name: "read_file".to_owned(),
            args: json!({ "path": "src/retry.ts" }),
        },
        SubagentObservedEvent::ToolExecutionEnd {
            tool_call_id: "provider-a".to_owned(),
            is_error: false,
            line_changes: None,
        },
        SubagentObservedEvent::ToolExecutionEnd {
            tool_call_id: "provider-b".to_owned(),
            is_error: true,
            line_changes: None,
        },
        SubagentObservedEvent::MessageStart,
        SubagentObservedEvent::TextDelta("The limit is read in src/retry.ts.".to_owned()),
        SubagentObservedEvent::MessageEnd { text: "The limit is read in src/retry.ts.".to_owned() },
    ];
    for ev in &events {
        recorder.observe(ev);
        clock.fetch_add(100, Ordering::SeqCst);
        recorder.tick().await;
    }
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;

    let final_tx = {
        let st = sink_state.lock().unwrap();
        let (final_tx, is_final) = st.saved.last().unwrap().clone();
        assert!(is_final);
        assert_eq!(st.saved.iter().filter(|(_, f)| *f).count(), 1);
        assert_eq!(
            final_tx.entries[0],
            SubagentTranscriptEntry::Task {
                text: "Find where the retry limit is read.".to_owned(),
                previous_run_id: None
            }
        );
        let msgs = messages(&final_tx);
        assert_eq!(msgs[0].0, "I will read the config files.");
        let s0 = &msgs[0].1[0];
        let s1 = &msgs[0].1[1];
        assert_eq!(
            (s0["label"].as_str(), s0["target"].as_str(), s0["status"].as_str()),
            (Some("Read file"), Some("src/config.ts"), Some("completed"))
        );
        assert_eq!(
            (s1["label"].as_str(), s1["target"].as_str(), s1["status"].as_str()),
            (Some("Read file"), Some("src/retry.ts"), Some("failed"))
        );
        assert_eq!(msgs[1].0, "The limit is read in src/retry.ts.");
        assert!(msgs[0].2.is_some() && msgs[1].2.is_some());

        for (idx, upd) in st.published.iter().enumerate() {
            let p_pos = st.order.iter().position(|o| o == &format!("persist:{}", upd.revision)).unwrap();
            let pub_pos = st.order.iter().position(|o| o == &format!("publish:{}", upd.revision)).unwrap();
            assert!(p_pos < pub_pos);
            let expected_base = if idx == 0 { 0 } else { st.published[idx - 1].revision };
            assert_eq!(upd.base_revision, expected_base);
        }

        let mut live: Option<SubagentTranscriptUpdateV1> = None;
        for upd in &st.published {
            live = Some(accumulate_subagent_transcript_update(live.as_ref(), upd.clone()));
        }
        let merged = merge_subagent_transcript(None, live.as_ref());
        assert!(merged.complete);
        assert_eq!(merged.transcript, Some(final_tx.clone()));

        let half = st.published.len() / 2;
        if half > 0 {
            let saved_at_join = &st.saved[half - 1].0;
            let mut joined: Option<SubagentTranscriptUpdateV1> = None;
            for upd in &st.published[half..] {
                joined = Some(accumulate_subagent_transcript_update(joined.as_ref(), upd.clone()));
            }
            let merged_half = merge_subagent_transcript(Some(saved_at_join), joined.as_ref());
            assert!(merged_half.complete);
            assert_eq!(merged_half.transcript, Some(final_tx.clone()));
        }
        final_tx
    };

    recorder.text_delta("late");
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;
    assert_eq!(sink_state.lock().unwrap().saved.last().unwrap().0, final_tx);
}

/// ts: bursts of streamed text are batched to about four writes a second
#[tokio::test]
async fn bursts_of_streamed_text_are_batched_to_about_four_writes_a_second() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Summarize.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    );
    let c = Arc::clone(&clock);
    opts.now = Some(Arc::new(move || c.load(Ordering::SeqCst)));
    let recorder = SubagentTranscriptRecorder::new(opts);
    recorder.tick().await;
    assert_eq!(sink_state.lock().unwrap().saved.len(), 1, "the task is written straight away");

    recorder.message_started();
    for index in 0..50 {
        recorder.text_delta(&format!("word{index} "));
    }
    recorder.tick().await;
    assert_eq!(sink_state.lock().unwrap().saved.len(), 1, "nothing more until the interval passes");
    assert!(recorder.has_pending_save());

    clock.fetch_add(250, Ordering::SeqCst);
    recorder.tick().await;
    assert_eq!(sink_state.lock().unwrap().saved.len(), 2);
    let second_text = messages(&sink_state.lock().unwrap().saved[1].0)[0].0.to_owned();
    assert!(second_text.contains("word0 ") && second_text.ends_with("word49"), "{second_text}");

    // A change with nothing new to show writes nothing.
    recorder.message_ended(&second_text);
    clock.fetch_add(250, Ordering::SeqCst);
    recorder.tick().await;
    assert_eq!(sink_state.lock().unwrap().saved.len(), 2);
}

/// ts: helper text hides a secret but keeps file paths readable
#[tokio::test]
async fn helper_text_hides_a_secret_but_keeps_file_paths_readable() {
    let key = fake_key();
    let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
    let recorder = SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new(
        "run-1",
        format!("Check whether {key} is still used."),
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    ));
    recorder.message_started();
    recorder.text_delta(&format!("I found {key} in /Users/sam/project/src/config.ts at line 4."));
    recorder.tool_started("call-a", "read_file", &json!({ "path": "src/config.ts" }));
    recorder.tool_finished("call-a", "completed", None);
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;

    let st = sink_state.lock().unwrap();
    let final_tx = &st.saved.last().unwrap().0;
    assert!(!serde_json::to_string(final_tx).unwrap().contains(&key));
    assert!(!serde_json::to_string(&st.published).unwrap().contains(&key));
    let (msg_text, steps, _) = &messages(final_tx)[0];
    assert!(msg_text.contains("/Users/sam/project/src/config.ts at line 4."));
    assert!(msg_text.contains("[REDACTED CREDENTIAL]"));
    if let SubagentTranscriptEntry::Task { text, .. } = &final_tx.entries[0] {
        assert!(text.contains("[REDACTED CREDENTIAL]"));
    }
    let step_val = &steps[0];
    assert_eq!(step_val["contentOffset"].as_u64(), Some(msg_text.len() as u64));
}

/// ts: a recorder over its size cap drops the oldest steps and marks itself trimmed
#[tokio::test]
async fn a_recorder_over_its_size_cap_drops_the_oldest_steps_and_marks_itself_trimmed() {
    let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Read everything.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    );
    opts.max_bytes = 12_000;
    let recorder = SubagentTranscriptRecorder::new(opts);
    for msg in 0..4 {
        recorder.message_started();
        recorder.text_delta(&format!("Message {msg}."));
        for idx in 0..20 {
            let id = format!("m{msg}-t{idx}");
            recorder.tool_started(&id, "read_file", &json!({ "path": format!("src/folder-{msg}/file-{idx}.ts") }));
            recorder.tool_finished(&id, "completed", None);
        }
    }
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;
    let st = sink_state.lock().unwrap();
    let final_tx = &st.saved.last().unwrap().0;
    assert!(final_tx.trimmed);
    assert!(subagent_transcript_bytes(final_tx) <= 12_000);
    let msgs = messages(final_tx);
    assert_eq!(msgs[0].1.len(), 0, "oldest message lost its steps first");
    assert_eq!(msgs.last().unwrap().1.len(), 20, "newest message kept all steps");
    let texts: Vec<&str> = msgs.iter().map(|m| m.0).collect();
    assert_eq!(texts, vec!["Message 0.", "Message 1.", "Message 2.", "Message 3."]);
    assert!(st.published.last().unwrap().trimmed);
}

/// ts: a failed save streams nothing, keeps the change and tries again
#[tokio::test]
async fn a_failed_save_streams_nothing_keeps_the_change_and_tries_again() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let err_c = Arc::clone(&errors);
    let sink_state = Arc::new(Mutex::new(MemorySinkState { failing: true, ..Default::default() }));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Task.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    );
    let c = Arc::clone(&clock);
    opts.now = Some(Arc::new(move || c.load(Ordering::SeqCst)));
    opts.on_error = Some(Arc::new(move |err| err_c.lock().unwrap().push(err)));
    let recorder = SubagentTranscriptRecorder::new(opts);
    recorder.tick().await;
    recorder.message_started();
    recorder.text_delta("Hello there. ");
    clock.fetch_add(250, Ordering::SeqCst);
    recorder.tick().await;
    clock.fetch_add(1_000, Ordering::SeqCst);
    recorder.tick().await;
    assert_eq!(errors.lock().unwrap().len(), 1, "a run of failed saves is reported once");
    assert!(sink_state.lock().unwrap().published.is_empty(), "nothing streamed past what is saved");

    sink_state.lock().unwrap().failing = false;
    clock.fetch_add(5_000, Ordering::SeqCst);
    recorder.tick().await;
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;

    let st = sink_state.lock().unwrap();
    assert!(!st.saved.is_empty());
    assert_eq!(st.saved[0].0.revision, 1);
    for (idx, upd) in st.published.iter().enumerate() {
        let expected_base = if idx == 0 { 0 } else { st.published[idx - 1].revision };
        assert_eq!(upd.base_revision, expected_base);
    }
    let mut live: Option<SubagentTranscriptUpdateV1> = None;
    for upd in &st.published {
        live = Some(accumulate_subagent_transcript_update(live.as_ref(), upd.clone()));
    }
    let last_tx = &st.saved.last().unwrap().0;
    assert_eq!(merge_subagent_transcript(None, live.as_ref()).transcript, Some(last_tx.clone()));
    assert_eq!(messages(last_tx)[0].0, "Hello there.");
}

/// ts: the final save is retried a bounded number of times
#[tokio::test]
async fn the_final_save_is_retried_a_bounded_number_of_times() {
    let sink_state = Arc::new(Mutex::new(MemorySinkState { failing: true, ..Default::default() }));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Task.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    );
    opts.interval_ms = 1;
    let recorder = SubagentTranscriptRecorder::new(opts);
    recorder.message_started();
    recorder.text_delta("Hello.");
    recorder.finish(SubagentTranscriptFinishStatus::Failed).await;
    assert_eq!(sink_state.lock().unwrap().final_attempts, SUBAGENT_TRANSCRIPT_FINAL_SAVE_ATTEMPTS);
    // Finishing again does not retry.
    recorder.finish(SubagentTranscriptFinishStatus::Failed).await;
    assert_eq!(sink_state.lock().unwrap().final_attempts, SUBAGENT_TRANSCRIPT_FINAL_SAVE_ATTEMPTS);
}

/// ts: a failed final save is reported even after an earlier failed save was
#[tokio::test]
async fn a_failed_final_save_is_reported_even_after_an_earlier_failed_save_was() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let err_c = Arc::clone(&errors);
    let sink_state = Arc::new(Mutex::new(MemorySinkState {
        failing: true,
        fail_final_msg: Some("final save failed".to_owned()),
        ..Default::default()
    }));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Task.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    );
    let c = Arc::clone(&clock);
    opts.now = Some(Arc::new(move || c.load(Ordering::SeqCst)));
    opts.interval_ms = 1;
    opts.on_error = Some(Arc::new(move |err| err_c.lock().unwrap().push(err)));
    let recorder = SubagentTranscriptRecorder::new(opts);
    recorder.message_started();
    recorder.text_delta("Hello.");
    recorder.tick().await;
    assert_eq!(*errors.lock().unwrap(), vec!["disk full".to_owned()]);
    recorder.finish(SubagentTranscriptFinishStatus::Failed).await;
    assert_eq!(sink_state.lock().unwrap().final_attempts, SUBAGENT_TRANSCRIPT_FINAL_SAVE_ATTEMPTS);
    assert_eq!(*errors.lock().unwrap(), vec!["disk full".to_owned(), "final save failed".to_owned()]);
}

/// ts: a store that keeps failing is reported once and left alone until something changes
#[tokio::test]
async fn a_store_that_keeps_failing_is_reported_once_and_left_alone_until_something_changes() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let err_c = Arc::clone(&errors);
    let sink_state = Arc::new(Mutex::new(MemorySinkState { failing: true, ..Default::default() }));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Task.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    );
    let c = Arc::clone(&clock);
    opts.now = Some(Arc::new(move || c.load(Ordering::SeqCst)));
    opts.on_error = Some(Arc::new(move |err| err_c.lock().unwrap().push(err)));
    let recorder = SubagentTranscriptRecorder::new(opts);
    recorder.tick().await;
    recorder.message_started();
    recorder.text_delta("Hello.");
    for _ in 0..60 {
        clock.fetch_add(10_000, Ordering::SeqCst);
        recorder.tick().await;
    }
    assert_eq!(sink_state.lock().unwrap().attempts, SUBAGENT_TRANSCRIPT_RETRIES_BEFORE_PAUSE);
    assert!(!recorder.has_pending_save());
    assert_eq!(errors.lock().unwrap().len(), 1);

    // A new event retries and succeeds.
    sink_state.lock().unwrap().failing = false;
    recorder.text_delta(" More.");
    clock.fetch_add(10_000, Ordering::SeqCst);
    recorder.tick().await;
    assert_eq!(sink_state.lock().unwrap().attempts, SUBAGENT_TRANSCRIPT_RETRIES_BEFORE_PAUSE + 1);
    assert_eq!(errors.lock().unwrap().len(), 1);

    // A later failure after a success starts a new run and is reported again.
    sink_state.lock().unwrap().failing = true;
    recorder.text_delta(" Again.");
    clock.fetch_add(10_000, Ordering::SeqCst);
    recorder.tick().await;
    assert_eq!(errors.lock().unwrap().len(), 2);
}

/// ts: the final save's retry wait does not hold the process open
#[tokio::test]
async fn the_final_saves_retry_wait_does_not_hold_the_process_open() {
    let sink_state =
        Arc::new(Mutex::new(MemorySinkState { failing: true, fail_only_final: true, ..Default::default() }));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Task.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    );
    opts.interval_ms = 1;
    let recorder = SubagentTranscriptRecorder::new(opts);
    recorder.message_started();
    let start = tokio::time::Instant::now();
    recorder.finish(SubagentTranscriptFinishStatus::Failed).await;
    assert_eq!(sink_state.lock().unwrap().final_attempts, SUBAGENT_TRANSCRIPT_FINAL_SAVE_ATTEMPTS);
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
}

struct BlockingSink {
    in_flight: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
    saves: Arc<AtomicUsize>,
    releases: Arc<Mutex<Vec<oneshot::Sender<()>>>>,
}

impl SubagentTranscriptSink for BlockingSink {
    fn persist<'a>(
        &'a self,
        _transcript: SubagentTranscriptV1,
        _is_final: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(cur, Ordering::SeqCst);
        self.saves.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.releases.lock().unwrap().push(tx);
        let in_flight = Arc::clone(&self.in_flight);
        Box::pin(async move {
            let _ = rx.await;
            in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        })
    }
    fn publish(&self, _update: SubagentTranscriptUpdateV1) {}
}

/// ts: a slow save keeps one save in flight and the throttle intact
#[tokio::test]
async fn a_slow_save_keeps_one_save_in_flight_and_the_throttle_intact() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let saves = Arc::new(AtomicUsize::new(0));
    let releases = Arc::new(Mutex::new(Vec::<oneshot::Sender<()>>::new()));
    let sink = Arc::new(BlockingSink {
        in_flight: Arc::clone(&in_flight),
        most: Arc::clone(&most),
        saves: Arc::clone(&saves),
        releases: Arc::clone(&releases),
    });
    let mut opts = SubagentTranscriptRecorderOptions::new("run-1", "Task.", sink);
    let c = Arc::clone(&clock);
    opts.now = Some(Arc::new(move || c.load(Ordering::SeqCst)));
    let recorder = Arc::new(SubagentTranscriptRecorder::new(opts));

    let rec_t1 = Arc::clone(&recorder);
    let first_tick = tokio::spawn(async move { rec_t1.tick().await });
    tokio::task::yield_now().await;
    recorder.message_started();
    for tick in 0..20 {
        recorder.text_delta(&format!("word{tick} "));
        clock.fetch_add(100, Ordering::SeqCst);
    }
    assert_eq!(saves.load(Ordering::SeqCst), 1, "no save starts while one is in flight");
    if let Some(tx) = releases.lock().unwrap().pop() {
        let _ = tx.send(());
    }
    first_tick.await.unwrap();

    clock.fetch_add(250, Ordering::SeqCst);
    let rec_t2 = Arc::clone(&recorder);
    let second_tick = tokio::spawn(async move { rec_t2.tick().await });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!(saves.load(Ordering::SeqCst), 2);
    if let Some(tx) = releases.lock().unwrap().pop() {
        let _ = tx.send(());
    }
    second_tick.await.unwrap();

    let rec_fin = Arc::clone(&recorder);
    let done = tokio::spawn(async move { rec_fin.finish(SubagentTranscriptFinishStatus::Completed).await });
    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let pending: Vec<_> = releases.lock().unwrap().drain(..).collect();
        for tx in pending {
            let _ = tx.send(());
        }
        if done.is_finished() {
            break;
        }
    }
    done.await.unwrap();
    assert_eq!(most.load(Ordering::SeqCst), 1);
}

/// ts: a complete or cut-off private key never reaches a save or the stream
#[tokio::test]
async fn a_complete_or_cut_off_private_key_never_reaches_a_save_or_the_stream() {
    let begin = ["-----BEGIN", "PRIVATE", "KEY-----"].join(" ");
    let end = ["-----END", "PRIVATE", "KEY-----"].join(" ");
    let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7";
    let variants = [
        ("complete", format!("Found:\n{begin}\n{body}\n{body}\n{end}\nDone.")),
        ("cut off", format!("Found:\n{begin}\n{body}\n{body}")),
    ];
    for (label, text) in variants {
        let clock = Arc::new(AtomicI64::new(10_000));
        let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
        let mut opts = SubagentTranscriptRecorderOptions::new(
            "run-1",
            "Look for keys.",
            Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
        );
        let c = Arc::clone(&clock);
        opts.now = Some(Arc::new(move || c.load(Ordering::SeqCst)));
        let recorder = SubagentTranscriptRecorder::new(opts);
        recorder.message_started();
        let bytes = text.as_bytes();
        let mut idx = 0;
        while idx < bytes.len() {
            let end_idx = (idx + 7).min(bytes.len());
            recorder.text_delta(&text[idx..end_idx]);
            clock.fetch_add(250, Ordering::SeqCst);
            recorder.tick().await;
            idx = end_idx;
        }
        recorder.finish(SubagentTranscriptFinishStatus::Completed).await;
        let st = sink_state.lock().unwrap();
        let everything =
            format!("{}{}", serde_json::to_string(&st.saved).unwrap(), serde_json::to_string(&st.published).unwrap());
        assert!(!everything.contains(&body[..20]), "{label}: no key body");
        assert!(!everything.contains("BEGIN PRIVATE"), "{label}: no key header");
        let final_text = messages(&st.saved.last().unwrap().0)[0].0;
        assert!(final_text.starts_with("Found:\n[REDACTED PRIVATE KEY]"), "{label}: {final_text}");
        if label == "complete" {
            assert!(final_text.ends_with("Done."), "{label}: {final_text}");
        }
    }
}

/// ts: streaming text holds back an unfinished word and an open key block
#[test]
fn streaming_text_holds_back_an_unfinished_word_and_an_open_key_block() {
    assert_eq!(streaming_visible_text("I found sk-pro"), "I found ");
    assert_eq!(streaming_visible_text("Reading the file. "), "Reading the file. ");
    assert_eq!(streaming_visible_text("Key:\n-----BEG"), "Key:\n");
    assert_eq!(streaming_visible_text("Key:\n-----BEGIN RSA PRIVATE KEY-----\nMIIE abc "), "Key:\n");
    let closed = "A\n-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----\nNext ";
    assert_eq!(streaming_visible_text(closed), closed);
}

/// ts: a key in a tool command or search is hidden in the step
#[tokio::test]
async fn a_key_in_a_tool_command_or_search_is_hidden_in_the_step() {
    let key = fake_key();
    let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
    let recorder = SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Check the logs.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    ));
    recorder.message_started();
    recorder.tool_started("call-a", "grep", &json!({ "pattern": key, "path": "src/config" }));
    recorder.tool_finished("call-a", "completed", None);
    recorder.tool_started(
        "call-b",
        "bash",
        &json!({ "command": format!("curl -H \"Authorization: Bearer {key}\" https://example.test") }),
    );
    recorder.tool_finished("call-b", "completed", None);
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;

    let st = sink_state.lock().unwrap();
    let everything =
        format!("{}{}", serde_json::to_string(&st.saved).unwrap(), serde_json::to_string(&st.published).unwrap());
    assert!(!everything.contains(&key));
    let (_, steps, _) = &messages(&st.saved.last().unwrap().0)[0];
    assert_eq!(steps.len(), 2);
    assert!(serde_json::to_string(&steps[0]).unwrap().contains("src/config"));
}

/// ts: a finished file edit shows its line counts
#[tokio::test]
async fn a_finished_file_edit_shows_its_line_counts() {
    let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
    let recorder = SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Fix it.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    ));
    recorder.observe(&SubagentObservedEvent::MessageStart);
    recorder.observe(&SubagentObservedEvent::ToolExecutionStart {
        tool_call_id: "call-a".to_owned(),
        tool_name: "edit_file".to_owned(),
        args: json!({ "path": "src/a.ts", "old_string": "a", "new_string": "b" }),
    });
    recorder.observe(&SubagentObservedEvent::ToolExecutionEnd {
        tool_call_id: "call-a".to_owned(),
        is_error: false,
        line_changes: Some((3, 1)),
    });
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;
    let st = sink_state.lock().unwrap();
    let step = &messages(&st.saved.last().unwrap().0)[0].1[0];
    assert_eq!(step["kind"], "tool");
    assert_eq!(step["lineChanges"], json!({ "additions": 3, "deletions": 1 }));
}

/// ts: a tool call shows as pending while its arguments stream, then runs in place
#[tokio::test]
async fn a_tool_call_shows_as_pending_while_its_arguments_stream_then_runs_in_place() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Read.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    );
    let c = Arc::clone(&clock);
    opts.now = Some(Arc::new(move || c.load(Ordering::SeqCst)));
    let recorder = SubagentTranscriptRecorder::new(opts);
    recorder.tick().await;
    recorder.observe(&SubagentObservedEvent::MessageStart);
    recorder.observe(&SubagentObservedEvent::ThinkingStart);
    recorder.observe(&SubagentObservedEvent::ThinkingEnd);
    recorder.observe(&SubagentObservedEvent::TextDelta("Reading it now. ".to_owned()));
    recorder.observe(&SubagentObservedEvent::ToolCallStart { id: "call-a".to_owned(), name: "read_file".to_owned() });
    clock.fetch_add(250, Ordering::SeqCst);
    recorder.tick().await;
    {
        let st = sink_state.lock().unwrap();
        let steps = &messages(&st.saved.last().unwrap().0)[0].1;
        assert_eq!(steps[0]["kind"], "thinking");
        assert_eq!(steps[1]["kind"], "tool");
        assert_eq!(steps[1]["status"], "pending");
    }
    recorder.observe(&SubagentObservedEvent::MessageEnd { text: "Reading it now.".to_owned() });
    recorder.observe(&SubagentObservedEvent::ToolExecutionStart {
        tool_call_id: "call-a".to_owned(),
        tool_name: "read_file".to_owned(),
        args: json!({ "path": "src/a.ts" }),
    });
    recorder.observe(&SubagentObservedEvent::ToolExecutionEnd {
        tool_call_id: "call-a".to_owned(),
        is_error: false,
        line_changes: None,
    });
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;

    let st = sink_state.lock().unwrap();
    let (final_text, step_vals, _) = &messages(&st.saved.last().unwrap().0)[0];
    assert_eq!(*final_text, "Reading it now.");
    let tool_steps: Vec<&Value> = step_vals.iter().filter(|s| s["kind"] == "tool").collect();
    assert_eq!(tool_steps.len(), 1, "pending step upgraded in place");
    assert_eq!(tool_steps[0]["label"], "Read file");
    assert_eq!(tool_steps[0]["target"], "src/a.ts");
    assert_eq!(tool_steps[0]["status"], "completed");
    let offsets: Vec<u64> = step_vals.iter().map(|s| s["contentOffset"].as_u64().unwrap()).collect();
    assert_eq!(offsets, vec![0, final_text.len() as u64]);
}

/// ts: a helper that ends ${status} marks its unfinished tools ${expected}
#[tokio::test]
async fn a_helper_that_ends_with_status_marks_its_unfinished_tools() {
    for (status, expected) in
        [(SubagentTranscriptFinishStatus::Cancelled, "cancelled"), (SubagentTranscriptFinishStatus::Failed, "failed")]
    {
        let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
        let recorder = SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new(
            "run-1",
            "Read.",
            Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
        ));
        recorder.message_started();
        recorder.text_delta("Reading.");
        recorder.tool_started("call-a", "read_file", &json!({ "path": "src/a.ts" }));
        recorder.finish(status).await;
        let st = sink_state.lock().unwrap();
        let (_, steps, finished_at) = &messages(&st.saved.last().unwrap().0)[0];
        let step_val = &steps[0];
        assert_eq!(step_val["status"], expected);
        assert!(finished_at.is_some());
    }
}

/// ts: content the size cap removed stays removed in later saves
#[tokio::test]
async fn content_the_size_cap_removed_stays_removed_in_later_saves() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
    let mut opts = SubagentTranscriptRecorderOptions::new(
        "run-1",
        "Read everything.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    );
    opts.max_bytes = 8_000;
    let c = Arc::clone(&clock);
    opts.now = Some(Arc::new(move || c.load(Ordering::SeqCst)));
    let recorder = SubagentTranscriptRecorder::new(opts);
    for msg in 0..3 {
        recorder.message_started();
        recorder.text_delta(&format!("Message {msg}. "));
        for idx in 0..20 {
            let id = format!("m{msg}-t{idx}");
            recorder.tool_started(&id, "read_file", &json!({ "path": format!("src/folder-{msg}/file-{idx}.ts") }));
            recorder.tool_finished(&id, "completed", None);
        }
        clock.fetch_add(250, Ordering::SeqCst);
        recorder.tick().await;
    }
    let (first_trim, first_steps) = {
        let st = sink_state.lock().unwrap();
        let idx = st.saved.iter().position(|(tx, _)| tx.trimmed).expect("cap reached while streaming");
        (idx, messages(&st.saved[idx].0)[0].1.len())
    };
    recorder.message_started();
    recorder.text_delta("Short. ");
    recorder.finish(SubagentTranscriptFinishStatus::Completed).await;

    assert!(first_trim > 0, "the cap was reached while streaming");
    let st = sink_state.lock().unwrap();
    let final_tx = &st.saved.last().unwrap().0;
    assert!(messages(final_tx)[0].1.len() <= first_steps);
    for (tx, _) in &st.saved[first_trim..] {
        assert!(subagent_transcript_bytes(tx) <= 8_000);
    }
    let mut live: Option<SubagentTranscriptUpdateV1> = None;
    for upd in &st.published {
        live = Some(accumulate_subagent_transcript_update(live.as_ref(), upd.clone()));
    }
    let merged = merge_subagent_transcript(None, live.as_ref());
    assert_eq!(merged.transcript, Some(final_tx.clone()));
    assert!(merged.complete);
}

/// ts: the supervisor recordings hand back a result without waiting for the final save
#[tokio::test]
async fn the_supervisor_recordings_hand_back_a_result_without_waiting_for_the_final_save() {
    // TS `SubagentTranscriptRecordings.wrap(runChild)` is the supervisor's recording of each child:
    // the factory gets the run, chat and task; the child streams into the recorder; the result
    // comes back before the final save finishes.
    use aiden_subagents::supervisor::SubagentSupervisor;
    use aiden_subagents::wire::SubagentRole;

    use crate::subagent_supervisor::{FnHooks, base_sup_config, completed_res, scout_req};

    let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
    let gate_tx = Arc::new(Mutex::new(None::<oneshot::Sender<()>>));
    struct SlowFinalSink {
        inner: MemorySink,
        gate: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    }
    impl SubagentTranscriptSink for SlowFinalSink {
        fn persist<'a>(
            &'a self,
            transcript: SubagentTranscriptV1,
            is_final: bool,
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
            Box::pin(async move {
                if is_final {
                    let (tx, rx) = oneshot::channel();
                    *self.gate.lock().unwrap() = Some(tx);
                    let _ = rx.await;
                }
                self.inner.persist(transcript, is_final).await
            })
        }
        fn publish(&self, update: SubagentTranscriptUpdateV1) {
            self.inner.publish(update);
        }
    }

    let created: Arc<Mutex<Vec<(String, String, String)>>> = Arc::default();
    let (created_c, sink_c, gate_c) = (Arc::clone(&created), Arc::clone(&sink_state), Arc::clone(&gate_tx));
    let config = base_sup_config("generation-recordings");
    let chat_id = config.chat_id.clone();
    let supervisor = SubagentSupervisor::new(
        config,
        FnHooks::new(|child| {
            Box::pin(async move {
                let transcript = child.transcript.clone().expect("the supervisor records every child");
                transcript.message_started();
                transcript.text_delta("Done looking.");
                Ok(completed_res(&child.request.label, SubagentRole::Scout))
            })
        }),
    )
    .with_transcript_factory(Arc::new(move |run_id, task| {
        created_c.lock().unwrap().push((run_id.to_owned(), chat_id.clone(), task.task.clone()));
        Arc::new(SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new(
            run_id,
            &task.task,
            Arc::new(SlowFinalSink { inner: MemorySink { state: Arc::clone(&sink_c) }, gate: Arc::clone(&gate_c) }),
        )))
    }));
    let mut request = scout_req(&["Look"]);
    request.tasks[0].task = "Look.".to_owned();

    let result = supervisor.execute(request).await.unwrap();
    assert!(result.contains("Status: completed"), "{result}");
    let created_now = created.lock().unwrap().clone();
    assert_eq!(created_now.len(), 1);
    assert_eq!((created_now[0].1.as_str(), created_now[0].2.as_str()), ("chat-test", "Look."));
    assert!(!sink_state.lock().unwrap().saved.iter().any(|(_, f)| *f), "the final save is still running");

    let flushed = supervisor.flush(None);
    tokio::pin!(flushed);
    let released = loop {
        tokio::select! {
            () = &mut flushed => break false,
            () = tokio::time::sleep(std::time::Duration::from_millis(5)) => {
                if let Some(tx) = gate_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                    break true;
                }
            }
        }
    };
    assert!(released, "the final save was waiting for release");
    flushed.await;
    let st = sink_state.lock().unwrap();
    let (last_tx, is_final) = st.saved.last().unwrap();
    assert!(*is_final);
    assert_eq!(last_tx.run_id, created_now[0].0);
    assert_eq!(messages(last_tx)[0].0, "Done looking.");
}

/// ts: a child that throws or never returns still gets its final save
#[tokio::test]
async fn a_child_that_throws_or_never_returns_still_gets_its_final_save() {
    use aiden_subagents::supervisor::SubagentSupervisor;

    use crate::subagent_supervisor::{FnHooks, base_sup_config, scout_req};

    let sink_state = Arc::new(Mutex::new(MemorySinkState::default()));
    let recordings = SubagentTranscriptRecordings::new();

    // TS `recordings.wrap(async () => { throw failure; })`: the supervisor records the child, the
    // child's failure comes back as the run's failure, and its transcript still gets a final save.
    let created_runs: Arc<Mutex<Vec<String>>> = Arc::default();
    let (runs_c, sink_c) = (Arc::clone(&created_runs), Arc::clone(&sink_state));
    let supervisor = SubagentSupervisor::new(
        base_sup_config("generation-throwing-child"),
        FnHooks::new(|_child| Box::pin(async { Err("child crashed".to_owned()) })),
    )
    .with_transcript_factory(Arc::new(move |run_id, task| {
        runs_c.lock().unwrap().push(run_id.to_owned());
        Arc::new(SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new(
            run_id,
            &task.task,
            Arc::new(MemorySink { state: Arc::clone(&sink_c) }),
        )))
    }));
    let mut request = scout_req(&["Look"]);
    request.tasks[0].task = "Look.".to_owned();
    let result = supervisor.execute(request).await.unwrap();
    let failed_at = result.find("## 1. Look").expect("the run is reported");
    assert!(result[failed_at..].contains("Status: failed"), "the child's failure is the run's outcome: {result}");
    supervisor.flush(None).await;
    {
        let st = sink_state.lock().unwrap();
        assert_eq!(st.saved.last().unwrap().0.run_id, created_runs.lock().unwrap()[0]);
        assert!(st.saved.last().unwrap().1);
    }

    // Runner that never settles -> settled as Cancelled via seal and unfinished tool marked cancelled.
    let rec3 = Arc::new(SubagentTranscriptRecorder::new(SubagentTranscriptRecorderOptions::new(
        "run-3",
        "Look.",
        Arc::new(MemorySink { state: Arc::clone(&sink_state) }),
    )));
    recordings.register("run-3", Arc::clone(&rec3));
    rec3.message_started();
    rec3.tool_started("call-a", "read_file", &json!({ "path": "src/a.ts" }));
    recordings.settle("run-3", SubagentTranscriptFinishStatus::Cancelled);
    recordings.flush().await;

    let st = sink_state.lock().unwrap();
    let (last_tx, is_final) = st.saved.last().unwrap();
    assert_eq!(last_tx.run_id, "run-3");
    assert!(*is_final);
    let step_val = &messages(last_tx)[0].1[0];
    assert_eq!(step_val["status"], "cancelled");
}
