//! `main/services/aiden-remote-speech.ts`: the paired-phone `/speech*` service over this app's own
//! on-device engines, models and settings. A phone's dictation runs in the same speech worker the
//! desktop's does, and a download it starts shows in Manage Models.
//!
//! Requests run on the Remote server's threads. Only starting, cancelling and watching downloads
//! needs the window ([`UiJobs`]), and nothing waits on it for longer than [`WINDOW_WAIT`], so a
//! window that is itself waiting for Remote to settle can never deadlock with a request.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_feature_voice::local_voice::ModelDownloadPhase;
use aiden_json::{Object, Value, json};
use aiden_limits::usage_store::{UsageCostStatus, UsageRequestRecord, UsageRequestStatus, UsageStore};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::speech::{
    AidenRemoteSpeechDependencies, AidenRemoteSpeechServiceCore, RemoteSpeechCapabilities, RemoteSpeechDownloadState,
    RemoteSpeechEngineStatus, RemoteSpeechLicense, RemoteSpeechModel, RemoteSpeechUsageRecord,
    decode_aiden_remote_pcm16_to_int16,
};
use aiden_tts::effective_local_model_id;
use aiden_voice::local_speech::catalog::{SpeechModelFamily, effective_language, languages_label, speech_model};
use aiden_voice::local_speech::downloads::{
    DownloadModelSpec, ListedSpeechModel, SpeechModelManager, SpeechModelManagerOptions,
};
use aiden_voice_native::host::{LocalTranscribeRequest, NativeSpeechHost};
use tokio::sync::oneshot;

use super::{Nudge, locked};
use crate::app::App;
use crate::dictation::{IdleUnload, ModelLease};

/// The longest a request waits for the window to answer.
const WINDOW_WAIT: Duration = Duration::from_secs(1);

type UiJob = Box<dyn FnOnce(&mut App) + Send>;

/// Work a Remote request hands to the window, run in order by `tts::poll`.
#[derive(Clone)]
pub(super) struct UiJobs {
    queue: Arc<Mutex<Vec<UiJob>>>,
    nudge: Nudge,
}

impl UiJobs {
    pub(super) fn new(nudge: Nudge) -> Self {
        Self { queue: Arc::default(), nudge }
    }

    fn post(&self, job: impl FnOnce(&mut App) + Send + 'static) {
        locked(&self.queue).push(Box::new(job));
        self.nudge.nudge();
    }

    /// Runs what was posted. Returns whether anything was.
    pub(super) fn run(app: &mut App) -> bool {
        let jobs = std::mem::take(&mut *locked(&app.tts.jobs.queue));
        let any = !jobs.is_empty();
        for job in jobs {
            job(app);
        }
        any
    }
}

/// `localModelDownloadStates()`: running downloads, and failed ones until they are tried again.
#[derive(Clone, Default)]
pub struct SpeechDownloads(Arc<Mutex<DownloadBook>>);

#[derive(Default)]
struct DownloadBook {
    states: BTreeMap<String, RemoteSpeechDownloadState>,
    /// Cancelled, but its thread has not noticed yet.
    cancelled: BTreeSet<String>,
}

impl SpeechDownloads {
    fn begin(&self, id: &str) {
        let mut book = locked(&self.0);
        book.cancelled.remove(id);
        book.states.insert(
            id.to_owned(),
            RemoteSpeechDownloadState {
                id: id.to_owned(),
                percentage: 0,
                phase: "download".to_owned(),
                status: "downloading".to_owned(),
                error: None,
            },
        );
    }

    fn cancel(&self, id: &str) {
        let mut book = locked(&self.0);
        if book.states.get(id).is_some_and(|state| state.status == "downloading") {
            book.states.remove(id);
            book.cancelled.insert(id.to_owned());
        }
    }

    /// Nothing was cancelled: whatever still runs stays listed.
    fn keep(&self, id: &str) {
        locked(&self.0).cancelled.remove(id);
    }

    fn forget(&self, id: &str) {
        locked(&self.0).states.remove(id);
    }

    /// A download settled, whoever started it: a failure stays listed, as TS keeps it.
    pub fn finish(&self, id: &str, result: &Result<(), String>) {
        let mut book = locked(&self.0);
        let cancelled = book.cancelled.remove(id);
        match result {
            Err(message) if !cancelled && !message.to_lowercase().contains("cancel") => {
                let state = book.states.entry(id.to_owned()).or_insert_with(|| RemoteSpeechDownloadState {
                    id: id.to_owned(),
                    percentage: 0,
                    phase: "download".to_owned(),
                    status: String::new(),
                    error: None,
                });
                "failed".clone_into(&mut state.status);
                state.error = Some(message.clone());
            }
            _ => drop(book.states.remove(id)),
        }
    }

    /// Reads the running downloads' progress, including ones started in Manage Models.
    fn refresh(&self, app: &App) {
        let running = app.dictation.local.download_progress();
        let mut book = locked(&self.0);
        for (id, progress) in running {
            if book.cancelled.contains(&id) {
                continue;
            }
            let phase = match progress.phase {
                ModelDownloadPhase::Download => "download",
                ModelDownloadPhase::Verify => "verify",
                ModelDownloadPhase::Extract => "extract",
            };
            book.states.insert(
                id.clone(),
                RemoteSpeechDownloadState {
                    id,
                    percentage: u32::from(progress.percentage),
                    phase: phase.to_owned(),
                    status: "downloading".to_owned(),
                    error: None,
                },
            );
        }
    }

    fn list(&self) -> Vec<RemoteSpeechDownloadState> {
        locked(&self.0).states.values().cloned().collect()
    }
}

/// `new AidenRemoteSpeechService()`: the service the Remote router serves `/speech*` from.
pub fn create(app: &App) -> Arc<AidenRemoteSpeechServiceCore> {
    let local = &app.dictation.local;
    Arc::new(AidenRemoteSpeechServiceCore::new(Arc::new(DesktopSpeech(Arc::new(Parts {
        stores: Arc::clone(&app.services.stores),
        usage: Arc::clone(&app.services.limits.usage),
        host: Arc::clone(&local.host),
        idle: Arc::clone(&local.idle),
        models_root: local.models_root.clone(),
        vad_model_path: local.vad_model_path.clone(),
        catalog: local.catalog.clone(),
        downloads: app.tts.speech_downloads.clone(),
        jobs: app.tts.jobs.clone(),
    })))))
}

struct Parts {
    stores: Arc<aiden_config::PortableConfigStores>,
    usage: Arc<UsageStore>,
    host: Arc<NativeSpeechHost>,
    idle: Arc<Mutex<IdleUnload>>,
    models_root: PathBuf,
    vad_model_path: PathBuf,
    catalog: Vec<DownloadModelSpec>,
    downloads: SpeechDownloads,
    jobs: UiJobs,
}

impl Parts {
    fn settings(&self) -> Object {
        self.stores
            .settings
            .load()
            .ok()
            .and_then(|document| document.get("settings").and_then(Value::as_object).cloned())
            .unwrap_or_default()
    }

    fn manager(&self) -> SpeechModelManager {
        let mut options = SpeechModelManagerOptions::new(self.models_root.clone());
        options.catalog = Some(self.catalog.clone());
        SpeechModelManager::new(options)
    }

    /// `engineStatus()`: the engine of the model dictation would use now; with none, sherpa-onnx.
    fn engine_status(&self) -> RemoteSpeechEngineStatus {
        let installed: Vec<String> =
            self.manager().list_models().into_iter().filter(|m| m.installed).map(|m| m.id).collect();
        let settings = self.settings();
        let chosen = settings.get("localVoiceModel").and_then(Value::as_str).filter(|id| !id.is_empty());
        let family = effective_local_model_id(chosen, &installed)
            .and_then(speech_model)
            .map_or(SpeechModelFamily::NemoTransducer, |spec| spec.family);
        let _lease = ModelLease::begin(&self.idle);
        let status = self.host.engine_status(family);
        RemoteSpeechEngineStatus { ready: status.ready, error: status.error }
    }

    /// `transcribePcm16Base64`: one decode in the speech worker with the saved dictation settings.
    fn transcribe(&self, pcm_base64: &str, model_id: &str) -> HostResult<String> {
        let pcm = decode_aiden_remote_pcm16_to_int16(pcm_base64)?;
        let installed = self.manager().is_model_installed(model_id);
        let Some(spec) = speech_model(model_id).filter(|_| installed) else {
            return Err(HostError::msg(
                "The selected voice model isn't downloaded. Download it in Settings → Voice & Speech.",
            ));
        };
        let settings = self.settings();
        let flag = |key: &str| settings.get(key).and_then(Value::as_bool);
        let request = LocalTranscribeRequest {
            spec: *spec,
            model_directory: self.models_root.join(model_id).to_string_lossy().into_owned(),
            language: effective_language(spec, settings.get("voiceLanguage").and_then(Value::as_str)).0,
            translate: flag("voiceTranslateToEnglish") == Some(true),
            trim_silence: aiden_tts::voice_trim_silence_enabled(flag("voiceTrimSilence")),
            vad_model_path: self.vad_model_path.to_string_lossy().into_owned(),
            vocabulary: aiden_voice::vocabulary::dictation_vocabulary_from_settings(
                settings.get("dictationVocabulary"),
                settings.get("dictationDictionary"),
            ),
        };
        let _lease = ModelLease::begin(&self.idle);
        self.host.transcribe(&request, pcm).map(|t| t.text).map_err(|e| HostError::msg(e.to_string()))
    }

    fn set_model(&self, model_id: &str) -> HostResult<()> {
        self.stores
            .settings
            .mutate(|document| {
                let invalid = || aiden_fs::StoreError::other("Invalid settings document.");
                let root = document.as_object_mut().ok_or_else(invalid)?;
                if !root.get("settings").is_some_and(Value::is_object) {
                    root.insert("settings", Value::Object(Object::new()));
                }
                let settings = root.get_mut("settings").and_then(Value::as_object_mut).ok_or_else(invalid)?;
                settings.insert("localVoiceModel", Value::from(model_id));
                Ok(())
            })
            .map_err(|e| HostError::msg(e.to_string()))?;
        // The window follows the saved choice: Settings, the composer and the preload.
        let patch = json!({ "localVoiceModel": model_id });
        self.jobs.post(move |app| crate::hosts::voice::follow_remote_voice_patch(app, &patch));
        Ok(())
    }
}

/// `LocalModel` as `listModels()` projects it.
fn remote_model(model: ListedSpeechModel, catalog: &[DownloadModelSpec]) -> RemoteSpeechModel {
    let spec = speech_model(&model.id);
    let (accuracy, speed) =
        catalog.iter().find(|entry| entry.id == model.id).map_or((0.0, 0.0), |entry| (entry.accuracy, entry.speed));
    let languages: Vec<&str> = model.languages.iter().map(String::as_str).collect();
    RemoteSpeechModel {
        languages_label: languages_label(&languages),
        accuracy,
        speed,
        capabilities: RemoteSpeechCapabilities {
            auto_detect: model.capabilities.auto_detect,
            language_hint: model.capabilities.language_hint,
            translate_to_english: model.capabilities.translate_to_english,
            max_window_seconds: model.capabilities.max_window_seconds,
        },
        license: RemoteSpeechLicense {
            name: spec.map(|s| s.license.name).unwrap_or_default().to_owned(),
            url: spec.map(|s| s.license.url).unwrap_or_default().to_owned(),
            attribution: spec.and_then(|s| s.license.attribution).map(str::to_owned),
        },
        id: model.id,
        name: model.name,
        description: model.description,
        size_label: model.size_label,
        quant: model.quant,
        recommended: model.recommended,
        installed: model.installed,
        languages: model.languages,
        download: None,
    }
}

struct DesktopSpeech(Arc<Parts>);

impl DesktopSpeech {
    /// Runs `work` off the async threads: it reads files or waits for the speech worker.
    fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Parts) -> HostResult<T> + Send + 'static,
    ) -> BoxFut<'_, HostResult<T>> {
        let parts = Arc::clone(&self.0);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let result = work(&parts);
                // A lease that just ended asks the window to arm the idle unload timer.
                parts.jobs.nudge.nudge();
                result
            })
            .await
            .map_err(|e| HostError::msg(e.to_string()))?
        })
    }
}

impl AidenRemoteSpeechDependencies for DesktopSpeech {
    fn get_local_voice_model(&self) -> BoxFut<'_, HostResult<String>> {
        let id = self.0.settings().get("localVoiceModel").and_then(Value::as_str).unwrap_or_default().to_owned();
        Box::pin(async move { Ok(id) })
    }

    fn set_local_voice_model(&self, model_id: String) -> BoxFut<'_, HostResult<()>> {
        self.blocking(move |parts| parts.set_model(&model_id))
    }

    fn list_models(&self) -> Vec<RemoteSpeechModel> {
        self.0.manager().list_models().into_iter().map(|model| remote_model(model, &self.0.catalog)).collect()
    }

    fn local_model_download_states(&self) -> BoxFut<'_, Vec<RemoteSpeechDownloadState>> {
        let (tx, rx) = oneshot::channel::<()>();
        let downloads = self.0.downloads.clone();
        self.0.jobs.post(move |app| {
            downloads.refresh(app);
            // A request that gave up waiting reads the last known progress.
            tx.send(()).ok();
        });
        Box::pin(async move {
            drop(tokio::time::timeout(WINDOW_WAIT, rx).await);
            self.0.downloads.list()
        })
    }

    fn download_model(&self, id: String) -> BoxFut<'_, HostResult<()>> {
        let (tx, rx) = oneshot::channel::<Result<(), String>>();
        let (downloads, jobs) = (self.0.downloads.clone(), self.0.jobs.clone());
        downloads.begin(&id);
        self.0.jobs.post(move |app| {
            let model_id = id.clone();
            app.dictation.local.start_download(&id, move |result| {
                downloads.finish(&model_id, &result);
                jobs.post(crate::hosts::voice::reload_voice_models);
                tx.send(result).ok();
            });
            crate::hosts::voice::reload_voice_models(app);
        });
        Box::pin(async move {
            // A dropped sender means the same model was already downloading.
            rx.await.unwrap_or(Ok(())).map_err(HostError::msg)
        })
    }

    fn cancel_download(&self, id: &str) -> bool {
        let (id, downloads) = (id.to_owned(), self.0.downloads.clone());
        downloads.cancel(&id);
        self.0.jobs.post(move |app| {
            if !app.dictation.local.cancel_download(&id) {
                downloads.keep(&id);
            }
        });
        true
    }

    fn delete_model(&self, id: String) -> BoxFut<'_, HostResult<()>> {
        self.blocking(move |parts| {
            let deleted = parts.manager().delete_model(&id).map_err(|e| HostError::msg(e.to_string()));
            parts.downloads.forget(&id);
            parts.jobs.post(crate::hosts::voice::reload_voice_models);
            deleted
        })
    }

    fn engine_status(&self) -> BoxFut<'_, HostResult<RemoteSpeechEngineStatus>> {
        self.blocking(|parts| Ok(parts.engine_status()))
    }

    fn release_recognizer(&self, id: String) -> BoxFut<'_, HostResult<()>> {
        self.blocking(move |parts| {
            if parts.host.held_model_id().as_deref() == Some(id.as_str()) {
                parts.host.release();
            }
            Ok(())
        })
    }

    fn transcribe_pcm16_base64(&self, pcm_base64: String, id: String) -> BoxFut<'_, HostResult<String>> {
        self.blocking(move |parts| parts.transcribe(&pcm_base64, &id))
    }

    fn record_usage(&self, record: RemoteSpeechUsageRecord) -> BoxFut<'_, HostResult<()>> {
        self.blocking(move |parts| {
            parts
                .usage
                .record(&UsageRequestRecord {
                    timestamp: None,
                    source: record.source,
                    provider_id: record.provider_id,
                    provider_label: record.provider_label,
                    model_label: record.model_id.clone(),
                    model_id: record.model_id,
                    local: record.local,
                    status: if record.status == "completed" {
                        UsageRequestStatus::Completed
                    } else {
                        UsageRequestStatus::Failed
                    },
                    tokens: None,
                    cost_status: UsageCostStatus::NotApplicable,
                    cost_usd: None,
                })
                .map(drop)
                .map_err(|e| HostError::msg(e.to_string()))
        })
    }
}
