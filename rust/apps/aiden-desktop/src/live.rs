//! Aiden Live in the desktop window: the real `AssistantLiveController` (from `aiden-live`),
//! the production audio/capture/provider seams, the composer Live button, the floating ribbon,
//! the screen source picker, the setup dialog, Settings → Aiden Live, and the window port Live
//! uses to move through Aiden itself.
//!
//! The microphone, speakers and screen ([`media`]) open only after the user presses Start Live or
//! chooses a screen; tests and e2e replace [`LiveSeams`] with silent fakes and never touch them, the
//! Keychain or the network.

#![allow(clippy::type_complexity, reason = "the seams spell out the controller's own function types")]

pub mod app_control;
mod chat;
pub mod computer_use;
mod media;
pub mod transcription;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_feature_live::composer_live_button::{
    ComposerSlotView, LIVE_SWAP_DELAY_MS, LiveLaunchState, LiveLauncher, LiveSlotSwap, SlotAction, composer_live_button,
};
use aiden_feature_live::live_dock::{
    LiveCornerPill, LiveDock, LiveDockEffect, LiveDockInput, LiveStartGate, live_corner_pill,
};
use aiden_feature_live::live_preferences::{LivePreferenceSaver, LivePreferencesPatch};
use aiden_feature_live::live_ribbon::{
    LiveCornerComposer, LiveCornerContainer, LiveCornerDock, LivePreferencesListener, LiveRibbonAction, LiveRibbonMark,
    LiveRibbonOffset, LiveRibbonOffsetListener, LiveRibbonState, LiveRibbonView, live_corner_clearance, live_outline,
    live_ribbon_end_present, live_ribbon_layer, live_ribbon_offset_key, live_ribbon_state,
};
use aiden_feature_live::live_screen_source_picker::{LiveScreenSourceAction, live_screen_source_picker};
use aiden_feature_live::live_session::{
    LiveDockSurfaces, LiveMarkLook, LiveSetupAction, LiveSetupLook, LiveTranscriptFollow, assistant_live_hud,
    assistant_live_mark_state, assistant_live_setup_dialog, live_dock_status_view, live_dock_surfaces,
};
use aiden_feature_live::settings::{
    AidenLiveSettings, AidenLiveSettingsAction, AidenLiveSettingsPageState, LiveAudioDevices, LiveChatAccessSettings,
    LiveVoiceApprovalSettings, aiden_live_settings_page as feature_live_settings_page,
};
use aiden_feature_settings::SettingsHost;
use aiden_json::{Object, Value};
use aiden_live::aiden_live_settings::{
    AidenLivePreferences, AidenLiveRibbonColors, AidenLiveSettingsFields, aiden_live_preferences,
};
use aiden_live::assistant_live_controller::{
    AssistantLiveApi, AssistantLiveController, AssistantLiveDependencies, AssistantLiveError, AssistantLiveEvent,
    AssistantLiveSnapshot, AssistantLiveView, CaptureContextPort, ComputerUsePort, DisplayFrameSourcePort,
    LiveConnectionCue, LiveDisplaySources, MicrophoneStreamPort, PcmPlayerHandle, PcmPlayerPort, PlaybackContextPort,
    WorkletPort,
};
use aiden_live::assistant_live_parse::AssistantLiveStartIntent;
use aiden_live::gemini_live::app_control::provider::{
    AidenAppControlOpenFn, AidenAppControlPort, create_aiden_app_control_tool_factory,
};
use aiden_live::gemini_live::display_source_picker::LiveDisplaySourceSummary;
use aiden_live::gemini_live::end_session_tool::create_end_session_tool_provider;
use aiden_live::gemini_live::feature_flag::{
    experimental_gemini_live_model, gemini_live_enabled, gemini_live_screen_enabled,
};
use aiden_live::gemini_live::live_chat_tools_main::live_chat_tool_provider_factory;
use aiden_live::gemini_live::live_tool_providers::{
    LiveToolProviderFactory, LiveToolProviderFactoryFuture, prepare_live_tool_providers,
};
use aiden_live::gemini_live::owned_sdk_connector::{
    OwnedGoogleGenAiConnectorOptions, create_owned_google_genai_connector,
};
use aiden_live::gemini_live::service::{
    ASSISTANT_LIVE_EVENT_CHANNEL, GeminiLiveCredential, GeminiLiveService, GeminiLiveServiceOptions, LiveThreadJournal,
    PrepareLiveToolsFn, RendererDocumentOwner, safe_gemini_live_start_error,
};
use aiden_live::live_activity::LiveActivityStore;
use aiden_live::live_app_control::{
    LIVE_APP_CONTROL_RENDERER_TOOL, LiveAppControlController, LiveAppControlDependencies, LiveAppControlInputEvent,
};
use aiden_live::live_chat_approvals::{LiveChatApprovalsStore, LiveChatVoiceApprovals};
use aiden_live::live_open_chat::LiveOpenChatStore;
use aiden_live::live_session_bus::{BoxFuture, LiveNoteOptions, LiveRendererToolResult, LiveSessionBus};
use aiden_live::live_thread_store::AidenLiveThreadStore;
use aiden_live::live_voice_ending::{LiveVoiceEnding, LiveVoiceEndingOptions};
use aiden_live::media_core::DisplayMediaStream;
use aiden_live::signal::AbortSignal;
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el};

use self::computer_use::LiveComputerUse;
use crate::app::{App, LaunchEnv, Services, WakeSlot};

/// Aiden captures only the main display, and only on macOS.
const SCREEN_SHARE_SUPPORTED: bool = cfg!(target_os = "macos");
/// Remembers that Live was set up (`aiden.live.setup-complete` in React's storage).
const SETUP_COMPLETE_KEY: &str = "aiden.live.setup-complete";
/// How long quitting waits for Live to close its connection and save the thread.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------------------------
// Renderer document owner and the on-disk thread journal.

/// A renderer document owner for the desktop window. Renderer events are handed to the Live
/// controller's event sink when one is installed; everything else stays on record.
#[derive(Clone)]
pub struct DesktopLiveOwner {
    /// Owner id.
    pub id: u64,
    /// Document id.
    pub document_id: String,
    destroyed: Arc<Mutex<bool>>,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    invalidators: Arc<Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>>,
    sink: Arc<Mutex<Option<Arc<dyn Fn(Value) + Send + Sync>>>>,
}

impl Default for DesktopLiveOwner {
    fn default() -> Self {
        Self {
            id: 1,
            document_id: "main-window".to_owned(),
            destroyed: Arc::new(Mutex::new(false)),
            events: Arc::new(Mutex::new(Vec::new())),
            invalidators: Arc::new(Mutex::new(Vec::new())),
            sink: Arc::new(Mutex::new(None)),
        }
    }
}

impl DesktopLiveOwner {
    /// Marks the document invalidated (navigation or close).
    pub fn invalidate(&self) {
        *locked(&self.destroyed) = true;
        let listeners: Vec<Arc<dyn Fn() + Send + Sync>> = locked(&self.invalidators).drain(..).collect();
        for listener in listeners {
            listener();
        }
    }

    /// Events sent to the renderer.
    pub fn events(&self) -> Vec<(String, Value)> {
        locked(&self.events).clone()
    }

    fn set_event_sink(&self, sink: Option<Arc<dyn Fn(Value) + Send + Sync>>) {
        *locked(&self.sink) = sink;
    }
}

impl RendererDocumentOwner for DesktopLiveOwner {
    fn id(&self) -> u64 {
        self.id
    }
    fn document_id(&self) -> String {
        self.document_id.clone()
    }
    fn is_destroyed(&self) -> bool {
        *locked(&self.destroyed)
    }
    fn send(&self, channel: &str, event: Value) {
        if channel == ASSISTANT_LIVE_EVENT_CHANNEL {
            let sink = locked(&self.sink).clone();
            if let Some(sink) = sink {
                sink(event);
                return;
            }
        }
        locked(&self.events).push((channel.to_owned(), event));
    }
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        let flag = Arc::new(Mutex::new(Some(listener)));
        let call: Arc<dyn Fn() + Send + Sync> = {
            let flag = Arc::clone(&flag);
            Arc::new(move || {
                let listener = locked(&flag).take();
                if let Some(listener) = listener {
                    listener();
                }
            })
        };
        locked(&self.invalidators).push(call);
        let flag = Arc::clone(&flag);
        Box::new(move || {
            locked(&flag).take();
        })
    }
}

struct DiskThreads(Arc<Mutex<AidenLiveThreadStore>>);

impl LiveThreadJournal for DiskThreads {
    fn begin(&self, id: &str, model: &str, computer_use_enabled: bool) {
        locked(&self.0).begin(id, model, computer_use_enabled).ok();
    }
    fn finish(&self, id: &str, outcome: &str) {
        locked(&self.0).finish(id, outcome).ok();
    }
    fn try_finish(&self, id: &str, outcome: &str) -> Result<(), String> {
        locked(&self.0).finish(id, outcome)
    }
}

// ---------------------------------------------------------------------------------------------
// Injectable seams (production by default; e2e/parity install fakes).

/// Every outside-the-controller dependency the Live desktop controller uses.
#[derive(Clone)]
pub struct LiveSeams {
    /// Provider/service API.
    pub api: Arc<dyn AssistantLiveApi>,
    /// Asks for microphone permission.
    pub ask_for_microphone: Arc<dyn Fn() -> BoxFuture<Result<bool, String>> + Send + Sync>,
    /// Reads microphone permission status.
    pub get_microphone_status: Arc<dyn Fn() -> BoxFuture<Result<String, String>> + Send + Sync>,
    /// Opens the microphone.
    pub get_user_media: Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn MicrophoneStreamPort>, String>> + Send + Sync>,
    /// Creates the capture context.
    pub create_capture_context: Arc<dyn Fn() -> Arc<dyn CaptureContextPort> + Send + Sync>,
    /// Creates the audio worklet.
    pub create_worklet: Arc<dyn Fn(&Arc<dyn CaptureContextPort>) -> Arc<dyn WorkletPort> + Send + Sync>,
    /// Loads the worklet module.
    pub load_worklet: Arc<dyn Fn(&Arc<dyn CaptureContextPort>) -> BoxFuture<Result<(), String>> + Send + Sync>,
    /// Creates the shared playback player.
    pub create_player: Arc<dyn Fn() -> Arc<dyn PcmPlayerPort> + Send + Sync>,
    /// Prepares the audio output.
    pub prepare_audio_session:
        Option<Arc<dyn Fn(AbortSignal) -> BoxFuture<Result<(), AssistantLiveError>> + Send + Sync>>,
    /// Plays the connect/disconnect cue.
    pub play_connection_cue: Option<Arc<dyn Fn(LiveConnectionCue) -> BoxFuture<Result<(), String>> + Send + Sync>>,
    /// Obtains a display stream.
    pub get_display_media:
        Option<Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>> + Send + Sync>>,
    /// Builds a frame source over the display stream.
    pub create_display_frame_source: Option<
        Arc<
            dyn Fn(Arc<dyn DisplayMediaStream>) -> BoxFuture<Result<Arc<dyn DisplayFrameSourcePort>, String>>
                + Send
                + Sync,
        >,
    >,
    /// Computer Use readiness.
    pub computer_use: Arc<dyn ComputerUsePort>,
    /// Quiet time ending a user utterance.
    pub utterance_quiet_ms: Option<u64>,
}

/// The desktop's Live state, views, service and window port.
pub struct LiveDesktop {
    /// Activity source store for the ribbon.
    pub activity: Arc<Mutex<LiveActivityStore>>,
    /// The ribbon's activity changed since the last frame; it usually does off the UI thread.
    activity_changed: Arc<AtomicBool>,
    /// Open chat snapshot store.
    pub open_chat: Arc<Mutex<LiveOpenChatStore>>,
    /// Pending approvals store.
    pub approvals: Arc<Mutex<LiveChatApprovalsStore>>,
    /// Session bus.
    pub bus: LiveSessionBus,
    /// Settings → Aiden Live preferences.
    pub settings: AidenLiveSettings,
    saved: Arc<Mutex<Object>>,
    /// Ribbon session state.
    pub ribbon: LiveRibbonState,
    /// Composer primary-slot inputs.
    pub composer: LiveLaunchState,
    /// Per-composer swap delay + 350ms accidental-press guard (`LiveSlotSwap`).
    pub slot_swap: LiveSlotSwap,
    /// Shared Live entry point for composer, corner pill, and shortcut.
    pub launcher: LiveLauncher,
    /// Window-level Live dock (shares `stop_arm` with `ribbon`).
    pub dock: LiveDock,
    /// Single-flight start gate around dictation microphone handoff.
    pub start_gate: LiveStartGate,
    /// Shared ordered preference saver for both the ribbon `•••` menu and Settings.
    pub preference_saver: LivePreferenceSaver,
    /// Settings → Voice & Speech → Aiden Live page state (`aiden_live_settings_page`).
    pub settings_page: AidenLiveSettingsPageState,
    /// Whether the ribbon was mounted on the previous frame (for `unmount()`).
    ribbon_mounted: bool,
    /// What the controller showed at the last poll, its microphone level aside.
    shown_view: Option<AssistantLiveView>,
    /// Pending preference patches emitted by the ribbon's `•••` menu.
    pending_preference_patches: Arc<Mutex<Vec<LivePreferencesPatch>>>,
    /// Pending ribbon drag offset to persist under `live_ribbon_offset_key("main")`.
    pending_ribbon_offset: Arc<Mutex<Option<LiveRibbonOffset>>>,
    /// Pending `launcher.launch()` request triggered from the composer Live button.
    pending_dock_launch: Arc<AtomicBool>,
    /// Pending `on_before_start` dictation handoffs waiting for the UI thread to release the mic.
    pending_dictation_handoffs: Arc<Mutex<Vec<tokio::sync::oneshot::Sender<()>>>>,
    /// One-use Computer Use tokens for Live sessions.
    pub computer_use: LiveComputerUse,
    /// Whether the settings phrase list is open.
    pub phrases_open: bool,
    /// Voice approvals controller.
    pub voice_approvals: LiveChatVoiceApprovals,
    /// App control controller.
    pub app_control: Arc<LiveAppControlController>,
    /// The production controller.
    pub controller: AssistantLiveController,
    seams: LiveSeams,
    platform: aiden_core::Platform,
    gemini_live: bool,
    setup_completed: Arc<AtomicBool>,
    pending_open_settings: Arc<Mutex<Option<String>>>,
    wake: WakeSlot,
    app_control_bridge: Arc<app_control::Bridge>,
    /// The chat tools, notes and spoken approvals.
    chat: chat::LiveChat,
    /// Ends the session when Live or the user says goodbye.
    voice_ending: LiveVoiceEnding,
    service: Arc<GeminiLiveService>,
    microphone: Arc<media::LiveMicrophone>,
    /// The Google provider as Live last checked it.
    google: Option<GoogleProvider>,
    /// This press landed on the ribbon's Confirm or Cancel.
    answering: bool,
    /// Keys Live itself just sent the control it is using, still to be heard by the window.
    live_keys: usize,
    /// The window port Aiden Live uses to look at and act in Aiden.
    pub app_control_port: Arc<dyn AidenAppControlPort>,
    /// Settings → Aiden Live UI state for the chat access switch.
    pub chat_access_ui: LiveChatAccessSettings,
    /// Settings → Aiden Live UI state for the voice approval switch.
    pub voice_approval_ui: LiveVoiceApprovalSettings,
    /// "Let Live move through Aiden".
    pub app_control_ui: bool,
    /// "Aiden Live" switch.
    pub enabled_ui: bool,
    /// "Show Live in the send button".
    pub button_visible_ui: bool,
    /// The composer was showing Live last frame, for the swap-delay timer.
    live_wanted: bool,
    /// Whether the error HUD's captions keep the latest turn in view.
    transcript_follow: LiveTranscriptFollow,
    /// The setup dialog's privacy card is open.
    setup_privacy_open: bool,
    /// Desktop owner.
    pub owner: Arc<DesktopLiveOwner>,
}

impl LiveDesktop {
    /// Creates the desktop Live state over the profile's stores. Nothing captures or reaches the
    /// network until the user starts a session or chooses a screen.
    pub fn new(user_data: &std::path::Path, services: &Services, env: &LaunchEnv) -> Self {
        let activity = Arc::new(Mutex::new(LiveActivityStore::new()));
        let open_chat = Arc::new(Mutex::new(LiveOpenChatStore::new()));
        let approvals = Arc::new(Mutex::new(LiveChatApprovalsStore::new()));
        let bus = LiveSessionBus::new();
        // Read-outs and timers outlive the frame that starts them, so they belong to Live's runtime.
        let _runtime = live_runtime().map(tokio::runtime::Runtime::enter);
        let voice_approvals =
            LiveChatVoiceApprovals::new(aiden_live::live_chat_approvals::LiveChatVoiceApprovalsDependencies {
                bus: bus.clone(),
                open_chat: Arc::clone(&open_chat),
                approvals: Arc::clone(&approvals),
                activity: Arc::clone(&activity),
                schedule: None,
            });
        let app_control = Arc::new(LiveAppControlController::new(LiveAppControlDependencies::new(
            bus.clone(),
            Arc::clone(&activity),
        )));
        register_app_control(&bus, &app_control);
        let saved_object = services.settings.get_raw().unwrap_or_default();
        let saved = Arc::new(Mutex::new(saved_object.clone()));
        let env_map: HashMap<String, String> =
            env.env_snapshot.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let gemini_live = gemini_live_enabled(&env_map);
        let screen_enabled = gemini_live_screen_enabled(&env_map);
        let preferences = aiden_live_preferences(Some(&saved_object));
        let wake = services.wake.clone();
        let activity_changed = Arc::new(AtomicBool::new(false));
        locked(&activity).subscribe({
            let (changed, wake) = (Arc::clone(&activity_changed), wake.clone());
            Arc::new(move || {
                changed.store(true, Ordering::SeqCst);
                wake.wake();
            })
        });
        let bridge = app_control::Bridge::new(wake.clone());
        let app_control_port = app_control::Port::attach(&bridge);
        let owner = Arc::new(DesktopLiveOwner::default());
        let ui_state = crate::ui_state::load_from(user_data);
        let set_up = ui_state.get(SETUP_COMPLETE_KEY).and_then(Value::as_str) == Some("true");
        let setup_completed = Arc::new(AtomicBool::new(set_up));
        let pending_open_settings = Arc::new(Mutex::new(None));
        let computer_use = LiveComputerUse::new(Arc::clone(&services.computer_use));

        let microphone = media::LiveMicrophone::device(user_data);
        let (service, seams) = production_seams(
            user_data,
            services,
            env,
            &saved,
            &owner,
            &bridge,
            &microphone,
            env_map,
            screen_enabled,
            &wake,
            &computer_use,
        );

        let controller = make_controller(
            &seams,
            gemini_live,
            env.platform,
            bus.clone(),
            Arc::clone(&setup_completed),
            Arc::clone(&pending_open_settings),
            wake.clone(),
        );
        let voice_ending = voice_ending_for(&bus, &activity, &controller);
        let chat = chat::LiveChat::new(
            bus.clone(),
            Arc::clone(&open_chat),
            Arc::clone(&approvals),
            Arc::clone(&saved),
            Arc::clone(&services.chats),
            wake.clone(),
        );
        // Redraw when `voice_approvals` changes so the approval card's Live voice/tap hint updates.
        voice_approvals.subscribe({
            let (changed, wake) = (Arc::clone(&activity_changed), wake.clone());
            move || {
                changed.store(true, Ordering::SeqCst);
                wake.wake();
            }
        });
        // Listens for as long as the window lives; the setting decides whether it answers.
        drop(voice_approvals.start());

        let pending_preference_patches: Arc<Mutex<Vec<LivePreferencesPatch>>> = Arc::new(Mutex::new(Vec::new()));
        let pending_ribbon_offset: Arc<Mutex<Option<LiveRibbonOffset>>> = Arc::new(Mutex::new(None));
        let pending_dock_launch = Arc::new(AtomicBool::new(false));
        let pending_dictation_handoffs: Arc<Mutex<Vec<tokio::sync::oneshot::Sender<()>>>> =
            Arc::new(Mutex::new(Vec::new()));

        let launcher = LiveLauncher::new();
        {
            let handoffs = Arc::clone(&pending_dictation_handoffs);
            let wake = wake.clone();
            launcher.on_before_start(move || {
                let (tx, rx) = tokio::sync::oneshot::channel();
                locked(&handoffs).push(tx);
                wake.wake();
                Box::pin(async move {
                    drop(rx.await);
                })
            });
        }

        let stored_offset =
            LiveRibbonOffset::parse(ui_state.get(&live_ribbon_offset_key("main")).and_then(Value::as_str));
        let ribbon = LiveRibbonState {
            voice: preferences.voice.clone(),
            speed: preferences.speed,
            accent_colors: matches!(preferences.ribbon_colors, AidenLiveRibbonColors::Accent),
            preferences_listener: Some(LivePreferencesListener::new({
                let queue = Arc::clone(&pending_preference_patches);
                let wake = wake.clone();
                move |patch| {
                    locked(&queue).push(patch);
                    wake.wake();
                }
            })),
            offset_listener: Some(LiveRibbonOffsetListener::new({
                let slot = Arc::clone(&pending_ribbon_offset);
                let wake = wake.clone();
                move |offset| {
                    *locked(&slot) = Some(offset);
                    wake.wake();
                }
            })),
            ..Default::default()
        };
        locked(&ribbon.placement).offset = stored_offset;
        let dock = LiveDock { stop_arm: ribbon.stop_arm.clone() };
        let preference_saver = LivePreferenceSaver::new(fields_from_preferences(&preferences));
        let mut settings_page = AidenLiveSettingsPageState::default();
        settings_page.audio.value = saved_audio_devices(&ui_state);
        // Playback always goes to the system's speaker (`Playback::set_sink_id` has no device to pick).
        settings_page.audio.output_supported = false;

        let mut live = Self {
            activity,
            activity_changed,
            open_chat,
            approvals,
            bus,
            settings: AidenLiveSettings {
                chat_access: preferences.chat_access,
                voice_approvals: preferences.voice_approvals,
                app_control: preferences.app_control,
                disabled: false,
                phrases_open: false,
            },
            saved: Arc::clone(&saved),
            ribbon,
            composer: LiveLaunchState {
                draft_empty: true,
                live_offered: gemini_live,
                can_use: true,
                ..Default::default()
            },
            slot_swap: LiveSlotSwap::new(),
            launcher,
            dock,
            start_gate: LiveStartGate::new(),
            preference_saver,
            settings_page,
            ribbon_mounted: false,
            shown_view: None,
            pending_preference_patches,
            pending_ribbon_offset,
            pending_dock_launch,
            pending_dictation_handoffs,
            computer_use,
            phrases_open: false,
            voice_approvals,
            app_control,
            controller,
            seams,
            platform: env.platform,
            gemini_live,
            setup_completed,
            pending_open_settings,
            wake,
            app_control_bridge: bridge,
            chat,
            voice_ending,
            service,
            microphone,
            google: None,
            answering: false,
            live_keys: 0,
            app_control_port,
            chat_access_ui: LiveChatAccessSettings { checked: preferences.chat_access, disabled: false },
            voice_approval_ui: LiveVoiceApprovalSettings {
                enabled: preferences.voice_approvals,
                disabled: false,
                phrases_open: false,
            },
            app_control_ui: preferences.app_control,
            enabled_ui: true,
            button_visible_ui: true,
            live_wanted: false,
            transcript_follow: LiveTranscriptFollow::default(),
            setup_privacy_open: false,
            owner,
        };
        live.sync_settings(saved_object);
        live
    }

    fn build_controller(&self) -> AssistantLiveController {
        make_controller(
            &self.seams,
            self.gemini_live,
            self.platform,
            self.bus.clone(),
            Arc::clone(&self.setup_completed),
            Arc::clone(&self.pending_open_settings),
            self.wake.clone(),
        )
    }

    /// Replaces the outside seams (tests/e2e) and rebuilds the controller over them.
    pub fn install_seams_for_test(&mut self, seams: LiveSeams) {
        let old = std::mem::replace(&mut self.seams, seams);
        drop(old);
        let previous = self.controller.clone();
        spawn_detached(async move {
            previous.unmount().await;
        });
        self.controller = self.build_controller();
        self.voice_ending = voice_ending_for(&self.bus, &self.activity, &self.controller);
        self.controller.set_playback_speed(self.ribbon.speed);
    }

    /// Whether a Live session is currently connecting, active, or closing.
    pub fn session_active(&self) -> bool {
        let view = self.controller.view();
        view.active || view.busy || view.state == "closing"
    }

    /// The settings object the desktop keeps in sync with `settings.json`.
    pub fn saved_settings(&self) -> Object {
        locked(&self.saved).clone()
    }

    /// Preferences resolved from the saved AppSettings fields.
    pub fn preferences(&self) -> AidenLivePreferences {
        let saved = self.saved_settings();
        aiden_live_preferences(Some(&saved))
    }

    /// Syncs the saved settings object and the UI switches from `settings.json`.
    pub fn sync_settings(&mut self, raw: Object) {
        let _runtime = live_runtime().map(tokio::runtime::Runtime::enter);
        let was_enabled = self.enabled_ui;
        let preferences = aiden_live_preferences(Some(&raw));
        *locked(&self.saved) = raw.clone();
        self.settings.chat_access = preferences.chat_access;
        self.settings.voice_approvals = preferences.voice_approvals;
        self.settings.app_control = preferences.app_control;
        self.ribbon.voice = preferences.voice.clone();
        self.ribbon.speed = preferences.speed;
        self.ribbon.accent_colors = matches!(preferences.ribbon_colors, AidenLiveRibbonColors::Accent);
        if !self.preference_saver.busy() && self.preference_saver.queued() == 0 {
            self.preference_saver = LivePreferenceSaver::new(fields_from_preferences(&preferences));
        }
        self.voice_approvals.set_enabled(self.settings.voice_approvals);
        self.chat_access_ui.checked = preferences.chat_access;
        self.voice_approval_ui.enabled = preferences.voice_approvals;
        self.voice_approval_ui.phrases_open = self.phrases_open;
        self.app_control_ui = preferences.app_control;
        self.enabled_ui = raw.get("aidenLiveEnabled").and_then(Value::as_bool) != Some(false);
        self.button_visible_ui = raw.get("aidenLiveButtonVisible").and_then(Value::as_bool) != Some(false);
        self.settings.disabled = false;
        self.settings_page.enabled = self.enabled_ui;
        self.settings_page.button_visible = self.button_visible_ui;
        self.settings_page.chat_access.checked = preferences.chat_access;
        self.settings_page.voice_approvals.enabled = preferences.voice_approvals;
        self.settings_page.voice_approvals.phrases_open = self.phrases_open;
        self.settings_page.app_control = preferences.app_control;
        self.settings_page.voice_and_look.voice = preferences.voice;
        self.settings_page.voice_and_look.speed = preferences.speed;
        self.settings_page.voice_and_look.ribbon_colors = preferences.ribbon_colors;
        self.controller.set_playback_speed(preferences.speed);
        if was_enabled != self.enabled_ui {
            if !self.enabled_ui {
                // Turning Aiden Live off ends a running session, as main does in React.
                self.service.stop_all_sessions();
                let controller = self.controller.clone();
                spawn_with_wake(self.wake.clone())(Box::pin(async move {
                    controller.set_setup_open(false).await;
                    controller.stop().await;
                }));
            }
            self.controller.refresh_availability();
        }
    }

    /// Ends Live for good when the app quits: closes the connection, saves the thread's outcome,
    /// releases the microphone and deletes its capture file.
    pub fn shutdown(&self) {
        let (service, controller) = (Arc::clone(&self.service), self.controller.clone());
        let (done, finished) = std::sync::mpsc::channel();
        let running = {
            let view = controller.view();
            view.active || view.busy
        };
        spawn_detached(async move {
            if running {
                controller.stop().await;
            }
            service.shutdown().await;
            done.send(()).ok();
        });
        finished.recv_timeout(SHUTDOWN_WAIT).ok();
        self.microphone.stop();
    }

    /// Applies a validated settings patch (Settings → Aiden Live). Fields the patch does not name
    /// keep their saved value.
    pub fn apply_settings_patch(&mut self, patch: &Object) -> Result<(), String> {
        let parsed = aiden_live::aiden_live_settings::parse_aiden_live_settings_patch(patch)?;
        let mut saved = self.saved_settings();
        for (key, value) in parsed.to_object().iter() {
            saved.insert(key.clone(), value.clone());
        }
        self.sync_settings(saved);
        Ok(())
    }

    /// Handles a ribbon action from the user.
    pub fn on_ribbon_action(&mut self, action: LiveRibbonAction) {
        match action {
            LiveRibbonAction::ToggleMute => {
                let muted = self.controller.view().microphone_muted;
                self.controller.set_microphone_muted(!muted);
            }
            LiveRibbonAction::End => {
                let controller = self.controller.clone();
                spawn_detached(async move {
                    controller.stop().await;
                });
                self.app_control.reset();
            }
            LiveRibbonAction::TakeOver => self.app_control.take_over(),
            LiveRibbonAction::Answering => self.answering = true,
            LiveRibbonAction::Confirm | LiveRibbonAction::Cancel | LiveRibbonAction::Allow | LiveRibbonAction::Deny => {
                let activity = locked(&self.activity).get().cloned();
                match (action, activity) {
                    (
                        LiveRibbonAction::Confirm,
                        Some(aiden_live::live_activity::LiveActivity::Confirm { confirm, .. }),
                    ) => {
                        confirm();
                    }
                    (
                        LiveRibbonAction::Cancel,
                        Some(aiden_live::live_activity::LiveActivity::Confirm { cancel, .. }),
                    ) => {
                        cancel();
                    }
                    (
                        LiveRibbonAction::Allow,
                        Some(aiden_live::live_activity::LiveActivity::Approval { allow: Some(allow), .. }),
                    ) => {
                        allow();
                    }
                    (LiveRibbonAction::Deny, Some(aiden_live::live_activity::LiveActivity::Approval { deny, .. })) => {
                        deny();
                    }
                    _ => {}
                }
            }
        }
    }

    /// User input in the window for app control take-over.
    pub fn user_input(&mut self, event: LiveAppControlInputEvent) {
        self.app_control.user_input(event);
    }

    /// The composer Live button is due (and past the swap delay).
    pub fn live_button_visible(&self) -> bool {
        matches!(ComposerSlotView::from_state(&self.composer, Some(&self.slot_swap)), ComposerSlotView::Live { .. })
    }

    /// The floating ribbon should show (only while a session is active, as in `AssistantDockPresentation`).
    pub fn ribbon_visible(&self) -> bool {
        self.surfaces().ribbon
    }

    /// The corner pill should show while a session is starting/stopping or showing an error.
    pub fn corner_pill_visible(&self) -> bool {
        self.surfaces().pill
    }

    fn surfaces(&self) -> LiveDockSurfaces {
        let enabled = self.enabled_ui && self.gemini_live;
        live_dock_surfaces(&self.controller.view(), enabled, self.setup_completed.load(Ordering::SeqCst))
    }
}

/// The window's saved layout as the `localStorage` the Live device choice is kept in.
struct UiStateDevices<'a>(&'a Object);

impl aiden_voice::sounds::DeviceStorage for UiStateDevices<'_> {
    fn get_item(&self, key: &str) -> Option<String> {
        self.0.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
    }

    fn set_item(&mut self, _key: &str, _value: &str) -> Result<(), String> {
        Err("read only".to_owned())
    }
}

/// `readLiveAudioDevices`.
fn saved_audio_devices(ui_state: &Object) -> LiveAudioDevices {
    let saved = aiden_voice::sounds::read_live_audio_devices(&UiStateDevices(ui_state));
    LiveAudioDevices { input: saved.input, output: saved.output }
}

fn fields_from_preferences(prefs: &AidenLivePreferences) -> AidenLiveSettingsFields {
    AidenLiveSettingsFields {
        aiden_live_voice: Some(prefs.voice.clone()),
        aiden_live_speed: Some(prefs.speed),
        aiden_live_ribbon_colors: Some(prefs.ribbon_colors),
        ..AidenLiveSettingsFields::default()
    }
}

/// Live's window steps run through the bus like every renderer tool; the session's end drops
/// whatever it was doing.
fn register_app_control(bus: &LiveSessionBus, controller: &Arc<LiveAppControlController>) {
    let for_tool = Arc::downgrade(controller);
    bus.register_tool(
        LIVE_APP_CONTROL_RENDERER_TOOL,
        Arc::new(move |args, context| {
            let controller = for_tool.upgrade();
            Box::pin(async move {
                match controller {
                    Some(controller) => Ok(controller.handle(&args, &context).await),
                    None => Err("Aiden is closing.".to_owned()),
                }
            })
        }),
    );
    let for_session = Arc::downgrade(controller);
    bus.on_session(move |session| {
        if session.is_none()
            && let Some(controller) = for_session.upgrade()
        {
            controller.reset();
        }
    });
}

fn voice_ending_for(
    bus: &LiveSessionBus,
    activity: &Arc<Mutex<LiveActivityStore>>,
    controller: &AssistantLiveController,
) -> LiveVoiceEnding {
    LiveVoiceEnding::new(
        bus.clone(),
        Arc::clone(activity),
        Arc::new(controller.clone()),
        LiveVoiceEndingOptions::default(),
    )
}

fn make_controller(
    seams: &LiveSeams,
    gemini_live: bool,
    platform: aiden_core::Platform,
    bus: LiveSessionBus,
    setup_completed: Arc<AtomicBool>,
    pending_open_settings: Arc<Mutex<Option<String>>>,
    wake: WakeSlot,
) -> AssistantLiveController {
    let open_wake = wake.clone();
    let open_settings = Arc::new(move |section: &str| {
        *locked(&pending_open_settings) = Some(section.to_owned());
        open_wake.wake();
    });
    AssistantLiveController::new(AssistantLiveDependencies {
        gemini_live,
        platform: Some(platform_str(platform).to_owned()),
        availability_refresh_ready: true,
        availability_refresh_token: 0,
        api: seams.api.clone(),
        ask_for_microphone: seams.ask_for_microphone.clone(),
        get_microphone_status: seams.get_microphone_status.clone(),
        get_user_media: seams.get_user_media.clone(),
        create_capture_context: seams.create_capture_context.clone(),
        create_worklet: seams.create_worklet.clone(),
        load_worklet: seams.load_worklet.clone(),
        create_player: seams.create_player.clone(),
        prepare_audio_session: seams.prepare_audio_session.clone(),
        play_connection_cue: seams.play_connection_cue.clone(),
        get_display_media: seams.get_display_media.clone(),
        create_display_frame_source: seams.create_display_frame_source.clone(),
        computer_use: seams.computer_use.clone(),
        ordinary_busy_reason: None,
        utterance_quiet_ms: seams.utterance_quiet_ms,
        session_bus: bus,
        spawn: Some(spawn_with_wake(wake)),
        setup_completed: setup_completed.load(Ordering::SeqCst),
        open_settings: Some(open_settings),
    })
}

fn platform_str(platform: aiden_core::Platform) -> &'static str {
    if platform == aiden_core::Platform::MacOs {
        "darwin"
    } else if platform == aiden_core::Platform::Linux {
        "linux"
    } else {
        "other"
    }
}

/// The shared runtime for Live's long-lived tasks (capture pumps, timers, teardown). A task
/// spawned from a one-shot UI action must outlive that action, so it never lands on a transient
/// runtime created just for one `start`/`stop` call.
fn live_runtime() -> Option<&'static tokio::runtime::Runtime> {
    static RUNTIME: std::sync::OnceLock<Option<tokio::runtime::Runtime>> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("aiden-live")
                .build()
                .ok()
        })
        .as_ref()
}

fn spawn_detached<F: std::future::Future<Output = ()> + Send + 'static>(future: F) {
    if let Some(runtime) = live_runtime() {
        runtime.spawn(future);
    }
}

fn spawn_with_wake(wake: WakeSlot) -> Arc<dyn Fn(BoxFuture<()>) + Send + Sync> {
    Arc::new(move |future: BoxFuture<()>| {
        if let Some(runtime) = live_runtime() {
            let wake = wake.clone();
            runtime.spawn(async move {
                future.await;
                wake.wake();
            });
        }
    })
}

// ---------------------------------------------------------------------------------------------
// Production provider API over `GeminiLiveService`.

struct ServiceApi {
    service: Arc<GeminiLiveService>,
    owner: Arc<DesktopLiveOwner>,
    ids: Arc<dyn aiden_core::IdSource>,
    wake: WakeSlot,
    screen_enabled: bool,
    computer_use: LiveComputerUse,
}

impl AssistantLiveApi for ServiceApi {
    fn status(&self) -> BoxFuture<Result<AssistantLiveSnapshot, String>> {
        let service = Arc::clone(&self.service);
        let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&self.owner) as Arc<dyn RendererDocumentOwner>;
        Box::pin(async move { Ok(service.availability(owner).await) })
    }

    fn start(&self, intent: AssistantLiveStartIntent) -> BoxFuture<Result<AssistantLiveSnapshot, String>> {
        let service = Arc::clone(&self.service);
        let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&self.owner) as Arc<dyn RendererDocumentOwner>;
        Box::pin(async move {
            service.start(owner, intent).await.map_err(|failure| safe_gemini_live_start_error(failure).message)
        })
    }

    fn stop(&self) -> BoxFuture<Result<AssistantLiveSnapshot, String>> {
        let service = Arc::clone(&self.service);
        let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&self.owner) as Arc<dyn RendererDocumentOwner>;
        Box::pin(async move { Ok(service.stop(owner).await) })
    }

    fn send_audio(&self, session_id: String, pcm: Vec<u8>) -> BoxFuture<Result<bool, String>> {
        let service = Arc::clone(&self.service);
        let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&self.owner) as Arc<dyn RendererDocumentOwner>;
        Box::pin(async move { Ok(service.send_audio(&owner, &session_id, &pcm)) })
    }

    fn display_sources(&self) -> BoxFuture<Result<LiveDisplaySources, String>> {
        let sources = production_display_sources(self.screen_enabled);
        Box::pin(async move { Ok(sources) })
    }

    fn supports_bind_display(&self) -> bool {
        true
    }

    fn bind_display(&self, source_id: Option<String>) -> BoxFuture<Result<Option<String>, String>> {
        let service = Arc::clone(&self.service);
        let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&self.owner) as Arc<dyn RendererDocumentOwner>;
        let binding_id = format!("binding-{}", self.ids.uuid());
        Box::pin(async move { Ok(service.bind_display_media(owner, binding_id, source_id)) })
    }

    fn release_display(&self, binding_id: String) -> BoxFuture<Result<bool, String>> {
        let service = Arc::clone(&self.service);
        let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&self.owner) as Arc<dyn RendererDocumentOwner>;
        Box::pin(async move { Ok(service.release_display_media(&owner, &binding_id)) })
    }

    fn supports_send_frame(&self) -> bool {
        true
    }

    fn send_frame(&self, session_id: String, frame: Vec<u8>) -> BoxFuture<Result<bool, String>> {
        let service = Arc::clone(&self.service);
        let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&self.owner) as Arc<dyn RendererDocumentOwner>;
        Box::pin(async move { Ok(service.send_frame(&owner, &session_id, &frame)) })
    }

    fn tool_result(&self, session_id: String, request_id: String, response: LiveRendererToolResult) -> BoxFuture<bool> {
        let service = Arc::clone(&self.service);
        let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&self.owner) as Arc<dyn RendererDocumentOwner>;
        Box::pin(async move { service.renderer_tool_result(&owner, &session_id, &request_id, &response) })
    }

    fn note(&self, session_id: String, text: String, options: LiveNoteOptions) -> BoxFuture<bool> {
        let service = Arc::clone(&self.service);
        let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&self.owner) as Arc<dyn RendererDocumentOwner>;
        Box::pin(async move {
            if options.await_delivery {
                service.deliver_note(&owner, &session_id, &text).await
            } else {
                service.send_note(&owner, &session_id, &text, None)
            }
        })
    }

    fn subscribe(&self, handler: Arc<dyn Fn(AssistantLiveEvent) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let wake = self.wake.clone();
        self.owner.set_event_sink(Some(Arc::new(move |value: Value| {
            if let Some(event) = AssistantLiveEvent::from_value(&value) {
                handler(event);
                wake.wake();
            }
        })));
        let owner = Arc::clone(&self.owner);
        Box::new(move || owner.set_event_sink(None))
    }

    fn authorize_computer_use(&self) -> Option<BoxFuture<Result<Option<String>, String>>> {
        let computer_use = self.computer_use.clone();
        let token = self.ids.uuid();
        let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&self.owner) as _;
        Some(Box::pin(async move { Ok(computer_use.authorize(owner, token).await) }))
    }
}

#[allow(clippy::too_many_arguments, reason = "the production seams are assembled once here")]
fn production_seams(
    user_data: &std::path::Path,
    services: &Services,
    env: &LaunchEnv,
    saved: &Arc<Mutex<Object>>,
    owner: &Arc<DesktopLiveOwner>,
    bridge: &Arc<app_control::Bridge>,
    microphone: &Arc<media::LiveMicrophone>,
    env_map: HashMap<String, String>,
    screen_enabled: bool,
    wake: &WakeSlot,
    computer_use: &LiveComputerUse,
) -> (Arc<GeminiLiveService>, LiveSeams) {
    let model = experimental_gemini_live_model(&env_map).map(str::to_owned);
    let credentials = services.provider_services.pi_credentials.clone();
    let read_credential: Arc<dyn Fn() -> BoxFuture<Result<Option<GeminiLiveCredential>, String>> + Send + Sync> =
        Arc::new(move || {
            let credentials = credentials.clone();
            Box::pin(async move {
                match credentials.read("google", None) {
                    Ok(None) => Ok(Some(GeminiLiveCredential::Missing)),
                    Ok(Some(credential)) => {
                        let kind = credential.get("type").and_then(Value::as_str).unwrap_or_default();
                        if kind == "api_key" {
                            let key = credential.get("key").and_then(Value::as_str).unwrap_or_default().to_owned();
                            Ok(Some(GeminiLiveCredential::ApiKey(key)))
                        } else {
                            Ok(Some(GeminiLiveCredential::OAuth))
                        }
                    }
                    Err(error) => Err(error.to_string()),
                }
            })
        });
    let enabled_saved = Arc::clone(saved);
    let enabled_env = env_map.clone();
    let resolve_model_model = model.clone();
    let resolve_voice_saved = Arc::clone(saved);
    let ids_for_sessions = env.ids.clone();
    let threads_root = user_data.join("live");
    let clock = env.clock.clone();
    let threads = Arc::new(Mutex::new(AidenLiveThreadStore::new(move || threads_root.clone(), {
        let clock = clock.clone();
        move || clock.now_ms().to_string()
    })));
    let journal: Arc<dyn LiveThreadJournal> = Arc::new(DiskThreads(Arc::clone(&threads)));
    let prepare_tools = build_prepare_tools(saved, bridge, env_map);
    let service = Arc::new(GeminiLiveService::new(GeminiLiveServiceOptions {
        read_credential,
        enabled: Some(Arc::new(move || {
            let saved = enabled_saved.clone();
            let enabled_env = enabled_env.clone();
            Box::pin(async move {
                gemini_live_enabled(&enabled_env)
                    && locked(&saved).get("aidenLiveEnabled").and_then(Value::as_bool) != Some(false)
            })
        })),
        create_connector: Arc::new(|api_key: String| {
            create_owned_google_genai_connector(OwnedGoogleGenAiConnectorOptions {
                api_key,
                api_version: String::new(),
                base_url: String::new(),
            })
        }),
        resolve_model: Arc::new(move || {
            let model = resolve_model_model.clone();
            Box::pin(async move { model })
        }),
        resolve_voice: Some(Arc::new(move || {
            let saved = resolve_voice_saved.clone();
            Box::pin(async move {
                let voice = aiden_live_preferences(Some(&locked(&saved).clone())).voice;
                Some(voice)
            })
        })),
        screen_share_enabled: Some(Arc::new(move || screen_enabled && SCREEN_SHARE_SUPPORTED)),
        on_display_bindings_changed: None,
        create_session_id: Some(Arc::new(move || ids_for_sessions.uuid())),
        threads: Some(journal),
        acceptance_evidence: None,
        on_analytics: None,
        prepare_tools: Some(prepare_tools),
        prepare_computer_use: Some(computer_use.prepare_fn()),
    }));
    let api: Arc<dyn AssistantLiveApi> = Arc::new(ServiceApi {
        service: Arc::clone(&service),
        owner: Arc::clone(owner),
        ids: env.ids.clone(),
        wake: wake.clone(),
        screen_enabled,
        computer_use: computer_use.clone(),
    });

    // Production audio/capture ports (lazy: nothing starts until the controller starts a session).
    let platform = env.platform;
    let ask_for_microphone: Arc<dyn Fn() -> BoxFuture<Result<bool, String>> + Send + Sync> = Arc::new(move || {
        let platform = platform;
        Box::pin(async move {
            if platform == aiden_core::Platform::Linux {
                return Ok(true);
            }
            let (tx, rx) = tokio::sync::oneshot::channel();
            rune::Recorder::request_permission(move |permission| {
                tx.send(matches!(permission, rune::MicPermission::Granted)).ok();
            });
            Ok(rx.await.unwrap_or(false))
        })
    });
    let status_platform = env.platform;
    let get_microphone_status: Arc<dyn Fn() -> BoxFuture<Result<String, String>> + Send + Sync> = Arc::new(move || {
        let platform = status_platform;
        Box::pin(async move {
            if platform == aiden_core::Platform::Linux {
                return Ok("unknown".to_owned());
            }
            Ok(match rune::Recorder::permission() {
                rune::MicPermission::Granted => "granted",
                rune::MicPermission::Denied => "denied",
                rune::MicPermission::Undetermined => "not-determined",
                rune::MicPermission::Restricted => "restricted",
            }
            .to_owned())
        })
    });
    let mic_for_media = Arc::clone(microphone);
    let get_user_media: Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn MicrophoneStreamPort>, String>> + Send + Sync> =
        Arc::new(move || {
            let microphone = Arc::clone(&mic_for_media);
            Box::pin(async move { microphone.open() })
        });
    let mic_context = Arc::clone(microphone);
    let create_capture_context: Arc<dyn Fn() -> Arc<dyn CaptureContextPort> + Send + Sync> =
        Arc::new(move || mic_context.context());
    let mic_worklet = Arc::clone(microphone);
    let create_worklet: Arc<dyn Fn(&Arc<dyn CaptureContextPort>) -> Arc<dyn WorkletPort> + Send + Sync> =
        Arc::new(move |_| mic_worklet.worklet());
    let load_worklet: Arc<dyn Fn(&Arc<dyn CaptureContextPort>) -> BoxFuture<Result<(), String>> + Send + Sync> =
        Arc::new(|_| Box::pin(async { Ok(()) }));
    let player = PcmPlayerHandle::new(Arc::new(|| {
        Arc::new(media::Playback(media::PlaybackContext::device())) as Arc<dyn PlaybackContextPort>
    }));
    let player_for_factory = player.clone();
    let create_player: Arc<dyn Fn() -> Arc<dyn PcmPlayerPort> + Send + Sync> =
        Arc::new(move || Arc::new(player_for_factory.clone()) as Arc<dyn PcmPlayerPort>);
    let player_for_prepare = player.clone();
    let prepare_audio_session: Option<
        Arc<dyn Fn(AbortSignal) -> BoxFuture<Result<(), AssistantLiveError>> + Send + Sync>,
    > = Some(Arc::new(move |signal: AbortSignal| {
        let player = player_for_prepare.clone();
        let future: BoxFuture<Result<(), AssistantLiveError>> = Box::pin(async move {
            player.prepare_output("default".to_owned(), signal).await.map_err(AssistantLiveError::Message)
        });
        future
    }));
    let cue_dir = user_data.to_path_buf();
    let play_connection_cue: Option<Arc<dyn Fn(LiveConnectionCue) -> BoxFuture<Result<(), String>> + Send + Sync>> =
        Some(Arc::new(move |cue: LiveConnectionCue| {
            let dir = cue_dir.clone();
            Box::pin(async move {
                play_live_cue(&dir, cue);
                Ok(())
            })
        }));
    // The controller asks for a stream only after the user chose the one source offered above.
    let get_display_media: Option<
        Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>> + Send + Sync>,
    > = Some(Arc::new(|| Box::pin(async { Ok(Arc::new(media::MainDisplay::new()) as Arc<dyn DisplayMediaStream>) })));
    let frames_root = user_data.to_path_buf();
    let create_display_frame_source: Option<
        Arc<
            dyn Fn(Arc<dyn DisplayMediaStream>) -> BoxFuture<Result<Arc<dyn DisplayFrameSourcePort>, String>>
                + Send
                + Sync,
        >,
    > = Some(Arc::new(move |stream| {
        let user_data = frames_root.clone();
        Box::pin(async move {
            let track =
                stream.get_tracks().into_iter().next().ok_or_else(|| "The screen capture has no tracks.".to_owned())?;
            Ok(Arc::new(media::MainDisplayFrames::new(&user_data, track)) as Arc<dyn DisplayFrameSourcePort>)
        })
    }));
    let computer_use: Arc<dyn ComputerUsePort> = Arc::new(DesktopComputerUsePort(Arc::clone(&services.computer_use)));
    let seams = LiveSeams {
        api,
        ask_for_microphone,
        get_microphone_status,
        get_user_media,
        create_capture_context,
        create_worklet,
        load_worklet,
        create_player,
        prepare_audio_session,
        play_connection_cue,
        get_display_media,
        create_display_frame_source,
        computer_use,
        utterance_quiet_ms: None,
    };
    (service, seams)
}

fn build_prepare_tools(
    saved: &Arc<Mutex<Object>>,
    bridge: &Arc<app_control::Bridge>,
    env_map: HashMap<String, String>,
) -> PrepareLiveToolsFn {
    // A session closes its port when it ends, so every session gets its own.
    let attach_bridge = Arc::clone(bridge);
    let attach: Arc<dyn Fn() -> Result<Arc<dyn AidenAppControlPort>, String> + Send + Sync> =
        Arc::new(move || Ok(app_control::Port::attach(&attach_bridge)));
    let open_bridge = Arc::clone(bridge);
    let open: AidenAppControlOpenFn =
        Arc::new(move |place: String, signal: AbortSignal| open_bridge.open(&place, signal));
    let saved = Arc::clone(saved);
    let enabled_saved = Arc::clone(&saved);
    let enabled: Arc<dyn Fn() -> BoxFuture<bool> + Send + Sync> = Arc::new(move || {
        let saved = enabled_saved.clone();
        Box::pin(async move { locked(&saved).get("aidenLiveAppControl").and_then(Value::as_bool) != Some(false) })
    });
    let app_control_factory = create_aiden_app_control_tool_factory(attach, open, enabled);
    let chat_env = env_map;
    let factories: Vec<LiveToolProviderFactory> = vec![
        Arc::new(|input, _settings| {
            let provider = create_end_session_tool_provider(input);
            Box::pin(async move { Ok(Some(provider)) }) as LiveToolProviderFactoryFuture
        }),
        Arc::new(move |input, settings| {
            let provider = app_control_factory(input, settings);
            Box::pin(async move { Ok(provider) }) as LiveToolProviderFactoryFuture
        }),
        Arc::new(move |input, settings| {
            let provider = live_chat_tool_provider_factory(input, settings, &chat_env);
            Box::pin(async move { Ok(provider) }) as LiveToolProviderFactoryFuture
        }),
    ];
    Arc::new(move |input| {
        let saved = saved.clone();
        let factories = factories.clone();
        Box::pin(async move {
            let settings = locked(&saved).clone();
            prepare_live_tool_providers(&input, &settings, &factories).await
        })
    })
}

// ---------------------------------------------------------------------------------------------
// Connection cues, screen sources, Computer Use.

#[allow(clippy::disallowed_methods, reason = "the system audio player is the desktop cue output")]
fn play_live_cue(user_data: &std::path::Path, cue: LiveConnectionCue) {
    let dir = user_data.join("live");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let name = match cue {
        LiveConnectionCue::Connected => "connect.wav",
        LiveConnectionCue::Disconnected => "disconnect.wav",
    };
    let path = dir.join(name);
    if !path.exists() {
        let frequency = match cue {
            LiveConnectionCue::Connected => 660.0,
            LiveConnectionCue::Disconnected => 392.0,
        };
        let rate = 44_100u32;
        let samples: Vec<i16> = (0..rate / 8)
            .map(|n| {
                let value = (2.0 * std::f64::consts::PI * frequency * f64::from(n) / f64::from(rate)).sin() * 0.18;
                (value * f64::from(i16::MAX)) as i16
            })
            .collect();
        let wav = aiden_voice::wav_audio::encode_mono_int16_wav(&samples, rate);
        if std::fs::write(&path, wav).is_err() {
            return;
        }
    }
    let Some(player) = crate::dictation_sounds::system_player() else { return };
    if let Ok(mut child) = std::process::Command::new(player)
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || drop(child.wait()));
    }
}

/// What Live can share here: the main display on macOS. Nothing on this computer captures a single
/// window or another platform's screen for Live yet, so elsewhere sharing is not offered rather
/// than sharing something other than what was chosen.
fn production_display_sources(enabled: bool) -> LiveDisplaySources {
    if !enabled || !SCREEN_SHARE_SUPPORTED {
        return LiveDisplaySources::Unavailable;
    }
    LiveDisplaySources::List(vec![LiveDisplaySourceSummary {
        id: media::MAIN_DISPLAY_SOURCE_ID.to_owned(),
        name: media::MAIN_DISPLAY_LABEL.to_owned(),
        kind: "screen".to_owned(),
        thumbnail: String::new(),
    }])
}

struct DesktopComputerUsePort(Arc<crate::computer_use::DesktopComputerUse>);

impl ComputerUsePort for DesktopComputerUsePort {
    fn status(&self) -> BoxFuture<Result<aiden_computer_use::platform::ComputerUseStatus, String>> {
        let service = Arc::clone(&self.0);
        Box::pin(async move {
            if let Some(snapshot) = service.status_snapshot() {
                return snapshot;
            }
            tokio::task::spawn_blocking(move || service.refresh_status())
                .await
                .unwrap_or_else(|error| Err(error.to_string()))
        })
    }
    fn set_enabled(&self) -> Option<BoxFuture<Result<aiden_computer_use::platform::ComputerUseStatus, String>>> {
        let service = Arc::clone(&self.0);
        Some(Box::pin(async move {
            tokio::task::spawn_blocking(move || service.set_enabled(true))
                .await
                .unwrap_or_else(|error| Err(error.to_string()))
        }))
    }
    fn request_permissions(
        &self,
    ) -> Option<BoxFuture<Result<aiden_computer_use::platform::ComputerUseStatus, String>>> {
        let service = Arc::clone(&self.0);
        Some(Box::pin(async move {
            tokio::task::spawn_blocking(move || service.request_permissions())
                .await
                .unwrap_or_else(|error| Err(error.to_string()))
        }))
    }
}

// ---------------------------------------------------------------------------------------------
// Settings persistence and App poll.

/// Persists one settings field through the profile store and refreshes the window and Live state.
pub fn persist_setting(app: &mut App, key: &str, value: Value) -> Result<(), String> {
    let mut patch = Object::new();
    patch.insert(key, value);
    let value = Value::Object(patch);
    app.services.settings.set(&value).map_err(|error| error.to_string())?;
    app.reload_settings();
    app.broadcast_notification(crate::shell_wiring::SETTINGS_CHANGED_CHANNEL, &value);
    app.services.remote.recheck_live_voice();
    app.sync();
    Ok(())
}

fn dock_input_for(app: &App, view: &AssistantLiveView) -> LiveDockInput {
    let activity = locked(&app.live.activity).get().cloned();
    let mark = assistant_live_mark_state(view);
    let kind = live_ribbon_state(mark, activity.as_ref());
    let closing = view.state == "closing";
    LiveDockInput {
        visible: view.visible,
        enabled: app.live.enabled_ui,
        button_visible: app.live.button_visible_ui && app.live.chat.reachable(),
        host_supported: app.live.gemini_live,
        active: view.active,
        busy: view.busy,
        closing,
        setup_completed: app.live.setup_completed.load(Ordering::SeqCst),
        setup_complete: view.setup_complete,
        available: view.available,
        ribbon_end_present: live_ribbon_end_present(kind, activity.as_ref()),
        ribbon_end_disabled: view.busy || closing,
    }
}

fn drain_dictation_handoffs(app: &mut App) {
    let waiters: Vec<tokio::sync::oneshot::Sender<()>> =
        locked(&app.live.pending_dictation_handoffs).drain(..).collect();
    if waiters.is_empty() {
        return;
    }
    crate::dictation::release_for_live(app);
    for waiter in waiters {
        waiter.send(()).ok();
    }
}

fn persist_ribbon_offset(app: &mut App, offset: LiveRibbonOffset) {
    let key = live_ribbon_offset_key("main");
    if let Some(stored) = offset.stored() {
        crate::ui_state::persist(app, &key, &stored);
    } else {
        let mut state = crate::ui_state::load(app);
        if state.remove(&key).is_some() {
            let path = app.paths.user_data.join(crate::ui_state::RUST_UI_STATE_FILE);
            crate::write_guard::check(&path, &app.paths);
            let options =
                aiden_fs::WriteJson { space: Some(2), trailing_newline: true, write: aiden_fs::WriteAtomic::default() };
            drop(aiden_fs::write_json_atomic(&path, &Value::Object(state), options));
        }
    }
}

fn apply_live_preferences_patch(app: &mut App, patch: LivePreferencesPatch) {
    if patch.is_empty() {
        return;
    }
    app.live.preference_saver.save(patch);
    apply_shown_preferences(app);
    while let Some(pending) = app.live.preference_saver.take_next() {
        let patch_obj = pending.patch.to_fields().to_object();
        let value = Value::Object(patch_obj);
        let result = app.services.settings.set(&value).map_err(|error| error.to_string()).map(|_| {
            app.reload_settings();
            app.broadcast_notification(crate::shell_wiring::SETTINGS_CHANGED_CHANNEL, &value);
            app.services.remote.recheck_live_voice();
            let prefs = app.live.preferences();
            fields_from_preferences(&prefs)
        });
        if let Err(ref error) = result {
            app.toast_error_now(error, None);
        }
        app.live.preference_saver.finish(pending.generation, result);
        apply_shown_preferences(app);
    }
    app.sync();
}

fn apply_shown_preferences(app: &mut App) {
    let prefs = aiden_feature_live::live_preferences::live_ribbon_preferences(app.live.preference_saver.shown());
    app.live.ribbon.voice = prefs.voice.clone();
    app.live.ribbon.speed = prefs.speed;
    app.live.ribbon.accent_colors = matches!(prefs.ribbon_colors, AidenLiveRibbonColors::Accent);
    app.live.settings_page.voice_and_look.voice = prefs.voice;
    app.live.settings_page.voice_and_look.speed = prefs.speed;
    app.live.settings_page.voice_and_look.ribbon_colors = prefs.ribbon_colors;
    app.live.controller.set_playback_speed(prefs.speed);
}

fn run_dock_effect(app: &mut App, effect: LiveDockEffect) {
    match effect {
        LiveDockEffect::None | LiveDockEffect::FocusEnd => {}
        LiveDockEffect::Stop => {
            let controller = app.live.controller.clone();
            spawn_with_wake(app.live.wake.clone())(Box::pin(async move {
                controller.stop().await;
            }));
            app.live.app_control.reset();
        }
        LiveDockEffect::OpenSettings(section) => {
            let target = match section {
                "geminiLive" => SettingsSection::GeminiLive,
                "computerUse" => SettingsSection::ComputerUse,
                _ => SettingsSection::Providers,
            };
            app.navigate(Route::Settings { section: Some(target.id().to_owned()) });
        }
        LiveDockEffect::Setup | LiveDockEffect::Start => {
            let controller_for_setup = app.live.controller.clone();
            let controller_for_start = app.live.controller.clone();
            let wake = app.live.wake.clone();
            let work = LiveDock::run_handoff(
                effect,
                &app.live.launcher,
                &app.live.start_gate,
                move || {
                    spawn_with_wake(wake.clone())(Box::pin(async move {
                        controller_for_setup.set_setup_open(true).await;
                    }));
                },
                move || {
                    Box::pin(async move {
                        controller_for_start.start().await;
                    })
                },
            );
            // Release any active dictation immediately so `handoff.await` resolves cleanly.
            drain_dictation_handoffs(app);
            if let Some(future) = work {
                spawn_with_wake(app.live.wake.clone())(future);
            }
        }
    }
    app.services.wake.wake();
}

/// `App::poll` hook: app-control commands and ports, the composer swap-delay timer, ribbon and
/// settings state from the controller, and pending "open Settings" requests from a deferred press.
pub fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let _runtime = live_runtime().map(tokio::runtime::Runtime::enter);
    let mut changed = app_control::poll(app, tx);
    changed |= chat::poll(app);
    changed |= app.live.activity_changed.swap(false, Ordering::SeqCst);
    drain_dictation_handoffs(app);

    // Drain ribbon preference patches through the shared `LivePreferenceSaver`.
    let pref_patches: Vec<LivePreferencesPatch> = locked(&app.live.pending_preference_patches).drain(..).collect();
    for patch in pref_patches {
        apply_live_preferences_patch(app, patch);
        changed = true;
    }
    // Persist any ribbon drag offset change under `live_ribbon_offset_key("main")`.
    let pending_offset = locked(&app.live.pending_ribbon_offset).take();
    if let Some(offset) = pending_offset {
        persist_ribbon_offset(app, offset);
        changed = true;
    }

    check_google(app);
    let now_ms = app.now().max(0) as u64;
    let view = app.live.controller.view();
    if view.active && view.microphone_active && !app.live.setup_completed.swap(true, Ordering::SeqCst) {
        // The first successful session marks setup complete, as the dock persists it.
        app.live.controller.mark_setup_completed();
        crate::ui_state::persist(app, SETUP_COMPLETE_KEY, "true");
    }
    app.live.voice_ending.set_active(view.active);

    let dock_input = dock_input_for(app, &view);
    {
        let pending = Arc::clone(&app.live.pending_dock_launch);
        let wake = app.live.wake.clone();
        dock_input.publish(
            &app.live.launcher,
            Arc::new(move || {
                pending.store(true, Ordering::SeqCst);
                wake.wake();
            }),
        );
    }
    app.live.dock.sync(&dock_input);
    if app.live.pending_dock_launch.swap(false, Ordering::SeqCst) {
        let effect = app.live.dock.handle_shortcut(&dock_input, tx);
        run_dock_effect(app, effect);
        changed = true;
    }

    let draft_empty = app.composer.edit.text.trim().is_empty()
        && app.composer.attachments.is_empty()
        && app.composer.mentions.is_empty()
        && app.composer.grabbed_elements.is_empty();
    let running = app.open_chat_busy();
    let dictating = app.dictation.composer_recording() || app.composer_dictation.is_textbox_readonly();
    let enabled = app.live.enabled_ui;
    let button_visible = app.live.button_visible_ui;
    // Live can only use an ordinary chat, so a Bot's or another computer's keeps Send.
    let live_offered = enabled && button_visible && app.live.gemini_live && app.live.chat.reachable();
    let session_on = view.active || view.busy || view.state == "closing";
    // `composerPrimaryAction`: Live is offered before it is set up, so the button can open setup.
    let wanted_live = draft_empty && live_offered && !session_on && !running && !dictating;
    let wanted = if wanted_live { SlotAction::Live } else { SlotAction::Send };
    if app.live.slot_swap.update(wanted, now_ms) {
        tx.wake_after(Duration::from_millis(LIVE_SWAP_DELAY_MS));
    }
    if app.live.slot_swap.fire_timer(now_ms) {
        changed = true;
    }
    let prev_slot = ComposerSlotView::from_state(&app.live.composer, Some(&app.live.slot_swap));
    let mut composer = app.live.composer;
    composer.draft_empty = draft_empty;
    composer.live_offered = live_offered;
    composer.can_use = !view.busy;
    composer.session_on = session_on;
    composer.running = running;
    composer.dictating = dictating;
    composer.needs_setup = !app.live.setup_completed.load(Ordering::SeqCst);
    composer.now_ms = now_ms;
    composer.live_shown_at = app.live.slot_swap.shown_at;
    app.live.live_wanted = wanted_live;
    let next_slot = ComposerSlotView::from_state(&composer, Some(&app.live.slot_swap));
    if prev_slot != next_slot
        || app.live.composer.needs_setup != composer.needs_setup
        || app.live.composer.session_on != composer.session_on
    {
        changed = true;
    }
    app.live.composer = composer;

    let mark = assistant_live_mark_state(&view);
    let output_level = if mark == LiveRibbonMark::Speaking { app.live.controller.output_level() } else { 0.0 };
    let mut ribbon = app.live.ribbon.clone();
    ribbon.listening = view.active;
    ribbon.mark_state = mark;
    ribbon.muted = view.microphone_muted;
    ribbon.busy = view.busy || view.state == "closing";
    ribbon.connecting = matches!(view.state.as_str(), "connecting" | "resuming");
    ribbon.error = view.error.clone();
    ribbon.screen_source = view.screen_source_label.clone();
    ribbon.mic_level = view.microphone_level;
    ribbon.output_level = output_level;
    ribbon.reduce_motion = app.applied.reduce_motion;
    ribbon.hidden = false;
    ribbon.set_captions(&view.captions);
    app.live.ribbon = ribbon;
    if app.live.ribbon_visible() {
        app.live.ribbon_mounted = true;
        // The setup dialog's mark moves with the microphone too.
        let whole_window = app.live.surfaces().setup;
        changed |= if whole_window { app.live.ribbon.animate_wave(tx) } else { app.live.ribbon.step_wave(tx) };
    } else if app.live.ribbon_mounted {
        app.live.ribbon_mounted = false;
        app.live.ribbon.unmount();
        changed = true;
    }

    // Keep Settings → Voice & Speech → Aiden Live page state synced with live controller + computer use.
    sync_settings_page_state(app, &view);
    // The wave follows the level by itself; anything else Live shows is drawn with the window.
    let shown = AssistantLiveView { microphone_level: 0.0, ..view };
    if app.live.shown_view.as_ref() != Some(&shown) {
        app.live.shown_view = Some(shown);
        changed = true;
    }

    // A deferred press that needs Settings navigates there.
    let pending = locked(&app.live.pending_open_settings).take();
    if let Some(section) = pending {
        let target = match section.as_str() {
            "geminiLive" => SettingsSection::GeminiLive,
            "computerUse" => SettingsSection::ComputerUse,
            _ => SettingsSection::Providers,
        };
        app.navigate(Route::Settings { section: Some(target.id().to_owned()) });
        changed = true;
    }
    changed
}

fn sync_settings_page_state(app: &mut App, view: &AssistantLiveView) {
    let caps = app.settings_capabilities();
    let cu_status = app.services.computer_use.status_snapshot();
    let computer_use_checking = cu_status.is_none();
    let cu_status = cu_status.and_then(Result::ok);
    let scheduled_tasks_on =
        app.live.saved_settings().get("scheduledTasksEnabled").and_then(Value::as_bool) != Some(false);
    let shortcut_active = app.bindings().get(aiden_keymap::CommandId::AssistantOpen).is_some();
    let page = &mut app.live.settings_page;
    page.enabled = app.live.enabled_ui;
    page.button_visible = app.live.button_visible_ui;
    page.computer_use_supported = caps.computer_use;
    page.gemini_live_supported = app.live.gemini_live;
    page.linux_microphone = app.live.platform == aiden_core::Platform::Linux;
    page.live_loaded = view.availability_checked;
    page.live_available = view.available;
    page.live_reason = view.availability_detail.clone();
    page.live_model = view.model.clone();
    page.microphone = Some(view.microphone_permission.as_str().to_owned());
    page.computer_use_ready = cu_status.as_ref().is_some_and(|s| s.ready);
    page.computer_use_checking = computer_use_checking;
    page.computer_use_detail = cu_status.as_ref().map(|s| s.detail.clone()).unwrap_or_default();
    page.scheduled_tasks_on = scheduled_tasks_on;
    page.shortcut_active = shortcut_active;
    page.chat_access.checked = app.live.settings.chat_access;
    page.voice_approvals.enabled = app.live.settings.voice_approvals;
    page.voice_approvals.phrases_open = app.live.phrases_open;
    page.app_control = app.live.settings.app_control;
}

/// Takes over what `settings.json` holds now; `App::reload_settings` calls it after every change.
pub fn sync_settings(app: &mut App) {
    // A file that cannot be read keeps the settings Live has: defaults would turn it back on.
    let Ok(raw) = app.services.settings.get_raw() else { return };
    if raw != app.live.saved_settings() {
        app.live.sync_settings(raw);
    }
}

/// What decides whether Live can start: the Google provider's key and its models.
#[derive(Clone, Debug, PartialEq)]
struct GoogleProvider {
    has_key: bool,
    models: usize,
}

/// Checks again when the Google key or its models change, here and for a paired phone's Live voice.
fn check_google(app: &mut App) {
    let now = app
        .providers
        .list
        .iter()
        .find(|provider| provider.id == "google")
        .map(|provider| GoogleProvider { has_key: provider.has_key, models: provider.models.len() });
    if app.live.google == now {
        return;
    }
    if app.live.google.is_some() || now.is_none() {
        app.live.controller.refresh_availability();
        app.services.remote.recheck_live_voice();
    }
    app.live.google = now;
}

/// `navigationBlockedReason`: an unsaved file in the editor holds the window where it is.
fn navigation_blocked(app: &App) -> bool {
    app.environment_ui.file_dirty
}

/// The chat access notice's Settings button. Returns whether `action` was that button.
pub fn toast_action(app: &mut App, action: &str) -> bool {
    chat::toast_action(app, action)
}

/// Hears the user's own presses and keys in the window, so Live lets go the moment they act
/// (`LiveAppControlLayer`'s capture listeners). Live consumes nothing. The keys Live sends to the
/// control it is using are counted as they go out (`live_keys`), so they never read as the user.
pub fn hear_user_input(app: &App, root: El) -> El {
    let root = root
        .on_any_press(|app: &mut App, _button, _at, _tx| {
            let answers_confirmation = std::mem::take(&mut app.live.answering);
            user_input(app, "pointerdown", None, answers_confirmation);
        })
        .on_key_preview(|app: &mut App, key, tx| {
            if app.live.live_keys > 0 {
                app.live.live_keys -= 1;
            } else {
                let answers_confirmation =
                    tx.focus_within("live-ribbon-confirm-yes") || tx.focus_within("live-ribbon-confirm-no");
                user_key(app, key, answers_confirmation);
            }
            // An element has one key preview, so the window's area keys (F6) are heard here too.
            crate::commands::area_key(app, key, tx)
        });
    // Rune skips a frame that would look the same, and Live reads a frame as it is drawn. This one
    // point of near-clear paint changes with every look, so a still window draws for it.
    match app.live.app_control_bridge.frame() {
        0 => root,
        frame => {
            let alpha = if frame % 2 == 0 { 0.004 } else { 0.008 };
            root.child(
                el().key("live-look-frame")
                    .pin(Some(0.0), Some(0.0), None, None)
                    .size(1.0, 1.0)
                    .fill(rune::Color::WHITE.alpha(alpha))
                    .inert(),
            )
        }
    }
}

/// A key the window heard with nothing focused.
pub fn user_key(app: &mut App, key: &rune::KeyEvent, answers_confirmation: bool) {
    let name = match &key.key {
        rune::Key::Modifier { pressed: false, .. } => return,
        // Holding a modifier moves nothing by itself; the DOM names them, and one name is enough.
        rune::Key::Modifier { .. } => "Shift",
        rune::Key::Tab => "Tab",
        rune::Key::Escape => "Escape",
        _ => "",
    };
    user_input(app, "keydown", Some(name.to_owned()), answers_confirmation);
}

fn user_input(app: &mut App, event_type: &str, key: Option<String>, answers_confirmation: bool) {
    let _runtime = live_runtime().map(tokio::runtime::Runtime::enter);
    app.live.user_input(LiveAppControlInputEvent {
        event_type: event_type.to_owned(),
        is_trusted: true,
        key,
        answers_confirmation,
    });
}

// ---------------------------------------------------------------------------------------------
// Views: composer Live button, ribbon, corner pill, outline, setup dialog, screen picker,
// Settings → Aiden Live.

/// The composer in its shrinking host. The Live button is part of the composer itself
/// (`ComposerHost::live_send_slot`).
pub fn composer_with_primary(_app: &App, composer: El, _p: &Pal, _t: &Type) -> El {
    el().key("composer-live-host").w_full().shrink().min_h(0.0).child(composer)
}

/// The Aiden Live button for the composer's Send slot, while Live holds it.
pub(crate) fn composer_slot_button(app: &App, p: &Pal, t: &Type) -> Option<El> {
    app.live.live_button_visible().then(|| {
        composer_live_button(&app.live.composer, |app: &mut App, tx: &mut Tx| on_composer_live_press(app, tx), p, t)
    })
}

/// Triggers Live from the `assistant.open` shortcut via `LiveDock::handle_shortcut` + `run_handoff`.
pub fn trigger_from_shortcut(app: &mut App, tx: &mut Tx) {
    let view = app.live.controller.view();
    let input = dock_input_for(app, &view);
    let effect = app.live.dock.handle_shortcut(&input, tx);
    run_dock_effect(app, effect);
}

fn on_composer_live_press(app: &mut App, tx: &mut Tx) {
    let now_ms = app.now().max(0) as u64;
    if !app.live.slot_swap.press_live(now_ms, &app.live.launcher) {
        return;
    }
    if app.live.pending_dock_launch.swap(false, Ordering::SeqCst) {
        let view = app.live.controller.view();
        let input = dock_input_for(app, &view);
        let effect = app.live.dock.handle_shortcut(&input, tx);
        run_dock_effect(app, effect);
    }
}

fn start_live_from_setup(app: &mut App) {
    let controller = app.live.controller.clone();
    let work = app.live.start_gate.start_after_handoff(&app.live.launcher, move || {
        Box::pin(async move {
            controller.start().await;
        })
    });
    drain_dictation_handoffs(app);
    if let Some(future) = work {
        spawn_with_wake(app.live.wake.clone())(future);
    }
    app.services.wake.wake();
}

fn on_setup_action(app: &mut App, action: LiveSetupAction, _tx: &mut Tx) {
    let controller = app.live.controller.clone();
    let wake = app.live.wake.clone();
    match action {
        LiveSetupAction::Close => {
            app.live.setup_privacy_open = false;
            spawn_with_wake(wake)(Box::pin(async move { controller.set_setup_open(false).await }));
        }
        LiveSetupAction::Start => start_live_from_setup(app),
        LiveSetupAction::OpenSettings(section) => {
            let target = match section {
                "computerUse" => SettingsSection::ComputerUse,
                "scheduledTasks" => SettingsSection::ScheduledTasks,
                _ => SettingsSection::Providers,
            };
            app.live.setup_privacy_open = false;
            spawn_with_wake(wake)(Box::pin(async move { controller.set_setup_open(false).await }));
            app.navigate(Route::Settings { section: Some(target.id().to_owned()) });
        }
        LiveSetupAction::RequestMicrophone => {
            spawn_with_wake(wake)(Box::pin(async move {
                controller.request_microphone_permission().await;
            }));
        }
        LiveSetupAction::ChooseScreen => {
            spawn_with_wake(wake)(Box::pin(async move { controller.choose_screen_source().await }));
        }
        LiveSetupAction::ReleaseScreen => controller.release_screen(),
        LiveSetupAction::PrepareComputerUse => {
            spawn_with_wake(wake)(Box::pin(async move { controller.prepare_computer_use().await }));
        }
        LiveSetupAction::Privacy(open) => app.live.setup_privacy_open = open,
    }
    app.services.wake.wake();
}

/// A Live surface that keeps clear of the composer (the ribbon or the corner pill) is on screen.
pub fn shows_over_composer(app: &App) -> bool {
    app.live.ribbon_visible() || app.live.corner_pill_visible()
}

/// Overlays mounted at the window root: ribbon, corner pill, outline, setup dialog, screen picker.
/// `composer` is the box the chat composer was laid out in (`measureChatComposer`), if one shows.
pub fn overlays(app: &App, composer: Option<[f32; 4]>, p: &Pal, t: &Type) -> Vec<El> {
    let view = app.live.controller.view();
    let viewport = App::viewport(app);
    let composer = composer.filter(|[_, _, width, height]| *width > 0.0 && *height > 0.0).map(|[x, y, width, _]| {
        LiveCornerComposer { left: f64::from(x), right: f64::from(x + width), top: f64::from(y) }
    });
    let activity = locked(&app.live.activity).get().cloned();
    let mark = assistant_live_mark_state(&view);
    let surfaces = app.live.surfaces();
    let mark_look =
        LiveMarkLook { size: 56.0, reduce_motion: app.applied.reduce_motion, time: (app.now().max(0) as f64) / 1000.0 };
    let mut out = Vec::new();

    if surfaces.ribbon {
        let view_state = LiveRibbonView { state: app.live.ribbon.clone(), activity: activity.clone() };
        out.push(
            live_ribbon_layer(
                &view_state,
                viewport,
                composer,
                |app: &mut App, action| app.live.on_ribbon_action(action),
                p,
                t,
            )
            .paint_order(70),
        );
    }

    if surfaces.pill {
        let dock_right = f64::from(viewport.0) - 16.0;
        let dock_left = (dock_right - 120.0).max(0.0);
        let clearance = live_corner_clearance(
            composer,
            LiveCornerDock { left: dock_left, right: dock_right, height: 32.0 },
            LiveCornerContainer { top: 0.0, bottom: f64::from(viewport.1) },
            None,
        );
        let bottom = (clearance.max(16.0)) as f32;
        let pill = LiveCornerPill {
            mark,
            closing: view.state == "closing",
            active: view.active,
            stop_revealed: app.live.dock.stop_arm.is_armed(),
            setup_completed: app.live.setup_completed.load(Ordering::SeqCst),
            setup_open: view.setup_open,
            level: view.microphone_level,
            reduce_motion: app.applied.reduce_motion,
            time: (app.now().max(0) as f64) / 1000.0,
        };
        let mut dock = col()
            .key("live-corner-dock")
            .pin(None, None, Some(16.0), Some(bottom))
            .paint_order(68)
            .items_end()
            .gap(8.0);
        if surfaces.hud {
            let stop = |app: &mut App, _: &mut Tx| run_dock_effect(app, LiveDockEffect::Stop);
            let follow = &app.live.transcript_follow;
            dock = dock.child(assistant_live_hud(&view, mark, follow, viewport.0, mark_look, stop, p, t));
        }
        out.push(
            dock.child(live_corner_pill(&pill, |app: &mut App, tx: &mut Tx| trigger_from_shortcut(app, tx), p, t))
                .child(live_dock_status_view(&view)),
        );
    }

    if surfaces.setup {
        let look = LiveSetupLook {
            viewport,
            opener: "composer-live-button",
            privacy_open: app.live.setup_privacy_open,
            mark: mark_look,
        };
        let motion = aiden_ui::Motion::new(app.applied.reduce_motion);
        out.push(assistant_live_setup_dialog(&view, look, on_setup_action, &motion, p, t));
    }

    if let Some(sources) = &view.screen_source_choices {
        let mapped: Vec<aiden_feature_live::live_screen_source_picker::LiveScreenSource> = sources
            .iter()
            .map(|source| aiden_feature_live::live_screen_source_picker::LiveScreenSource {
                id: source.id.clone(),
                name: source.name.clone(),
                thumbnail: source.thumbnail.clone(),
            })
            .collect();
        if let Some(picker) = live_screen_source_picker(
            &mapped,
            |app: &mut App, action: LiveScreenSourceAction| {
                let id = match action {
                    LiveScreenSourceAction::Choose(id) => Some(id),
                    LiveScreenSourceAction::Cancel => None,
                };
                app.live.controller.pick_screen_source(id);
                app.services.wake.wake();
            },
            p,
            t,
        ) {
            // The setup dialog stays open under this one, so it must be a modal of its own.
            let mut state = DialogState::new();
            state.open = true;
            let motion = aiden_ui::Motion::new(app.applied.reduce_motion);
            out.push(
                dialog(
                    DialogFrame {
                        key: "live-picker-dialog",
                        title: "Choose what to share",
                        description: Some("Aiden sees one frame a second, only while Live runs."),
                        size: DialogSize::Large,
                        layer: DialogLayer::Modal,
                        viewport,
                    },
                    &state,
                    picker,
                    None,
                    |app: &mut App, _: &mut Tx| {
                        app.live.controller.pick_screen_source(None);
                        app.services.wake.wake();
                    },
                    &motion,
                    p,
                    t,
                )
                .paint_order(73),
            );
        }
    }

    if app.live.app_control.get().acting {
        out.push(
            live_outline(app.live.ribbon.ribbon_colors(), viewport, app.applied.reduce_motion, false, p)
                .paint_order(90),
        );
    }

    out
}

/// Settings → Voice & Speech page; the Aiden Live tab is served from here.
pub fn voice_speech_page_with_live(app: &App, section: SettingsSection, look: &aiden_feature_settings::Look) -> El {
    if section == SettingsSection::GeminiLive {
        return aiden_live_settings_page(app, look);
    }
    crate::hosts::voice::voice_speech_page(app, section, look)
}

/// The Aiden Live page (`gemini-live-settings.tsx`), rendered via `aiden_feature_live::settings::aiden_live_settings_page`.
pub fn aiden_live_settings_page(app: &App, look: &aiden_feature_settings::Look) -> El {
    feature_live_settings_page::<App>(
        &app.live.settings_page,
        |app: &mut App| &mut app.live.settings_page,
        on_live_settings_action,
        &look.m,
        &look.p,
        &look.t,
    )
}

fn on_live_settings_action(app: &mut App, action: AidenLiveSettingsAction) {
    match action {
        AidenLiveSettingsAction::SetEnabled(enabled) => {
            if let Err(error) = persist_setting(app, "aidenLiveEnabled", Value::from(enabled)) {
                app.toast_error_now(&error, None);
            }
        }
        AidenLiveSettingsAction::SetButtonVisible(visible) => {
            if let Err(error) = persist_setting(app, "aidenLiveButtonVisible", Value::from(visible)) {
                app.toast_error_now(&error, None);
            }
        }
        AidenLiveSettingsAction::Navigate(section) => {
            let target = match section.as_str() {
                "computerUse" => SettingsSection::ComputerUse,
                "scheduledTasks" => SettingsSection::ScheduledTasks,
                "shortcut" => SettingsSection::Shortcut,
                "geminiLive" => SettingsSection::GeminiLive,
                _ => SettingsSection::Providers,
            };
            app.navigate(Route::Settings { section: Some(target.id().to_owned()) });
        }
        AidenLiveSettingsAction::RequestMicrophone => {
            let controller = app.live.controller.clone();
            spawn_detached(async move {
                controller.request_microphone_permission().await;
            });
            app.services.wake.wake();
        }
        AidenLiveSettingsAction::Preferences(patch) => {
            apply_live_preferences_patch(app, patch);
        }
        AidenLiveSettingsAction::SetChatAccess(enabled) => {
            if let Err(error) = persist_setting(app, "aidenLiveChatAccess", Value::from(enabled)) {
                app.toast_error_now(&error, None);
            }
        }
        AidenLiveSettingsAction::SetVoiceApprovals(enabled) => {
            if let Err(error) = persist_setting(app, "aidenLiveVoiceApprovals", Value::from(enabled)) {
                app.toast_error_now(&error, None);
            }
        }
        AidenLiveSettingsAction::TogglePhrases => {
            app.live.phrases_open = !app.live.phrases_open;
            app.live.voice_approval_ui.phrases_open = app.live.phrases_open;
            app.live.settings_page.voice_approvals.phrases_open = app.live.phrases_open;
        }
        AidenLiveSettingsAction::SetAppControl(enabled) => {
            app.live.app_control_ui = enabled;
            if let Err(error) = persist_setting(app, "aidenLiveAppControl", Value::from(enabled)) {
                app.toast_error_now(&error, None);
            }
        }
        AidenLiveSettingsAction::RefreshAudio => {
            app.live.settings_page.audio.error = None;
            app.live.settings_page.audio.testing = false;
        }
        AidenLiveSettingsAction::TestSpeaker => {
            let dir = app.paths.user_data.clone();
            spawn_detached(async move {
                play_live_cue(&dir, LiveConnectionCue::Connected);
            });
            app.live.settings_page.audio.error = None;
        }
        AidenLiveSettingsAction::SetAudioDevices(devices) => {
            // `saveLiveAudioDevices`: a choice for this computer, kept beside the window's layout.
            let value = aiden_json::json!({ "input": devices.input.clone(), "output": devices.output.clone() });
            crate::ui_state::persist(
                app,
                aiden_voice::sounds::LIVE_AUDIO_DEVICES_STORAGE_KEY,
                &aiden_json::to_string(&value),
            );
            app.live.settings_page.audio.value = devices;
        }
    }
}
