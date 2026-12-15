//! port-of: main/services/tts/service.test.ts

use aiden_tts::{
    AidenRemoteTtsService, RemoteTtsAuthority, TTS_LIMITS, TtsClock, TtsConfigPort, TtsCredentialDeps, TtsErrorCode,
    TtsInteractionBody, TtsJobKind, TtsJobPhase, TtsJobSnapshot, TtsOwner, TtsProviderPort, TtsSafeError,
    TtsSelectedVoice, TtsService, TtsServiceDeps, TtsServiceEvent, TtsSettingsPatch, TtsSettingsSnapshot,
    TtsSettingsV1, TtsSourceDeps, TtsSourceRef, TtsStartError, TtsStartRequest, TtsStoredChat, TtsStoredMessage,
    TtsSynthesisUsage, TtsSynthesizedAudio, TtsUnarySynthesisResult, TtsUsageReport, TtsUsageStatus, TtsVoiceKind,
    TtsWireAudioMime, TtsWireError, classify_tts_provider_error, compute_tts_source_revision, default_tts_settings,
};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

fn wav_bytes() -> Vec<u8> {
    let mut header = vec![0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&36u32.to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&1u16.to_le_bytes());
    header[24..28].copy_from_slice(&24_000u32.to_le_bytes());
    header[28..32].copy_from_slice(&(24_000u32 * 2).to_le_bytes());
    header[32..34].copy_from_slice(&2u16.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&0u32.to_le_bytes());
    header
}

fn default_result() -> TtsUnarySynthesisResult {
    TtsUnarySynthesisResult {
        audio: TtsSynthesizedAudio {
            bytes: wav_bytes(),
            mime_type: TtsWireAudioMime::AudioWav,
            sample_rate: 24_000,
            channels: 1,
        },
        usage: TtsSynthesisUsage { input_tokens: Some(4), output_tokens: Some(480) },
    }
}

struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
    waiting: AtomicUsize,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self { open: Mutex::new(false), cv: Condvar::new(), waiting: AtomicUsize::new(0) })
    }
    fn wait(&self) {
        self.waiting.fetch_add(1, Ordering::SeqCst);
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

struct FakeTimer {
    id: u64,
    at: u64,
    cb: Option<Box<dyn FnOnce() + Send + 'static>>,
}

struct FakeClock {
    now_ms: Mutex<u64>,
    next_id: AtomicU64,
    timers: Mutex<Vec<FakeTimer>>,
}

impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self { now_ms: Mutex::new(0), next_id: AtomicU64::new(1), timers: Mutex::new(Vec::new()) })
    }

    fn advance(&self, ms: u64) {
        let target = *self.now_ms.lock().unwrap() + ms;
        loop {
            let due = {
                let mut timers = self.timers.lock().unwrap();
                let pos = timers.iter().position(|t| t.at <= target);
                pos.map(|idx| timers.remove(idx))
            };
            let Some(mut timer) = due else {
                break;
            };
            *self.now_ms.lock().unwrap() = timer.at;
            if let Some(cb) = timer.cb.take() {
                cb();
            }
        }
        *self.now_ms.lock().unwrap() = target;
    }
}

impl TtsClock for FakeClock {
    fn now_ms(&self) -> u64 {
        *self.now_ms.lock().unwrap()
    }
    fn set_timeout(&self, delay_ms: u64, callback: Box<dyn FnOnce() + Send + 'static>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let at = *self.now_ms.lock().unwrap() + delay_ms;
        self.timers.lock().unwrap().push(FakeTimer { id, at, cb: Some(callback) });
        id
    }
    fn clear_timeout(&self, handle: u64) {
        self.timers.lock().unwrap().retain(|t| t.id != handle);
    }
}

type SynthHook = Box<
    dyn Fn(&str, &TtsInteractionBody, &Arc<AtomicBool>) -> Result<TtsUnarySynthesisResult, TtsWireError> + Send + Sync,
>;

struct FlexProvider {
    calls: Mutex<Vec<(TtsInteractionBody, String)>>,
    hook: Mutex<Option<Arc<SynthHook>>>,
}

impl FlexProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self { calls: Mutex::new(Vec::new()), hook: Mutex::new(None) })
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn set_hook(
        &self,
        f: impl Fn(&str, &TtsInteractionBody, &Arc<AtomicBool>) -> Result<TtsUnarySynthesisResult, TtsWireError>
        + Send
        + Sync
        + 'static,
    ) {
        *self.hook.lock().unwrap() = Some(Arc::new(Box::new(f)));
    }

    fn clear_hook(&self) {
        *self.hook.lock().unwrap() = None;
    }
}

impl TtsProviderPort for FlexProvider {
    fn synthesize(
        &self,
        api_key: &str,
        body: &TtsInteractionBody,
        abort: &Arc<AtomicBool>,
    ) -> Result<TtsUnarySynthesisResult, TtsWireError> {
        self.calls.lock().unwrap().push((body.clone(), api_key.to_owned()));
        let hook = self.hook.lock().unwrap().clone();
        if let Some(f) = hook { f(api_key, body, abort) } else { Ok(default_result()) }
    }
}

struct SharedConfig {
    settings: Mutex<TtsSettingsV1>,
    revision: Mutex<String>,
    get_gate: Mutex<Option<Arc<Gate>>>,
}

impl TtsConfigPort for SharedConfig {
    fn get_tts_settings(&self) -> TtsSettingsSnapshot {
        let gate = self.get_gate.lock().unwrap().clone();
        if let Some(g) = gate {
            g.wait();
        }
        TtsSettingsSnapshot {
            settings: self.settings.lock().unwrap().clone(),
            revision: self.revision.lock().unwrap().clone(),
        }
    }

    fn update_tts_settings(
        &self,
        patch: &TtsSettingsPatch,
        _is_current: &dyn Fn() -> bool,
    ) -> Result<TtsSettingsSnapshot, String> {
        let mut s = self.settings.lock().unwrap();
        *s = patch.apply_to(&s);
        let mut r = self.revision.lock().unwrap();
        *r = "tts-rev-2".to_owned();
        Ok(TtsSettingsSnapshot { settings: s.clone(), revision: r.clone() })
    }
}

struct SharedCreds {
    google_key: Mutex<Option<String>>,
    key_gate: Mutex<Option<Arc<Gate>>>,
}

impl TtsCredentialDeps for SharedCreds {
    fn get_google_key(&self) -> Result<Option<String>, String> {
        let gate = self.key_gate.lock().unwrap().clone();
        if let Some(g) = gate {
            g.wait();
        }
        Ok(self.google_key.lock().unwrap().clone())
    }
    fn get_dedicated_key(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
}

struct SharedSource {
    chat: Mutex<Option<TtsStoredChat>>,
    busy: AtomicBool,
}

impl TtsSourceDeps for SharedSource {
    fn get_chat(&self, chat_id: &str) -> Option<TtsStoredChat> {
        if chat_id != "chat-1" {
            return None;
        }
        self.chat.lock().unwrap().clone()
    }
    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
}

pub(crate) struct Harness {
    pub(crate) service: Arc<TtsService>,
    provider: Arc<FlexProvider>,
    config: Arc<SharedConfig>,
    creds: Arc<SharedCreds>,
    source: Arc<SharedSource>,
    events: Arc<Mutex<Vec<TtsServiceEvent>>>,
    usage: Arc<Mutex<Vec<TtsUsageReport>>>,
    analytics: Arc<Mutex<Vec<(String, String, String)>>>,
    clock: Arc<FakeClock>,
}

impl Harness {
    pub(crate) fn new(enabled: bool) -> Self {
        let mut settings = default_tts_settings();
        settings.enabled = enabled;
        let config = Arc::new(SharedConfig {
            settings: Mutex::new(settings),
            revision: Mutex::new("tts-rev-1".into()),
            get_gate: Mutex::new(None),
        });
        let creds = Arc::new(SharedCreds {
            google_key: Mutex::new(Some("test-google-key".into())),
            key_gate: Mutex::new(None),
        });
        let source = Arc::new(SharedSource {
            chat: Mutex::new(Some(TtsStoredChat {
                messages: vec![
                    TtsStoredMessage::user("u1", "Question"),
                    TtsStoredMessage::assistant("a1", "Answer one. Answer two."),
                ],
            })),
            busy: AtomicBool::new(false),
        });
        let provider = FlexProvider::new();
        let events = Arc::new(Mutex::new(Vec::new()));
        let usage = Arc::new(Mutex::new(Vec::new()));
        let analytics = Arc::new(Mutex::new(Vec::new()));
        let clock = FakeClock::new();

        let events_cb = Arc::clone(&events);
        let usage_cb = Arc::clone(&usage);
        let analytics_cb = Arc::clone(&analytics);

        let service = TtsService::new(TtsServiceDeps {
            config: Arc::clone(&config) as Arc<dyn TtsConfigPort>,
            credentials: Arc::clone(&creds) as Arc<dyn TtsCredentialDeps>,
            source: Arc::clone(&source) as Arc<dyn TtsSourceDeps>,
            provider: Arc::clone(&provider) as Arc<dyn TtsProviderPort>,
            emit: Arc::new(move |ev, _| {
                events_cb.lock().unwrap().push(ev);
            }),
            record_usage: Some(Arc::new(move |rep| {
                usage_cb.lock().unwrap().push(rep);
            })),
            record_analytics: Some(Arc::new(move |ev, mode, engine| {
                analytics_cb.lock().unwrap().push((ev.to_owned(), mode.to_owned(), engine.to_owned()));
            })),
            clock: Arc::clone(&clock) as Arc<dyn TtsClock>,
        });

        Self { service, provider, config, creds, source, events, usage, analytics, clock }
    }

    pub(crate) fn owner(&self) -> Arc<TtsOwner> {
        TtsOwner::desktop("doc-1")
    }

    fn source_ref(&self) -> TtsSourceRef {
        let chat = self.source.chat.lock().unwrap().clone().unwrap();
        let msg = chat.messages.iter().find(|m| m.id == "a1").unwrap();
        TtsSourceRef {
            chat_id: "chat-1".into(),
            message_id: "a1".into(),
            source_revision: compute_tts_source_revision("chat-1", "a1", &msg.content, false, 1),
        }
    }

    pub(crate) fn start_request(&self) -> TtsStartRequest {
        TtsStartRequest {
            request_id: "req-1".into(),
            source: self.source_ref(),
            settings_revision: self.config.revision.lock().unwrap().clone(),
        }
    }

    pub(crate) fn two_segments(&self) {
        let content = format!("{}\n\n{}", "word ".repeat(300), "more ".repeat(300));
        self.source.chat.lock().unwrap().as_mut().unwrap().messages[1].content = content;
    }

    fn last_job(&self) -> Option<TtsJobSnapshot> {
        self.events.lock().unwrap().iter().rev().find_map(|ev| match ev {
            TtsServiceEvent::Job { snapshot } => Some(snapshot.clone()),
            TtsServiceEvent::Status => None,
        })
    }

    pub(crate) fn wait_for_phase(&self, target: TtsJobPhase) {
        for _ in 0..4_000 {
            if self.last_job().is_some_and(|j| j.phase == target) {
                return;
            }
            std::thread::park_timeout(Duration::from_millis(5));
        }
        panic!("timed out waiting for phase {target:?}, last={:?}", self.last_job());
    }

    fn wait_for_calls(&self, count: usize) {
        for _ in 0..4_000 {
            if self.provider.call_count() >= count {
                return;
            }
            std::thread::park_timeout(Duration::from_millis(5));
        }
        panic!("timed out waiting for {count} provider calls, got {}", self.provider.call_count());
    }
}

struct TestRemoteAuth {
    device_id: String,
    chat_id: String,
    current: AtomicBool,
    permitted: AtomicBool,
}

impl TestRemoteAuth {
    fn new(device_id: &str, chat_id: &str) -> Arc<Self> {
        Arc::new(Self {
            device_id: device_id.to_owned(),
            chat_id: chat_id.to_owned(),
            current: AtomicBool::new(true),
            permitted: AtomicBool::new(true),
        })
    }
}

impl RemoteTtsAuthority for TestRemoteAuth {
    fn device_id(&self) -> &str {
        &self.device_id
    }
    fn chat_id(&self) -> &str {
        &self.chat_id
    }
    fn current(&self) -> bool {
        self.current.load(Ordering::SeqCst)
    }
    fn authorize(&self) -> Result<(), String> {
        if self.permitted.load(Ordering::SeqCst) { Ok(()) } else { Err("Access revoked".into()) }
    }
}

/// ts: status projects settings, readiness, and the latest source safely
#[test]
fn status_projects_settings_readiness_and_the_latest_source_safely() {
    let h = Harness::new(true);
    let status = h.service.status(&h.owner(), Some("chat-1"));
    assert_eq!(status.settings.enabled, true);
    assert_eq!(status.credential_ready, true);
    assert_eq!(status.credential_source_label, "Saved Google key");
    assert_eq!(status.synthesis_ready, true);
    assert_eq!(status.latest_source.source.unwrap().message_id, "a1");
    assert_eq!(status.job, None);
}

/// ts: start synthesizes one segment per provider call and completes
#[test]
fn start_synthesizes_one_segment_per_provider_call_and_completes() {
    let h = Harness::new(true);
    let snapshot = h.service.start(&h.owner(), &h.start_request()).unwrap();
    assert!(matches!(snapshot.phase, TtsJobPhase::Preparing | TtsJobPhase::Generating));
    assert!(snapshot.total_segments >= 1);
    h.wait_for_phase(TtsJobPhase::Completed);
    let final_snap = h.last_job().unwrap();
    assert_eq!(final_snap.phase, TtsJobPhase::Completed);
    assert_eq!(final_snap.ready_segments, final_snap.total_segments);
    assert_eq!(h.provider.call_count(), final_snap.total_segments);
    let calls = h.provider.calls.lock().unwrap();
    assert_eq!(calls[0].0.model, aiden_tts::TtsModelId::Gemini38FlashTts);
    assert_eq!(calls[0].0.store, false);
    let usage = h.usage.lock().unwrap();
    assert_eq!(usage.len(), final_snap.total_segments);
    assert_eq!(usage[0].input_tokens, Some(4));
    assert_eq!(usage[0].output_tokens, Some(480));
    assert_eq!(usage[0].kind, TtsJobKind::ReadAloud);
}

/// ts: disabled settings fail closed with setup_required before any provider call
#[test]
fn disabled_settings_fail_closed_with_setup_required_before_any_provider_call() {
    let h = Harness::new(false);
    let err = h.service.start(&h.owner(), &h.start_request()).unwrap_err();
    assert_eq!(err.safe.code, TtsErrorCode::SetupRequired);
    assert_eq!(h.provider.call_count(), 0);
}

/// ts: a busy chat rejects start without a provider call
#[test]
fn a_busy_chat_rejects_start_without_a_provider_call() {
    let h = Harness::new(true);
    h.source.busy.store(true, Ordering::SeqCst);
    let err = h.service.start(&h.owner(), &h.start_request()).unwrap_err();
    assert_eq!(err.safe.code, TtsErrorCode::SourceChanged);
    assert_eq!(h.provider.call_count(), 0);
}

/// ts: starting a second job cancels the first exactly once
#[test]
fn starting_a_second_job_cancels_the_first_exactly_once() {
    let h = Harness::new(true);
    let gate = Gate::new();
    let gate_cb = Arc::clone(&gate);
    h.provider.set_hook(move |_, _, _| {
        gate_cb.wait();
        Ok(default_result())
    });
    let owner = h.owner();
    let first = h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_calls(1);

    h.provider.clear_hook();
    h.source.chat.lock().unwrap().as_mut().unwrap().messages[1].content = "A different response.".into();
    let mut req2 = h.start_request();
    req2.request_id = "req-2".into();
    let second = h.service.start(&owner, &req2).unwrap();
    gate.release();
    assert_ne!(first.job_id, second.job_id);
    h.wait_for_phase(TtsJobPhase::Completed);

    let first_phases: Vec<TtsJobPhase> = h
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|ev| match ev {
            TtsServiceEvent::Job { snapshot } if snapshot.job_id == first.job_id => Some(snapshot.phase),
            _ => None,
        })
        .collect();
    assert_eq!(*first_phases.last().unwrap(), TtsJobPhase::Cancelled);
    assert_eq!(first_phases.iter().filter(|&&p| p == TtsJobPhase::Cancelled).count(), 1);
}

/// ts: stop is idempotent and late provider results cannot resurrect a job
#[test]
fn stop_is_idempotent_and_late_provider_results_cannot_resurrect_a_job() {
    let h = Harness::new(true);
    let gate = Gate::new();
    let gate_cb = Arc::clone(&gate);
    h.provider.set_hook(move |_, _, _| {
        gate_cb.wait();
        Ok(default_result())
    });
    let owner = h.owner();
    let snapshot = h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_calls(1);
    h.service.stop(&owner);
    h.service.stop(&owner);
    h.service.stop(&owner);
    gate.release();
    std::thread::park_timeout(Duration::from_millis(20));

    let cancelled_count = h
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|ev| {
            matches!(
                ev,
                TtsServiceEvent::Job { snapshot } if snapshot.phase == TtsJobPhase::Cancelled
            )
        })
        .count();
    assert_eq!(cancelled_count, 1);
    assert_eq!(h.service.read_audio(&owner, &snapshot.job_id, 0, 0, 1024), None);
}

/// ts: provider failures map to safe errors and keep the completed prefix
#[test]
fn provider_failures_map_to_safe_errors_and_keep_the_completed_prefix() {
    let h = Harness::new(true);
    h.two_segments();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_cb = Arc::clone(&calls);
    h.provider.set_hook(move |_, _, _| {
        if calls_cb.fetch_add(1, Ordering::SeqCst) == 1 {
            Err(classify_tts_provider_error("Request failed with status 503"))
        } else {
            Ok(default_result())
        }
    });
    let owner = h.owner();
    let started = h.service.start(&owner, &h.start_request()).unwrap();
    assert_eq!(started.total_segments, 2);
    h.wait_for_phase(TtsJobPhase::Failed);

    let final_snap = h.last_job().unwrap();
    assert_eq!(final_snap.phase, TtsJobPhase::Failed);
    let err = final_snap.error.unwrap();
    assert_eq!(err.code, TtsErrorCode::ProviderUnavailable);
    assert_eq!(err.retryable, true);
    assert_eq!(err.generation_may_have_been_billed, true);
    assert!(h.service.read_audio(&owner, &started.job_id, 0, 0, 1024).is_some());
}

/// ts: audio reads are owner-scoped and bounded
#[test]
fn audio_reads_are_owner_scoped_and_bounded() {
    let h = Harness::new(true);
    let owner = h.owner();
    let other = TtsOwner::desktop("doc-2");
    let snapshot = h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);

    let first = h.service.read_audio(&owner, &snapshot.job_id, 0, 0, 1024).unwrap();
    assert!(!first.bytes.is_empty());
    assert_eq!(first.complete, true);
    let cont = h.service.read_audio(&owner, &snapshot.job_id, 0, first.next_offset, 1024).unwrap();
    assert_eq!(cont.bytes.len(), 0);
    assert_eq!(cont.complete, true);
    assert_eq!(h.service.read_audio(&other, &snapshot.job_id, 0, 0, 1024), None);
}

/// ts: pause halts dispatch and resume finishes the remaining segments
#[test]
fn pause_halts_dispatch_and_resume_finishes_the_remaining_segments() {
    let h = Harness::new(true);
    h.two_segments();
    let gate = Gate::new();
    let gate_cb = Arc::clone(&gate);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_cb = Arc::clone(&calls);
    h.provider.set_hook(move |_, _, _| {
        if calls_cb.fetch_add(1, Ordering::SeqCst) == 0 {
            gate_cb.wait();
        }
        Ok(default_result())
    });

    let owner = h.owner();
    h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_calls(1);
    h.service.pause(&owner);
    gate.release();
    std::thread::park_timeout(Duration::from_millis(30));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    h.service.resume(&owner);
    h.wait_for_phase(TtsJobPhase::Completed);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

/// ts: resuming after the final segment finished while paused keeps the soundbite replayable
#[test]
fn resuming_after_the_final_segment_finished_while_paused_keeps_the_soundbite_replayable() {
    let h = Harness::new(true);
    let gate = Gate::new();
    let gate_cb = Arc::clone(&gate);
    h.provider.set_hook(move |_, _, _| {
        gate_cb.wait();
        Ok(default_result())
    });

    let owner = h.owner();
    let first = h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_calls(1);
    h.service.pause(&owner);
    gate.release();
    // Wait until segment 0 is stored in ready_segments
    for _ in 0..100 {
        if h.service.job_status(&owner, &first.job_id).is_some_and(|j| j.ready_segments == 1) {
            break;
        }
        std::thread::park_timeout(Duration::from_millis(5));
    }
    assert_eq!(h.service.resume(&owner).unwrap().phase, TtsJobPhase::Completed);
    std::thread::park_timeout(Duration::from_millis(20));

    h.service.stop(&owner);
    assert!(h.service.read_audio(&owner, &first.job_id, 0, 0, 1024).is_some());
    let mut replay_req = h.start_request();
    replay_req.request_id = "replay-after-resume".into();
    let replayed = h.service.start(&owner, &replay_req).unwrap();
    assert_eq!(replayed.job_id, first.job_id);
    assert_eq!(replayed.phase, TtsJobPhase::Completed);
    assert_eq!(h.usage.lock().unwrap().len(), 1);
}

/// ts: settings updates use compare-and-set and reject stale revisions
#[test]
fn settings_updates_use_compare_and_set_and_reject_stale_revisions() {
    let h = Harness::new(false);
    let owner = h.owner();
    let rev = h.config.revision.lock().unwrap().clone();
    h.service.update_settings(&owner, &rev, &json!({ "enabled": true })).unwrap();
    assert_eq!(h.config.settings.lock().unwrap().enabled, true);
    let err = h.service.update_settings(&owner, "stale-revision", &json!({ "enabled": false })).unwrap_err();
    assert!(err.contains("changed elsewhere"));
    assert_eq!(h.config.settings.lock().unwrap().enabled, true);
}

/// ts: a hung provider request fails the job after the per-segment timeout
#[test]
fn a_hung_provider_request_fails_the_job_after_the_per_segment_timeout() {
    let h = Harness::new(true);
    let gate = Gate::new();
    let gate_cb = Arc::clone(&gate);
    h.provider.set_hook(move |_, _, _| {
        gate_cb.wait();
        Ok(default_result())
    });
    let owner = h.owner();
    h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_calls(1);
    std::thread::park_timeout(Duration::from_millis(15));
    h.clock.advance(TTS_LIMITS.request_timeout_ms + 10);
    h.wait_for_phase(TtsJobPhase::Failed);
    let final_snap = h.last_job().unwrap();
    assert_eq!(final_snap.phase, TtsJobPhase::Failed);
    let err = final_snap.error.unwrap();
    assert_eq!(err.code, TtsErrorCode::Network);
    assert_eq!(err.retryable, true);
    gate.release();
}

/// ts: audio overflow with unread segments fails visibly instead of dropping
#[test]
fn audio_overflow_with_unread_segments_fails_visibly_instead_of_dropping() {
    let h = Harness::new(true);
    let content = (0..5).map(|i| format!("P{i} {}", "word ".repeat(300))).collect::<Vec<_>>().join("\n\n");
    h.source.chat.lock().unwrap().as_mut().unwrap().messages[1].content = content;
    h.provider.set_hook(|_, _, _| {
        let mut r = default_result();
        r.audio.bytes = vec![0u8; 7 * 1024 * 1024];
        Ok(r)
    });
    let owner = h.owner();
    let started = h.service.start(&owner, &h.start_request()).unwrap();
    assert_eq!(started.total_segments, 5);
    h.wait_for_phase(TtsJobPhase::Failed);
    let final_snap = h.last_job().unwrap();
    assert_eq!(final_snap.phase, TtsJobPhase::Failed);
    let err = final_snap.error.unwrap();
    assert_eq!(err.code, TtsErrorCode::AudioBufferLimit);
    assert!(err.message.contains("retention limit"));
}

/// ts: cache clear stops jobs and wipes retained audio
#[test]
fn cache_clear_stops_jobs_and_wipes_retained_audio() {
    let h = Harness::new(true);
    let owner = h.owner();
    let snapshot = h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    h.service.clear_cache(&owner);
    assert_eq!(h.service.read_audio(&owner, &snapshot.job_id, 0, 0, 1024), None);
}

/// ts: stop and replacement fence starts still waiting on settings
#[test]
fn stop_and_replacement_fence_starts_still_waiting_on_settings() {
    let h = Harness::new(true);
    let gate = Gate::new();
    *h.config.get_gate.lock().unwrap() = Some(Arc::clone(&gate));

    let owner = h.owner();
    let req = h.start_request();
    let svc_bg = Arc::clone(&h.service);
    let owner_bg = Arc::clone(&owner);
    let handle = std::thread::spawn(move || svc_bg.start(&owner_bg, &req));
    std::thread::park_timeout(Duration::from_millis(20));

    h.service.stop(&owner);
    gate.release();
    let err = handle.join().unwrap().unwrap_err();
    assert_eq!(err.safe.code, TtsErrorCode::OwnerInvalidated);
    assert_eq!(h.provider.call_count(), 0);

    let gate2 = Gate::new();
    *h.config.get_gate.lock().unwrap() = Some(Arc::clone(&gate2));
    let mut older_req = h.start_request();
    older_req.request_id = "older".into();
    let svc_bg2 = Arc::clone(&h.service);
    let owner_bg2 = Arc::clone(&owner);
    let older_handle = std::thread::spawn(move || svc_bg2.start(&owner_bg2, &older_req));
    std::thread::park_timeout(Duration::from_millis(20));

    *h.config.get_gate.lock().unwrap() = None;
    let mut new_req = h.start_request();
    new_req.request_id = "new".into();
    let newer = h.service.start(&owner, &new_req).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    gate2.release();
    assert!(older_handle.join().unwrap().is_err());
    assert_eq!(h.last_job().unwrap().job_id, newer.job_id);
    assert_eq!(h.provider.call_count(), 1);
}

/// ts: source changes halt dispatch before the next segment
#[test]
fn source_changes_halt_dispatch_before_the_next_segment() {
    for change in ["busy", "edited", "deleted", "newer"] {
        let h = Harness::new(true);
        h.two_segments();
        let gate = Gate::new();
        let gate_cb = Arc::clone(&gate);
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = Arc::clone(&calls);
        h.provider.set_hook(move |_, _, _| {
            calls_cb.fetch_add(1, Ordering::SeqCst);
            gate_cb.wait();
            Ok(default_result())
        });
        let owner = h.owner();
        h.service.start(&owner, &h.start_request()).unwrap();
        h.wait_for_calls(1);
        match change {
            "busy" => h.source.busy.store(true, Ordering::SeqCst),
            "edited" => {
                h.source.chat.lock().unwrap().as_mut().unwrap().messages[1].content = "edited".into();
            }
            "deleted" => *h.source.chat.lock().unwrap() = None,
            "newer" => {
                h.source
                    .chat
                    .lock()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .messages
                    .push(TtsStoredMessage::assistant("a2", "newer"));
            }
            _ => unreachable!(),
        }
        gate.release();
        h.wait_for_phase(TtsJobPhase::Failed);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "{change}");
        assert_eq!(h.last_job().unwrap().error.unwrap().code, TtsErrorCode::SourceChanged, "{change}");
    }
}

/// ts: owner invalidation revokes pending, paused and completed jobs
#[test]
fn owner_invalidation_revokes_pending_paused_and_completed_jobs() {
    let h = Harness::new(true);
    let owner = h.owner();
    h.two_segments();
    let gate = Gate::new();
    let gate_cb = Arc::clone(&gate);
    h.provider.set_hook(move |_, _, _| {
        gate_cb.wait();
        Ok(default_result())
    });
    let job = h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_calls(1);
    h.service.pause(&owner);
    gate.release();
    std::thread::park_timeout(Duration::from_millis(20));
    owner.invalidate();
    std::thread::park_timeout(Duration::from_millis(20));
    assert_eq!(h.last_job().unwrap().phase, TtsJobPhase::Cancelled);
    assert_eq!(h.service.retained_audio_bytes(), 0);
    assert_eq!(h.service.read_audio(&owner, &job.job_id, 0, 0, 1024), None);
    assert_eq!(owner.listener_count(), 0);

    let completed = Harness::new(true);
    let comp_owner = completed.owner();
    completed.service.start(&comp_owner, &completed.start_request()).unwrap();
    completed.wait_for_phase(TtsJobPhase::Completed);
    comp_owner.invalidate();
    assert_eq!(completed.service.retained_audio_bytes(), 0);
    assert_eq!(completed.last_job().unwrap().phase, TtsJobPhase::Cancelled);

    let pending = Harness::new(true);
    let pend_owner = pending.owner();
    let key_gate = Gate::new();
    *pending.creds.key_gate.lock().unwrap() = Some(Arc::clone(&key_gate));
    let svc_bg = Arc::clone(&pending.service);
    let owner_bg = Arc::clone(&pend_owner);
    let req = pending.start_request();
    let handle = std::thread::spawn(move || svc_bg.start(&owner_bg, &req));
    std::thread::park_timeout(Duration::from_millis(20));
    pend_owner.invalidate();
    key_gate.release();
    assert!(handle.join().unwrap().is_err());
    assert_eq!(pending.provider.call_count(), 0);
}

/// ts: a timeout fails immediately and ignores a provider that resolves after abort
#[test]
fn a_timeout_fails_immediately_and_ignores_a_provider_that_resolves_after_abort() {
    let h = Harness::new(true);
    let gate = Gate::new();
    let gate_cb = Arc::clone(&gate);
    h.provider.set_hook(move |_, _, _| {
        gate_cb.wait();
        Ok(default_result())
    });
    let owner = h.owner();
    h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_calls(1);
    std::thread::park_timeout(Duration::from_millis(15));
    h.clock.advance(TTS_LIMITS.request_timeout_ms);
    assert_eq!(h.last_job().unwrap().phase, TtsJobPhase::Failed);
    let event_count = h.events.lock().unwrap().len();
    gate.release();
    std::thread::park_timeout(Duration::from_millis(20));
    assert_eq!(h.events.lock().unwrap().len(), event_count);
    assert_eq!(h.service.retained_audio_bytes(), 0);
}

/// ts: a paused job has an idle expiry, not a request lifetime
#[test]
fn a_paused_job_has_an_idle_expiry_not_a_request_lifetime() {
    let h = Harness::new(true);
    h.two_segments();
    let gate = Gate::new();
    let gate_cb = Arc::clone(&gate);
    h.provider.set_hook(move |_, _, _| {
        gate_cb.wait();
        Ok(default_result())
    });
    let owner = h.owner();
    h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_calls(1);
    h.service.pause(&owner);
    gate.release();
    std::thread::park_timeout(Duration::from_millis(20));
    h.clock.advance(TTS_LIMITS.request_timeout_ms * 2);
    assert_eq!(h.last_job().unwrap().phase, TtsJobPhase::Paused);
    h.clock.advance(TTS_LIMITS.paused_job_expiry_ms);
    assert_eq!(h.last_job().unwrap().phase, TtsJobPhase::Cancelled);
    assert_eq!(h.service.retained_audio_bytes(), 0);
}

/// ts: concurrent settings patches compare revisions inside the serialized mutation
#[test]
fn concurrent_settings_patches_compare_revisions_inside_the_serialized_mutation() {
    let h = Harness::new(true);
    let rev = h.config.revision.lock().unwrap().clone();
    let svc1 = Arc::clone(&h.service);
    let svc2 = Arc::clone(&h.service);
    let o1 = h.owner();
    let o2 = h.owner();
    let r1 = rev.clone();
    let r2 = rev;
    let t1 = std::thread::spawn(move || svc1.update_settings(&o1, &r1, &json!({ "enabled": false })));
    let t2 = std::thread::spawn(move || {
        svc2.update_settings(&o2, &r2, &json!({ "delivery": { "preset": "calm", "note": "" } }))
    });
    let res1 = t1.join().unwrap();
    let res2 = t2.join().unwrap();
    assert_eq!(res1.is_ok() ^ res2.is_ok(), true);
}

/// ts: start rejects stale settings and unregistered voices without generation
#[test]
fn start_rejects_stale_settings_and_unregistered_voices_without_generation() {
    let h = Harness::new(true);
    let owner = h.owner();
    let mut stale = h.start_request();
    stale.settings_revision = "stale".into();
    assert!(h.service.start(&owner, &stale).is_err());

    h.config.settings.lock().unwrap().selected_voice =
        Some(TtsSelectedVoice { kind: TtsVoiceKind::Replicated, local_voice_id: "unregistered".into() });
    let mut voice_req = h.start_request();
    voice_req.request_id = "voice-test".into();
    let err = h.service.start(&owner, &voice_req).unwrap_err();
    assert_eq!(err.safe.code, TtsErrorCode::VoiceUnavailable);
    assert_eq!(h.provider.call_count(), 0);
}

/// ts: Stop retains completed audio and new Play IDs reuse the same soundbite
#[test]
fn stop_retains_completed_audio_and_new_play_ids_reuse_the_same_soundbite() {
    let h = Harness::new(true);
    let owner = h.owner();
    for i in 0..5 {
        let mut req = h.start_request();
        req.request_id = format!("request-{i}");
        let job = h.service.start(&owner, &req).unwrap();
        h.wait_for_phase(TtsJobPhase::Completed);
        assert!(h.service.retained_audio_bytes() > 0);
        h.service.stop(&owner);
        assert_eq!(h.service.retained_audio_bytes(), wav_bytes().len());
        assert!(h.service.read_audio(&owner, &job.job_id, 0, 0, 1024).is_some());
        assert_eq!(h.provider.call_count(), 1);
        assert_eq!(h.usage.lock().unwrap().len(), 1);
    }
}

/// ts: duplicate start IDs do not regenerate, even after Stop
#[test]
fn duplicate_start_ids_do_not_regenerate_even_after_stop() {
    let h = Harness::new(true);
    let owner = h.owner();
    let req = h.start_request();
    // `Promise.all`: both deliveries are in flight while the first is still preflighting.
    let gate = Gate::new();
    *h.config.get_gate.lock().unwrap() = Some(Arc::clone(&gate));
    let deliver = || {
        let (svc, owner, req) = (Arc::clone(&h.service), Arc::clone(&owner), req.clone());
        std::thread::spawn(move || svc.start(&owner, &req))
    };
    let (first, duplicate) = (deliver(), deliver());
    std::thread::park_timeout(Duration::from_millis(20));
    gate.release();
    let (first, duplicate) = (first.join().unwrap().unwrap(), duplicate.join().unwrap().unwrap());
    *h.config.get_gate.lock().unwrap() = None;
    h.wait_for_phase(TtsJobPhase::Completed);
    assert_eq!(first.job_id, duplicate.job_id);
    assert_eq!(h.provider.call_count(), 1);
    h.service.stop(&owner);
    let retried = h.service.start(&owner, &req).unwrap();
    assert_eq!(retried.phase, TtsJobPhase::Completed);
    assert_eq!(h.provider.call_count(), 1);

    let mut diff = req;
    diff.settings_revision = "other".into();
    assert!(h.service.start(&owner, &diff).is_err());
}

/// ts: replay is byte-identical and independent of settings revision counters
#[test]
fn replay_is_byte_identical_and_independent_of_settings_revision_counters() {
    let h = Harness::new(true);
    let owner = h.owner();
    let first = h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    let original = h.service.read_audio(&owner, &first.job_id, 0, 0, 1024).unwrap();
    *h.config.revision.lock().unwrap() = "new-revision-same-settings".into();
    let mut replay_req = h.start_request();
    replay_req.request_id = "replay".into();
    let replayed = h.service.start(&owner, &replay_req).unwrap();
    assert_eq!(replayed.job_id, first.job_id);
    assert_eq!(replayed.phase, TtsJobPhase::Completed);
    assert_eq!(h.service.read_audio(&owner, &replayed.job_id, 0, 0, 1024).unwrap(), original);
    assert_eq!(h.provider.call_count(), 1);
}

/// ts: cache clear does not turn Play into another billable generation
#[test]
fn cache_clear_does_not_turn_play_into_another_billable_generation() {
    let h = Harness::new(true);
    let owner = h.owner();
    h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    h.service.clear_cache(&owner);
    let mut req2 = h.start_request();
    req2.request_id = "again".into();
    let err = h.service.start(&owner, &req2).unwrap_err();
    assert_eq!(err.safe.code, TtsErrorCode::PlaybackUnavailable);
    assert_eq!(h.provider.call_count(), 1);
}

/// ts: cancelled or possibly billed failed soundbites never regenerate with a fresh request ID
#[test]
fn cancelled_or_possibly_billed_failed_soundbites_never_regenerate_with_a_fresh_request_id() {
    for failure in [false, true] {
        let h = Harness::new(true);
        let gate = Gate::new();
        let gate_cb = Arc::clone(&gate);
        h.provider.set_hook(move |_, _, _| {
            if failure {
                Err(classify_tts_provider_error("HTTP 503"))
            } else {
                gate_cb.wait();
                Ok(default_result())
            }
        });
        let owner = h.owner();
        h.service.start(&owner, &h.start_request()).unwrap();
        h.wait_for_calls(1);
        if failure {
            h.wait_for_phase(TtsJobPhase::Failed);
        }
        h.service.stop(&owner);
        gate.release();
        let mut req2 = h.start_request();
        req2.request_id = "another".into();
        let err = h.service.start(&owner, &req2).unwrap_err();
        assert_eq!(err.safe.code, TtsErrorCode::PlaybackUnavailable);
        assert_eq!(h.provider.call_count(), 1);
    }
}

/// ts: Preview replays completed audio and Stop from another owner cannot cancel a job
#[test]
fn preview_replays_completed_audio_and_stop_from_another_owner_cannot_cancel_a_job() {
    let h = Harness::new(true);
    let owner = h.owner();
    let first = h.service.start_preview(&owner).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    h.service.stop(&TtsOwner::desktop("different-owner"));
    assert_eq!(h.service.status(&owner, None).job.unwrap().job_id, first.job_id);
    let again = h.service.start_preview(&owner).unwrap();
    assert_eq!(again.job_id, first.job_id);
    assert_eq!(again.phase, TtsJobPhase::Completed);
    assert_eq!(h.provider.call_count(), 1);
}

/// ts: eviction drops an entire inactive soundbite and keeps a non-billable tombstone
#[test]
fn eviction_drops_an_entire_inactive_soundbite_and_keeps_a_non_billable_tombstone() {
    let h = Harness::new(true);
    h.provider.set_hook(|_, _, _| {
        let mut r = default_result();
        r.audio.bytes = vec![0u8; TTS_LIMITS.segment_audio_max_bytes];
        Ok(r)
    });
    let owner = h.owner();
    let first = h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    let original_text = h.source.chat.lock().unwrap().as_ref().unwrap().messages[1].content.clone();
    for i in 0..4 {
        h.source.chat.lock().unwrap().as_mut().unwrap().messages[1].content = format!("Response number {i}");
        let mut req = h.start_request();
        req.request_id = format!("new-{i}");
        h.service.start(&owner, &req).unwrap();
        h.wait_for_calls(i + 2);
        // Wait for completion
        for _ in 0..4_000 {
            if h.last_job().is_some_and(|j| j.job_id != first.job_id && j.phase == TtsJobPhase::Completed) {
                break;
            }
            std::thread::park_timeout(Duration::from_millis(5));
        }
    }
    assert_eq!(h.service.retained_audio_bytes(), TTS_LIMITS.session_audio_max_bytes);
    assert_eq!(h.service.read_audio(&owner, &first.job_id, 0, 0, 64), None);
    h.source.chat.lock().unwrap().as_mut().unwrap().messages[1].content = original_text;
    let mut evicted_req = h.start_request();
    evicted_req.request_id = "evicted".into();
    let err = h.service.start(&owner, &evicted_req).unwrap_err();
    assert_eq!(err.safe.code, TtsErrorCode::PlaybackUnavailable);
    assert_eq!(h.provider.call_count(), 5);
}

/// ts: replacement stops audible completed playback without destroying its replay
#[test]
fn replacement_stops_audible_completed_playback_without_destroying_its_replay() {
    let h = Harness::new(true);
    let owner = h.owner();
    let first = h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    h.service.start_preview(&owner).unwrap();
    h.wait_for_calls(2);
    for _ in 0..100 {
        if h.last_job().is_some_and(|j| j.kind == TtsJobKind::Preview && j.phase == TtsJobPhase::Completed) {
            break;
        }
        std::thread::park_timeout(Duration::from_millis(5));
    }
    let stopped_count = h
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|ev| {
            matches!(
                ev,
                TtsServiceEvent::Job { snapshot }
                    if snapshot.job_id == first.job_id && snapshot.phase == TtsJobPhase::Cancelled
            )
        })
        .count();
    assert_eq!(stopped_count, 1);
    assert!(h.service.read_audio(&owner, &first.job_id, 0, 0, 1024).is_some());
    let mut replay_req = h.start_request();
    replay_req.request_id = "after-preview".into();
    let replayed = h.service.start(&owner, &replay_req).unwrap();
    assert_eq!(replayed.job_id, first.job_id);
    assert_eq!(replayed.phase, TtsJobPhase::Completed);
    assert_eq!(h.provider.call_count(), 2);
}

/// ts: remote Read Aloud inherits desktop setup and replays only its device/chat audio
#[test]
fn remote_read_aloud_inherits_desktop_setup_and_replays_only_its_device_chat_audio() {
    let h = Harness::new(true);
    let remote = AidenRemoteTtsService::new(Arc::clone(&h.service));
    let auth: Arc<dyn RemoteTtsAuthority> = TestRemoteAuth::new("phone", "chat-1");
    let status = remote.status(Some(&auth)).unwrap();
    assert_eq!(status.ready, true);
    let first = remote.start(&auth, &serde_json::to_value(h.start_request()).unwrap()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    let audio = remote.read(&auth, &first.job_id, 0, 0).unwrap();
    assert!(!audio.bytes_base64.is_empty());

    let other: Arc<dyn RemoteTtsAuthority> = TestRemoteAuth::new("other-phone", "chat-1");
    assert!(remote.read(&other, &first.job_id, 0, 0).unwrap_err().message.contains("unavailable"));

    remote.stop(&auth, &json!({ "requestId": "req-1" })).unwrap();
    let mut replay_req = h.start_request();
    replay_req.request_id = "play-again".into();
    let replay = remote.start(&auth, &serde_json::to_value(&replay_req).unwrap()).unwrap();
    assert_eq!(replay.job_id, first.job_id);
    assert_eq!(h.provider.call_count(), 1);

    remote.revoke_device("phone");
    assert_eq!(h.service.retained_audio_bytes(), 0);
    assert!(remote.read(&auth, &first.job_id, 0, 0).unwrap_err().message.contains("access"));
    remote.close();
}

/// ts: remote stop arriving before start prevents billing and cannot stop a newer intent
#[test]
fn remote_stop_arriving_before_start_prevents_billing_and_cannot_stop_a_newer_intent() {
    let h = Harness::new(true);
    let remote = AidenRemoteTtsService::new(Arc::clone(&h.service));
    let auth: Arc<dyn RemoteTtsAuthority> = TestRemoteAuth::new("phone", "chat-1");
    remote.stop(&auth, &json!({ "requestId": "req-1" })).unwrap();
    assert!(
        remote.start(&auth, &serde_json::to_value(h.start_request()).unwrap()).unwrap_err().message.contains("stopped")
    );
    assert_eq!(h.provider.call_count(), 0);

    let mut req2 = h.start_request();
    req2.request_id = "new-intent".into();
    let job = remote.start(&auth, &serde_json::to_value(&req2).unwrap()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    remote.stop(&auth, &json!({ "requestId": "req-1" })).unwrap();
    assert_eq!(remote.status(Some(&auth)).unwrap().job.unwrap().job_id, job.job_id);

    let mut bad_chat = h.start_request();
    bad_chat.source.chat_id = "other-chat".into();
    assert!(remote.start(&auth, &serde_json::to_value(&bad_chat).unwrap()).unwrap_err().message.contains("match"));
    remote.close();
}

/// ts: remote cannot replace desktop playback; disabling on desktop stops remote audio reads
#[test]
fn remote_cannot_replace_desktop_playback_disabling_on_desktop_stops_remote_audio_reads() {
    let h = Harness::new(true);
    let owner = h.owner();
    h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);

    let remote = AidenRemoteTtsService::new(Arc::clone(&h.service));
    let auth: Arc<dyn RemoteTtsAuthority> = TestRemoteAuth::new("phone", "chat-1");
    assert!(
        remote
            .start(&auth, &serde_json::to_value(h.start_request()).unwrap())
            .unwrap_err()
            .message
            .contains("another device")
    );

    h.service.stop(&owner);
    let mut later = h.start_request();
    later.request_id = "later".into();
    let job = remote.start(&auth, &serde_json::to_value(&later).unwrap()).unwrap();
    h.wait_for_calls(2);
    for _ in 0..100 {
        if remote.status(Some(&auth)).unwrap().job.is_some_and(|j| j.phase == TtsJobPhase::Completed) {
            break;
        }
        std::thread::park_timeout(Duration::from_millis(5));
    }

    let rev = h.config.revision.lock().unwrap().clone();
    h.service.update_settings(&owner, &rev, &json!({ "enabled": false })).unwrap();
    assert_eq!(remote.status(None).unwrap().enabled, false);
    assert!(remote.read(&auth, &job.job_id, 0, 0).unwrap_err().message.contains("Turn on Read Aloud in Aiden Agent"));
    remote.close();
}

/// ts: remote authorization is rechecked between synthesis segments
#[test]
fn remote_authorization_is_rechecked_between_synthesis_segments() {
    let h = Harness::new(true);
    h.two_segments();
    let auth_raw = TestRemoteAuth::new("phone", "chat-1");
    let auth_for_hook = Arc::clone(&auth_raw);
    h.provider.set_hook(move |_, _, _| {
        auth_for_hook.permitted.store(false, Ordering::SeqCst);
        Ok(default_result())
    });
    let remote = AidenRemoteTtsService::new(Arc::clone(&h.service));
    let auth: Arc<dyn RemoteTtsAuthority> = auth_raw;
    remote.start(&auth, &serde_json::to_value(h.start_request()).unwrap()).unwrap();
    // The revoked session is invalidated, which cancels its job and purges its audio.
    h.wait_for_phase(TtsJobPhase::Cancelled);
    assert_eq!(h.provider.call_count(), 1);
    assert_eq!(h.service.retained_audio_bytes(), 0);
    remote.close();
}

/// ts: remote transport suspension preserves replay and source changes fence audio reads
#[test]
fn remote_transport_suspension_preserves_replay_and_source_changes_fence_audio_reads() {
    let h = Harness::new(true);
    let remote = AidenRemoteTtsService::new(Arc::clone(&h.service));
    let auth: Arc<dyn RemoteTtsAuthority> = TestRemoteAuth::new("phone", "chat-1");
    let job = remote.start(&auth, &serde_json::to_value(h.start_request()).unwrap()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);

    remote.suspend();
    assert!(remote.status(Some(&auth)).unwrap_err().message.contains("no longer available"));
    remote.resume();
    let mut replay_req = h.start_request();
    replay_req.request_id = "after-reconnect".into();
    let replay = remote.start(&auth, &serde_json::to_value(&replay_req).unwrap()).unwrap();
    assert_eq!(replay.job_id, job.job_id);
    assert_eq!(h.provider.call_count(), 1);
    assert!(!remote.read(&auth, &job.job_id, 0, 0).unwrap().bytes_base64.is_empty());

    h.source.chat.lock().unwrap().as_mut().unwrap().messages[1].content = "Updated answer".into();
    assert!(remote.read(&auth, &job.job_id, 0, 0).unwrap_err().message.contains("response changed"));
    assert_eq!(h.provider.call_count(), 1);
    remote.close();
}

/// ts: dispatched usage is settled once on failure, timeout and cancellation, including late completion
#[test]
fn dispatched_usage_is_settled_once_on_failure_timeout_and_cancellation_including_late_completion() {
    for action in ["failure", "timeout", "cancel", "owner"] {
        let h = Harness::new(true);
        let gate = Gate::new();
        let gate_cb = Arc::clone(&gate);
        let fail_flag = action == "failure";
        h.provider.set_hook(move |_, _, _| {
            gate_cb.wait();
            if fail_flag { Err(classify_tts_provider_error("network failure")) } else { Ok(default_result()) }
        });
        let owner = h.owner();
        h.service.start(&owner, &h.start_request()).unwrap();
        h.wait_for_calls(1);
        std::thread::park_timeout(Duration::from_millis(15));
        match action {
            "failure" => {
                gate.release();
                h.wait_for_phase(TtsJobPhase::Failed);
            }
            "timeout" => {
                h.clock.advance(TTS_LIMITS.request_timeout_ms + 1);
                h.wait_for_phase(TtsJobPhase::Failed);
            }
            "owner" => {
                owner.invalidate();
                h.wait_for_phase(TtsJobPhase::Cancelled);
            }
            "cancel" => {
                h.service.stop(&owner);
                h.wait_for_phase(TtsJobPhase::Cancelled);
            }
            _ => unreachable!(),
        }
        for _ in 0..4_000 {
            if !h.usage.lock().unwrap().is_empty() {
                break;
            }
            std::thread::park_timeout(Duration::from_millis(5));
        }
        assert_eq!(h.usage.lock().unwrap().len(), 1, "{action} settles before the provider answers");
        gate.release();
        std::thread::park_timeout(Duration::from_millis(20));

        let reports = h.usage.lock().unwrap();
        assert_eq!(reports.len(), 1, "{action}");
        let expected_status =
            if action == "cancel" || action == "owner" { TtsUsageStatus::Cancelled } else { TtsUsageStatus::Failed };
        assert_eq!(reports[0].status, expected_status, "{action}");
        assert_eq!(reports[0].usage_known, false, "{action}");
    }
}

/// ts: remote status does not reserve sessions; idle eviction and revocation never reopen billed intents
#[test]
fn remote_status_does_not_reserve_sessions_idle_eviction_and_revocation_never_reopen_billed_intents() {
    let h = Harness::new(true);
    let now = Arc::new(AtomicU64::new(0));
    let now_cb = Arc::clone(&now);
    let remote =
        AidenRemoteTtsService::with_clock(Arc::clone(&h.service), Arc::new(move || now_cb.load(Ordering::SeqCst)));
    let auth = |i: usize| -> Arc<dyn RemoteTtsAuthority> { TestRemoteAuth::new(&format!("phone-{i}"), "chat-1") };
    let req_json = serde_json::to_value(h.start_request()).unwrap();
    for i in 0..300 {
        remote.status(Some(&auth(i))).unwrap();
    }
    for i in 0..256 {
        let a = auth(i);
        remote.start(&a, &req_json).unwrap();
        h.wait_for_calls(i + 1);
        remote.stop(&a, &json!({ "requestId": "req-1" })).unwrap();
    }
    now.store(120_001, Ordering::SeqCst);
    let a256 = auth(256);
    remote.start(&a256, &req_json).unwrap();
    h.wait_for_calls(257);
    remote.stop(&a256, &json!({ "requestId": "req-1" })).unwrap();
    assert_eq!(h.provider.call_count(), 257);

    let mut fresh = h.start_request();
    fresh.request_id = "fresh-request".into();
    assert!(remote.start(&auth(0), &serde_json::to_value(&fresh).unwrap()).unwrap_err().message.contains("expired"));
    assert!(remote.start(&auth(0), &req_json).unwrap_err().message.contains("stopped"));
    assert_eq!(h.provider.call_count(), 257);

    remote.revoke_device("phone-256");
    let mut revived = h.start_request();
    revived.request_id = "revived".into();
    assert!(remote.start(&auth(256), &serde_json::to_value(&revived).unwrap()).unwrap_err().message.contains("access"));
    remote.start(&auth(257), &req_json).unwrap();
    h.wait_for_calls(258);
    assert_eq!(h.provider.call_count(), 258);
    remote.close();
}

/// ts: provider success is accounted even if local retention fails, while preflight never counts
#[test]
fn provider_success_is_accounted_even_if_local_retention_fails_while_preflight_never_counts() {
    let h = Harness::new(true);
    h.service.set_audio_put_fail_for_test(true);
    h.service.start(&h.owner(), &h.start_request()).unwrap();
    h.wait_for_phase(TtsJobPhase::Failed);
    {
        let reports = h.usage.lock().unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].status, TtsUsageStatus::Completed);
        assert_eq!(reports[0].input_tokens, Some(4));
    }

    let disabled = Harness::new(false);
    assert!(disabled.service.start(&disabled.owner(), &disabled.start_request()).is_err());
    assert_eq!(disabled.usage.lock().unwrap().len(), 0);
}

/// ts: remote preflight rejection stays retryable after session reclamation
#[test]
fn remote_preflight_rejection_stays_retryable_after_session_reclamation() {
    let h = Harness::new(false);
    let now = Arc::new(AtomicU64::new(0));
    let now_cb = Arc::clone(&now);
    let remote =
        AidenRemoteTtsService::with_clock(Arc::clone(&h.service), Arc::new(move || now_cb.load(Ordering::SeqCst)));
    let auth = |i: usize| -> Arc<dyn RemoteTtsAuthority> { TestRemoteAuth::new(&format!("preflight-{i}"), "chat-1") };
    let req_json = serde_json::to_value(h.start_request()).unwrap();
    for i in 0..256 {
        assert!(remote.start(&auth(i), &req_json).unwrap_err().message.contains("not set up"));
    }
    assert_eq!(h.provider.call_count(), 0);
    assert_eq!(h.usage.lock().unwrap().len(), 0);
    now.store(120_001, Ordering::SeqCst);
    assert!(remote.start(&auth(256), &req_json).unwrap_err().message.contains("not set up"));
    h.config.settings.lock().unwrap().enabled = true;
    let mut fixed = h.start_request();
    fixed.request_id = "corrected-setup".into();
    remote.start(&auth(0), &serde_json::to_value(&fixed).unwrap()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    assert_eq!(h.provider.call_count(), 1);
    assert_eq!(h.usage.lock().unwrap().len(), 1);
    remote.close();
}

/// ts: a preflight rejection cannot erase a concurrent accepted source tombstone
#[test]
fn a_preflight_rejection_cannot_erase_a_concurrent_accepted_source_tombstone() {
    for reject_first in [true, false] {
        let h = Harness::new(true);
        let now = Arc::new(AtomicU64::new(0));
        let now_cb = Arc::clone(&now);
        let (reject, preflight_waiting) = (Gate::new(), Gate::new());
        let (release_accepted, accepted_waiting) = (Gate::new(), Gate::new());
        let remote = Arc::new(AidenRemoteTtsService::with_start(
            Arc::clone(&h.service),
            Arc::new(move || now_cb.load(Ordering::SeqCst)),
            {
                let service = Arc::clone(&h.service);
                let (reject, preflight_waiting) = (Arc::clone(&reject), Arc::clone(&preflight_waiting));
                let (release_accepted, accepted_waiting) =
                    (Arc::clone(&release_accepted), Arc::clone(&accepted_waiting));
                Arc::new(move |owner, request| {
                    if request.request_id == "preflight" {
                        preflight_waiting.release();
                        reject.wait();
                        return Err(TtsStartError::new(TtsSafeError::new(
                            TtsErrorCode::SetupRequired,
                            "preflight rejected",
                            false,
                            false,
                        )));
                    }
                    let job = service.start(owner, request);
                    accepted_waiting.release();
                    release_accepted.wait();
                    job
                })
            },
        ));
        let auth =
            |i: usize| -> Arc<dyn RemoteTtsAuthority> { TestRemoteAuth::new(&format!("concurrent-{i}"), "chat-1") };
        let start_in_background = |request: TtsStartRequest| {
            let (remote, authority) = (Arc::clone(&remote), auth(0));
            std::thread::spawn(move || remote.start(&authority, &serde_json::to_value(&request).unwrap()))
        };

        let mut preflight = h.start_request();
        preflight.request_id = "preflight".into();
        let rejected = start_in_background(preflight);
        preflight_waiting.wait();
        let accepted = start_in_background(h.start_request());
        accepted_waiting.wait();
        if reject_first {
            reject.release();
            assert!(rejected.join().unwrap().unwrap_err().message.contains("preflight rejected"));
            release_accepted.release();
            accepted.join().unwrap().unwrap();
        } else {
            release_accepted.release();
            accepted.join().unwrap().unwrap();
            reject.release();
            assert!(rejected.join().unwrap().unwrap_err().message.contains("preflight rejected"));
        }
        h.wait_for_phase(TtsJobPhase::Completed);
        remote.stop(&auth(0), &json!({ "requestId": "req-1" })).unwrap();

        h.config.settings.lock().unwrap().enabled = false;
        let req_json = serde_json::to_value(h.start_request()).unwrap();
        for i in 1..256 {
            assert!(remote.start(&auth(i), &req_json).is_err());
        }
        now.store(120_001, Ordering::SeqCst);
        assert!(remote.start(&auth(256), &req_json).is_err());
        h.config.settings.lock().unwrap().enabled = true;
        let mut after = h.start_request();
        after.request_id = "after-eviction".into();
        let after = remote.start(&auth(0), &serde_json::to_value(&after).unwrap());
        assert!(after.unwrap_err().message.contains("expired"), "reject_first={reject_first}");
        assert_eq!(h.provider.call_count(), 1);
        remote.close();
    }
}

/// ts: uncertain start failures keep their anti-rebilling fence after reclamation
///
/// TS also rejects with a plain `Error`; [`TtsService::start`] can only fail with a
/// [`TtsStartError`], so an unclassified failure carries `generation_may_have_been_billed`.
#[test]
fn uncertain_start_failures_keep_their_anti_rebilling_fence_after_reclamation() {
    let h = Harness::new(true);
    let now = Arc::new(AtomicU64::new(0));
    let now_cb = Arc::clone(&now);
    let service = Arc::clone(&h.service);
    let remote = AidenRemoteTtsService::with_start(
        Arc::clone(&h.service),
        Arc::new(move || now_cb.load(Ordering::SeqCst)),
        Arc::new(move |owner, request| {
            let code = match request.request_id.as_str() {
                "unknown" => TtsErrorCode::PlaybackUnavailable,
                "billed" => TtsErrorCode::Network,
                _ => return service.start(owner, request),
            };
            Err(TtsStartError::new(TtsSafeError::new(code, "possibly billed", false, true)))
        }),
    );
    let auth = |i: usize| -> Arc<dyn RemoteTtsAuthority> { TestRemoteAuth::new(&format!("uncertain-{i}"), "chat-1") };
    for (i, request_id) in ["unknown", "billed"].into_iter().enumerate() {
        let mut request = h.start_request();
        request.request_id = request_id.into();
        assert!(remote.start(&auth(i), &serde_json::to_value(&request).unwrap()).is_err());
    }

    h.config.settings.lock().unwrap().enabled = false;
    let req_json = serde_json::to_value(h.start_request()).unwrap();
    for i in 2..256 {
        assert!(remote.start(&auth(i), &req_json).is_err());
    }
    now.store(120_001, Ordering::SeqCst);
    assert!(remote.start(&auth(256), &req_json).is_err());

    h.config.settings.lock().unwrap().enabled = true;
    for i in [0, 1] {
        let mut request = h.start_request();
        request.request_id = "new-request".into();
        let refused = remote.start(&auth(i), &serde_json::to_value(&request).unwrap());
        assert!(refused.unwrap_err().message.contains("expired"), "device {i}");
    }
    assert_eq!(h.provider.call_count(), 0);
    remote.close();
}

/// ts: starting read aloud counts once, and a refused start counts nothing
#[test]
fn starting_read_aloud_counts_once_and_a_refused_start_counts_nothing() {
    let disabled = Harness::new(false);
    assert!(disabled.service.start(&disabled.owner(), &disabled.start_request()).is_err());
    assert!(disabled.analytics.lock().unwrap().is_empty());

    let h = Harness::new(true);
    h.service.start(&h.owner(), &h.start_request()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    assert_eq!(
        *h.analytics.lock().unwrap(),
        vec![("voice_used".to_owned(), "read_aloud".to_owned(), "cloud".to_owned())]
    );
}

/// Rust only: TS runs starts on one thread. Overlapping starts must leave one live job, and a
/// superseded start must not mark its response as already read.
#[test]
fn overlapping_starts_leave_one_live_job_and_no_poisoned_response() {
    for round in 0..60 {
        let h = Harness::new(true);
        let gate = Gate::new();
        let held = Arc::clone(&gate);
        h.provider.set_hook(move |_, _, _| {
            held.wait();
            Ok(default_result())
        });
        let owner = h.owner();
        let request = h.start_request();
        std::thread::scope(|scope| {
            scope.spawn(|| drop(h.service.start(&owner, &request)));
            scope.spawn(|| drop(h.service.start_preview(&owner)));
        });
        let mut last = std::collections::HashMap::new();
        for event in h.events.lock().unwrap().iter() {
            if let TtsServiceEvent::Job { snapshot } = event {
                last.insert(snapshot.job_id.clone(), snapshot.phase);
            }
        }
        let live = last.values().filter(|phase| **phase != TtsJobPhase::Cancelled).count();
        assert_eq!(live, 1, "round {round}: {last:?}");
        h.service.stop(&owner);
        gate.release();
    }

    // A start cancelled while it waits for the key was never synthesized: Play still works.
    let h = Harness::new(true);
    let owner = h.owner();
    let gate = Gate::new();
    *h.creds.key_gate.lock().unwrap() = Some(Arc::clone(&gate));
    let request = h.start_request();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| h.service.start(&owner, &request));
        while gate.waiting.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        h.service.stop(&owner);
        gate.release();
        assert_eq!(first.join().unwrap().unwrap_err().safe.code, TtsErrorCode::OwnerInvalidated);
    });
    *h.creds.key_gate.lock().unwrap() = None;
    let again = TtsStartRequest { request_id: "req-2".into(), ..h.start_request() };
    h.service.start(&owner, &again).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
}

/// Rust only: a stop that lands at any moment of the worker's loop is final, and frees its audio.
#[test]
fn a_stop_racing_the_worker_is_final_and_frees_its_audio() {
    for round in 0..200u64 {
        let h = Harness::new(true);
        h.two_segments();
        let owner = h.owner();
        let started = h.service.start(&owner, &h.start_request()).unwrap();
        // A different moment of the worker's loop each round.
        for _ in 0..round * 50 {
            std::hint::spin_loop();
        }
        h.service.stop(&owner);
        // The worker holds the service until it has settled whatever it was doing.
        while Arc::strong_count(&h.service) > 1 {
            std::thread::yield_now();
        }
        let last = h.last_job().unwrap();
        assert_eq!((last.job_id.as_str(), last.phase), (started.job_id.as_str(), TtsJobPhase::Cancelled), "{round}");
        // Completed audio stays replayable; a cancelled job keeps none.
        let completed = h.service.job_status(&owner, &started.job_id).is_some();
        assert_eq!(h.service.retained_audio_bytes() > 0, completed, "round {round}");
    }
}
