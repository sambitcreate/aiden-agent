//! On-device speech for the headless server (`packages/cli/src/speech.ts`): `aiden speech`, and the
//! `/speech*` routes a paired phone dictates through.
//!
//! Models live in `<agentDir>/voice-models` and the choice in `<agentDir>/speech.json`. A model is
//! downloaded only when a person asks for that one, from its pinned address, and is checked against
//! its pinned size and SHA-256. Decoding runs in a worker: this executable, started again with
//! [`WORKER_FLAG`], so its native memory goes away with it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::speech::{
    AIDEN_REMOTE_MAX_PCM16_BYTES, AidenRemoteSpeechDependencies, AidenRemoteSpeechServiceCore, AidenRemoteSpeechStatus,
    RemoteSpeechDownloadState, RemoteSpeechEngineStatus, RemoteSpeechModel, RemoteSpeechUsageRecord,
    decode_aiden_remote_pcm16_to_int16, remote_speech_model,
};
use aiden_voice::local_speech::catalog::{SPEECH_MODELS, SpeechModelFamily, effective_language, speech_model};
use aiden_voice::local_speech::downloads::{
    DownloadModelSpec, DownloadPhase, LocalModelDownloadState, LocalModelDownloadStatus, SpeechModelManager,
    SpeechModelManagerOptions,
};
use aiden_voice_native::{LocalTranscribeRequest, NativeSpeechHost, SpeechWorkerCommand, WORKER_FLAG};
use base64::Engine as _;
use serde_json::{Map, Value, json};

use crate::daemon_turns::usage::record_usage_request;
use crate::serve_lifetime::{acquire_lease, atomic_json, read_json};
use crate::serve_startup::OutputSink;

/// `aiden speech`'s usage line.
const USAGE: &str = "Usage: speech status|download <id>|select <id>|delete <id>|transcribe <pcm16-file> <model-id>";
/// The longest a stop waits for downloads to let go of their files, and for the worker to end.
const STOP_WAIT: Duration = Duration::from_secs(1);

/// The parts of this build speech runs on. Tests bring their own model server and worker.
#[derive(Clone, Debug)]
pub struct SpeechParts {
    /// Starts the speech worker.
    pub worker: SpeechWorkerCommand,
    /// The bundled voice activity model.
    pub vad_model_path: PathBuf,
    /// The models on offer.
    pub catalog: Vec<DownloadModelSpec>,
}

impl SpeechParts {
    /// This executable as its own worker, and the models every computer can run
    /// (`PORTABLE_SPEECH_MODELS`).
    #[must_use]
    pub fn of_this_build() -> Self {
        let program = std::env::current_exe().unwrap_or_default();
        Self {
            vad_model_path: aiden_voice_native::library::vad_model_path(&program),
            worker: SpeechWorkerCommand { program, args: vec![OsString::from(WORKER_FLAG)] },
            catalog: SPEECH_MODELS.iter().filter(|m| m.hosts.is_none()).map(DownloadModelSpec::from).collect(),
        }
    }
}

/// `createCliSpeech`: the speech service of one agent directory.
pub struct CliSpeech {
    service: Arc<AidenRemoteSpeechServiceCore>,
    runtime: Arc<Runtime>,
}

impl CliSpeech {
    /// Starts nothing: the first request that needs the engine starts the worker.
    #[must_use]
    pub fn new(agent_dir: &Path, parts: SpeechParts, stderr: OutputSink) -> Self {
        // Pre-1.0: the unverified Parakeet folder is removed, not migrated.
        drop(std::fs::remove_dir_all(agent_dir.join("parakeet-models")));
        let models_root = agent_dir.join("voice-models");
        let mut options = SpeechModelManagerOptions::new(models_root);
        options.catalog = Some(parts.catalog.clone());
        let host = NativeSpeechHost::new(parts.worker);
        let log = Arc::clone(&stderr);
        host.on_crash(move |attempt, tail| {
            let tail = aiden_shared::redaction::redact_diagnostic_text(&tail.join("\n"));
            log(&format!("[local-speech] worker crashed (attempt {attempt})\n{tail}\n"));
        });
        host.on_engine_unavailable(move |reason| {
            let reason = aiden_shared::redaction::redact_diagnostic_text(reason);
            stderr(&format!("[local-speech] engine unavailable: {reason}\n"));
        });
        let runtime = Arc::new(Runtime {
            agent_dir: agent_dir.to_path_buf(),
            models: Arc::new(SpeechModelManager::new(options)),
            host,
            vad_model_path: parts.vad_model_path,
            catalog: parts.catalog,
            settings: Mutex::default(),
        });
        let service = Arc::new(AidenRemoteSpeechServiceCore::new(Arc::new(CliSpeechDeps(Arc::clone(&runtime)))));
        Self { service, runtime }
    }

    /// The service the Remote router serves `/speech*` from.
    #[must_use]
    pub fn service(&self) -> Arc<AidenRemoteSpeechServiceCore> {
        Arc::clone(&self.service)
    }

    /// `stop`: cancels downloads (their partial files stay for the next one) and ends the worker.
    pub async fn stop(&self) {
        let runtime = Arc::clone(&self.runtime);
        let stopping = tokio::task::spawn_blocking(move || {
            runtime.models.stop_downloads(STOP_WAIT);
            runtime.host.shutdown();
        });
        drop(tokio::time::timeout(STOP_WAIT * 2, stopping).await);
    }
}

/// `speechCommand`: `aiden speech …`. It holds the server's lease, so it refuses to change models
/// under a running server.
///
/// # Errors
/// The usage line, or why the command could not be done.
pub async fn speech_command(
    agent_dir: &Path,
    cwd: &Path,
    args: &[String],
    parts: SpeechParts,
    stderr: OutputSink,
) -> Result<Value, String> {
    let mut lease = acquire_lease(&agent_dir.join("serve"), false, None)?;
    let speech = CliSpeech::new(agent_dir, parts, stderr);
    let outcome = run_command(&speech, cwd, args).await;
    speech.stop().await;
    lease.release();
    outcome
}

async fn run_command(speech: &CliSpeech, cwd: &Path, args: &[String]) -> Result<Value, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let service = &speech.service;
    let status: HostResult<AidenRemoteSpeechStatus> = match words.as_slice() {
        [] | ["status"] => service.status().await,
        ["download", id] => {
            let accepted = speech.runtime.models.accept_download(id)?;
            tokio::task::spawn_blocking(move || accepted.run()).await.map_err(|e| e.to_string())??;
            service.status().await
        }
        ["select", id] => service.select(&json!({ "modelId": id })).await,
        ["delete", id] => service.delete_model(id).await,
        ["transcribe", file, id] => {
            let pcm =
                crate::cli::read_regular_file_capped(&cwd.join(file), AIDEN_REMOTE_MAX_PCM16_BYTES, "Audio recording")?;
            let transcript = service
                .transcribe(&json!({
                    "encoding": "pcm_s16le",
                    "sampleRate": 16_000,
                    "channels": 1,
                    "pcmBase64": base64::engine::general_purpose::STANDARD.encode(pcm),
                    "modelId": id,
                }))
                .await
                .map_err(|e| e.to_string())?;
            return serde_json::to_value(transcript).map_err(|e| e.to_string());
        }
        _ => return Err(USAGE.to_owned()),
    };
    serde_json::to_value(status.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

struct Runtime {
    agent_dir: PathBuf,
    models: Arc<SpeechModelManager>,
    host: NativeSpeechHost,
    vad_model_path: PathBuf,
    catalog: Vec<DownloadModelSpec>,
    /// Held over each read and write of `speech.json`.
    settings: Mutex<()>,
}

impl Runtime {
    fn settings_file(&self) -> PathBuf {
        self.agent_dir.join("speech.json")
    }

    fn settings(&self) -> HostResult<Map<String, Value>> {
        read_json(&self.settings_file()).map(Option::unwrap_or_default).map_err(HostError::msg)
    }

    fn select(&self, model_id: &str) -> HostResult<()> {
        let _held = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
        let mut settings = self.settings()?;
        settings.insert("localVoiceModel".to_owned(), model_id.into());
        atomic_json(&self.settings_file(), &settings).map_err(HostError::msg)
    }

    /// `transcribePcm16Base64`: one decode in the worker with the saved dictation settings.
    fn transcribe(&self, pcm_base64: &str, model_id: &str) -> HostResult<String> {
        let installed = self.models.is_model_installed(model_id);
        let Some(spec) = speech_model(model_id).filter(|_| installed) else {
            return Err(HostError::msg("The local speech model is not installed."));
        };
        let settings = self.settings()?;
        let flag = |key: &str| settings.get(key).and_then(Value::as_bool);
        let request = LocalTranscribeRequest {
            spec: *spec,
            model_directory: self.models.model_dir(model_id).to_string_lossy().into_owned(),
            language: effective_language(spec, settings.get("voiceLanguage").and_then(Value::as_str)).0,
            translate: flag("voiceTranslateToEnglish") == Some(true),
            trim_silence: aiden_tts::voice_trim_silence_enabled(flag("voiceTrimSilence")),
            vad_model_path: self.vad_model_path.to_string_lossy().into_owned(),
            vocabulary: Vec::new(),
        };
        let pcm = decode_aiden_remote_pcm16_to_int16(pcm_base64)?;
        self.host.transcribe(&request, pcm).map(|t| t.text).map_err(|e| HostError::msg(e.to_string()))
    }
}

fn remote_download(state: LocalModelDownloadState) -> RemoteSpeechDownloadState {
    let phase = match state.phase {
        DownloadPhase::Download => "download",
        DownloadPhase::Verify => "verify",
        DownloadPhase::Extract => "extract",
    };
    let status = match state.status {
        LocalModelDownloadStatus::Downloading => "downloading",
        LocalModelDownloadStatus::Failed => "failed",
    };
    RemoteSpeechDownloadState {
        id: state.model_id,
        percentage: state.percentage.into(),
        phase: phase.to_owned(),
        status: status.to_owned(),
        error: state.error,
    }
}

struct CliSpeechDeps(Arc<Runtime>);

impl CliSpeechDeps {
    /// Runs `work` off the async threads: it reads files or waits for the worker.
    fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Runtime) -> HostResult<T> + Send + 'static,
    ) -> BoxFut<'_, HostResult<T>> {
        let runtime = Arc::clone(&self.0);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || work(&runtime)).await.map_err(|e| HostError::msg(e.to_string()))?
        })
    }
}

impl AidenRemoteSpeechDependencies for CliSpeechDeps {
    fn get_local_voice_model(&self) -> BoxFut<'_, HostResult<String>> {
        self.blocking(|runtime| {
            Ok(runtime.settings()?.get("localVoiceModel").and_then(Value::as_str).unwrap_or_default().to_owned())
        })
    }

    fn set_local_voice_model(&self, model_id: String) -> BoxFut<'_, HostResult<()>> {
        self.blocking(move |runtime| runtime.select(&model_id))
    }

    fn list_models(&self) -> Vec<RemoteSpeechModel> {
        let runtime = &self.0;
        runtime.models.list_models().into_iter().map(|model| remote_speech_model(model, &runtime.catalog)).collect()
    }

    fn local_model_download_states(&self) -> BoxFut<'_, Vec<RemoteSpeechDownloadState>> {
        let states = self.0.models.local_model_download_states().into_iter().map(remote_download).collect();
        Box::pin(async move { states })
    }

    fn download_model(&self, id: String) -> BoxFut<'_, HostResult<()>> {
        // Listed before this returns, so the reply to the phone already shows it.
        let accepted = self.0.models.accept_download(&id);
        Box::pin(async move {
            let accepted = accepted.map_err(HostError::msg)?;
            let done = tokio::task::spawn_blocking(move || accepted.run()).await;
            done.map_err(|e| HostError::msg(e.to_string()))?.map_err(HostError::msg)
        })
    }

    fn cancel_download(&self, id: &str) -> bool {
        self.0.models.cancel_download(id)
    }

    fn delete_model(&self, id: String) -> BoxFut<'_, HostResult<()>> {
        self.blocking(move |runtime| runtime.models.delete_model(&id).map_err(HostError::msg))
    }

    fn engine_status(&self) -> BoxFut<'_, HostResult<RemoteSpeechEngineStatus>> {
        self.blocking(|runtime| {
            // Every portable model runs on sherpa-onnx, whichever family asks.
            let status = runtime.host.engine_status(SpeechModelFamily::NemoTransducer);
            Ok(RemoteSpeechEngineStatus { ready: status.ready, error: status.error })
        })
    }

    fn release_recognizer(&self, _id: String) -> BoxFut<'_, HostResult<()>> {
        self.blocking(|runtime| {
            runtime.host.release();
            Ok(())
        })
    }

    fn transcribe_pcm16_base64(&self, pcm_base64: String, id: String) -> BoxFut<'_, HostResult<String>> {
        self.blocking(move |runtime| runtime.transcribe(&pcm_base64, &id))
    }

    fn record_usage(&self, record: RemoteSpeechUsageRecord) -> BoxFut<'_, HostResult<()>> {
        self.blocking(move |runtime| {
            record_usage_request(&runtime.agent_dir, record.into_usage_request()).map_err(HostError::msg)
        })
    }
}
