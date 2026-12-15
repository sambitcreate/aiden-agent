//! TTS application service: main-owned orchestration for read aloud (`main/services/tts/service.ts`).

use crate::audio_store::{StoredTtsAudio, TtsAudioReadResult, TtsAudioStore};
use crate::credentials::{TtsCredentialDeps, TtsCredentialResolution, resolve_tts_credential};
use crate::gemini_wire::{
    TtsInteractionBody, TtsSynthesisUsage, TtsUnarySynthesisResult, TtsVoiceSummary, TtsWireError,
    build_tts_interaction_body, classify_tts_provider_error, tts_starter_prebuilt_voices,
};
use crate::settings::{
    TTS_LIMITS, TTS_PREVIEW_SENTENCE, TtsErrorCode, TtsJobKind, TtsJobPhase, TtsJobSnapshot, TtsModelId, TtsSafeError,
    TtsServiceEvent, TtsSettingsPatch, TtsSettingsV1, TtsSourceRef, TtsStartRequest, parse_tts_settings_patch,
};
use crate::source::{
    TtsLatestSourceProjection, TtsSourceDeps, TtsSourceError, TtsSourceIneligibilityReason, resolve_latest_tts_source,
    revalidate_tts_source,
};
use crate::speech_text::prepare_speech_text;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use uuid::Uuid;

pub const TTS_DEFAULT_PROVIDER_VOICE: &str = "Kore";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsOwnerKind {
    Desktop,
    Remote,
}

type InvalidationCallback = Box<dyn Fn() + Send + Sync>;
type SourceAuthorizer = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

pub struct TtsOwner {
    pub kind: TtsOwnerKind,
    pub document_id: String,
    destroyed: AtomicBool,
    next_listener_id: AtomicU64,
    listeners: Mutex<Vec<(u64, InvalidationCallback)>>,
    authorizer: Option<SourceAuthorizer>,
}

impl std::fmt::Debug for TtsOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TtsOwner")
            .field("kind", &self.kind)
            .field("document_id", &self.document_id)
            .field("destroyed", &self.is_destroyed())
            .finish()
    }
}

impl TtsOwner {
    pub fn desktop(document_id: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            kind: TtsOwnerKind::Desktop,
            document_id: document_id.into(),
            destroyed: AtomicBool::new(false),
            next_listener_id: AtomicU64::new(1),
            listeners: Mutex::new(Vec::new()),
            authorizer: None,
        })
    }

    pub fn remote(document_id: impl Into<String>, authorizer: SourceAuthorizer) -> Arc<Self> {
        Arc::new(Self {
            kind: TtsOwnerKind::Remote,
            document_id: document_id.into(),
            destroyed: AtomicBool::new(false),
            next_listener_id: AtomicU64::new(1),
            listeners: Mutex::new(Vec::new()),
            authorizer: Some(authorizer),
        })
    }

    pub fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    pub fn authorize_source(&self, chat_id: &str) -> Result<(), String> {
        if let Some(auth) = &self.authorizer { auth(chat_id) } else { Ok(()) }
    }

    pub fn on_invalidated(self: &Arc<Self>, cb: impl Fn() + Send + Sync + 'static) -> OwnerRelease {
        if self.is_destroyed() {
            cb();
            return OwnerRelease { owner: None, id: 0 };
        }
        let id = self.next_listener_id.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap_or_else(|e| e.into_inner()).push((id, Box::new(cb)));
        OwnerRelease { owner: Some(Arc::clone(self)), id }
    }

    pub fn invalidate(&self) {
        if self.destroyed.swap(true, Ordering::SeqCst) {
            return;
        }
        let callbacks: Vec<InvalidationCallback> = {
            let mut guard = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain(..).map(|(_, cb)| cb).collect()
        };
        for cb in callbacks {
            cb();
        }
    }

    pub fn listener_count(&self) -> usize {
        self.listeners.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    fn remove_listener(&self, id: u64) {
        if let Ok(mut guard) = self.listeners.lock() {
            guard.retain(|(lid, _)| *lid != id);
        }
    }
}

pub struct OwnerRelease {
    owner: Option<Arc<TtsOwner>>,
    id: u64,
}

impl OwnerRelease {
    pub fn noop() -> Self {
        Self { owner: None, id: 0 }
    }

    pub fn release(&mut self) {
        if let Some(owner) = self.owner.take() {
            owner.remove_listener(self.id);
        }
    }
}

impl Drop for OwnerRelease {
    fn drop(&mut self) {
        self.release();
    }
}

pub trait TtsProviderPort: Send + Sync {
    fn synthesize(
        &self,
        api_key: &str,
        body: &TtsInteractionBody,
        abort: &Arc<AtomicBool>,
    ) -> Result<TtsUnarySynthesisResult, TtsWireError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsSettingsSnapshot {
    pub settings: TtsSettingsV1,
    pub revision: String,
}

pub trait TtsConfigPort: Send + Sync {
    fn get_tts_settings(&self) -> TtsSettingsSnapshot;
    fn update_tts_settings(
        &self,
        patch: &TtsSettingsPatch,
        is_current: &dyn Fn() -> bool,
    ) -> Result<TtsSettingsSnapshot, String>;
}

pub trait TtsClock: Send + Sync {
    fn now_ms(&self) -> u64;
    fn set_timeout(&self, delay_ms: u64, callback: Box<dyn FnOnce() + Send + 'static>) -> u64;
    fn clear_timeout(&self, handle: u64);
}

type TimerSignal = Arc<(Mutex<bool>, Condvar)>;

#[derive(Debug, Default)]
pub struct SystemTtsClock {
    clock: aiden_core::SystemClock,
    next_id: AtomicU64,
    timers: Arc<Mutex<HashMap<u64, TimerSignal>>>,
}

impl TtsClock for SystemTtsClock {
    fn now_ms(&self) -> u64 {
        u64::try_from(aiden_core::Clock::now_ms(&self.clock).max(0)).unwrap_or(0)
    }

    fn set_timeout(&self, delay_ms: u64, callback: Box<dyn FnOnce() + Send + 'static>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel_pair = Arc::new((Mutex::new(false), Condvar::new()));
        self.timers.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Arc::clone(&cancel_pair));
        let timers = Arc::clone(&self.timers);
        std::thread::spawn(move || {
            let (lock, cv) = &*cancel_pair;
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let (guard, _) = cv
                .wait_timeout_while(guard, std::time::Duration::from_millis(delay_ms), |cancelled| !*cancelled)
                .unwrap_or_else(|e| e.into_inner());
            let was_cancelled = *guard;
            drop(guard);
            timers.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            if !was_cancelled {
                callback();
            }
        });
        id
    }

    fn clear_timeout(&self, handle: u64) {
        if handle != 0
            && let Some(cancel_pair) = self.timers.lock().unwrap_or_else(|e| e.into_inner()).remove(&handle)
        {
            let (lock, cv) = &*cancel_pair;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TtsUsageStatus {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsUsageReport {
    pub status: TtsUsageStatus,
    pub kind: TtsJobKind,
    pub model: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub usage_known: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsUsageTokens {
    pub input: u64,
    pub output: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsUsageRecord {
    pub source: String,
    pub provider_id: String,
    pub provider_label: String,
    pub model_id: String,
    pub model_label: String,
    pub local: bool,
    pub status: TtsUsageStatus,
    pub cost_status: String,
    pub tokens: Option<TtsUsageTokens>,
}

/// Privacy-safe accounting: speech is hosted even when the chat model is local.
pub fn tts_usage_record(report: &TtsUsageReport) -> TtsUsageRecord {
    let tokens = match (report.input_tokens, report.output_tokens) {
        (Some(input), Some(output)) => Some(TtsUsageTokens { input, output, total: input + output }),
        _ => None,
    };
    TtsUsageRecord {
        source: "text-to-speech".to_owned(),
        provider_id: "google".to_owned(),
        provider_label: "Google".to_owned(),
        model_id: report.model.clone(),
        model_label: report.model.clone(),
        local: false,
        status: report.status,
        cost_status: "unavailable".to_owned(),
        tokens,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", .safe.message)]
pub struct TtsStartError {
    pub safe: TtsSafeError,
}

impl TtsStartError {
    pub fn new(safe: TtsSafeError) -> Self {
        Self { safe }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsServiceStatus {
    pub settings: TtsSettingsV1,
    pub settings_revision: String,
    pub credential_ready: bool,
    pub credential_source_label: String,
    pub synthesis_ready: bool,
    pub latest_source: TtsLatestSourceProjection,
    pub job: Option<TtsJobSnapshot>,
}

pub type TtsEventEmitter = Arc<dyn Fn(TtsServiceEvent, Option<&Arc<TtsOwner>>) + Send + Sync>;
pub type TtsUsageRecorder = Arc<dyn Fn(TtsUsageReport) + Send + Sync>;
pub type TtsAnalyticsRecorder = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

pub struct TtsServiceDeps {
    pub config: Arc<dyn TtsConfigPort>,
    pub credentials: Arc<dyn TtsCredentialDeps>,
    pub source: Arc<dyn TtsSourceDeps>,
    pub provider: Arc<dyn TtsProviderPort>,
    pub emit: TtsEventEmitter,
    pub record_usage: Option<TtsUsageRecorder>,
    pub record_analytics: Option<TtsAnalyticsRecorder>,
    pub clock: Arc<dyn TtsClock>,
}

struct RequestAccountant {
    accounted: AtomicBool,
    kind: TtsJobKind,
    model: String,
    recorder: Option<Arc<dyn Fn(TtsUsageReport) + Send + Sync>>,
}

impl RequestAccountant {
    fn settle(&self, status: TtsUsageStatus, usage: Option<TtsSynthesisUsage>) {
        if self.accounted.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(rec) = &self.recorder {
            let input_tokens = usage.and_then(|u| u.input_tokens);
            let output_tokens = usage.and_then(|u| u.output_tokens);
            rec(TtsUsageReport {
                status,
                kind: self.kind,
                model: self.model.clone(),
                input_tokens,
                output_tokens,
                usage_known: input_tokens.is_some() && output_tokens.is_some(),
            });
        }
    }
}

struct TtsJob {
    id: String,
    kind: TtsJobKind,
    chat_id: Option<String>,
    owner_document_id: String,
    owner: Arc<TtsOwner>,
    phase: Mutex<TtsJobPhase>,
    total_segments: usize,
    ready_segments: Mutex<usize>,
    segments: Mutex<Vec<String>>,
    omissions: Vec<String>,
    error: Mutex<Option<TtsSafeError>>,
    source: Option<TtsSourceRef>,
    release_owner: Mutex<OwnerRelease>,
    request_timeout_handle: Mutex<u64>,
    pause_timeout_handle: Mutex<u64>,
    accountant: Mutex<Option<Arc<RequestAccountant>>>,
    paused_state: Mutex<bool>,
    paused_cv: Condvar,
    aborted: Arc<AtomicBool>,
}

impl TtsJob {
    fn new(
        kind: TtsJobKind,
        chat_id: Option<String>,
        owner: Arc<TtsOwner>,
        omissions: Vec<String>,
        segments: Vec<String>,
        source: Option<TtsSourceRef>,
    ) -> Arc<Self> {
        let total = segments.len();
        Arc::new(Self {
            id: Uuid::new_v4().to_string(),
            kind,
            chat_id,
            owner_document_id: owner.document_id.clone(),
            owner,
            phase: Mutex::new(TtsJobPhase::Preparing),
            total_segments: total,
            ready_segments: Mutex::new(0),
            segments: Mutex::new(segments),
            omissions,
            error: Mutex::new(None),
            source,
            release_owner: Mutex::new(OwnerRelease::noop()),
            request_timeout_handle: Mutex::new(0),
            pause_timeout_handle: Mutex::new(0),
            accountant: Mutex::new(None),
            paused_state: Mutex::new(false),
            paused_cv: Condvar::new(),
            aborted: Arc::new(AtomicBool::new(false)),
        })
    }

    fn is_terminal(&self) -> bool {
        matches!(
            *self.phase.lock().unwrap_or_else(|e| e.into_inner()),
            TtsJobPhase::Completed | TtsJobPhase::Cancelled | TtsJobPhase::Failed
        )
    }

    /// The worker's phase changes. A cancelled or failed job never moves again, and a paused one
    /// neither dispatches nor leaves `paused`; both are decided under the locks `pause`, `resume`
    /// and `terminate_job` use, because (unlike TS) they run on other threads.
    fn advance(&self, to: TtsJobPhase) -> bool {
        let paused = self.paused_state.lock().unwrap_or_else(|e| e.into_inner());
        let mut phase = self.phase.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*phase, TtsJobPhase::Cancelled | TtsJobPhase::Failed) {
            return false;
        }
        if *paused && to != TtsJobPhase::Completed {
            return to != TtsJobPhase::Generating;
        }
        *phase = to;
        true
    }

    /// `pause()` / `resume()`: the phase the job shows now, or `None` once it is over.
    fn set_paused(&self, pause: bool) -> Option<()> {
        let mut paused = self.paused_state.lock().unwrap_or_else(|e| e.into_inner());
        let mut phase = self.phase.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*phase, TtsJobPhase::Completed | TtsJobPhase::Cancelled | TtsJobPhase::Failed) {
            return None;
        }
        *paused = pause;
        let ready = *self.ready_segments.lock().unwrap_or_else(|e| e.into_inner());
        *phase = if pause {
            TtsJobPhase::Paused
        } else if ready >= self.total_segments {
            TtsJobPhase::Completed
        } else {
            TtsJobPhase::Buffering
        };
        Some(())
    }

    fn wait_while_paused(&self) {
        let mut paused = self.paused_state.lock().unwrap_or_else(|e| e.into_inner());
        while *paused && !self.is_terminal() {
            paused = self.paused_cv.wait(paused).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn wake_paused(&self) {
        // Notify under the waiter's mutex so a waiter between its terminal check and `wait`
        // cannot miss the wake-up and park forever.
        let _paused = self.paused_state.lock().unwrap_or_else(|e| e.into_inner());
        self.paused_cv.notify_all();
    }

    fn clear_request_timeout(&self, clock: &dyn TtsClock) {
        let handle = std::mem::replace(&mut *self.request_timeout_handle.lock().unwrap_or_else(|e| e.into_inner()), 0);
        if handle != 0 {
            clock.clear_timeout(handle);
        }
    }

    fn clear_pause_timeout(&self, clock: &dyn TtsClock) {
        let handle = std::mem::replace(&mut *self.pause_timeout_handle.lock().unwrap_or_else(|e| e.into_inner()), 0);
        if handle != 0 {
            clock.clear_timeout(handle);
        }
    }

    fn settle_in_flight(&self, status: TtsUsageStatus) {
        if let Some(acc) = self.accountant.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            acc.settle(status, None);
        }
    }

    fn dispose(&self, clock: &dyn TtsClock) {
        self.clear_request_timeout(clock);
        self.clear_pause_timeout(clock);
        self.release_owner.lock().unwrap_or_else(|e| e.into_inner()).release();
        self.aborted.store(true, Ordering::SeqCst);
        self.wake_paused();
    }

    fn snapshot(&self) -> TtsJobSnapshot {
        TtsJobSnapshot {
            job_id: self.id.clone(),
            chat_id: self.chat_id.clone(),
            kind: self.kind,
            phase: *self.phase.lock().unwrap_or_else(|e| e.into_inner()),
            total_segments: self.total_segments,
            ready_segments: *self.ready_segments.lock().unwrap_or_else(|e| e.into_inner()),
            omissions: self.omissions.clone(),
            error: self.error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }
}

/// One accepted start intent. The outcome is recorded before the start runs (TS stores the
/// promise synchronously), so a duplicate delivered concurrently waits for the first result
/// instead of dispatching, and billing, a second synthesis.
struct RecordedStart {
    fingerprint: String,
    outcome: Arc<StartOutcome>,
}

#[derive(Default)]
struct StartOutcome {
    result: Mutex<Option<Result<TtsJobSnapshot, TtsStartError>>>,
    ready: Condvar,
}

impl StartOutcome {
    fn settle(&self, result: Result<TtsJobSnapshot, TtsStartError>) {
        *self.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
        self.ready.notify_all();
    }

    fn wait(&self) -> Result<TtsJobSnapshot, TtsStartError> {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(result) = guard.as_ref() {
                return result.clone();
            }
            guard = self.ready.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[derive(Default)]
struct ServiceState {
    active_job: Option<Arc<TtsJob>>,
    pending_owner_id: Option<String>,
    pending_release: Option<OwnerRelease>,
    start_epoch: u64,
    retained_jobs: HashMap<String, Arc<TtsJob>>,
    retained_order: Vec<String>,
    soundbites_by_doc: HashMap<String, (HashMap<String, String>, OwnerRelease)>,
    starts_by_doc: HashMap<String, (HashMap<String, RecordedStart>, OwnerRelease)>,
    audio_put_fail_override: bool,
}

pub struct TtsService {
    deps: Arc<TtsServiceDeps>,
    audio_store: Arc<Mutex<TtsAudioStore>>,
    state: Arc<Mutex<ServiceState>>,
    settings_lock: Mutex<()>,
    /// Held while a job's snapshot is taken and delivered, so a job's last event is always its
    /// latest phase. Taken before every other lock.
    emit_order: Mutex<()>,
}

impl TtsService {
    pub fn new(deps: TtsServiceDeps) -> Arc<Self> {
        Arc::new(Self {
            deps: Arc::new(deps),
            audio_store: Arc::new(Mutex::new(TtsAudioStore::new())),
            state: Arc::new(Mutex::new(ServiceState::default())),
            settings_lock: Mutex::new(()),
            emit_order: Mutex::new(()),
        })
    }

    pub fn audio_store(&self) -> &Arc<Mutex<TtsAudioStore>> {
        &self.audio_store
    }

    pub fn retained_audio_bytes(&self) -> usize {
        self.audio_store.lock().unwrap_or_else(|e| e.into_inner()).retained_bytes()
    }

    /// Test helper to simulate local retention failure after provider success.
    pub fn set_audio_put_fail_for_test(&self, fail: bool) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).audio_put_fail_override = fail;
    }

    fn emit_job(&self, job: &Arc<TtsJob>) {
        let _order = self.emit_order.lock().unwrap_or_else(|e| e.into_inner());
        (self.deps.emit)(TtsServiceEvent::Job { snapshot: job.snapshot() }, Some(&job.owner));
    }

    fn terminate_job(&self, job: &Arc<TtsJob>, phase: TtsJobPhase, error: Option<TtsSafeError>) {
        {
            let cur = job.phase.lock().unwrap_or_else(|e| e.into_inner());
            if *cur == TtsJobPhase::Cancelled || *cur == TtsJobPhase::Failed {
                return;
            }
            self.terminate_locked(job, cur, phase, error);
        }
        job.wake_paused();
        self.emit_job(job);
    }

    /// Cancels `job` unless its synthesis already completed, deciding both at once so a job that
    /// completes meanwhile keeps the audio that was paid for. Returns whether it completed.
    fn cancel_unless_completed(&self, job: &Arc<TtsJob>) -> bool {
        {
            let cur = job.phase.lock().unwrap_or_else(|e| e.into_inner());
            match *cur {
                TtsJobPhase::Completed => return true,
                TtsJobPhase::Cancelled | TtsJobPhase::Failed => return false,
                _ => self.terminate_locked(job, cur, TtsJobPhase::Cancelled, None),
            }
        }
        job.wake_paused();
        self.emit_job(job);
        false
    }

    fn terminate_locked(
        &self,
        job: &Arc<TtsJob>,
        mut cur: std::sync::MutexGuard<'_, TtsJobPhase>,
        phase: TtsJobPhase,
        error: Option<TtsSafeError>,
    ) {
        let usage_status =
            if phase == TtsJobPhase::Cancelled { TtsUsageStatus::Cancelled } else { TtsUsageStatus::Failed };
        job.settle_in_flight(usage_status);
        job.clear_request_timeout(self.deps.clock.as_ref());
        job.clear_pause_timeout(self.deps.clock.as_ref());
        *cur = phase;
        *job.error.lock().unwrap_or_else(|e| e.into_inner()) = if phase == TtsJobPhase::Failed { error } else { None };
        job.aborted.store(true, Ordering::SeqCst);
    }

    fn cancel_active_job(&self, stopped: bool, discard: bool) {
        let job = self.state.lock().unwrap_or_else(|e| e.into_inner()).active_job.take();
        if let Some(job) = job {
            self.retire_job(&job, stopped, discard);
        }
    }

    /// `cancelActiveJob` for a job already taken out of `active_job`.
    fn retire_job(&self, job: &Arc<TtsJob>, stopped: bool, discard: bool) {
        let completed = if discard {
            self.terminate_job(job, TtsJobPhase::Cancelled, None);
            false
        } else {
            self.cancel_unless_completed(job)
        };
        if !completed {
            // After the phase is final: the worker drops audio it stored later by itself.
            self.audio_store.lock().unwrap_or_else(|e| e.into_inner()).release_job(&job.id);
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.retained_jobs.remove(&job.id);
                st.retained_order.retain(|id| id != &job.id);
            }
        } else {
            let _order = self.emit_order.lock().unwrap_or_else(|e| e.into_inner());
            let mut snap = job.snapshot();
            snap.phase = TtsJobPhase::Cancelled;
            (self.deps.emit)(TtsServiceEvent::Job { snapshot: snap }, Some(&job.owner));
        }
        job.dispose(self.deps.clock.as_ref());
        if stopped {
            (self.deps.emit)(TtsServiceEvent::Status, None);
        }
    }

    fn revoke_starts(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.start_epoch += 1;
        if let Some(mut rel) = st.pending_release.take() {
            rel.release();
        }
        st.pending_owner_id = None;
    }

    fn ensure_soundbite_doc(self: &Arc<Self>, owner: &Arc<TtsOwner>) {
        if self.state.lock().unwrap_or_else(|e| e.into_inner()).soundbites_by_doc.contains_key(&owner.document_id) {
            return;
        }
        // Register outside the state lock: an owner destroyed meanwhile runs the callback
        // synchronously, and that callback takes the state lock.
        let doc_id = owner.document_id.clone();
        let svc_weak = Arc::downgrade(self);
        let release = owner.on_invalidated(move || {
            if let Some(svc) = svc_weak.upgrade() {
                let mut cancel_active = false;
                {
                    let mut st = svc.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.soundbites_by_doc.remove(&doc_id);
                    let to_remove: Vec<String> = st
                        .retained_jobs
                        .iter()
                        .filter(|(_, job)| job.owner_document_id == doc_id)
                        .map(|(id, _)| id.clone())
                        .collect();
                    let mut store = svc.audio_store.lock().unwrap_or_else(|e| e.into_inner());
                    for id in &to_remove {
                        store.release_job(id);
                        st.retained_jobs.remove(id);
                    }
                    st.retained_order.retain(|id| !to_remove.contains(id));
                    if st.active_job.as_ref().is_some_and(|j| j.owner_document_id == doc_id) {
                        cancel_active = true;
                    }
                }
                if cancel_active {
                    svc.cancel_active_job(true, true);
                }
            }
        });
        if owner.is_destroyed() {
            return;
        }
        // A concurrent registration wins; dropping this `release` unregisters its callback.
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .soundbites_by_doc
            .entry(owner.document_id.clone())
            .or_insert((HashMap::new(), release));
    }

    fn reserve_start(self: &Arc<Self>, owner: &Arc<TtsOwner>) -> Result<(u64, Arc<AtomicBool>), TtsStartError> {
        // One step: two overlapping starts must never hold the same epoch, or both would bill.
        let (epoch, superseded, previous) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if owner.kind == TtsOwnerKind::Remote
                && (st.active_job.as_ref().is_some_and(|j| j.owner_document_id != owner.document_id)
                    || st.pending_owner_id.as_ref().is_some_and(|p| p != &owner.document_id))
            {
                return Err(TtsStartError::new(TtsSafeError::new(
                    TtsErrorCode::PlaybackUnavailable,
                    "Read Aloud is in use on another device. Stop it there first.",
                    false,
                    false,
                )));
            }
            st.start_epoch += 1;
            st.pending_owner_id = Some(owner.document_id.clone());
            (st.start_epoch, st.pending_release.take(), st.active_job.take())
        };
        drop(superseded);
        if let Some(previous) = previous {
            self.retire_job(&previous, false, false);
        }

        let invalidated = Arc::new(AtomicBool::new(false));

        let inv_clone = Arc::clone(&invalidated);
        let svc_weak = Arc::downgrade(self);
        let release = owner.on_invalidated(move || {
            inv_clone.store(true, Ordering::SeqCst);
            if let Some(svc) = svc_weak.upgrade() {
                let matches = svc.state.lock().unwrap_or_else(|e| e.into_inner()).start_epoch == epoch;
                if matches {
                    svc.revoke_starts();
                    svc.cancel_active_job(true, true);
                }
            }
        });
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.start_epoch == epoch {
                st.pending_release = Some(release);
            }
        }
        Ok((epoch, invalidated))
    }

    fn assert_current(&self, owner: &Arc<TtsOwner>, epoch: u64, invalidated: &AtomicBool) -> Result<(), TtsStartError> {
        Self::assert_epoch(&self.state.lock().unwrap_or_else(|e| e.into_inner()), owner, epoch, invalidated)
    }

    fn assert_epoch(
        st: &ServiceState,
        owner: &Arc<TtsOwner>,
        epoch: u64,
        invalidated: &AtomicBool,
    ) -> Result<(), TtsStartError> {
        if invalidated.load(Ordering::SeqCst) || owner.is_destroyed() || st.start_epoch != epoch {
            return Err(TtsStartError::new(TtsSafeError::new(
                TtsErrorCode::OwnerInvalidated,
                "Speech request was cancelled.",
                false,
                false,
            )));
        }
        Ok(())
    }

    /// `reservation.attach`, in one step with its `assertCurrent`. `identity` is remembered only
    /// for the job that attaches: a superseded start was never synthesized, so it must not leave
    /// its response marked as already read.
    fn attach_job(
        &self,
        owner: &Arc<TtsOwner>,
        epoch: u64,
        invalidated: &AtomicBool,
        job: Arc<TtsJob>,
        identity: Option<String>,
    ) -> Result<(), TtsStartError> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::assert_epoch(&st, owner, epoch, invalidated)?;
        if let Some(identity) = identity
            && let Some((entries, _)) = st.soundbites_by_doc.get_mut(&owner.document_id)
        {
            entries.insert(identity, job.id.clone());
        }
        if let Some(rel) = st.pending_release.take() {
            *job.release_owner.lock().unwrap_or_else(|e| e.into_inner()) = rel;
        }
        st.pending_owner_id = None;
        st.active_job = Some(job);
        Ok(())
    }

    fn release_reservation(&self, epoch: u64) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.start_epoch == epoch {
            if let Some(mut rel) = st.pending_release.take() {
                rel.release();
            }
            st.pending_owner_id = None;
        }
    }

    fn resolve_credential_and_settings(&self) -> Result<(TtsSettingsV1, String, String), TtsSafeError> {
        let snap = self.deps.config.get_tts_settings();
        if !snap.settings.enabled {
            return Err(TtsSafeError::new(TtsErrorCode::SetupRequired, "Read aloud is not set up.", false, false));
        }
        let cred = match resolve_tts_credential(self.deps.credentials.as_ref(), &snap.settings) {
            Ok(c) => c,
            Err(_) => {
                return Err(TtsSafeError::new(
                    TtsErrorCode::SecureStorageUnavailable,
                    "Secure storage is unavailable.",
                    false,
                    false,
                ));
            }
        };
        match cred {
            TtsCredentialResolution::Ready { api_key, .. } => Ok((snap.settings, snap.revision, api_key)),
            TtsCredentialResolution::SecureStorageUnavailable => Err(TtsSafeError::new(
                TtsErrorCode::SecureStorageUnavailable,
                "Secure storage is unavailable.",
                false,
                false,
            )),
            TtsCredentialResolution::SetupRequired => {
                Err(TtsSafeError::new(TtsErrorCode::SetupRequired, "Read aloud needs a Google API key.", false, false))
            }
        }
    }

    fn resolve_provider_voice(settings: &TtsSettingsV1) -> Result<String, TtsStartError> {
        let Some(voice) = &settings.selected_voice else {
            return Ok(TTS_DEFAULT_PROVIDER_VOICE.to_owned());
        };
        let starters = tts_starter_prebuilt_voices();
        if voice.kind != crate::settings::TtsVoiceKind::Prebuilt
            || !starters.iter().any(|c| c.provider_voice_id == voice.local_voice_id)
        {
            return Err(TtsStartError::new(TtsSafeError::new(
                TtsErrorCode::VoiceUnavailable,
                "Choose an available prebuilt voice.",
                false,
                false,
            )));
        }
        Ok(voice.local_voice_id.clone())
    }

    fn delivery_style(settings: &TtsSettingsV1) -> String {
        let base = match settings.delivery.preset {
            crate::settings::TtsDeliveryPreset::Conversational => "conversational, warm delivery",
            crate::settings::TtsDeliveryPreset::Calm => "calm, unhurried delivery",
            crate::settings::TtsDeliveryPreset::Neutral => "",
        };
        let note = settings.delivery.note.trim();
        if !base.is_empty() && !note.is_empty() {
            format!("{base}; {note}")
        } else if !note.is_empty() {
            note.to_owned()
        } else {
            base.to_owned()
        }
    }

    fn try_replay(
        self: &Arc<Self>,
        owner: &Arc<TtsOwner>,
        identity: &str,
        epoch: u64,
        invalidated: &AtomicBool,
    ) -> Result<Option<TtsJobSnapshot>, TtsStartError> {
        self.ensure_soundbite_doc(owner);
        let existing_id = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some((entries, _)) = st.soundbites_by_doc.get(&owner.document_id) else {
                return Ok(None);
            };
            match entries.get(identity) {
                Some(id) => Some(id.clone()),
                None => {
                    if entries.len() >= 1024 {
                        return Err(TtsStartError::new(TtsSafeError::new(
                            TtsErrorCode::Quota,
                            "This session has reached its speech limit.",
                            false,
                            false,
                        )));
                    }
                    None
                }
            }
        };
        let Some(id) = existing_id else {
            return Ok(None);
        };
        let job = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.retained_jobs.get(&id).cloned()
        };
        let all_segments_present = job.as_ref().is_some_and(|j| {
            *j.phase.lock().unwrap_or_else(|e| e.into_inner()) == TtsJobPhase::Completed && {
                let store = self.audio_store.lock().unwrap_or_else(|e| e.into_inner());
                (0..j.total_segments).all(|idx| store.has(&id, idx))
            }
        });
        let Some(job) = job else {
            return Err(TtsStartError::new(TtsSafeError::new(
                TtsErrorCode::PlaybackUnavailable,
                "This soundbite is no longer available in this session. It will not be generated again automatically.",
                false,
                true,
            )));
        };
        if !all_segments_present {
            return Err(TtsStartError::new(TtsSafeError::new(
                TtsErrorCode::PlaybackUnavailable,
                "This soundbite is no longer available in this session. It will not be generated again automatically.",
                false,
                true,
            )));
        }
        self.attach_job(owner, epoch, invalidated, Arc::clone(&job), None)?;
        self.emit_job(&job);
        Ok(Some(job.snapshot()))
    }

    fn spawn_job(self: &Arc<Self>, job: Arc<TtsJob>, api_key: String, model: TtsModelId, voice: String, style: String) {
        let svc = Arc::clone(self);
        std::thread::spawn(move || {
            svc.run_job(job, api_key, model, voice, style);
        });
    }

    fn run_job(self: &Arc<Self>, job: Arc<TtsJob>, api_key: String, model: TtsModelId, voice: String, style: String) {
        let mut next_segment = 0usize;
        let total = job.total_segments;

        while !job.is_terminal() && next_segment < total {
            job.wait_while_paused();
            if job.is_terminal() {
                return;
            }
            if let Some(src) = &job.source {
                if let Err(err) = job.owner.authorize_source(&src.chat_id) {
                    if !job.is_terminal() {
                        self.terminate_job(&job, TtsJobPhase::Failed, Some(source_error_str_to_safe(&err)));
                    }
                    return;
                }
                if let Err(err) = revalidate_tts_source(self.deps.source.as_ref(), src) {
                    if !job.is_terminal() {
                        self.terminate_job(&job, TtsJobPhase::Failed, Some(source_error_to_safe(&err)));
                    }
                    return;
                }
            }
            if job.is_terminal() || job.aborted.load(Ordering::SeqCst) {
                return;
            }

            let segment_text = {
                let segs = job.segments.lock().unwrap_or_else(|e| e.into_inner());
                match segs.get(next_segment) {
                    Some(s) => s.clone(),
                    None => break,
                }
            };

            // Refused after a pause or a stop: the loop waits, or ends.
            if !job.advance(TtsJobPhase::Generating) {
                continue;
            }
            self.emit_job(&job);

            let body = match build_tts_interaction_body(&crate::gemini_wire::TtsSynthesisWireRequest {
                model,
                transcript: segment_text,
                voice: voice.clone(),
                style: style.clone(),
            }) {
                Ok(b) => b,
                Err(e) => {
                    self.terminate_job(&job, TtsJobPhase::Failed, Some(wire_to_safe(&e)));
                    return;
                }
            };

            let accountant = Arc::new(RequestAccountant {
                accounted: AtomicBool::new(false),
                kind: job.kind,
                model: model.as_str().to_owned(),
                recorder: self.deps.record_usage.clone(),
            });
            *job.accountant.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&accountant));

            let svc_timeout = Arc::downgrade(self);
            let job_timeout = Arc::clone(&job);
            let timeout_handle = self.deps.clock.set_timeout(
                TTS_LIMITS.request_timeout_ms,
                Box::new(move || {
                    if let Some(svc) = svc_timeout.upgrade()
                        && !job_timeout.is_terminal()
                    {
                        svc.terminate_job(
                            &job_timeout,
                            TtsJobPhase::Failed,
                            Some(TtsSafeError::new(TtsErrorCode::Network, "Speech generation timed out.", true, true)),
                        );
                    }
                }),
            );
            *job.request_timeout_handle.lock().unwrap_or_else(|e| e.into_inner()) = timeout_handle;

            let synth_res = self.deps.provider.synthesize(&api_key, &body, &job.aborted);

            job.clear_request_timeout(self.deps.clock.as_ref());

            match synth_res {
                Ok(result) => {
                    accountant.settle(TtsUsageStatus::Completed, Some(result.usage));
                    *job.accountant.lock().unwrap_or_else(|e| e.into_inner()) = None;

                    if job.owner.is_destroyed() {
                        self.terminate_job(&job, TtsJobPhase::Cancelled, None);
                        return;
                    }
                    if job.is_terminal() {
                        return;
                    }

                    // Retain audio (evicting inactive soundbites if needed)
                    let fail_put = self.state.lock().unwrap_or_else(|e| e.into_inner()).audio_put_fail_override;
                    let put_ok = if fail_put {
                        false
                    } else {
                        let audio_len = result.audio.bytes.len();
                        {
                            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            let active_id = st.active_job.as_ref().map(|j| j.id.clone());
                            let mut store = self.audio_store.lock().unwrap_or_else(|e| e.into_inner());
                            let mut evicted = Vec::new();
                            for id in &st.retained_order {
                                if store.retained_bytes() + audio_len <= TTS_LIMITS.session_audio_max_bytes {
                                    break;
                                }
                                if active_id.as_deref() == Some(id.as_str()) {
                                    continue;
                                }
                                store.release_job(id);
                                evicted.push(id.clone());
                            }
                            for id in &evicted {
                                st.retained_jobs.remove(id);
                            }
                            st.retained_order.retain(|id| !evicted.contains(id));
                        }
                        self.audio_store
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .put(
                                &job.id,
                                next_segment,
                                StoredTtsAudio {
                                    bytes: result.audio.bytes,
                                    mime_type: result.audio.mime_type,
                                    sample_rate: result.audio.sample_rate,
                                    channels: result.audio.channels,
                                },
                                false,
                            )
                            .is_ok()
                    };

                    if !put_ok {
                        self.terminate_job(
                            &job,
                            TtsJobPhase::Failed,
                            Some(TtsSafeError::new(
                                TtsErrorCode::AudioBufferLimit,
                                "This response exceeded the session audio retention limit.",
                                false,
                                true,
                            )),
                        );
                        return;
                    }

                    next_segment += 1;
                    *job.ready_segments.lock().unwrap_or_else(|e| e.into_inner()) = next_segment;
                    if !job.advance(TtsJobPhase::Buffering) {
                        // Stopped while this segment was being stored.
                        if *job.phase.lock().unwrap_or_else(|e| e.into_inner()) == TtsJobPhase::Cancelled {
                            self.audio_store.lock().unwrap_or_else(|e| e.into_inner()).release_job(&job.id);
                        }
                        return;
                    }
                    self.emit_job(&job);
                }
                Err(err) => {
                    *job.accountant.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    if job.is_terminal() {
                        return;
                    }
                    if job.aborted.load(Ordering::SeqCst) {
                        accountant.settle(TtsUsageStatus::Failed, None);
                        self.terminate_job(
                            &job,
                            TtsJobPhase::Failed,
                            Some(TtsSafeError::new(TtsErrorCode::Network, "Speech generation timed out.", true, true)),
                        );
                        return;
                    }
                    accountant.settle(TtsUsageStatus::Failed, None);
                    self.terminate_job(&job, TtsJobPhase::Failed, Some(wire_to_safe(&err)));
                    return;
                }
            }

            job.wait_while_paused();
        }

        let phase = *job.phase.lock().unwrap_or_else(|e| e.into_inner());
        if phase == TtsJobPhase::Cancelled || phase == TtsJobPhase::Failed {
            return;
        }
        let ready = *job.ready_segments.lock().unwrap_or_else(|e| e.into_inner());
        if ready >= job.total_segments {
            job.clear_pause_timeout(self.deps.clock.as_ref());
            let _order = self.emit_order.lock().unwrap_or_else(|e| e.into_inner());
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if !job.advance(TtsJobPhase::Completed) {
                    return;
                }
                if !st.retained_jobs.contains_key(&job.id) {
                    st.retained_order.push(job.id.clone());
                }
                st.retained_jobs.insert(job.id.clone(), Arc::clone(&job));
            }
            job.segments.lock().unwrap_or_else(|e| e.into_inner()).clear();
            (self.deps.emit)(TtsServiceEvent::Job { snapshot: job.snapshot() }, Some(&job.owner));
        }
    }

    pub fn status(&self, owner: &Arc<TtsOwner>, chat_id: Option<&str>) -> TtsServiceStatus {
        let snap = self.deps.config.get_tts_settings();
        let (credential_ready, credential_source_label) =
            match resolve_tts_credential(self.deps.credentials.as_ref(), &snap.settings) {
                Ok(TtsCredentialResolution::Ready { source_label, .. }) => (true, source_label),
                Ok(TtsCredentialResolution::SetupRequired) => (false, "Needs setup".to_owned()),
                Ok(TtsCredentialResolution::SecureStorageUnavailable) | Err(_) => {
                    (false, "Secure storage unavailable".to_owned())
                }
            };
        let latest_source = match chat_id {
            Some(id) => resolve_latest_tts_source(self.deps.source.as_ref(), id),
            None => TtsLatestSourceProjection { source: None, reason: TtsSourceIneligibilityReason::NoResponse },
        };
        let active = self.state.lock().unwrap_or_else(|e| e.into_inner()).active_job.clone();
        let job = active.filter(|j| j.owner_document_id == owner.document_id).map(|j| j.snapshot());
        TtsServiceStatus {
            synthesis_ready: snap.settings.enabled && credential_ready,
            settings: snap.settings,
            settings_revision: snap.revision,
            credential_ready,
            credential_source_label,
            latest_source,
            job,
        }
    }

    pub fn update_settings(
        &self,
        owner: &Arc<TtsOwner>,
        expected_revision: &str,
        patch_json: &Value,
    ) -> Result<TtsSettingsSnapshot, String> {
        let parsed = parse_tts_settings_patch(patch_json).map_err(|e| e.0)?;
        let _guard = self.settings_lock.lock().unwrap_or_else(|e| e.into_inner());
        if owner.is_destroyed() {
            return Err("The renderer document is no longer active.".to_owned());
        }
        let current = self.deps.config.get_tts_settings();
        if expected_revision != current.revision {
            return Err("TTS settings changed elsewhere; reload and try again.".to_owned());
        }
        let owner_ref = Arc::clone(owner);
        let result = self.deps.config.update_tts_settings(&parsed, &move || !owner_ref.is_destroyed())?;
        self.revoke_starts();
        self.cancel_active_job(true, false);
        (self.deps.emit)(TtsServiceEvent::Status, None);
        Ok(result)
    }

    pub fn list_starter_voices(&self) -> Vec<TtsVoiceSummary> {
        tts_starter_prebuilt_voices()
    }

    fn start_read_aloud(
        self: &Arc<Self>,
        owner: &Arc<TtsOwner>,
        request: &TtsStartRequest,
    ) -> Result<TtsJobSnapshot, TtsStartError> {
        let (epoch, invalidated) = self.reserve_start(owner)?;
        let res = (|| -> Result<TtsJobSnapshot, TtsStartError> {
            let (settings, revision, api_key) = self.resolve_credential_and_settings().map_err(TtsStartError::new)?;
            self.assert_current(owner, epoch, &invalidated)?;
            let voice = Self::resolve_provider_voice(&settings)?;
            if request.settings_revision != revision {
                return Err(TtsStartError::new(TtsSafeError::new(
                    TtsErrorCode::SourceChanged,
                    "Speech settings changed; try again.",
                    false,
                    false,
                )));
            }
            owner
                .authorize_source(&request.source.chat_id)
                .map_err(|e| TtsStartError::new(source_error_str_to_safe(&e)))?;
            self.assert_current(owner, epoch, &invalidated)?;
            let content = revalidate_tts_source(self.deps.source.as_ref(), &request.source)
                .map_err(|e| TtsStartError::new(source_error_to_safe(&e)))?;
            self.assert_current(owner, epoch, &invalidated)?;
            let style = Self::delivery_style(&settings);
            let identity = serde_json::json!([
                "read-aloud",
                request.source.chat_id,
                request.source.message_id,
                request.source.source_revision,
                settings.model.as_str(),
                voice,
                style,
                settings.reading.inline_code,
                settings.reading.fenced_code,
                1
            ])
            .to_string();
            if let Some(existing) = self.try_replay(owner, &identity, epoch, &invalidated)? {
                return Ok(existing);
            }
            let preparation = prepare_speech_text(&content, settings.reading).map_err(|e| {
                TtsStartError::new(TtsSafeError::new(TtsErrorCode::ResponseTooLarge, e.message, false, false))
            })?;
            let Some(preparation) = preparation else {
                return Err(TtsStartError::new(TtsSafeError::new(
                    TtsErrorCode::ResponseIncomplete,
                    "There is nothing to read aloud.",
                    false,
                    false,
                )));
            };
            let job = TtsJob::new(
                TtsJobKind::ReadAloud,
                Some(request.source.chat_id.clone()),
                Arc::clone(owner),
                preparation.omissions,
                preparation.segments,
                Some(request.source.clone()),
            );
            self.attach_job(owner, epoch, &invalidated, Arc::clone(&job), Some(identity))?;
            let initial_snapshot = job.snapshot();
            self.emit_job(&job);
            if let Some(analytics) = &self.deps.record_analytics {
                analytics("voice_used", "read_aloud", "cloud");
            }
            self.spawn_job(job, api_key, settings.model, voice, style);
            Ok(initial_snapshot)
        })();
        if res.is_err() {
            self.release_reservation(epoch);
        }
        res
    }

    pub fn start(
        self: &Arc<Self>,
        owner: &Arc<TtsOwner>,
        request: &TtsStartRequest,
    ) -> Result<TtsJobSnapshot, TtsStartError> {
        if owner.is_destroyed() {
            return Err(TtsStartError::new(TtsSafeError::new(
                TtsErrorCode::OwnerInvalidated,
                "Speech request was cancelled.",
                false,
                false,
            )));
        }
        let fingerprint = serde_json::json!([&request.source, &request.settings_revision]).to_string();
        // Check idempotency table for this document
        let registered =
            self.state.lock().unwrap_or_else(|e| e.into_inner()).starts_by_doc.contains_key(&owner.document_id);
        if !registered {
            // Register outside the state lock: a destroyed owner runs the callback synchronously.
            let doc_id = owner.document_id.clone();
            let svc_weak = Arc::downgrade(self);
            let rel = owner.on_invalidated(move || {
                if let Some(svc) = svc_weak.upgrade() {
                    svc.state.lock().unwrap_or_else(|e| e.into_inner()).starts_by_doc.remove(&doc_id);
                }
            });
            if owner.is_destroyed() {
                return Err(TtsStartError::new(TtsSafeError::new(
                    TtsErrorCode::OwnerInvalidated,
                    "Speech request was cancelled.",
                    false,
                    false,
                )));
            }
            // A concurrent first registration wins; dropping this `rel` unregisters its callback.
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .starts_by_doc
                .entry(owner.document_id.clone())
                .or_insert((HashMap::new(), rel));
        }
        let outcome = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some((requests, _)) = st.starts_by_doc.get_mut(&owner.document_id) else {
                return Err(TtsStartError::new(TtsSafeError::new(
                    TtsErrorCode::OwnerInvalidated,
                    "Speech request was cancelled.",
                    false,
                    false,
                )));
            };
            if let Some(prev) = requests.get(&request.request_id) {
                if prev.fingerprint != fingerprint {
                    return Err(TtsStartError::new(TtsSafeError::new(
                        TtsErrorCode::SourceChanged,
                        "Speech request identity changed.",
                        false,
                        false,
                    )));
                }
                let previous = Arc::clone(&prev.outcome);
                drop(st);
                let snap = previous.wait()?;
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(active) = &st.active_job
                    && active.id == snap.job_id
                {
                    return Ok(active.snapshot());
                }
                if let Some(ret) = st.retained_jobs.get(&snap.job_id) {
                    return Ok(ret.snapshot());
                }
                let mut cancelled = snap;
                cancelled.phase = TtsJobPhase::Cancelled;
                cancelled.ready_segments = 0;
                return Ok(cancelled);
            }
            // Fail closed at the bound instead of evicting an ID that could be retried.
            if requests.len() >= 1024 {
                return Err(TtsStartError::new(TtsSafeError::new(
                    TtsErrorCode::Quota,
                    "Reopen this window before starting more speech requests.",
                    false,
                    false,
                )));
            }
            let outcome = Arc::new(StartOutcome::default());
            requests.insert(request.request_id.clone(), RecordedStart { fingerprint, outcome: Arc::clone(&outcome) });
            outcome
        };

        let result = self.start_read_aloud(owner, request);
        outcome.settle(result.clone());
        result
    }

    pub fn start_preview(self: &Arc<Self>, owner: &Arc<TtsOwner>) -> Result<TtsJobSnapshot, TtsStartError> {
        let (epoch, invalidated) = self.reserve_start(owner)?;
        let res = (|| -> Result<TtsJobSnapshot, TtsStartError> {
            let (settings, _rev, api_key) = self.resolve_credential_and_settings().map_err(TtsStartError::new)?;
            self.assert_current(owner, epoch, &invalidated)?;
            let voice = Self::resolve_provider_voice(&settings)?;
            let style = Self::delivery_style(&settings);
            let identity =
                serde_json::json!(["preview", TTS_PREVIEW_SENTENCE, settings.model.as_str(), voice, style, 1])
                    .to_string();
            if let Some(existing) = self.try_replay(owner, &identity, epoch, &invalidated)? {
                return Ok(existing);
            }
            let preview_text: String = TTS_PREVIEW_SENTENCE.chars().take(TTS_LIMITS.preview_max_chars).collect();
            let job = TtsJob::new(TtsJobKind::Preview, None, Arc::clone(owner), Vec::new(), vec![preview_text], None);
            self.attach_job(owner, epoch, &invalidated, Arc::clone(&job), Some(identity))?;
            let initial_snapshot = job.snapshot();
            self.emit_job(&job);
            self.spawn_job(job, api_key, settings.model, voice, style);
            Ok(initial_snapshot)
        })();
        if res.is_err() {
            self.release_reservation(epoch);
        }
        res
    }

    pub fn job_status(&self, owner: &Arc<TtsOwner>, job_id: &str) -> Option<TtsJobSnapshot> {
        if owner.is_destroyed() {
            return None;
        }
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let job = st.active_job.as_ref().filter(|j| j.id == job_id).or_else(|| st.retained_jobs.get(job_id))?;
        if job.owner_document_id == owner.document_id { Some(job.snapshot()) } else { None }
    }

    pub fn read_audio(
        &self,
        owner: &Arc<TtsOwner>,
        job_id: &str,
        segment: usize,
        offset: usize,
        max_bytes: usize,
    ) -> Option<TtsAudioReadResult> {
        if owner.is_destroyed() {
            return None;
        }
        let allowed = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let job = st.active_job.as_ref().filter(|j| j.id == job_id).or_else(|| st.retained_jobs.get(job_id));
            job.is_some_and(|j| j.owner_document_id == owner.document_id)
        };
        if !allowed {
            return None;
        }
        self.audio_store.lock().unwrap_or_else(|e| e.into_inner()).read(job_id, segment, offset, max_bytes)
    }

    pub fn stop(&self, owner: &Arc<TtsOwner>) {
        let should_stop = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_job.as_ref().is_some_and(|j| j.owner_document_id == owner.document_id)
                || st.pending_owner_id.as_ref().is_some_and(|p| p == &owner.document_id)
        };
        if !should_stop {
            return;
        }
        self.revoke_starts();
        self.cancel_active_job(true, false);
    }

    pub fn pause(self: &Arc<Self>, owner: &Arc<TtsOwner>) -> Option<TtsJobSnapshot> {
        let job = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_job.clone()
        }?;
        if job.is_terminal() || job.owner_document_id != owner.document_id {
            return None;
        }
        job.set_paused(true)?;
        job.clear_pause_timeout(self.deps.clock.as_ref());
        let svc_weak = Arc::downgrade(self);
        let job_id = job.id.clone();
        let handle = self.deps.clock.set_timeout(
            TTS_LIMITS.paused_job_expiry_ms,
            Box::new(move || {
                if let Some(svc) = svc_weak.upgrade() {
                    let is_same = svc
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .active_job
                        .as_ref()
                        .is_some_and(|j| j.id == job_id);
                    if is_same {
                        svc.revoke_starts();
                        svc.cancel_active_job(true, false);
                    }
                }
            }),
        );
        *job.pause_timeout_handle.lock().unwrap_or_else(|e| e.into_inner()) = handle;
        self.emit_job(&job);
        Some(job.snapshot())
    }

    pub fn resume(&self, owner: &Arc<TtsOwner>) -> Option<TtsJobSnapshot> {
        let job = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_job.clone()
        }?;
        if job.is_terminal() || job.owner_document_id != owner.document_id {
            return None;
        }
        job.set_paused(false)?;
        job.clear_pause_timeout(self.deps.clock.as_ref());
        job.wake_paused();
        self.emit_job(&job);
        Some(job.snapshot())
    }

    pub fn clear_cache(&self, _owner: &Arc<TtsOwner>) {
        self.revoke_starts();
        self.cancel_active_job(true, true);
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.retained_jobs.clear();
            st.retained_order.clear();
        }
        self.audio_store.lock().unwrap_or_else(|e| e.into_inner()).clear();
        (self.deps.emit)(TtsServiceEvent::Status, None);
    }
}

fn wire_to_safe(err: &TtsWireError) -> TtsSafeError {
    TtsSafeError {
        code: err.code,
        message: err.message.clone(),
        retryable: err.retryable,
        generation_may_have_been_billed: err.generation_may_have_been_billed,
    }
}

pub fn wire_error_from_raw(raw: &str) -> TtsSafeError {
    wire_to_safe(&classify_tts_provider_error(raw))
}

fn source_error_to_safe(err: &TtsSourceError) -> TtsSafeError {
    match err {
        TtsSourceError::Busy => {
            TtsSafeError::new(TtsErrorCode::SourceChanged, "A new turn started in this chat.", false, false)
        }
        TtsSourceError::ChatMissing => {
            TtsSafeError::new(TtsErrorCode::SourceChanged, "This chat is no longer available.", false, false)
        }
        TtsSourceError::Failed => TtsSafeError::new(
            TtsErrorCode::ResponseIncomplete,
            "This response did not complete successfully.",
            false,
            false,
        ),
        TtsSourceError::Changed => TtsSafeError::new(
            TtsErrorCode::SourceChanged,
            "The response changed before it could be read.",
            false,
            false,
        ),
    }
}

fn source_error_str_to_safe(msg: &str) -> TtsSafeError {
    if msg.contains("busy") {
        source_error_to_safe(&TtsSourceError::Busy)
    } else if msg.contains("chat_missing") {
        source_error_to_safe(&TtsSourceError::ChatMissing)
    } else if msg.contains("failed") {
        source_error_to_safe(&TtsSourceError::Failed)
    } else {
        source_error_to_safe(&TtsSourceError::Changed)
    }
}
