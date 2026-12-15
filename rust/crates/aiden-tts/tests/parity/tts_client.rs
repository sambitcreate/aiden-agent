//! port-of: renderer/lib/tts-client.test.ts

use aiden_tts::{
    ReadAloudController, TtsAudioReadResult, TtsClientApi, TtsClientPlayer, TtsErrorCode, TtsJobKind, TtsJobPhase,
    TtsJobSnapshot, TtsLatestSourceProjection, TtsSafeError, TtsServiceEvent, TtsServiceStatus,
    TtsSourceIneligibilityReason, TtsSourceRef, TtsStartRequest, TtsWireAudioMime, default_tts_settings,
};
use pretty_assertions::assert_eq;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

fn sample_source() -> TtsSourceRef {
    TtsSourceRef { chat_id: "chat".into(), message_id: "message".into(), source_revision: "body-revision".into() }
}

fn sample_job() -> TtsJobSnapshot {
    TtsJobSnapshot {
        job_id: "job".into(),
        chat_id: Some("chat".into()),
        kind: TtsJobKind::ReadAloud,
        phase: TtsJobPhase::Buffering,
        total_segments: 3,
        ready_segments: 1,
        omissions: Vec::new(),
        error: None,
    }
}

fn sample_audio() -> TtsAudioReadResult {
    TtsAudioReadResult {
        bytes: vec![1, 2],
        mime_type: TtsWireAudioMime::AudioWav,
        sample_rate: 24_000,
        channels: 1,
        segment_bytes: 2,
        next_offset: 2,
        complete: true,
    }
}

struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self { open: Mutex::new(false), cv: Condvar::new() })
    }
    fn wait(&self) {
        let mut g = self.open.lock().unwrap();
        while !*g {
            g = self.cv.wait(g).unwrap();
        }
    }
    fn release(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

struct FakePlayer {
    is_playing: AtomicBool,
    segments_played: AtomicUsize,
    scheduled: Mutex<Vec<usize>>,
    stopped: AtomicBool,
    paused: AtomicBool,
    decode_gate: Mutex<Option<Arc<Gate>>>,
    ended: Arc<dyn Fn(usize) + Send + Sync>,
}

impl FakePlayer {
    fn new(ended: Arc<dyn Fn(usize) + Send + Sync>) -> Arc<Self> {
        Arc::new(Self {
            is_playing: AtomicBool::new(false),
            segments_played: AtomicUsize::new(0),
            scheduled: Mutex::new(Vec::new()),
            stopped: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            decode_gate: Mutex::new(None),
            ended,
        })
    }

    fn end(&self, index: usize) {
        self.segments_played.store(index + 1, Ordering::SeqCst);
        let sched_len = self.scheduled.lock().unwrap().len();
        self.is_playing.store(!self.paused.load(Ordering::SeqCst) && sched_len > index + 1, Ordering::SeqCst);
        (self.ended)(index);
    }

    fn scheduled(&self) -> Vec<usize> {
        self.scheduled.lock().unwrap().clone()
    }
}

impl TtsClientPlayer for FakePlayer {
    fn prime(&self) -> Result<(), String> {
        assert!(!self.stopped.load(Ordering::SeqCst));
        Ok(())
    }
    fn play_segment(&self, index: usize, _bytes: &[u8]) -> Result<(), String> {
        let gate = self.decode_gate.lock().unwrap().clone();
        if let Some(g) = gate {
            g.wait();
        }
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.scheduled.lock().unwrap().push(index);
        self.is_playing.store(!self.paused.load(Ordering::SeqCst), Ordering::SeqCst);
        Ok(())
    }
    fn pause(&self) -> Result<(), String> {
        self.paused.store(true, Ordering::SeqCst);
        self.is_playing.store(false, Ordering::SeqCst);
        Ok(())
    }
    fn resume(&self) -> Result<(), String> {
        self.paused.store(false, Ordering::SeqCst);
        let playing = self.scheduled.lock().unwrap().len() > self.segments_played.load(Ordering::SeqCst);
        self.is_playing.store(playing, Ordering::SeqCst);
        Ok(())
    }
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.is_playing.store(false, Ordering::SeqCst);
    }
    fn is_playing(&self) -> bool {
        self.is_playing.load(Ordering::SeqCst)
    }
    fn segments_played(&self) -> usize {
        self.segments_played.load(Ordering::SeqCst)
    }
}

struct FakeApi {
    reads: Mutex<Vec<usize>>,
    stops: AtomicUsize,
    status_fn: Mutex<Arc<dyn Fn(Option<&str>) -> TtsServiceStatus + Send + Sync>>,
    start_fn: Mutex<Arc<dyn Fn(&TtsStartRequest) -> Result<TtsJobSnapshot, TtsSafeError> + Send + Sync>>,
    read_fn: Mutex<Arc<dyn Fn(usize) -> Option<TtsAudioReadResult> + Send + Sync>>,
}

impl FakeApi {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            reads: Mutex::new(Vec::new()),
            stops: AtomicUsize::new(0),
            status_fn: Mutex::new(Arc::new(|chat_id| {
                let mut settings = default_tts_settings();
                settings.enabled = true;
                let mut src = sample_source();
                if let Some(cid) = chat_id {
                    src.chat_id = cid.to_owned();
                }
                TtsServiceStatus {
                    settings,
                    settings_revision: "rev".into(),
                    credential_ready: true,
                    credential_source_label: "Saved key".into(),
                    synthesis_ready: true,
                    latest_source: TtsLatestSourceProjection {
                        source: Some(src),
                        reason: TtsSourceIneligibilityReason::Ok,
                    },
                    job: None,
                }
            })),
            start_fn: Mutex::new(Arc::new(|_| Ok(sample_job()))),
            read_fn: Mutex::new(Arc::new(|_| Some(sample_audio()))),
        })
    }

    fn reads(&self) -> Vec<usize> {
        self.reads.lock().unwrap().clone()
    }

    fn stops(&self) -> usize {
        self.stops.load(Ordering::SeqCst)
    }
}

impl TtsClientApi for FakeApi {
    fn status(&self, chat_id: Option<&str>) -> Result<TtsServiceStatus, String> {
        let f = self.status_fn.lock().unwrap().clone();
        Ok(f(chat_id))
    }
    fn start(&self, request: &TtsStartRequest) -> Result<Result<TtsJobSnapshot, TtsSafeError>, String> {
        let f = self.start_fn.lock().unwrap().clone();
        Ok(f(request))
    }
    fn preview(&self) -> Result<Result<TtsJobSnapshot, TtsSafeError>, String> {
        let mut j = sample_job();
        j.kind = TtsJobKind::Preview;
        j.chat_id = None;
        j.total_segments = 1;
        j.ready_segments = 1;
        j.phase = TtsJobPhase::Completed;
        Ok(Ok(j))
    }
    fn read_audio(
        &self,
        _job_id: &str,
        segment: usize,
        _offset: usize,
        _max_bytes: usize,
    ) -> Result<Option<TtsAudioReadResult>, String> {
        self.reads.lock().unwrap().push(segment);
        let f = self.read_fn.lock().unwrap().clone();
        Ok(f(segment))
    }
    fn pause(&self) -> Result<Option<TtsJobSnapshot>, String> {
        Ok(None)
    }
    fn resume(&self) -> Result<Option<TtsJobSnapshot>, String> {
        Ok(None)
    }
    fn stop(&self) -> Result<(), String> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct Harness {
    controller: Arc<ReadAloudController>,
    api: Arc<FakeApi>,
    players: Arc<Mutex<Vec<Arc<FakePlayer>>>>,
}

fn harness() -> Harness {
    let api = FakeApi::new();
    let players = Arc::new(Mutex::new(Vec::new()));
    let players_cb = Arc::clone(&players);
    let controller = ReadAloudController::new(
        Arc::clone(&api) as Arc<dyn TtsClientApi>,
        Arc::new(move |ended| {
            let p = FakePlayer::new(ended);
            players_cb.lock().unwrap().push(Arc::clone(&p));
            p
        }),
    );
    controller.activate(Some("chat"));
    Harness { controller, api, players }
}

/// ts: coalesced events drain in order without duplicate reads and bound decoded audio
#[test]
fn coalesced_events_drain_in_order_without_duplicate_reads_and_bound_decoded_audio() {
    let h = harness();
    let gate = Gate::new();
    let gate_read = Arc::clone(&gate);
    *h.api.read_fn.lock().unwrap() = Arc::new(move |index| {
        if index == 0 {
            gate_read.wait();
        }
        Some(sample_audio())
    });

    let ctrl_bg = Arc::clone(&h.controller);
    let handle = std::thread::spawn(move || {
        ctrl_bg.start(sample_source());
    });
    std::thread::park_timeout(std::time::Duration::from_millis(20));

    let mut snap2 = sample_job();
    snap2.ready_segments = 2;
    h.controller.handle_event(TtsServiceEvent::Job { snapshot: snap2 });

    let mut snap3 = sample_job();
    snap3.ready_segments = 3;
    snap3.phase = TtsJobPhase::Completed;
    h.controller.handle_event(TtsServiceEvent::Job { snapshot: snap3 });

    assert_eq!(h.api.reads(), vec![0]);
    gate.release();
    handle.join().unwrap();

    let p0 = Arc::clone(&h.players.lock().unwrap()[0]);
    assert_eq!(p0.scheduled(), vec![0, 1]);
    assert_eq!(h.api.reads(), vec![0, 1]);
    assert_eq!(h.controller.head().playing, true);

    p0.end(0);
    assert_eq!(h.api.reads(), vec![0, 1, 2]);
    p0.end(1);
    p0.end(2);
    assert_eq!(h.controller.head().playing, false);
    assert_eq!(h.controller.head().busy, false);
}

/// ts: stop fences an outstanding read and restart creates a fresh player
#[test]
fn stop_fences_an_outstanding_read_and_restart_creates_a_fresh_player() {
    let h = harness();
    let gate = Gate::new();
    let gate_read = Arc::clone(&gate);
    *h.api.read_fn.lock().unwrap() = Arc::new(move |_| {
        gate_read.wait();
        Some(sample_audio())
    });

    let ctrl_bg = Arc::clone(&h.controller);
    let handle = std::thread::spawn(move || {
        ctrl_bg.start(sample_source());
    });
    std::thread::park_timeout(std::time::Duration::from_millis(20));
    h.controller.stop();
    gate.release();
    handle.join().unwrap();

    assert_eq!(h.players.lock().unwrap()[0].scheduled(), Vec::<usize>::new());
    assert_eq!(h.controller.head().job, None);

    *h.api.read_fn.lock().unwrap() = Arc::new(|_| Some(sample_audio()));
    h.controller.start(sample_source());
    assert_eq!(h.players.lock().unwrap().len(), 2);
    assert_eq!(h.players.lock().unwrap()[1].scheduled(), vec![0]);
}

/// ts: stop fences delayed start acknowledgements and old decode completions
#[test]
fn stop_fences_delayed_start_acknowledgements_and_old_decode_completions() {
    let h = harness();
    let ack_gate = Gate::new();
    let ack_for_start = Arc::clone(&ack_gate);
    *h.api.start_fn.lock().unwrap() = Arc::new(move |_| {
        ack_for_start.wait();
        Ok(sample_job())
    });

    let ctrl_bg = Arc::clone(&h.controller);
    let handle = std::thread::spawn(move || {
        ctrl_bg.start(sample_source());
    });
    std::thread::park_timeout(std::time::Duration::from_millis(20));
    h.controller.stop();
    ack_gate.release();
    handle.join().unwrap();

    assert_eq!(h.controller.head().job, None);
    assert_eq!(h.api.reads(), Vec::<usize>::new());

    *h.api.start_fn.lock().unwrap() = Arc::new(|_| Ok(sample_job()));
    let decode_gate = Gate::new();
    let decode_for_player = Arc::clone(&decode_gate);
    let players = Arc::new(Mutex::new(Vec::new()));
    let players_cb = Arc::clone(&players);
    let ctrl2 = ReadAloudController::new(
        Arc::clone(&h.api) as Arc<dyn TtsClientApi>,
        Arc::new(move |ended| {
            let p = FakePlayer::new(ended);
            *p.decode_gate.lock().unwrap() = Some(Arc::clone(&decode_for_player));
            players_cb.lock().unwrap().push(Arc::clone(&p));
            p
        }),
    );
    ctrl2.activate(Some("chat"));
    let ctrl2_bg = Arc::clone(&ctrl2);
    let handle2 = std::thread::spawn(move || {
        ctrl2_bg.start(sample_source());
    });
    std::thread::park_timeout(std::time::Duration::from_millis(20));
    ctrl2.stop();
    decode_gate.release();
    handle2.join().unwrap();

    assert_eq!(players.lock().unwrap()[0].scheduled(), Vec::<usize>::new());
    assert_eq!(ctrl2.head().playing, false);
}

/// ts: early completion events are buffered until the exact start acknowledgement
#[test]
fn early_completion_events_are_buffered_until_the_exact_start_acknowledgement() {
    let h = harness();
    let ctrl_for_start = Arc::clone(&h.controller);
    *h.api.start_fn.lock().unwrap() = Arc::new(move |_| {
        let mut completed = sample_job();
        completed.ready_segments = 2;
        completed.total_segments = 2;
        completed.phase = TtsJobPhase::Completed;
        ctrl_for_start.handle_event(TtsServiceEvent::Job { snapshot: completed });

        let mut generating = sample_job();
        generating.ready_segments = 0;
        generating.phase = TtsJobPhase::Generating;
        Ok(generating)
    });

    h.controller.start(sample_source());
    assert_eq!(h.players.lock().unwrap()[0].scheduled(), vec![0, 1]);
    assert_eq!(h.controller.head().job.unwrap().phase, TtsJobPhase::Completed);
}

/// ts: another surface's jobs and status never cause unsolicited playback
#[test]
fn another_surfaces_jobs_and_status_never_cause_unsolicited_playback() {
    let h = harness();
    h.controller.handle_event(TtsServiceEvent::Job { snapshot: sample_job() });
    assert_eq!(h.api.reads(), Vec::<usize>::new());

    h.controller.preview();
    assert_eq!(h.controller.head().job.unwrap().kind, TtsJobKind::Preview);

    let mut other = sample_job();
    other.job_id = "other".into();
    other.phase = TtsJobPhase::Cancelled;
    h.controller.handle_event(TtsServiceEvent::Job { snapshot: other });
    h.controller.refresh_status(None);
    assert_eq!(h.controller.head().job.unwrap().kind, TtsJobKind::Preview);
    assert_eq!(h.controller.head().playing, true);
}

/// ts: pause works after generation completion and resume never regenerates
#[test]
fn pause_works_after_generation_completion_and_resume_never_regenerates() {
    let h = harness();
    h.controller.preview();
    h.controller.pause();
    assert_eq!(h.controller.head().paused, true);
    assert_eq!(h.controller.head().playing, false);
    h.controller.resume();
    assert_eq!(h.controller.head().paused, false);
    assert_eq!(h.controller.head().playing, true);
    assert_eq!(h.players.lock().unwrap().len(), 1);
    assert_eq!(h.api.reads(), vec![0]);
}

/// ts: invalid or non-progressing continuation fails visibly instead of looping
#[test]
fn invalid_or_non_progressing_continuation_fails_visibly_instead_of_looping() {
    let bad_cases = vec![
        None,
        Some(TtsAudioReadResult { bytes: vec![], next_offset: 0, complete: false, ..sample_audio() }),
        Some(TtsAudioReadResult { next_offset: 1, ..sample_audio() }),
        Some(TtsAudioReadResult { complete: false, ..sample_audio() }),
    ];

    for bad in bad_cases {
        let h = harness();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = Arc::clone(&calls);
        *h.api.read_fn.lock().unwrap() = Arc::new(move |_| {
            calls_cb.fetch_add(1, Ordering::SeqCst);
            bad.clone()
        });
        h.controller.start(sample_source());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(h.controller.head().error.unwrap().code, TtsErrorCode::PlaybackUnavailable);
        assert_eq!(h.players.lock().unwrap()[0].scheduled(), Vec::<usize>::new());
    }
}

/// ts: latest status wins and retains its chat on status notifications
#[test]
fn latest_status_wins_and_retains_its_chat_on_status_notifications() {
    let h = harness();
    let old_gate = Gate::new();
    let old_gate_cb = Arc::clone(&old_gate);
    *h.api.status_fn.lock().unwrap() = Arc::new(move |chat_id| {
        if chat_id == Some("old") {
            old_gate_cb.wait();
        }
        let mut settings = default_tts_settings();
        settings.enabled = true;
        let mut src = sample_source();
        if let Some(cid) = chat_id {
            src.chat_id = cid.to_owned();
        }
        TtsServiceStatus {
            settings,
            settings_revision: "rev".into(),
            credential_ready: true,
            credential_source_label: "Saved key".into(),
            synthesis_ready: true,
            latest_source: TtsLatestSourceProjection { source: Some(src), reason: TtsSourceIneligibilityReason::Ok },
            job: None,
        }
    });

    let ctrl_old = Arc::clone(&h.controller);
    let old_handle = std::thread::spawn(move || {
        ctrl_old.refresh_status(Some("old"));
    });
    std::thread::park_timeout(std::time::Duration::from_millis(20));

    h.controller.refresh_status(Some("new"));
    old_gate.release();
    old_handle.join().unwrap();

    assert_eq!(h.controller.head().latest_source.unwrap().source.unwrap().chat_id, "new");
    h.controller.handle_event(TtsServiceEvent::Status);
    assert_eq!(h.controller.head().latest_source.unwrap().source.unwrap().chat_id, "new");
}

/// ts: dispose fences reads and an effect reactivation can start again
#[test]
fn dispose_fences_reads_and_an_effect_reactivation_can_start_again() {
    let h = harness();
    h.controller.start(sample_source());
    h.controller.dispose();
    h.controller.activate(Some("different-chat"));
    h.controller.preview();
    assert_eq!(h.players.lock().unwrap()[0].stopped.load(Ordering::SeqCst), true);
    assert_eq!(h.controller.head().playing, true);
    assert_eq!(h.api.stops(), 1);
}

/// ts: a retained completed soundbite replays from segment zero with a fresh player
#[test]
fn a_retained_completed_soundbite_replays_from_segment_zero_with_a_fresh_player() {
    let h = harness();
    *h.api.start_fn.lock().unwrap() = Arc::new(|_| {
        let mut j = sample_job();
        j.phase = TtsJobPhase::Completed;
        j.total_segments = 1;
        j.ready_segments = 1;
        Ok(j)
    });

    h.controller.start(sample_source());
    assert_eq!(h.api.stops(), 0);
    let p0 = Arc::clone(&h.players.lock().unwrap()[0]);
    p0.end(0);
    assert_eq!(h.controller.head().playing, false);
    assert_eq!(h.api.stops(), 1);

    let mut done = sample_job();
    done.phase = TtsJobPhase::Completed;
    done.total_segments = 1;
    done.ready_segments = 1;
    h.controller.handle_event(TtsServiceEvent::Job { snapshot: done });
    assert_eq!(h.api.stops(), 1);

    h.controller.start(sample_source());
    assert_eq!(h.players.lock().unwrap().len(), 2);
    assert_eq!(h.api.reads(), vec![0, 0]);
    assert_eq!(h.players.lock().unwrap()[1].scheduled(), vec![0]);
    assert_eq!(h.controller.head().job.unwrap().job_id, "job");
    assert_eq!(h.controller.head().playing, true);
}

/// ts: a cancelled surface does not adopt another playback of the same retained job
#[test]
fn a_cancelled_surface_does_not_adopt_another_playback_of_the_same_retained_job() {
    let h = harness();
    h.controller.start(sample_source());
    let mut cancelled = sample_job();
    cancelled.phase = TtsJobPhase::Cancelled;
    h.controller.handle_event(TtsServiceEvent::Job { snapshot: cancelled });
    let mut completed = sample_job();
    completed.phase = TtsJobPhase::Completed;
    completed.ready_segments = 3;
    h.controller.handle_event(TtsServiceEvent::Job { snapshot: completed });
    assert_eq!(h.controller.head().busy, false);
    assert_eq!(h.controller.head().playing, false);
    assert_eq!(h.controller.head().job.unwrap().phase, TtsJobPhase::Cancelled);
    assert_eq!(h.players.lock().unwrap().len(), 1);
}
