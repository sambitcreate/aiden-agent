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
mod media;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_feature_live::composer_live_button::{LiveLaunchState, composer_live_button, press_composer_live};
use aiden_feature_live::live_ribbon::{LiveRibbonAction, LiveRibbonState, LiveRibbonView, live_ribbon};
use aiden_feature_live::live_screen_source_picker::{LiveScreenSourceAction, live_screen_source_picker};
use aiden_feature_live::settings::{
    AidenLiveSettings, LiveChatAccessSettings, LiveVoiceApprovalSettings, live_chat_access_settings_view,
    live_voice_approval_settings_view,
};
use aiden_feature_settings::SettingsHost;
use aiden_json::{Object, Value};
use aiden_live::aiden_live_settings::{AidenLivePreferences, aiden_live_preferences};
use aiden_live::assistant_live_controller::{
    AssistantLiveApi, AssistantLiveController, AssistantLiveDependencies, AssistantLiveError, AssistantLiveEvent,
    AssistantLiveSnapshot, CaptureContextPort, ComputerUsePort, DisplayFrameSourcePort, LiveConnectionCue,
    LiveDisplaySources, MicrophoneStreamPort, PcmPlayerHandle, PcmPlayerPort, PlaybackContextPort, WorkletPort,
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
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, row, text};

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
                if let Some(listener) = locked(&flag).take() {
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
        let set_up =
            crate::ui_state::load_from(user_data).get(SETUP_COMPLETE_KEY).and_then(Value::as_str) == Some("true");
        let setup_completed = Arc::new(AtomicBool::new(set_up));
        let pending_open_settings = Arc::new(Mutex::new(None));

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
        // Listens for as long as the window lives; the setting decides whether it answers.
        drop(voice_approvals.start());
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
            ribbon: LiveRibbonState {
                voice: preferences.voice.clone(),
                speed: preferences.speed,
                ..Default::default()
            },
            composer: LiveLaunchState {
                draft_empty: true,
                live_offered: gemini_live,
                can_use: true,
                ..Default::default()
            },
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
        self.ribbon.voice = preferences.voice;
        self.ribbon.speed = preferences.speed;
        self.ribbon.accent_colors =
            matches!(preferences.ribbon_colors, aiden_live::aiden_live_settings::AidenLiveRibbonColors::Accent);
        self.voice_approvals.set_enabled(self.settings.voice_approvals);
        self.chat_access_ui.checked = preferences.chat_access;
        self.voice_approval_ui.enabled = preferences.voice_approvals;
        self.voice_approval_ui.phrases_open = self.phrases_open;
        self.app_control_ui = preferences.app_control;
        self.enabled_ui = raw.get("aidenLiveEnabled").and_then(Value::as_bool) != Some(false);
        self.button_visible_ui = raw.get("aidenLiveButtonVisible").and_then(Value::as_bool) != Some(false);
        self.settings.disabled = false;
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
        self.composer.primary_action() == "live"
    }

    /// The floating ribbon should show.
    pub fn ribbon_visible(&self) -> bool {
        let view = self.controller.view();
        view.active || view.busy || view.error.is_some()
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
        prepare_computer_use: None,
    }));
    let api: Arc<dyn AssistantLiveApi> = Arc::new(ServiceApi {
        service: Arc::clone(&service),
        owner: Arc::clone(owner),
        ids: env.ids.clone(),
        wake: wake.clone(),
        screen_enabled,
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

/// `App::poll` hook: app-control commands and ports, the composer swap-delay timer, ribbon and
/// settings state from the controller, and pending "open Settings" requests from a deferred press.
pub fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let _runtime = live_runtime().map(tokio::runtime::Runtime::enter);
    let mut changed = app_control::poll(app, tx);
    changed |= chat::poll(app);
    changed |= app.live.activity_changed.swap(false, Ordering::SeqCst);
    check_google(app);
    let now_ms = app.now().max(0) as u64;
    let view = app.live.controller.view();
    if view.active && view.microphone_active && !app.live.setup_completed.swap(true, Ordering::SeqCst) {
        // The first successful session marks setup complete, as the dock persists it.
        app.live.controller.mark_setup_completed();
        crate::ui_state::persist(app, SETUP_COMPLETE_KEY, "true");
    }
    app.live.voice_ending.set_active(view.active);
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
    let session_on = view.active || view.busy;
    let wanted_live = draft_empty && live_offered && !session_on && !running && !dictating && view.available;
    let mut composer = app.live.composer;
    if wanted_live {
        if !app.live.live_wanted || composer.live_shown_at == 0 {
            composer.live_shown_at = now_ms;
            tx.wake_after(Duration::from_millis(aiden_feature_live::composer_live_button::LIVE_SWAP_DELAY_MS));
        }
        app.live.live_wanted = true;
    } else {
        if app.live.live_wanted {
            composer.live_shown_at = 0;
        }
        app.live.live_wanted = false;
    }
    composer.draft_empty = draft_empty;
    composer.live_offered = live_offered;
    composer.can_use = view.available && !view.busy;
    composer.session_on = session_on;
    composer.running = running;
    composer.dictating = dictating;
    composer.needs_setup = !app.live.setup_completed.load(Ordering::SeqCst);
    composer.now_ms = now_ms;
    if app.live.composer.primary_action() != composer.primary_action()
        || app.live.composer.needs_setup != composer.needs_setup
        || app.live.composer.session_on != composer.session_on
    {
        changed = true;
    }
    app.live.composer = composer;

    let mut ribbon = app.live.ribbon.clone();
    let previous = (
        ribbon.listening,
        ribbon.muted,
        ribbon.busy,
        ribbon.error.clone(),
        ribbon.user_caption.clone(),
        ribbon.live_caption.clone(),
    );
    ribbon.listening = view.active;
    ribbon.muted = view.microphone_muted;
    ribbon.busy = view.busy || view.state == "closing";
    ribbon.connecting = view.busy && !view.active;
    ribbon.error = view.error.clone();
    ribbon.screen_source = view.screen_source_label.clone();
    let last_caption = view.captions.last().cloned();
    match last_caption {
        Some(caption) => match caption.direction {
            aiden_live::assistant_live_controller::LiveCaptionDirection::Input => {
                ribbon.user_caption = Some(caption.text);
            }
            aiden_live::assistant_live_controller::LiveCaptionDirection::Output => {
                ribbon.live_caption = Some(caption.text);
            }
        },
        None => {
            ribbon.user_caption = None;
            ribbon.live_caption = None;
        }
    }
    if previous
        != (
            ribbon.listening,
            ribbon.muted,
            ribbon.busy,
            ribbon.error.clone(),
            ribbon.user_caption.clone(),
            ribbon.live_caption.clone(),
        )
    {
        changed = true;
    }
    app.live.ribbon = ribbon;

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
/// (`LiveAppControlLayer`'s capture listeners). Nothing is consumed. Aiden never makes input events
/// itself, so every one heard here is the user's.
pub fn hear_user_input(root: El) -> El {
    root.on_any_press(|app: &mut App, _button, _at, _tx| {
        let answers_confirmation = std::mem::take(&mut app.live.answering);
        user_input(app, "pointerdown", None, answers_confirmation);
    })
    .on_key_preview(|app: &mut App, key, tx| {
        let answers_confirmation =
            tx.focus_within("live-ribbon-confirm-yes") || tx.focus_within("live-ribbon-confirm-no");
        user_key(app, key, answers_confirmation);
        false
    })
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
// Views: composer Live button, ribbon, setup dialog, screen picker, Settings → Aiden Live.

/// Wraps the composer so its primary slot shows Live in Send's place (pinned to the exact
/// 28×28 Send slot at the composer's bottom-right; the disabled Send underneath is covered).
pub fn composer_with_primary(app: &App, composer: El, p: &Pal, t: &Type) -> El {
    let mut host = el().key("composer-live-host").w_full().child(composer);
    if app.live.live_button_visible() {
        let button = composer_live_button(
            &app.live.composer,
            |app: &mut App, tx: &mut Tx| on_composer_live_press(app, tx),
            p,
            t,
        );
        host = host.child(button.pin(None, None, Some(10.0), Some(10.0)).paint_order(60));
    }
    host
}

/// Triggers the composer Live button from the `assistant.open` shortcut.
pub fn trigger_from_shortcut(app: &mut App, tx: &mut Tx) {
    on_composer_live_press(app, tx);
}

fn on_composer_live_press(app: &mut App, _tx: &mut Tx) {
    if !press_composer_live(app.live.composer.live_shown_at, app.now().max(0) as u64) {
        return;
    }
    release_dictation(app);
    app.live.controller.request_open();
    app.services.wake.wake();
}

/// Dictation lets go of the microphone before Live takes it.
fn release_dictation(app: &mut App) {
    if app.dictation.composer_recording() {
        crate::dictation::toggle_composer(app);
    } else if app.dictation.pill_visible() {
        crate::dictation::cancel(app);
    }
}

/// Overlays mounted at the window root: ribbon, setup dialog, screen source picker.
pub fn overlays(app: &App, p: &Pal, t: &Type) -> Vec<El> {
    let view = app.live.controller.view();
    let mut out = Vec::new();
    if app.live.ribbon_visible() {
        let activity = locked(&app.live.activity).get().cloned();
        let ribbon_state = app.live.ribbon.clone();
        let view_state = LiveRibbonView { state: ribbon_state, activity };
        let ribbon = live_ribbon(&view_state, |app: &mut App, action| app.live.on_ribbon_action(action), p, t);
        out.push(
            el().key("live-ribbon-overlay").pin(None, None, Some(16.0), Some(128.0)).paint_order(70).child(ribbon),
        );
    }
    if view.setup_open && !view.active {
        let detail = view.availability_detail.clone();
        let mic_detail = view.microphone_permission_detail.clone();
        let panel = col()
            .key("live-setup-dialog")
            .role("dialog")
            .label("Set up Aiden Live")
            .w(440.0)
            .gap(10.0)
            .padding(18.0)
            .radius(16.0)
            .fill(p.popover)
            .child(text("Set up Aiden Live").role("heading").level(2).font(t.large_strong).color(p.text))
            .child(text(detail).font(t.small).color(p.text2).wrap())
            .child(text(mic_detail).font(t.small).color(p.text2).wrap())
            .child({
                let mut actions = row().gap(8.0);
                if view.screen_share_available {
                    actions = actions.child(
                        Button::new("live-setup-choose-screen", "Choose Screen…")
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .on_press(|app: &mut App, _| {
                                let controller = app.live.controller.clone();
                                spawn_detached(async move {
                                    controller.choose_screen_source().await;
                                });
                                app.services.wake.wake();
                            })
                            .build(p, t),
                    );
                }
                actions.child(
                    Button::new("live-setup-start", "Start Live")
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .on_press(|app: &mut App, _| {
                            release_dictation(app);
                            let controller = app.live.controller.clone();
                            spawn_detached(async move {
                                controller.start().await;
                            });
                            app.services.wake.wake();
                        })
                        .build(p, t),
                )
            })
            .child(
                Button::new("live-setup-cancel", "Cancel")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(|app: &mut App, _| {
                        let controller = app.live.controller.clone();
                        spawn_detached(async move {
                            controller.set_setup_open(false).await;
                        });
                        app.services.wake.wake();
                    })
                    .build(p, t),
            );
        out.push(
            el().key("live-setup-layer")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .paint_order(72)
                .items_center()
                .justify_center()
                .child(panel),
        );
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
            let panel = col()
                .key("live-picker-dialog")
                .role("dialog")
                .label("Choose what to share")
                .w(440.0)
                .gap(8.0)
                .padding(18.0)
                .radius(16.0)
                .fill(p.popover)
                .child(text("Choose what to share").role("heading").level(2).font(t.large_strong).color(p.text))
                .child(text("Aiden sees one frame a second, only while Live runs.").font(t.small).color(p.text2))
                .child(picker);
            out.push(
                el().key("live-picker-layer")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .paint_order(72)
                    .items_center()
                    .justify_center()
                    .child(panel),
            );
        }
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

/// The Aiden Live page (`gemini-live-settings.tsx`, live-chat-access-settings, voice approvals,
/// live app control).
pub fn aiden_live_settings_page(app: &App, look: &aiden_feature_settings::Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let saved = app.live.saved_settings();
    let enabled = saved.get("aidenLiveEnabled").and_then(Value::as_bool) != Some(false);
    let button_visible = saved.get("aidenLiveButtonVisible").and_then(Value::as_bool) != Some(false);
    let view = app.live.controller.view();
    let computer_use_supported = app.settings_capabilities().computer_use;
    let description = if computer_use_supported {
        "Speak naturally and let Aiden act on your screen during Live. Stop Live to end session access."
    } else {
        "Speak naturally with Aiden, and let it use your chats and move through Aiden during Live. Stop Live to end session access."
    };
    let mut page = col().key("aiden-live-settings").w_full().gap(20.0).child(
        col()
            .key("aiden-live-callout")
            .gap(4.0)
            .child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(text("Aiden Live").font(t.large_strong).color(p.text))
                    .child(text("Beta").font(t.small_strong).color(p.accent_text)),
            )
            .child(text(description).font(t.small).color(p.text2).wrap()),
    );
    let switch_row = |key: &str, label: &str, checked: bool, setting: &'static str| -> El {
        let control = switch(
            key,
            label,
            checked,
            move |app: &mut App| {
                let current = app.live.saved_settings().get(setting).and_then(Value::as_bool) != Some(false);
                if let Err(error) = persist_setting(app, setting, Value::from(!current)) {
                    app.toast_error_now(&error, None);
                }
            },
            p,
        );
        field(key, label, None, control, FieldLayout::Trailing, Chrome::Settings, p, t)
    };
    page = page.child(field_set(
        "aiden-live-availability",
        "Availability",
        Some("Turns voice and on-screen actions on or off."),
        {
            let mut rows = vec![switch_row("aiden-live-enabled-switch", "Aiden Live", enabled, "aidenLiveEnabled")];
            if enabled {
                rows.push(switch_row(
                    "aiden-live-button-switch",
                    "Show Live in the send button",
                    button_visible,
                    "aidenLiveButtonVisible",
                ));
            }
            rows
        },
        Chrome::Settings,
        p,
        t,
    ));
    if enabled {
        let readiness = vec![
            field(
                "aiden-live-model-row",
                "Google Live model",
                Some(&if view.available {
                    format!("Using {}.", view.model.clone().unwrap_or_else(|| "Google Gemini".to_owned()))
                } else {
                    "Connect a Google API key and choose an approved Live model.".to_owned()
                }),
                Button::new("aiden-live-manage-providers", "Manage")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(|app: &mut App, _| {
                        app.navigate(Route::Settings { section: Some(SettingsSection::Providers.id().to_owned()) });
                    })
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ),
            field(
                "aiden-live-microphone-row",
                "Microphone",
                Some(&view.microphone_permission_detail),
                Button::new("aiden-live-allow-microphone", "Allow")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(|app: &mut App, _| {
                        let controller = app.live.controller.clone();
                        spawn_detached(async move {
                            controller.request_microphone_permission().await;
                        });
                        app.services.wake.wake();
                    })
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ),
        ];
        page = page.child(field_set("aiden-live-readiness", "Live readiness", None, readiness, Chrome::Settings, p, t));

        // Chats: the real feature view.
        let chat_state = app.live.chat_access_ui.clone();
        page = page.child(live_chat_access_settings_view::<App>(
            &chat_state,
            |app: &mut App| &mut app.live.chat_access_ui,
            |app: &mut App, next| {
                if let Err(error) = persist_setting(app, "aidenLiveChatAccess", Value::from(next)) {
                    app.toast_error_now(&error, None);
                }
            },
            p,
            t,
        ));
        // Approvals: the real feature view incl. the phrase list.
        let voice_state = app.live.voice_approval_ui.clone();
        page = page.child(live_voice_approval_settings_view::<App>(
            &voice_state,
            |app: &mut App| &mut app.live.voice_approval_ui,
            |app: &mut App, next| {
                let current =
                    app.live.saved_settings().get("aidenLiveVoiceApprovals").and_then(Value::as_bool).unwrap_or(true);
                if current != next
                    && let Err(error) = persist_setting(app, "aidenLiveVoiceApprovals", Value::from(next))
                {
                    app.toast_error_now(&error, None);
                }
                app.live.phrases_open = app.live.voice_approval_ui.phrases_open;
            },
            p,
            t,
        ));
        // In Aiden: user-only switch.
        let app_control_switch = switch(
            "aiden-live-app-control-switch",
            "Let Live move through Aiden",
            app.live.app_control_ui,
            |app: &mut App| {
                let next = !app.live.app_control_ui;
                app.live.app_control_ui = next;
                if let Err(error) = persist_setting(app, "aidenLiveAppControl", Value::from(next)) {
                    app.toast_error_now(&error, None);
                }
            },
            p,
        );
        page = page.child(field_set(
            "aiden-live-app-control-group",
            "In Aiden",
            Some("Live can open pages, press buttons and fill in fields in this window. It asks you before deleting or signing out, and never answers approvals or touches keys."),
            vec![field(
                "aiden-live-app-control-row",
                "Let Live move through Aiden",
                None,
                app_control_switch,
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            )],
            Chrome::Settings,
            p,
            t,
        ));
    }
    page
}
