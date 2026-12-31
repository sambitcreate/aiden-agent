//! Desktop Text to Speech (Read Aloud): `main/services/tts/service-main.ts` (the service over the
//! real settings, credentials and usage stores), `main/handlers/tts.ts` (what the window may ask of
//! it), and the two `useReadAloud` controllers: the chat footer's and Settings' voice preview.

pub(crate) mod agent;
pub mod audio;
pub mod remote_speech;
pub mod voice_recorder;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_feature_settings::save_banner::SaveOptions;
use aiden_feature_transcript::host::{ReadAloudPhase, ReadAloudUiState, TranscriptSnapshot};
use aiden_feature_voice::tts_settings::{
    TtsSettingsAction, TtsSettingsSnapshotView, TtsSettingsState, clear_generated_audio,
};
use aiden_limits::usage_store::{UsageCostStatus, UsageRequestRecord, UsageRequestStatus, UsageStore, UsageTokens};
use aiden_protocol::{ChatMessage, ChatRole};
use aiden_secrets::pi_store::EncryptedPiCredentialStore;
use aiden_secrets::provider_keys::ProviderKeyStore;
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;
use aiden_tts::{
    AudioContextPort, GeminiTtsProvider, MAX_TTS_KEY_LENGTH, ManagedCredentialReader, ReadAloudController,
    StoredCredential, SystemTtsClock, TTS_DEDICATED_SECRET_ID, TTS_SETTINGS_VERSION, TtsAudioReadResult, TtsClientApi,
    TtsClientPlayer, TtsConfigPort, TtsCredentialDeps, TtsInteractionBody, TtsJobKind, TtsJobSnapshot, TtsOwner,
    TtsPlayer, TtsProviderPort, TtsSafeError, TtsService, TtsServiceDeps, TtsServiceEvent, TtsServiceStatus,
    TtsSettingsPatch, TtsSettingsSnapshot, TtsSettingsV1, TtsSourceDeps, TtsStartRequest, TtsStoredChat,
    TtsStoredMessage, TtsUnarySynthesisResult, TtsUsageReport, TtsUsageStatus, TtsWireError, normalize_tts_settings,
    read_saved_google_tts_key, tts_usage_record,
};
use aiden_ui::toast::ToastKind;

use crate::app::{App, LaunchEnv, Services, WakeSlot};

/// Opens the audio output a Read Aloud player schedules on.
pub type AudioContextFactory = Arc<dyn Fn() -> Result<Arc<dyn AudioContextPort>, String> + Send + Sync>;

/// How often the "generating" mark redraws.
const BUSY_FRAME: std::time::Duration = std::time::Duration::from_millis(33);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------------------------
// The service's stores.

/// `configStore.getTtsSettings` / `updateTtsSettings` over `settings.json`.
struct SettingsTtsConfig {
    stores: Arc<aiden_config::PortableConfigStores>,
    /// Random per launch, so a restart can never alias an older revision.
    seed: String,
    counter: AtomicU64,
}

impl SettingsTtsConfig {
    fn revision(&self) -> String {
        format!("tts-{}-{}", self.seed, self.counter.load(Ordering::SeqCst))
    }
}

fn to_serde(value: &aiden_json::Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(serde_json::Value::Null)
}

/// `parseTtsSettingsDocument`: `None` for a document a newer version wrote.
fn parse_tts_settings_document(value: Option<&serde_json::Value>) -> Option<TtsSettingsV1> {
    let version = value.and_then(|v| v.get("version")).and_then(serde_json::Value::as_f64);
    if version.is_some_and(|v| v > f64::from(TTS_SETTINGS_VERSION)) {
        return None;
    }
    Some(normalize_tts_settings(value))
}

impl TtsConfigPort for SettingsTtsConfig {
    fn get_tts_settings(&self) -> TtsSettingsSnapshot {
        let saved = self
            .stores
            .settings
            .load()
            .ok()
            .and_then(|document| document.get("settings").and_then(|s| s.get("tts")).map(to_serde));
        let settings = parse_tts_settings_document(saved.as_ref()).unwrap_or_else(|| normalize_tts_settings(None));
        TtsSettingsSnapshot { settings, revision: self.revision() }
    }

    fn update_tts_settings(
        &self,
        patch: &TtsSettingsPatch,
        is_current: &dyn Fn() -> bool,
    ) -> Result<TtsSettingsSnapshot, String> {
        const NOT_CURRENT: &str = "The renderer document is no longer active.";
        if !is_current() {
            return Err(NOT_CURRENT.to_owned());
        }
        if !self.stores.writable() {
            return Err("Could not save Text to Speech settings.".to_owned());
        }
        let settings = self
            .stores
            .settings
            .mutate(|document| {
                let invalid = || aiden_fs::StoreError::other("Invalid settings document.");
                if !is_current() {
                    return Err(aiden_fs::StoreError::other(NOT_CURRENT));
                }
                let root = document.as_object_mut().ok_or_else(invalid)?;
                if !root.get("settings").is_some_and(aiden_json::Value::is_object) {
                    root.insert("settings", aiden_json::Value::Object(aiden_json::Object::new()));
                }
                let settings =
                    root.get_mut("settings").and_then(aiden_json::Value::as_object_mut).ok_or_else(invalid)?;
                let current = parse_tts_settings_document(settings.get("tts").map(to_serde).as_ref()).ok_or_else(|| {
                    aiden_fs::StoreError::other(
                        "Text to Speech settings are invalid or from a newer version; repair settings.json before changing them.",
                    )
                })?;
                let next = patch.apply_to(&current);
                let json = serde_json::to_value(&next).map_err(|e| aiden_fs::StoreError::other(e.to_string()))?;
                let next = normalize_tts_settings(Some(&json));
                settings.insert("tts", aiden_json::Value::from(json));
                Ok(next)
            })
            .map_err(|e| e.to_string())?;
        self.counter.fetch_add(1, Ordering::SeqCst);
        Ok(TtsSettingsSnapshot { settings, revision: self.revision() })
    }
}

/// The saved Google provider key and the dedicated speech key, read strictly: unreadable secure
/// storage fails closed instead of degrading into "needs setup".
struct StoredTtsCredentials {
    keys: Arc<ProviderKeyStore>,
    managed: ManagedCredentials,
}

struct ManagedCredentials(EncryptedPiCredentialStore);

impl ManagedCredentialReader for ManagedCredentials {
    fn read(&self, provider: &str) -> Result<Option<StoredCredential>, String> {
        let credential = self.0.read(provider, None).map_err(|e| e.to_string())?;
        Ok(credential.map(|credential| {
            let field = |name: &str| credential.get(name).and_then(aiden_json::Value::as_str).map(str::to_owned);
            StoredCredential { kind: field("type").unwrap_or_default(), key: field("key") }
        }))
    }
}

impl TtsCredentialDeps for StoredTtsCredentials {
    fn get_google_key(&self) -> Result<Option<String>, String> {
        read_saved_google_tts_key(&self.managed)
    }

    fn get_dedicated_key(&self) -> Result<Option<String>, String> {
        let key = self.keys.get_key_strict(TTS_DEDICATED_SECRET_ID).map_err(|e| e.to_string())?;
        Ok(key.map(|key| key.as_str().to_owned()))
    }
}

/// The open chat's latest exchange, as the window shows it.
#[derive(Default)]
struct OpenChatSource(Mutex<OpenChat>);

#[derive(Default)]
struct OpenChat {
    chat_id: String,
    chat: TtsStoredChat,
    busy: bool,
}

impl TtsSourceDeps for OpenChatSource {
    fn get_chat(&self, chat_id: &str) -> Option<TtsStoredChat> {
        let open = locked(&self.0);
        (open.chat_id == chat_id).then(|| open.chat.clone())
    }

    fn is_chat_busy(&self, chat_id: &str) -> bool {
        let open = locked(&self.0);
        open.chat_id == chat_id && open.busy
    }
}

/// The Gemini adapter, which a test can point at a loopback server.
struct SwappableProvider(Mutex<Arc<dyn TtsProviderPort>>);

impl TtsProviderPort for SwappableProvider {
    fn synthesize(
        &self,
        api_key: &str,
        body: &TtsInteractionBody,
        abort: &Arc<AtomicBool>,
    ) -> Result<TtsUnarySynthesisResult, TtsWireError> {
        let provider = Arc::clone(&locked(&self.0));
        provider.synthesize(api_key, body, abort)
    }
}

/// `usageStore.record(ttsUsageRecord(report))`.
fn record_usage(store: &UsageStore, report: &TtsUsageReport) {
    let record = tts_usage_record(report);
    let usage = UsageRequestRecord {
        timestamp: None,
        source: record.source,
        provider_id: record.provider_id,
        provider_label: record.provider_label,
        model_id: record.model_id,
        model_label: record.model_label,
        local: record.local,
        status: match record.status {
            TtsUsageStatus::Completed => UsageRequestStatus::Completed,
            TtsUsageStatus::Failed => UsageRequestStatus::Failed,
            TtsUsageStatus::Cancelled => UsageRequestStatus::Cancelled,
        },
        tokens: record.tokens.map(|tokens| UsageTokens {
            input: tokens.input as f64,
            output: tokens.output as f64,
            total: tokens.total as f64,
            ..UsageTokens::default()
        }),
        cost_status: UsageCostStatus::Unavailable,
        cost_usd: None,
    };
    // Accounting never interrupts speech (`void usageStore.record(..)`).
    drop(store.record(&usage));
}

// ---------------------------------------------------------------------------------------------
// The window's side.

/// `ttsApi`: the service as this window may use it.
struct WindowTtsApi {
    service: Arc<TtsService>,
    owner: Arc<TtsOwner>,
}

impl TtsClientApi for WindowTtsApi {
    fn status(&self, chat_id: Option<&str>) -> Result<TtsServiceStatus, String> {
        Ok(self.service.status(&self.owner, chat_id))
    }

    fn start(&self, request: &TtsStartRequest) -> Result<Result<TtsJobSnapshot, TtsSafeError>, String> {
        Ok(self.service.start(&self.owner, request).map_err(|e| e.safe))
    }

    fn preview(&self) -> Result<Result<TtsJobSnapshot, TtsSafeError>, String> {
        Ok(self.service.start_preview(&self.owner).map_err(|e| e.safe))
    }

    fn read_audio(
        &self,
        job_id: &str,
        segment: usize,
        offset: usize,
        max_bytes: usize,
    ) -> Result<Option<TtsAudioReadResult>, String> {
        Ok(self.service.read_audio(&self.owner, job_id, segment, offset, max_bytes))
    }

    fn pause(&self) -> Result<Option<TtsJobSnapshot>, String> {
        Ok(self.service.pause(&self.owner))
    }

    fn resume(&self) -> Result<Option<TtsJobSnapshot>, String> {
        Ok(self.service.resume(&self.owner))
    }

    fn stop(&self) -> Result<(), String> {
        self.service.stop(&self.owner);
        Ok(())
    }
}

/// Something changed off the UI thread: redraw.
#[derive(Clone)]
struct Nudge {
    dirty: Arc<AtomicBool>,
    wake: WakeSlot,
}

impl Nudge {
    fn nudge(&self) {
        self.dirty.store(true, Ordering::SeqCst);
        self.wake.wake();
    }
}

/// Desktop-owned Text to Speech / Read Aloud state.
pub struct DesktopTtsState {
    service: Arc<TtsService>,
    owner: Arc<TtsOwner>,
    source: Arc<OpenChatSource>,
    provider: Arc<SwappableProvider>,
    keys: Arc<ProviderKeyStore>,
    events: Arc<Mutex<Vec<TtsServiceEvent>>>,
    nudge: Nudge,
    audio: Arc<Mutex<AudioContextFactory>>,
    /// The chat pane's `useReadAloud(chatId)`.
    chat: Arc<ReadAloudController>,
    /// Settings' `useReadAloud(undefined)`.
    preview: Arc<ReadAloudController>,
    /// The chat and candidate reply `chat` last followed.
    followed: (String, Option<String>),
    /// Settings → Voice & Speech → Text to Speech is on screen.
    settings_open: bool,
    /// Voice-model downloads as a paired phone sees them, whoever started them.
    pub speech_downloads: remote_speech::SpeechDownloads,
    /// What `/speech*` requests ask of the window.
    jobs: remote_speech::UiJobs,
    /// Replies a chat asked to have read aloud.
    queue: agent::Queue,
}

impl DesktopTtsState {
    /// The service over the profile's stores. Nothing is read, sent or played until it is used.
    pub fn new(user_data: &std::path::Path, services: &Services, env: &LaunchEnv) -> Self {
        let nudge = Nudge { dirty: Arc::default(), wake: services.wake.clone() };
        let events: Arc<Mutex<Vec<TtsServiceEvent>>> = Arc::default();
        let source: Arc<OpenChatSource> = Arc::default();
        let provider = Arc::new(SwappableProvider(Mutex::new(Arc::new(GeminiTtsProvider::new(Default::default())))));
        let keys = Arc::clone(&services.provider_services.key_store);
        let usage = Arc::clone(&services.limits.usage);
        let emit = {
            let (events, nudge) = (Arc::clone(&events), nudge.clone());
            Arc::new(move |event, _: Option<&Arc<TtsOwner>>| {
                locked(&events).push(event);
                nudge.nudge();
            })
        };
        let service = TtsService::new(TtsServiceDeps {
            config: Arc::new(SettingsTtsConfig {
                stores: Arc::clone(&services.stores),
                seed: env.ids.uuid(),
                counter: AtomicU64::new(0),
            }),
            credentials: Arc::new(StoredTtsCredentials {
                keys: Arc::clone(&keys),
                managed: ManagedCredentials(services.provider_services.pi_credentials.clone()),
            }),
            source: Arc::clone(&source) as Arc<dyn TtsSourceDeps>,
            provider: Arc::clone(&provider) as Arc<dyn TtsProviderPort>,
            emit,
            record_usage: Some(Arc::new(move |report| record_usage(&usage, &report))),
            record_analytics: Some(Arc::new(|_, mode, engine| {
                aiden_analytics::feature_reports::report_voice_used(mode, engine);
            })),
            clock: Arc::new(SystemTtsClock::default()),
        });
        let owner = TtsOwner::desktop("desktop-main");
        let scratch = user_data.join("read-aloud");
        let audio: Arc<Mutex<AudioContextFactory>> = Arc::new(Mutex::new(Arc::new(move || {
            let player = crate::dictation_sounds::system_player()
                .ok_or_else(|| "Audio playback is unavailable in this window.".to_owned())?;
            Ok(Arc::new(audio::SystemAudioContext::open(player, scratch.clone())?) as Arc<dyn AudioContextPort>)
        })));
        let api: Arc<dyn TtsClientApi> =
            Arc::new(WindowTtsApi { service: Arc::clone(&service), owner: Arc::clone(&owner) });
        let controller = || {
            let (audio, nudge) = (Arc::clone(&audio), nudge.clone());
            ReadAloudController::new(
                Arc::clone(&api),
                Arc::new(move |ended: Arc<dyn Fn(usize) + Send + Sync>| {
                    let nudge = nudge.clone();
                    let on_ended = Arc::new(move |index| {
                        ended(index);
                        nudge.nudge();
                    });
                    Arc::new(TtsPlayer::new(Arc::clone(&locked(&audio)), Some(on_ended))) as Arc<dyn TtsClientPlayer>
                }),
            )
        };
        let (chat, preview) = (controller(), controller());
        let jobs = remote_speech::UiJobs::new(nudge.clone());
        Self {
            service,
            owner,
            source,
            provider,
            keys,
            events,
            nudge,
            audio,
            chat,
            preview,
            followed: (String::new(), None),
            settings_open: false,
            speech_downloads: remote_speech::SpeechDownloads::default(),
            jobs,
            queue: agent::Queue::default(),
        }
    }

    /// The paired-phone Read Aloud adapter (`AidenRemoteTtsService`) over the same TTS service.
    #[must_use]
    pub fn remote_read_aloud(&self) -> Arc<aiden_tts::AidenRemoteTtsService> {
        Arc::new(aiden_tts::AidenRemoteTtsService::new(Arc::clone(&self.service)))
    }

    /// Tests only: send synthesis to a loopback server.
    pub fn set_base_url(&self, base_url: impl Into<String>) {
        *locked(&self.provider.0) = Arc::new(GeminiTtsProvider::with_base_url(base_url));
    }

    /// Tests only: play through `factory` instead of the system player.
    pub fn set_audio(&self, factory: AudioContextFactory) {
        *locked(&self.audio) = factory;
    }

    /// `refreshStatus`, off the UI thread: it reads secure storage.
    fn refresh_chat_status(&self) {
        let (controller, nudge, chat_id) = (Arc::clone(&self.chat), self.nudge.clone(), self.followed.0.clone());
        let chat_id = (!chat_id.is_empty()).then_some(chat_id);
        std::thread::spawn(move || {
            controller.refresh_status(chat_id.as_deref());
            nudge.nudge();
        });
    }

    /// `setDedicatedTtsKey` behind `tts:credential:set`.
    fn set_dedicated_key(&self, key: &str) -> Result<(), String> {
        self.service.stop(&self.owner);
        if key.is_empty() || key.len() > MAX_TTS_KEY_LENGTH {
            return Err("Invalid Google API key.".to_owned());
        }
        self.keys.set_internal_key(TTS_DEDICATED_SECRET_ID, key, MAX_TTS_KEY_LENGTH).map_err(|e| e.to_string())
    }

    /// `clearDedicatedTtsKey` behind `tts:credential:clear`.
    fn clear_dedicated_key(&self) -> Result<(), String> {
        self.service.stop(&self.owner);
        self.keys.delete_key(TTS_DEDICATED_SECRET_ID).map_err(|e| e.to_string())
    }
}

impl Drop for DesktopTtsState {
    fn drop(&mut self) {
        // No player process or synthesis outlives the window.
        self.chat.dispose();
        self.preview.dispose();
        self.owner.invalidate();
    }
}

// ---------------------------------------------------------------------------------------------
// The chat footer.

fn stored_message(message: &ChatMessage) -> TtsStoredMessage {
    use aiden_protocol::GenerationTimelineStatus;
    TtsStoredMessage {
        id: message.id.clone(),
        role: match message.role {
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
            ChatRole::System => "system",
        }
        .to_owned(),
        content: message.content.to_string(),
        provider_failure: message.provider_failure.is_some(),
        timeline_status: message.timeline.as_ref().map(|timeline| {
            if timeline.status == GenerationTimelineStatus::Completed { "completed" } else { "incomplete" }.to_owned()
        }),
        pi_stop_reason: message
            .extra
            .get("pi")
            .and_then(|pi| pi.get("stopReason"))
            .and_then(|reason| reason.as_str())
            .map(str::to_owned),
    }
}

/// `readAloudCandidateId`: the last assistant message after the latest user turn, while no reply
/// runs. A newer failed or empty response is never scanned past.
fn candidate_id(messages: &[ChatMessage], idle: bool) -> Option<String> {
    use aiden_protocol::GenerationTimelineStatus;
    if !idle {
        return None;
    }
    let start = messages.iter().rposition(|m| m.role == ChatRole::User).map_or(0, |index| index + 1);
    let reply = messages[start..].iter().rev().find(|m| m.role == ChatRole::Assistant)?;
    let complete = reply.timeline.as_ref().is_none_or(|t| t.status == GenerationTimelineStatus::Completed);
    (reply.provider_failure.is_none() && complete && !reply.content.to_string().trim().is_empty())
        .then(|| reply.id.clone())
}

fn read_aloud_state(app: &App) -> Option<ReadAloudUiState> {
    let (chat_id, candidate) = &app.tts.followed;
    let candidate = candidate.as_ref()?;
    let head = app.tts.chat.head();
    if head
        .latest_source
        .as_ref()
        .is_some_and(|latest| latest.source.as_ref().map(|s| &s.message_id) != Some(candidate))
    {
        return None;
    }
    let active =
        head.job.as_ref().is_some_and(|job| job.kind == TtsJobKind::ReadAloud && job.chat_id.as_ref() == Some(chat_id))
            && (head.busy || head.playing || head.paused);
    let phase = if !head.status.as_ref().is_some_and(|status| status.synthesis_ready) {
        ReadAloudPhase::NotConfigured
    } else if active || head.busy {
        if head.paused {
            ReadAloudPhase::Paused
        } else if head.playing {
            ReadAloudPhase::Playing
        } else {
            ReadAloudPhase::Busy
        }
    } else if head.error.is_some() {
        ReadAloudPhase::Error
    } else {
        ReadAloudPhase::Idle
    };
    Some(ReadAloudUiState {
        message_id: candidate.clone(),
        phase,
        omissions: head.job.map(|job| job.omissions).unwrap_or_default(),
        error: head.error.map(|error| error.message),
    })
}

/// Follows the open chat: a changed chat or candidate reply stops what was playing, as the chat
/// pane's effects do, and the footer shows the controller's state.
pub fn sync_transcript(app: &mut App) {
    track_settings(app);
    // A remote chat's replies belong to its host; only this computer's chats are read aloud.
    let remote = crate::remote_chat::active(app);
    let TranscriptSnapshot { chat_id, messages, streaming_text, .. } = &app.transcript;
    let chat_id = if remote { String::new() } else { chat_id.clone() };
    let busy = app.open_chat_busy();
    let candidate = (!chat_id.is_empty()).then(|| candidate_id(messages, streaming_text.is_none() && !busy)).flatten();
    let start = messages.iter().rposition(|m| m.role == ChatRole::User).unwrap_or(0);
    *locked(&app.tts.source.0) = OpenChat {
        chat: TtsStoredChat {
            messages: if chat_id.is_empty() {
                Vec::new()
            } else {
                messages[start..].iter().map(stored_message).collect()
            },
        },
        chat_id: chat_id.clone(),
        busy,
    };
    let next = (chat_id, candidate);
    if app.tts.followed != next {
        app.tts.chat.stop();
        app.tts.chat.activate((!next.0.is_empty()).then_some(next.0.as_str()));
        let eligible = next.1.is_some();
        app.tts.followed = next;
        if eligible {
            app.tts.refresh_chat_status();
        }
    }
    let next_read_aloud = read_aloud_state(app);
    if app.transcript.read_aloud != next_read_aloud {
        app.transcript.read_aloud = next_read_aloud;
        app.bump_transcript_find_rev();
    }
}

/// `onActivate`: open the setup page, or read the candidate reply aloud.
pub fn handle_play(app: &mut App, message_id: &str) {
    let head = app.tts.chat.head();
    if !head.status.is_some_and(|status| status.synthesis_ready) {
        app.go_to(Route::Settings { section: Some(SettingsSection::Tts.id().to_owned()) });
        return;
    }
    match head.latest_source.and_then(|latest| latest.source).filter(|source| source.message_id == message_id) {
        Some(source) => drop(app.tts.chat.start(source)),
        None => app.tts.refresh_chat_status(),
    }
    let next_read_aloud = read_aloud_state(app);
    if app.transcript.read_aloud != next_read_aloud {
        app.transcript.read_aloud = next_read_aloud;
        app.bump_transcript_find_rev();
    }
}

pub fn handle_pause(app: &mut App) {
    app.tts.chat.pause();
    let next_read_aloud = read_aloud_state(app);
    if app.transcript.read_aloud != next_read_aloud {
        app.transcript.read_aloud = next_read_aloud;
        app.bump_transcript_find_rev();
    }
}

pub fn handle_resume(app: &mut App) {
    app.tts.chat.resume();
    let next_read_aloud = read_aloud_state(app);
    if app.transcript.read_aloud != next_read_aloud {
        app.transcript.read_aloud = next_read_aloud;
        app.bump_transcript_find_rev();
    }
}

pub fn handle_stop(app: &mut App) {
    app.tts.chat.stop();
    let next_read_aloud = read_aloud_state(app);
    if app.transcript.read_aloud != next_read_aloud {
        app.transcript.read_aloud = next_read_aloud;
        app.bump_transcript_find_rev();
    }
}

// ---------------------------------------------------------------------------------------------
// Settings → Voice & Speech → Text to Speech.

/// Mounts the settings when they come on screen and unmounts them when they go: the preview
/// stops, and an unsaved key is forgotten.
pub fn track_settings(app: &mut App) {
    let open = matches!(app.route(), Route::Settings { .. }) && app.settings_ui.section == SettingsSection::Tts;
    if app.tts.settings_open == open {
        return;
    }
    app.tts.settings_open = open;
    app.voice_ui.tts = TtsSettingsState::default();
    if open {
        app.tts.preview.activate(None);
        refresh_settings(app);
    } else {
        app.tts.preview.dispose();
    }
}

/// `refresh`: the saved settings, credential readiness and voices.
fn refresh_settings(app: &mut App) {
    if !app.tts.settings_open {
        return;
    }
    let status = app.tts.service.status(&app.tts.owner, None);
    let voices = app.tts.service.list_starter_voices();
    let platform = app.env.platform;
    let ui = &mut app.voice_ui.tts;
    ui.computer_noun = aiden_settings_core::copy::local_computer_noun(platform);
    ui.load_error = false;
    ui.voices = voices;
    let saved_note = ui.snapshot.as_ref().map(|snapshot| snapshot.settings.delivery.note.clone());
    // A draft survives a refresh; only a changed saved note replaces it.
    if saved_note.as_ref() != Some(&status.settings.delivery.note) {
        ui.delivery_note.text.clone_from(&status.settings.delivery.note);
    }
    ui.snapshot = Some(TtsSettingsSnapshotView {
        settings: status.settings,
        settings_revision: status.settings_revision,
        credential_ready: status.credential_ready,
        credential_source_label: status.credential_source_label,
    });
    show_preview(app);
}

fn show_preview(app: &mut App) {
    let head = app.tts.preview.head();
    let ui = &mut app.voice_ui.tts;
    ui.preview_active = head.busy || head.playing || head.paused;
    ui.preview_error = head.error.map(|error| error.message);
    ui.sync_folds();
}

/// The Google provider key changed outside this page: readiness is read again.
pub fn sync_voice_ui(app: &mut App) {
    refresh_settings(app);
    app.tts.refresh_chat_status();
}

/// The scope of the page's save banner.
pub const SAVES: &str = "tts";
const DEDICATED_CREDENTIAL: &str = "dedicatedCredential";

/// Saves one change of the page; a failure stays in its banner.
fn save(app: &mut App, patch: aiden_json::Value, failure: &str) {
    let mut state = app.settings_ui.saves.remove(SAVES).unwrap_or_default();
    state.save_with(patch, failure, SaveOptions::default(), |patch| write(app, patch));
    app.settings_ui.saves.insert(SAVES.to_owned(), state);
}

/// The banner's Retry.
pub fn retry_saves(app: &mut App, scope: &'static str) {
    let mut state = app.settings_ui.saves.remove(scope).unwrap_or_default();
    state.retry_with(|patch| write(app, patch));
    app.settings_ui.saves.insert(scope.to_owned(), state);
}

/// Writes `patch` on the settings as they are now, and shows what is stored.
fn write(app: &mut App, patch: &aiden_json::Value) -> Result<(), String> {
    let saved = match patch.get(DEDICATED_CREDENTIAL).and_then(aiden_json::Value::as_str) {
        Some("save") => save_typed_key(app),
        Some(_) => app.tts.clear_dedicated_key(),
        None => write_settings(app, patch),
    };
    sync_voice_ui(app);
    saved
}

fn save_typed_key(app: &mut App) -> Result<(), String> {
    let key = app.voice_ui.tts.dedicated_key.text.trim().to_owned();
    if key.is_empty() {
        return Err("Paste a Google API key first.".to_owned());
    }
    app.tts.set_dedicated_key(&key)?;
    app.voice_ui.tts.dedicated_key = TtsSettingsState::default().dedicated_key;
    app.toast_now(ToastKind::Info, "Dedicated Text to Speech key saved.", None);
    Ok(())
}

fn write_settings(app: &App, patch: &aiden_json::Value) -> Result<(), String> {
    let Some(revision) = app.voice_ui.tts.snapshot.as_ref().map(|s| s.settings_revision.clone()) else {
        return Ok(());
    };
    app.tts.service.update_settings(&app.tts.owner, &revision, &serde_json::Value::from(patch)).map(drop)
}

/// Handle a Settings → Voice & Speech → Text to Speech action.
pub fn handle_settings_action(app: &mut App, action: TtsSettingsAction) {
    let info = |app: &mut App, message: &str| app.toast_now(ToastKind::Info, message, None);
    match action {
        TtsSettingsAction::Retry => refresh_settings(app),
        TtsSettingsAction::Patch(patch) => {
            if let Ok(patch) = serde_json::to_value(&patch) {
                save(app, aiden_json::Value::from(patch), "Could not save Text to Speech settings.");
            }
        }
        // The key itself stays in its field: the queue names only what is saved.
        TtsSettingsAction::SaveDedicatedKey(_) => {
            save(app, aiden_json::json!({ DEDICATED_CREDENTIAL: "save" }), "Could not save that API key.");
        }
        TtsSettingsAction::ClearDedicatedKey => {
            save(app, aiden_json::json!({ DEDICATED_CREDENTIAL: "clear" }), "Could not remove the dedicated key.");
        }
        TtsSettingsAction::Preview => {
            drop(app.tts.preview.preview());
            show_preview(app);
        }
        TtsSettingsAction::StopPreview => {
            app.tts.preview.stop();
            show_preview(app);
        }
        TtsSettingsAction::ClearCache => {
            let mut notice = String::new();
            clear_generated_audio(
                || app.tts.preview.stop(),
                || {
                    app.tts.service.clear_cache(&app.tts.owner);
                    Ok(())
                },
                |message| message.clone_into(&mut notice),
            );
            show_preview(app);
            info(app, &notice);
        }
    }
}

/// `App::poll` hook: the service's events and ended segments reach both controllers' surfaces.
pub fn poll(app: &mut App, tx: &mut rune::Tx) -> bool {
    let served = remote_speech::UiJobs::run(app);
    agent::read_due(app);
    let events = std::mem::take(&mut *locked(&app.tts.events));
    let mut changed = app.tts.nudge.dirty.swap(false, Ordering::SeqCst) || served || !events.is_empty();
    let mut status = false;
    for event in events {
        if matches!(event, TtsServiceEvent::Status) {
            status = true;
            continue;
        }
        app.tts.chat.handle_event(event.clone());
        app.tts.preview.handle_event(event);
    }
    if status {
        sync_voice_ui(app);
    }
    if changed {
        show_preview(app);
        let next_read_aloud = read_aloud_state(app);
        if app.transcript.read_aloud != next_read_aloud {
            app.transcript.read_aloud = next_read_aloud;
            app.bump_transcript_find_rev();
        }
    }
    if app.transcript.read_aloud.as_ref().is_some_and(|ra| ra.phase == ReadAloudPhase::Busy) {
        tx.wake_after(BUSY_FRAME);
        changed = true;
    }
    changed
}
