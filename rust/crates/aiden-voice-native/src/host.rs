//! The parent side of the speech worker (`local-speech.ts` + `local-speech-worker-host.ts`): one
//! child process holds at most one model; requests run one at a time (the speech lane); a
//! worker that holds another model, or another SenseVoice language, is retired before the next
//! request; a crash or a missed deadline retries once in a fresh worker; and retiring the
//! process is how native memory goes back to the OS.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_json::Object;
use aiden_voice::budget::{LOAD_DEADLINE_MS, STATUS_DEADLINE_MS, VoiceSetupReason, voice_setup_message};
use aiden_voice::local_speech::catalog::{SpeechModelFamily, SpeechModelSpec};
use aiden_voice::local_speech::lane::{LaneAbortError, LaneTaskId, LocalSpeechLane};
use aiden_voice::local_speech::model_state::{LocalSpeechModelState, LocalSpeechStateEvent};
use aiden_voice::local_speech::process_core::{
    ProcessClientError, ProcessWorkerMessage, STDERR_TAIL_LIMIT, WorkerAudioInput, audio_seconds, run_with_crash_retry,
    transcribe_deadline_ms,
};
use aiden_voice::local_speech::worker_host::{
    LoadedWorkerModel, SpeechWorkerTarget, needs_fresh_worker, speech_language_key,
};
use aiden_voice::local_speech::worker_wire::{
    TranscribeFrameInput, WireAudio, decode_worker_line, encode_parent_line, load_frame, release_frame, status_frame,
    transcribe_frame,
};

const STATUS_DEADLINE: Duration = Duration::from_millis(STATUS_DEADLINE_MS);
const LOAD_DEADLINE: Duration = Duration::from_millis(LOAD_DEADLINE_MS);
/// How long an ended worker's last stderr lines are waited for: they are already in the pipe, but
/// a program the worker started could still hold it open.
const LAST_WORDS_WAIT: Duration = Duration::from_secs(1);

/// How to start the worker: normally this app's own executable with the worker flag.
#[derive(Clone, Debug)]
pub struct SpeechWorkerCommand {
    /// The program.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<OsString>,
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    replies: Receiver<String>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    /// Disconnected once `stderr` holds everything the worker wrote.
    stderr_ended: Receiver<()>,
}

impl Worker {
    fn spawn(command: &SpeechWorkerCommand) -> Result<Self, String> {
        let mut child = Command::new(&command.program)
            .args(&command.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn_locked()
            .map_err(|e| format!("The on-device transcription worker couldn't start: {e}"))?;
        let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            child.kill().ok();
            child.wait().ok();
            return Err("The on-device transcription worker couldn't start.".to_owned());
        };
        let (tx, replies) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let tail = Arc::new(Mutex::new(VecDeque::new()));
        let sink = Arc::clone(&tail);
        let (reading, stderr_ended) = channel::<()>();
        std::thread::spawn(move || {
            let _reading = reading;
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                let mut tail = sink.lock().unwrap_or_else(PoisonError::into_inner);
                if tail.len() == STDERR_TAIL_LIMIT {
                    tail.pop_front();
                }
                tail.push_back(line);
            }
        });
        Ok(Self { child, stdin, replies, stderr: tail, stderr_ended })
    }

    /// Sends one frame and waits for its reply. A closed pipe or a missed deadline is a crash.
    fn request(
        &mut self,
        frame: Object,
        audio: Option<&WireAudio>,
        kind: &str,
        deadline: Duration,
        aborted: Option<&AtomicBool>,
    ) -> Result<ProcessWorkerMessage, ProcessClientError> {
        let request_id = frame.get("requestId").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned();
        let line = encode_parent_line(frame, audio);
        if self
            .stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.write_all(b"\n"))
            .and_then(|()| self.stdin.flush())
            .is_err()
        {
            return Err(ProcessClientError::Crash(
                "The on-device transcription worker stopped unexpectedly.".to_owned(),
            ));
        }
        let poll_slice = Duration::from_millis(50);
        let mut waited = Duration::ZERO;
        loop {
            if aborted.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return Err(ProcessClientError::Closed(LaneAbortError.to_string()));
            }
            let Some(remaining) = deadline.checked_sub(waited) else {
                return Err(ProcessClientError::Crash(
                    "On-device transcription took too long and was stopped.".to_owned(),
                ));
            };
            let wait = if aborted.is_some() { remaining.min(poll_slice) } else { remaining };
            match self.replies.recv_timeout(wait) {
                Ok(line) => match decode_worker_line(&line, kind) {
                    Some(message) if message.request_id() == request_id => return Ok(message),
                    _ => {}
                },
                Err(RecvTimeoutError::Timeout) => {
                    waited = waited.saturating_add(wait);
                    if aborted.is_none() || waited >= deadline {
                        return Err(ProcessClientError::Crash(
                            "On-device transcription took too long and was stopped.".to_owned(),
                        ));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ProcessClientError::Crash(
                        "The on-device transcription worker stopped unexpectedly.".to_owned(),
                    ));
                }
            }
        }
    }

    fn stderr_tail(&self) -> Vec<String> {
        self.stderr.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned().collect()
    }

    /// Terminates the process and waits for it, so its native memory is returned. Answers with the
    /// last stderr lines, read only after the process ended: a crash closes stdout, which is what
    /// the host notices, before the lines about it are read.
    fn retire(mut self) -> Vec<String> {
        drop(self.stdin);
        self.child.kill().ok();
        self.child.wait().ok();
        self.stderr_ended.recv_timeout(LAST_WORDS_WAIT).ok();
        self.stderr.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned().collect()
    }
}

#[derive(Default)]
struct HostState {
    worker: Option<Worker>,
    held: Option<LoadedWorkerModel>,
    next_id: u64,
    last_stderr: Vec<String>,
}

impl HostState {
    fn request_id(&mut self) -> String {
        self.next_id += 1;
        format!("r{}", self.next_id)
    }

    fn retire(&mut self) {
        self.held = None;
        if let Some(worker) = self.worker.take() {
            self.last_stderr = worker.retire();
        }
    }

    /// Whether the worker is there and has not ended by itself (`host.current()`).
    fn running(&mut self) -> bool {
        self.worker.as_mut().is_some_and(|w| w.child.try_wait().ok().flatten().is_none())
    }

    /// The worker, started when needed. `target` is recorded as held before the caller sends its
    /// load or transcribe: one that then fails can leave the native model partly built, so another
    /// model must not reuse this worker, and deleting the model must retire it.
    fn acquire(
        &mut self,
        command: &SpeechWorkerCommand,
        target: Option<&SpeechWorkerTarget>,
    ) -> Result<&mut Worker, ProcessClientError> {
        if !self.running() {
            self.retire();
        }
        let worker = match self.worker.take() {
            Some(worker) => worker,
            None => Worker::spawn(command).map_err(ProcessClientError::Crash)?,
        };
        if let Some(target) = target {
            self.held = Some(LoadedWorkerModel {
                model_id: target.model_id.clone(),
                language_key: speech_language_key(target.family, target.language.as_deref()),
            });
        }
        Ok(self.worker.insert(worker))
    }
}

/// What one local transcription needs (`LocalSpeechTranscribeInput`).
#[derive(Clone, Debug)]
pub struct LocalTranscribeRequest {
    /// Model spec.
    pub spec: SpeechModelSpec,
    /// Installed model directory.
    pub model_directory: String,
    /// Effective language, or `None` to detect.
    pub language: Option<String>,
    /// `voiceTranslateToEnglish`.
    pub translate: bool,
    /// `voiceTrimSilenceEnabled`.
    pub trim_silence: bool,
    /// The bundled Silero VAD model.
    pub vad_model_path: String,
    /// `dictationVocabularyFromSettings`.
    pub vocabulary: Vec<String>,
}

/// A transcription's result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalTranscript {
    /// Recognized text.
    pub text: String,
    /// Detected language.
    pub language: Option<String>,
}

/// The engine status `engineStatus` reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeEngineStatus {
    /// Whether the engine loads.
    pub ready: bool,
    /// Why not.
    pub error: Option<String>,
}

#[derive(Default)]
struct LaneCoordinator {
    lane: LocalSpeechLane,
    cancelled: HashSet<LaneTaskId>,
    active_abort: Option<(LaneTaskId, Arc<AtomicBool>)>,
}

struct LaneGuard<'a> {
    host: &'a NativeSpeechHost,
    id: LaneTaskId,
    aborted: Arc<AtomicBool>,
}

impl Drop for LaneGuard<'_> {
    fn drop(&mut self) {
        let mut coord = self.host.lane.lock().unwrap_or_else(PoisonError::into_inner);
        if coord.active_abort.as_ref().is_some_and(|(id, _)| *id == self.id) {
            coord.active_abort = None;
        }
        coord.lane.complete_active(self.id);
        coord.cancelled.remove(&self.id);
        self.host.lane_cv.notify_all();
    }
}

/// Told about each worker crash during a transcription: the attempt (1 or 2) and the worker's last
/// stderr lines, which never hold a transcript.
pub type CrashListener = Box<dyn Fn(u32, &[String]) + Send + Sync>;

/// Told why a voice engine cannot start, in the native loader's words. People are shown
/// [`voice_setup_message`] in their place.
pub type EngineUnavailableListener = Box<dyn Fn(&str) + Send + Sync>;

/// Callback notified whenever [`LocalSpeechModelState`] emits a transition.
pub type ModelStateListener = Box<dyn Fn(&LocalSpeechStateEvent) + Send>;

#[derive(Default)]
struct ModelStateHub {
    state: LocalSpeechModelState,
    flushed: usize,
    listeners: Vec<ModelStateListener>,
}

impl ModelStateHub {
    fn flush(&mut self) {
        let events = self.state.events();
        if self.flushed >= events.len() {
            return;
        }
        let fresh: Vec<LocalSpeechStateEvent> = events[self.flushed..].to_vec();
        self.flushed = events.len();
        for event in &fresh {
            for listener in &self.listeners {
                listener(event);
            }
        }
    }
}

/// The speech worker supervisor. Clone the `Arc` into worker threads; calls serialize through
/// [`LocalSpeechLane`] and publish model lifecycle transitions through [`LocalSpeechModelState`].
pub struct NativeSpeechHost {
    command: SpeechWorkerCommand,
    lane: Mutex<LaneCoordinator>,
    lane_cv: Condvar,
    state: Mutex<HostState>,
    model_state: Mutex<ModelStateHub>,
    known_status: Mutex<HashMap<&'static str, NativeEngineStatus>>,
    crashed: OnceLock<CrashListener>,
    unavailable: OnceLock<EngineUnavailableListener>,
    closed: AtomicBool,
}

impl NativeSpeechHost {
    /// A host that starts workers with `command`.
    #[must_use]
    pub fn new(command: SpeechWorkerCommand) -> Self {
        Self {
            command,
            lane: Mutex::new(LaneCoordinator::default()),
            lane_cv: Condvar::new(),
            state: Mutex::new(HostState::default()),
            model_state: Mutex::new(ModelStateHub::default()),
            known_status: Mutex::new(HashMap::new()),
            crashed: OnceLock::new(),
            unavailable: OnceLock::new(),
            closed: AtomicBool::new(false),
        }
    }

    /// Tells `listener` about worker crashes (`onCrash`). Only the first listener is kept.
    pub fn on_crash(&self, listener: impl Fn(u32, &[String]) + Send + Sync + 'static) {
        self.crashed.set(Box::new(listener)).ok();
    }

    /// Tells `listener` why an engine cannot start, for the log. Only the first listener is kept.
    pub fn on_engine_unavailable(&self, listener: impl Fn(&str) + Send + Sync + 'static) {
        self.unavailable.set(Box::new(listener)).ok();
    }

    fn report_unavailable(&self, reason: &str) {
        if let Some(listener) = self.unavailable.get() {
            listener(reason);
        }
    }

    /// `LocalSpeechWorkerError`: an engine that cannot start gets stable restart advice in place of
    /// the native loader's wording, which goes to the log.
    fn failure_message(&self, code: &str, message: String) -> String {
        if code != "engine-unavailable" {
            return message;
        }
        self.report_unavailable(&message);
        voice_setup_message(VoiceSetupReason::LocalEngineUnavailable).to_owned()
    }

    /// Ends the work in progress and the worker, for good: a server that stops does not wait for a
    /// decode, and nothing starts another worker behind it.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some((_, active)) = &self.lane.lock().unwrap_or_else(PoisonError::into_inner).active_abort {
            active.store(true, Ordering::SeqCst);
        }
        self.lane_cv.notify_all();
        self.state().retire();
        self.mark_model_unloaded();
    }

    /// Subscribe to [`LocalSpeechModelState`] transitions (`loading`, `ready`, `unloaded`, `failed`).
    pub fn on_model_state(&self, listener: impl Fn(&LocalSpeechStateEvent) + Send + 'static) {
        self.model_state.lock().unwrap_or_else(PoisonError::into_inner).listeners.push(Box::new(listener));
    }

    /// Recorded [`LocalSpeechModelState`] events.
    #[must_use]
    pub fn model_state_events(&self) -> Vec<LocalSpeechStateEvent> {
        self.model_state.lock().unwrap_or_else(PoisonError::into_inner).state.events().to_vec()
    }

    /// Currently loaded model id reported by [`LocalSpeechModelState`].
    #[must_use]
    pub fn model_state_loaded(&self) -> Option<String> {
        self.model_state.lock().unwrap_or_else(PoisonError::into_inner).state.loaded().map(str::to_owned)
    }

    /// Enqueue a task in [`LocalSpeechLane`] and wait until it is active (or cancelled).
    fn acquire_lane(&self, external_abort: Option<Arc<AtomicBool>>) -> Result<LaneGuard<'_>, LaneAbortError> {
        let aborted = external_abort.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let (id, immediate) = {
            let mut coord = self.lane.lock().unwrap_or_else(PoisonError::into_inner);
            if aborted.load(Ordering::Relaxed) || self.closed.load(Ordering::SeqCst) {
                return Err(LaneAbortError);
            }
            let (id, immediate) = coord.lane.enqueue();
            if immediate {
                coord.active_abort = Some((id, Arc::clone(&aborted)));
            }
            (id, immediate)
        };
        if !immediate {
            let mut coord = self.lane.lock().unwrap_or_else(PoisonError::into_inner);
            while coord.lane.active_id() != Some(id) {
                let stopped = aborted.load(Ordering::Relaxed) || self.closed.load(Ordering::SeqCst);
                if coord.cancelled.remove(&id) || stopped {
                    coord.lane.cancel(id);
                    return Err(LaneAbortError);
                }
                let (next, _) =
                    self.lane_cv.wait_timeout(coord, Duration::from_millis(50)).unwrap_or_else(PoisonError::into_inner);
                coord = next;
            }
            if aborted.load(Ordering::Relaxed) || self.closed.load(Ordering::SeqCst) {
                coord.lane.complete_active(id);
                self.lane_cv.notify_all();
                return Err(LaneAbortError);
            }
            coord.active_abort = Some((id, Arc::clone(&aborted)));
        }
        Ok(LaneGuard { host: self, id, aborted })
    }

    /// Cancel the currently active lane task (if any) so queued work can proceed immediately.
    pub fn cancel_active(&self) -> bool {
        let mut coord = self.lane.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(active_id) = coord.lane.active_id() else {
            return false;
        };
        if coord.lane.cancel(active_id)
            && let Some((_, flag)) = coord.active_abort.as_ref().filter(|(id, _)| *id == active_id)
        {
            flag.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    fn state(&self) -> std::sync::MutexGuard<'_, HostState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn mark_model_unloaded(&self) {
        let mut hub = self.model_state.lock().unwrap_or_else(PoisonError::into_inner);
        hub.state.mark_unloaded();
        hub.flush();
    }

    /// The model the worker was last asked to load, even if that load failed part-way.
    #[must_use]
    pub fn held_model_id(&self) -> Option<String> {
        self.state().held.as_ref().map(|h| h.model_id.clone())
    }

    /// The last retired or crashed worker's stderr tail (diagnostics; never transcripts).
    #[must_use]
    pub fn last_stderr(&self) -> Vec<String> {
        let state = self.state();
        state.worker.as_ref().map_or_else(|| state.last_stderr.clone(), Worker::stderr_tail)
    }

    /// `engineStatus`: whether the engine for `family` loads. The first answer per engine is
    /// kept (whether a native engine loads is fixed for the life of the app); a failed launch is
    /// not. A worker started only for the probe is retired again.
    pub fn engine_status(&self, family: SpeechModelFamily) -> NativeEngineStatus {
        let gguf = family == SpeechModelFamily::ParakeetGguf;
        let key = if gguf { "gguf" } else { "sherpa" };
        if let Some(known) = self.known_status.lock().unwrap_or_else(PoisonError::into_inner).get(key) {
            return known.clone();
        }
        let Ok(_lane) = self.acquire_lane(None) else {
            return NativeEngineStatus { ready: false, error: Some(LaneAbortError.to_string()) };
        };
        let mut state = self.state();
        let reused = state.running();
        if !reused {
            state.retire();
            self.mark_model_unloaded();
        }
        let request_id = state.request_id();
        let frame = status_frame(&request_id, gguf.then_some(family.as_str()));
        let result = state
            .acquire(&self.command, None)
            .and_then(|worker| worker.request(frame, None, "status", STATUS_DEADLINE, Some(&self.closed)));
        let status = match result {
            Ok(ProcessWorkerMessage::StatusResult { ready, error, .. }) => {
                if let Some(error) = error.as_deref().filter(|_| !ready) {
                    self.report_unavailable(error);
                }
                let status = NativeEngineStatus { ready, error };
                self.known_status.lock().unwrap_or_else(PoisonError::into_inner).insert(key, status.clone());
                status
            }
            Ok(ProcessWorkerMessage::Failure { code, message, .. }) => {
                NativeEngineStatus { ready: false, error: Some(self.failure_message(&code, message)) }
            }
            Ok(_) => {
                NativeEngineStatus { ready: false, error: Some("Unexpected reply from the speech worker.".to_owned()) }
            }
            Err(error) => {
                state.retire();
                self.mark_model_unloaded();
                NativeEngineStatus { ready: false, error: Some(error.to_string()) }
            }
        };
        if !reused && state.held.is_none() {
            state.retire();
        }
        status
    }

    fn prepare(&self, state: &mut HostState, target: &SpeechWorkerTarget) {
        if needs_fresh_worker(state.held.as_ref(), target) || !state.running() {
            state.retire();
            self.mark_model_unloaded();
        }
    }

    /// `warmLocalVoice`: load the model so the first dictation does not pay for it.
    ///
    /// # Errors
    /// The worker's failure message.
    pub fn warm(&self, spec: &SpeechModelSpec, model_directory: &str, language: Option<&str>) -> Result<(), String> {
        let _lane = self.acquire_lane(None).map_err(|e| e.to_string())?;
        let target = SpeechWorkerTarget {
            model_id: spec.id.to_owned(),
            family: spec.family,
            language: language.map(str::to_owned),
        };
        let mut state = self.state();
        if self.model_state_loaded().as_deref() == Some(spec.id) && state.running() {
            return Ok(());
        }
        self.prepare(&mut state, &target);
        let mut load_req = {
            let mut hub = self.model_state.lock().unwrap_or_else(PoisonError::into_inner);
            let mut req = hub.state.request(spec.id);
            req.announce_load(&mut hub.state);
            hub.flush();
            req
        };
        let request_id = state.request_id();
        let frame = load_frame(&request_id, spec, model_directory, language);
        let reply = state
            .acquire(&self.command, Some(&target))
            .and_then(|worker| worker.request(frame, None, "load", LOAD_DEADLINE, Some(&self.closed)));
        match reply {
            Ok(ProcessWorkerMessage::LoadResult { .. }) => {
                let mut hub = self.model_state.lock().unwrap_or_else(PoisonError::into_inner);
                load_req.succeed(&mut hub.state);
                hub.flush();
                Ok(())
            }
            Ok(ProcessWorkerMessage::Failure { code, message, .. }) => {
                let message = self.failure_message(&code, message);
                // A load that failed part-way may hold native memory: retire it.
                state.retire();
                let mut hub = self.model_state.lock().unwrap_or_else(PoisonError::into_inner);
                load_req.fail(&mut hub.state, &message, false);
                hub.flush();
                Err(message)
            }
            Ok(_) => {
                let msg = "Unexpected reply from the speech worker.".to_owned();
                let mut hub = self.model_state.lock().unwrap_or_else(PoisonError::into_inner);
                load_req.fail(&mut hub.state, &msg, false);
                hub.flush();
                Err(msg)
            }
            Err(error) => {
                state.retire();
                let msg = error.to_string();
                let mut hub = self.model_state.lock().unwrap_or_else(PoisonError::into_inner);
                load_req.fail(&mut hub.state, &msg, false);
                hub.flush();
                Err(msg)
            }
        }
    }

    /// `transcribeLocalPcm16`: decode `pcm` (16 kHz mono) with `request`'s model, retrying once in a
    /// fresh worker after a crash.
    ///
    /// # Errors
    /// The worker's failure (its user-facing message), or the crash after the retry.
    pub fn transcribe(
        &self,
        request: &LocalTranscribeRequest,
        pcm: Vec<i16>,
    ) -> Result<LocalTranscript, ProcessClientError> {
        self.transcribe_cancellable(request, pcm, None)
    }

    /// [`Self::transcribe`] with an optional cancellation flag (`LocalSpeechLane` abort).
    ///
    /// # Errors
    /// The worker's failure, cancellation (`ProcessClientError::Closed`), or the crash after retry.
    pub fn transcribe_cancellable(
        &self,
        request: &LocalTranscribeRequest,
        pcm: Vec<i16>,
        abort: Option<Arc<AtomicBool>>,
    ) -> Result<LocalTranscript, ProcessClientError> {
        let lane = self.acquire_lane(abort).map_err(|e| ProcessClientError::Closed(e.to_string()))?;
        let target = SpeechWorkerTarget {
            model_id: request.spec.id.to_owned(),
            family: request.spec.family,
            language: request.language.clone(),
        };
        let audio = WireAudio::Pcm16(pcm);
        let WireAudio::Pcm16(pcm) = &audio;
        let deadline_ms = transcribe_deadline_ms(audio_seconds(&WorkerAudioInput::Pcm16(pcm.clone())));
        let deadline = Duration::from_millis(deadline_ms);
        let mut state = self.state();
        let input = TranscribeFrameInput {
            spec: &request.spec,
            model_directory: &request.model_directory,
            language: request.language.as_deref(),
            translate: request.translate,
            trim_silence: request.trim_silence,
            vad_model_path: &request.vad_model_path,
            vocabulary: &request.vocabulary,
        };
        let mut load_req = {
            let hub = self.model_state.lock().unwrap_or_else(PoisonError::into_inner);
            hub.state.request(request.spec.id)
        };
        let crash_tail = RefCell::new(Vec::new());
        let outcome = run_with_crash_retry(
            |_attempt| {
                self.prepare(&mut state, &target);
                {
                    let mut hub = self.model_state.lock().unwrap_or_else(PoisonError::into_inner);
                    load_req.announce_load(&mut hub.state);
                    hub.flush();
                }
                let request_id = state.request_id();
                let frame = transcribe_frame(&request_id, &input);
                let reply = state.acquire(&self.command, Some(&target)).and_then(|worker| {
                    worker.request(frame, Some(&audio), "transcribe", deadline, Some(&lane.aborted))
                });
                let result = match reply {
                    Ok(ProcessWorkerMessage::TranscribeResult { text, language, .. }) => {
                        Ok(LocalTranscript { text, language })
                    }
                    Ok(ProcessWorkerMessage::Failure { message, code, .. }) => {
                        let message = self.failure_message(&code, message);
                        Err(ProcessClientError::WorkerFailure { code, message })
                    }
                    Ok(_) => Err(ProcessClientError::Crash("Unexpected reply from the speech worker.".to_owned())),
                    Err(error) => Err(error),
                };
                // `onCrash`: the crashed (or hung) worker is replaced before the retry; its stderr
                // tail is kept for diagnostics.
                if result.as_ref().is_err_and(ProcessClientError::is_crash) || lane.aborted.load(Ordering::Relaxed) {
                    state.retire();
                    self.mark_model_unloaded();
                    crash_tail.borrow_mut().clone_from(&state.last_stderr);
                }
                result
            },
            || lane.aborted.load(Ordering::Relaxed),
            |_error, attempt| {
                if let Some(listener) = self.crashed.get() {
                    listener(attempt, &crash_tail.borrow());
                }
            },
        );
        match &outcome {
            Ok(_) => {
                let mut hub = self.model_state.lock().unwrap_or_else(PoisonError::into_inner);
                load_req.succeed(&mut hub.state);
                hub.flush();
            }
            Err(error) => {
                let aborted = lane.aborted.load(Ordering::Relaxed);
                if state.worker.is_some() && !state.running() {
                    state.retire();
                    self.mark_model_unloaded();
                }
                let mut hub = self.model_state.lock().unwrap_or_else(PoisonError::into_inner);
                load_req.fail(&mut hub.state, &error.to_string(), aborted);
                hub.flush();
            }
        }
        outcome
    }

    /// `releaseRecognizer` / the idle unload: retire the worker so its native memory is freed.
    pub fn release(&self) {
        let Ok(_lane) = self.acquire_lane(None) else { return };
        let mut state = self.state();
        if state.worker.is_some() {
            // Ask politely first; the process exit is what frees the model.
            let request_id = state.request_id();
            if let Some(worker) = state.worker.as_mut() {
                worker.request(release_frame(&request_id), None, "release", STATUS_DEADLINE, Some(&self.closed)).ok();
            }
        }
        state.retire();
        self.mark_model_unloaded();
    }

    /// `deleteLocalSpeechModel` / `releaseRecognizer`: retires the worker when it holds `model_id`,
    /// then runs `work` before any other speech request, so a queued warm-up or live-preview decode
    /// cannot load the model between the release and the delete. Waits for the request in progress.
    ///
    /// # Errors
    /// The host was shut down; `work` did not run.
    pub fn with_model_released<T>(&self, model_id: &str, work: impl FnOnce() -> T) -> Result<T, LaneAbortError> {
        let _lane = self.acquire_lane(None)?;
        {
            let mut state = self.state();
            let held = state.held.as_ref().is_some_and(|held| held.model_id == model_id);
            if held || self.model_state_loaded().as_deref() == Some(model_id) {
                state.retire();
                self.mark_model_unloaded();
            }
        }
        Ok(work())
    }
}

impl Drop for NativeSpeechHost {
    fn drop(&mut self) {
        self.state().retire();
    }
}
