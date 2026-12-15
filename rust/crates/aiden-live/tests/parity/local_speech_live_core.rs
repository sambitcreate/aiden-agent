//! port-of: main/services/local-speech-live-core.test.ts

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_live::live_session_bus::BoxFuture;
use aiden_live::signal::AbortController;
use aiden_live::speech_live_core::{
    LivePreviewManager, LivePreviewManagerDeps, LivePreviewOwner, LivePreviewSession, LivePreviewSessionOptions,
    LivePreviewStart, LiveScheduler, LiveStreamDriver, LiveTranscriptSnapshot, STREAM_IDLE_MS, ScheduledCallback,
    StreamingLiveSession, StreamingSessionOptions, contains_speech, finish_stream_or_batch,
};
use tokio::sync::oneshot;

const RATE: usize = 16_000;

struct FakeTimer {
    at: f64,
    callback: Option<ScheduledCallback>,
    cancelled: Arc<AtomicBool>,
}

struct FakeTime {
    now: Mutex<f64>,
    timers: Mutex<Vec<FakeTimer>>,
}

impl FakeTime {
    fn new() -> Arc<Self> {
        Arc::new(Self { now: Mutex::new(0.0), timers: Mutex::new(Vec::new()) })
    }

    fn now_fn(self: &Arc<Self>) -> Arc<dyn Fn() -> f64 + Send + Sync> {
        let this = Arc::clone(self);
        Arc::new(move || *this.now.lock().unwrap())
    }

    fn schedule_fn(self: &Arc<Self>) -> LiveScheduler {
        let this = Arc::clone(self);
        Arc::new(move |callback, ms| {
            let cancelled = Arc::new(AtomicBool::new(false));
            let at = *this.now.lock().unwrap() + ms as f64;
            this.timers.lock().unwrap().push(FakeTimer {
                at,
                callback: Some(callback),
                cancelled: Arc::clone(&cancelled),
            });
            Arc::new(move || cancelled.store(true, Ordering::SeqCst))
        })
    }

    fn advance(&self, ms: f64) {
        let current = {
            let mut now = self.now.lock().unwrap();
            *now += ms;
            *now
        };
        let batch: Vec<FakeTimer> = self.timers.lock().unwrap().drain(..).collect();
        let mut keep = Vec::new();
        let mut ready = Vec::new();
        for mut timer in batch {
            if timer.cancelled.load(Ordering::SeqCst) {
                continue;
            }
            if timer.at <= current {
                if let Some(cb) = timer.callback.take() {
                    ready.push(cb);
                }
            } else {
                keep.push(timer);
            }
        }
        self.timers.lock().unwrap().extend(keep);
        for cb in ready {
            cb();
        }
    }
}

struct FakeDecoder {
    pending: Mutex<VecDeque<oneshot::Sender<Result<String, String>>>>,
    lengths: Mutex<Vec<usize>>,
}

impl FakeDecoder {
    fn new() -> Arc<Self> {
        Arc::new(Self { pending: Mutex::new(VecDeque::new()), lengths: Mutex::new(Vec::new()) })
    }

    fn decode_fn(self: &Arc<Self>) -> Arc<dyn Fn(Vec<i16>) -> BoxFuture<Result<String, String>> + Send + Sync> {
        let this = Arc::clone(self);
        Arc::new(move |pcm: Vec<i16>| {
            this.lengths.lock().unwrap().push(pcm.len());
            let (tx, rx) = oneshot::channel();
            this.pending.lock().unwrap().push_back(tx);
            Box::pin(async move { rx.await.unwrap_or_else(|_| Err("dropped".to_owned())) })
        })
    }

    fn in_flight(&self) -> usize {
        self.pending.lock().unwrap().len()
    }

    async fn answer(&self, text: &str) {
        let tx = self.pending.lock().unwrap().pop_front().expect("a decode is in flight");
        let _ = tx.send(Ok(text.to_owned()));
        settle().await;
    }

    async fn fail(&self, message: &str) {
        if let Some(tx) = self.pending.lock().unwrap().pop_front() {
            let _ = tx.send(Err(message.to_owned()));
        }
        settle().await;
    }
}

async fn settle() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(2)).await;
}

fn speech(ms: usize) -> Vec<i16> {
    let len = (RATE * ms) / 1_000;
    (0..len)
        .map(|index| if index % 3_200 < 2_560 { (6_000.0 * (index as f64 / 7.0).sin()).round() as i16 } else { 0 })
        .collect()
}

fn silence(ms: usize) -> Vec<i16> {
    vec![0i16; (RATE * ms) / 1_000]
}

fn feed(session: &LivePreviewSession, time: &FakeTime, pcm: &[i16]) {
    let mut offset = 0;
    while offset < pcm.len() {
        let end = (offset + 1_600).min(pcm.len());
        session.push(&pcm[offset..end]);
        time.advance(100.0);
        offset = end;
    }
}

fn new_session() -> (
    LivePreviewSession,
    Arc<FakeDecoder>,
    Arc<FakeTime>,
    Arc<Mutex<Vec<LiveTranscriptSnapshot>>>,
    Arc<Mutex<Vec<String>>>,
) {
    let decoder = FakeDecoder::new();
    let time = FakeTime::new();
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let s = Arc::clone(&snapshots);
    let f = Arc::clone(&failures);
    let session = LivePreviewSession::new(LivePreviewSessionOptions {
        decode: decoder.decode_fn(),
        publish: Arc::new(move |snap| s.lock().unwrap().push(snap)),
        on_failure: Some(Arc::new(move |err| f.lock().unwrap().push(err))),
        now: time.now_fn(),
        schedule: time.schedule_fn(),
    });
    (session, decoder, time, snapshots, failures)
}

/// ts: words appear while speaking, and words two decodes agree on are committed
#[tokio::test]
async fn words_appear_while_speaking_and_words_two_decodes_agree_on_are_committed() {
    let (session, decoder, time, snapshots, _) = new_session();
    feed(&session, &time, &speech(400));
    assert_eq!(decoder.in_flight(), 1);
    decoder.answer("hello").await;
    feed(&session, &time, &speech(500));
    decoder.answer("Hello world.").await;
    feed(&session, &time, &speech(500));
    decoder.answer("hello world how are").await;

    assert_eq!(
        *snapshots.lock().unwrap(),
        vec![
            LiveTranscriptSnapshot { committed: "".into(), tentative: "hello".into() },
            LiveTranscriptSnapshot { committed: "Hello".into(), tentative: "world.".into() },
            LiveTranscriptSnapshot { committed: "hello world".into(), tentative: "how are".into() },
        ]
    );
}

/// ts: only one decode runs at a time, and a slow decode spaces out the next
#[tokio::test]
async fn only_one_decode_runs_at_a_time_and_a_slow_decode_spaces_out_the_next() {
    let (session, decoder, time, _, _) = new_session();
    feed(&session, &time, &speech(400));
    feed(&session, &time, &speech(1_000));
    assert_eq!(decoder.in_flight(), 1);
    time.advance(600.0);
    decoder.answer("one").await;
    assert_eq!(decoder.in_flight(), 0);
    time.advance(800.0);
    assert_eq!(decoder.in_flight(), 0);
    time.advance(100.0);
    assert_eq!(decoder.in_flight(), 1);
    let lengths = decoder.lengths.lock().unwrap();
    assert!(lengths[1] > lengths[0]);
}

/// ts: silence alone is never decoded
#[tokio::test]
async fn silence_alone_is_never_decoded() {
    let (session, decoder, time, snapshots, _) = new_session();
    feed(&session, &time, &silence(3_000));
    time.advance(1_000.0);
    assert_eq!(decoder.lengths.lock().unwrap().len(), 0);
    assert!(snapshots.lock().unwrap().is_empty());
}

/// ts: a pause ends a phrase: its words stay, and later decodes cover only the new phrase
#[tokio::test]
async fn a_pause_ends_a_phrase_its_words_stay_and_later_decodes_cover_only_the_new_phrase() {
    let (session, decoder, time, snapshots, _) = new_session();
    feed(&session, &time, &speech(1_000));
    decoder.answer("first").await;
    feed(&session, &time, &silence(400));
    decoder.answer("first phrase").await;
    feed(&session, &time, &silence(700));
    let phrase_length = *decoder.lengths.lock().unwrap().last().unwrap();
    assert!(phrase_length < (RATE as f64 * 2.1) as usize, "{phrase_length}");
    decoder.answer("First phrase.").await;
    feed(&session, &time, &speech(800));
    decoder.answer("second").await;

    let new_phrase_decode = *decoder.lengths.lock().unwrap().last().unwrap();
    assert!(new_phrase_decode < (RATE as f64 * 1.5) as usize, "{new_phrase_decode}");
    assert_eq!(
        snapshots.lock().unwrap().last(),
        Some(&LiveTranscriptSnapshot { committed: "First phrase.".into(), tentative: "second".into() })
    );
}

/// ts: a long phrase without pauses is split, so no decode grows past 20 seconds
#[tokio::test]
async fn a_long_phrase_without_pauses_is_split_so_no_decode_grows_past_20_seconds() {
    let (session, decoder, time, _, _) = new_session();
    for second in 0..45 {
        feed(&session, &time, &speech(1_000));
        while decoder.in_flight() > 0 {
            decoder.answer(&format!("word{second}")).await;
        }
    }
    let max_len = *decoder.lengths.lock().unwrap().iter().max().unwrap();
    assert!(max_len <= RATE * 20, "{max_len}");
}

/// ts: stopping discards a decode in flight and starts no more
#[tokio::test]
async fn stopping_discards_a_decode_in_flight_and_starts_no_more() {
    let (session, decoder, time, snapshots, _) = new_session();
    feed(&session, &time, &speech(400));
    session.stop();
    decoder.answer("too late").await;
    feed(&session, &time, &speech(2_000));
    time.advance(2_000.0);
    assert!(snapshots.lock().unwrap().is_empty());
    assert_eq!(decoder.lengths.lock().unwrap().len(), 1);
    assert!(!session.active());
}

/// ts: a failed decode ends the preview and reports why
#[tokio::test]
async fn a_failed_decode_ends_the_preview_and_reports_why() {
    let (session, decoder, time, _, failures) = new_session();
    feed(&session, &time, &speech(400));
    decoder.fail("model missing").await;
    feed(&session, &time, &speech(2_000));
    assert_eq!(decoder.lengths.lock().unwrap().len(), 1);
    assert_eq!(failures.lock().unwrap().first().map(String::as_str), Some("model missing"));
    assert!(!session.active());
}

struct FakeOwner {
    id: u64,
    document_id: String,
    sent: Mutex<Vec<(String, LiveTranscriptSnapshot)>>,
    listeners: Mutex<Vec<(usize, Box<dyn FnOnce() + Send>)>>,
    next_listener: AtomicUsize,
}

impl FakeOwner {
    fn new(id: u64) -> Arc<Self> {
        Arc::new(Self {
            id,
            document_id: "doc".to_owned(),
            sent: Mutex::new(Vec::new()),
            listeners: Mutex::new(Vec::new()),
            next_listener: AtomicUsize::new(1),
        })
    }

    #[allow(dead_code)]
    fn invalidate(&self) {
        let listeners: Vec<_> = self.listeners.lock().unwrap().drain(..).collect();
        for (_, cb) in listeners {
            cb();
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
        self.sent.lock().unwrap().push((session_id.to_owned(), snapshot));
    }
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        let token = self.next_listener.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap().push((token, listener));
        // Note: removal is tracked by listener count in tests via Arc? Use Weak-free check via Arc<Mutex>.
        Box::new(|| {})
    }
}

// Wrap FakeOwner so remove_invalidation actually removes from listeners.
struct TrackedOwner {
    id: u64,
    document_id: String,
    sent: Arc<Mutex<Vec<(String, LiveTranscriptSnapshot)>>>,
    listeners: Arc<Mutex<Vec<(usize, Box<dyn FnOnce() + Send>)>>>,
    next_listener: AtomicUsize,
}

impl TrackedOwner {
    fn new(id: u64) -> Arc<Self> {
        Arc::new(Self {
            id,
            document_id: "doc".to_owned(),
            sent: Arc::new(Mutex::new(Vec::new())),
            listeners: Arc::new(Mutex::new(Vec::new())),
            next_listener: AtomicUsize::new(1),
        })
    }

    #[allow(dead_code)]
    fn invalidate(&self) {
        let listeners: Vec<_> = self.listeners.lock().unwrap().drain(..).collect();
        for (_, cb) in listeners {
            cb();
        }
    }
}

impl LivePreviewOwner for TrackedOwner {
    fn id(&self) -> u64 {
        self.id
    }
    fn document_id(&self) -> String {
        self.document_id.clone()
    }
    fn send(&self, session_id: &str, snapshot: LiveTranscriptSnapshot) {
        self.sent.lock().unwrap().push((session_id.to_owned(), snapshot));
    }
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        let token = self.next_listener.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap().push((token, listener));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            listeners.lock().unwrap().retain(|(t, _)| *t != token);
        })
    }
}

fn new_manager() -> (LivePreviewManager, Arc<Mutex<Vec<(usize, String)>>>) {
    let decodes = Arc::new(Mutex::new(Vec::<(usize, String)>::new()));
    let d = Arc::clone(&decodes);
    let ids = Arc::new(AtomicUsize::new(0));
    let manager = LivePreviewManager::new(LivePreviewManagerDeps {
        supports_live_preview: Arc::new(|m| m == "parakeet-v3-metal"),
        decode: Arc::new(move |pcm, model_id| {
            d.lock().unwrap().push((pcm.len(), model_id));
            Box::pin(async { Ok("hello".to_owned()) })
        }),
        supports_streaming: None,
        open_stream: None,
        new_id: Arc::new(move || format!("live-{}", ids.fetch_add(1, Ordering::SeqCst) + 1)),
        warn: None,
        schedule: Arc::new(|_, _| Arc::new(|| {})),
        now: Arc::new(|| 0.0),
    });
    (manager, decodes)
}

/// ts: a model too slow to preview gets no session, so dictation simply waits for the final text
#[test]
fn a_model_too_slow_to_preview_gets_no_session_so_dictation_simply_waits_for_the_final_text() {
    let (manager, _) = new_manager();
    let owner: Arc<dyn LivePreviewOwner> = FakeOwner::new(1);
    assert_eq!(manager.start(&owner, "whisper-turbo"), None);
    assert_eq!(manager.size(), 0);
}

/// ts: a preview publishes its words to the document that started it, tagged with its session
#[tokio::test]
async fn a_preview_publishes_its_words_to_the_document_that_started_it_tagged_with_its_session() {
    let (manager, decodes) = new_manager();
    let mine = TrackedOwner::new(1);
    let dyn_mine: Arc<dyn LivePreviewOwner> = mine.clone();
    let started = manager.start(&dyn_mine, "parakeet-v3-metal").unwrap();
    manager.push(&dyn_mine, &started.session_id, &speech(400));
    settle().await;
    assert_eq!(*decodes.lock().unwrap(), vec![(6_400, "parakeet-v3-metal".to_owned())]);
    assert_eq!(
        *mine.sent.lock().unwrap(),
        vec![(started.session_id, LiveTranscriptSnapshot { committed: "".into(), tentative: "hello".into() })]
    );
}

/// ts: another document cannot feed or stop someone else's preview
#[tokio::test]
async fn another_document_cannot_feed_or_stop_someone_elses_preview() {
    let (manager, decodes) = new_manager();
    let mine: Arc<dyn LivePreviewOwner> = TrackedOwner::new(1);
    let other: Arc<dyn LivePreviewOwner> = TrackedOwner::new(2);
    let started = manager.start(&mine, "parakeet-v3-metal").unwrap();
    manager.push(&other, &started.session_id, &speech(400));
    manager.stop(&other, &started.session_id);
    settle().await;
    assert!(decodes.lock().unwrap().is_empty());
    assert_eq!(manager.size(), 1);
}

/// ts: one preview per document: a new start, a final transcription, or a reload ends the last one
#[test]
fn one_preview_per_document_a_new_start_a_final_transcription_or_a_reload_ends_the_last_one() {
    let (manager, _) = new_manager();
    let mine = TrackedOwner::new(1);
    let dyn_mine: Arc<dyn LivePreviewOwner> = mine.clone();
    let first = manager.start(&dyn_mine, "parakeet-v3-metal").unwrap();
    let second = manager.start(&dyn_mine, "parakeet-v3-metal").unwrap();
    assert_ne!(first.session_id, second.session_id);
    assert_eq!(manager.size(), 1);

    manager.stop_owner(&dyn_mine);
    assert_eq!(manager.size(), 0);

    manager.start(&dyn_mine, "parakeet-v3-metal");
    mine.invalidate();
    assert_eq!(manager.size(), 0);
    assert_eq!(mine.listeners.lock().unwrap().len(), 0);
}

struct FakeStream {
    start_fails: bool,
    started: Mutex<Option<oneshot::Sender<Result<(), String>>>>,
    feeds: Mutex<VecDeque<oneshot::Sender<Result<LiveTranscriptSnapshot, String>>>>,
    fed: Mutex<Vec<usize>>,
    finalized: Mutex<Option<oneshot::Sender<Result<String, String>>>>,
    cancels: AtomicUsize,
}

impl FakeStream {
    fn new(start_fails: bool) -> Arc<Self> {
        Arc::new(Self {
            start_fails,
            started: Mutex::new(None),
            feeds: Mutex::new(VecDeque::new()),
            fed: Mutex::new(Vec::new()),
            finalized: Mutex::new(None),
            cancels: AtomicUsize::new(0),
        })
    }

    fn in_flight(&self) -> usize {
        self.feeds.lock().unwrap().len()
    }

    fn cancels(&self) -> usize {
        self.cancels.load(Ordering::SeqCst)
    }

    async fn open(&self) {
        while self.started.lock().unwrap().is_none() {
            tokio::task::yield_now().await;
        }
        if let Some(tx) = self.started.lock().unwrap().take() {
            let _ = tx.send(Ok(()));
        }
        settle().await;
    }

    async fn answer(&self, snapshot: LiveTranscriptSnapshot) {
        let tx = self.feeds.lock().unwrap().pop_front().expect("a feed is in flight");
        let _ = tx.send(Ok(snapshot));
        settle().await;
    }

    async fn fail_feed(&self, message: &str) {
        if let Some(tx) = self.feeds.lock().unwrap().pop_front() {
            let _ = tx.send(Err(message.to_owned()));
        }
        settle().await;
    }

    async fn drain(&self) {
        while self.in_flight() > 0 {
            self.answer(LiveTranscriptSnapshot::default()).await;
        }
    }

    fn finalizing(&self) -> bool {
        self.finalized.lock().unwrap().is_some()
    }

    async fn finalize(&self, text: &str) {
        let tx = self.finalized.lock().unwrap().take().expect("finalize was called");
        let _ = tx.send(Ok(text.to_owned()));
        settle().await;
    }

    async fn fail_finalize(&self, message: &str) {
        if let Some(tx) = self.finalized.lock().unwrap().take() {
            let _ = tx.send(Err(message.to_owned()));
        }
        settle().await;
    }
}

impl LiveStreamDriver for FakeStream {
    fn start(&self) -> BoxFuture<Result<(), String>> {
        if self.start_fails {
            return Box::pin(async { Err("no worker".to_owned()) });
        }
        let (tx, rx) = oneshot::channel();
        *self.started.lock().unwrap() = Some(tx);
        Box::pin(async move { rx.await.unwrap_or_else(|_| Err("dropped".to_owned())) })
    }

    fn feed(&self, pcm: Vec<i16>) -> BoxFuture<Result<LiveTranscriptSnapshot, String>> {
        self.fed.lock().unwrap().push(pcm.len());
        let (tx, rx) = oneshot::channel();
        self.feeds.lock().unwrap().push_back(tx);
        Box::pin(async move { rx.await.unwrap_or_else(|_| Err("dropped".to_owned())) })
    }

    fn finalize(&self) -> BoxFuture<Result<String, String>> {
        let (tx, rx) = oneshot::channel();
        *self.finalized.lock().unwrap() = Some(tx);
        Box::pin(async move { rx.await.unwrap_or_else(|_| Err("dropped".to_owned())) })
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
    let session = Arc::new(StreamingLiveSession::new(StreamingSessionOptions {
        driver: stream.clone(),
        publish: Arc::new(move |snap| s.lock().unwrap().push(snap)),
        on_failure: Some(Arc::new(move |err| f.lock().unwrap().push(err))),
        on_idle: None,
        schedule: Arc::new(|_, _| Arc::new(|| {})),
    }));
    (session, stream, snapshots, failures)
}

/// ts: a stream feeds audio one chunk at a time and shows its committed and tentative words
#[tokio::test]
async fn a_stream_feeds_audio_one_chunk_at_a_time_and_shows_its_committed_and_tentative_words() {
    let (session, stream, snapshots, _) = streaming_session(FakeStream::new(false));
    session.push(&speech(100));
    assert_eq!(stream.in_flight(), 0);
    stream.open().await;
    assert_eq!(*stream.fed.lock().unwrap(), vec![1_600]);
    session.push(&speech(100));
    session.push(&speech(100));
    assert_eq!(stream.in_flight(), 1);
    stream.answer(LiveTranscriptSnapshot { committed: "".into(), tentative: "hello".into() }).await;
    assert_eq!(*stream.fed.lock().unwrap(), vec![1_600, 3_200]);
    stream.answer(LiveTranscriptSnapshot { committed: "hello".into(), tentative: "world".into() }).await;
    assert_eq!(
        *snapshots.lock().unwrap(),
        vec![
            LiveTranscriptSnapshot { committed: "".into(), tentative: "hello".into() },
            LiveTranscriptSnapshot { committed: "hello".into(), tentative: "world".into() },
        ]
    );
}

/// ts: stopping the recording feeds the unsent tail, then the stream's final text is the dictation
#[tokio::test]
async fn stopping_the_recording_feeds_the_unsent_tail_then_the_streams_final_text_is_the_dictation() {
    let (session, stream, _, _) = streaming_session(FakeStream::new(false));
    stream.open().await;
    let mut recording = speech(300);
    recording.extend_from_slice(&speech(500));
    session.push(&recording[..4_800]);
    stream.drain().await;
    let rec_len = recording.len();
    let sess = Arc::clone(&session);
    let result = tokio::spawn(async move { sess.finish(recording, None).await });
    settle().await;
    assert_eq!(*stream.fed.lock().unwrap(), vec![4_800, rec_len - 4_800]);
    stream.drain().await;
    settle().await;
    assert!(stream.finalizing());
    stream.finalize(" Hello world. ").await;
    assert_eq!(result.await.unwrap(), Ok(Some("Hello world.".to_owned())));
    assert_eq!(stream.cancels(), 0);
}

/// ts: the stream is decoded in batch instead when it failed, saw other audio, or heard nothing in speech
#[tokio::test]
async fn the_stream_is_decoded_in_batch_instead_when_it_failed_saw_other_audio_or_heard_nothing_in_speech() {
    let (failed_sess, failed_stream, _, failures) = streaming_session(FakeStream::new(false));
    failed_stream.open().await;
    failed_sess.push(&speech(200));
    failed_stream.fail_feed("worker crashed").await;
    assert_eq!(failures.lock().unwrap().first().map(String::as_str), Some("worker crashed"));
    assert_eq!(failed_sess.finish(speech(200), None).await, Ok(None));

    let (mis_sess, mis_stream, _, _) = streaming_session(FakeStream::new(false));
    mis_stream.open().await;
    mis_sess.push(&speech(200));
    mis_stream.drain().await;
    let mut other = speech(400);
    other[10] = 1;
    assert_eq!(mis_sess.finish(other, None).await, Ok(None));
    assert_eq!(mis_stream.cancels(), 1);

    let (empty_sess, empty_stream, _, _) = streaming_session(FakeStream::new(false));
    empty_stream.open().await;
    let spoken = speech(1_000);
    empty_sess.push(&spoken);
    empty_stream.drain().await;
    let es = Arc::clone(&empty_sess);
    let result = tokio::spawn(async move { es.finish(spoken, None).await });
    settle().await;
    empty_stream.finalize("").await;
    assert_eq!(result.await.unwrap(), Ok(None));

    let (unopened_sess, _, _, _) = streaming_session(FakeStream::new(true));
    settle().await;
    assert_eq!(unopened_sess.finish(speech(200), None).await, Ok(None));
}

/// ts: silence that finalizes empty is an empty dictation, not a batch retry
#[tokio::test]
async fn silence_that_finalizes_empty_is_an_empty_dictation_not_a_batch_retry() {
    let (session, stream, _, _) = streaming_session(FakeStream::new(false));
    stream.open().await;
    let quiet = silence(1_000);
    session.push(&quiet);
    stream.drain().await;
    let sess = Arc::clone(&session);
    let result = tokio::spawn(async move { sess.finish(quiet, None).await });
    settle().await;
    stream.finalize("").await;
    assert_eq!(result.await.unwrap(), Ok(Some(String::new())));
}

/// ts: cancelling the final transcription cancels the stream and is never retried in batch
#[tokio::test]
async fn cancelling_the_final_transcription_cancels_the_stream_and_is_never_retried_in_batch() {
    let (session, stream, _, _) = streaming_session(FakeStream::new(false));
    stream.open().await;
    let recording = speech(400);
    session.push(&recording);
    stream.drain().await;
    let controller = AbortController::new();
    let batches = Arc::new(AtomicUsize::new(0));
    let b = Arc::clone(&batches);
    let sig = controller.signal();
    let result = tokio::spawn(async move {
        finish_stream_or_batch(
            Some(session),
            recording,
            Arc::new(move || {
                b.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok("batch".to_owned()) })
            }),
            Some(sig),
            None,
        )
        .await
    });
    settle().await;
    controller.abort();
    assert_eq!(result.await.unwrap(), Err(()));
    assert_eq!(stream.cancels(), 1);
    assert_eq!(batches.load(Ordering::SeqCst), 0);
}

/// ts: a stream with no result falls back to one batch decode of the whole recording
#[tokio::test]
async fn a_stream_with_no_result_falls_back_to_one_batch_decode_of_the_whole_recording() {
    let (session, stream, _, _) = streaming_session(FakeStream::new(false));
    stream.open().await;
    let recording = speech(400);
    session.push(&recording);
    stream.drain().await;
    let fallbacks = Arc::new(AtomicUsize::new(0));
    let fb = Arc::clone(&fallbacks);
    let rec = recording.clone();
    let result = tokio::spawn(async move {
        finish_stream_or_batch(
            Some(session),
            rec,
            Arc::new(|| Box::pin(async { Ok("from batch".to_owned()) })),
            None,
            Some(Arc::new(move || {
                fb.fetch_add(1, Ordering::SeqCst);
            })),
        )
        .await
    });
    settle().await;
    stream.fail_finalize("hang").await;
    assert_eq!(result.await.unwrap(), Ok("from batch".to_owned()));
    assert_eq!(fallbacks.load(Ordering::SeqCst), 1);
    assert_eq!(
        finish_stream_or_batch(
            None,
            recording,
            Arc::new(|| Box::pin(async { Ok("no stream".to_owned()) })),
            None,
            None,
        )
        .await,
        Ok("no stream".to_owned())
    );
}

/// ts: speech detection ignores steady noise and finds words above it
#[test]
fn speech_detection_ignores_steady_noise_and_finds_words_above_it() {
    assert!(!contains_speech(&silence(2_000)));
    let hum: Vec<i16> = (0..RATE * 2).map(|i| (800.0 * (i as f64 / 5.0).sin()).round() as i16).collect();
    assert!(!contains_speech(&hum));
    let mut with_speech = silence(1_000);
    with_speech.extend_from_slice(&speech(500));
    with_speech.extend_from_slice(&silence(500));
    assert!(contains_speech(&with_speech));
    let mut too_short = silence(1_000);
    too_short.extend_from_slice(&speech(100));
    assert!(!contains_speech(&too_short));
}

fn streaming_manager() -> (LivePreviewManager, Arc<Mutex<Vec<Arc<FakeStream>>>>, Arc<Mutex<Vec<ScheduledCallback>>>) {
    let streams = Arc::new(Mutex::new(Vec::<Arc<FakeStream>>::new()));
    let idle = Arc::new(Mutex::new(Vec::<ScheduledCallback>::new()));
    let ids = Arc::new(AtomicUsize::new(0));
    let s = Arc::clone(&streams);
    let id_c = Arc::clone(&idle);
    let manager = LivePreviewManager::new(LivePreviewManagerDeps {
        supports_live_preview: Arc::new(|m| m == "parakeet-v3-metal"),
        decode: Arc::new(|_, _| Box::pin(async { Ok("preview".to_owned()) })),
        supports_streaming: Some(Arc::new(|m| m == "parakeet-unified-en-0.6b")),
        open_stream: Some(Arc::new(move |_| {
            let stream = FakeStream::new(false);
            s.lock().unwrap().push(Arc::clone(&stream));
            stream
        })),
        new_id: Arc::new(move || format!("live-{}", ids.fetch_add(1, Ordering::SeqCst) + 1)),
        warn: None,
        schedule: Arc::new(move |cb, ms| {
            if ms == STREAM_IDLE_MS {
                id_c.lock().unwrap().push(cb);
            }
            Arc::new(|| {})
        }),
        now: Arc::new(|| 0.0),
    });
    (manager, streams, idle)
}

/// ts: a streaming model gets a stream that its document's final transcription takes over
#[tokio::test]
async fn a_streaming_model_gets_a_stream_that_its_documents_final_transcription_takes_over() {
    let (manager, streams, _) = streaming_manager();
    let mine = TrackedOwner::new(1);
    let dyn_mine: Arc<dyn LivePreviewOwner> = mine.clone();
    let other: Arc<dyn LivePreviewOwner> = TrackedOwner::new(2);
    let started = manager.start(&dyn_mine, "parakeet-unified-en-0.6b").unwrap();
    assert_eq!(started, LivePreviewStart { session_id: "live-1".into(), streaming: true });
    let s0 = Arc::clone(&streams.lock().unwrap()[0]);
    s0.open().await;
    manager.push(&dyn_mine, &started.session_id, &speech(200));
    s0.answer(LiveTranscriptSnapshot { committed: "".into(), tentative: "hi".into() }).await;
    assert_eq!(
        *mine.sent.lock().unwrap(),
        vec![("live-1".to_owned(), LiveTranscriptSnapshot { committed: "".into(), tentative: "hi".into() })]
    );

    assert!(manager.take_stream(&other, "parakeet-unified-en-0.6b").is_none());
    assert!(manager.take_stream(&dyn_mine, "parakeet-v3-metal").is_none());
    assert_eq!(manager.size(), 0);
    assert_eq!(s0.cancels(), 1);

    let again = manager.start(&dyn_mine, "parakeet-unified-en-0.6b").unwrap();
    let taken = manager.take_stream(&dyn_mine, "parakeet-unified-en-0.6b");
    assert!(taken.is_some());
    assert_eq!(manager.size(), 0);
    mine.invalidate();
    let s1 = Arc::clone(&streams.lock().unwrap()[1]);
    assert_eq!(s1.cancels(), 0);
    assert!(again.streaming);
}

/// ts: an abandoned stream is cancelled after a quiet period, so its model lease ends
#[tokio::test]
async fn an_abandoned_stream_is_cancelled_after_a_quiet_period_so_its_model_lease_ends() {
    let (manager, streams, idle) = streaming_manager();
    let owner: Arc<dyn LivePreviewOwner> = TrackedOwner::new(1);
    manager.start(&owner, "parakeet-unified-en-0.6b");
    assert_eq!(idle.lock().unwrap().len(), 1);
    let cb = idle.lock().unwrap().remove(0);
    cb();
    assert_eq!(manager.size(), 0);
    assert_eq!(streams.lock().unwrap()[0].cancels(), 1);
}

/// ts: taking a stream from a document with a re-decode preview stops the preview
#[test]
fn taking_a_stream_from_a_document_with_a_re_decode_preview_stops_the_preview() {
    let (manager, _, _) = streaming_manager();
    let mine: Arc<dyn LivePreviewOwner> = TrackedOwner::new(1);
    assert_eq!(
        manager.start(&mine, "parakeet-v3-metal"),
        Some(LivePreviewStart { session_id: "live-1".into(), streaming: false })
    );
    assert!(manager.take_stream(&mine, "parakeet-v3-metal").is_none());
    assert_eq!(manager.size(), 0);
}
