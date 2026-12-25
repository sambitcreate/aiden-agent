//! Global dictation and composer voice input in the desktop app (`main/services/dictation.ts`,
//! `main/services/transcription.ts`, `renderer/pill/pill-app.tsx` capture half,
//! `renderer/lib/use-voice-recorder.ts`).
//!
//! The `dictation.toggle` global shortcut calls [`toggle`]. It drives the
//! [`DictationCoordinator`] (`aiden-voice`), whose broadcasts start and stop a real
//! [`rune::Recorder`] (AVAudioRecorder on macOS; Rune's fake microphone in headless runs), send the
//! WAV to the resolved cloud provider on a worker thread, run the optional cleanup through the
//! user's chat model, apply the dictionary, paste into the focused app (Accessibility +
//! Secure Input checks, clipboard fallback) and write History. The pill is a 280×56 non-activating
//! panel 15 pt above the bottom edge (`main/windows/pill-window.ts`).
//!
//! The composer mic records with the same recorder and transcription lane and inserts at the
//! composer caret (`dictationInsertion`) instead of pasting.

pub(crate) mod hold_portal;
mod pill_window;

pub use pill_window::{PillWindow, pill_window_spec};

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_analytics::diagnostic_contract::Level;
use aiden_analytics::diagnostic_journal::{Journal, LegacyValue};
use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_voice::local_speech::catalog::SpeechModelFamily;
use aiden_voice::local_speech::downloads::{SpeechModelManager, SpeechModelManagerOptions};
use aiden_voice::local_speech::live::{
    FinishOrBatchHandle, LiveAbortController, LiveAbortSignal, LiveBatchDecodeFn, LiveOpenStreamFn,
    LivePreviewDecodeFn, LivePreviewManager, LivePreviewManagerDeps, LivePreviewOwner, LiveScheduler,
    LiveStreamCallback, LiveStreamDriver, LiveSupportsStreamingFn, LiveTranscriptSnapshot, ScheduleCancel,
    ScheduledCallback, finish_stream_or_batch,
};
use aiden_voice::local_speech::model_state::{LocalSpeechModelLifecycle, LocalSpeechStateEvent};
use aiden_voice::local_speech::preload::{LocalVoicePreloadDeps, LocalVoicePreloader, local_voice_preload_relevant};
use aiden_voice::wav_audio::WavStreamTail;
use aiden_voice_native::{LocalTranscribeRequest, NativeEngineStatus, NativeSpeechHost, SpeechWorkerCommand};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::Clock;
use aiden_feature_voice::pill::{DictationPillStage, DictationPillState};
use aiden_json::{Object, Value};
use aiden_theme::pill_appearance::PillAppearanceSync;
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_voice::budget::VoiceProviderResolution;
use aiden_voice::cleanup::{
    CleanupProviderInfo, DICTATION_CLEANUP_SYSTEM_PROMPT, build_dictation_cleanup_user_prompt,
    dictation_cleanup_usage_is_local, sanitize_dictation_cleanup_output,
};
use aiden_voice::coordinator::{
    CoordinatorTimerKind, DictationCoordinator, DictationCoordinatorDeps, DictationProgress, DictationStage,
    DictationStatePayload, HistoryWriteResult, TimerId, VoiceUsedEvent,
};
use aiden_voice::dictionary::{apply_dictation_dictionary, parse_dictation_dictionary};
use aiden_voice::history::{DictationHistoryAudioPolicy, DictationHistoryPolicy, resolve_dictation_history_policy};
use aiden_voice::history_store::{
    DictationHistoryRecord, DictationHistoryStore, DictationHistoryStoreDeps, ParsedDictationCapture, PruneLimits,
    parse_dictation_capture,
};
use aiden_voice::history_store::{DictationHistoryRetryDeps, RetryVoice, retry_dictation_history};
use aiden_voice::paste::{self, PasteDeliveryResult};
use aiden_voice::preferences::{DictationActivationMode, resolve_dictation_activation_mode};
use aiden_voice::transcription::{CloudTranscriptionInput, GEMINI_INTERACTIONS_ENDPOINT, OPENAI_DEFAULT_BASE_URL};
use aiden_voice::vocabulary::parse_dictation_vocabulary;
use aiden_voice::voice_check::{PressVoiceCheck, PressVoiceCheckDeps, VoiceResolutionCheck};

use crate::app::App;
use crate::dictation_linux::LinuxPortalHost;
use crate::live::transcription::{
    GeminiLiveTranscriptionManager, LiveTranscriptionFinished, LiveTranscriptionStart, LiveTranscriptionSurface,
};
use crate::voice_usage::VoiceUsage;

/// Pill width (`PILL_WIDTH`, `main/windows/pill-window.ts:14`).
pub const PILL_WIDTH: f32 = aiden_feature_voice::pill::PILL_WIDTH;
/// Pill height (`PILL_HEIGHT`).
pub const PILL_HEIGHT: f32 = aiden_feature_voice::pill::PILL_HEIGHT;
/// Gap between the pill and the bottom of the work area (`BOTTOM_MARGIN`).
pub const PILL_BOTTOM_MARGIN: f32 = 15.0;
/// The pill window's key.
pub const PILL_WINDOW_KEY: &str = "dictation-pill";
/// Recorder sample rate: the 16 kHz mono PCM WAV History and the providers accept.
const SAMPLE_RATE: u32 = 16_000;
/// Poll cadence while a recording, a transcription or a coordinator timer is pending.
const ACTIVE_POLL: Duration = Duration::from_millis(50);
/// `DICTATION_CLEANUP_TIMEOUT_MS`.
const CLEANUP_TIMEOUT: Duration = Duration::from_millis(aiden_voice::cleanup::DICTATION_CLEANUP_TIMEOUT_MS);
/// How long a cleanup request that was ended for its timeout may take to report its usage.
const CLEANUP_ABORT_GRACE: Duration = Duration::from_millis(200);

/// An active History recording playback child paired with its private temporary WAV file.
/// Dropping the handle stops the child (if still running) and deletes the temporary WAV file so
/// raw dictation audio is never left persisted on disk after playback ends, stops, or quits.
pub struct HistoryPlayback {
    /// History entry id being played.
    pub id: String,
    /// Running system audio player process.
    pub child: std::process::Child,
    /// Temporary private (`0600`) WAV file staged for the player.
    pub path: PathBuf,
}

impl Drop for HistoryPlayback {
    fn drop(&mut self) {
        // A recording that already finished has nothing to stop; clean up the staging WAV either way.
        self.child.kill().ok();
        self.child.wait().ok();
        std::fs::remove_file(&self.path).ok();
    }
}

/// What a finished capture is for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CaptureTarget {
    /// The global shortcut: deliver through the coordinator (paste into the focused app).
    Global { operation_id: String },
    /// The composer mic: insert at the caret.
    Composer { session_id: String },
}

/// A finished transcription job.
struct JobDone {
    target: CaptureTarget,
    result: Result<Transcribed, String>,
    duration_seconds: f64,
    /// The recorded audio, kept for History (per `dictationHistoryAudio`) and Retry.
    bytes: Option<Vec<u8>>,
    policy: Option<DictationHistoryAudioPolicy>,
    voice: Option<VoiceProviderResolution>,
    model_id: Option<String>,
}

/// The audio of the last failed global dictation, re-sent by the pill's Retry.
struct FailedCapture {
    operation_id: String,
    bytes: Vec<u8>,
    duration_seconds: f64,
    policy: Option<DictationHistoryAudioPolicy>,
    voice: Option<VoiceProviderResolution>,
}

struct Transcribed {
    text: String,
    /// The cleanup model's answer when `dictationCleanup` is on and it ran.
    cleaned: Option<String>,
}

/// Where the audio goes and with which credentials, resolved on the main thread at stop time.
#[derive(Clone)]
enum Route {
    OpenAi {
        base_url: String,
        key: Option<String>,
    },
    Gemini {
        endpoint: String,
        key: Option<String>,
    },
    /// On-device: the speech worker decodes the audio with `request`'s model.
    Local {
        host: Arc<NativeSpeechHost>,
        /// `None` when the model is not installed (the worker reports it missing). Boxed: it is
        /// much larger than the cloud routes.
        request: Option<Box<LocalTranscribeRequest>>,
    },
}

/// The on-device engines (`main/services/local-speech.ts`): the speech worker supervisor and the
/// folders it reads. The worker is this app's own executable started with
/// [`aiden_voice_native::WORKER_FLAG`], so the engines' native libraries never load in the UI
/// process, and retiring the worker returns their memory.
pub struct LocalVoice {
    /// The worker supervisor.
    pub host: Arc<NativeSpeechHost>,
    /// `userData/voice-models` (`local-speech-models.ts` `root`).
    pub models_root: PathBuf,
    /// The bundled Silero VAD model.
    pub vad_model_path: PathBuf,
    /// Engine statuses a background probe found, for the Settings page.
    probed: Arc<Mutex<Vec<(SpeechModelFamily, NativeEngineStatus)>>>,
    probing: Arc<Mutex<Vec<SpeechModelFamily>>>,
    /// NOTE S-final3: the ported idle unload policy (`LocalSpeechIdleUnloader`): every use of
    /// the on-device model holds a lease; the last lease ending arms the unload timer
    /// (`localVoiceIdleUnloadMinutes`), a new lease cancels it, and firing retires the worker.
    pub idle: Arc<Mutex<IdleUnload>>,
    /// The catalog the manager offers: `speechModelsForHost(process.platform, process.arch)`
    /// (tests swap in loopback entries).
    pub catalog: Vec<aiden_voice::local_speech::downloads::DownloadModelSpec>,
    /// Downloads running now: their manager (for Cancel) and latest `localModels:progress`.
    downloads: Arc<Mutex<std::collections::BTreeMap<String, ActiveDownload>>>,
    /// NOTE S-final3: deletes running off the UI thread, and the ones that finished
    /// (`deleteLocalSpeechModel` is async in TS; the card shows a spinner meanwhile).
    deletes: Arc<Mutex<DeleteJobs>>,
    /// Latest [`LocalSpeechStateEvent`] emitted by [`NativeSpeechHost`]'s `LocalSpeechModelState`.
    model_state: Arc<Mutex<Option<LocalSpeechStateEvent>>>,
    /// The latest state of each model: a warm-up may start loading one before a capture ends.
    model_states: ModelStates,
    /// Coalescing flags for [`LocalVoicePreloader`] background passes.
    preload_running: Arc<AtomicBool>,
    preload_again: Arc<AtomicBool>,
}

type ModelStates = Arc<Mutex<std::collections::HashMap<String, LocalSpeechModelLifecycle>>>;

/// `useSlowModelLoad`: "Loading model…" while a transcription waits for an on-device model whose
/// load outlasts the grace period. The pill and the composer mic share it.
#[derive(Default)]
struct SlowModelLoad {
    watch: Option<(String, aiden_voice::slow_model_load::SlowModelLoadNotice)>,
}

impl SlowModelLoad {
    /// Starts waiting for `voice`'s transcription; only an on-device model loads here.
    fn begin(&mut self, voice: Option<&VoiceProviderResolution>, states: &ModelStates, now_ms: u64) {
        self.watch = match voice {
            Some(VoiceProviderResolution::ReadyLocal { model_id, .. }) => Some((model_id.clone(), Default::default())),
            _ => None,
        };
        self.poll(states, now_ms);
    }

    /// Feeds the model's latest state and the clock; true when the notice appears.
    fn poll(&mut self, states: &ModelStates, now_ms: u64) -> bool {
        let Some((model_id, notice)) = &mut self.watch else { return false };
        if let Some(state) = states.lock().unwrap_or_else(PoisonError::into_inner).get(model_id) {
            notice.observe(state, now_ms);
        }
        notice.tick(now_ms)
    }

    /// The result arrived or the operation ended.
    fn end(&mut self) {
        self.watch = None;
    }

    fn loading(&self) -> bool {
        self.watch.as_ref().is_some_and(|(_, notice)| notice.shown())
    }
}

/// The idle unloader and the timer the UI clock runs for it.
#[derive(Default)]
pub struct IdleUnload {
    unloader: aiden_voice::local_speech::idle_unload::LocalSpeechIdleUnloader,
    /// A revision waiting to be armed with the current setting (the last lease ended, or the
    /// setting changed), read on the UI thread.
    pending_arm: Option<u64>,
    /// When the armed timer fires, in clock ms.
    deadline: Option<u64>,
}

/// A held model lease; ends (once) through [`IdleUnload::end`].
pub struct ModelLease {
    idle: Arc<Mutex<IdleUnload>>,
    lease: aiden_voice::local_speech::idle_unload::IdleLease,
}

impl ModelLease {
    /// `withModelLease`'s start: cancels a pending unload.
    pub fn begin(idle: &Arc<Mutex<IdleUnload>>) -> Self {
        let mut state = idle.lock().unwrap_or_else(PoisonError::into_inner);
        state.deadline = None;
        let lease = state.unloader.begin();
        Self { idle: Arc::clone(idle), lease }
    }
}

impl Drop for ModelLease {
    /// `withModelLease`'s end: the last lease asks the UI to arm the timer.
    fn drop(&mut self) {
        let mut state = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(revision) = state.unloader.end(&mut self.lease) {
            state.pending_arm = Some(revision);
            state.deadline = None;
        }
    }
}

/// Model deletes in flight and the results waiting for the UI.
#[derive(Default)]
struct DeleteJobs {
    running: std::collections::BTreeSet<String>,
    finished: Vec<(String, Result<(), String>)>,
}

/// One running model download.
struct ActiveDownload {
    manager: Arc<SpeechModelManager>,
    progress: Option<aiden_voice::local_speech::downloads::DownloadProgress>,
}

impl LocalVoice {
    /// The engines for this app: the worker is `exe` with the worker flag and the transcribe.cpp
    /// library this build finds (`TRANSCRIBE_LIBRARY`, the packaged copy, or the checkout's).
    fn for_app(user_data: &Path) -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        #[allow(clippy::disallowed_methods, reason = "the TS worker honours TRANSCRIBE_LIBRARY the same way")]
        let override_library = std::env::var_os("TRANSCRIBE_LIBRARY").map(PathBuf::from);
        let library = aiden_voice_native::library::find_transcribe_library(override_library.as_deref(), &exe);
        let mut args = vec![std::ffi::OsString::from(aiden_voice_native::WORKER_FLAG)];
        args.extend(library.map(PathBuf::into_os_string));
        let vad_model_path = aiden_voice_native::library::vad_model_path(&exe);
        Self::with_command(user_data, SpeechWorkerCommand { program: exe, args }, vad_model_path)
    }

    /// The engines with an explicit worker command (tests start the real app binary).
    pub fn with_command(user_data: &Path, command: SpeechWorkerCommand, vad_model_path: PathBuf) -> Self {
        let host = Arc::new(NativeSpeechHost::new(command));
        let model_state: Arc<Mutex<Option<LocalSpeechStateEvent>>> = Arc::default();
        let sink = Arc::clone(&model_state);
        let model_states = ModelStates::default();
        let states = Arc::clone(&model_states);
        host.on_model_state(move |event| {
            states.lock().unwrap_or_else(PoisonError::into_inner).insert(event.model_id.clone(), event.state.clone());
            *sink.lock().unwrap_or_else(PoisonError::into_inner) = Some(event.clone());
        });
        Self {
            host,
            models_root: voice_models_root(user_data),
            vad_model_path,
            probed: Arc::default(),
            probing: Arc::default(),
            idle: Arc::default(),
            catalog: {
                let (platform, arch) = aiden_voice_native::library::host_platform();
                let host = aiden_voice::local_speech::catalog::SpeechModelHost { platform, arch };
                aiden_voice::local_speech::catalog::speech_models_for_host(host)
                    .into_iter()
                    .map(aiden_voice::local_speech::downloads::DownloadModelSpec::from)
                    .collect()
            },
            downloads: Arc::default(),
            deletes: Arc::default(),
            model_state,
            model_states,
            preload_running: Arc::new(AtomicBool::new(false)),
            preload_again: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Writes worker crashes, and why an engine cannot start, to the app's log
    /// (`warn("worker crashed", …)`). Never a transcript.
    fn log_to(&self, journal: &Arc<Journal>) {
        fn warn(journal: &Journal, message: &str, details: &Value) {
            let details = aiden_json::to_string(details);
            eprintln!("[local-speech] {message} {details}");
            let values = [LegacyValue::Text(message.to_owned()), LegacyValue::Text(details)];
            journal.write_legacy(Level::Warn, "local-speech", &values, false);
        }
        let crashes = Arc::clone(journal);
        self.host.on_crash(move |attempt, stderr| {
            let details = aiden_json::json!({ "attempt": attempt, "stderr": stderr.join("\n") });
            warn(&crashes, "worker crashed", &details);
        });
        let unavailable = Arc::clone(journal);
        self.host.on_engine_unavailable(move |reason| {
            warn(&unavailable, "engine unavailable", &aiden_json::json!({ "reason": reason }));
        });
    }

    /// Latest [`LocalSpeechStateEvent`] published by `LocalSpeechModelState`.
    #[must_use]
    pub fn last_model_state(&self) -> Option<LocalSpeechStateEvent> {
        self.model_state.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// `engineStatus` for `family`, probing a worker now (the press path waits like TS does).
    pub fn engine_status(&self, family: SpeechModelFamily) -> NativeEngineStatus {
        if let Some(known) = self.known_status(family) {
            return known;
        }
        let status = self.host.engine_status(family);
        self.probed.lock().unwrap_or_else(PoisonError::into_inner).push((family, status.clone()));
        status
    }

    /// The status a probe already found, without starting one.
    pub fn known_status(&self, family: SpeechModelFamily) -> Option<NativeEngineStatus> {
        self.probed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(f, _)| *f == family)
            .map(|(_, s)| s.clone())
    }

    /// Probes `family` off the UI thread (the Settings page shows "Checking…" meanwhile);
    /// `done` runs on the worker thread when the answer is in.
    pub fn probe_in_background(&self, family: SpeechModelFamily, done: impl FnOnce() + Send + 'static) {
        {
            let mut probing = self.probing.lock().unwrap_or_else(PoisonError::into_inner);
            if probing.contains(&family) || self.known_status(family).is_some() {
                return;
            }
            probing.push(family);
        }
        let host = Arc::clone(&self.host);
        let probed = Arc::clone(&self.probed);
        let probing = Arc::clone(&self.probing);
        std::thread::spawn(move || {
            let status = host.engine_status(family);
            probed.lock().unwrap_or_else(PoisonError::into_inner).push((family, status));
            probing.lock().unwrap_or_else(PoisonError::into_inner).retain(|f| *f != family);
            done();
        });
    }

    /// The model manager over [`Self::models_root`] and this host's catalog.
    pub fn models(&self) -> SpeechModelManager {
        let mut options = SpeechModelManagerOptions::new(self.models_root.clone());
        options.catalog = Some(self.catalog.clone());
        SpeechModelManager::new(options)
    }

    /// `localVoice:downloadModel`: downloads on a worker thread, publishing progress for the
    /// model manager; `done` gets the result. Only a user's Download press starts one.
    pub fn start_download(&self, model_id: &str, done: impl FnOnce(Result<(), String>) + Send + 'static) -> bool {
        let mut downloads = self.downloads.lock().unwrap_or_else(PoisonError::into_inner);
        if downloads.contains_key(model_id) {
            return false;
        }
        let mut options = SpeechModelManagerOptions::new(self.models_root.clone());
        options.catalog = Some(self.catalog.clone());
        let shared = Arc::clone(&self.downloads);
        options.progress = Some(Arc::new(move |progress: aiden_voice::local_speech::downloads::DownloadProgress| {
            if let Some(entry) = shared.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&progress.model_id) {
                entry.progress = Some(progress);
            }
        }));
        let manager = Arc::new(SpeechModelManager::new(options));
        downloads.insert(model_id.to_owned(), ActiveDownload { manager: Arc::clone(&manager), progress: None });
        drop(downloads);
        let shared = Arc::clone(&self.downloads);
        let id = model_id.to_owned();
        std::thread::spawn(move || {
            let result = manager.download_model(&id);
            shared.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
            done(result);
        });
        true
    }

    /// `localVoice:cancelDownload`: stops a running download (its partial file stays for resume).
    pub fn cancel_download(&self, model_id: &str) -> bool {
        let manager =
            self.downloads.lock().unwrap_or_else(PoisonError::into_inner).get(model_id).map(|d| Arc::clone(&d.manager));
        manager.is_some_and(|m| m.cancel_download(model_id))
    }

    /// The latest progress of every running download, as the model manager shows it.
    pub fn download_progress(
        &self,
    ) -> std::collections::BTreeMap<String, aiden_feature_voice::local_voice::ModelDownloadProgressView> {
        use aiden_feature_voice::local_voice::{ModelDownloadPhase, ModelDownloadProgressView};
        use aiden_voice::local_speech::downloads::DownloadPhase;
        self.downloads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(id, d)| {
                let view = d.progress.as_ref().map_or_else(ModelDownloadProgressView::default, |p| {
                    let phase = match p.phase {
                        DownloadPhase::Download => ModelDownloadPhase::Download,
                        DownloadPhase::Verify => ModelDownloadPhase::Verify,
                        DownloadPhase::Extract => ModelDownloadPhase::Extract,
                    };
                    ModelDownloadProgressView { percentage: p.percentage, phase }
                });
                (id.clone(), view)
            })
            .collect()
    }

    /// Whether any download is running.
    pub fn downloading(&self) -> bool {
        !self.downloads.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
    }

    /// `deleteLocalSpeechModel` off the UI thread: the worker holding the model is released (and
    /// has exited) before its files go, and no speech request runs in between. The result waits for
    /// [`Self::take_finished_deletes`].
    pub fn start_delete(&self, model_id: &str) -> bool {
        let mut jobs = self.deletes.lock().unwrap_or_else(PoisonError::into_inner);
        if !jobs.running.insert(model_id.to_owned()) {
            return false;
        }
        drop(jobs);
        let (host, manager, jobs, id) =
            (Arc::clone(&self.host), self.models(), Arc::clone(&self.deletes), model_id.to_owned());
        let idle = Arc::clone(&self.idle);
        std::thread::spawn(move || {
            let result = delete_local_speech_model(&host, &idle, &manager, &id);
            let mut jobs = jobs.lock().unwrap_or_else(PoisonError::into_inner);
            jobs.running.remove(&id);
            jobs.finished.push((id, result));
        });
        true
    }

    /// Model ids deleting now.
    pub fn deleting(&self) -> Vec<String> {
        self.deletes.lock().unwrap_or_else(PoisonError::into_inner).running.iter().cloned().collect()
    }

    /// Deletes that finished since the last call, with their results.
    pub fn take_finished_deletes(&self) -> Vec<(String, Result<(), String>)> {
        std::mem::take(&mut self.deletes.lock().unwrap_or_else(PoisonError::into_inner).finished)
    }

    /// `reconfigureIdleUnload`: the idle setting changed; re-arm from now when nothing is in
    /// flight and a model is loaded.
    pub fn reconfigure_idle(&self) {
        let mut state = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(revision) = state.unloader.begin_reconfigure() {
            state.pending_arm = Some(revision);
            state.deadline = None;
        }
    }

    /// Arms a pending revision with `idle_ms` (`None` never unloads) and fires the timer when it
    /// is due, retiring the worker. Returns how long until the timer is due.
    pub fn poll_idle_unload(&self, now_ms: u64, idle_ms: impl FnOnce() -> Option<u64>) -> Option<Duration> {
        let mut state = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(revision) = state.pending_arm.take() {
            state.unloader.finish_arm(revision, idle_ms());
            state.deadline = state.unloader.armed_delay_ms().map(|ms| now_ms.saturating_add(ms));
        }
        let at = state.deadline?;
        if now_ms < at {
            return Some(Duration::from_millis(at - now_ms));
        }
        state.deadline = None;
        if state.unloader.fire_timer() {
            // Asking the host anything can wait for the request in progress.
            let host = Arc::clone(&self.host);
            std::thread::spawn(move || {
                if host.held_model_id().is_some() {
                    host.release();
                }
            });
        }
        None
    }

    /// Whether the idle timer is armed (tests and diagnostics).
    pub fn idle_unload_armed(&self) -> bool {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner).deadline.is_some()
    }
}

/// `deleteLocalSpeechModel`: releases `model_id` and removes its files while the speech lane is
/// held, so a queued warm-up or live preview cannot load it in between. Waits for the request in
/// progress, so never on the UI thread.
pub(crate) fn delete_local_speech_model(
    host: &NativeSpeechHost,
    idle: &Mutex<IdleUnload>,
    manager: &SpeechModelManager,
    model_id: &str,
) -> Result<(), String> {
    host.with_model_released(model_id, || {
        if host.held_model_id().is_none() {
            let mut state = idle.lock().unwrap_or_else(PoisonError::into_inner);
            if state.unloader.in_flight() == 0 {
                state.unloader.forget();
            }
        }
        manager.delete_model(model_id)
    })
    .map_err(|stopped| stopped.to_string())?
}

/// `userData/voice-models`, where the TS app keeps on-device models.
pub fn voice_models_root(user_data: &Path) -> PathBuf {
    user_data.join("voice-models")
}

/// The installed model `model_id` and the request a transcription with the saved settings makes
/// (`transcribeAudio`'s `LocalSpeechTranscribeInput`).
fn local_request(local: &LocalVoice, settings: &Object, model_id: &str) -> Option<LocalTranscribeRequest> {
    let spec = *aiden_voice::local_speech::catalog::speech_model(model_id)?;
    let installed = local.models().list_models().into_iter().any(|m| m.id == model_id && m.installed);
    if !installed {
        return None;
    }
    let (language, _) = aiden_voice::local_speech::catalog::effective_language(
        &spec,
        settings.get("voiceLanguage").and_then(Value::as_str),
    );
    Some(LocalTranscribeRequest {
        spec,
        model_directory: local.models_root.join(model_id).to_string_lossy().into_owned(),
        language,
        translate: settings.get("voiceTranslateToEnglish").and_then(Value::as_bool) == Some(true),
        // `voiceTrimSilenceEnabled`: on unless saved off.
        trim_silence: settings.get("voiceTrimSilence").and_then(Value::as_bool) != Some(false),
        vad_model_path: local.vad_model_path.to_string_lossy().into_owned(),
        vocabulary: aiden_voice::vocabulary::dictation_vocabulary_from_settings(
            settings.get("dictationVocabulary"),
            settings.get("dictationDictionary"),
        ),
    })
}

/// The OS boundary dictation drives: paste delivery into the focused app (`deliverTranscript`)
/// and the hold-to-talk key watcher (`watchMacKeyUntilUp`). Production runs `osascript`; tests
/// install a system that stands in for the OS boundary only.
pub trait DictationPaster: Send {
    /// Deliver `text` (paste, or copy with a reason).
    fn deliver(&mut self, text: &str, clipboard: &mut Vec<String>) -> PasteDeliveryResult;
    /// `deliverTranscript` with the saved settings (Linux reads `dictationLinuxPasteMethod`).
    ///
    /// # Errors
    /// The text reached neither the focused app nor the clipboard; the pill shows the message.
    fn deliver_with_settings(
        &mut self,
        text: &str,
        clipboard: &mut Vec<String>,
        _settings: &Object,
    ) -> Result<PasteDeliveryResult, String> {
        Ok(self.deliver(text, clipboard))
    }
    /// Spawns the key-release watcher `watch_mac_key_until_up` asked for.
    ///
    /// # Errors
    /// The spawn failure.
    fn spawn_key_watch(
        &mut self,
        program: &str,
        args: &[String],
        sink: aiden_voice::key_state::KeyWatchSink,
    ) -> Result<Box<dyn aiden_voice::key_state::KeyWatchChild>, String> {
        spawn_watch_process(program, args, sink)
    }
    /// `accessibility.isTrusted` (`isTrustedAccessibilityClient(false)`): never prompts.
    ///
    /// # Errors
    /// The probe failed.
    fn accessibility_trusted(&self) -> Result<bool, String> {
        Ok(false)
    }
    /// `accessibility.request`: shows macOS's prompt when Aiden isn't trusted yet.
    ///
    /// # Errors
    /// The request failed.
    fn request_accessibility(&mut self) -> Result<bool, String> {
        Ok(false)
    }
}

/// An `osascript` key watcher: a thread waits for its exit and reports it to the sink.
struct WatchProcess {
    child: Arc<Mutex<std::process::Child>>,
    done: Arc<std::sync::atomic::AtomicBool>,
}

impl aiden_voice::key_state::KeyWatchChild for WatchProcess {
    fn kill(&mut self) {
        // Already exited is fine: the watcher only needs it gone.
        self.child.lock().unwrap_or_else(PoisonError::into_inner).kill().ok();
    }
    fn is_done(&self) -> bool {
        self.done.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn spawn_watch_process(
    program: &str,
    args: &[String],
    sink: aiden_voice::key_state::KeyWatchSink,
) -> Result<Box<dyn aiden_voice::key_state::KeyWatchChild>, String> {
    let child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn_locked()
        .map_err(|e| e.to_string())?;
    let child = Arc::new(Mutex::new(child));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (waiting, finished) = (Arc::clone(&child), Arc::clone(&done));
    // An OS-process watcher, not app timing: it polls `try_wait` so `kill` can take the lock.
    #[allow(clippy::disallowed_methods, reason = "polls an OS child process off the main thread")]
    std::thread::spawn(move || {
        loop {
            let status = waiting.lock().unwrap_or_else(PoisonError::into_inner).try_wait();
            match status {
                Ok(Some(status)) => {
                    finished.store(true, std::sync::atomic::Ordering::SeqCst);
                    sink.emit_exit(status.code());
                    return;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => {
                    finished.store(true, std::sync::atomic::Ordering::SeqCst);
                    sink.emit_error();
                    return;
                }
            }
        }
    });
    Ok(Box::new(WatchProcess { child, done }))
}

/// A hold-to-talk watcher's answer, applied on the main thread.
#[derive(Clone, Debug, PartialEq, Eq)]
enum HoldEvent {
    Released,
    Failed,
    /// The desktop's shortcut was already up when this operation started to watch it.
    DesktopReleased(String),
}

/// The platform paster: macOS Accessibility paste with the Secure Input probe, Linux keystroke
/// paste (`linuxPaster()`), else copy.
#[derive(Default)]
pub struct SystemPaster {
    /// `linuxPaster()`: made on the first Linux delivery, then kept for its tool caches.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "only Linux pastes with keystroke tools"))]
    linux: Option<crate::dictation_linux::SharedLinuxPaster>,
}

#[cfg(target_os = "macos")]
struct MacPasteDeps<'a> {
    clipboard: &'a mut Vec<String>,
}

#[cfg(target_os = "macos")]
impl paste::PasteDeps for MacPasteDeps<'_> {
    fn write_clipboard(&mut self, text: &str) {
        self.clipboard.push(text.to_owned());
    }
    fn is_accessibility_trusted(&self) -> bool {
        // `systemPreferences.isTrustedAccessibilityClient(false)`: never prompts. The probe runs
        // as Aiden's child, so TCC answers for Aiden.
        aiden_voice::paste::run_jxa(
            "ObjC.import('ApplicationServices'); ObjC.bindFunction('AXIsProcessTrusted', ['bool', []]); $.AXIsProcessTrusted() ? 'yes' : 'no';",
        )
        .is_ok_and(|out| out.trim() == "yes")
    }
    fn is_secure_input_active(&mut self) -> Result<bool, String> {
        aiden_voice::paste::detect_mac_secure_input(aiden_voice::paste::run_jxa)
    }
    fn paste_with_preserved_clipboard(&mut self, text: &str) -> Result<bool, paste::PasteTransactionError> {
        aiden_voice::paste::run_atomic_mac_paste(text, |script, args| {
            let mut osascript = std::process::Command::new("/usr/bin/osascript");
            osascript.arg("-e").arg(script).arg("--").args(args);
            // One stopped after it pressed the keys has said so on its errors, which are kept.
            let out = aiden_core::bounded_output(&mut osascript, Duration::from_secs(5), 1024 * 1024)
                .map_err(|e| aiden_voice::paste::OsascriptError { message: e.to_string(), stderr: String::new() })?;
            if out.success() {
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            } else {
                let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
                Err(aiden_voice::paste::OsascriptError { message: stderr.trim().to_owned(), stderr })
            }
        })
    }
}

/// `ACCESSIBILITY_SETTINGS_URL` (`main/platform.ts`).
pub const ACCESSIBILITY_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

impl DictationPaster for SystemPaster {
    #[cfg(target_os = "macos")]
    fn accessibility_trusted(&self) -> Result<bool, String> {
        aiden_voice::paste::run_jxa(
            "ObjC.import('ApplicationServices'); ObjC.bindFunction('AXIsProcessTrusted', ['bool', []]); $.AXIsProcessTrusted() ? 'yes' : 'no';",
        )
        .map(|out| out.trim() == "yes")
    }
    #[cfg(target_os = "macos")]
    fn request_accessibility(&mut self) -> Result<bool, String> {
        if self.accessibility_trusted()? {
            return Ok(true);
        }
        // `isTrustedAccessibilityClient(true)`: macOS shows its prompt and answers at once; the
        // row re-checks when the user comes back (`Check again`).
        aiden_voice::paste::run_jxa(
            "ObjC.import('ApplicationServices'); ObjC.import('Foundation'); ObjC.bindFunction('AXIsProcessTrustedWithOptions', ['bool', ['id']]); $.AXIsProcessTrustedWithOptions($.NSDictionary.dictionaryWithObjectForKey($.kCFBooleanTrue, 'AXTrustedCheckOptionPrompt')) ? 'yes' : 'no';",
        )
        .map(|out| out.trim() == "yes")
    }
    #[cfg(target_os = "macos")]
    fn deliver(&mut self, text: &str, clipboard: &mut Vec<String>) -> PasteDeliveryResult {
        paste::paste_transcript(text, &mut MacPasteDeps { clipboard })
    }
    #[cfg(target_os = "linux")]
    fn deliver_with_settings(
        &mut self,
        text: &str,
        _clipboard: &mut Vec<String>,
        settings: &Object,
    ) -> Result<PasteDeliveryResult, String> {
        let method =
            aiden_voice::preferences::resolve_dictation_linux_paste_method(settings.get("dictationLinuxPasteMethod"));
        self.linux
            .get_or_insert_with(|| {
                crate::dictation_linux::SharedLinuxPaster::new(Arc::new(aiden_core::SystemClock::new()))
            })
            .deliver(text, method)
    }
    #[cfg(not(target_os = "macos"))]
    fn deliver(&mut self, text: &str, clipboard: &mut Vec<String>) -> PasteDeliveryResult {
        // Linux pastes through `deliver_with_settings`; every other platform copies, as
        // `deliverTranscript` does without accessibility paste.
        clipboard.push(text.to_owned());
        PasteDeliveryResult {
            outcome: paste::PasteOutcome::Copied,
            reason: Some(paste::DictationCopiedReason::PasteUnavailable),
            message: Some("Copied — automatic paste is not available on this system.".to_owned()),
        }
    }
}

/// The coordinator's ports over the app (`new DictationCoordinator({...})` in `dictation.ts`).
pub struct DesktopDictationDeps {
    clock: Arc<dyn Clock>,
    /// Broadcasts not yet applied to the recorder and the pill.
    outbox: Vec<DictationStatePayload>,
    /// Whether the pill should be on screen.
    pill_visible: bool,
    timers: Vec<(TimerId, u64)>,
    next_timer: u64,
    /// The settings read at the start of this call into the coordinator.
    settings: Object,
    /// The per-press resolution shared by `resolve_voice` and `warm_up`
    /// (`createPressVoiceCheck`); `toggle` prepares it from the live settings.
    voice: PressVoiceCheck<PreparedVoice>,
    history_dir: PathBuf,
    paster: Box<dyn DictationPaster>,
    /// `dictationPlatformBehavior()`.
    platform: aiden_voice::platform::DictationPlatformBehavior,
    /// The bound `dictation.toggle` accelerator, read at press.
    binding: Option<String>,
    hold_watch: Option<aiden_voice::key_state::KeyWatchHandle>,
    hold_tx: Sender<HoldEvent>,
    /// Linux XDG GlobalShortcuts portal supervisor (`LinuxDictationPortal`).
    portal: Arc<LinuxPortalHost>,
    /// `linuxPortalPressed`: the desktop's shortcut is down.
    portal_pressed: bool,
    /// The operation that ends when the desktop's shortcut comes up (`linuxReleaseListeners`).
    release_watch: Option<String>,
    /// Text to put on the clipboard (`tx.copy`) on the next poll.
    clipboard: Vec<String>,
    /// The cleanup answer computed beside the transcript: (raw, cleaned).
    cleaned: Option<(String, String)>,
    /// Errors the coordinator logged (`logger.error("dictation", …)`).
    pub logs: Vec<String>,
}

impl DesktopDictationDeps {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.now_ms()).unwrap_or_default()
    }
}

/// Gemini voice waiting on Google's key (`geminiAuthOpen` + `BuiltinProviderEditor.onSaved`).
#[derive(Clone, Debug)]
pub struct GeminiKeySetup {
    /// The access chosen in the disclosure.
    pub scope: String,
    /// Whether Google's setup dialog has been opened.
    pub opened: bool,
}

/// Opens Google's key setup for a pending Gemini voice setup, then saves the voice setup once
/// the dialog closes with a key (a cancelled setup saves nothing).
fn poll_gemini_key_setup(s: &mut App, tx: &mut rune::Tx) -> bool {
    let Some(pending) = s.dictation.gemini_key_setup.clone() else { return false };
    let google_id = aiden_shared::google_provider::GOOGLE_PROVIDER_ID;
    if !pending.opened {
        let Some(google) = s.providers.list.iter().find(|p| p.id == google_id).cloned() else {
            s.dictation.gemini_key_setup = None;
            s.voice_ui.voice_input.gemini_error =
                Some("Google provider details are not available yet. Try again in a moment.".to_owned());
            s.voice_ui.voice_input.gemini_disclosure_open = true;
            return true;
        };
        aiden_feature_providers::dialogs::open_builtin_setup(s, &google, Some("api_key"), tx);
        if let Some(d) = s.providers_ui.builtin.as_mut() {
            d.allow_no_chat_model = true;
        }
        s.dictation.gemini_key_setup = Some(GeminiKeySetup { opened: true, ..pending });
        return true;
    }
    if s.providers_ui.builtin.is_some() {
        return false;
    }
    s.dictation.gemini_key_setup = None;
    if s.providers.list.iter().any(|p| p.id == google_id && p.has_key) {
        crate::hosts::voice::confirm_gemini_voice_setup(s, &pending.scope);
    }
    true
}

/// The resolution `toggle` computed from the live settings for the press it is about to make.
pub struct PreparedVoice(
    Option<VoiceProviderResolution>,
    Option<(Arc<NativeSpeechHost>, LocalTranscribeRequest, Arc<Mutex<IdleUnload>>)>,
);

impl PressVoiceCheckDeps for PreparedVoice {
    fn resolve(&mut self) -> Result<VoiceProviderResolution, String> {
        self.0.take().ok_or_else(|| "The voice provider was not resolved for this press.".to_owned())
    }
    /// `warmLocalVoice`: load the press's on-device model in the worker while the user speaks,
    /// so the decode after release does not pay the load (best effort; the transcription
    /// reports the actionable error).
    fn warm_local(&mut self, model_id: &str) {
        if let Some((host, request, idle)) = self.1.take().filter(|(_, r, _)| r.spec.id == model_id) {
            // NOTE S-final3: warming holds a model lease (`withModelLease`), so the idle timer waits.
            let lease = ModelLease::begin(&idle);
            std::thread::spawn(move || {
                host.warm(&request.spec, &request.model_directory, request.language.as_deref()).ok();
                drop(lease);
            });
        }
    }
}

/// History store over the profile's `dictation-history` folder with the live policy.
pub fn history_store(user_data: &Path, clock: Arc<dyn Clock>, policy: DictationHistoryPolicy) -> DictationHistoryStore {
    DictationHistoryStore::new(DictationHistoryStoreDeps {
        directory: user_data.join("dictation-history"),
        now: Arc::new(move || u64::try_from(clock.now_ms()).unwrap_or_default()),
        policy: Arc::new(move || policy),
        on_change: None,
        limits: PruneLimits::default(),
    })
}

impl DictationCoordinatorDeps for DesktopDictationDeps {
    fn show_pill(&mut self) -> Result<bool, String> {
        self.pill_visible = true;
        // The pill draws from the main app's state, so it is ready as soon as it shows.
        Ok(false)
    }
    fn hide_pill(&mut self) {
        self.pill_visible = false;
    }
    fn destroy_pill(&mut self) {
        self.pill_visible = false;
    }
    fn broadcast(&mut self, payload: DictationStatePayload) {
        self.outbox.push(payload);
    }
    fn paste(&mut self, text: &str) -> Result<PasteDeliveryResult, String> {
        self.paster.deliver_with_settings(text, &mut self.clipboard, &self.settings)
    }
    fn set_timer(&mut self, _kind: CoordinatorTimerKind, delay_ms: u64) -> TimerId {
        self.next_timer += 1;
        let id = TimerId(self.next_timer);
        let due = self.now_ms().saturating_add(delay_ms);
        self.timers.push((id, due));
        id
    }
    fn clear_timer(&mut self, id: TimerId) {
        self.timers.retain(|(t, _)| *t != id);
    }
    fn on_analytics(&mut self, event: VoiceUsedEvent) {
        aiden_analytics::feature_reports::report_voice_used(event.mode, event.engine);
    }
    fn log_error(&mut self, message: &str, error: &str) {
        self.logs.push(format!("{message} {error}"));
    }
    fn now(&self) -> u64 {
        self.now_ms()
    }
    fn get_activation_mode(&mut self) -> DictationActivationMode {
        // Linux reports releases only while the portal bound a hold shortcut; macOS watches the
        // physical key.
        let linux_hold = self.portal.active();
        if linux_hold {
            self.settings.insert("dictationHoldToTalk", Value::Bool(true));
        }
        resolve_dictation_activation_mode(&self.settings, linux_hold || self.platform.hold_to_talk)
    }
    fn has_desktop_release_watch(&self) -> bool {
        self.portal.active()
    }
    /// `subscribeLinuxDictationRelease`.
    fn start_desktop_release_watch(&mut self, operation_id: &str) -> Result<bool, String> {
        if !self.portal.active() {
            return Ok(false);
        }
        self.release_watch = Some(operation_id.to_owned());
        if !self.portal_pressed {
            self.hold_tx.send(HoldEvent::DesktopReleased(operation_id.to_owned())).ok();
        }
        Ok(true)
    }
    fn get_hold_key_code(&mut self) -> Option<u8> {
        if !self.platform.hold_to_talk {
            return None;
        }
        aiden_voice::keycode::accelerator_primary_mac_key_code(self.binding.as_deref())
    }
    fn start_hold_watch(&mut self, key_code: u8) -> Result<bool, String> {
        if !self.platform.hold_to_talk {
            return Ok(false);
        }
        if let Some(previous) = self.hold_watch.take() {
            previous.stop();
        }
        let (release, failed) = (self.hold_tx.clone(), self.hold_tx.clone());
        let paster = &mut self.paster;
        let handle = aiden_voice::key_state::watch_mac_key_until_up(
            u16::from(key_code),
            move || {
                release.send(HoldEvent::Released).ok();
            },
            Some(move || {
                failed.send(HoldEvent::Failed).ok();
            }),
            |program, args, sink| paster.spawn_key_watch(program, args, sink),
        );
        let active = handle.is_some();
        self.hold_watch = handle;
        Ok(active)
    }
    fn stop_hold_watch(&mut self) {
        self.release_watch = None;
        if let Some(handle) = self.hold_watch.take() {
            handle.stop();
        }
    }
    fn resolve_voice(&mut self) -> Result<VoiceResolutionCheck, String> {
        self.voice.resolve_voice()
    }
    fn warm_up(&mut self) {
        self.voice.warm_up();
    }
    fn apply_dictionary(&mut self, text: &str) -> Result<String, String> {
        let entries = parse_dictation_dictionary(self.settings.get("dictationDictionary").unwrap_or(&Value::Null));
        Ok(apply_dictation_dictionary(text, &entries))
    }
    fn should_cleanup(&mut self) -> bool {
        self.settings.get("dictationCleanup").and_then(Value::as_bool) == Some(true)
    }
    fn cleanup_transcript(&mut self, text: &str) -> Result<String, String> {
        match self.cleaned.take() {
            Some((raw, cleaned)) if raw.trim() == text.trim() => Ok(cleaned),
            _ => Ok(text.to_owned()),
        }
    }
    fn get_history_policy(&mut self) -> Option<DictationHistoryPolicy> {
        Some(resolve_dictation_history_policy(&self.settings))
    }
    fn record_history(&mut self, record: DictationHistoryRecord) -> Result<HistoryWriteResult, String> {
        let policy = resolve_dictation_history_policy(&self.settings);
        let store = DictationHistoryStore::new(DictationHistoryStoreDeps {
            directory: self.history_dir.clone(),
            now: {
                let clock = Arc::clone(&self.clock);
                Arc::new(move || u64::try_from(clock.now_ms()).unwrap_or_default())
            },
            policy: Arc::new(move || policy),
            on_change: None,
            limits: PruneLimits::default(),
        });
        store.record(record).map(HistoryWriteResult::Committed)
    }
}

/// Shared state between the main app and the pill window.
#[derive(Default)]
pub struct PillBridge {
    inner: Mutex<PillShared>,
}

#[derive(Default)]
struct PillShared {
    state: DictationPillState,
    visible: bool,
    commands: Vec<PillCommand>,
    pill_app: Option<rune::AppHandle<PillWindow>>,
    pill_window: Option<rune::WindowHandle>,
    main: Option<rune::AppHandle<App>>,
    /// The look the pill follows, from the first time it is needed.
    appearance: Option<PillAppearanceSync>,
}

/// A pill button press, handled by the main app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PillCommand {
    /// Stop recording.
    Stop,
    /// Retry the failed dictation.
    Retry,
    /// Dismiss / cancel.
    Dismiss,
}

impl PillBridge {
    fn lock(&self) -> std::sync::MutexGuard<'_, PillShared> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Attaches the Rune handles once `rune_app` has created the pill window.
    pub fn attach(
        &self,
        main: rune::AppHandle<App>,
        pill_app: rune::AppHandle<PillWindow>,
        pill_window: rune::WindowHandle,
    ) {
        let mut g = self.lock();
        g.main = Some(main);
        g.pill_app = Some(pill_app);
        g.pill_window = Some(pill_window);
    }

    /// The app's appearance or the system's preferences changed; a hidden pill follows too.
    pub fn follow_appearance(&self, config: &AppearanceConfig, system: SystemAppearance) {
        let app = {
            let mut g = self.lock();
            let sync = g.appearance.get_or_insert_with(|| PillAppearanceSync::start(None, system));
            let moved = sync.system_changed(system);
            if !(sync.changed(&config.to_value()) || moved) {
                return;
            }
            g.pill_app.clone()
        };
        if let Some(app) = app {
            app.wake();
        }
    }

    /// The pill stops following the app, which is quitting.
    pub fn stop_following(&self) {
        if let Some(sync) = self.lock().appearance.as_mut() {
            sync.stop();
        }
    }

    /// Publishes the pill's state and shows or hides its window. It takes the app's appearance
    /// before it shows, and never shows without one.
    fn publish(&self, state: &DictationPillState, visible: bool, config: &AppearanceConfig, system: SystemAppearance) {
        let (app, window, was_visible) = {
            let mut g = self.lock();
            if visible && !g.visible {
                let sync = g.appearance.get_or_insert_with(|| PillAppearanceSync::start(None, system));
                let read = sync.begin_read();
                sync.finish_read(read, Some(&config.to_value()));
            }
            let visible = visible && g.appearance.as_ref().is_some_and(PillAppearanceSync::ready);
            let changed = g.state != *state || g.visible != visible;
            let was_visible = g.visible;
            g.state = state.clone();
            g.visible = visible;
            if !changed {
                return;
            }
            (g.pill_app.clone(), g.pill_window.clone(), was_visible)
        };
        if let Some(window) = window
            && visible != was_visible
        {
            if visible {
                window.place(
                    rune::DisplayTarget::Primary,
                    rune::OverlayPlacement::Edge {
                        edge: rune::ScreenEdge::Bottom,
                        margin: PILL_BOTTOM_MARGIN,
                        align: rune::Align::Center,
                        inset: 0.0,
                    },
                );
                window.set_always_on_top(true);
                window.show();
            } else {
                window.hide();
            }
        }
        if let Some(app) = app {
            app.wake();
        }
    }

    fn send(&self, command: PillCommand) {
        let main = {
            let mut g = self.lock();
            g.commands.push(command);
            g.main.clone()
        };
        if let Some(main) = main {
            main.wake();
        }
    }

    fn drain(&self) -> Vec<PillCommand> {
        std::mem::take(&mut self.lock().commands)
    }
}

/// Follows the recording file the OS recorder is writing, as 16 kHz mono samples.
struct CaptureTail {
    path: PathBuf,
    /// The recording, once the recorder has created it.
    file: Option<std::fs::File>,
    /// Bytes of `path` already handed to `tail`.
    read_offset: u64,
    tail: WavStreamTail,
}

impl CaptureTail {
    fn new(path: PathBuf) -> Self {
        Self { path, file: None, read_offset: 0, tail: WavStreamTail::new() }
    }

    /// What was written since the last read, at most ten seconds of 16 kHz PCM16.
    fn read(&mut self) -> Result<Vec<i16>, String> {
        use std::io::{Read, Seek, SeekFrom};
        if self.file.is_none() {
            // The recorder creates the file when it starts; until then there is nothing to read.
            self.file = std::fs::File::open(&self.path).ok();
        }
        let Some(file) = self.file.as_mut() else { return Ok(Vec::new()) };
        let cap = aiden_voice::local_speech::live::MAX_LIVE_PREVIEW_PUSH_SAMPLES * 2;
        let mut buf = Vec::with_capacity(cap);
        let read = file
            .seek(SeekFrom::Start(self.read_offset))
            .and_then(|_| file.by_ref().take(cap as u64).read_to_end(&mut buf));
        if read.is_err() || buf.is_empty() {
            return Ok(Vec::new());
        }
        self.read_offset += buf.len() as u64;
        self.tail.push(&buf)
    }

    /// The samples of the finished recording `bytes` that [`Self::read`] had not reached.
    fn rest(mut self, bytes: &[u8]) -> Vec<i16> {
        let from = usize::try_from(self.read_offset).unwrap_or(usize::MAX);
        bytes.get(from..).map_or_else(Vec::new, |rest| self.tail.push(rest).unwrap_or_default())
    }

    /// Releases the open handle once the recording stopped; no more audio is read.
    fn close(&mut self) {
        self.file = None;
    }
}

/// A recording Gemini Live hears while it is made (`GeminiLiveCapture`).
struct GeminiLiveFeed {
    id: String,
    capture: CaptureTail,
}

/// A finished recording waiting for its Gemini Live transcript, or for the user to say whether
/// the recording itself may be sent.
struct HeldCapture {
    id: String,
    target: CaptureTarget,
    voice: Option<VoiceProviderResolution>,
    policy: Option<DictationHistoryAudioPolicy>,
    duration_seconds: f64,
    bytes: Vec<u8>,
    /// Live heard no words: sending the recording is a second paid request, so the user decides.
    awaiting_consent: bool,
}

pub use aiden_voice::gemini_recorded_retry::{GEMINI_RECORDED_RETRY_DESCRIPTION, GEMINI_RECORDED_RETRY_TITLE};
/// The pill's `fallback-consent` line.
const PILL_RECORDED_RETRY: &str = "Retry saved audio? May cost more.";

type LiveInvalidationListener = Box<dyn FnOnce() + Send>;
type LiveInvalidationEntry = (usize, LiveInvalidationListener);

/// A live dictation's `LivePreviewOwner`: published snapshots are delivered on a channel to the
/// UI poll loop (`voice:stream-text` to the dictation's document).
struct DictationLiveOwner {
    id: u64,
    document_id: String,
    updates: Sender<(String, LiveTranscriptSnapshot)>,
    alive: Arc<AtomicBool>,
    listeners: Arc<Mutex<Vec<LiveInvalidationEntry>>>,
    next_listener: AtomicUsize,
}

impl DictationLiveOwner {
    fn new(id: u64, document_id: &str, updates: Sender<(String, LiveTranscriptSnapshot)>) -> Arc<Self> {
        Arc::new(Self {
            id,
            document_id: document_id.to_owned(),
            updates,
            alive: Arc::new(AtomicBool::new(true)),
            listeners: Arc::new(Mutex::new(Vec::new())),
            next_listener: AtomicUsize::new(1),
        })
    }

    fn alive(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.alive)
    }

    /// `rendererDocumentOwner.destroy`: every invalidation listener fires once.
    #[cfg(test)]
    fn invalidate(&self) {
        self.alive.store(false, Ordering::SeqCst);
        let listeners: Vec<LiveInvalidationListener> = {
            let mut stored = self.listeners.lock().unwrap_or_else(PoisonError::into_inner);
            stored.drain(..).map(|(_, listener)| listener).collect()
        };
        for listener in listeners {
            listener();
        }
    }
}

impl LivePreviewOwner for DictationLiveOwner {
    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> String {
        self.document_id.clone()
    }

    fn send(&self, session_id: &str, snapshot: LiveTranscriptSnapshot) {
        self.updates.send((session_id.to_owned(), snapshot)).ok();
    }

    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        let token = self.next_listener.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).push((token, listener));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            listeners.lock().unwrap_or_else(PoisonError::into_inner).retain(|(existing, _)| *existing != token);
        })
    }
}

/// One desktop dictation's live session over [`LivePreviewManager`]: it owns the manager record,
/// pushes audio in order (re-decode previews run on a worker thread; a streaming model's
/// [`StreamingLiveSession`](aiden_voice::local_speech::live::StreamingLiveSession) is fed inline),
/// drains the snapshots its owner published, and hands a streaming session to the final
/// transcription or ends it cleanly.
struct LiveDictationSession {
    owner: Arc<dyn LivePreviewOwner>,
    manager: Arc<LivePreviewManager>,
    session_id: String,
    streaming: bool,
    started: bool,
    stopped: bool,
    alive: Arc<AtomicBool>,
    updates: Receiver<(String, LiveTranscriptSnapshot)>,
    preview_tx: Option<Sender<Vec<i16>>>,
}

impl LiveDictationSession {
    fn start(
        owner: Arc<DictationLiveOwner>,
        manager: Arc<LivePreviewManager>,
        model_id: &str,
        updates: Receiver<(String, LiveTranscriptSnapshot)>,
    ) -> Self {
        let alive = owner.alive();
        let owner_dyn: Arc<dyn LivePreviewOwner> = owner;
        let (session_id, streaming, started) = match manager.start(&owner_dyn, model_id) {
            Some(started) => (started.session_id, started.streaming, true),
            None => {
                alive.store(false, Ordering::SeqCst);
                (String::new(), false, false)
            }
        };
        let preview_tx = if started && !streaming {
            let (tx, rx) = channel::<Vec<i16>>();
            let pusher_owner = Arc::clone(&owner_dyn);
            let pusher_manager = Arc::clone(&manager);
            let pusher_id = session_id.clone();
            std::thread::spawn(move || {
                while let Ok(pcm) = rx.recv() {
                    pusher_manager.push(&pusher_owner, &pusher_id, &pcm);
                }
            });
            Some(tx)
        } else {
            None
        };
        Self { owner: owner_dyn, manager, session_id, streaming, started, stopped: false, alive, updates, preview_tx }
    }

    /// Appends captured audio for this owner's session.
    fn push(&mut self, pcm: &[i16]) {
        if self.stopped || !self.started || pcm.is_empty() || !self.alive.load(Ordering::SeqCst) {
            return;
        }
        if self.streaming {
            self.manager.push(&self.owner, &self.session_id, pcm);
        } else if let Some(tx) = &self.preview_tx {
            tx.send(pcm.to_vec()).ok();
        }
    }

    /// Ends the live session without a final transcription (cancel, invalid recording).
    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.alive.store(false, Ordering::SeqCst);
        self.preview_tx = None;
        if self.started {
            self.manager.stop_owner(&self.owner);
        }
    }

    /// Snapshots published since the last UI poll.
    fn drain_updates(&mut self) -> Vec<(String, LiveTranscriptSnapshot)> {
        let mut updates = Vec::new();
        while let Ok(update) = self.updates.try_recv() {
            updates.push(update);
        }
        updates
    }

    fn is_active(&self) -> bool {
        self.started && !self.stopped && self.alive.load(Ordering::SeqCst)
    }

    /// Ends the live session for the final transcription: a streaming model's active stream is
    /// transferred to [`finish_stream_or_batch`], while a preview (or a finished stream) stops and
    /// resolves through the batch decode.
    fn finish(
        &mut self,
        model_id: &str,
        pcm: Vec<i16>,
        batch: LiveBatchDecodeFn,
        signal: Option<LiveAbortSignal>,
        on_fallback: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> FinishOrBatchHandle {
        self.stopped = true;
        self.alive.store(false, Ordering::SeqCst);
        self.preview_tx = None;
        let stream = if self.started { self.manager.take_stream(&self.owner, model_id) } else { None };
        finish_stream_or_batch(stream, pcm, batch, signal, on_fallback)
    }
}

impl Drop for LiveDictationSession {
    fn drop(&mut self) {
        if !self.stopped && self.started {
            self.stopped = true;
            self.alive.store(false, Ordering::SeqCst);
            self.preview_tx = None;
            self.manager.stop_owner(&self.owner);
        }
    }
}

/// The settled result of [`LocalLiveFinish`]: a batch failure keeps its message because
/// [`finish_stream_or_batch`]'s batch callback can only report `Err(())`.
struct LocalLiveFinish {
    handle: FinishOrBatchHandle,
    batch_error: Arc<Mutex<Option<String>>>,
}

impl LocalLiveFinish {
    fn poll(&self) -> Option<Result<String, String>> {
        let outcome = self.handle.result()?;
        Some(match outcome {
            Ok(text) => Ok(text),
            Err(()) => {
                let error = self
                    .batch_error
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
                    .unwrap_or_else(|| "Transcription was cancelled.".to_owned());
                Err(error)
            }
        })
    }
}

#[allow(clippy::disallowed_methods, reason = "waits for the background local live finish on its worker thread")]
fn wait_for_local_live(finish: &LocalLiveFinish) -> Result<String, String> {
    loop {
        if let Some(outcome) = finish.poll() {
            return outcome;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The desktop's [`LiveStreamDriver`] over the speech worker (`NativeSpeechHost`): `start` warms
/// the streaming model and holds its idle-unload lease until finalize/cancel, each `feed` decodes
/// the audio captured so far through the speech lane as a published snapshot, and `finalize`
/// decodes the whole recording as the stream's final text. Any failure ends the stream; the
/// dictation's final transcription then falls back to one batch decode.
struct LocalStreamState {
    samples: Vec<i16>,
    lease: Option<ModelLease>,
    cancelled: bool,
    abort: Arc<AtomicBool>,
}

struct DesktopLocalStreamDriver {
    host: Arc<NativeSpeechHost>,
    request: LocalTranscribeRequest,
    idle: Arc<Mutex<IdleUnload>>,
    model_id: String,
    state: Arc<Mutex<LocalStreamState>>,
}

impl DesktopLocalStreamDriver {
    fn new(
        host: Arc<NativeSpeechHost>,
        request: LocalTranscribeRequest,
        idle: Arc<Mutex<IdleUnload>>,
        model_id: &str,
    ) -> Self {
        Self {
            host,
            request,
            idle,
            model_id: model_id.to_owned(),
            state: Arc::new(Mutex::new(LocalStreamState {
                samples: Vec::new(),
                lease: None,
                cancelled: false,
                abort: Arc::new(AtomicBool::new(false)),
            })),
        }
    }

    fn cancelled_error() -> String {
        "The live transcription stream was cancelled.".to_owned()
    }
}

impl LiveStreamDriver for DesktopLocalStreamDriver {
    fn start(&self, done: LiveStreamCallback<Result<(), String>>) {
        if self.request.spec.id != self.model_id {
            done(Err("The on-device streaming model changed during dictation.".to_owned()));
            return;
        }
        let host = Arc::clone(&self.host);
        let request = self.request.clone();
        let idle = Arc::clone(&self.idle);
        let state = Arc::clone(&self.state);
        std::thread::spawn(move || {
            {
                let mut stream = state.lock().unwrap_or_else(PoisonError::into_inner);
                if stream.cancelled {
                    drop(stream);
                    done(Err(Self::cancelled_error()));
                    return;
                }
                stream.lease = Some(ModelLease::begin(&idle));
            }
            match host.warm(&request.spec, &request.model_directory, request.language.as_deref()) {
                Ok(()) => {
                    let cancelled = {
                        let mut stream = state.lock().unwrap_or_else(PoisonError::into_inner);
                        if stream.cancelled {
                            drop(stream.lease.take());
                            true
                        } else {
                            false
                        }
                    };
                    if cancelled {
                        done(Err(Self::cancelled_error()));
                    } else {
                        done(Ok(()));
                    }
                }
                Err(error) => {
                    let lease = {
                        let mut stream = state.lock().unwrap_or_else(PoisonError::into_inner);
                        stream.lease.take()
                    };
                    drop(lease);
                    done(Err(error));
                }
            }
        });
    }

    fn feed(&self, pcm: Vec<i16>, done: LiveStreamCallback<Result<LiveTranscriptSnapshot, String>>) {
        let (audio, abort) = {
            let mut stream = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if stream.cancelled || stream.lease.is_none() {
                drop(stream);
                done(Err(Self::cancelled_error()));
                return;
            }
            if pcm.is_empty() {
                drop(stream);
                done(Ok(LiveTranscriptSnapshot::default()));
                return;
            }
            stream.samples.extend_from_slice(&pcm);
            (stream.samples.clone(), Arc::clone(&stream.abort))
        };
        let host = Arc::clone(&self.host);
        let request = self.request.clone();
        let state = Arc::clone(&self.state);
        std::thread::spawn(move || {
            let result = host
                .transcribe_cancellable(&request, audio, Some(abort))
                .map(|transcript| LiveTranscriptSnapshot {
                    committed: transcript.text.trim().to_owned(),
                    tentative: String::new(),
                })
                .map_err(|error| error.to_string());
            if state.lock().unwrap_or_else(PoisonError::into_inner).cancelled {
                done(Err(Self::cancelled_error()));
            } else {
                done(result);
            }
        });
    }

    fn finalize(&self, done: LiveStreamCallback<Result<String, String>>) {
        let (audio, abort, cancelled) = {
            let mut stream = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let audio = std::mem::take(&mut stream.samples);
            (audio, Arc::clone(&stream.abort), stream.cancelled)
        };
        let host = Arc::clone(&self.host);
        let request = self.request.clone();
        let state = Arc::clone(&self.state);
        std::thread::spawn(move || {
            let result = if cancelled {
                Err(Self::cancelled_error())
            } else if audio.is_empty() {
                Ok(String::new())
            } else {
                host.transcribe_cancellable(&request, audio, Some(abort))
                    .map(|transcript| transcript.text)
                    .map_err(|error| error.to_string())
            };
            let lease = {
                let mut stream = state.lock().unwrap_or_else(PoisonError::into_inner);
                stream.lease.take()
            };
            drop(lease);
            done(result);
        });
    }

    fn cancel(&self) {
        let lease = {
            let mut stream = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            stream.cancelled = true;
            stream.abort.store(true, Ordering::SeqCst);
            drop(std::mem::take(&mut stream.samples));
            stream.lease.take()
        };
        drop(lease);
    }
}

fn desktop_live_scheduler() -> LiveScheduler {
    Arc::new(|callback: ScheduledCallback, delay_ms: u64| {
        let cancelled = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let state = Arc::clone(&cancelled);
        std::thread::spawn(move || {
            let (lock, cv) = &*state;
            let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
            let result = cv
                .wait_timeout_while(guard, Duration::from_millis(delay_ms), |cancelled| !*cancelled)
                .unwrap_or_else(PoisonError::into_inner);
            let mut cancelled = result.0;
            if !*cancelled {
                *cancelled = true;
                drop(cancelled);
                callback();
            }
        });
        let cancel_state = Arc::clone(&cancelled);
        let cancel: ScheduleCancel = Arc::new(move || {
            let (lock, cv) = &*cancel_state;
            *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
            cv.notify_all();
        });
        cancel
    })
}

/// The desktop [`LivePreviewManager`] for one on-device dictation (`localLivePreviews`): preview
/// models re-decode through the speech worker lane, streaming models get a driver over the same
/// lane, warnings stop the session, and the idle timer schedules through `desktop_live_scheduler`.
fn desktop_live_manager(
    host: Arc<NativeSpeechHost>,
    request: LocalTranscribeRequest,
    idle: Arc<Mutex<IdleUnload>>,
    session_id: String,
    clock: Arc<dyn Clock>,
    alive: Arc<AtomicBool>,
) -> LivePreviewManager {
    let model_id = request.spec.id.to_owned();
    let supports_preview = request.spec.live_preview;
    let supports_stream = request.spec.streaming;

    let decode_host = Arc::clone(&host);
    let decode_request = request.clone();
    let decode_idle = Arc::clone(&idle);
    let decode_model = model_id.clone();
    let decode: LivePreviewDecodeFn = Arc::new(move |pcm, requested_model| {
        if requested_model != decode_model {
            return Err("The on-device model changed during dictation.".to_owned());
        }
        let _lease = ModelLease::begin(&decode_idle);
        decode_host
            .transcribe(&decode_request, pcm)
            .map(|transcript| transcript.text)
            .map_err(|error| error.to_string())
    });

    let preview_model = model_id.clone();
    let supports_live_preview: Arc<dyn Fn(&str) -> bool + Send + Sync> =
        Arc::new(move |model| model == preview_model && supports_preview);

    let streaming_model = model_id;
    let supports_streaming: LiveSupportsStreamingFn =
        Arc::new(move |model| model == streaming_model && supports_stream);

    let stream_host = Arc::clone(&host);
    let stream_request = request;
    let stream_idle = Arc::clone(&idle);
    let open_stream: LiveOpenStreamFn = Arc::new(move |requested_model| {
        let driver = DesktopLocalStreamDriver::new(
            Arc::clone(&stream_host),
            stream_request.clone(),
            Arc::clone(&stream_idle),
            requested_model,
        );
        Arc::new(driver) as Arc<dyn LiveStreamDriver>
    });

    let new_id_session = session_id;
    let new_id: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(move || new_id_session.clone());

    let warn_alive = Arc::clone(&alive);
    let warn: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |_message| {
        warn_alive.store(false, Ordering::SeqCst);
    });

    let now_clock = clock;
    let now: Arc<dyn Fn() -> u64 + Send + Sync> =
        Arc::new(move || u64::try_from(now_clock.monotonic().as_millis()).unwrap_or(u64::MAX));

    LivePreviewManager::new(LivePreviewManagerDeps {
        supports_live_preview,
        decode,
        supports_streaming: Some(supports_streaming),
        open_stream: Some(open_stream),
        new_id,
        warn: Some(warn),
        schedule: desktop_live_scheduler(),
        now,
    })
}

/// Live dictation words for on-device models (`specFor(modelId).livePreview` / `.streaming`):
/// `renderer/lib/local-live-preview.ts` + `main/services/local-speech-live-core.ts`.
///
/// React taps the PCM recorder's 100 ms chunks; Rune's recorder exposes no sample tap, so the
/// runner follows the recording file the OS recorder is writing (`AVAudioRecorder` writes 16 kHz
/// mono PCM16 as it records). [`WavStreamTail`] reads the real header (CoreAudio pads it to
/// 4 KiB), keeps partial frames for the next poll and converts any other format, so only audio
/// reaches the live session. One open handle and one bounded read per poll.
///
/// Live previews are a courtesy: if the file can't be followed or a decode fails the session
/// stops, and the final transcription decodes the whole recording in batch. A streaming model's
/// stream is handed to the final transcription through [`finish_stream_or_batch`], whose batch
/// fallback covers a stream that failed or heard nothing in speech.
struct LivePreviewRunner {
    capture: CaptureTail,
    session: LiveDictationSession,
    host: Arc<NativeSpeechHost>,
    request: LocalTranscribeRequest,
    idle: Arc<Mutex<IdleUnload>>,
    /// Ends the final batch decode, queued or running, once nobody waits for it.
    cancelled: Arc<AtomicBool>,
}

impl LivePreviewRunner {
    fn new(
        session_id: String,
        capture_path: PathBuf,
        host: Arc<NativeSpeechHost>,
        request: LocalTranscribeRequest,
        idle: Arc<Mutex<IdleUnload>>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let (updates_tx, updates_rx) = channel();
        let owner = DictationLiveOwner::new(1, "dictation", updates_tx);
        let alive = owner.alive();
        let model_id = request.spec.id;
        let manager = Arc::new(desktop_live_manager(
            Arc::clone(&host),
            request.clone(),
            Arc::clone(&idle),
            session_id,
            clock,
            alive,
        ));
        let session = LiveDictationSession::start(owner, manager, model_id, updates_rx);
        Self { capture: CaptureTail::new(capture_path), session, host, request, idle, cancelled: Arc::default() }
    }

    /// Reads what the recorder wrote since the last poll and feeds this session's owner.
    fn tail_capture_file(&mut self) {
        if !self.session.is_active() {
            return;
        }
        match self.capture.read() {
            Ok(pcm) if pcm.is_empty() => {}
            Ok(pcm) => self.session.push(&pcm),
            // Not a recording the preview can follow: the final transcription still runs.
            Err(_) => self.session.stop(),
        }
    }

    /// `LivePreviewManager.stop`: ends the session without a final transcription.
    fn stop(&mut self) {
        self.session.stop();
    }

    fn is_active(&self) -> bool {
        self.session.is_active()
    }

    fn drain_updates(&mut self) -> Vec<(String, LiveTranscriptSnapshot)> {
        self.session.drain_updates()
    }

    fn close_capture(&mut self) {
        self.capture.close();
    }

    /// Resolves the final transcript through [`finish_stream_or_batch`]: an active stream on this
    /// model is taken over and finalized; previews, failed streams and models without streaming
    /// decode the whole recording in batch.
    fn finish_final(
        &mut self,
        pcm: Vec<i16>,
        signal: Option<LiveAbortSignal>,
        on_fallback: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> LocalLiveFinish {
        let host = Arc::clone(&self.host);
        let request = self.request.clone();
        let idle = Arc::clone(&self.idle);
        let model_id = request.spec.id;
        let batch_pcm = pcm.clone();
        let batch_error: Arc<Mutex<Option<String>>> = Arc::default();
        let error_slot = Arc::clone(&batch_error);
        let cancelled = Arc::clone(&self.cancelled);
        let batch: LiveBatchDecodeFn = Arc::new(move || {
            if batch_pcm.is_empty() {
                return Ok(String::new());
            }
            let _lease = ModelLease::begin(&idle);
            match host.transcribe_cancellable(&request, batch_pcm.clone(), Some(Arc::clone(&cancelled))) {
                Ok(transcript) => Ok(transcript.text.trim().to_owned()),
                Err(error) => {
                    *error_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(error.to_string());
                    Err(())
                }
            }
        });
        let handle = self.session.finish(model_id, pcm, batch, signal, on_fallback);
        LocalLiveFinish { handle, batch_error }
    }
}

fn finish_local_dictation_live(
    live: &mut LivePreviewRunner,
    bytes: &[u8],
    signal: Option<LiveAbortSignal>,
    on_fallback: Option<Arc<dyn Fn() + Send + Sync>>,
    usage: &VoiceUsage,
) -> Result<Transcribed, String> {
    let pcm = aiden_voice::wav_audio::decode_wav_to_pcm16_16k(bytes)?;
    if pcm.is_empty() {
        live.stop();
        return Ok(Transcribed { text: String::new(), cleaned: None });
    }
    let finish = live.finish_final(pcm, signal, on_fallback);
    let result = wait_for_local_live(&finish);
    // The stream and its batch fallback are one transcription.
    usage.on_device(live.request.spec.id, &result);
    result.map(|text| Transcribed { text, cleaned: None })
}

/// The running transcription of a global dictation. The pill ends it once the coordinator gave up
/// on its operation (`cancelTranscription`).
struct PillTranscription {
    operation_id: String,
    cancelled: Arc<AtomicBool>,
    live: LiveAbortController,
}

impl PillTranscription {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.live.abort();
    }
}

/// The app's dictation runtime.
pub struct DictationRuntime {
    /// The serialized global dictation state machine.
    pub coordinator: DictationCoordinator<DesktopDictationDeps>,
    /// Gates concurrent start/cancel operations (`DictationOperationGate`).
    pub gate: aiden_voice::operation_gate::DictationOperationGate,
    recorder: Option<rune::Recorder>,
    capture: Option<CaptureTarget>,
    capture_voice: Option<VoiceProviderResolution>,
    capture_audio_policy: Option<DictationHistoryAudioPolicy>,
    live_preview: Option<LivePreviewRunner>,
    gemini_live_feed: Option<GeminiLiveFeed>,
    held_captures: Vec<HeldCapture>,
    /// The composer's "Retry Gemini transcription?" dialog.
    recorded_retry_dialog: aiden_ui::components::overlay::DialogState,
    jobs_tx: Sender<JobDone>,
    jobs_rx: Receiver<JobDone>,
    hold_rx: Receiver<HoldEvent>,
    silence: Option<aiden_voice::vad::SilenceStopDetector>,
    pending_jobs: usize,
    last_press_at: u64,
    composer_sequence: u64,
    capture_dir: PathBuf,
    last_failed: Option<FailedCapture>,
    pill_transcription: Option<PillTranscription>,
    /// The pill window bridge (`None` until `rune_app` attaches it; headless runs keep state only).
    pub pill: Arc<PillBridge>,
    /// A Google key setup the Voice page asked for (`StartGoogleApiKeySetup`).
    pub gemini_key_setup: Option<GeminiKeySetup>,
    /// The History recording playing now (with its entry id and private staging WAV).
    pub playback: Option<HistoryPlayback>,
    /// The on-device engines.
    pub local: LocalVoice,
    journal: Arc<Journal>,
    /// Wakes the app when the desktop reports a press (idle in the background it polls nothing).
    ui: crate::app::UiSender,
    /// Monotonic revision fencing asynchronous Linux portal binds against newer Settings edits.
    pub(crate) hold_bind_rev: u64,
    /// Latest requested hold-to-talk preference (`true` = Hold or Hybrid, `false` = Toggle).
    pub(crate) hold_bind_latest_hold: bool,
    /// What the newest bind saves once the desktop agrees, and the chord it was started for.
    pub(crate) hold_bind_for: (DictationActivationMode, Option<String>),
    /// Number of in-flight background portal binds awaiting settlement on the UI thread.
    pub(crate) hold_bind_pending: usize,
    pub(crate) hold_bind_tx: Sender<(u64, Result<(), String>)>,
    pub(crate) hold_bind_rx: Receiver<(u64, Result<(), String>)>,
    /// History Retries running on background threads (`dictation:historyRetry`): entry id and
    /// the delivered text or the error message.
    history_retry_tx: Sender<(String, Result<String, String>)>,
    history_retry_rx: Receiver<(String, Result<String, String>)>,
    pending_history_retries: usize,
    /// `playDictationCue` (the system player; tests record the cues instead).
    pub cue_player: Box<dyn FnMut(aiden_voice::sounds::DictationCue) + Send>,
    /// Gemini Live transcription sessions (`gemini-live-transcription.ts`).
    pub gemini_live_transcription: GeminiLiveTranscriptionManager,
    /// Where Gemini takes a whole recording (tests point it at a loopback server).
    pub gemini_recording_endpoint: String,
    /// The composer mic's `VoiceRecorderController` while a recording or its transcription runs.
    composer_voice: Option<Arc<crate::tts::voice_recorder::ComposerVoiceRecorder>>,
    slow_load: SlowModelLoad,
}

impl aiden_live::gemini_live::transcription_core::InvalidatableOwner for crate::live::DesktopLiveOwner {
    fn is_destroyed(&self) -> bool {
        aiden_live::gemini_live::service::RendererDocumentOwner::is_destroyed(self)
    }
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        aiden_live::gemini_live::service::RendererDocumentOwner::on_invalidated(self, listener)
    }
}

impl std::fmt::Debug for DictationRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DictationRuntime")
            .field("stage", &self.coordinator.current_stage())
            .field("capture", &self.capture)
            .finish_non_exhaustive()
    }
}

impl DictationRuntime {
    /// A runtime writing captures under `user_data/dictation-captures` and History under
    /// `user_data/dictation-history`.
    pub fn new(
        user_data: &Path,
        env: &aiden_core::EnvSnapshot,
        clock: Arc<dyn Clock>,
        platform: aiden_core::Platform,
        ui: crate::app::UiSender,
        journal: Arc<Journal>,
    ) -> Self {
        let local = LocalVoice::for_app(user_data);
        local.log_to(&journal);
        let (jobs_tx, jobs_rx) = channel();
        let (hold_tx, hold_rx) = channel();
        let (history_retry_tx, history_retry_rx) = channel();
        let (hold_bind_tx, hold_bind_rx) = channel();
        let portal = Arc::new(LinuxPortalHost::new(env, hold_portal::packaged_helper()));
        let mut coordinator = DictationCoordinator::new(DesktopDictationDeps {
            clock,
            outbox: Vec::new(),
            pill_visible: false,
            timers: Vec::new(),
            next_timer: 0,
            settings: Object::new(),
            voice: PressVoiceCheck::new(PreparedVoice(None, None)),
            history_dir: user_data.join("dictation-history"),
            paster: Box::new(SystemPaster::default()),
            platform: aiden_voice::platform::dictation_platform_behavior(platform),
            binding: None,
            hold_watch: None,
            hold_tx,
            portal: Arc::clone(&portal),
            portal_pressed: false,
            release_watch: None,
            clipboard: Vec::new(),
            cleaned: None,
            logs: Vec::new(),
        });
        // The pill draws from main-process state: it is ready before the first press.
        coordinator.ready();
        let mut runtime = Self {
            coordinator,
            gate: aiden_voice::operation_gate::DictationOperationGate::new(),
            recorder: None,
            capture: None,
            capture_voice: None,
            capture_audio_policy: None,
            live_preview: None,
            gemini_live_feed: None,
            held_captures: Vec::new(),
            recorded_retry_dialog: Default::default(),
            jobs_tx,
            jobs_rx,
            hold_rx,
            silence: None,
            pending_jobs: 0,
            last_press_at: 0,
            composer_sequence: 0,
            last_failed: None,
            pill_transcription: None,
            capture_dir: user_data.join("dictation-captures"),
            pill: Arc::new(PillBridge::default()),
            gemini_key_setup: None,
            playback: None,
            local,
            journal,
            ui,
            hold_bind_rev: 0,
            hold_bind_latest_hold: false,
            hold_bind_for: (DictationActivationMode::Toggle, None),
            hold_bind_pending: 0,
            hold_bind_tx,
            hold_bind_rx,
            history_retry_tx,
            history_retry_rx,
            pending_history_retries: 0,
            cue_player: {
                let dir = user_data.join("dictation-captures");
                Box::new(move |cue| crate::dictation_sounds::play_cue(&dir, cue))
            },
            gemini_live_transcription: GeminiLiveTranscriptionManager::default(),
            gemini_recording_endpoint: GEMINI_INTERACTIONS_ENDPOINT.to_owned(),
            composer_voice: None,
            slow_load: SlowModelLoad::default(),
        };
        runtime.set_linux_portal(portal);
        runtime
    }

    /// Whether a transcription is waiting for an on-device model that is slow to load.
    pub fn loading_model(&self) -> bool {
        self.slow_load.loading()
    }

    fn await_model(&mut self, voice: Option<&VoiceProviderResolution>, clock: &dyn Clock) {
        let now_ms = u64::try_from(clock.now_ms()).unwrap_or_default();
        self.slow_load.begin(voice, &self.local.model_states, now_ms);
    }

    /// Whether a composer live-preview or streaming session is currently active.
    #[must_use]
    pub fn live_preview_active(&self) -> bool {
        self.live_preview.as_ref().is_some_and(LivePreviewRunner::is_active)
    }

    /// Replaces the on-device engines (tests start the real app binary as the worker).
    pub fn set_local_voice(&mut self, local: LocalVoice) {
        local.log_to(&self.journal);
        self.local = local;
    }

    /// Replaces the paste delivery (tests stand in for `osascript` here).
    pub fn set_paster(&mut self, paster: Box<dyn DictationPaster>) {
        self.coordinator.deps_mut().paster = paster;
    }

    /// The paste delivery (the Accessibility check).
    pub fn paster(&self) -> &dyn DictationPaster {
        self.coordinator.deps().paster.as_ref()
    }

    /// The paste delivery (Accessibility request and settings).
    pub fn paster_mut(&mut self) -> &mut dyn DictationPaster {
        self.coordinator.deps_mut().paster.as_mut()
    }

    /// Puts `text` on the clipboard on the next poll (`navigator.clipboard.writeText`).
    pub fn queue_copy(&mut self, text: String) {
        self.coordinator.deps_mut().clipboard.push(text);
    }

    /// `stopPlayback`: stops the player and deletes its temporary WAV via [`HistoryPlayback::drop`].
    pub fn stop_playback(&mut self) {
        drop(self.playback.take());
    }

    /// Whether the composer mic is recording.
    pub fn composer_recording(&self) -> bool {
        matches!(self.capture, Some(CaptureTarget::Composer { .. })) && self.recorder.is_some()
    }

    /// Whether the composer asks before it sends a recording Gemini Live could not transcribe
    /// (`awaitingRecordedRetryConsent`).
    pub fn composer_awaits_recorded_retry(&self) -> bool {
        self.held_captures.iter().any(|h| h.awaiting_consent && matches!(h.target, CaptureTarget::Composer { .. }))
    }

    /// Whether the global pill is on screen.
    pub fn pill_visible(&self) -> bool {
        self.coordinator.deps().pill_visible
    }

    /// The coordinator's logged errors.
    pub fn logs(&self) -> &[String] {
        &self.coordinator.deps().logs
    }

    /// Whether a finished composer recording is still being turned into words.
    pub fn composer_transcribing(&self) -> bool {
        self.composer_voice.is_some()
            || self.pending_jobs > 0
            || self.held_captures.iter().any(|held| matches!(held.target, CaptureTarget::Composer { .. }))
    }

    fn busy(&self) -> bool {
        self.recorder.is_some()
            || self.composer_voice.is_some()
            || self.pending_jobs > 0
            || self.held_captures.iter().any(|held| !held.awaiting_consent)
            || self.pending_history_retries > 0
            || !self.coordinator.deps().timers.is_empty()
            || self.coordinator.current_stage() != DictationStage::Idle
    }
}

fn settings_object(s: &App) -> Object {
    s.services.settings.get_raw().unwrap_or_default()
}

fn has_key(s: &App, provider_id: &str) -> bool {
    s.services
        .provider_services
        .providers
        .get(provider_id)
        .and_then(|p| s.services.provider_services.stored_key(&p))
        .is_some_and(|k| !k.trim().is_empty())
}

/// `resolveVoiceProviderNow`: local-first resolution over the saved settings, the installed
/// models, the engine, and key presence.
pub fn resolve_voice_now(s: &App, settings: &Object) -> VoiceProviderResolution {
    struct DesktopVoiceResolverDeps<'a> {
        app: &'a App,
        settings: &'a Object,
    }
    impl aiden_tts::VoiceProviderResolverDeps for DesktopVoiceResolverDeps<'_> {
        fn settings(&self) -> aiden_tts::VoiceProviderSettings {
            aiden_tts::VoiceProviderSettings {
                voice_provider: self.settings.get("voiceProvider").and_then(Value::as_str).map(str::to_owned),
                local_voice_model: self
                    .settings
                    .get("localVoiceModel")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())
                    .map(str::to_owned),
                gemini_usage_scope: self.settings.get("geminiUsageScope").and_then(Value::as_str).map(str::to_owned),
            }
        }
        fn installed_models(&self) -> Result<Vec<String>, String> {
            Ok(self
                .app
                .dictation
                .local
                .models()
                .list_models()
                .into_iter()
                .filter(|m| m.installed)
                .map(|m| m.id)
                .collect())
        }
        fn engine_ready(&self, model_id: &str) -> Result<bool, String> {
            Ok(aiden_voice::local_speech::catalog::speech_model(model_id)
                .is_some_and(|spec| self.app.dictation.local.engine_status(spec.family).ready))
        }
        fn has_openai_key(&self) -> Result<bool, String> {
            Ok(has_key(self.app, "openai"))
        }
        fn has_google_key(&self) -> Result<bool, String> {
            Ok(has_key(self.app, aiden_shared::google_provider::GOOGLE_PROVIDER_ID))
        }
    }
    aiden_tts::resolve_voice_provider_with_deps(&DesktopVoiceResolverDeps { app: s, settings })
}

fn route_for(s: &App, voice: &VoiceProviderResolution) -> Route {
    let provider_key = |id: &str| {
        s.services
            .provider_services
            .providers
            .get(id)
            .and_then(|p| s.services.provider_services.stored_key(&p))
            .map(|k| k.to_string())
    };
    match voice {
        VoiceProviderResolution::ReadyCloud { provider: "gemini", .. } => Route::Gemini {
            endpoint: s.dictation.gemini_recording_endpoint.clone(),
            key: provider_key(aiden_shared::google_provider::GOOGLE_PROVIDER_ID),
        },
        VoiceProviderResolution::ReadyCloud { .. } => {
            let base_url = s
                .services
                .provider_services
                .providers
                .get("openai")
                .map(|p| p.base_url)
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| OPENAI_DEFAULT_BASE_URL.to_owned());
            Route::OpenAi { base_url, key: provider_key("openai") }
        }
        VoiceProviderResolution::ReadyLocal { model_id, .. } => Route::Local {
            host: Arc::clone(&s.dictation.local.host),
            request: local_request(&s.dictation.local, &settings_object(s), model_id).map(Box::new),
        },
        VoiceProviderResolution::NeedsSetup { .. } => {
            Route::Local { host: Arc::clone(&s.dictation.local.host), request: None }
        }
    }
}

/// One dictation's cleanup request (`cleanupDictationTranscript`).
struct DictationCleanup {
    provider_id: String,
    model_id: String,
    /// `dictationCleanupUsageIsLocal`, for a request that never got an answer.
    local: bool,
    /// `None` when the model can't be reached; that still counts as a failed request.
    runtime: Option<aiden_chat_orchestration::title::TitleModelRuntime>,
}

impl DictationCleanup {
    /// The cleaned transcript, or `None` to keep the recognizer's words. Counts the request.
    fn run(&self, original: &str, now_ms: f64, usage: &VoiceUsage) -> Option<String> {
        self.run_with_timeout(original, now_ms, CLEANUP_TIMEOUT, usage)
    }

    fn run_with_timeout(&self, original: &str, now_ms: f64, timeout: Duration, usage: &VoiceUsage) -> Option<String> {
        use aiden_limits::usage_accounting::{
            AccountingProvider, VOICE_TRANSCRIPTION_SOURCE, assistant_usage_record, unreported_usage_record,
        };
        use aiden_limits::usage_store::UsageRequestStatus;
        use aiden_pi_ai::{Content, StopReason};
        let answer = self.runtime.as_ref().ok_or(UsageRequestStatus::Failed).and_then(|runtime| {
            request_cleanup_with_timeout(runtime, original, now_ms, timeout).map(|message| (runtime, message))
        });
        let (runtime, message) = match answer {
            Ok(answer) => answer,
            Err(status) => {
                usage.record(&unreported_usage_record(
                    VOICE_TRANSCRIPTION_SOURCE,
                    &self.provider_id,
                    &self.provider_id,
                    &self.model_id,
                    None,
                    self.local,
                    status,
                    None,
                ));
                return None;
            }
        };
        let provider = AccountingProvider {
            id: runtime.provider_id.clone(),
            label: runtime.provider_label.clone(),
            base_url: String::new(),
            deployment: Some(if runtime.local { "local" } else { "hosted" }.to_owned()),
        };
        usage.record(&assistant_usage_record(&message, &provider, &runtime.model, VOICE_TRANSCRIPTION_SOURCE));
        if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
            return None;
        }
        let text: Vec<&str> = message
            .content
            .iter()
            .filter_map(|c| if let Content::Text(t) = c { Some(t.text.as_str()) } else { None })
            .collect();
        Some(sanitize_dictation_cleanup_output(Some(text.join("\n").trim()), original))
    }
}

/// The cleanup model: the last chat model, unless it is an agent harness, which cannot serve a
/// one-shot request outside a chat.
fn dictation_cleanup(s: &App, settings: &Object) -> Option<DictationCleanup> {
    if settings.get("dictationCleanup").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let provider_id = settings.get("lastProviderId").and_then(Value::as_str).filter(|p| !p.is_empty())?;
    if aiden_providers::remote_models::ACP_HARNESS_PROVIDER_IDS.contains(&provider_id) {
        return None;
    }
    let model_id = settings.get("lastModel").and_then(Value::as_str).filter(|m| !m.is_empty())?;
    let stored = s.services.provider_services.providers.get(provider_id).map(|p| CleanupProviderInfo {
        id: p.id,
        base_url: Some(p.base_url),
        deployment: p.deployment,
    });
    Some(DictationCleanup {
        local: dictation_cleanup_usage_is_local(stored.as_ref(), provider_id),
        runtime: s.services.pi_runtime.as_ref().and_then(|pi| pi.title_runtime(provider_id, model_id).ok()),
        provider_id: provider_id.to_owned(),
        model_id: model_id.to_owned(),
    })
}

/// `requestDictationCleanup`: the model's final message, or how a request without one ended.
fn request_cleanup_with_timeout(
    runtime: &aiden_chat_orchestration::title::TitleModelRuntime,
    original: &str,
    now_ms: f64,
    timeout: Duration,
) -> Result<aiden_pi_ai::AssistantMessage, aiden_limits::usage_store::UsageRequestStatus> {
    use aiden_limits::usage_store::UsageRequestStatus;
    use aiden_pi_ai::{
        AssistantMessageEvent, CacheRetention, Context, Message, MessageContent, SimpleStreamOptions, UserMessage,
    };
    let context = Context {
        system_prompt: Some(DICTATION_CLEANUP_SYSTEM_PROMPT.to_owned()),
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Text(build_dictation_cleanup_user_prompt(original)),
            timestamp: now_ms,
        })],
        tools: None,
    };
    let options = SimpleStreamOptions {
        api_key: runtime.api_key.clone(),
        temperature: Some(0.1),
        sampling_params: None,
        max_tokens: Some(1024.0),
        cache_retention: Some(CacheRetention::None),
        session_id: None,
        headers: runtime.headers.clone(),
        metadata: None,
        tool_choice: None,
        reasoning: None,
        thinking_budgets: None,
        user_agent: None,
    };
    let mut stream =
        runtime.streams.stream_simple(&runtime.model, &context, &options).map_err(|_| UsageRequestStatus::Failed)?;
    let abort = stream.abort_handle();
    // Count the waits down instead of reading a wall clock: each wait spends at most its step.
    let mut left = timeout;
    let mut unanswered = UsageRequestStatus::Failed;
    loop {
        if left.is_zero() {
            if unanswered == UsageRequestStatus::Cancelled {
                return Err(unanswered);
            }
            // The aborted stream may still say what it used.
            abort.abort();
            unanswered = UsageRequestStatus::Cancelled;
            left = CLEANUP_ABORT_GRACE;
        }
        let step = left.min(Duration::from_millis(200));
        left = left.saturating_sub(step);
        match stream.next_event_timeout(step) {
            Ok(Some(
                AssistantMessageEvent::Done { message, .. } | AssistantMessageEvent::Error { error: message, .. },
            )) => return Ok(message),
            Ok(None) => return Err(unanswered),
            Ok(Some(_)) | Err(_) => {}
        }
    }
}

/// The global `dictation.toggle` shortcut (`toggleDictation`): debounced against key chatter, which
/// the desktop's own shortcut does not have.
pub fn toggle(s: &mut App) {
    let now = u64::try_from(s.env.clock.now_ms()).unwrap_or_default();
    toggle_at(s, now);
}

/// [`toggle`] for a press that reached the app at `now`.
fn toggle_at(s: &mut App, now: u64) {
    if !s.dictation.linux_portal().active()
        && !aiden_voice::hotkey::should_accept_dictation_press(
            s.dictation.last_press_at,
            now,
            aiden_voice::hotkey::DICTATION_PRESS_DEBOUNCE_MS,
        )
    {
        return;
    }
    s.dictation.last_press_at = now;
    let settings = settings_object(s);
    if s.dictation.coordinator.current_stage() == DictationStage::Idle {
        let voice = resolve_voice_now(s, &settings);
        // `localVoicePreload` (default on) lets the press warm the model it resolved to.
        let preload =
            aiden_tts::local_voice_preload_enabled(settings.get("localVoicePreload").and_then(Value::as_bool));
        let warm = match &voice {
            VoiceProviderResolution::ReadyLocal { model_id, .. } if preload => {
                local_request(&s.dictation.local, &settings, model_id)
                    .map(|r| (Arc::clone(&s.dictation.local.host), r, Arc::clone(&s.dictation.local.idle)))
            }
            _ => None,
        };
        let prepared = s.dictation.coordinator.deps_mut().voice.deps_mut();
        prepared.0 = Some(voice);
        prepared.1 = warm;
    }
    s.dictation.coordinator.deps_mut().settings = settings;
    s.dictation.coordinator.deps_mut().binding =
        s.bindings().get(aiden_keymap::commands::CommandId::DictationToggle).map(str::to_owned);
    s.dictation.coordinator.press_at(now);
    apply_effects(s);
}

/// Cancels the global dictation (pill Dismiss, `cancelDictation`).
pub fn cancel(s: &mut App) {
    s.dictation.gate.cancel();
    if let Some(mut live) = s.dictation.live_preview.take() {
        live.stop();
    }
    s.dictation.coordinator.cancel();
    apply_effects(s);
}

/// Runs `LocalVoicePreloader` on a background thread when `localVoicePreload` is on and a local
/// model is installed; concurrent requests coalesce into at most one trailing pass.
pub fn schedule_preload(s: &App) {
    if s.dictation.local.preload_running.swap(true, Ordering::SeqCst) {
        s.dictation.local.preload_again.store(true, Ordering::SeqCst);
        return;
    }
    let settings = settings_object(s);
    let enabled = aiden_tts::local_voice_preload_enabled(settings.get("localVoicePreload").and_then(Value::as_bool));
    let mgr = s.dictation.local.models();
    let has_local_model = mgr.list_models().iter().any(|m| m.installed);
    if !enabled || !has_local_model {
        s.dictation.local.preload_running.store(false, Ordering::SeqCst);
        return;
    }
    let resolution = resolve_voice_now(s, &settings);
    let request = match &resolution {
        VoiceProviderResolution::ReadyLocal { model_id, .. } => local_request(&s.dictation.local, &settings, model_id),
        _ => None,
    };
    let host = Arc::clone(&s.dictation.local.host);
    let idle = Arc::clone(&s.dictation.local.idle);
    let running = Arc::clone(&s.dictation.local.preload_running);
    let again = Arc::clone(&s.dictation.local.preload_again);
    let wake = s.services.wake.clone();
    std::thread::spawn(move || {
        struct DesktopPreloadDeps {
            enabled: bool,
            has_local_model: bool,
            resolution: VoiceProviderResolution,
            host: Arc<NativeSpeechHost>,
            request: Option<LocalTranscribeRequest>,
            idle: Arc<Mutex<IdleUnload>>,
        }
        impl LocalVoicePreloadDeps for DesktopPreloadDeps {
            fn enabled(&self) -> bool {
                self.enabled
            }
            fn has_local_model(&self) -> bool {
                self.has_local_model
            }
            fn resolve(&mut self) -> Result<VoiceProviderResolution, String> {
                Ok(self.resolution.clone())
            }
            fn warm(&mut self, model_id: &str) -> Result<(), String> {
                let Some(req) = self.request.as_ref().filter(|r| r.spec.id == model_id) else {
                    return Ok(());
                };
                let _lease = ModelLease::begin(&self.idle);
                self.host.warm(&req.spec, &req.model_directory, req.language.as_deref())
            }
            fn log(&mut self, _message: &str, _error: &str) {}
        }
        LocalVoicePreloader::new(DesktopPreloadDeps { enabled, has_local_model, resolution, host, request, idle })
            .request();
        running.store(false, Ordering::SeqCst);
        // A request that came in meanwhile gets one more pass over the settings as they are now
        // ("the last setting change always wins"): `poll` starts it on the UI thread.
        if again.load(Ordering::SeqCst) {
            wake.wake();
        }
    });
}

/// Triggers [`schedule_preload`] only when `patch` can change which on-device model is chosen
/// (`localVoicePreloadRelevant`).
pub fn maybe_preload_after_settings_patch(s: &App, patch: &Value) {
    if let Some(obj) = patch.as_object()
        && local_voice_preload_relevant(obj)
    {
        schedule_preload(s);
    }
}

/// Starts or stops composer voice input (the composer mic, `useVoiceRecorder`).
pub fn toggle_composer(s: &mut App) {
    if s.dictation.composer_recording() {
        stop_capture(s);
        return;
    }
    if !aiden_feature_live::composer_live_button::composer_dictation_enabled(s.live.session_active()) {
        return;
    }
    if s.dictation.recorder.is_some()
        || s.composer_dictation.is_textbox_readonly()
        || s.dictation.coordinator.current_stage() != DictationStage::Idle
    {
        return;
    }
    let settings = settings_object(s);
    let voice = resolve_voice_now(s, &settings);
    if let VoiceProviderResolution::NeedsSetup { reason } = voice {
        s.toast_error_now(aiden_voice::budget::voice_setup_message(reason), None);
        return;
    }
    s.dictation.composer_sequence += 1;
    let session_id = format!("composer-{}", s.dictation.composer_sequence);
    let capture_path = s.dictation.capture_dir.join(format!("{session_id}.wav"));
    // Gemini Live streaming keeps its dedicated capture manager; every other provider records
    // through the shared `VoiceRecorderController`.
    let model = settings.get("voiceModel").and_then(Value::as_str).map(str::to_owned);
    let gemini_live = matches!(voice, VoiceProviderResolution::ReadyCloud { provider: "gemini", .. })
        && aiden_tts::should_use_gemini_live_transcription(Some("gemini"), model.as_deref());
    if !gemini_live {
        use crate::tts::voice_recorder::{ComposerVoiceRecorder, ComposerVoiceRecorderOptions, RecorderEngine};
        let engine = match route_for(s, &voice) {
            Route::OpenAi { base_url, key } => RecorderEngine::OpenAi { base_url, key },
            Route::Gemini { endpoint, key } => RecorderEngine::Gemini { endpoint, key },
            Route::Local { host, request } => RecorderEngine::Local { host, request },
        };
        let warm = match &engine {
            RecorderEngine::Local { host, request: Some(request) } => {
                let host = Arc::clone(host);
                let request = (**request).clone();
                let idle = Arc::clone(&s.dictation.local.idle);
                Some(Box::new(move |model_id: &str| {
                    if request.spec.id != model_id {
                        return;
                    }
                    let (host, request, idle) = (Arc::clone(&host), request.clone(), Arc::clone(&idle));
                    std::thread::spawn(move || {
                        let _lease = ModelLease::begin(&idle);
                        drop(host.warm(&request.spec, &request.model_directory, request.language.as_deref()));
                    });
                }) as Box<dyn Fn(&str) + Send + Sync>)
            }
            _ => None,
        };
        let on_device = matches!(engine, RecorderEngine::Local { .. });
        let idle = Arc::clone(&s.dictation.local.idle);
        let (language, vocabulary) = crate::tts::voice_recorder::recorder_language_and_vocabulary(&settings);
        let recorder = ComposerVoiceRecorder::begin(ComposerVoiceRecorderOptions {
            resolution: voice.clone(),
            engine,
            model,
            language,
            vocabulary,
            capture_path,
            warm,
            hold_model: on_device.then(|| Box::new(move || ModelLease::begin(&idle)) as _),
            max_recording_samples: on_device.then_some(crate::tts::voice_recorder::PCM_MAX_RECORDING_SAMPLES),
            usage: VoiceUsage::for_voice(s, Some(&voice)),
        });
        if let Some(error) = recorder.last_error() {
            s.toast_error_now(&error, None);
            return;
        }
        s.dictation.composer_voice = Some(recorder);
    }
    crate::hosts::voice::begin_composer_dictation(s, Some(session_id.clone()));
    start_capture(s, CaptureTarget::Composer { session_id }, voice, None);
    if s.dictation.recorder.is_none() {
        s.dictation.composer_voice = None;
    }
}

/// Releases the microphone before Aiden Live starts (`LiveLauncher::on_before_start` handoff):
/// - A recording, in the composer or the pill, stops and is transcribed: its words are kept.
/// - A start still opening (waiting on a late microphone grant) is cancelled, so the late grant
///   is closed immediately.
/// - A dictation that is already past its recording holds no microphone and finishes undisturbed.
pub fn release_for_live(s: &mut App) {
    if s.dictation.composer_recording() {
        stop_capture(s);
    } else if s.dictation.recorder.is_some() {
        s.dictation.coordinator.stop_recording();
        apply_effects(s);
    } else if s.dictation.gate.is_starting() {
        s.dictation.gate.cancel();
    }
}

fn start_capture(
    s: &mut App,
    target: CaptureTarget,
    voice: VoiceProviderResolution,
    audio_policy: Option<DictationHistoryAudioPolicy>,
) {
    let Some(token) = s.dictation.gate.begin_start() else {
        return;
    };
    let name = match &target {
        CaptureTarget::Global { operation_id } => format!("dictation-{operation_id}.wav"),
        CaptureTarget::Composer { session_id } => format!("{session_id}.wav"),
    };
    let capture_path = s.dictation.capture_dir.join(name);
    // A missing folder surfaces when the recorder writes there.
    std::fs::create_dir_all(&s.dictation.capture_dir).ok();
    let recorder = rune::Recorder::to_file(&capture_path).sample_rate(SAMPLE_RATE).channels(1);
    recorder.start();
    if !s.dictation.gate.is_current(token) {
        recorder.cancel();
        return;
    }
    s.dictation.gate.finish_start(token);
    // Start the recorder -> live-preview/stream session for on-device dictation.
    let live_id = match &target {
        CaptureTarget::Composer { session_id } => session_id,
        CaptureTarget::Global { operation_id } => operation_id,
    };
    if let VoiceProviderResolution::ReadyLocal { model_id, .. } = &voice
        && let Some(request) = local_request(&s.dictation.local, &settings_object(s), model_id)
    {
        // `LivePreviewManager`: preview models re-decode while the user speaks and streaming
        // models own a stream that the final transcription takes over.
        s.dictation.live_preview = Some(LivePreviewRunner::new(
            live_id.clone(),
            capture_path.clone(),
            Arc::clone(&s.dictation.local.host),
            request,
            Arc::clone(&s.dictation.local.idle),
            Arc::clone(&s.env.clock),
        ));
    }
    if matches!(voice, VoiceProviderResolution::ReadyCloud { provider: "gemini", .. }) {
        start_gemini_live(s, &target, &voice, capture_path);
    }
    // `dictationSilenceStop`: the pill's VAD ends a global dictation after speech then silence.
    let silence_stop = matches!(target, CaptureTarget::Global { .. })
        && s.services.settings.get_raw().ok().and_then(|raw| raw.get("dictationSilenceStop").and_then(Value::as_bool))
            == Some(true);
    s.dictation.silence = silence_stop.then(aiden_voice::vad::SilenceStopDetector::default);
    s.dictation.recorder = Some(recorder);
    s.dictation.capture = Some(target);
    s.dictation.capture_voice = Some(voice);
    s.dictation.capture_audio_policy = audio_policy;
}

/// `GeminiLiveCapture.start`: the Live model (the default Gemini voice model) hears the recording
/// while it is made. A session that can't start still counts as tried: the recording is then only
/// sent when the user says so.
fn start_gemini_live(s: &mut App, target: &CaptureTarget, voice: &VoiceProviderResolution, capture_path: PathBuf) {
    let settings = settings_object(s);
    let model = settings.get("voiceModel").and_then(Value::as_str);
    if !aiden_tts::should_use_gemini_live_transcription(Some("gemini"), model) {
        return;
    }
    let (id, surface) = match target {
        CaptureTarget::Global { operation_id } => (operation_id.clone(), LiveTranscriptionSurface::Pill),
        CaptureTarget::Composer { session_id } => (session_id.clone(), LiveTranscriptionSurface::Composer),
    };
    if let Route::Gemini { key: Some(api_key), .. } = route_for(s, voice) {
        let language = settings.get("voiceLanguage").and_then(Value::as_str);
        let start = LiveTranscriptionStart {
            id: id.clone(),
            surface,
            api_key,
            language: aiden_voice::transcription::cloud_language_hint(language),
            usage: VoiceUsage::for_voice(s, Some(voice)),
        };
        let now_ms = u64::try_from(s.env.clock.now_ms()).unwrap_or_default();
        s.dictation.gemini_live_transcription.start(start, s.live.owner.as_ref(), now_ms);
    }
    s.dictation.gemini_live_feed = Some(GeminiLiveFeed { id, capture: CaptureTail::new(capture_path) });
}

/// Shows what a live session heard so far in the recording pill.
fn show_pill_words(s: &mut App, committed: &str, tentative: &str) -> bool {
    let DictationPillStage::Listening { preview } = &mut s.dictation_pill.stage else { return false };
    *preview = [committed.trim(), tentative.trim()].join(" ").trim().to_owned();
    true
}

/// Forgets a dictation's Live session and held recording.
fn drop_gemini_live(s: &mut App, id: &str) {
    s.dictation.gemini_live_transcription.cancel(id);
    s.dictation.gemini_live_feed.take_if(|feed| feed.id == id);
    s.dictation.held_captures.retain(|held| held.id != id);
}

/// Feeds the recording to Gemini Live, shows the words it hears and settles the dictations it
/// finished.
fn poll_gemini_live(s: &mut App) -> bool {
    if let Some(feed) = s.dictation.gemini_live_feed.as_mut() {
        match feed.capture.read() {
            Ok(samples) => s.dictation.gemini_live_transcription.push(&feed.id, &samples),
            // Live can't follow this file; the finished recording is still there to send.
            Err(_) => s.dictation.gemini_live_transcription.cancel(&feed.id),
        }
    }
    let now_ms = u64::try_from(s.env.clock.now_ms()).unwrap_or_default();
    let polled = s.dictation.gemini_live_transcription.poll(now_ms);
    let mut changed = !polled.finished.is_empty();
    for (id, words) in polled.snapshots {
        match &s.dictation.capture {
            Some(CaptureTarget::Composer { session_id }) if *session_id == id => {
                changed |= crate::hosts::voice::apply_composer_stream_text(s, &id, &words.committed, &words.tentative);
            }
            Some(CaptureTarget::Global { operation_id }) if *operation_id == id => {
                changed |= show_pill_words(s, &words.committed, &words.tentative);
            }
            _ => {}
        }
    }
    // A pill dictation the coordinator gave up on (cancelled, timed out) is not waited for.
    let current = s.dictation.coordinator.current_operation_id().map(str::to_owned);
    let abandoned: Vec<String> = s
        .dictation
        .held_captures
        .iter()
        .filter(
            |h| matches!(&h.target, CaptureTarget::Global { operation_id } if Some(operation_id) != current.as_ref()),
        )
        .map(|h| h.id.clone())
        .collect();
    for id in abandoned {
        drop_gemini_live(s, &id);
        changed = true;
    }
    for finished in polled.finished {
        settle_gemini_live(s, finished);
    }
    // A session that never started, or went with its window, has nothing more to say.
    let silent: Vec<String> = s
        .dictation
        .held_captures
        .iter()
        .filter(|h| !h.awaiting_consent && !s.dictation.gemini_live_transcription.is_open(&h.id))
        .map(|h| h.id.clone())
        .collect();
    for id in silent {
        let result = Err("Gemini Live transcription is unavailable.".to_owned());
        settle_gemini_live(s, LiveTranscriptionFinished { id, result, committed: String::new() });
        changed = true;
    }
    changed
}

fn take_held(s: &mut App, matches: impl Fn(&HeldCapture) -> bool) -> Option<HeldCapture> {
    let at = s.dictation.held_captures.iter().position(matches)?;
    Some(s.dictation.held_captures.remove(at))
}

/// The words Live heard are the transcript; with none, the user decides about the recording.
fn settle_gemini_live(s: &mut App, finished: LiveTranscriptionFinished) {
    let Some(mut held) = take_held(s, |h| h.id == finished.id) else { return };
    let text = aiden_voice::operation_gate::recover_committed_live_transcript(
        finished.result.ok().as_deref(),
        Some(&finished.committed),
    );
    let has_audio = aiden_voice::wav_audio::decode_wav_to_pcm16_16k(&held.bytes).is_ok_and(|s| !s.is_empty());
    if !aiden_voice::gemini_recorded_retry::needs_gemini_recorded_retry(true, &text, has_audio) {
        spawn_transcription(s, held.target, held.voice, held.policy, held.duration_seconds, held.bytes, Some(text));
        return;
    }
    held.awaiting_consent = true;
    match &held.target {
        CaptureTarget::Global { operation_id } => {
            s.dictation.coordinator.progress(DictationProgress::FallbackConsent, operation_id, None);
        }
        CaptureTarget::Composer { .. } => {
            s.dictation.recorded_retry_dialog = aiden_ui::components::overlay::DialogState::new();
            s.dictation.recorded_retry_dialog.open(&mut s.shell.layers, None);
        }
    }
    s.dictation.held_captures.push(held);
}

/// The composer's answer to "Retry Gemini transcription?": the recording is only sent when the
/// user approves (`resolveRecordedRetryConsent`).
pub fn resolve_composer_recorded_retry(s: &mut App, approved: bool) {
    s.dictation.recorded_retry_dialog.close(&mut s.shell.layers);
    let Some(held) = take_held(s, |h| h.awaiting_consent && matches!(h.target, CaptureTarget::Composer { .. })) else {
        return;
    };
    if approved {
        spawn_transcription(s, held.target, held.voice, held.policy, held.duration_seconds, held.bytes, None);
    } else {
        crate::hosts::voice::restore_composer_draft(s);
    }
}

/// `<AlertDialog title={GEMINI_RECORDED_RETRY_TITLE}>` (`composer.tsx`).
pub fn recorded_retry_dialog(s: &App) -> Option<rune::El> {
    use aiden_ui::components::overlay::{DialogActions, DialogFrame, DialogLayer, DialogSize, dialog, dialog_footer};
    if !s.dictation.composer_awaits_recorded_retry() {
        return None;
    }
    let (p, t, m) = crate::hosts::kit(s);
    let state = &s.dictation.recorded_retry_dialog;
    let footer = dialog_footer(
        DialogActions {
            key: "gemini-recorded-retry",
            cancel_label: None,
            confirm_label: Some("Retry with recording"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut App, _: &mut rune::Tx| resolve_composer_recorded_retry(s, false)),
            on_confirm: Box::new(|s: &mut App, _: &mut rune::Tx| resolve_composer_recorded_retry(s, true)),
        },
        state,
        &p,
        &t,
    );
    Some(dialog(
        DialogFrame {
            key: "gemini-recorded-retry",
            title: GEMINI_RECORDED_RETRY_TITLE,
            description: Some(GEMINI_RECORDED_RETRY_DESCRIPTION),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        state,
        rune::col(),
        Some(footer),
        |s: &mut App, _: &mut rune::Tx| resolve_composer_recorded_retry(s, false),
        &m,
        &p,
        &t,
    ))
}

/// Stops the recorder and hands the audio to a transcription worker, or waits for the words
/// Gemini Live heard.
fn stop_capture(s: &mut App) {
    let (Some(recorder), Some(target)) = (s.dictation.recorder.take(), s.dictation.capture.take()) else { return };
    s.dictation.silence = None;
    let mut live = s.dictation.live_preview.take();
    if let Some(live) = live.as_mut() {
        live.close_capture();
    }
    let voice = s.dictation.capture_voice.take();
    let policy = s.dictation.capture_audio_policy.take();
    if let CaptureTarget::Composer { .. } = &target {
        // Keep the last live words visible and read-only until the final decode returns.
        let preview = s.composer_dictation.stop_recording();
        if !s.composer_dictation.live_preview.is_empty() && s.bots_ui.voice_bot.is_none() {
            s.composer.edit = rune::TextEdit::new(preview);
        }
    }
    let recorded = recorder.stop().and_then(|rec| {
        let bytes = std::fs::read(&rec.path).map_err(|e| e.to_string());
        std::fs::remove_file(&rec.path).ok();
        bytes.map(|b| (rec.duration, b))
    });
    if matches!(&target, CaptureTarget::Composer { .. })
        && let Some(voice_recorder) = s.dictation.composer_voice.as_ref().map(Arc::clone)
    {
        s.dictation.gemini_live_feed.take();
        match recorded {
            Ok((duration, bytes)) => {
                s.dictation.await_model(voice.as_ref(), s.env.clock.as_ref());
                if let Some(mut live) = live.take() {
                    // On-device composer dictation resolves its final text through the live
                    // session: a streaming model's stream is handed off, any preview/model
                    // without a stream decodes the whole recording in batch.
                    s.dictation.composer_voice = None;
                    let target = target.clone();
                    let voice = voice.clone();
                    let model_id = match &voice {
                        Some(VoiceProviderResolution::ReadyLocal { model_id, .. }) => Some(model_id.clone()),
                        _ => None,
                    };
                    let tx = s.dictation.jobs_tx.clone();
                    let usage = VoiceUsage::for_voice(s, voice.as_ref());
                    s.dictation.pending_jobs += 1;
                    std::thread::spawn(move || {
                        let result = finish_local_dictation_live(&mut live, &bytes, None, None, &usage);
                        tx.send(JobDone {
                            target,
                            result,
                            duration_seconds: duration,
                            bytes: Some(bytes),
                            policy,
                            voice,
                            model_id,
                        })
                        .ok();
                    });
                } else if let Err(error) = check_cloud_voice(s, voice.as_ref()) {
                    s.dictation.composer_voice = None;
                    fail_transcription(s, target, voice, policy, duration, bytes, error);
                } else {
                    voice_recorder.finish(&bytes);
                }
            }
            Err(error) => {
                s.dictation.composer_voice = None;
                let committed = s.composer_dictation.committed_live.clone();
                let recovered = aiden_voice::operation_gate::recover_committed_live_transcript(None, Some(&committed));
                if !recovered.is_empty() {
                    crate::hosts::voice::apply_composer_dictation_result(s, &recovered);
                } else {
                    crate::hosts::voice::restore_composer_draft(s);
                    s.toast_error_now(&format!("Couldn't record: {error}"), None);
                }
            }
        }
        return;
    }
    let feed = s.dictation.gemini_live_feed.take();
    match (recorded, feed) {
        (Ok((duration_seconds, bytes)), Some(feed)) => {
            let live = &s.dictation.gemini_live_transcription;
            live.push(&feed.id, &feed.capture.rest(&bytes));
            live.finish(&feed.id);
            if let CaptureTarget::Global { operation_id } = &target {
                s.dictation.coordinator.progress(DictationProgress::Finalizing, operation_id, None);
            }
            let id = feed.id;
            s.dictation.held_captures.push(HeldCapture {
                id,
                target,
                voice,
                policy,
                duration_seconds,
                bytes,
                awaiting_consent: false,
            });
        }
        (Ok((duration, bytes)), None) => {
            // The recording's length sizes the coordinator's watchdog (`reportProgress`).
            if let CaptureTarget::Global { operation_id } = &target {
                s.dictation.coordinator.progress(DictationProgress::Finalizing, operation_id, Some(duration));
            }
            spawn_pill_transcription(s, target, voice, policy, duration, bytes, None, live.take());
        }
        (Err(error), feed) => {
            if let Some(feed) = feed {
                s.dictation.gemini_live_transcription.cancel(&feed.id);
            }
            s.dictation.pending_jobs += 1;
            // The receiver lives on the app; it is only gone during shutdown.
            s.dictation
                .jobs_tx
                .send(JobDone {
                    target,
                    result: Err(format!("Couldn't record: {error}")),
                    duration_seconds: 0.0,
                    bytes: None,
                    policy,
                    voice,
                    model_id: None,
                })
                .ok();
        }
    }
}

/// Whether a recording's cloud provider, chosen when the microphone opened, is still the one set up
/// for voice. Nothing is uploaded otherwise (`createCloudTranscriber`).
fn check_cloud_voice(s: &App, voice: Option<&VoiceProviderResolution>) -> Result<(), String> {
    let Some(VoiceProviderResolution::ReadyCloud { provider, .. }) = voice else { return Ok(()) };
    let settings = settings_object(s);
    aiden_voice::transcription::with_resolved_cloud_provider(provider, || resolve_voice_now(s, &settings), |_| Ok(()))
}

/// Ends a recording that was not transcribed; its audio stays available to a retry.
fn fail_transcription(
    s: &mut App,
    target: CaptureTarget,
    voice: Option<VoiceProviderResolution>,
    policy: Option<DictationHistoryAudioPolicy>,
    duration_seconds: f64,
    bytes: Vec<u8>,
    error: String,
) {
    s.dictation.pending_jobs += 1;
    // The receiver lives on the app; it is only gone during shutdown.
    s.dictation
        .jobs_tx
        .send(JobDone {
            target,
            result: Err(error),
            duration_seconds,
            bytes: Some(bytes),
            policy,
            voice,
            model_id: None,
        })
        .ok();
}

/// Transcribes `bytes` (16 kHz mono WAV) on a worker thread through the resolved provider,
/// then runs the cleanup model when it applies. With `heard`, Gemini Live already transcribed the
/// recording and nothing is sent.
fn spawn_transcription(
    s: &mut App,
    target: CaptureTarget,
    voice: Option<VoiceProviderResolution>,
    policy: Option<DictationHistoryAudioPolicy>,
    duration_seconds: f64,
    bytes: Vec<u8>,
    heard: Option<String>,
) {
    spawn_pill_transcription(s, target, voice, policy, duration_seconds, bytes, heard, None);
}

/// [`spawn_transcription`] that first takes over the recording's live session, when it has one: a
/// streaming model's stream becomes the transcript, a preview gives way to one batch decode.
#[allow(clippy::too_many_arguments, reason = "one finished recording, moved whole to its worker thread")]
fn spawn_pill_transcription(
    s: &mut App,
    target: CaptureTarget,
    voice: Option<VoiceProviderResolution>,
    policy: Option<DictationHistoryAudioPolicy>,
    duration_seconds: f64,
    bytes: Vec<u8>,
    heard: Option<String>,
    live: Option<LivePreviewRunner>,
) {
    if heard.is_none()
        && let Err(error) = check_cloud_voice(s, voice.as_ref())
    {
        fail_transcription(s, target, voice, policy, duration_seconds, bytes, error);
        return;
    }
    let settings = settings_object(s);
    if heard.is_none() {
        s.dictation.await_model(voice.as_ref(), s.env.clock.as_ref());
    }
    let route = voice
        .as_ref()
        .map_or_else(|| Route::Local { host: Arc::clone(&s.dictation.local.host), request: None }, |v| route_for(s, v));
    let cleanup = match target {
        CaptureTarget::Global { .. } => dictation_cleanup(s, &settings),
        CaptureTarget::Composer { .. } => None,
    };
    let model = settings.get("voiceModel").and_then(Value::as_str).map(str::to_owned);
    let language = settings.get("voiceLanguage").and_then(Value::as_str).map(str::to_owned);
    let vocabulary = parse_dictation_vocabulary(settings.get("dictationVocabulary").unwrap_or(&Value::Null));
    let tx = s.dictation.jobs_tx.clone();
    let clock = Arc::clone(&s.env.clock);
    let now_ms = clock.now_ms() as f64;
    let started_ms = u64::try_from(clock.now_ms()).unwrap_or_default();
    s.dictation.pending_jobs += 1;
    // NOTE S-final3: an on-device decode holds a model lease until it finishes.
    let lease =
        matches!(route, Route::Local { request: Some(_), .. }).then(|| ModelLease::begin(&s.dictation.local.idle));
    use crate::tts::voice_recorder::{RecorderEngine, RecordingTranscription, transcribe_recording_with_core};
    let engine = match &route {
        Route::OpenAi { base_url, key } => RecorderEngine::OpenAi { base_url: base_url.clone(), key: key.clone() },
        Route::Gemini { endpoint, key } => RecorderEngine::Gemini { endpoint: endpoint.clone(), key: key.clone() },
        Route::Local { host, request } => RecorderEngine::Local { host: Arc::clone(host), request: request.clone() },
    };
    let model_id = match &route {
        _ if heard.is_some() => Some(aiden_voice::transcription::GEMINI_LIVE_TRANSCRIPTION_MODEL.to_owned()),
        Route::OpenAi { .. } => Some(aiden_voice::transcription::resolve_cloud_voice_model("openai", model.as_deref())),
        Route::Gemini { .. } => Some(aiden_voice::transcription::GEMINI_TRANSCRIPTION_MODEL.to_owned()),
        Route::Local { request, .. } => request.as_ref().map(|r| r.spec.id.to_owned()),
    };
    let usage = VoiceUsage::for_voice(s, voice.as_ref());
    let cancelled: Arc<AtomicBool> = Arc::default();
    let live_abort = LiveAbortController::new();
    let live_signal = live_abort.signal();
    if let CaptureTarget::Global { operation_id } = &target {
        s.dictation.pill_transcription = Some(PillTranscription {
            operation_id: operation_id.clone(),
            cancelled: Arc::clone(&cancelled),
            live: live_abort,
        });
    }
    // A stopped or failed live session has nothing to hand over: the recording is decoded whole.
    let live = live.filter(LivePreviewRunner::is_active).map(|mut live| {
        live.cancelled = Arc::clone(&cancelled);
        live
    });
    let budget_ms = aiden_voice::operation_gate::transcription_budget_ms(
        if matches!(route, Route::Local { .. }) { "local" } else { "cloud" },
        Some(duration_seconds),
    );
    std::thread::spawn(move || {
        let deadline = aiden_voice::operation_gate::DictationDeadline::new(budget_ms, started_ms);
        let result = heard
            .map_or_else(
                || {
                    // Nothing was captured: an empty result, not a request nobody can answer.
                    if aiden_voice::wav_audio::decode_wav_to_pcm16_16k(&bytes).is_ok_and(|pcm| pcm.is_empty()) {
                        return Ok(String::new());
                    }
                    if let Some(mut live) = live {
                        return finish_local_dictation_live(&mut live, &bytes, Some(live_signal), None, &usage)
                            .map(|done| done.text);
                    }
                    transcribe_recording_with_core(
                        &bytes,
                        &RecordingTranscription {
                            engine,
                            model,
                            language,
                            vocabulary,
                            duration_seconds,
                            aborted: Some(cancelled),
                            budget_ms: Some(budget_ms),
                            usage: usage.clone(),
                        },
                    )
                },
                Ok,
            )
            .and_then(|text| {
                let after_ms = u64::try_from(clock.now_ms()).unwrap_or_default();
                deadline.check_or_timeout(after_ms, None::<fn()>)?;
                let cleaned = cleanup
                    .as_ref()
                    .filter(|_| !text.trim().is_empty())
                    .and_then(|cleanup| cleanup.run(text.trim(), now_ms, &usage));
                Ok(Transcribed { text, cleaned })
            })
            // The pill's and the composer recorder's `voiceErrorMessage`: actionable, safe copy.
            .map_err(|raw| aiden_voice::operation_gate::voice_error_message(&raw));
        drop(lease);
        // The app may have shut down; then nobody waits for this transcript.
        tx.send(JobDone { target, result, duration_seconds, bytes: Some(bytes), policy, voice, model_id }).ok();
    });
}

fn pill_stage(payload: &DictationStatePayload) -> Option<DictationPillStage> {
    Some(match payload.state.as_str() {
        "recording" => DictationPillStage::Listening { preview: payload.message.clone().unwrap_or_default() },
        "stopping" | "finalizing" | "fallback" => DictationPillStage::Transcribing,
        // Retry sends the saved recording, the close button cancels.
        "fallback-consent" => DictationPillStage::Error { message: PILL_RECORDED_RETRY.to_owned(), retryable: true },
        "delivering" => DictationPillStage::Cleaning,
        "pasted" => DictationPillStage::Done { label: "Pasted".to_owned() },
        "copied" => DictationPillStage::Copied { reason: payload.reason, message: payload.message.clone() },
        "error" => DictationPillStage::Error {
            message: payload.message.clone().unwrap_or_else(|| "Dictation failed.".to_owned()),
            retryable: payload.retryable,
        },
        "cancelled" => DictationPillStage::Idle,
        _ => return None,
    })
}

/// Applies the coordinator's broadcasts: recorder start/stop, pill state, pill visibility.
fn apply_effects(s: &mut App) {
    loop {
        let outbox = std::mem::take(&mut s.dictation.coordinator.deps_mut().outbox);
        if outbox.is_empty() {
            break;
        }
        // `soundsEnabledRef`: `settings.dictationSounds === true`.
        let sounds = settings_object(s).get("dictationSounds").and_then(Value::as_bool) == Some(true);
        for payload in outbox {
            if sounds && let Some(cue) = crate::dictation_sounds::cue_for_state(&payload.state) {
                (s.dictation.cue_player)(cue);
            }
            match payload.state.as_str() {
                "recording" => {
                    if let (Some(op), Some(voice)) = (payload.operation_id.clone(), payload.voice.clone())
                        && s.dictation.recorder.is_none()
                    {
                        start_capture(s, CaptureTarget::Global { operation_id: op }, voice, payload.history_capture);
                        // The pill plays Start once the microphone opened.
                        if sounds && s.dictation.recorder.is_some() {
                            (s.dictation.cue_player)(aiden_voice::sounds::DictationCue::Start);
                        }
                    }
                }
                "stopping" => {
                    if matches!(&s.dictation.capture, Some(CaptureTarget::Global { operation_id }) if Some(operation_id) == payload.operation_id.as_ref())
                    {
                        stop_capture(s);
                    }
                }
                "cancelled" => {
                    if matches!(s.dictation.capture, Some(CaptureTarget::Global { .. }))
                        && let Some(recorder) = s.dictation.recorder.take()
                    {
                        recorder.cancel();
                        s.dictation.capture = None;
                        if let Some(mut live) = s.dictation.live_preview.take() {
                            live.stop();
                        }
                    }
                    if let Some(operation_id) = &payload.operation_id {
                        drop_gemini_live(s, operation_id);
                    }
                    s.dictation.slow_load.end();
                }
                _ => {}
            }
            if let Some(stage) = pill_stage(&payload) {
                s.dictation_pill.saved_to_history = payload.saved_to_history;
                s.dictation_pill.stage = stage;
            }
        }
    }
    // Cancelled, timed out or replaced: the coordinator no longer waits for this transcription.
    let current = s.dictation.coordinator.current_operation_id().map(str::to_owned);
    if let Some(given_up) =
        s.dictation.pill_transcription.take_if(|running| current.as_deref() != Some(running.operation_id.as_str()))
    {
        given_up.cancel();
    }
    let visible = s.dictation.coordinator.deps().pill_visible;
    if !visible {
        s.dictation_pill.stage = DictationPillStage::Idle;
    }
    s.dictation_pill.loading_model = s.dictation.loading_model();
    s.dictation.pill.publish(&s.dictation_pill, visible, &s.appearance, s.system_appearance());
}

/// Feeds the composer recorder's capture file into its `VoiceRecorderController` and settles its
/// finished transcription.
fn poll_composer_voice(s: &mut App) -> bool {
    let Some(recorder) = s.dictation.composer_voice.as_ref().map(Arc::clone) else {
        return false;
    };
    if recorder.is_recording() && recorder.feed_file() {
        stop_capture(s);
        return true;
    }
    let Some(result) = recorder.take_result() else {
        return false;
    };
    s.dictation.composer_voice = None;
    let done = JobDone {
        target: CaptureTarget::Composer { session_id: String::new() },
        result: result.map(|text| Transcribed { text, cleaned: None }),
        duration_seconds: 0.0,
        bytes: None,
        policy: None,
        voice: None,
        model_id: None,
    };
    finish_job(s, done);
    true
}

/// `AppSpec::poll` hook: pill commands, recorder level, finished transcriptions, coordinator timers.
pub fn poll(s: &mut App, tx: &mut rune::Tx) -> bool {
    let mut changed = poll_gemini_key_setup(s, tx);
    changed |= poll_gemini_live(s);
    changed |= poll_composer_voice(s);
    let now_ms = u64::try_from(s.env.clock.now_ms()).unwrap_or_default();
    changed |= s.dictation.slow_load.poll(&s.dictation.local.model_states, now_ms);
    for command in s.dictation.pill.drain() {
        changed = true;
        match command {
            PillCommand::Stop => s.dictation.coordinator.stop_recording(),
            PillCommand::Retry => retry(s),
            PillCommand::Dismiss => cancel(s),
        }
    }
    while let Ok(event) = s.dictation.hold_rx.try_recv() {
        changed = true;
        match event {
            HoldEvent::Released => s.dictation.coordinator.release(None),
            HoldEvent::Failed => s.dictation.coordinator.on_hold_watch_failed(),
            HoldEvent::DesktopReleased(operation_id) => s.dictation.coordinator.release(Some(&operation_id)),
        }
    }
    while let Ok((rev, outcome)) = s.dictation.hold_bind_rx.try_recv() {
        s.dictation.hold_bind_pending = s.dictation.hold_bind_pending.saturating_sub(1);
        changed |= crate::hosts::voice::finish_hold_portal_bind(s, rev, outcome);
    }
    if s.dictation.hold_bind_pending > 0 {
        tx.wake_after(ACTIVE_POLL);
    }
    for (event, at) in s.dictation.linux_portal().drain_events() {
        changed = true;
        hold_portal::apply(s, event, at);
    }
    // The coalesced trailing preload pass (`createLocalVoicePreloader`'s `again`).
    if !s.dictation.local.preload_running.load(Ordering::SeqCst)
        && s.dictation.local.preload_again.swap(false, Ordering::SeqCst)
    {
        schedule_preload(s);
    }
    if s.dictation.live_preview.is_some() {
        let mut updates: Vec<(String, LiveTranscriptSnapshot)> = Vec::new();
        if let Some(live) = s.dictation.live_preview.as_mut() {
            live.tail_capture_file();
            updates = live.drain_updates();
        }
        for (session_id, snapshot) in updates {
            if matches!(&s.dictation.capture, Some(CaptureTarget::Global { operation_id }) if *operation_id == session_id)
            {
                changed |= show_pill_words(s, &snapshot.committed, &snapshot.tentative);
            } else if crate::hosts::voice::apply_composer_stream_text(
                s,
                &session_id,
                &snapshot.committed,
                &snapshot.tentative,
            ) {
                changed = true;
            }
        }
    }
    let mut silence_fired = false;
    if let (Some(recorder), Some(detector)) = (&s.dictation.recorder, s.dictation.silence.as_mut()) {
        // `analyserRms` reads normalized amplitude; the recorder reports its smoothed RMS in dBFS.
        let rms = 10f64.powf(f64::from(recorder.level().rms_db()) / 20.0);
        let now = u64::try_from(s.env.clock.now_ms()).unwrap_or_default();
        detector.sample(rms, now, || silence_fired = true);
    }
    if silence_fired {
        s.dictation.silence = None;
        s.dictation.coordinator.stop_recording();
        changed = true;
    }
    if let Some(recorder) = &s.dictation.recorder {
        let level = (recorder.level().meter() * 100.0).clamp(0.0, 100.0) as u8;
        if level != s.dictation_pill.level_percent {
            s.dictation_pill.level_percent = level;
            changed = true;
        }
        if let rune::RecorderState::Failed(message) = recorder.state() {
            let message = format!("Couldn't record: {message}");
            if let Some(feed) = s.dictation.gemini_live_feed.take() {
                s.dictation.gemini_live_transcription.cancel(&feed.id);
            }
            match s.dictation.capture.take() {
                Some(CaptureTarget::Global { operation_id }) => {
                    s.dictation.recorder = None;
                    s.dictation.coordinator.error(&message, &operation_id, None);
                }
                Some(CaptureTarget::Composer { .. }) => {
                    s.dictation.recorder = None;
                    s.dictation.live_preview = None;
                    s.dictation.composer_voice = None;
                    s.composer_dictation = Default::default();
                    s.toast_error_now(&message, None);
                }
                None => s.dictation.recorder = None,
            }
            changed = true;
        }
    }
    while let Ok(done) = s.dictation.jobs_rx.try_recv() {
        s.dictation.pending_jobs = s.dictation.pending_jobs.saturating_sub(1);
        changed = true;
        finish_job(s, done);
    }
    while let Ok((id, result)) = s.dictation.history_retry_rx.try_recv() {
        s.dictation.pending_history_retries = s.dictation.pending_history_retries.saturating_sub(1);
        finish_history_retry(s, &id, result);
        changed = true;
    }
    // `localModels:progress`: the model manager's bars follow the running downloads.
    if s.dictation.local.downloading() {
        let progress = s.dictation.local.download_progress();
        if progress != s.voice_ui.local_voice.progress {
            s.voice_ui.local_voice.progress = progress;
            changed = true;
        }
        tx.wake_after(ACTIVE_POLL);
    }
    // A model delete running off the UI thread settles here (`crate::hosts::voice`).
    if !s.voice_ui.local_voice.deleting.is_empty() {
        changed |= crate::hosts::voice::settle_model_deletes(s);
        if !s.voice_ui.local_voice.deleting.is_empty() {
            tx.wake_after(ACTIVE_POLL);
        }
    }
    let now_ms = u64::try_from(s.env.clock.now_ms()).unwrap_or_default();
    // The last lease's end arms the idle unload from `localVoiceIdleUnloadMinutes`.
    let idle_ms =
        || aiden_voice::preferences::local_voice_idle_unload_ms(settings_object(s).get("localVoiceIdleUnloadMinutes"));
    if let Some(wait) = s.dictation.local.poll_idle_unload(now_ms, idle_ms) {
        tx.wake_after(wait);
    }
    // The Settings page's engine probe ("Checking…") settles when the worker answers.
    if s.voice_ui.local_voice.engine_checking {
        let refreshed = crate::hosts::voice::hydrate_voice_ui(s);
        if refreshed.local_voice.engine_checking {
            tx.wake_after(ACTIVE_POLL);
        } else {
            s.voice_ui.local_voice.engine_checking = false;
            s.voice_ui.local_voice.engine_error = refreshed.local_voice.engine_error;
            s.voice_ui.voice_input.resolution = refreshed.voice_input.resolution;
            changed = true;
        }
    }
    let now = u64::try_from(s.env.clock.now_ms()).unwrap_or_default();
    let due: Vec<TimerId> =
        s.dictation.coordinator.deps().timers.iter().filter(|(_, at)| *at <= now).map(|(id, _)| *id).collect();
    for id in due {
        s.dictation.coordinator.deps_mut().timers.retain(|(t, _)| *t != id);
        s.dictation.coordinator.fire_timer(id);
        changed = true;
    }
    if changed {
        apply_effects(s);
    }
    for text in std::mem::take(&mut s.dictation.coordinator.deps_mut().clipboard) {
        tx.copy(text);
    }
    // `element.onended`: a finished History recording stops showing Stop playback and deletes its
    // temporary staging WAV when `HistoryPlayback` drops.
    if let Some(playback) = s.dictation.playback.as_mut() {
        if matches!(playback.child.try_wait(), Ok(Some(_)) | Err(_)) {
            if s.voice_ui.history.playing_id.as_deref() == Some(playback.id.as_str()) {
                s.voice_ui.history.playing_id = None;
            }
            s.dictation.playback = None;
            changed = true;
        } else {
            tx.wake_after(ACTIVE_POLL);
        }
    }
    if s.dictation.busy() {
        tx.wake_after(ACTIVE_POLL);
    }
    changed
}

/// The pill's Retry (`retryDictation`): the coordinator opens a new operation and the kept audio
/// is transcribed again. While the pill asks about a recording Gemini Live could not transcribe,
/// Retry is the user's approval to send it.
pub fn retry(s: &mut App) {
    if let Some(held) = take_held(s, |h| h.awaiting_consent && matches!(h.target, CaptureTarget::Global { .. })) {
        s.dictation.coordinator.progress(DictationProgress::Fallback, &held.id, Some(held.duration_seconds));
        apply_effects(s);
        spawn_transcription(s, held.target, held.voice, held.policy, held.duration_seconds, held.bytes, None);
        return;
    }
    let Some(failed) = s.dictation.last_failed.take() else { return };
    s.dictation.coordinator.deps_mut().settings = settings_object(s);
    match s.dictation.coordinator.retry(&failed.operation_id) {
        Some(operation_id) => {
            apply_effects(s);
            spawn_transcription(
                s,
                CaptureTarget::Global { operation_id },
                failed.voice,
                failed.policy,
                failed.duration_seconds,
                failed.bytes,
                None,
            );
        }
        None => apply_effects(s),
    }
}

fn finish_job(s: &mut App, done: JobDone) {
    // A newer transcription still running keeps its own wait.
    if s.dictation.pending_jobs == 0 {
        s.dictation.slow_load.end();
    }
    match done.target {
        CaptureTarget::Global { operation_id } => {
            s.dictation.coordinator.deps_mut().settings = settings_object(s);
            let failed = done.result.is_err();
            // `dictationHistoryCapture`: audio goes to History for every dictation (`all`) or
            // only for failures (`failed`, the default).
            let keep = match done.policy {
                Some(DictationHistoryAudioPolicy::All) => true,
                Some(DictationHistoryAudioPolicy::Failed) => failed,
                _ => false,
            };
            let audio = done.bytes.as_deref().filter(|_| keep);
            let capture: Option<ParsedDictationCapture> =
                parse_dictation_capture(Some(done.duration_seconds), done.model_id.as_deref(), audio);
            match done.result {
                Ok(t) => {
                    s.dictation.coordinator.deps_mut().cleaned = t.cleaned.map(|c| (t.text.trim().to_owned(), c));
                    s.dictation.coordinator.result(&t.text, &operation_id, capture);
                }
                Err(message) => {
                    if let Some(bytes) = done.bytes {
                        s.dictation.last_failed = Some(FailedCapture {
                            operation_id: operation_id.clone(),
                            bytes,
                            duration_seconds: done.duration_seconds,
                            policy: done.policy,
                            voice: done.voice,
                        });
                    }
                    s.dictation.coordinator.error(&message, &operation_id, capture);
                }
            }
        }
        CaptureTarget::Composer { .. } => {
            let committed = s.composer_dictation.committed_live.clone();
            match done.result {
                Ok(t) => {
                    let recovered =
                        aiden_voice::operation_gate::recover_committed_live_transcript(Some(&t.text), Some(&committed));
                    if !recovered.is_empty() {
                        crate::hosts::voice::apply_composer_dictation_result(s, &recovered);
                    } else {
                        crate::hosts::voice::restore_composer_draft(s);
                        s.toast_error_now("No speech detected.", None);
                    }
                }
                Err(message) => {
                    let recovered =
                        aiden_voice::operation_gate::recover_committed_live_transcript(None, Some(&committed));
                    if !recovered.is_empty() {
                        crate::hosts::voice::apply_composer_dictation_result(s, &recovered);
                    } else {
                        crate::hosts::voice::restore_composer_draft(s);
                        s.toast_error_now(&message, None);
                    }
                }
            }
        }
    }
}

/// One History Retry (`retryDictationHistoryEntry`'s deps), run off the UI thread: the voice and
/// credentials were resolved on the main thread when Retry was pressed.
struct HistoryRetryDeps {
    store: DictationHistoryStore,
    voice: RetryVoice,
    route: Route,
    model: Option<String>,
    language: Option<String>,
    vocabulary: Vec<String>,
    usage: VoiceUsage,
    dictionary: Vec<aiden_voice::dictionary::DictationDictionaryEntry>,
    clipboard: Option<String>,
}

impl DictationHistoryRetryDeps for HistoryRetryDeps {
    fn get_entry(&self, id: &str) -> Result<Option<aiden_voice::history_store::DictationHistoryEntry>, String> {
        self.store.get(id)
    }

    fn read_audio(&self, id: &str) -> Result<Option<aiden_voice::history_store::DictationAudio>, String> {
        self.store.read_audio(id)
    }

    fn complete_retry(
        &mut self,
        id: &str,
        text: &str,
        raw_text: Option<&str>,
        provider: aiden_voice::history::DictationHistoryProvider,
        model_id: Option<&str>,
    ) -> Result<(), String> {
        self.store.complete_retry(id, text, raw_text, provider, model_id)
    }

    fn fail_retry(&mut self, id: &str, error: &str) -> Result<(), String> {
        self.store.fail_retry(id, error)
    }

    fn resolve_voice(&mut self) -> Result<RetryVoice, String> {
        Ok(self.voice.clone())
    }

    fn transcribe_local(&mut self, pcm: &[i16], model_id: &str) -> Result<String, String> {
        let result = match &self.route {
            Route::Local { host, request: Some(request) } => {
                host.transcribe(request, pcm.to_vec()).map(|t| t.text).map_err(|e| e.to_string())
            }
            _ => Err(LOCAL_MODEL_MISSING.to_owned()),
        };
        self.usage.on_device(model_id, &result);
        result
    }

    fn transcribe_cloud(
        &mut self,
        audio_base64: &str,
        mime_type: &str,
        _provider: aiden_voice::history::DictationHistoryProvider,
    ) -> Result<String, String> {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD.decode(audio_base64).map_err(|e| e.to_string())?;
        let input = CloudTranscriptionInput {
            bytes: &bytes,
            mime_type,
            model: self.model.as_deref(),
            language: self.language.as_deref(),
            vocabulary: &self.vocabulary,
            budget_ms: None,
        };
        match &self.route {
            Route::OpenAi { base_url, key: Some(key) } => self.usage.transcribe_openai(base_url, key, &input),
            Route::Gemini { endpoint, key: Some(key) } => self.usage.transcribe_gemini(endpoint, key, &input),
            Route::OpenAi { key: None, .. } => Err(OPENAI_KEY_MISSING.to_owned()),
            Route::Gemini { key: None, .. } => Err(GEMINI_KEY_MISSING.to_owned()),
            Route::Local { .. } => Err(LOCAL_MODEL_MISSING.to_owned()),
        }
    }

    fn apply_dictionary(&self, text: &str) -> String {
        apply_dictation_dictionary(text, &self.dictionary)
    }

    fn write_clipboard(&mut self, text: &str) {
        self.clipboard = Some(text.to_owned());
    }

    fn cloud_model_id(&self, provider: aiden_voice::history::DictationHistoryProvider) -> Option<String> {
        Some(match provider {
            aiden_voice::history::DictationHistoryProvider::Gemini => {
                aiden_voice::transcription::GEMINI_TRANSCRIPTION_MODEL.to_owned()
            }
            _ => aiden_voice::transcription::resolve_cloud_voice_model("openai", self.model.as_deref()),
        })
    }
}

const OPENAI_KEY_MISSING: &str = "Set up OpenAI in Settings → Providers to use voice input.";
const GEMINI_KEY_MISSING: &str = "Set up Google Gemini in Settings → Providers to use voice input.";
const LOCAL_MODEL_MISSING: &str =
    "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech.";

/// History's Retry (`dictation:historyRetry`): transcribes the saved recording again with the
/// current voice settings, applies the dictionary, copies the text and updates the entry. The
/// row stays busy until the background job answers.
pub fn retry_history_entry(s: &mut App, id: String) {
    if !s.voice_ui.history.busy_ids.insert(id.clone()) {
        return;
    }
    let settings = settings_object(s);
    let resolution = resolve_voice_now(s, &settings);
    let voice = match &resolution {
        VoiceProviderResolution::ReadyLocal { model_id, .. } => RetryVoice::Local { model_id: model_id.clone() },
        VoiceProviderResolution::ReadyCloud { provider: "gemini", .. } => RetryVoice::Gemini,
        VoiceProviderResolution::ReadyCloud { .. } => RetryVoice::Openai,
        VoiceProviderResolution::NeedsSetup { reason } => {
            RetryVoice::NeedsSetup(aiden_voice::budget::voice_setup_message(*reason).to_owned())
        }
    };
    let mut deps = HistoryRetryDeps {
        store: history_store(&s.paths.user_data, s.env.clock.clone(), resolve_dictation_history_policy(&settings)),
        voice,
        route: route_for(s, &resolution),
        model: settings.get("voiceModel").and_then(Value::as_str).map(str::to_owned),
        language: settings.get("voiceLanguage").and_then(Value::as_str).map(str::to_owned),
        vocabulary: parse_dictation_vocabulary(settings.get("dictationVocabulary").unwrap_or(&Value::Null)),
        usage: VoiceUsage::for_voice(s, Some(&resolution)),
        dictionary: parse_dictation_dictionary(settings.get("dictationDictionary").unwrap_or(&Value::Null)),
        clipboard: None,
    };
    let tx = s.dictation.history_retry_tx.clone();
    s.dictation.pending_history_retries += 1;
    std::thread::spawn(move || {
        let result = retry_dictation_history(&mut deps, &id, None);
        // The text reaches the clipboard on the UI thread (`clipboard.writeText`).
        let result = result.map(|text| deps.clipboard.unwrap_or(text));
        tx.send((id, result)).ok();
    });
}

fn finish_history_retry(s: &mut App, id: &str, result: Result<String, String>) {
    use aiden_feature_voice::history::{HISTORY_RETRY_DONE, HISTORY_RETRY_FAILED};
    s.voice_ui.history.busy_ids.remove(id);
    match result {
        Ok(text) => {
            s.dictation.queue_copy(text);
            s.toast_now(crate::app::ToastKind::Success, HISTORY_RETRY_DONE, None);
        }
        Err(message) => {
            let message = message.trim();
            s.toast_error_now(if message.is_empty() { HISTORY_RETRY_FAILED } else { message }, None);
        }
    }
    let settings = settings_object(s);
    let store = history_store(&s.paths.user_data, s.env.clock.clone(), resolve_dictation_history_policy(&settings));
    s.voice_ui.history.items = Some(store.list().unwrap_or_default());
}

/// NOTE S-final3. Rust-only (TS `local-speech-idle-unload.test.ts` drives the policy; these drive
/// the desktop's use of it): model leases from warm-ups and decodes gate the idle unload.
#[cfg(test)]
mod local_live_dictation_tests {
    use std::collections::VecDeque;

    use super::*;

    const LIVE_RATE: usize = 16_000;

    /// Syllable-like bursts: 160 ms of tone, then a 40 ms gap.
    fn speech(ms: usize) -> Vec<i16> {
        let len = (LIVE_RATE * ms) / 1_000;
        (0..len)
            .map(|index| if index % 3_200 < 2_560 { (6_000.0 * (index as f64 / 7.0).sin()).round() as i16 } else { 0 })
            .collect()
    }

    fn concat(parts: &[Vec<i16>]) -> Vec<i16> {
        parts.iter().flat_map(|part| part.iter().copied()).collect()
    }

    #[derive(Default)]
    struct FakeStreamState {
        started: Option<LiveStreamCallback<Result<(), String>>>,
        feeds: VecDeque<LiveStreamCallback<Result<LiveTranscriptSnapshot, String>>>,
        finalized: Option<LiveStreamCallback<Result<String, String>>>,
    }

    struct FakeStream {
        state: Mutex<FakeStreamState>,
        fed: Mutex<Vec<usize>>,
        cancels: AtomicUsize,
    }

    impl FakeStream {
        fn new() -> Arc<Self> {
            Arc::new(Self {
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

        fn open(&self) {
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
    }

    impl LiveStreamDriver for FakeStream {
        fn start(&self, done: LiveStreamCallback<Result<(), String>>) {
            self.state.lock().unwrap().started = Some(done);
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

    fn streaming_manager(streams: Arc<Mutex<Vec<Arc<FakeStream>>>>) -> LivePreviewManager {
        let ids = Arc::new(AtomicUsize::new(0));
        let open_stream: LiveOpenStreamFn = Arc::new(move |_model| {
            let stream = FakeStream::new();
            streams.lock().unwrap().push(Arc::clone(&stream));
            stream as Arc<dyn LiveStreamDriver>
        });
        LivePreviewManager::new(LivePreviewManagerDeps {
            supports_live_preview: Arc::new(|model| model == "parakeet-v3-metal"),
            decode: Arc::new(|_, _| Ok("preview".to_owned())),
            supports_streaming: Some(Arc::new(|model| model == "parakeet-unified-en-0.6b")),
            open_stream: Some(open_stream),
            new_id: Arc::new(move || format!("live-{}", ids.fetch_add(1, Ordering::SeqCst) + 1)),
            warn: None,
            schedule: Arc::new(|_, _| Arc::new(|| {})),
            now: Arc::new(|| 0),
        })
    }

    fn start_live_session(
        manager: Arc<LivePreviewManager>,
        model_id: &str,
    ) -> (LiveDictationSession, Arc<DictationLiveOwner>) {
        let (updates_tx, updates_rx) = channel();
        let owner = DictationLiveOwner::new(1, "doc", updates_tx);
        let session_owner = Arc::clone(&owner);
        let session = LiveDictationSession::start(session_owner, manager, model_id, updates_rx);
        (session, owner)
    }

    #[test]
    fn a_streaming_local_dictation_publishes_through_the_owner_and_finishes_with_its_stream_text() {
        let streams = Arc::new(Mutex::new(Vec::<Arc<FakeStream>>::new()));
        let manager = Arc::new(streaming_manager(Arc::clone(&streams)));
        let (mut session, _owner) = start_live_session(Arc::clone(&manager), "parakeet-unified-en-0.6b");
        assert!(session.is_active());
        assert!(session.streaming);
        assert_eq!(session.session_id, "live-1");
        let stream = {
            let streams = streams.lock().unwrap();
            Arc::clone(&streams[0])
        };
        stream.open();
        let first = speech(100);
        session.push(&first);
        assert_eq!(stream.in_flight(), 1);
        stream.answer(LiveTranscriptSnapshot { committed: String::new(), tentative: "hello".to_owned() });
        assert_eq!(
            session.drain_updates(),
            vec![(
                "live-1".to_owned(),
                LiveTranscriptSnapshot { committed: String::new(), tentative: "hello".to_owned() }
            )]
        );

        let recording = concat(&[speech(300), speech(500)]);
        let batches = Arc::new(AtomicUsize::new(0));
        let batch_counter = Arc::clone(&batches);
        let batch: LiveBatchDecodeFn = Arc::new(move || {
            batch_counter.fetch_add(1, Ordering::SeqCst);
            Ok("from batch".to_owned())
        });
        let handle = session.finish("parakeet-unified-en-0.6b", recording.clone(), batch, None, None);
        assert_eq!(manager.size(), 0, "the stream was handed to the final transcription");
        stream.drain();
        assert_eq!(*stream.fed.lock().unwrap(), vec![first.len(), recording.len() - first.len()]);
        assert!(stream.finalizing());
        stream.finalize(" Hello world. ");
        assert_eq!(handle.result(), Some(Ok("Hello world.".to_owned())));
        assert_eq!(batches.load(Ordering::SeqCst), 0, "the stream's own final text is the dictation");
        assert_eq!(stream.cancels(), 0);
    }

    #[test]
    fn a_failed_local_stream_falls_back_to_one_batch_decode_for_the_dictation() {
        let streams = Arc::new(Mutex::new(Vec::<Arc<FakeStream>>::new()));
        let manager = Arc::new(streaming_manager(Arc::clone(&streams)));
        let (mut session, _owner) = start_live_session(Arc::clone(&manager), "parakeet-unified-en-0.6b");
        let stream = {
            let streams = streams.lock().unwrap();
            Arc::clone(&streams[0])
        };
        stream.open();
        let recording = speech(200);
        session.push(&recording);
        stream.fail_feed("worker crashed");

        let batches = Arc::new(AtomicUsize::new(0));
        let batch_counter = Arc::clone(&batches);
        let batch: LiveBatchDecodeFn = Arc::new(move || {
            batch_counter.fetch_add(1, Ordering::SeqCst);
            Ok("from batch".to_owned())
        });
        let handle = session.finish("parakeet-unified-en-0.6b", recording, batch, None, None);
        assert_eq!(handle.result(), Some(Ok("from batch".to_owned())));
        assert_eq!(batches.load(Ordering::SeqCst), 1);
        assert_eq!(stream.cancels(), 1);
        assert_eq!(manager.size(), 0);
    }

    #[test]
    fn a_stream_that_finalizes_empty_after_speech_falls_back_to_batch_decode() {
        let streams = Arc::new(Mutex::new(Vec::<Arc<FakeStream>>::new()));
        let manager = Arc::new(streaming_manager(Arc::clone(&streams)));
        let (mut session, _owner) = start_live_session(Arc::clone(&manager), "parakeet-unified-en-0.6b");
        let stream = {
            let streams = streams.lock().unwrap();
            Arc::clone(&streams[0])
        };
        stream.open();
        let recording = speech(400);
        session.push(&recording);
        stream.drain();

        let batches = Arc::new(AtomicUsize::new(0));
        let fallbacks = Arc::new(AtomicUsize::new(0));
        let batch_counter = Arc::clone(&batches);
        let fallback_counter = Arc::clone(&fallbacks);
        let batch: LiveBatchDecodeFn = Arc::new(move || {
            batch_counter.fetch_add(1, Ordering::SeqCst);
            Ok("from batch".to_owned())
        });
        let on_fallback: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            fallback_counter.fetch_add(1, Ordering::SeqCst);
        });
        let handle = session.finish("parakeet-unified-en-0.6b", recording, batch, None, Some(on_fallback));
        stream.drain();
        assert!(stream.finalizing());
        stream.finalize("");
        assert_eq!(handle.result(), Some(Ok("from batch".to_owned())));
        assert_eq!(batches.load(Ordering::SeqCst), 1);
        assert_eq!(fallbacks.load(Ordering::SeqCst), 1);
        assert_eq!(manager.size(), 0);
    }

    #[test]
    fn cancelling_or_invalidating_the_owner_ends_the_live_stream() {
        let streams = Arc::new(Mutex::new(Vec::<Arc<FakeStream>>::new()));
        let manager = Arc::new(streaming_manager(Arc::clone(&streams)));
        let (session, owner) = start_live_session(Arc::clone(&manager), "parakeet-unified-en-0.6b");
        let stream = {
            let streams = streams.lock().unwrap();
            Arc::clone(&streams[0])
        };
        stream.open();
        owner.invalidate();
        assert_eq!(stream.cancels(), 1);
        assert_eq!(manager.size(), 0);
        assert!(!session.is_active(), "the invalidated owner no longer publishes");

        let (mut second, _owner) = start_live_session(Arc::clone(&manager), "parakeet-unified-en-0.6b");
        assert_eq!(manager.size(), 1);
        assert!(second.is_active());
        second.stop();
        assert_eq!(manager.size(), 0);
        let second_stream = {
            let streams = streams.lock().unwrap();
            Arc::clone(&streams[1])
        };
        assert_eq!(second_stream.cancels(), 1);
        assert!(!second.is_active());
    }
}

#[cfg(test)]
mod idle_unload_tests {
    use super::*;

    fn voice() -> (tempfile::TempDir, LocalVoice) {
        let temp = tempfile::tempdir().unwrap();
        let command = SpeechWorkerCommand { program: PathBuf::from("/nonexistent/aiden-worker"), args: Vec::new() };
        let voice = LocalVoice::with_command(temp.path(), command, temp.path().join("silero.onnx"));
        (temp, voice)
    }

    #[test]
    fn a_transcription_shows_loading_model_only_after_its_own_model_is_slow() {
        let states = ModelStates::default();
        let set = |model: &str, state| states.lock().unwrap().insert(model.to_owned(), state);
        let local = |model: &str| VoiceProviderResolution::ReadyLocal { model_id: model.to_owned(), automatic: false };
        let mut wait = SlowModelLoad::default();

        // A cloud transcription never waits for a model.
        set("small", LocalSpeechModelLifecycle::Loading);
        wait.begin(None, &states, 0);
        assert!(!wait.poll(&states, 10_000) && !wait.loading());

        // The warm-up began before the capture ended; the grace period runs from the wait.
        wait.begin(Some(&local("small")), &states, 1_000);
        assert!(!wait.poll(&states, 2_999) && !wait.loading());
        assert!(wait.poll(&states, 3_000) && wait.loading());
        wait.end();
        assert!(!wait.loading());

        // Another model's load, or a quick one, says nothing.
        wait.begin(Some(&local("large")), &states, 5_000);
        assert!(!wait.poll(&states, 60_000) && !wait.loading());
        set("large", LocalSpeechModelLifecycle::Loading);
        assert!(!wait.poll(&states, 60_100));
        set("large", LocalSpeechModelLifecycle::Ready);
        assert!(!wait.poll(&states, 63_000) && !wait.loading());
    }

    #[test]
    fn the_last_model_lease_arms_the_idle_unload_and_a_new_lease_cancels_it() {
        let (_temp, voice) = voice();
        let minute = Some(60_000);
        // A warm-up and a decode overlap: the decode ending first arms nothing.
        let warm = ModelLease::begin(&voice.idle);
        let decode = ModelLease::begin(&voice.idle);
        drop(decode);
        assert_eq!(voice.poll_idle_unload(1_000, || minute), None);
        assert!(!voice.idle_unload_armed(), "a lease still in flight keeps the model");
        // The last lease ends: the period is read and the timer runs from now.
        drop(warm);
        assert_eq!(voice.poll_idle_unload(2_000, || minute), Some(Duration::from_millis(60_000)));
        assert_eq!(voice.poll_idle_unload(32_000, || unreachable!()), Some(Duration::from_millis(30_000)));
        // A new use cancels the pending unload.
        let again = ModelLease::begin(&voice.idle);
        assert_eq!(voice.poll_idle_unload(70_000, || minute), None);
        assert!(!voice.idle_unload_armed());
        drop(again);
        assert_eq!(voice.poll_idle_unload(70_000, || minute), Some(Duration::from_millis(60_000)));
        // It fires once, then nothing is armed until the model is used again.
        assert_eq!(voice.poll_idle_unload(130_000, || minute), None);
        assert!(!voice.idle_unload_armed());
        voice.reconfigure_idle();
        assert_eq!(voice.poll_idle_unload(131_000, || minute), None, "an unloaded model has nothing to re-arm");
    }

    #[test]
    fn a_changed_idle_period_re_arms_from_now_and_never_keeps_the_model() {
        let (_temp, voice) = voice();
        drop(ModelLease::begin(&voice.idle));
        assert_eq!(voice.poll_idle_unload(0, || Some(600_000)), Some(Duration::from_millis(600_000)));
        voice.reconfigure_idle();
        assert_eq!(voice.poll_idle_unload(10_000, || Some(60_000)), Some(Duration::from_millis(60_000)));
        voice.reconfigure_idle();
        assert_eq!(voice.poll_idle_unload(20_000, || None), None, "Never keeps the model loaded");
        assert!(!voice.idle_unload_armed());
    }
}

#[cfg(all(test, unix))]
mod delete_tests {
    use super::*;

    const WORKER: &str = r#"import json, sys
for raw in iter(sys.stdin.readline, ""):
    frame = json.loads(raw).get("frame") or json.loads(raw)
    print(json.dumps({"version": frame["version"], "kind": "result", "requestId": frame["requestId"], "loadMs": 1}), flush=True)
"#;

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..20_000 {
            if done() {
                return;
            }
            std::thread::park_timeout(Duration::from_millis(1));
        }
        panic!("waited too long: {what}");
    }

    /// local-speech.ts:308-318: a preload that comes while the files are going waits for them, so
    /// it cannot load a model that is half deleted.
    #[test]
    fn a_warm_up_waits_until_a_deleted_models_files_are_gone() {
        let temp = tempfile::tempdir().unwrap();
        let worker = temp.path().join("worker.py");
        std::fs::write(&worker, WORKER).unwrap();
        let command =
            SpeechWorkerCommand { program: PathBuf::from("python3"), args: vec!["-u".into(), worker.into_os_string()] };
        let voice = LocalVoice::with_command(temp.path(), command, PathBuf::new());
        let id = voice.catalog[0].id.clone();
        let spec = aiden_voice::local_speech::catalog::speech_model(&id).unwrap();
        // Enough files that deleting them takes far longer than a warm-up.
        let folder = voice.models_root.join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        for index in 0..10_000 {
            std::fs::write(folder.join(index.to_string()), b"").unwrap();
        }
        let path = folder.to_string_lossy().into_owned();
        voice.host.warm(spec, &path, None).unwrap();

        assert!(voice.start_delete(&id));
        wait_until("the delete releases the model", || voice.host.held_model_id().is_none());
        voice.host.warm(spec, &path, None).unwrap();
        assert!(!folder.exists(), "nothing was loaded before the delete was done");
        wait_until("the delete ends", || !voice.deleting().contains(&id));
        assert_eq!(voice.take_finished_deletes(), [(id, Ok(()))]);
        voice.host.release();
    }
}

#[cfg(test)]
mod cleanup_usage_tests {
    use aiden_chat_orchestration::title::{TitleModelRuntime, TitleStreamFn};
    use aiden_limits::usage_store::{UsageDatabase, UsagePersistence, UsageStore, UsageStoreOptions};
    use aiden_pi_ai::{AbortHandle, AssistantMessage, AssistantMessageEvent, EventStream, Model, StopReason, Usage};

    use super::*;

    #[derive(Default)]
    struct MemoryPersistence(Mutex<Option<UsageDatabase>>);

    impl UsagePersistence for MemoryPersistence {
        fn load(&self) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn save(&self, database: &UsageDatabase) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(database.clone());
            Ok(())
        }
    }

    fn test_usage() -> (Arc<MemoryPersistence>, VoiceUsage) {
        let persistence = Arc::new(MemoryPersistence::default());
        let store = Arc::new(UsageStore::new(
            Arc::clone(&persistence) as Arc<dyn UsagePersistence>,
            Arc::new(aiden_testkit::FakeClock::new(1_700_000_000_000)),
            Arc::new(aiden_limits::zone::UTC),
            UsageStoreOptions { save_delay_ms: 0, ..UsageStoreOptions::default() },
        ));
        (persistence, VoiceUsage::new(store, None))
    }

    fn test_model() -> Model {
        Model {
            id: "gpt-4o-mini".to_owned(),
            name: "GPT-4o mini".to_owned(),
            provider: "openai".to_owned(),
            ..Model::default()
        }
    }

    #[test]
    fn cleanup_timeout_without_message_records_unreported_cancelled_usage() {
        let (persistence, usage) = test_usage();
        let (_hold_tx, rx) = channel::<AssistantMessageEvent>();
        let rx = Arc::new(Mutex::new(Some(rx)));
        let streams = Arc::new(TitleStreamFn(Arc::new(move |_, _, _| {
            let rx = rx.lock().unwrap().take().expect("one stream");
            Ok(EventStream::new(rx, AbortHandle::new()))
        })));
        let cleanup = DictationCleanup {
            provider_id: "openai".to_owned(),
            model_id: "gpt-4o-mini".to_owned(),
            local: false,
            runtime: Some(TitleModelRuntime {
                provider_id: "openai".to_owned(),
                provider_label: "OpenAI".to_owned(),
                local: false,
                model: test_model(),
                api_key: None,
                headers: Vec::new(),
                streams,
            }),
        };
        assert_eq!(cleanup.run_with_timeout("um hello", 1_700_000_000_000.0, Duration::from_millis(20), &usage), None);
        let db = persistence.0.lock().unwrap().clone().expect("usage saved");
        assert_eq!(db.buckets.len(), 1);
        let bucket = &db.buckets[0];
        assert_eq!(bucket.source, "voice-transcription");
        assert_eq!(bucket.provider_id, "openai");
        assert_eq!(bucket.provider_label, "openai");
        assert_eq!(bucket.model_id, "gpt-4o-mini");
        assert!(!bucket.local);
        assert_eq!(bucket.cancelled_requests, 1.0);
        assert_eq!(bucket.failed_requests, 0.0);
        assert_eq!(bucket.completed_requests, 0.0);
        assert_eq!(bucket.unmetered_requests, 1.0);
        assert_eq!(bucket.unpriced_hosted_requests, 1.0);
    }

    #[test]
    fn cleanup_timeout_with_aborted_message_records_reported_cancelled_tokens() {
        let (persistence, usage) = test_usage();
        let streams = Arc::new(TitleStreamFn(Arc::new(move |model, _, _| {
            let (tx, rx) = channel();
            let abort = AbortHandle::new();
            let watch = abort.clone();
            let model = model.clone();
            std::thread::spawn(move || {
                let (_hold, tick) = channel::<()>();
                while !watch.is_aborted() {
                    tick.recv_timeout(Duration::from_millis(5)).ok();
                }
                let mut msg = AssistantMessage::pending(&model, 1_700_000_000_000.0);
                msg.stop_reason = StopReason::Aborted;
                msg.usage = Usage { input: 12.0, output: 5.0, total_tokens: 17.0, ..Usage::default() };
                drop(tx.send(AssistantMessageEvent::Error { reason: StopReason::Aborted, error: msg }));
            });
            Ok(EventStream::new(rx, abort))
        })));
        let cleanup = DictationCleanup {
            provider_id: "openai".to_owned(),
            model_id: "gpt-4o-mini".to_owned(),
            local: false,
            runtime: Some(TitleModelRuntime {
                provider_id: "openai".to_owned(),
                provider_label: "OpenAI".to_owned(),
                local: false,
                model: test_model(),
                api_key: None,
                headers: Vec::new(),
                streams,
            }),
        };
        assert_eq!(cleanup.run_with_timeout("um hello", 1_700_000_000_000.0, Duration::from_millis(20), &usage), None);
        let db = persistence.0.lock().unwrap().clone().expect("usage saved");
        assert_eq!(db.buckets.len(), 1);
        let bucket = &db.buckets[0];
        assert_eq!(bucket.source, "voice-transcription");
        assert_eq!(bucket.provider_id, "openai");
        assert_eq!(bucket.provider_label, "OpenAI");
        assert_eq!(bucket.model_id, "gpt-4o-mini");
        assert_eq!(bucket.cancelled_requests, 1.0);
        assert_eq!(bucket.reported_token_requests, 1.0);
        assert_eq!(bucket.unmetered_requests, 0.0);
        assert_eq!(bucket.tokens.input, 12.0);
        assert_eq!(bucket.tokens.output, 5.0);
        assert_eq!(bucket.tokens.total, 17.0);
    }
}
