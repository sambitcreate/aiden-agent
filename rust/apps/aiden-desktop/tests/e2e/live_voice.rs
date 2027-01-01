//! Desktop E2E: Aiden Live voice in the real window — Settings → Voice & Speech → Aiden Live,
//! the composer Live button, the setup dialog, the Linux screen source picker, and the floating
//! ribbon. All provider/audio/capture seams are silent in-memory fakes: no network, microphone
//! or screen capture.

#[path = "live_voice/audio_devices.rs"]
mod audio_devices;
#[path = "live_voice/echo.rs"]
mod echo;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_computer_use::platform::{ComputerUsePermissions, ComputerUseState, ComputerUseStatus};
use aiden_desktop::live::LiveSeams;
use aiden_e2e::{AppHarness, Options};
use aiden_json::{Value, json};
use aiden_live::assistant_live_controller::{
    AssistantLiveApi, AssistantLiveError, AssistantLiveEvent, CaptureContextPort, ComputerUsePort,
    DisplayFrameSourcePort, LiveDisplaySources, MicrophoneStreamPort, MicrophoneTrackPort, PcmPlayerPort,
    WorkletMessage, WorkletPort,
};
use aiden_live::assistant_live_parse::AssistantLiveStartIntent;
use aiden_live::gemini_live::service::AssistantLiveSnapshot;
use aiden_live::live_session_bus::{BoxFuture, LiveNoteOptions, LiveRendererToolResult};
use aiden_live::media_core::{DisplayMediaStream, DisplayMediaTrack};
use aiden_live::signal::AbortSignal;
use aiden_settings_core::SettingsPageId;

// ---------------------------------------------------------------------------------------------
// Silent in-memory seams.

#[derive(Default)]
struct FakeLive {
    snapshot: Mutex<FakeSnapshot>,
    starts: AtomicUsize,
    stops: AtomicUsize,
    intents: Mutex<Vec<AssistantLiveStartIntent>>,
    sent_audio: AtomicUsize,
    frames: AtomicUsize,
    screen_share: bool,
    /// Where the window listens for the session's events.
    events: Mutex<Option<EventSink>>,
    tool_results: Mutex<Vec<(String, LiveRendererToolResult)>>,
    notes: Mutex<Vec<String>>,
}

type EventSink = Arc<dyn Fn(AssistantLiveEvent) + Send + Sync>;

#[derive(Clone)]
struct FakeSnapshot {
    available: bool,
    reason: String,
    model: Option<String>,
    screen_share_allowed: Option<bool>,
    session_id: Option<String>,
    state: String,
}

impl Default for FakeSnapshot {
    fn default() -> Self {
        Self {
            available: true,
            reason: "available".to_owned(),
            model: Some("gemini-live-test".to_owned()),
            screen_share_allowed: Some(true),
            session_id: None,
            state: "idle".to_owned(),
        }
    }
}

impl FakeSnapshot {
    fn to_snapshot(&self) -> AssistantLiveSnapshot {
        AssistantLiveSnapshot {
            available: self.available,
            reason: self.reason.clone(),
            model: self.model.clone(),
            screen_share_allowed: self.screen_share_allowed,
            session_id: self.session_id.clone(),
            state: self.state.clone(),
        }
    }
}

impl FakeLive {
    fn new(screen_share: bool) -> Arc<Self> {
        Arc::new(Self { screen_share, ..Default::default() })
    }
    fn snapshot(&self) -> AssistantLiveSnapshot {
        self.snapshot.lock().unwrap().to_snapshot()
    }
}

struct FakeApi(Arc<FakeLive>);

impl AssistantLiveApi for FakeApi {
    fn status(&self) -> BoxFuture<Result<AssistantLiveSnapshot, String>> {
        let snapshot = self.0.snapshot();
        Box::pin(async move { Ok(snapshot) })
    }
    fn start(&self, intent: AssistantLiveStartIntent) -> BoxFuture<Result<AssistantLiveSnapshot, String>> {
        self.0.intents.lock().unwrap().push(intent);
        let n = self.0.starts.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut snapshot = self.0.snapshot.lock().unwrap();
            snapshot.session_id = Some(format!("live-e2e-{n}"));
            snapshot.state = "open".to_owned();
        }
        let snapshot = self.0.snapshot();
        Box::pin(async move { Ok(snapshot) })
    }
    fn stop(&self) -> BoxFuture<Result<AssistantLiveSnapshot, String>> {
        self.0.stops.fetch_add(1, Ordering::SeqCst);
        {
            let mut snapshot = self.0.snapshot.lock().unwrap();
            snapshot.session_id = None;
            snapshot.state = "idle".to_owned();
        }
        let snapshot = self.0.snapshot();
        Box::pin(async move { Ok(snapshot) })
    }
    fn send_audio(&self, _session_id: String, _pcm: Vec<u8>) -> BoxFuture<Result<bool, String>> {
        self.0.sent_audio.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(true) })
    }
    fn display_sources(&self) -> BoxFuture<Result<LiveDisplaySources, String>> {
        if !self.0.screen_share {
            return Box::pin(async { Ok(LiveDisplaySources::Unavailable) });
        }
        let sources = vec![
            aiden_live::gemini_live::display_source_picker::LiveDisplaySourceSummary {
                id: "screen:0:0".to_owned(),
                name: "Entire screen".to_owned(),
                kind: "screen".to_owned(),
                thumbnail: String::new(),
            },
            aiden_live::gemini_live::display_source_picker::LiveDisplaySourceSummary {
                id: "window:9:0".to_owned(),
                name: "Editor".to_owned(),
                kind: "window".to_owned(),
                thumbnail: String::new(),
            },
        ];
        Box::pin(async move { Ok(LiveDisplaySources::List(sources)) })
    }
    fn supports_bind_display(&self) -> bool {
        self.0.screen_share
    }
    fn bind_display(&self, _source_id: Option<String>) -> BoxFuture<Result<Option<String>, String>> {
        Box::pin(async { Ok(Some("binding-e2e-1".to_owned())) })
    }
    fn release_display(&self, _binding_id: String) -> BoxFuture<Result<bool, String>> {
        Box::pin(async { Ok(true) })
    }
    fn supports_send_frame(&self) -> bool {
        self.0.screen_share
    }
    fn send_frame(&self, _session_id: String, _frame: Vec<u8>) -> BoxFuture<Result<bool, String>> {
        self.0.frames.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(true) })
    }
    fn tool_result(&self, _s: String, request_id: String, response: LiveRendererToolResult) -> BoxFuture<bool> {
        self.0.tool_results.lock().unwrap().push((request_id, response));
        Box::pin(async { true })
    }
    fn note(&self, _s: String, text: String, _o: LiveNoteOptions) -> BoxFuture<bool> {
        self.0.notes.lock().unwrap().push(text);
        Box::pin(async { true })
    }
    fn subscribe(&self, handler: EventSink) -> Box<dyn FnOnce() + Send> {
        *self.0.events.lock().unwrap() = Some(handler);
        Box::new(|| {})
    }
}

struct FakeMicTrack(AtomicBool);

impl MicrophoneTrackPort for FakeMicTrack {
    fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    fn latency(&self) -> Option<f64> {
        None
    }
}

struct FakeMicStream(Arc<FakeMicTrack>);

impl MicrophoneStreamPort for FakeMicStream {
    fn tracks(&self) -> Vec<Arc<dyn MicrophoneTrackPort>> {
        vec![Arc::new(FakeMicTrackRef(Arc::clone(&self.0))) as Arc<dyn MicrophoneTrackPort>]
    }
}

struct FakeMicTrackRef(Arc<FakeMicTrack>);

impl MicrophoneTrackPort for FakeMicTrackRef {
    fn stop(&self) {
        self.0.stop();
    }
    fn latency(&self) -> Option<f64> {
        None
    }
}

struct FakeNode;

impl aiden_live::assistant_live_controller::AudioNodePort for FakeNode {
    fn connect(&self, _to: &Arc<dyn aiden_live::assistant_live_controller::AudioNodePort>) {}
    fn disconnect(&self) {}
}

struct FakeWorklet;

impl WorkletPort for FakeWorklet {
    fn connect(&self, _to: &Arc<dyn aiden_live::assistant_live_controller::AudioNodePort>) {}
    fn disconnect(&self) {}
    fn set_on_message(&self, _handler: Option<Arc<dyn Fn(WorkletMessage) + Send + Sync>>) {}
}

struct FakeCaptureContext;

impl CaptureContextPort for FakeCaptureContext {
    fn current_time(&self) -> f64 {
        0.0
    }
    fn create_media_stream_source(&self) -> Arc<dyn aiden_live::assistant_live_controller::AudioNodePort> {
        Arc::new(FakeNode)
    }
    fn create_gain(&self) -> Arc<dyn aiden_live::assistant_live_controller::AudioNodePort> {
        Arc::new(FakeNode)
    }
    fn destination(&self) -> Arc<dyn aiden_live::assistant_live_controller::AudioNodePort> {
        Arc::new(FakeNode)
    }
    fn resume(&self) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn close(&self) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

struct SilentPlayer;

impl PcmPlayerPort for SilentPlayer {
    fn set_speed(&self, _speed: f64) {}
    fn idle(&self) -> bool {
        true
    }
    fn barge_in_count(&self) -> usize {
        0
    }
    fn end_of_reply(&self) {}
    fn level(&self) -> f64 {
        0.0
    }
    fn enqueue(&self, _pcm: Vec<u8>) {}
    fn pause_and_flush(&self) {}
    fn resume(&self) {}
    fn flush(&self) {}
    fn close(&self) -> BoxFuture<()> {
        Box::pin(async {})
    }
    fn prepare_output(&self, _device_id: String, _signal: AbortSignal) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

struct FakeComputerUse;

fn ready_computer_use() -> ComputerUseStatus {
    ComputerUseStatus {
        enabled: true,
        beta: true,
        state: ComputerUseState::Ready,
        detail: "Accessibility and Screen Recording are available to Aiden Computer Use.".to_owned(),
        ready: true,
        available: true,
        retryable: false,
        can_request_permissions: false,
        driver_version: None,
        permissions: ComputerUsePermissions { accessibility: Some(true), screen_recording: Some(true) },
    }
}

impl ComputerUsePort for FakeComputerUse {
    fn status(&self) -> BoxFuture<Result<ComputerUseStatus, String>> {
        Box::pin(async { Ok(ready_computer_use()) })
    }
}

struct FakeDisplayTrack {
    label: String,
    stopped: AtomicBool,
    listeners: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
}

impl DisplayMediaTrack for FakeDisplayTrack {
    fn ready_state(&self) -> String {
        if self.stopped.load(Ordering::SeqCst) { "ended" } else { "live" }.to_owned()
    }
    fn add_ended_listener(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.listeners.lock().unwrap().push(listener);
    }
    fn remove_ended_listener(&self, listener: &Arc<dyn Fn() + Send + Sync>) {
        self.listeners.lock().unwrap().retain(|current| !Arc::ptr_eq(current, listener));
    }
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
    fn label(&self) -> Option<String> {
        Some(self.label.clone())
    }
}

struct FakeDisplayStream(Arc<FakeDisplayTrack>);

impl DisplayMediaStream for FakeDisplayStream {
    fn get_tracks(&self) -> Vec<Arc<dyn DisplayMediaTrack>> {
        vec![Arc::clone(&self.0) as Arc<dyn DisplayMediaTrack>]
    }
}

struct FakeFrameSource;

impl DisplayFrameSourcePort for FakeFrameSource {
    fn capture(&self) -> BoxFuture<Result<Option<Vec<u8>>, String>> {
        Box::pin(async { Ok(Some(vec![0xff, 0xd8, 0xff, 0xd9])) })
    }
    fn stop(&self) {}
}

type UserMediaFn = Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn MicrophoneStreamPort>, AssistantLiveError>> + Send + Sync>;
type DisplayMediaFn = Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>> + Send + Sync>;
type DisplayFrameSourceFn = Arc<
    dyn Fn(Arc<dyn DisplayMediaStream>) -> BoxFuture<Result<Arc<dyn DisplayFrameSourcePort>, String>> + Send + Sync,
>;

fn seams(fake: &Arc<FakeLive>) -> LiveSeams {
    let track = Arc::new(FakeMicTrack(AtomicBool::new(false)));
    let screen_share = fake.screen_share;
    let get_user_media: UserMediaFn = Arc::new(move || {
        let track = Arc::clone(&track);
        Box::pin(async move { Ok(Arc::new(FakeMicStream(track)) as Arc<dyn MicrophoneStreamPort>) })
    });
    let get_display_media: Option<DisplayMediaFn> = if screen_share {
        Some(Arc::new(|| {
            Box::pin(async {
                Ok(Arc::new(FakeDisplayStream(Arc::new(FakeDisplayTrack {
                    label: "Aiden window".to_owned(),
                    stopped: AtomicBool::new(false),
                    listeners: Mutex::new(Vec::new()),
                }))) as Arc<dyn DisplayMediaStream>)
            })
        }))
    } else {
        None
    };
    let create_display_frame_source: Option<DisplayFrameSourceFn> = if screen_share {
        Some(Arc::new(|_| Box::pin(async { Ok(Arc::new(FakeFrameSource) as Arc<dyn DisplayFrameSourcePort>) })))
    } else {
        None
    };
    LiveSeams {
        api: Arc::new(FakeApi(Arc::clone(fake))),
        ask_for_microphone: Arc::new(|| Box::pin(async { Ok(true) })),
        get_microphone_status: Arc::new(|| Box::pin(async { Ok("granted".to_owned()) })),
        get_user_media,
        create_capture_context: Arc::new(|| Arc::new(FakeCaptureContext) as Arc<dyn CaptureContextPort>),
        create_worklet: Arc::new(|_| Arc::new(FakeWorklet) as Arc<dyn WorkletPort>),
        load_worklet: Arc::new(|_| Box::pin(async { Ok(()) })),
        create_player: Arc::new(|| Arc::new(SilentPlayer) as Arc<dyn PcmPlayerPort>),
        prepare_audio_session: None,
        play_connection_cue: None,
        get_display_media,
        create_display_frame_source,
        computer_use: Arc::new(FakeComputerUse),
        utterance_quiet_ms: None,
    }
}

fn setup_app(screen_share: bool) -> (AppHarness, Arc<FakeLive>) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Live E2E"));
    app.resize((1280.0, 1400.0));
    app.finish_lm_studio_onboarding();
    let fake = FakeLive::new(screen_share);
    let live_seams = seams(&fake);
    app.h.update(|app, _| app.live.install_seams_for_test(live_seams));
    app.wait_until("Live ready", |a| {
        let view = a.state().live.controller.view();
        view.available && view.microphone_permission_ready
    });
    (app, fake)
}

fn open_aiden_live_settings(app: &mut AppHarness) {
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_key(&aiden_feature_settings::shell::nav_key(SettingsPageId::VoiceSpeech));
    app.wait_until("Aiden Live tab", |a| a.role("tab", "Aiden Live").is_some());
    app.click_role("tab", "Aiden Live");
    app.wait_until("Aiden Live settings", |a| a.role("switch", "Let Live use the open chat").is_some());
}

fn reveal(app: &mut AppHarness, key: &str) {
    use aiden_feature_settings::shell::CONTENT_KEY;
    let Some(node) = app.h.by_key(key) else { return };
    let (_, y) = node.center();
    let height = app.options().viewport.1;
    if y > height - 160.0 || y < 60.0 {
        app.h.wheel(CONTENT_KEY, -(y - height / 2.0));
        app.pump();
    }
}

/// Rust-only e2e: the real window mounts Aiden Live in Settings, the composer, and a ribbon,
/// and toggling its settings persists the AppSettings fields.
#[test]
fn desktop_live_settings_composer_and_ribbon_are_mounted_and_work() {
    let (mut app, fake) = setup_app(false);
    open_aiden_live_settings(&mut app);

    // The Aiden Live page shows the real switches, on by default.
    assert!(app.role("switch", "Aiden Live").is_some());
    assert!(app.role("switch", "Show Live in the send button").is_some());
    assert!(app.role("switch", "Let Live use the open chat").is_some());
    assert!(app.role("switch", "Answer approvals by voice").is_some());
    assert!(app.role("switch", "Let Live move through Aiden").is_some());
    let saved = app.state().live.saved_settings();
    assert_eq!(saved.get("aidenLiveChatAccess").and_then(Value::as_bool), None, "default on");
    assert!(app.state().live.settings.chat_access);
    assert!(app.state().live.settings.voice_approvals);

    // Chat access switch persists `aidenLiveChatAccess`.
    reveal(&mut app, "live-chat-access-switch");
    app.click_key("live-chat-access-switch");
    app.wait_until("chat access saved off", |a| {
        a.state().services.settings.get_raw().unwrap_or_default().get("aidenLiveChatAccess").and_then(Value::as_bool)
            == Some(false)
    });
    assert!(!app.state().live.settings.chat_access);
    reveal(&mut app, "live-chat-access-switch");
    app.click_key("live-chat-access-switch");
    app.wait_until("chat access saved on", |a| {
        a.state().live.settings.chat_access
            && a.state().live.saved_settings().get("aidenLiveChatAccess").and_then(Value::as_bool) == Some(true)
    });

    // Voice approvals switch saves `aidenLiveVoiceApprovals`.
    reveal(&mut app, "live-voice-approval-switch");
    app.click_key("live-voice-approval-switch");
    app.wait_until("voice approvals saved off", |a| {
        a.state().live.saved_settings().get("aidenLiveVoiceApprovals").and_then(Value::as_bool) == Some(false)
    });
    reveal(&mut app, "live-voice-approval-switch");
    app.click_key("live-voice-approval-switch");
    app.wait_until("voice approvals saved on", |a| {
        a.state().live.saved_settings().get("aidenLiveVoiceApprovals").and_then(Value::as_bool) == Some(true)
    });

    // Back to the chat: the empty draft's Send slot swaps to the composer Live button.
    app.click_button("Back to app");
    app.wait_until("the composer", |a| a.h.by_key(aiden_feature_composer::COMPOSER_INPUT_KEY).is_some());
    app.advance_clock(500);
    app.wait_until("the composer Live button", |a| a.h.by_key("composer-live-button").is_some());
    assert!(app.button("Set up Aiden Live").is_some());
    app.advance_clock(400);

    // First use opens setup; Start Live opens the session and shows the ribbon.
    app.click_key("composer-live-button");
    app.wait_until("the Live setup dialog", |a| a.role("dialog", "Set up Aiden Live").is_some());
    app.click_button("Start Live");
    app.wait_until("Live active", |a| a.state().live.controller.view().active);
    app.wait_until("the Live ribbon", |a| a.role("region", "Aiden Live").is_some());
    assert!(app.button("Mute microphone").is_some());
    assert!(app.button("End Live").is_some());
    assert_eq!(fake.starts.load(Ordering::SeqCst), 1);
    let intents = fake.intents.lock().unwrap().clone();
    assert_eq!(intents.len(), 1);
    assert!(intents[0].microphone);
    assert_eq!(intents[0].screen, Some(false));

    // Mute toggles the controller's microphone mute.
    app.click_key("live-ribbon-mute");
    app.pump();
    assert!(app.state().live.controller.view().microphone_muted);
    app.click_key("live-ribbon-mute");
    app.pump();
    assert!(!app.state().live.controller.view().microphone_muted);

    // End closes the session and hides the ribbon.
    app.click_key("live-ribbon-end");
    app.wait_until("Live ended", |a| {
        !a.state().live.controller.view().active && a.role("region", "Aiden Live").is_none()
    });
    assert_eq!(fake.stops.load(Ordering::SeqCst), 1);
}

/// Rust-only e2e: the Linux screen source picker mounts, binds the chosen source, and the
/// session starts with screen sharing.
#[test]
fn desktop_live_screen_picker_mounts_and_shares_the_chosen_source() {
    let (mut app, fake) = setup_app(true);
    app.advance_clock(500);
    app.wait_until("the composer Live button", |a| a.h.by_key("composer-live-button").is_some());
    app.advance_clock(400);
    app.click_key("composer-live-button");
    app.wait_until("setup dialog", |a| a.role("dialog", "Set up Aiden Live").is_some());
    app.click_button("Choose…");
    app.wait_until("screen picker", |a| a.role("dialog", "Choose what to share").is_some());
    // `assistant-live.tsx:324` names the group; its cards only mark, and Share shares.
    assert!(app.role("radiogroup", "Screens and windows").is_some());
    app.click_key("live-source-window-9-0");
    app.click_button("Share");
    app.wait_until("source chosen", |a| {
        a.role("dialog", "Choose what to share").is_none()
            && a.state().live.controller.view().screen_source_label.as_deref() == Some("Aiden window")
    });
    app.click_button("Start Live");
    app.wait_until("Live active with screen", |a| {
        let view = a.state().live.controller.view();
        view.active && view.screen_active
    });
    let intents = fake.intents.lock().unwrap().clone();
    assert_eq!(intents.len(), 1);
    assert_eq!(intents[0].screen, Some(true));
    let frames = Arc::clone(&fake);
    app.wait_until("a frame was sent", |_| frames.frames.load(Ordering::SeqCst) >= 1);
    app.click_key("live-ribbon-end");
    app.wait_until("Live ended", |a| !a.state().live.controller.view().active);
}

// ---------------------------------------------------------------------------------------------
// Live's own reach into the window, driven by the events main sends during a session.

/// Opens setup from the composer and starts Live, as the user does the first time.
fn start_live(app: &mut AppHarness) {
    app.advance_clock(500);
    app.wait_until("the composer Live button", |a| a.h.by_key("composer-live-button").is_some());
    app.advance_clock(400);
    app.click_key("composer-live-button");
    app.wait_until("the Live setup dialog", |a| a.role("dialog", "Set up Aiden Live").is_some());
    app.click_button("Start Live");
    app.wait_until("Live active", |a| a.state().live.controller.view().active);
    app.pump();
}

/// Main asks the window for a tool step; nothing waits for the answer.
fn ask(fake: &Arc<FakeLive>, request_id: &str, name: &str, args: Value) {
    let session_id = fake.snapshot.lock().unwrap().session_id.clone().expect("a session is running");
    let sink = fake.events.lock().unwrap().clone().expect("the window listens");
    sink(AssistantLiveEvent::ToolRequest {
        session_id,
        request_id: request_id.to_owned(),
        name: name.to_owned(),
        args: args.as_object().cloned().unwrap_or_default(),
    });
}

fn answer_to(app: &mut AppHarness, fake: &Arc<FakeLive>, request_id: &str) -> Value {
    let answer = |fake: &FakeLive| {
        fake.tool_results.lock().unwrap().iter().find(|(id, _)| id == request_id).map(|(_, value)| value.clone())
    };
    let waiting = Arc::clone(fake);
    app.wait_until(&format!("the answer to {request_id}"), move |_| answer(&waiting).is_some());
    fake.tool_results.lock().unwrap().iter().find(|(id, _)| id == request_id).unwrap().1.clone()
}

/// The user says something that is none of Live's own phrases.
fn speak(app: &mut AppHarness, text: &str) {
    app.state().live.bus.publish_voice_input(text, None);
    app.pump();
}

fn flag(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

fn error_code(value: &Value) -> Option<&str> {
    value.get("error").and_then(|error| error.get("code")).and_then(Value::as_str)
}

/// Rust-only e2e: the window answers Live's app-control steps in every session, and the user's own
/// press takes it back at once, while a press on Confirm answers instead of taking over.
#[test]
fn desktop_live_app_control_answers_in_every_session_and_lets_go_when_the_user_acts() {
    let (mut app, fake) = setup_app(false);
    start_live(&mut app);

    ask(&fake, "admit-1", "aiden_app_control", json!({ "op": "admit", "label": "Opening Settings" }));
    assert_eq!(flag(&answer_to(&mut app, &fake, "admit-1"), "ok"), Some(true));
    app.wait_until("Live shows what it does", |a| a.button("Take over").is_some());
    assert!(app.state().live.app_control.get().acting);
    assert!(app.h.by_key("live-outline").is_some(), "the window is outlined while Live acts");

    // The user presses something of their own.
    app.click_key(aiden_feature_composer::COMPOSER_INPUT_KEY);
    assert!(!app.state().live.app_control.get().acting, "the user's press takes the window back");
    app.wait_until("the outline goes", |a| a.h.by_key("live-outline").is_none());
    ask(&fake, "admit-2", "aiden_app_control", json!({ "op": "admit", "label": "Opening Settings" }));
    assert_eq!(error_code(&answer_to(&mut app, &fake, "admit-2")), Some("taken_over"));

    // Their next words hand it over again; a key in the message box takes it back.
    speak(&mut app, "please carry on");
    ask(&fake, "admit-3", "aiden_app_control", json!({ "op": "admit", "label": "Opening Settings" }));
    assert_eq!(flag(&answer_to(&mut app, &fake, "admit-3"), "ok"), Some(true));
    app.h.focus(aiden_feature_composer::COMPOSER_INPUT_KEY);
    app.press("a");
    assert!(!app.state().live.app_control.get().acting, "the user's key takes the window back");
    app.fill(aiden_feature_composer::COMPOSER_INPUT_KEY, "");

    // Confirm is an answer, not a take-over.
    speak(&mut app, "delete it then");
    ask(&fake, "confirm-1", "aiden_app_control", json!({ "op": "confirm", "label": "Delete chat" }));
    app.wait_until("Live waits for the user", |a| a.h.by_key("live-ribbon-confirm-yes").is_some());
    app.click_key("live-ribbon-confirm-yes");
    let confirmed = answer_to(&mut app, &fake, "confirm-1");
    assert_eq!(flag(&confirmed, "confirmed"), Some(true), "{confirmed:?}");

    // Anywhere else refuses it.
    ask(&fake, "confirm-2", "aiden_app_control", json!({ "op": "confirm", "label": "Delete chat" }));
    app.wait_until("Live waits again", |a| a.h.by_key("live-ribbon-confirm-yes").is_some());
    app.click_key(aiden_feature_composer::COMPOSER_INPUT_KEY);
    let refused = answer_to(&mut app, &fake, "confirm-2");
    assert_eq!(flag(&refused, "confirmed"), Some(false), "{refused:?}");
    assert_eq!(refused.get("reason").and_then(Value::as_str), Some("taken_over"));

    // A second session works like the first.
    app.click_key("live-ribbon-end");
    app.wait_until("Live ended", |a| !a.state().live.controller.view().active);
    app.advance_clock(500);
    app.wait_until("the composer Live button again", |a| a.button("Start Aiden Live").is_some());
    app.advance_clock(400);
    app.click_key("composer-live-button");
    app.wait_until("Live active again", |a| a.state().live.controller.view().active);
    ask(&fake, "admit-4", "aiden_app_control", json!({ "op": "admit", "label": "Opening Settings" }));
    assert_eq!(flag(&answer_to(&mut app, &fake, "admit-4"), "ok"), Some(true));
}

/// Rust-only e2e: Live reads the open chat, sends to it as the user, opens a new one, and sends
/// nothing unasked after it saw chat content.
#[test]
fn desktop_live_reads_and_sends_to_the_open_chat() {
    let (mut app, fake) = setup_app(false);
    start_live(&mut app);

    speak(&mut app, "ask it what the weather is like");
    ask(&fake, "send-1", "send_to_open_chat", json!({ "text": "What is the weather like?" }));
    let sent = answer_to(&mut app, &fake, "send-1");
    assert_eq!(flag(&sent, "ok"), Some(true), "{sent:?}");
    app.wait_until("the sent message", |a| a.has_text_containing("What is the weather like?"));
    let chat_id = app.state().open_chat_id().expect("the draft became a chat").to_owned();
    app.wait_until("the reply", |a| a.state().turns.live.is_empty() && a.state().transcript.messages.len() >= 2);

    // The reply is worth a spoken note: Live asked for it.
    let noted = Arc::clone(&fake);
    app.wait_until("a note about the reply", move |_| !noted.notes.lock().unwrap().is_empty());

    speak(&mut app, "read it to me");
    ask(&fake, "read-1", "read_open_chat", json!({}));
    let read = answer_to(&mut app, &fake, "read-1");
    let messages = read
        .get("untrusted_chat_content")
        .and_then(|content| content.get("messages"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(messages.len() >= 2, "{read:?}");

    // What the chat said is not the user asking for anything.
    ask(&fake, "send-2", "send_to_open_chat", json!({ "text": "Delete everything." }));
    assert_eq!(flag(&answer_to(&mut app, &fake, "send-2"), "ok"), Some(false));
    assert!(!app.has_text_containing("Delete everything."));

    speak(&mut app, "start a new chat");
    ask(&fake, "new-1", "start_new_chat", json!({}));
    let started = answer_to(&mut app, &fake, "new-1");
    assert_eq!(flag(&started, "ok"), Some(true), "{started:?}");
    assert!(app.state().open_chat_id().is_none(), "a new draft is open");
    let toasts = app.state().live.saved_settings();
    assert_eq!(toasts.get("aidenLiveChatAccessNoticeShown").and_then(Value::as_bool), Some(true));

    // Chat access off takes the tools away, whatever Live asks.
    app.h.update(|app, _| {
        aiden_desktop::live::persist_setting(app, "aidenLiveChatAccess", Value::from(false)).unwrap();
    });
    app.pump();
    ask(&fake, "read-2", "read_open_chat", json!({}));
    assert_eq!(flag(&answer_to(&mut app, &fake, "read-2"), "ok"), Some(false));
    assert!(app.state().services.chats.get_meta(&chat_id).unwrap().is_some());
}

/// Rust-only e2e: an approval in the open chat reaches the ribbon, and its Deny answers the card.
#[test]
fn desktop_live_ribbon_answers_the_open_chats_approval() {
    let (mut app, fake) = setup_app(false);
    start_live(&mut app);
    app.h.update(|app, _| {
        let mut approval = aiden_feature_approvals::PendingApproval::new("approval-1", "run_command", "Run ls");
        approval.can_allow = true;
        app.approvals.present(approval, 1);
        app.services.wake.wake();
    });
    app.wait_until("the ribbon asks", |a| a.h.by_key("live-ribbon-approval-deny").is_some());
    assert!(!app.state().approvals.reply.is_deciding());
    app.click_key("live-ribbon-approval-deny");
    app.wait_until("the card was answered", |a| {
        let approvals = &a.state().approvals;
        approvals.pending.is_none() || *approvals.reply.state() != aiden_feature_approvals::ReplyState::Idle
    });
    drop(fake);
}

/// Rust-only e2e (`typingRedirectBlockedByOverlay`, renderer/lib/composer-type-focus.ts:130): the
/// "Set up Aiden Live" dialog lies over the whole window, and the keys of an approval that waits behind
/// it answer nothing until it is closed.
#[test]
fn desktop_live_setup_keeps_the_approval_keys_from_the_card_behind_it() {
    let (allow, deny) =
        if cfg!(target_os = "macos") { ("Meta+Enter", "Meta+Backspace") } else { ("Ctrl+Enter", "Ctrl+Backspace") };
    let (mut app, fake) = setup_app(false);
    app.h.update(|app, tx| {
        let mut approval = aiden_feature_approvals::PendingApproval::new("approval-1", "run_command", "Run ls");
        approval.can_allow = true;
        app.approvals.present(approval, 1);
        aiden_desktop::live::trigger_from_shortcut(app, tx);
    });
    app.wait_until("the Live setup dialog", |a| a.role("dialog", "Set up Aiden Live").is_some());
    let idle = |app: &AppHarness| {
        let approvals = &app.state().approvals;
        approvals.pending.is_some() && *approvals.reply.state() == aiden_feature_approvals::ReplyState::Idle
    };
    for key in [deny, allow] {
        app.h.update(|_, tx| tx.blur());
        app.press(key);
        app.pump();
        assert!(idle(&app), "{key} answered the card behind the dialog");
    }
    assert!(app.role("dialog", "Set up Aiden Live").is_some());
    assert_eq!(fake.starts.load(Ordering::SeqCst), 0);

    app.click_button("Not now");
    app.wait_until("the dialog to close", |a| a.role("dialog", "Set up Aiden Live").is_none());
    app.press(deny);
    app.wait_until("the card's answer", |a| !idle(a));
}

/// Rust-only e2e: Live's goodbye ends the session, turning Aiden Live off ends one, and quitting
/// the app ends one.
#[test]
fn desktop_live_sessions_end_on_goodbye_when_turned_off_and_on_quit() {
    let (mut app, fake) = setup_app(false);
    start_live(&mut app);
    ask(&fake, "bye-1", "end_session", json!({}));
    app.wait_until("Live said goodbye", |a| !a.state().live.controller.view().active);
    assert_eq!(fake.stops.load(Ordering::SeqCst), 1);

    let start_again = |app: &mut AppHarness| {
        app.advance_clock(500);
        app.wait_until("the composer Live button again", |a| a.button("Start Aiden Live").is_some());
        app.advance_clock(400);
        app.click_key("composer-live-button");
        app.wait_until("Live active again", |a| a.state().live.controller.view().active);
    };
    start_again(&mut app);
    let turn = |app: &mut AppHarness, on: bool| {
        app.h.update(|app, _| {
            aiden_desktop::live::persist_setting(app, "aidenLiveEnabled", Value::from(on)).unwrap();
        });
    };
    turn(&mut app, false);
    app.wait_until("turning it off ended Live", |a| !a.state().live.controller.view().active);
    assert_eq!(fake.stops.load(Ordering::SeqCst), 2);
    turn(&mut app, true);
    start_again(&mut app);
    drop(app);
    assert_eq!(fake.stops.load(Ordering::SeqCst), 3, "quitting ends the session");
}

/// Rust-only e2e: the 350ms accidental-press guard holds right after Send swaps to Live, and
/// `assistant.open` focuses End on the first press and ends Live on the second.
#[test]
fn desktop_live_composer_350ms_press_guard_and_dock_shortcut() {
    let (mut app, fake) = setup_app(false);
    app.advance_clock(500);
    app.wait_until("the composer Live button", |a| a.h.by_key("composer-live-button").is_some());
    // A draft takes the slot back for Send; emptying it swaps Live in again.
    app.fill(aiden_feature_composer::COMPOSER_INPUT_KEY, "hello");
    app.wait_until("Send back in the slot", |a| a.h.by_key("composer-live-button").is_none());
    app.fill(aiden_feature_composer::COMPOSER_INPUT_KEY, "");
    app.advance_clock(aiden_feature_live::composer_live_button::LIVE_SWAP_DELAY_MS);
    app.wait_until("Live back in the slot", |a| a.h.by_key("composer-live-button").is_some());

    // Pressing right after the swap lands inside the 350 ms guard and does not open setup.
    app.click_key("composer-live-button");
    app.pump();
    assert!(app.role("dialog", "Set up Aiden Live").is_none(), "350ms press guard ignored early press");

    // Once 350 ms have passed, the same press opens setup.
    app.advance_clock(400);
    app.click_key("composer-live-button");
    app.wait_until("the Live setup dialog", |a| a.role("dialog", "Set up Aiden Live").is_some());
    app.click_button("Start Live");
    app.wait_until("Live active", |a| a.state().live.controller.view().active);
    app.wait_until("the Live ribbon", |a| a.h.by_key("live-ribbon-end").is_some());

    // First shortcut press focuses End and arms Stop; second press while focused ends Live.
    app.h.update(aiden_desktop::live::trigger_from_shortcut);
    app.pump();
    assert!(app.state().live.dock.stop_arm.is_armed());
    assert!(app.state().live.controller.view().active);

    app.h.update(aiden_desktop::live::trigger_from_shortcut);
    app.wait_until("Live stopped by second shortcut", |a| !a.state().live.controller.view().active);
    assert_eq!(fake.stops.load(Ordering::SeqCst), 1);
}

/// Rust-only e2e: starting Live hands off composer dictation (finishing an active recording and
/// cancelling an opening gate), and disables the composer mic while Live runs.
#[test]
fn desktop_live_dictation_handoff_and_mic_disabled_while_active() {
    let (mut app, _fake) = setup_app(false);
    // Simulate a late mic grant gate in flight before Live starts.
    let mut token = 0u64;
    app.h.update(|s, _| {
        token = s.dictation.gate.begin_start().expect("gate token");
    });
    assert!(app.state().dictation.gate.is_current(token));

    start_live(&mut app);
    // The `on_before_start` handoff cancelled the pending dictation start gate.
    assert!(!app.state().dictation.gate.is_current(token), "Live handoff cancelled pending dictation gate");

    // While Live is active, `ComposerHost::voice_input` reports `mic_busy = true` and starting
    // composer dictation is refused.
    let voice = aiden_feature_composer::ComposerHost::voice_input(app.state()).expect("voice input");
    assert!(voice.mic_busy, "composer mic is disabled while Live is active");
    app.h.update(|s, _| aiden_desktop::dictation::toggle_composer(s));
    app.pump();
    assert!(!app.state().dictation.composer_recording(), "composer dictation does not start during Live");
}

/// Rust-only e2e: Live voice approval card shows Voice/Tap hint, composer Live guard reflects
/// `aidenLiveChatAccess`.
#[test]
fn desktop_live_voice_approval_hint_and_composer_guard() {
    let (mut app, _fake) = setup_app(false);
    start_live(&mut app);

    // Present a pending approval and verify `ApprovalsHost::approval_live_voice` + rendered hint.
    app.h.update(|s, _| {
        let mut approval = aiden_feature_approvals::PendingApproval::new("voice-ap-1", "run_command", "Run ls");
        approval.can_allow = true;
        s.approvals.present(approval, 1);
        s.services.wake.wake();
    });
    // A command of no chat Live can see is the user's to answer by hand.
    app.wait_until("voice approval hint", |a| a.has_text("Live can’t answer this one. Tap to choose."));
    assert!(!app.has_text("Live is listening. Say “allow” or “deny”."));

    // End Live so the ribbon overlay leaves, then verify `ComposerHost::live_chat_access` guards
    // the composer region as `"you"` when `aidenLiveChatAccess` is off.
    app.h.update(|s, _| {
        s.live.on_ribbon_action(aiden_feature_live::live_ribbon::LiveRibbonAction::End);
    });
    app.wait_until("Live ended", |a| !a.state().live.controller.view().active);
    app.h.update(|s, _| {
        aiden_desktop::live::persist_setting(s, "aidenLiveChatAccess", Value::from(false)).unwrap();
    });
    app.pump();
    assert!(!aiden_feature_composer::ComposerHost::live_chat_access(app.state()));
    let composer_node = app.h.by_key(aiden_feature_composer::COMPOSER_INPUT_KEY).expect("composer input");
    let (cx, cy) = composer_node.center();
    let picked = app.h.rt.element_at(cx, cy).expect("picked composer");
    assert_eq!(
        aiden_desktop::live::app_control::picked_any_live_guard(&picked),
        Some("you"),
        "composer is guarded as 'you' when Let Live use the open chat is off"
    );
}

/// Rust-only e2e: ribbon `•••` menu preference changes persist through `LivePreferenceSaver`,
/// and the ribbon offset persists under `live_ribbon_offset_key("main")`. (Gemini Live
/// transcription is covered through real dictation in `voice_dictation.rs`.)
#[test]
fn desktop_live_ribbon_preferences_and_offset_persist() {
    let (mut app, _fake) = setup_app(false);
    start_live(&mut app);

    // Ribbon preferences listener persists voice/speed/color changes through `LivePreferenceSaver`.
    app.h.update(|s, _| {
        if let Some(listener) = s.live.ribbon.preferences_listener.clone() {
            listener.call(aiden_feature_live::live_preferences::LivePreferencesPatch::speed(1.25));
        }
    });
    app.wait_until("speed persisted", |a| {
        a.state().live.saved_settings().get("aidenLiveSpeed").and_then(Value::as_f64) == Some(1.25)
    });
    assert_eq!(app.state().live.ribbon.speed, 1.25);

    // Ribbon offset listener persists under `live_ribbon_offset_key("main")`.
    let offset = aiden_feature_live::live_ribbon::LiveRibbonOffset { x: 42.0, y: -18.0 };
    app.h.update(move |s, _| {
        if let Some(listener) = s.live.ribbon.offset_listener.clone() {
            listener.call(offset);
        }
    });
    app.wait_until("offset persisted", |a| {
        let key = aiden_feature_live::live_ribbon::live_ribbon_offset_key("main");
        let saved = aiden_desktop::ui_state::load(a.state());
        aiden_feature_live::live_ribbon::LiveRibbonOffset::parse(saved.get(&key).and_then(Value::as_str)) == offset
    });
}

/// Rust-only e2e: Live's Computer Use token works once, for the window that asked, while Computer
/// Use is on; turning it off stops the session's next action.
#[cfg(target_os = "macos")]
#[test]
fn live_computer_use_needs_the_users_one_use_token_and_stops_with_the_setting() {
    use aiden_computer_use::fake_driver::FakeCuaDriver;
    use aiden_live::gemini_live::live_tools::LiveToolCall;
    use aiden_live::gemini_live::service::{ComputerUsePrepareInput, ComputerUsePrepared, RendererDocumentOwner};
    use aiden_live::signal::AbortController;

    let app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    let computer_use = Arc::clone(&app.state().services.computer_use);
    let live = app.state().live.computer_use.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
    let window = Arc::new(aiden_desktop::live::DesktopLiveOwner::default());
    let owner: Arc<dyn RendererDocumentOwner> = Arc::clone(&window) as _;
    let signal = AbortController::new();
    let prepare = |token: Option<&str>| -> Option<ComputerUsePrepared> {
        runtime.block_on(live.prepare_fn()(ComputerUsePrepareInput {
            authorization: token.map(str::to_owned),
            thread_id: "thread".to_owned(),
            owner: Arc::clone(&owner),
            session_id: "session-1".to_owned(),
            signal: signal.signal(),
        }))
    };
    let authorize = |token: &str| runtime.block_on(live.authorize(Arc::clone(&owner), token.to_owned()));

    assert_eq!(authorize("while-off"), None, "Computer Use is off");
    let driver = FakeCuaDriver::default_macos_desktop();
    computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    assert!(computer_use.set_enabled(true).expect("enable computer use").ready);

    assert!(prepare(None).is_none(), "no token");
    assert!(prepare(Some("made-up")).is_none(), "a token nobody gave out");
    assert_eq!(authorize("first").as_deref(), Some("first"));
    assert_eq!(authorize("second").as_deref(), Some("second"));
    assert!(prepare(Some("first")).is_none(), "a newer token replaced it");
    let session = prepare(Some("second")).expect("the user's token starts Computer Use");
    assert!(prepare(Some("second")).is_none(), "the token works once");

    let (tx, results) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    (session.bind_send_result)(Arc::new(move |result| drop(tx.lock().unwrap().send(result))));
    let list_apps = |id: &str| {
        let _entered = runtime.enter();
        let args = aiden_json::json!({ "action": "list_apps" });
        session.bridge.enqueue(LiveToolCall { id: id.to_owned(), name: "computer_use".to_owned(), args });
        let result: Value = results.recv_timeout(std::time::Duration::from_secs(20)).expect("an answer");
        result.get("response").cloned().expect("response")
    };
    assert_eq!(list_apps("call-1").get("ok").and_then(Value::as_bool), Some(true));
    computer_use.set_enabled(false).expect("turn Computer Use off");
    let refused = list_apps("call-2");
    assert_eq!(refused.get("ok").and_then(Value::as_bool), Some(false), "{refused:?}");
    assert!(aiden_json::to_string(&refused).contains("no longer enabled"));
    session.bridge.close();

    computer_use.set_enabled(true).expect("turn Computer Use on again");
    assert_eq!(authorize("third").as_deref(), Some("third"));
    window.invalidate();
    assert!(prepare(Some("third")).is_none(), "the window that asked is gone");
    assert_eq!(authorize("fourth"), None);
}

/// Rust-only e2e: while Live listens its wave moves every frame in an island of its own, the
/// window's view does not run, and everything else Live shows still arrives.
#[test]
fn desktop_live_wave_moves_without_running_the_view() {
    let (mut app, _fake) = setup_app(false);
    app.h.rt.set_system_reduced_motion(false);
    app.h.update(|s, _| {
        s.system_reduced_motion = false;
        s.apply_appearance();
    });
    start_live(&mut app);
    app.advance_clock(3_000);
    app.wait_for_toasts_to_clear();
    let views = |a: &AppHarness| a.h.rt.core().commit.view_commits();

    let (before, stats) = (views(&app), app.h.rt.retained_stats());
    for _ in 0..60 {
        app.pump();
    }
    let after = app.h.rt.retained_stats();
    assert!(after.splices >= stats.splices + 55, "the wave moved every frame: {stats:?} -> {after:?}");
    assert_eq!((views(&app), after.fallbacks), (before, stats.fallbacks), "and nothing else was drawn");

    // Changes made away from the ribbon's own buttons are still drawn.
    app.state().live.controller.set_microphone_muted(true);
    app.pump();
    app.pump();
    assert!(app.role("status", "Live · mic off").is_some(), "the pill says the microphone is off");
    app.click_key("live-ribbon-end");
    app.wait_until("Live ended", |a| {
        !a.state().live.controller.view().active && a.role("region", "Aiden Live").is_none()
    });
    for _ in 0..10 {
        app.pump();
    }
    let ended = app.h.rt.retained_stats();
    for _ in 0..30 {
        app.pump();
    }
    assert_eq!(app.h.rt.retained_stats().splices, ended.splices, "no wave is left running");
}
