//! port-of: main/services/local-speech-live-core.test.ts

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_voice::local_speech::live::{
    FinishOrBatchHandle, LiveAbortController, LiveBatchDecodeFn, LiveOpenStreamFn, LivePreviewBuffer,
    LivePreviewDecodeFn, LivePreviewManager, LivePreviewManagerDeps, LivePreviewOwner, LivePreviewStart, LiveScheduler,
    LiveStreamCallback, LiveStreamDriver, LiveSupportsStreamingFn, LiveTranscriptSnapshot, STREAM_IDLE_MS,
    StreamingLiveSession, StreamingSessionOptions, contains_speech, finish_stream_or_batch,
};

const RATE: usize = 16_000;

/// Syllable-like bursts: 160 ms of tone, then a 40 ms gap, as speech has between sounds.
fn speech(ms: usize) -> Vec<i16> {
    let len = (RATE * ms) / 1_000;
    (0..len)
        .map(|index| if index % 3_200 < 2_560 { (6_000.0 * (index as f64 / 7.0).sin()).round() as i16 } else { 0 })
        .collect()
}

fn silence(ms: usize) -> Vec<i16> {
    vec![0i16; (RATE * ms) / 1_000]
}

fn concat(parts: &[Vec<i16>]) -> Vec<i16> {
    parts.iter().flat_map(|part| part.iter().copied()).collect()
}

/// The desktop's poll loop over [`LivePreviewBuffer`]: decodes are requested from the buffer,
/// answered by the test at a later clock time, and applied back.
struct PreviewHarness {
    session: LivePreviewBuffer,
    now: u64,
    lengths: Vec<usize>,
    pending: VecDeque<(usize, u64)>,
    snapshots: Vec<LiveTranscriptSnapshot>,
    failures: Vec<String>,
}

impl PreviewHarness {
    fn new() -> Self {
        Self {
            session: LivePreviewBuffer::new(),
            now: 0,
            lengths: Vec::new(),
            pending: VecDeque::new(),
            snapshots: Vec::new(),
            failures: Vec::new(),
        }
    }

    fn poll_decode(&mut self) {
        if let Some((window_end, pcm)) = self.session.next_decode_window(self.now) {
            self.lengths.push(pcm.len());
            self.pending.push_back((window_end, self.now));
        }
    }

    /// Feeds audio in 100 ms chunks, advancing the clock as it goes.
    fn feed(&mut self, pcm: &[i16]) {
        let mut offset = 0;
        while offset < pcm.len() {
            let end = (offset + 1_600).min(pcm.len());
            let _ = self.session.push_pcm(&pcm[offset..end]);
            self.poll_decode();
            self.now += 100;
            self.poll_decode();
            offset = end;
        }
    }

    fn advance(&mut self, ms: u64) {
        self.now += ms;
        self.poll_decode();
    }

    fn in_flight(&self) -> usize {
        self.pending.len()
    }

    fn answer(&mut self, text: &str) {
        let (window_end, started_at) = self.pending.pop_front().expect("a decode is in flight");
        let elapsed = self.now.saturating_sub(started_at);
        if let Some(snapshot) = self.session.apply_decode(window_end, text, started_at, elapsed) {
            self.snapshots.push(snapshot);
        }
        self.poll_decode();
    }

    fn fail(&mut self, message: &str) {
        assert!(self.pending.pop_front().is_some(), "a decode is in flight");
        if let Some(error) = self.session.decode_failed(message) {
            self.failures.push(error);
        }
    }
}

/// ts: words appear while speaking, and words two decodes agree on are committed
#[test]
fn words_appear_while_speaking_and_words_two_decodes_agree_on_are_committed() {
    let mut harness = PreviewHarness::new();
    harness.feed(&speech(400));
    assert_eq!(harness.in_flight(), 1);
    harness.answer("hello");
    harness.feed(&speech(500));
    harness.answer("Hello world.");
    harness.feed(&speech(500));
    harness.answer("hello world how are");

    assert_eq!(
        harness.snapshots,
        vec![
            LiveTranscriptSnapshot { committed: "".into(), tentative: "hello".into() },
            LiveTranscriptSnapshot { committed: "Hello".into(), tentative: "world.".into() },
            LiveTranscriptSnapshot { committed: "hello world".into(), tentative: "how are".into() },
        ]
    );
}

/// ts: only one decode runs at a time, and a slow decode spaces out the next
#[test]
fn only_one_decode_runs_at_a_time_and_a_slow_decode_spaces_out_the_next() {
    let mut harness = PreviewHarness::new();
    harness.feed(&speech(400));
    harness.feed(&speech(1_000));
    assert_eq!(harness.in_flight(), 1);
    harness.advance(600);
    harness.answer("one");
    assert_eq!(harness.in_flight(), 0);
    harness.advance(800);
    assert_eq!(harness.in_flight(), 0);
    harness.advance(100);
    assert_eq!(harness.in_flight(), 1);
    assert!(harness.lengths[1] > harness.lengths[0]);
}

/// ts: silence alone is never decoded
#[test]
fn silence_alone_is_never_decoded() {
    let mut harness = PreviewHarness::new();
    harness.feed(&silence(3_000));
    harness.advance(1_000);
    assert_eq!(harness.lengths.len(), 0);
    assert!(harness.snapshots.is_empty());
}

/// ts: a pause ends a phrase: its words stay, and later decodes cover only the new phrase
#[test]
fn a_pause_ends_a_phrase_its_words_stay_and_later_decodes_cover_only_the_new_phrase() {
    let mut harness = PreviewHarness::new();
    harness.feed(&speech(1_000));
    harness.answer("first");
    harness.feed(&silence(400));
    harness.answer("first phrase");
    harness.feed(&silence(700));
    let phrase_length = *harness.lengths.last().unwrap();
    assert!(phrase_length < (RATE as f64 * 2.1) as usize, "{phrase_length}");
    harness.answer("First phrase.");
    harness.feed(&speech(800));
    harness.answer("second");

    let new_phrase_decode = *harness.lengths.last().unwrap();
    assert!(new_phrase_decode < (RATE as f64 * 1.5) as usize, "{new_phrase_decode}");
    assert_eq!(
        harness.snapshots.last(),
        Some(&LiveTranscriptSnapshot { committed: "First phrase.".into(), tentative: "second".into() })
    );
}

/// ts: a long phrase without pauses is split, so no decode grows past 20 seconds
#[test]
fn a_long_phrase_without_pauses_is_split_so_no_decode_grows_past_20_seconds() {
    let mut harness = PreviewHarness::new();
    for second in 0..45 {
        harness.feed(&speech(1_000));
        while harness.in_flight() > 0 {
            harness.answer(&format!("word{second}"));
        }
    }
    let max_len = *harness.lengths.iter().max().unwrap();
    assert!(max_len <= RATE * 20, "{max_len}");
}

/// ts: stopping discards a decode in flight and starts no more
#[test]
fn stopping_discards_a_decode_in_flight_and_starts_no_more() {
    let mut harness = PreviewHarness::new();
    harness.feed(&speech(400));
    harness.session.stop();
    harness.answer("too late");
    harness.feed(&speech(2_000));
    harness.advance(2_000);
    assert!(harness.snapshots.is_empty());
    assert_eq!(harness.lengths.len(), 1);
    assert!(!harness.session.active());
}

/// ts: a failed decode ends the preview and reports why
#[test]
fn a_failed_decode_ends_the_preview_and_reports_why() {
    let mut harness = PreviewHarness::new();
    harness.feed(&speech(400));
    harness.fail("model missing");
    harness.feed(&speech(2_000));
    assert_eq!(harness.lengths.len(), 1);
    assert_eq!(harness.failures.first().map(String::as_str), Some("model missing"));
    assert!(!harness.session.active());
}

struct OwnerState {
    sent: Mutex<Vec<(String, LiveTranscriptSnapshot)>>,
    listeners: Mutex<Vec<(usize, Box<dyn FnOnce() + Send>)>>,
}

struct FakeOwner {
    id: u64,
    document_id: String,
    state: Arc<OwnerState>,
    next_listener: AtomicUsize,
}

impl FakeOwner {
    fn new(id: u64) -> Arc<Self> {
        Arc::new(Self {
            id,
            document_id: "doc".to_owned(),
            state: Arc::new(OwnerState { sent: Mutex::new(Vec::new()), listeners: Mutex::new(Vec::new()) }),
            next_listener: AtomicUsize::new(1),
        })
    }

    fn sent(&self) -> Vec<(String, LiveTranscriptSnapshot)> {
        self.state.sent.lock().unwrap().clone()
    }

    fn listener_count(&self) -> usize {
        self.state.listeners.lock().unwrap().len()
    }

    fn invalidate(&self) {
        let listeners: Vec<_> = self.state.listeners.lock().unwrap().drain(..).collect();
        for (_, listener) in listeners {
            listener();
        }
    }
}

impl LivePreviewOwner for FakeOwner {
    fn id(&self) -> u64 {
        self.id
    }
    fn document_id(&self) -> String {
        self.document_id.clone()
    }
    fn send(&self, session_id: &str, snapshot: LiveTranscriptSnapshot) {
        self.state.sent.lock().unwrap().push((session_id.to_owned(), snapshot));
    }
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        let token = self.next_listener.fetch_add(1, Ordering::SeqCst);
        self.state.listeners.lock().unwrap().push((token, listener));
        let state = Arc::clone(&self.state);
        Box::new(move || {
            state.listeners.lock().unwrap().retain(|(existing, _)| *existing != token);
        })
    }
}

fn new_manager() -> (LivePreviewManager, Arc<Mutex<Vec<(usize, String)>>>) {
    let decodes = Arc::new(Mutex::new(Vec::<(usize, String)>::new()));
    let recorded = Arc::clone(&decodes);
    let decode: LivePreviewDecodeFn = Arc::new(move |pcm, model_id| {
        recorded.lock().unwrap().push((pcm.len(), model_id.to_owned()));
        Ok("hello".to_owned())
    });
    let ids = Arc::new(AtomicUsize::new(0));
    let manager = LivePreviewManager::new(LivePreviewManagerDeps {
        supports_live_preview: Arc::new(|model| model == "parakeet-v3-metal"),
        decode,
        supports_streaming: None,
        open_stream: None,
        new_id: Arc::new(move || format!("live-{}", ids.fetch_add(1, Ordering::SeqCst) + 1)),
        warn: None,
        schedule: Arc::new(|_, _| Arc::new(|| {})),
        now: Arc::new(|| 0),
    });
    (manager, decodes)
}

/// ts: a model too slow to preview gets no session, so dictation simply waits for the final text
#[test]
fn a_model_too_slow_to_preview_gets_no_session_so_dictation_simply_waits_for_the_final_text() {
    let (manager, _) = new_manager();
    let owner = FakeOwner::new(1);
    let dyn_owner: Arc<dyn LivePreviewOwner> = owner;
    assert_eq!(manager.start(&dyn_owner, "whisper-turbo"), None);
    assert_eq!(manager.size(), 0);
}

/// ts: a preview publishes its words to the document that started it, tagged with its session
#[test]
fn a_preview_publishes_its_words_to_the_document_that_started_it_tagged_with_its_session() {
    let (manager, decodes) = new_manager();
    let mine = FakeOwner::new(1);
    let dyn_mine: Arc<dyn LivePreviewOwner> = mine.clone();
    let started = manager.start(&dyn_mine, "parakeet-v3-metal").unwrap();
    manager.push(&dyn_mine, &started.session_id, &speech(400));
    assert_eq!(*decodes.lock().unwrap(), vec![(6_400, "parakeet-v3-metal".to_owned())]);
    assert_eq!(
        mine.sent(),
        vec![(started.session_id, LiveTranscriptSnapshot { committed: "".into(), tentative: "hello".into() })]
    );
}

/// ts: another document cannot feed or stop someone else's preview
#[test]
fn another_document_cannot_feed_or_stop_someone_elses_preview() {
    let (manager, decodes) = new_manager();
    let mine = FakeOwner::new(1);
    let dyn_mine: Arc<dyn LivePreviewOwner> = mine;
    let other = FakeOwner::new(2);
    let dyn_other: Arc<dyn LivePreviewOwner> = other;
    let started = manager.start(&dyn_mine, "parakeet-v3-metal").unwrap();
    manager.push(&dyn_other, &started.session_id, &speech(400));
    manager.stop(&dyn_other, &started.session_id);
    assert!(decodes.lock().unwrap().is_empty());
    assert_eq!(manager.size(), 1);
}

/// ts: one preview per document: a new start, a final transcription, or a reload ends the last one
#[test]
fn one_preview_per_document_a_new_start_a_final_transcription_or_a_reload_ends_the_last_one() {
    let (manager, _) = new_manager();
    let mine = FakeOwner::new(1);
    let dyn_mine: Arc<dyn LivePreviewOwner> = mine.clone();
    let first = manager.start(&dyn_mine, "parakeet-v3-metal").unwrap();
    let second = manager.start(&dyn_mine, "parakeet-v3-metal").unwrap();
    assert_ne!(first.session_id, second.session_id);
    assert_eq!(manager.size(), 1);

    manager.stop_owner(&dyn_mine);
    assert_eq!(manager.size(), 0);

    drop(manager.start(&dyn_mine, "parakeet-v3-metal"));
    mine.invalidate();
    assert_eq!(manager.size(), 0);
    assert_eq!(mine.listener_count(), 0);
}

#[derive(Default)]
struct FakeStreamState {
    started: Option<LiveStreamCallback<Result<(), String>>>,
    feeds: VecDeque<LiveStreamCallback<Result<LiveTranscriptSnapshot, String>>>,
    finalized: Option<LiveStreamCallback<Result<String, String>>>,
}

struct FakeStream {
    start_fails: bool,
    state: Mutex<FakeStreamState>,
    fed: Mutex<Vec<usize>>,
    cancels: AtomicUsize,
}

impl FakeStream {
    fn new(start_fails: bool) -> Arc<Self> {
        Arc::new(Self {
            start_fails,
            state: Mutex::new(FakeStreamState::default()),
            fed: Mutex::new(Vec::new()),
            cancels: AtomicUsize::new(0),
        })
    }

    fn in_flight(&self) -> usize {
        self.state.lock().unwrap().feeds.len()
    }

    fn cancels(&self) -> usize {
        self.cancels.load(Ordering::SeqCst)
    }

    fn open(self: &Arc<Self>) {
        let started = self.state.lock().unwrap().started.take().expect("start is waiting");
        started(Ok(()));
    }

    fn answer(&self, snapshot: LiveTranscriptSnapshot) {
        let feed = self.state.lock().unwrap().feeds.pop_front().expect("a feed is in flight");
        feed(Ok(snapshot));
    }

    fn fail_feed(&self, message: &str) {
        if let Some(feed) = self.state.lock().unwrap().feeds.pop_front() {
            feed(Err(message.to_owned()));
        }
    }

    fn drain(&self) {
        while self.in_flight() > 0 {
            self.answer(LiveTranscriptSnapshot::default());
        }
    }

    fn finalizing(&self) -> bool {
        self.state.lock().unwrap().finalized.is_some()
    }

    fn finalize(&self, text: &str) {
        let finalized = self.state.lock().unwrap().finalized.take().expect("finalize was called");
        finalized(Ok(text.to_owned()));
    }

    fn fail_finalize(&self, message: &str) {
        if let Some(finalized) = self.state.lock().unwrap().finalized.take() {
            finalized(Err(message.to_owned()));
        }
    }
}

impl LiveStreamDriver for FakeStream {
    fn start(&self, done: LiveStreamCallback<Result<(), String>>) {
        if self.start_fails {
            done(Err("no worker".to_owned()));
        } else {
            self.state.lock().unwrap().started = Some(done);
        }
    }

    fn feed(&self, pcm: Vec<i16>, done: LiveStreamCallback<Result<LiveTranscriptSnapshot, String>>) {
        self.fed.lock().unwrap().push(pcm.len());
        self.state.lock().unwrap().feeds.push_back(done);
    }

    fn finalize(&self, done: LiveStreamCallback<Result<String, String>>) {
        self.state.lock().unwrap().finalized = Some(done);
    }

    fn cancel(&self) {
        self.cancels.fetch_add(1, Ordering::SeqCst);
    }
}

fn streaming_session(
    stream: Arc<FakeStream>,
) -> (Arc<StreamingLiveSession>, Arc<FakeStream>, Arc<Mutex<Vec<LiveTranscriptSnapshot>>>, Arc<Mutex<Vec<String>>>) {
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let s = Arc::clone(&snapshots);
    let f = Arc::clone(&failures);
    let driver: Arc<dyn LiveStreamDriver> = stream.clone();
    let session = Arc::new(StreamingLiveSession::new(StreamingSessionOptions {
        driver,
        publish: Arc::new(move |snapshot| s.lock().unwrap().push(snapshot)),
        on_failure: Some(Arc::new(move |error| f.lock().unwrap().push(error))),
        on_idle: None,
        schedule: Arc::new(|_, _| Arc::new(|| {})),
    }));
    (session, stream, snapshots, failures)
}

/// ts: a stream feeds audio one chunk at a time and shows its committed and tentative words
#[test]
fn a_stream_feeds_audio_one_chunk_at_a_time_and_shows_its_committed_and_tentative_words() {
    let (session, stream, snapshots, _) = streaming_session(FakeStream::new(false));
    session.push(&speech(100));
    assert_eq!(stream.in_flight(), 0);
    stream.open();
    assert_eq!(*stream.fed.lock().unwrap(), vec![1_600]);
    session.push(&speech(100));
    session.push(&speech(100));
    assert_eq!(stream.in_flight(), 1);
    stream.answer(LiveTranscriptSnapshot { committed: "".into(), tentative: "hello".into() });
    assert_eq!(*stream.fed.lock().unwrap(), vec![1_600, 3_200]);
    stream.answer(LiveTranscriptSnapshot { committed: "hello".into(), tentative: "world".into() });
    assert_eq!(
        *snapshots.lock().unwrap(),
        vec![
            LiveTranscriptSnapshot { committed: "".into(), tentative: "hello".into() },
            LiveTranscriptSnapshot { committed: "hello".into(), tentative: "world".into() },
        ]
    );
}

/// ts: stopping the recording feeds the unsent tail, then the stream's final text is the dictation
#[test]
fn stopping_the_recording_feeds_the_unsent_tail_then_the_streams_final_text_is_the_dictation() {
    let (session, stream, _, _) = streaming_session(FakeStream::new(false));
    stream.open();
    let recording = concat(&[speech(300), speech(500)]);
    session.push(&recording[..4_800]);
    stream.drain();
    let handle = session.finish(recording.clone(), None);
    assert_eq!(*stream.fed.lock().unwrap(), vec![4_800, recording.len() - 4_800]);
    stream.drain();
    assert!(stream.finalizing());
    stream.finalize(" Hello world. ");
    assert_eq!(handle.result(), Some(Ok(Some("Hello world.".to_owned()))));
    assert_eq!(stream.cancels(), 0);
}

/// ts: the stream is decoded in batch instead when it failed, saw other audio, or heard nothing in speech
#[test]
fn the_stream_is_decoded_in_batch_instead_when_it_failed_saw_other_audio_or_heard_nothing_in_speech() {
    // A feed failure while recording.
    let (failed_session, failed_stream, _, failures) = streaming_session(FakeStream::new(false));
    failed_stream.open();
    failed_session.push(&speech(200));
    failed_stream.fail_feed("worker crashed");
    assert_eq!(failures.lock().unwrap().first().map(String::as_str), Some("worker crashed"));
    let handle = failed_session.finish(speech(200), None);
    assert_eq!(handle.result(), Some(Ok(None)));

    // The final recording is not the audio the stream was fed.
    let (mismatched_session, mismatched_stream, _, _) = streaming_session(FakeStream::new(false));
    mismatched_stream.open();
    mismatched_session.push(&speech(200));
    mismatched_stream.drain();
    let mut other = speech(400);
    other[10] = 1;
    let handle = mismatched_session.finish(other, None);
    assert_eq!(handle.result(), Some(Ok(None)));
    assert_eq!(mismatched_stream.cancels(), 1);

    // Empty text although the user spoke.
    let (empty_session, empty_stream, _, _) = streaming_session(FakeStream::new(false));
    empty_stream.open();
    let spoken = speech(1_000);
    empty_session.push(&spoken);
    empty_stream.drain();
    let handle = empty_session.finish(spoken, None);
    empty_stream.finalize("");
    assert_eq!(handle.result(), Some(Ok(None)));

    // A stream that never opened.
    let (unopened_session, _, _, _) = streaming_session(FakeStream::new(true));
    let handle = unopened_session.finish(speech(200), None);
    assert_eq!(handle.result(), Some(Ok(None)));
}

/// ts: silence that finalizes empty is an empty dictation, not a batch retry
#[test]
fn silence_that_finalizes_empty_is_an_empty_dictation_not_a_batch_retry() {
    let (session, stream, _, _) = streaming_session(FakeStream::new(false));
    stream.open();
    let quiet = silence(1_000);
    session.push(&quiet);
    stream.drain();
    let handle = session.finish(quiet, None);
    stream.finalize("");
    assert_eq!(handle.result(), Some(Ok(Some(String::new()))));
}

/// ts: cancelling the final transcription cancels the stream and is never retried in batch
#[test]
fn cancelling_the_final_transcription_cancels_the_stream_and_is_never_retried_in_batch() {
    let (session, stream, _, _) = streaming_session(FakeStream::new(false));
    stream.open();
    let recording = speech(400);
    session.push(&recording);
    stream.drain();
    let controller = LiveAbortController::new();
    let batches = Arc::new(AtomicUsize::new(0));
    let b = Arc::clone(&batches);
    let batch: LiveBatchDecodeFn = Arc::new(move || {
        b.fetch_add(1, Ordering::SeqCst);
        Ok("batch".to_owned())
    });
    let handle: FinishOrBatchHandle =
        finish_stream_or_batch(Some(session), recording, batch, Some(controller.signal()), None);
    assert!(stream.finalizing());
    controller.abort();
    assert_eq!(handle.result(), Some(Err(())));
    assert_eq!(stream.cancels(), 1);
    assert_eq!(batches.load(Ordering::SeqCst), 0);
}

/// ts: a stream with no result falls back to one batch decode of the whole recording
#[test]
fn a_stream_with_no_result_falls_back_to_one_batch_decode_of_the_whole_recording() {
    let (session, stream, _, _) = streaming_session(FakeStream::new(false));
    stream.open();
    let recording = speech(400);
    session.push(&recording);
    stream.drain();
    let fallbacks = Arc::new(AtomicUsize::new(0));
    let fb = Arc::clone(&fallbacks);
    let batch: LiveBatchDecodeFn = Arc::new(|| Ok("from batch".to_owned()));
    let handle = finish_stream_or_batch(
        Some(session),
        recording.clone(),
        batch,
        None,
        Some(Arc::new(move || {
            fb.fetch_add(1, Ordering::SeqCst);
        })),
    );
    assert_eq!(handle.result(), None);
    stream.fail_finalize("hang");
    assert_eq!(handle.result(), Some(Ok("from batch".to_owned())));
    assert_eq!(fallbacks.load(Ordering::SeqCst), 1);
    let no_stream = finish_stream_or_batch(None, recording, Arc::new(|| Ok("no stream".to_owned())), None, None);
    assert_eq!(no_stream.result(), Some(Ok("no stream".to_owned())));
}

/// ts: speech detection ignores steady noise and finds words above it
#[test]
fn speech_detection_ignores_steady_noise_and_finds_words_above_it() {
    assert!(!contains_speech(&silence(2_000)));
    let hum: Vec<i16> = (0..RATE * 2).map(|index| (800.0 * (index as f64 / 5.0).sin()).round() as i16).collect();
    assert!(!contains_speech(&hum));
    let mut with_speech = silence(1_000);
    with_speech.extend_from_slice(&speech(500));
    with_speech.extend_from_slice(&silence(500));
    assert!(contains_speech(&with_speech));
    let mut too_short = silence(1_000);
    too_short.extend_from_slice(&speech(100));
    assert!(!contains_speech(&too_short));
}

fn streaming_manager()
-> (LivePreviewManager, Arc<Mutex<Vec<Arc<FakeStream>>>>, Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>) {
    let streams = Arc::new(Mutex::new(Vec::<Arc<FakeStream>>::new()));
    let idle = Arc::new(Mutex::new(Vec::<Box<dyn FnOnce() + Send>>::new()));
    let ids = Arc::new(AtomicUsize::new(0));
    let s = Arc::clone(&streams);
    let idle_callbacks = Arc::clone(&idle);
    let open_stream: LiveOpenStreamFn = Arc::new(move |_| {
        let stream = FakeStream::new(false);
        s.lock().unwrap().push(Arc::clone(&stream));
        stream as Arc<dyn LiveStreamDriver>
    });
    let supports_streaming: LiveSupportsStreamingFn = Arc::new(|model| model == "parakeet-unified-en-0.6b");
    let schedule: LiveScheduler = Arc::new(move |callback, ms| {
        if ms == STREAM_IDLE_MS {
            idle_callbacks.lock().unwrap().push(callback);
        }
        Arc::new(|| {})
    });
    let manager = LivePreviewManager::new(LivePreviewManagerDeps {
        supports_live_preview: Arc::new(|model| model == "parakeet-v3-metal"),
        decode: Arc::new(|_, _| Ok("preview".to_owned())),
        supports_streaming: Some(supports_streaming),
        open_stream: Some(open_stream),
        new_id: Arc::new(move || format!("live-{}", ids.fetch_add(1, Ordering::SeqCst) + 1)),
        warn: None,
        schedule,
        now: Arc::new(|| 0),
    });
    (manager, streams, idle)
}

/// ts: a streaming model gets a stream that its document's final transcription takes over
#[test]
fn a_streaming_model_gets_a_stream_that_its_documents_final_transcription_takes_over() {
    let (manager, streams, _) = streaming_manager();
    let mine = FakeOwner::new(1);
    let dyn_mine: Arc<dyn LivePreviewOwner> = mine.clone();
    let other = FakeOwner::new(2);
    let dyn_other: Arc<dyn LivePreviewOwner> = other;
    let started = manager.start(&dyn_mine, "parakeet-unified-en-0.6b").unwrap();
    assert_eq!(started, LivePreviewStart { session_id: "live-1".into(), streaming: true });
    let first = {
        let streams = streams.lock().unwrap();
        Arc::clone(&streams[0])
    };
    first.open();
    manager.push(&dyn_mine, &started.session_id, &speech(200));
    first.answer(LiveTranscriptSnapshot { committed: "".into(), tentative: "hi".into() });
    assert_eq!(
        mine.sent(),
        vec![("live-1".to_owned(), LiveTranscriptSnapshot { committed: "".into(), tentative: "hi".into() })]
    );

    assert!(manager.take_stream(&dyn_other, "parakeet-unified-en-0.6b").is_none());
    assert!(manager.take_stream(&dyn_mine, "parakeet-v3-metal").is_none());
    assert_eq!(manager.size(), 0);
    assert_eq!(first.cancels(), 1);

    let again = manager.start(&dyn_mine, "parakeet-unified-en-0.6b").unwrap();
    let taken = manager.take_stream(&dyn_mine, "parakeet-unified-en-0.6b");
    assert!(taken.is_some());
    assert_eq!(manager.size(), 0);
    mine.invalidate();
    let second = {
        let streams = streams.lock().unwrap();
        Arc::clone(&streams[1])
    };
    assert_eq!(second.cancels(), 0);
    assert!(again.streaming);
}

/// ts: an abandoned stream is cancelled after a quiet period, so its model lease ends
#[test]
fn an_abandoned_stream_is_cancelled_after_a_quiet_period_so_its_model_lease_ends() {
    let (manager, streams, idle) = streaming_manager();
    let owner = FakeOwner::new(1);
    let dyn_owner: Arc<dyn LivePreviewOwner> = owner;
    drop(manager.start(&dyn_owner, "parakeet-unified-en-0.6b"));
    assert_eq!(idle.lock().unwrap().len(), 1);
    let callback = idle.lock().unwrap().remove(0);
    callback();
    assert_eq!(manager.size(), 0);
    let first = {
        let streams = streams.lock().unwrap();
        Arc::clone(&streams[0])
    };
    assert_eq!(first.cancels(), 1);
}

/// ts: taking a stream from a document with a re-decode preview stops the preview
#[test]
fn taking_a_stream_from_a_document_with_a_re_decode_preview_stops_the_preview() {
    let (manager, _, _) = streaming_manager();
    let mine = FakeOwner::new(1);
    let dyn_mine: Arc<dyn LivePreviewOwner> = mine;
    assert_eq!(
        manager.start(&dyn_mine, "parakeet-v3-metal"),
        Some(LivePreviewStart { session_id: "live-1".into(), streaming: false })
    );
    assert!(manager.take_stream(&dyn_mine, "parakeet-v3-metal").is_none());
    assert_eq!(manager.size(), 0);
}
