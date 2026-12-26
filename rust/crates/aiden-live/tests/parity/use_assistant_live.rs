//! port-of: renderer/components/assistant/use-assistant-live.test.tsx

#![allow(
    clippy::field_reassign_with_default,
    clippy::disallowed_methods,
    clippy::unwrap_or_default,
    clippy::too_many_lines,
    clippy::type_complexity,
    clippy::await_holding_lock,
    clippy::explicit_counter_loop,
    reason = "parity test harness over the production controller"
)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_computer_use::platform::{ComputerUsePermissions, ComputerUseState, ComputerUseStatus};
use aiden_live::assistant_live_controller::{
    AssistantLiveApi, AssistantLiveCaption, AssistantLiveController, AssistantLiveDependencies, AssistantLiveError,
    AssistantLiveEvent, AssistantLiveMicrophonePermission, AssistantLiveSnapshot, CaptureContextPort, ComputerUsePort,
    DisplayFrameSourcePort, LiveCaptionDirection, LiveConnectionCue, LiveDisplaySources, LiveTurnState,
    MicrophoneStreamPort, MicrophoneTrackPort, PcmPlayer, PcmPlayerHandle, PcmPlayerPort, PlaybackBufferPort,
    PlaybackContextPort, PlaybackSourcePort, WorkletMessage, WorkletPort, assistant_live_runtime_error_detail,
    assistant_live_start_error_detail, reconcile_assistant_live_caption, seal_assistant_live_caption,
};
use aiden_live::assistant_live_parse::AssistantLiveStartIntent;
use aiden_live::live_session_bus::{BoxFuture, LiveSessionBus, LiveVoiceInput};
use aiden_live::live_voice_phrases::{LiveVoicePhraseKind, match_live_voice_phrase};
use aiden_live::media_core::{DisplayMediaStream, DisplayMediaTrack};
use aiden_live::signal::{AbortController, AbortSignal};

// ---------------------------------------------------------------------------------------------
// Test helpers.

pub(crate) async fn settle() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

async fn settle_until(mut condition: impl FnMut() -> bool, waiting_for: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if condition() {
            return;
        }
        if std::time::Instant::now() > deadline {
            panic!("Timed out waiting for {waiting_for}.");
        }
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[derive(Clone)]
struct Deferred<T> {
    sender: Arc<Mutex<Option<tokio::sync::oneshot::Sender<T>>>>,
    receiver: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<T>>>>,
}

impl<T: Send + 'static> Deferred<T> {
    fn new() -> Self {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        Self { sender: Arc::new(Mutex::new(Some(sender))), receiver: Arc::new(Mutex::new(Some(receiver))) }
    }

    fn resolve(&self, value: T) {
        if let Some(sender) = self.sender.lock().unwrap().take() {
            let _ = sender.send(value);
        }
    }

    fn future(&self) -> BoxFuture<T> {
        let receiver = self.receiver.lock().unwrap().take().expect("a deferred is awaited once");
        Box::pin(async move { receiver.await.expect("the deferred resolved") })
    }
}

#[derive(Default)]
struct FakeMicTrack {
    stopped: AtomicBool,
    latency: Mutex<Option<f64>>,
}

impl MicrophoneTrackPort for FakeMicTrack {
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
    fn latency(&self) -> Option<f64> {
        *self.latency.lock().unwrap()
    }
}

struct FakeMicStream(Vec<Arc<FakeMicTrack>>);

impl MicrophoneStreamPort for FakeMicStream {
    fn tracks(&self) -> Vec<Arc<dyn MicrophoneTrackPort>> {
        self.0.iter().map(|track| Arc::clone(track) as Arc<dyn MicrophoneTrackPort>).collect()
    }
}

struct FakeAudioNode {
    disconnected: AtomicBool,
}

impl FakeAudioNode {
    fn new() -> Arc<Self> {
        Arc::new(Self { disconnected: AtomicBool::new(false) })
    }
}

impl aiden_live::assistant_live_controller::AudioNodePort for FakeAudioNode {
    fn connect(&self, _to: &Arc<dyn aiden_live::assistant_live_controller::AudioNodePort>) {}
    fn disconnect(&self) {
        self.disconnected.store(true, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct FakeWorklet {
    handler: Mutex<Option<Arc<dyn Fn(WorkletMessage) + Send + Sync>>>,
    disconnected: AtomicBool,
}

impl FakeWorklet {
    fn emit_pcm(&self, data: Vec<u8>, captured_until: Option<f64>) {
        let handler = self.handler.lock().unwrap().clone();
        if let Some(handler) = handler {
            handler(WorkletMessage::Pcm { data, captured_until });
        }
    }
}

impl WorkletPort for FakeWorklet {
    fn connect(&self, _to: &Arc<dyn aiden_live::assistant_live_controller::AudioNodePort>) {}
    fn disconnect(&self) {
        self.disconnected.store(true, Ordering::SeqCst);
    }
    fn set_on_message(&self, handler: Option<Arc<dyn Fn(WorkletMessage) + Send + Sync>>) {
        *self.handler.lock().unwrap() = handler;
    }
}

type CloseHook = Arc<dyn Fn() -> BoxFuture<Result<(), String>> + Send + Sync>;

struct FakeCaptureContext {
    current_time: Mutex<f64>,
    closed: AtomicBool,
    resumed: AtomicBool,
    close_hook: Mutex<Option<CloseHook>>,
}

impl FakeCaptureContext {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            current_time: Mutex::new(0.0),
            closed: AtomicBool::new(false),
            resumed: AtomicBool::new(false),
            close_hook: Mutex::new(None),
        })
    }

    fn set_current_time(&self, time: f64) {
        *self.current_time.lock().unwrap() = time;
    }

    fn set_close_hook(&self, hook: CloseHook) {
        *self.close_hook.lock().unwrap() = Some(hook);
    }
}

impl CaptureContextPort for FakeCaptureContext {
    fn current_time(&self) -> f64 {
        *self.current_time.lock().unwrap()
    }
    fn create_media_stream_source(&self) -> Arc<dyn aiden_live::assistant_live_controller::AudioNodePort> {
        FakeAudioNode::new()
    }
    fn create_gain(&self) -> Arc<dyn aiden_live::assistant_live_controller::AudioNodePort> {
        FakeAudioNode::new()
    }
    fn destination(&self) -> Arc<dyn aiden_live::assistant_live_controller::AudioNodePort> {
        FakeAudioNode::new()
    }
    fn resume(&self) -> BoxFuture<Result<(), String>> {
        self.resumed.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
    fn close(&self) -> BoxFuture<Result<(), String>> {
        self.closed.store(true, Ordering::SeqCst);
        let hook = self.close_hook.lock().unwrap().clone();
        Box::pin(async move { if let Some(hook) = hook { hook().await } else { Ok(()) } })
    }
}

async fn settle_once() {
    tokio::task::yield_now().await;
}

// The recording player the hook tests used to observe session calls on the shared player.
pub(crate) struct RecordingPlayer {
    enqueues: AtomicUsize,
    pauses: AtomicUsize,
    resumes: AtomicUsize,
    closes: AtomicUsize,
}

impl RecordingPlayer {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            enqueues: AtomicUsize::new(0),
            pauses: AtomicUsize::new(0),
            resumes: AtomicUsize::new(0),
            closes: AtomicUsize::new(0),
        })
    }
}

impl PcmPlayerPort for RecordingPlayer {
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
    fn enqueue(&self, _pcm: Vec<u8>) {
        self.enqueues.fetch_add(1, Ordering::SeqCst);
    }
    fn pause_and_flush(&self) {
        self.pauses.fetch_add(1, Ordering::SeqCst);
    }
    fn resume(&self) {
        self.resumes.fetch_add(1, Ordering::SeqCst);
    }
    fn flush(&self) {}
    fn close(&self) -> BoxFuture<()> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    }
    fn prepare_output(&self, _device_id: String, _signal: AbortSignal) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Clone)]
pub(crate) struct TestWorld {
    inner: Arc<WorldInner>,
}

struct WorldInner {
    tracks: Mutex<Vec<Arc<FakeMicTrack>>>,
    contexts: Mutex<Vec<Arc<FakeCaptureContext>>>,
    worklets: Mutex<Vec<Arc<FakeWorklet>>>,
    player: Arc<RecordingPlayer>,
}

impl Default for TestWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl TestWorld {
    fn new() -> Self {
        Self {
            inner: Arc::new(WorldInner {
                tracks: Mutex::new(Vec::new()),
                contexts: Mutex::new(Vec::new()),
                worklets: Mutex::new(Vec::new()),
                player: RecordingPlayer::new(),
            }),
        }
    }

    fn new_track(&self) -> Arc<FakeMicTrack> {
        let track = Arc::new(FakeMicTrack::default());
        self.inner.tracks.lock().unwrap().push(Arc::clone(&track));
        track
    }

    fn new_context(&self) -> Arc<FakeCaptureContext> {
        let context = FakeCaptureContext::new();
        self.inner.contexts.lock().unwrap().push(Arc::clone(&context));
        context
    }

    fn new_worklet(&self) -> Arc<FakeWorklet> {
        let worklet = Arc::new(FakeWorklet::default());
        self.inner.worklets.lock().unwrap().push(Arc::clone(&worklet));
        worklet
    }

    fn tracks(&self) -> Vec<Arc<FakeMicTrack>> {
        self.inner.tracks.lock().unwrap().clone()
    }
    fn contexts(&self) -> Vec<Arc<FakeCaptureContext>> {
        self.inner.contexts.lock().unwrap().clone()
    }
    fn worklets(&self) -> Vec<Arc<FakeWorklet>> {
        self.inner.worklets.lock().unwrap().clone()
    }
    pub(crate) fn player(&self) -> Arc<RecordingPlayer> {
        Arc::clone(&self.inner.player)
    }
}

type StatusFn = Arc<dyn Fn() -> BoxFuture<Result<AssistantLiveSnapshot, String>> + Send + Sync>;
type StartFn = Arc<dyn Fn(AssistantLiveStartIntent) -> BoxFuture<Result<AssistantLiveSnapshot, String>> + Send + Sync>;
type StopFn = Arc<dyn Fn() -> BoxFuture<Result<AssistantLiveSnapshot, String>> + Send + Sync>;
type SendAudioFn = Arc<dyn Fn(String, Vec<u8>) -> BoxFuture<Result<bool, String>> + Send + Sync>;
type AuthorizeFn = Arc<dyn Fn() -> BoxFuture<Result<Option<String>, String>> + Send + Sync>;
type DisplaySourcesFn = Arc<dyn Fn() -> BoxFuture<Result<LiveDisplaySources, String>> + Send + Sync>;
type BindDisplayFn = Arc<dyn Fn(Option<String>) -> BoxFuture<Result<Option<String>, String>> + Send + Sync>;
type ReleaseDisplayFn = Arc<dyn Fn(String) -> BoxFuture<Result<bool, String>> + Send + Sync>;
type SendFrameFn = Arc<dyn Fn(String, Vec<u8>) -> BoxFuture<Result<bool, String>> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct TestApi {
    snapshot: Arc<Mutex<AssistantLiveSnapshot>>,
    handler: Arc<Mutex<Option<Arc<dyn Fn(AssistantLiveEvent) + Send + Sync>>>>,
    starts: Arc<AtomicUsize>,
    stops: Arc<AtomicUsize>,
    intents: Arc<Mutex<Vec<AssistantLiveStartIntent>>>,
    status_hook: Arc<Mutex<Option<StatusFn>>>,
    start_hook: Arc<Mutex<Option<StartFn>>>,
    stop_hook: Arc<Mutex<Option<StopFn>>>,
    send_audio_hook: Arc<Mutex<Option<SendAudioFn>>>,
    authorize_hook: Arc<Mutex<Option<AuthorizeFn>>>,
    display_sources_hook: Arc<Mutex<Option<DisplaySourcesFn>>>,
    bind_display_hook: Arc<Mutex<Option<BindDisplayFn>>>,
    release_display_hook: Arc<Mutex<Option<ReleaseDisplayFn>>>,
    send_frame_hook: Arc<Mutex<Option<SendFrameFn>>>,
    supports_bind: Arc<AtomicBool>,
    supports_frame: Arc<AtomicBool>,
}

impl TestApi {
    fn new() -> Self {
        Self {
            snapshot: Arc::new(Mutex::new(AssistantLiveSnapshot {
                available: true,
                reason: "available".to_owned(),
                model: Some("gemini-live-test".to_owned()),
                screen_share_allowed: None,
                session_id: None,
                state: "idle".to_owned(),
            })),
            handler: Arc::new(Mutex::new(None)),
            starts: Arc::new(AtomicUsize::new(0)),
            stops: Arc::new(AtomicUsize::new(0)),
            intents: Arc::new(Mutex::new(Vec::new())),
            status_hook: Arc::new(Mutex::new(None)),
            start_hook: Arc::new(Mutex::new(None)),
            stop_hook: Arc::new(Mutex::new(None)),
            send_audio_hook: Arc::new(Mutex::new(None)),
            authorize_hook: Arc::new(Mutex::new(None)),
            display_sources_hook: Arc::new(Mutex::new(None)),
            bind_display_hook: Arc::new(Mutex::new(None)),
            release_display_hook: Arc::new(Mutex::new(None)),
            send_frame_hook: Arc::new(Mutex::new(None)),
            supports_bind: Arc::new(AtomicBool::new(false)),
            supports_frame: Arc::new(AtomicBool::new(false)),
        }
    }

    fn set_status_hook(&self, hook: StatusFn) {
        *self.status_hook.lock().unwrap() = Some(hook);
    }
    fn set_start_hook(&self, hook: StartFn) {
        *self.start_hook.lock().unwrap() = Some(hook);
    }
    fn set_stop_hook(&self, hook: StopFn) {
        *self.stop_hook.lock().unwrap() = Some(hook);
    }
    fn set_send_audio_hook(&self, hook: SendAudioFn) {
        *self.send_audio_hook.lock().unwrap() = Some(hook);
    }
    fn set_authorize_hook(&self, hook: AuthorizeFn) {
        *self.authorize_hook.lock().unwrap() = Some(hook);
    }
    fn set_display_sources_hook(&self, hook: DisplaySourcesFn) {
        *self.display_sources_hook.lock().unwrap() = Some(hook);
    }
    fn set_bind_display_hook(&self, hook: BindDisplayFn) {
        self.supports_bind.store(true, Ordering::SeqCst);
        *self.bind_display_hook.lock().unwrap() = Some(hook);
    }
    fn set_release_display_hook(&self, hook: ReleaseDisplayFn) {
        *self.release_display_hook.lock().unwrap() = Some(hook);
    }
    fn set_send_frame_hook(&self, hook: SendFrameFn) {
        self.supports_frame.store(true, Ordering::SeqCst);
        *self.send_frame_hook.lock().unwrap() = Some(hook);
    }

    fn snapshot(&self) -> AssistantLiveSnapshot {
        self.snapshot.lock().unwrap().clone()
    }
    fn set_snapshot(&self, snapshot: AssistantLiveSnapshot) {
        *self.snapshot.lock().unwrap() = snapshot;
    }
    fn emit(&self, event: AssistantLiveEvent) {
        let handler = self.handler.lock().unwrap().clone();
        if let Some(handler) = handler {
            handler(event);
        }
    }
    fn starts(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }
    fn stops(&self) -> usize {
        self.stops.load(Ordering::SeqCst)
    }
    fn intents(&self) -> Vec<AssistantLiveStartIntent> {
        self.intents.lock().unwrap().clone()
    }
}

fn ok_snapshot(available: bool, reason: &str, state: &str, session_id: Option<&str>) -> AssistantLiveSnapshot {
    AssistantLiveSnapshot {
        available,
        reason: reason.to_owned(),
        model: available.then(|| "gemini-live-test".to_owned()),
        screen_share_allowed: None,
        session_id: session_id.map(str::to_owned),
        state: state.to_owned(),
    }
}

impl AssistantLiveApi for TestApi {
    fn status(&self) -> BoxFuture<Result<AssistantLiveSnapshot, String>> {
        if let Some(hook) = self.status_hook.lock().unwrap().clone() {
            return hook();
        }
        let snapshot = self.snapshot();
        Box::pin(async move { Ok(snapshot) })
    }

    fn authorize_computer_use(&self) -> Option<BoxFuture<Result<Option<String>, String>>> {
        if let Some(hook) = self.authorize_hook.lock().unwrap().clone() {
            return Some(hook());
        }
        Some(Box::pin(async { Ok(Some("test-authorization".to_owned())) }))
    }

    fn start(&self, intent: AssistantLiveStartIntent) -> BoxFuture<Result<AssistantLiveSnapshot, String>> {
        if let Some(hook) = self.start_hook.lock().unwrap().clone() {
            return hook(intent);
        }
        let api = self.clone();
        Box::pin(async move {
            api.intents.lock().unwrap().push(intent);
            let n = api.starts.fetch_add(1, Ordering::SeqCst) + 1;
            let mut snapshot = api.snapshot.lock().unwrap();
            snapshot.session_id = Some(format!("session-{n}"));
            snapshot.state = "open".to_owned();
            Ok(snapshot.clone())
        })
    }

    fn stop(&self) -> BoxFuture<Result<AssistantLiveSnapshot, String>> {
        if let Some(hook) = self.stop_hook.lock().unwrap().clone() {
            return hook();
        }
        let api = self.clone();
        Box::pin(async move {
            api.stops.fetch_add(1, Ordering::SeqCst);
            let mut snapshot = api.snapshot.lock().unwrap();
            snapshot.session_id = None;
            snapshot.state = "idle".to_owned();
            Ok(snapshot.clone())
        })
    }

    fn send_audio(&self, session_id: String, pcm: Vec<u8>) -> BoxFuture<Result<bool, String>> {
        if let Some(hook) = self.send_audio_hook.lock().unwrap().clone() {
            return hook(session_id, pcm);
        }
        Box::pin(async { Ok(true) })
    }

    fn display_sources(&self) -> BoxFuture<Result<LiveDisplaySources, String>> {
        if let Some(hook) = self.display_sources_hook.lock().unwrap().clone() {
            return hook();
        }
        Box::pin(async { Ok(LiveDisplaySources::Unavailable) })
    }

    fn supports_bind_display(&self) -> bool {
        self.supports_bind.load(Ordering::SeqCst)
    }

    fn bind_display(&self, source_id: Option<String>) -> BoxFuture<Result<Option<String>, String>> {
        if let Some(hook) = self.bind_display_hook.lock().unwrap().clone() {
            return hook(source_id);
        }
        Box::pin(async { Ok(None) })
    }

    fn release_display(&self, binding_id: String) -> BoxFuture<Result<bool, String>> {
        if let Some(hook) = self.release_display_hook.lock().unwrap().clone() {
            return hook(binding_id);
        }
        Box::pin(async { Ok(false) })
    }

    fn supports_send_frame(&self) -> bool {
        self.supports_frame.load(Ordering::SeqCst)
    }

    fn send_frame(&self, session_id: String, frame: Vec<u8>) -> BoxFuture<Result<bool, String>> {
        if let Some(hook) = self.send_frame_hook.lock().unwrap().clone() {
            return hook(session_id, frame);
        }
        Box::pin(async { Ok(false) })
    }

    fn subscribe(&self, handler: Arc<dyn Fn(AssistantLiveEvent) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        *self.handler.lock().unwrap() = Some(handler);
        Box::new(|| {})
    }
}

struct FakeComputerUse {
    status: Arc<dyn Fn() -> BoxFuture<Result<ComputerUseStatus, String>> + Send + Sync>,
    set_enabled: Option<Arc<dyn Fn() -> BoxFuture<Result<ComputerUseStatus, String>> + Send + Sync>>,
    request_permissions: Option<Arc<dyn Fn() -> BoxFuture<Result<ComputerUseStatus, String>> + Send + Sync>>,
}

impl ComputerUsePort for FakeComputerUse {
    fn status(&self) -> BoxFuture<Result<ComputerUseStatus, String>> {
        (self.status)()
    }
    fn set_enabled(&self) -> Option<BoxFuture<Result<ComputerUseStatus, String>>> {
        self.set_enabled.as_ref().map(|hook| hook())
    }
    fn request_permissions(&self) -> Option<BoxFuture<Result<ComputerUseStatus, String>>> {
        self.request_permissions.as_ref().map(|hook| hook())
    }
}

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

fn status_computer_use(
    enabled: bool,
    state: ComputerUseState,
    detail: &str,
    ready: bool,
    available: bool,
    can_request_permissions: bool,
) -> ComputerUseStatus {
    ComputerUseStatus {
        enabled,
        beta: true,
        state,
        detail: detail.to_owned(),
        ready,
        available,
        retryable: false,
        can_request_permissions,
        driver_version: None,
        permissions: ComputerUsePermissions { accessibility: None, screen_recording: None },
    }
}

fn ready_computer_use_port() -> Arc<dyn ComputerUsePort> {
    Arc::new(FakeComputerUse {
        status: Arc::new(|| Box::pin(async { Ok(ready_computer_use()) })),
        set_enabled: None,
        request_permissions: None,
    })
}

fn computer_use_with(status: ComputerUseStatus) -> Arc<dyn ComputerUsePort> {
    Arc::new(FakeComputerUse {
        status: Arc::new(move || {
            let status = status.clone();
            Box::pin(async move { Ok(status) })
        }),
        set_enabled: None,
        request_permissions: None,
    })
}

#[derive(Clone, Default)]
pub(crate) struct Options {
    pub(crate) world: TestWorld,
    pub(crate) api: Option<TestApi>,
    pub(crate) gemini_live: Option<bool>,
    pub(crate) platform: Option<String>,
    pub(crate) availability_refresh_ready: Option<bool>,
    pub(crate) availability_refresh_token: Option<u64>,
    pub(crate) ask_for_microphone: Option<Arc<dyn Fn() -> BoxFuture<Result<bool, String>> + Send + Sync>>,
    pub(crate) get_microphone_status: Option<Arc<dyn Fn() -> BoxFuture<Result<String, String>> + Send + Sync>>,
    pub(crate) get_user_media:
        Option<Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn MicrophoneStreamPort>, AssistantLiveError>> + Send + Sync>>,
    pub(crate) create_capture_context: Option<Arc<dyn Fn() -> Arc<dyn CaptureContextPort> + Send + Sync>>,
    pub(crate) create_worklet: Option<Arc<dyn Fn(&Arc<dyn CaptureContextPort>) -> Arc<dyn WorkletPort> + Send + Sync>>,
    pub(crate) load_worklet:
        Option<Arc<dyn Fn(&Arc<dyn CaptureContextPort>) -> BoxFuture<Result<(), String>> + Send + Sync>>,
    pub(crate) create_player: Option<Arc<dyn Fn() -> Arc<dyn PcmPlayerPort> + Send + Sync>>,
    pub(crate) prepare_audio_session:
        Option<Arc<dyn Fn(AbortSignal) -> BoxFuture<Result<(), AssistantLiveError>> + Send + Sync>>,
    pub(crate) play_connection_cue:
        Option<Arc<dyn Fn(LiveConnectionCue) -> BoxFuture<Result<(), String>> + Send + Sync>>,
    pub(crate) get_display_media:
        Option<Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>> + Send + Sync>>,
    pub(crate) create_display_frame_source: Option<
        Arc<
            dyn Fn(Arc<dyn DisplayMediaStream>) -> BoxFuture<Result<Arc<dyn DisplayFrameSourcePort>, String>>
                + Send
                + Sync,
        >,
    >,
    pub(crate) computer_use: Option<Arc<dyn ComputerUsePort>>,
    pub(crate) ordinary_busy_reason: Option<String>,
    pub(crate) utterance_quiet_ms: Option<u64>,
    pub(crate) setup_completed: bool,
    pub(crate) open_settings: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    pub(crate) session_bus: Option<LiveSessionBus>,
}

pub(crate) struct Fixture {
    controller: AssistantLiveController,
    world: TestWorld,
    api: TestApi,
    bus: LiveSessionBus,
}

impl Fixture {
    pub(crate) fn controller(&self) -> &AssistantLiveController {
        &self.controller
    }
    fn emit(&self, event: AssistantLiveEvent) {
        self.api.emit(event);
    }
    fn start_calls(&self) -> usize {
        self.api.starts()
    }
    fn stop_calls(&self) -> usize {
        self.api.stops()
    }
    fn worklets(&self) -> Vec<Arc<FakeWorklet>> {
        self.world.worklets()
    }
    fn contexts(&self) -> Vec<Arc<FakeCaptureContext>> {
        self.world.contexts()
    }
    fn tracks(&self) -> Vec<Arc<FakeMicTrack>> {
        self.world.tracks()
    }
    pub(crate) fn player(&self) -> Arc<RecordingPlayer> {
        self.world.player()
    }
    fn start_intents(&self) -> Vec<AssistantLiveStartIntent> {
        self.api.intents()
    }
    fn bus(&self) -> &LiveSessionBus {
        &self.bus
    }
    pub(crate) async fn refresh_availability(&self) {
        self.controller.refresh_availability();
        settle().await;
    }
    async fn refresh_api(&self) {
        self.controller.refresh_api().await;
        settle().await;
    }
    pub(crate) async fn unmount(&self) {
        self.controller.unmount().await;
        settle().await;
    }
}

pub(crate) async fn settle_until_ready_to_start(fixture: &Fixture) {
    settle_until(
        || {
            fixture.controller().available()
                && fixture.controller().microphone_permission() == AssistantLiveMicrophonePermission::Granted
        },
        "Live to be ready to start",
    )
    .await;
}

pub(crate) async fn mount_hook(options: Options) -> Fixture {
    let world = options.world.clone();
    let api = options.api.clone().unwrap_or_else(TestApi::new);
    let bus = options.session_bus.clone().unwrap_or_default();
    let default_world = world.clone();
    let get_user_media = options.get_user_media.unwrap_or_else(|| {
        let world = default_world.clone();
        Arc::new(move || {
            let track = world.new_track();
            Box::pin(async move { Ok(Arc::new(FakeMicStream(vec![track])) as Arc<dyn MicrophoneStreamPort>) })
        })
    });
    let default_world = world.clone();
    let create_capture_context = options.create_capture_context.unwrap_or_else(|| {
        let world = default_world.clone();
        Arc::new(move || world.new_context() as Arc<dyn CaptureContextPort>)
    });
    let default_world = world.clone();
    let create_worklet = options.create_worklet.unwrap_or_else(|| {
        let world = default_world.clone();
        Arc::new(move |_context: &Arc<dyn CaptureContextPort>| world.new_worklet() as Arc<dyn WorkletPort>)
    });
    let load_worklet = options.load_worklet.unwrap_or_else(|| Arc::new(|_| Box::pin(async { Ok(()) })));
    let default_player = world.player();
    let create_player = options.create_player.unwrap_or_else(move || {
        let player = Arc::clone(&default_player);
        Arc::new(move || Arc::clone(&player) as Arc<dyn PcmPlayerPort>)
    });
    let deps = AssistantLiveDependencies {
        gemini_live: options.gemini_live.unwrap_or(true),
        platform: options.platform.or_else(|| Some("darwin".to_owned())),
        availability_refresh_ready: options.availability_refresh_ready.unwrap_or(true),
        availability_refresh_token: options.availability_refresh_token.unwrap_or(0),
        api: Arc::new(api.clone()),
        ask_for_microphone: options.ask_for_microphone.unwrap_or_else(|| Arc::new(|| Box::pin(async { Ok(true) }))),
        get_microphone_status: options
            .get_microphone_status
            .unwrap_or_else(|| Arc::new(|| Box::pin(async { Ok("granted".to_owned()) }))),
        get_user_media,
        create_capture_context,
        create_worklet,
        load_worklet,
        create_player,
        prepare_audio_session: options.prepare_audio_session,
        play_connection_cue: options.play_connection_cue,
        get_display_media: options.get_display_media,
        create_display_frame_source: options.create_display_frame_source,
        computer_use: options.computer_use.unwrap_or_else(ready_computer_use_port),
        ordinary_busy_reason: options.ordinary_busy_reason,
        utterance_quiet_ms: options.utterance_quiet_ms,
        session_bus: bus.clone(),
        spawn: None,
        setup_completed: options.setup_completed,
        open_settings: options.open_settings,
    };
    let controller = AssistantLiveController::new(deps);
    settle().await;
    Fixture { controller, world, api, bus }
}

fn caption_event(session: &str, direction: LiveCaptionDirection, text: &str, final_: bool) -> AssistantLiveEvent {
    AssistantLiveEvent::Caption {
        session_id: session.to_owned(),
        direction,
        text: text.to_owned(),
        final_,
        finished: false,
    }
}

fn hear_user(text: &str) -> AssistantLiveEvent {
    caption_event("session-1", LiveCaptionDirection::Input, text, true)
}

fn hear_user_finished(text: &str) -> AssistantLiveEvent {
    AssistantLiveEvent::Caption {
        session_id: "session-1".to_owned(),
        direction: LiveCaptionDirection::Input,
        text: text.to_owned(),
        final_: true,
        finished: true,
    }
}

fn snapshot_event(snapshot: AssistantLiveSnapshot) -> AssistantLiveEvent {
    AssistantLiveEvent::Snapshot(snapshot)
}

fn live_audio(session: &str) -> AssistantLiveEvent {
    AssistantLiveEvent::Audio { session_id: session.to_owned(), pcm: vec![0, 0, 0, 0], sample_rate: 24_000 }
}

// ---------------------------------------------------------------------------------------------
// The 70 ported cases.

/// ts: Live device preparation failure prevents provider start and surfaces recovery
#[tokio::test]
async fn device_preparation_failure_prevents_provider_start_and_surfaces_recovery() {
    let mut options = Options::default();
    options.prepare_audio_session = Some(Arc::new(|_| {
        Box::pin(async { Err(AssistantLiveError::Device("Choose another output in Aiden Live settings.".to_owned())) })
    }));
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    settle().await;
    assert_eq!(fixture.start_calls(), 0);
    assert!(fixture.controller().error().unwrap_or_default().contains("Choose another output"));
    fixture.unmount().await;
}

/// ts: cancelling device preparation fences provider start
#[tokio::test]
async fn cancelling_device_preparation_fences_provider_start() {
    let pending = Deferred::<Result<(), AssistantLiveError>>::new();
    let pending_hook = pending.clone();
    let mut options = Options::default();
    options.prepare_audio_session = Some(Arc::new(move |_| pending_hook.future()));
    let fixture = mount_hook(options).await;
    settle().await;
    let controller = fixture.controller().clone();
    let starting = tokio::spawn(async move { controller.start().await });
    settle().await;
    fixture.controller().cancel_setup().await;
    pending.resolve(Ok(()));
    starting.await.unwrap();
    assert_eq!(fixture.start_calls(), 0);
    fixture.unmount().await;
}

/// ts: output preparation closes its context when cancelled during sink selection
#[tokio::test]
async fn output_preparation_closes_context_when_cancelled_during_sink_selection() {
    let pending = Deferred::<Result<(), String>>::new();
    let closed = Arc::new(AtomicBool::new(false));
    let context = Arc::new(FakePlaybackContext::new("running", Arc::default()));
    *context.shared.state.lock().unwrap() = "running".to_owned();
    let sink_pending = pending.clone();
    let closed_flag = Arc::clone(&closed);
    let context_handle = Arc::clone(&context);
    let player = PcmPlayerHandle::new(Arc::new(move || {
        *context_handle.shared.closed_override.lock().unwrap() = Some(Arc::clone(&closed_flag));
        Arc::new(SinkContext { sink: sink_pending.clone(), closed: Arc::clone(&closed_flag) })
            as Arc<dyn PlaybackContextPort>
    }));
    let abort = AbortController::new();
    let signal = abort.signal();
    let handle = player.clone();
    let preparing =
        tokio::spawn(async move { PcmPlayerPort::prepare_output(&handle, "speaker".to_owned(), signal).await });
    settle_once().await;
    abort.abort();
    pending.resolve(Ok(()));
    let result = preparing.await.unwrap();
    assert!(result.is_ok());
    assert!(closed.load(Ordering::SeqCst));
}

struct SinkContext {
    sink: Deferred<Result<(), String>>,
    closed: Arc<AtomicBool>,
}

impl PlaybackContextPort for SinkContext {
    fn state(&self) -> String {
        "running".to_owned()
    }
    fn set_sink_id(&self, _device_id: String) -> BoxFuture<Result<(), String>> {
        self.sink.future()
    }
    fn resume(&self) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn close(&self) -> BoxFuture<Result<(), String>> {
        let closed = Arc::clone(&self.closed);
        Box::pin(async move {
            closed.store(true, Ordering::SeqCst);
            Ok(())
        })
    }
    fn create_buffer(&self, _channels: usize, _length: usize, _sample_rate: u32) -> Arc<dyn PlaybackBufferPort> {
        unreachable!("no playback in this test")
    }
    fn create_source(&self) -> Arc<dyn PlaybackSourcePort> {
        unreachable!("no playback in this test")
    }
}

/// ts: connection cues wait for microphone readiness, deduplicate resume, and sound on stop
#[tokio::test]
async fn connection_cues_wait_for_microphone_readiness_deduplicate_resume_and_sound_on_stop() {
    let cues = Arc::new(Mutex::new(Vec::<LiveConnectionCue>::new()));
    let media = Deferred::<Result<Arc<dyn MicrophoneStreamPort>, String>>::new();
    let tracks: Arc<Mutex<Vec<Arc<FakeMicTrack>>>> = Arc::default();
    let user_media = media.clone();
    let tracks_hook = Arc::clone(&tracks);
    let cues_hook = Arc::clone(&cues);
    let mut options = Options::default();
    options.get_user_media = Some(Arc::new(move || {
        let user_media = user_media.clone();
        let tracks_hook = Arc::clone(&tracks_hook);
        Box::pin(async move {
            let stream = user_media.future().await?;
            let _ = &tracks_hook;
            Ok(stream)
        })
    }));
    options.play_connection_cue = Some(Arc::new(move |cue| {
        cues_hook.lock().unwrap().push(cue);
        Box::pin(async { Ok(()) })
    }));
    let fixture = mount_hook(options).await;
    settle_until_ready_to_start(&fixture).await;
    let controller = fixture.controller().clone();
    let starting = tokio::spawn(async move { controller.start().await });
    settle().await;
    assert!(cues.lock().unwrap().is_empty());
    let track = Arc::new(FakeMicTrack::default());
    tracks.lock().unwrap().push(Arc::clone(&track));
    media.resolve(Ok(Arc::new(FakeMicStream(vec![track]))));
    starting.await.unwrap();
    assert_eq!(fixture.start_calls(), 1);
    settle_until(|| !cues.lock().unwrap().is_empty(), "the connected cue").await;
    assert_eq!(*cues.lock().unwrap(), vec![LiveConnectionCue::Connected]);
    for state in ["resuming", "open", "open"] {
        fixture.emit(snapshot_event(ok_snapshot(true, "available", state, Some("session-1"))));
        settle().await;
    }
    assert_eq!(*cues.lock().unwrap(), vec![LiveConnectionCue::Connected]);
    fixture.controller().stop().await;
    settle_until(|| cues.lock().unwrap().len() > 1, "the disconnected cue").await;
    assert_eq!(*cues.lock().unwrap(), vec![LiveConnectionCue::Connected, LiveConnectionCue::Disconnected]);
    fixture.unmount().await;
}

/// ts: unexpected disconnect sounds once even if cue playback fails
#[tokio::test]
async fn unexpected_disconnect_sounds_once_even_if_cue_playback_fails() {
    let cues = Arc::new(Mutex::new(Vec::<LiveConnectionCue>::new()));
    let cues_hook = Arc::clone(&cues);
    let mut options = Options::default();
    options.play_connection_cue = Some(Arc::new(move |cue| {
        cues_hook.lock().unwrap().push(cue);
        Box::pin(async { Err("audio unavailable".to_owned()) })
    }));
    let fixture = mount_hook(options).await;
    settle_until_ready_to_start(&fixture).await;
    fixture.controller().start().await;
    settle_until(|| !cues.lock().unwrap().is_empty(), "the connected cue").await;
    fixture.emit(snapshot_event(ok_snapshot(true, "available", "disconnected", Some("session-1"))));
    settle().await;
    fixture.emit(snapshot_event(ok_snapshot(true, "available", "disconnected", None)));
    settle().await;
    assert_eq!(*cues.lock().unwrap(), vec![LiveConnectionCue::Connected, LiveConnectionCue::Disconnected]);
    assert!(!fixture.controller().microphone_active());
    fixture.unmount().await;
}

/// ts: provider refresh rechecks Live availability without remounting or reconnecting
#[tokio::test]
async fn provider_refresh_rechecks_live_availability_without_reconnecting() {
    let has_google_credential = Arc::new(AtomicBool::new(false));
    let status_calls = Arc::new(AtomicUsize::new(0));
    let status_hook = Arc::clone(&has_google_credential);
    let status_count = Arc::clone(&status_calls);
    let api = TestApi::new();
    api.set_status_hook(Arc::new(move || {
        let has = status_hook.load(Ordering::SeqCst);
        status_count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            Ok(if has {
                ok_snapshot(true, "available", "idle", None)
            } else {
                ok_snapshot(false, "missing_google_credential", "idle", None)
            })
        })
    }));
    let starts = Arc::new(AtomicUsize::new(0));
    let starts_hook = Arc::clone(&starts);
    api.set_start_hook(Arc::new(move |_intent| {
        starts_hook.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(ok_snapshot(true, "available", "open", Some("unexpected-session"))) })
    }));
    let mut options = Options::default();
    options.api = Some(api);
    options.availability_refresh_token = Some(1);
    let fixture = mount_hook(options).await;
    assert!(!fixture.controller().available());
    assert!(fixture.controller().availability_detail().contains("Connect Google with an API key"));
    has_google_credential.store(true, Ordering::SeqCst);
    fixture.refresh_availability().await;
    assert_eq!(status_calls.load(Ordering::SeqCst), 2);
    assert!(fixture.controller().available());
    assert!(fixture.controller().availability_detail().contains("Approved model: gemini-live-test"));
    assert_eq!(starts.load(Ordering::SeqCst), 0, "a credential refresh must never start Live");
    assert!(!fixture.controller().active());
    fixture.unmount().await;
}

/// ts: fixed provider-start diagnostics remain actionable without exposing raw detail
#[test]
fn fixed_provider_start_diagnostics_remain_actionable_without_raw_detail() {
    let message = "Error invoking remote method: Google Live quota is unavailable for this API key or project. Check its usage tier and billing.";
    assert_eq!(assistant_live_start_error_detail(&AssistantLiveError::Message(message.to_owned())), message);
    let network_message = "Error invoking remote method: Aiden could not establish a connection to Google Live. Check your network, VPN, or firewall and try again.";
    assert_eq!(
        assistant_live_start_error_detail(&AssistantLiveError::Message(network_message.to_owned())),
        network_message
    );
    assert_eq!(
        assistant_live_start_error_detail(&AssistantLiveError::Message(
            "wss://private.example?key=SECRET provider internals".to_owned()
        )),
        "Live could not start. Nothing is capturing; try again when you’re ready."
    );
}

/// ts: runtime diagnostics preserve fixed actionable categories without raw detail
#[test]
fn runtime_diagnostics_preserve_fixed_categories_without_raw_detail() {
    assert!(assistant_live_runtime_error_detail("idle_timeout").to_lowercase().contains("stopped responding"));
    assert!(assistant_live_runtime_error_detail("malformed_server_event").to_lowercase().contains("unsupported event"));
    assert_eq!(
        assistant_live_runtime_error_detail("private-provider-secret"),
        "The Live session encountered a provider error."
    );
}

/// ts: an availability refresh begun during start cannot overwrite the opened session
#[tokio::test]
async fn availability_refresh_during_start_cannot_overwrite_opened_session() {
    let stale_status = Deferred::<Result<AssistantLiveSnapshot, String>>::new();
    let opening = Deferred::<Result<AssistantLiveSnapshot, String>>::new();
    let status_calls = Arc::new(AtomicUsize::new(0));
    let current = Arc::new(Mutex::new(ok_snapshot(true, "available", "idle", None)));
    let api = TestApi::new();
    let status_count = Arc::clone(&status_calls);
    let stale_hook = stale_status.clone();
    let current_status = Arc::clone(&current);
    api.set_status_hook(Arc::new(move || {
        let n = status_count.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 2 {
            stale_hook.future()
        } else {
            let current = current_status.lock().unwrap().clone();
            Box::pin(async move { Ok(current) })
        }
    }));
    let current_hook = Arc::clone(&current);
    let opening_hook = opening.clone();
    api.set_start_hook(Arc::new(move |_intent| {
        let current_hook = Arc::clone(&current_hook);
        let opening_hook = opening_hook.clone();
        Box::pin(async move {
            let next = opening_hook.future().await?;
            *current_hook.lock().unwrap() = next.clone();
            Ok(next)
        })
    }));
    let current_stop = Arc::clone(&current);
    api.set_stop_hook(Arc::new(move || {
        let current_stop = Arc::clone(&current_stop);
        Box::pin(async move {
            let mut current = current_stop.lock().unwrap();
            current.session_id = None;
            current.state = "idle".to_owned();
            Ok(current.clone())
        })
    }));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    let controller = fixture.controller().clone();
    let starting = tokio::spawn(async move { controller.start().await });
    settle().await;
    fixture.refresh_availability().await;
    assert_eq!(status_calls.load(Ordering::SeqCst), 2);
    opening.resolve(Ok(ok_snapshot(true, "available", "open", Some("fresh-session"))));
    starting.await.unwrap();
    settle().await;
    assert!(fixture.controller().active());
    stale_status.resolve(Ok(ok_snapshot(true, "available", "idle", None)));
    settle().await;
    assert!(fixture.controller().active(), "the stale idle status must not hide Stop while main remains live");
    fixture.controller().stop().await;
    fixture.unmount().await;
}

/// ts: an availability refresh begun during stop cannot restore a stale open session
#[tokio::test]
async fn availability_refresh_during_stop_cannot_restore_stale_open_session() {
    let stale_open_status = Deferred::<Result<AssistantLiveSnapshot, String>>::new();
    let stopping_main = Deferred::<()>::new();
    let status_calls = Arc::new(AtomicUsize::new(0));
    let current = Arc::new(Mutex::new(ok_snapshot(true, "available", "idle", None)));
    let api = TestApi::new();
    let status_count = Arc::clone(&status_calls);
    let stale_hook = stale_open_status.clone();
    let current_status = Arc::clone(&current);
    api.set_status_hook(Arc::new(move || {
        let n = status_count.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 2 {
            stale_hook.future()
        } else {
            let current = current_status.lock().unwrap().clone();
            Box::pin(async move { Ok(current) })
        }
    }));
    let current_start = Arc::clone(&current);
    api.set_start_hook(Arc::new(move |_intent| {
        let current_start = Arc::clone(&current_start);
        Box::pin(async move {
            let mut current = current_start.lock().unwrap();
            current.session_id = Some("closing-session".to_owned());
            current.state = "open".to_owned();
            Ok(current.clone())
        })
    }));
    let current_stop = Arc::clone(&current);
    let stopping = stopping_main.clone();
    let first_stop = Arc::new(AtomicBool::new(true));
    api.set_stop_hook(Arc::new(move || {
        let current_stop = Arc::clone(&current_stop);
        let stopping = stopping.clone();
        let first_stop = Arc::clone(&first_stop);
        Box::pin(async move {
            if first_stop.swap(false, Ordering::SeqCst) {
                stopping.future().await;
            }
            let mut current = current_stop.lock().unwrap();
            current.session_id = None;
            current.state = "idle".to_owned();
            Ok(current.clone())
        })
    }));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    settle().await;
    assert!(fixture.controller().active());
    let controller = fixture.controller().clone();
    let stopping = tokio::spawn(async move { controller.stop().await });
    settle().await;
    fixture.refresh_availability().await;
    assert_eq!(status_calls.load(Ordering::SeqCst), 2);
    stopping_main.resolve(());
    stopping.await.unwrap();
    settle().await;
    assert!(!fixture.controller().active());
    stale_open_status.resolve(Ok(ok_snapshot(true, "available", "open", Some("closing-session"))));
    settle().await;
    assert!(!fixture.controller().active(), "a stale open status must not restore Live after Stop is confirmed");
    fixture.unmount().await;
}

/// ts: Computer Use restores the one-time setup opt in after readiness is revalidated
#[tokio::test]
async fn computer_use_restores_one_time_setup_opt_in_after_readiness_revalidated() {
    let fixture = mount_hook(Options::default()).await;
    assert!(fixture.controller().computer_use_enabled());
    assert!(fixture.controller().computer_use_ready());
    assert!(fixture.controller().computer_use_detail().contains("Accessibility and Screen Recording"));
    fixture.controller().start().await;
    assert_eq!(
        fixture.start_intents(),
        vec![AssistantLiveStartIntent {
            microphone: true,
            screen: Some(false),
            computer_use_authorization: Some("test-authorization".to_owned()),
        }]
    );
    fixture.controller().stop().await;
    fixture.controller().set_computer_use(false).await;
    settle().await;
    assert!(!fixture.controller().computer_use_enabled());
    fixture.unmount().await;
}

/// ts: cancelling while Computer Use authorization is pending never starts Live
#[tokio::test]
async fn cancelling_while_computer_use_authorization_pending_never_starts_live() {
    let authorization = Deferred::<Result<Option<String>, String>>::new();
    let starts = Arc::new(AtomicUsize::new(0));
    let api = TestApi::new();
    let auth_hook = authorization.clone();
    api.set_authorize_hook(Arc::new(move || auth_hook.future()));
    let starts_hook = Arc::clone(&starts);
    api.set_start_hook(Arc::new(move |_intent| {
        starts_hook.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(ok_snapshot(true, "available", "open", Some("must-not-start"))) })
    }));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    let controller = fixture.controller().clone();
    let starting = tokio::spawn(async move { controller.start().await });
    settle().await;
    assert!(fixture.controller().busy());
    fixture.controller().cancel_setup().await;
    authorization.resolve(Ok(Some("late-authorization".to_owned())));
    starting.await.unwrap();
    assert_eq!(starts.load(Ordering::SeqCst), 0, "cancelled authorization must be fenced before provider start");
    assert!(!fixture.controller().active());
    fixture.unmount().await;
}

/// ts: Computer Use cannot be enabled when the global helper is unavailable
#[tokio::test]
async fn computer_use_cannot_be_enabled_when_global_helper_unavailable() {
    let unavailable = status_computer_use(
        false,
        ComputerUseState::Disabled,
        "Turn on the Computer Use beta to make it available in individual chats.",
        false,
        false,
        false,
    );
    let mut options = Options::default();
    options.computer_use = Some(computer_use_with(unavailable));
    let fixture = mount_hook(options).await;
    assert!(!fixture.controller().computer_use_ready());
    assert!(fixture.controller().computer_use_detail().contains("Turn on the Computer Use beta"));
    fixture.controller().set_computer_use(true).await;
    assert!(!fixture.controller().computer_use_enabled());
    fixture.unmount().await;
}

/// ts: Linux Live is ready with a Google key alone and starts voice-only
#[tokio::test]
async fn linux_live_ready_with_google_key_alone_and_starts_voice_only() {
    let unsupported = status_computer_use(
        false,
        ComputerUseState::Unsupported,
        "Computer Use is not included on this platform.",
        false,
        false,
        false,
    );
    let mut options = Options::default();
    options.platform = Some("linux".to_owned());
    options.get_microphone_status = Some(Arc::new(|| Box::pin(async { Ok("unknown".to_owned()) })));
    options.computer_use = Some(computer_use_with(unsupported));
    let fixture = mount_hook(options).await;
    let live = fixture.controller();
    assert_eq!(live.microphone_permission(), AssistantLiveMicrophonePermission::Granted);
    assert!(live.microphone_permission_detail().contains("Linux doesn’t ask apps for microphone permission"));
    assert!(!live.computer_use_offered());
    assert!(live.setup_complete());
    assert_eq!(live.start_blocked_reason(), None);
    live.start().await;
    settle().await;
    assert_eq!(
        fixture.start_intents(),
        vec![AssistantLiveStartIntent { microphone: true, screen: Some(false), computer_use_authorization: None }]
    );
    assert!(fixture.controller().microphone_active());
    fixture.unmount().await;
}

/// ts: an unreadable microphone status still blocks Live on a Mac
#[tokio::test]
async fn unreadable_microphone_status_still_blocks_live_on_a_mac() {
    let mut options = Options::default();
    options.platform = Some("darwin".to_owned());
    options.get_microphone_status = Some(Arc::new(|| Box::pin(async { Ok("unknown".to_owned()) })));
    let fixture = mount_hook(options).await;
    assert_eq!(fixture.controller().microphone_permission(), AssistantLiveMicrophonePermission::Unavailable);
    assert!(!fixture.controller().setup_complete());
    fixture.controller().start().await;
    assert_eq!(fixture.start_calls(), 0);
    fixture.unmount().await;
}

/// ts: a Mac without Computer Use set up can still start Live without screen actions
#[tokio::test]
async fn mac_without_computer_use_can_start_live_without_screen_actions() {
    let not_ready = status_computer_use(
        false,
        ComputerUseState::Disabled,
        "Turn on the Computer Use beta to make it available in individual chats.",
        false,
        false,
        false,
    );
    let mut options = Options::default();
    options.platform = Some("darwin".to_owned());
    options.computer_use = Some(computer_use_with(not_ready));
    let fixture = mount_hook(options).await;
    assert!(fixture.controller().computer_use_offered());
    assert!(!fixture.controller().computer_use_enabled());
    assert!(fixture.controller().setup_complete());
    fixture.controller().start().await;
    assert_eq!(
        fixture.start_intents(),
        vec![AssistantLiveStartIntent { microphone: true, screen: Some(false), computer_use_authorization: None }]
    );
    fixture.unmount().await;
}

/// ts: mounted Live hook allows readiness review but blocks start during an ordinary collision
#[tokio::test]
async fn mounted_live_hook_allows_readiness_review_but_blocks_start_during_collision() {
    for reason in [
        "Finish or stop the current Aiden response before starting Live.",
        "Decide the pending automation approval before starting Live.",
    ] {
        let mut options = Options::default();
        options.ordinary_busy_reason = Some(reason.to_owned());
        let fixture = mount_hook(options).await;
        fixture.controller().set_setup_open(true).await;
        fixture.controller().start().await;
        settle().await;
        assert!(fixture.controller().setup_open());
        assert_eq!(fixture.start_calls(), 0);
        assert_eq!(fixture.controller().start_blocked_reason().as_deref(), Some(reason));
        fixture.unmount().await;
    }
}

/// ts: a gate-revocation terminal snapshot stops local media and leaves manual restart
#[tokio::test]
async fn gate_revocation_terminal_snapshot_stops_local_media_and_leaves_manual_restart() {
    let fixture = mount_hook(Options::default()).await;
    fixture.controller().start().await;
    settle().await;
    assert!(fixture.contexts()[0].resumed.load(Ordering::SeqCst));
    assert!(fixture.controller().microphone_active());
    fixture.emit(caption_event("session-1", LiveCaptionDirection::Output, "Session-only caption", true));
    assert_eq!(fixture.controller().captions().len(), 1);
    fixture.emit(snapshot_event(ok_snapshot(true, "available", "closed", Some("session-1"))));
    settle().await;
    assert!(!fixture.controller().active());
    assert!(fixture.controller().visible());
    assert!(!fixture.controller().reconnect_required());
    assert!(!fixture.controller().microphone_active());
    assert!(fixture.controller().captions().is_empty());
    assert!(fixture.tracks()[0].stopped.load(Ordering::SeqCst));
    assert_eq!(fixture.start_calls(), 1, "a terminal event must never auto-restart Live");
    fixture.unmount().await;
}

/// ts: successful Stop clears session-only captions after main confirms termination
#[tokio::test]
async fn successful_stop_clears_session_only_captions_after_main_confirms() {
    let fixture = mount_hook(Options::default()).await;
    fixture.controller().start().await;
    settle().await;
    fixture.emit(caption_event("session-1", LiveCaptionDirection::Input, "Do not retain me", true));
    assert_eq!(fixture.controller().captions().len(), 1);
    fixture.controller().stop().await;
    settle().await;
    assert!(fixture.controller().captions().is_empty());
    fixture.unmount().await;
}

/// ts: enabled experimental Live stays visible but blocked for unavailable model and microphone permission
#[tokio::test]
async fn enabled_experimental_live_stays_visible_but_blocked_for_unavailable_model_and_microphone_permission() {
    let api = TestApi::new();
    api.set_snapshot(ok_snapshot(false, "missing_google_credential", "idle", None));
    api.set_start_hook(Arc::new(|_| Box::pin(async { Err("must not start".to_owned()) })));
    api.set_stop_hook(Arc::new(|| {
        Box::pin(async { Ok(ok_snapshot(false, "missing_google_credential", "idle", None)) })
    }));
    let mut options = Options::default();
    options.api = Some(api);
    let unavailable_fixture = mount_hook(options).await;
    assert!(unavailable_fixture.controller().visible());
    assert!(!unavailable_fixture.controller().available());
    assert!(unavailable_fixture.controller().start_blocked_reason().unwrap_or_default().contains("Connect Google"));
    // React scheduled `setSetupOpen(true)` for the next render; awaiting the blocked start adds
    // no render, so the committed view still shows setup closed and nothing started.
    let opening = unavailable_fixture.controller().set_setup_open(true);
    unavailable_fixture.controller().start().await;
    assert!(!unavailable_fixture.controller().setup_open());
    drop(opening);
    unavailable_fixture.unmount().await;

    let mut options = Options::default();
    options.get_microphone_status = Some(Arc::new(|| Box::pin(async { Ok("denied".to_owned()) })));
    options.platform = Some("darwin".to_owned());
    let denied_fixture = mount_hook(options).await;
    assert_eq!(denied_fixture.controller().microphone_permission(), AssistantLiveMicrophonePermission::Denied);
    assert!(!denied_fixture.controller().microphone_permission_ready());
    assert!(denied_fixture.controller().start_blocked_reason().unwrap_or_default().contains("System Settings"));
    denied_fixture.controller().start().await;
    assert_eq!(denied_fixture.start_calls(), 0);
    denied_fixture.unmount().await;

    let mut options = Options::default();
    options.get_microphone_status = Some(Arc::new(|| Box::pin(async { Ok("denied".to_owned()) })));
    options.platform = Some("linux".to_owned());
    let linux_denied_fixture = mount_hook(options).await;
    let reason = linux_denied_fixture.controller().start_blocked_reason().unwrap_or_default();
    assert!(reason.contains("your system settings"));
    assert!(!reason.contains("System Settings"));
    linux_denied_fixture.unmount().await;
}

/// ts: a busy setup close transition aborts pending microphone permission and stops main
#[tokio::test]
async fn busy_setup_close_aborts_pending_microphone_permission_and_stops_main() {
    let permission = Deferred::<Result<bool, String>>::new();
    let permission_hook = permission.clone();
    let mut options = Options::default();
    options.ask_for_microphone = Some(Arc::new(move || permission_hook.future()));
    let fixture = mount_hook(options).await;
    settle().await;
    fixture.controller().set_setup_open(true).await;
    let controller = fixture.controller().clone();
    let starting = tokio::spawn(async move { controller.start().await });
    for _ in 0..3 {
        if fixture.controller().busy() {
            break;
        }
        settle().await;
    }
    assert!(fixture.controller().busy());
    fixture.controller().set_setup_open(false).await;
    permission.resolve(Ok(true));
    starting.await.unwrap();
    settle().await;
    assert!(fixture.stop_calls() >= 1);
    assert!(fixture.tracks().is_empty(), "cancelled permission must not proceed to getUserMedia");
    assert!(!fixture.controller().active());
    fixture.unmount().await;
}

/// ts: controlled resumption drops playback while preserving and resuming the microphone graph
#[tokio::test]
async fn controlled_resumption_drops_playback_while_preserving_and_resuming_microphone_graph() {
    let fixture = mount_hook(Options::default()).await;
    fixture.controller().start().await;
    settle().await;
    assert!(fixture.controller().microphone_active());
    let resume_count_before = fixture.player().resumes.load(Ordering::SeqCst);
    fixture.emit(snapshot_event(ok_snapshot(true, "available", "resuming", Some("session-1"))));
    assert_eq!(fixture.player().pauses.load(Ordering::SeqCst), 1);
    assert!(!fixture.tracks()[0].stopped.load(Ordering::SeqCst));
    fixture.emit(snapshot_event(ok_snapshot(true, "available", "open", Some("session-1"))));
    assert_eq!(fixture.player().resumes.load(Ordering::SeqCst), resume_count_before + 1);
    assert!(fixture.controller().microphone_active());
    fixture.unmount().await;
}

/// ts: a busy setup close transition aborts pending worklet setup and releases its microphone
#[tokio::test]
async fn busy_setup_close_aborts_pending_worklet_setup_and_releases_microphone() {
    let worklet_load = Deferred::<Result<(), String>>::new();
    let load_hook = worklet_load.clone();
    let mut options = Options::default();
    options.load_worklet = Some(Arc::new(move |_| load_hook.future()));
    let fixture = mount_hook(options).await;
    fixture.controller().set_setup_open(true).await;
    let controller = fixture.controller().clone();
    let starting = tokio::spawn(async move { controller.start().await });
    settle().await;
    assert_eq!(fixture.tracks().len(), 1);
    fixture.controller().set_setup_open(false).await;
    worklet_load.resolve(Ok(()));
    starting.await.unwrap();
    settle().await;
    assert!(fixture.tracks()[0].stopped.load(Ordering::SeqCst));
    assert!(!fixture.controller().microphone_active());
    assert!(fixture.stop_calls() >= 1);
    fixture.unmount().await;
}

/// ts: old audio rejection cannot tear down replacement media and reconnect never auto-starts
#[tokio::test]
async fn old_audio_rejection_cannot_tear_down_replacement_media_and_reconnect_never_auto_starts() {
    let old_send = Deferred::<Result<bool, String>>::new();
    let api = TestApi::new();
    let starts = Arc::new(AtomicUsize::new(0));
    let sends = Arc::new(AtomicUsize::new(0));
    let starts_hook = Arc::clone(&starts);
    api.set_start_hook(Arc::new(move |_intent| {
        let n = starts_hook.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { Ok(ok_snapshot(true, "available", "open", Some(&format!("replacement-{n}")))) })
    }));
    api.set_stop_hook(Arc::new(|| Box::pin(async { Ok(ok_snapshot(true, "available", "idle", None)) })));
    let sends_hook = Arc::clone(&sends);
    let old_send_hook = old_send.clone();
    api.set_send_audio_hook(Arc::new(move |_session, _pcm| {
        let n = sends_hook.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 { old_send_hook.future() } else { Box::pin(async { Ok(true) }) }
    }));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    fixture.worklets()[0].emit_pcm(vec![0, 0], None);
    settle().await;
    fixture.controller().stop().await;
    fixture.controller().start().await;
    let replacement_track = Arc::clone(&fixture.tracks()[1]);
    old_send.resolve(Err("old request rejected".to_owned()));
    settle().await;
    assert!(!replacement_track.stopped.load(Ordering::SeqCst), "old rejection cannot stop replacement capture");
    fixture.emit(AssistantLiveEvent::ReconnectRequired {
        session_id: "replacement-2".to_owned(),
        reason: "unexpected_disconnect".to_owned(),
    });
    settle().await;
    assert_eq!(starts.load(Ordering::SeqCst), 2, "reconnect is explicit and must not call start");
    assert!(fixture.controller().reconnect_required());
    assert!(!fixture.controller().active());
    fixture.unmount().await;
}

/// ts: audio rejection stops capture and the provider session instead of claiming to listen
#[tokio::test]
async fn audio_rejection_stops_capture_and_provider_session_instead_of_claiming_to_listen() {
    let snapshot = Arc::new(Mutex::new(ok_snapshot(true, "available", "idle", None)));
    let starts = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let api = TestApi::new();
    let snapshot_start = Arc::clone(&snapshot);
    let starts_hook = Arc::clone(&starts);
    api.set_start_hook(Arc::new(move |_intent| {
        let n = starts_hook.fetch_add(1, Ordering::SeqCst) + 1;
        let mut current = snapshot_start.lock().unwrap();
        current.session_id = Some(format!("audio-failure-{n}"));
        current.state = "open".to_owned();
        let result = current.clone();
        drop(current);
        Box::pin(async move { Ok(result) })
    }));
    let snapshot_stop = Arc::clone(&snapshot);
    let stops_hook = Arc::clone(&stops);
    api.set_stop_hook(Arc::new(move || {
        stops_hook.fetch_add(1, Ordering::SeqCst);
        {
            let mut current = snapshot_stop.lock().unwrap();
            current.session_id = None;
            current.state = "idle".to_owned();
        }
        Box::pin(async { Ok(ok_snapshot(false, "live_model_unverified", "idle", None)) })
    }));
    let snapshot_status = Arc::clone(&snapshot);
    api.set_status_hook(Arc::new(move || {
        let snapshot = snapshot_status.lock().unwrap().clone();
        Box::pin(async move { Ok(snapshot) })
    }));
    api.set_send_audio_hook(Arc::new(|_, _| Box::pin(async { Ok(false) })));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    fixture.worklets()[0].emit_pcm(vec![0; 640], None);
    settle().await;
    settle().await;
    assert!(!fixture.controller().microphone_active());
    assert!(!fixture.controller().active());
    assert!(fixture.tracks()[0].stopped.load(Ordering::SeqCst));
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert!(fixture.controller().error().unwrap_or_default().to_lowercase().contains("audio could not be sent"));
    assert!(fixture.controller().available(), "recovery re-reads authoritative status");
    fixture.controller().start().await;
    settle().await;
    assert_eq!(starts.load(Ordering::SeqCst), 2, "Live can restart without an unrelated providers refresh");
    assert!(fixture.controller().active());
    fixture.unmount().await;
}

/// ts: microphone activity is measured locally, throttled, and reset on Stop
#[tokio::test]
async fn microphone_activity_is_measured_locally_throttled_and_reset_on_stop() {
    let fixture = mount_hook(Options::default()).await;
    fixture.controller().start().await;
    let old_worklet = fixture.worklets()[0].clone();
    let mut data = vec![0u8; 640];
    for chunk in data.as_chunks_mut::<2>().0 {
        chunk.copy_from_slice(&8_192i16.to_le_bytes());
    }
    fixture.worklets()[0].emit_pcm(data.clone(), None);
    settle().await;
    assert!(fixture.controller().microphone_level() > 0.7);
    fixture.controller().stop().await;
    settle().await;
    assert_eq!(fixture.controller().microphone_level(), 0.0);
    old_worklet.emit_pcm(data, None);
    settle().await;
    assert_eq!(
        fixture.controller().microphone_level(),
        0.0,
        "stale post-teardown PCM cannot restore microphone activity"
    );
    fixture.unmount().await;
}

/// ts: local microphone activity keeps decaying while four audio sends are backpressured
#[tokio::test]
async fn local_microphone_activity_keeps_decaying_while_four_audio_sends_are_backpressured() {
    let pending_sends: Arc<Mutex<Vec<Deferred<Result<bool, String>>>>> = Arc::default();
    let api = TestApi::new();
    let sends_hook = Arc::clone(&pending_sends);
    api.set_send_audio_hook(Arc::new(move |_session, _pcm| {
        let deferred = Deferred::<Result<bool, String>>::new();
        sends_hook.lock().unwrap().push(deferred.clone());
        deferred.future()
    }));
    api.set_start_hook(Arc::new(|_| {
        Box::pin(async { Ok(ok_snapshot(true, "available", "open", Some("meter-backpressure"))) })
    }));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    let mut signal = vec![0u8; 640];
    for chunk in signal.as_chunks_mut::<2>().0 {
        chunk.copy_from_slice(&8_192i16.to_le_bytes());
    }
    for _ in 0..4 {
        fixture.worklets()[0].emit_pcm(signal.clone(), None);
    }
    settle().await;
    let loud_level = fixture.controller().microphone_level();
    assert_eq!(pending_sends.lock().unwrap().len(), 4);
    for _ in 0..4 {
        fixture.worklets()[0].emit_pcm(vec![0; 640], None);
    }
    settle().await;
    assert!(fixture.controller().microphone_level() < loud_level);
    let pending: Vec<Deferred<Result<bool, String>>> = pending_sends.lock().unwrap().clone();
    for deferred in pending {
        deferred.resolve(Ok(true));
    }
    fixture.unmount().await;
}

/// ts: a muted microphone sends Live silence and shows no level until unmuted, and a new session starts unmuted
#[tokio::test]
async fn muted_microphone_sends_silence_shows_no_level_until_unmuted_and_new_session_starts_unmuted() {
    let sent: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let starts = Arc::new(AtomicUsize::new(0));
    let api = TestApi::new();
    let starts_hook = Arc::clone(&starts);
    api.set_start_hook(Arc::new(move |_| {
        let n = starts_hook.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { Ok(ok_snapshot(true, "available", "open", Some(&format!("mute-{n}")))) })
    }));
    let sent_hook = Arc::clone(&sent);
    api.set_send_audio_hook(Arc::new(move |_session, pcm| {
        sent_hook.lock().unwrap().push(pcm);
        Box::pin(async { Ok(true) })
    }));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    let loud = || {
        let mut data = vec![0u8; 640];
        for chunk in data.as_chunks_mut::<2>().0 {
            chunk.copy_from_slice(&8_192i16.to_le_bytes());
        }
        data
    };
    fixture.controller().set_microphone_muted(true);
    settle().await;
    assert!(fixture.controller().microphone_muted());
    fixture.worklets()[0].emit_pcm(loud(), None);
    settle().await;
    assert_eq!(sent.lock().unwrap().len(), 1, "Live keeps receiving audio so it hears the user stop");
    assert!(sent.lock().unwrap()[0].iter().all(|&byte| byte == 0), "muted audio is silence");
    assert_eq!(fixture.controller().microphone_level(), 0.0);
    fixture.controller().set_microphone_muted(false);
    settle().await;
    for _ in 0..3 {
        fixture.worklets()[0].emit_pcm(loud(), None);
    }
    settle().await;
    let sent_now = sent.lock().unwrap().clone();
    assert!(sent_now.get(1).is_some_and(|frame| frame.iter().any(|&byte| byte != 0)));
    assert!(fixture.controller().microphone_level() > 0.7);
    fixture.controller().set_microphone_muted(true);
    fixture.controller().stop().await;
    fixture.controller().start().await;
    assert!(!fixture.controller().microphone_muted());
    fixture.unmount().await;
}

// ---------------------------------------------------------------------------------------------
// PcmPlayer tests.

struct PlaybackShared {
    played: Mutex<Vec<usize>>,
    sources: AtomicUsize,
    starts: AtomicUsize,
    stops: AtomicUsize,
    ended: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    state: Mutex<String>,
    closed: AtomicBool,
    closed_override: Mutex<Option<Arc<AtomicBool>>>,
}

impl Default for PlaybackShared {
    fn default() -> Self {
        Self {
            played: Mutex::new(Vec::new()),
            sources: AtomicUsize::new(0),
            starts: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
            ended: Mutex::new(None),
            state: Mutex::new("running".to_owned()),
            closed: AtomicBool::new(false),
            closed_override: Mutex::new(None),
        }
    }
}

struct FakePlaybackContext {
    shared: Arc<PlaybackShared>,
}

impl FakePlaybackContext {
    fn new(state: &str, shared: Arc<PlaybackShared>) -> Self {
        *shared.state.lock().unwrap() = state.to_owned();
        Self { shared }
    }
}

struct FakePlaybackBuffer;

impl PlaybackBufferPort for FakePlaybackBuffer {
    fn copy_from(&self, _samples: &[f32]) {}
}

struct FakePlaybackSource {
    shared: Arc<PlaybackShared>,
}

impl PlaybackSourcePort for FakePlaybackSource {
    fn set_buffer(&self, _buffer: Arc<dyn PlaybackBufferPort>) {}
    fn set_on_ended(&self, on_ended: Option<Box<dyn FnOnce() + Send>>) {
        *self.shared.ended.lock().unwrap() = on_ended;
    }
    fn start(&self) {
        self.shared.starts.fetch_add(1, Ordering::SeqCst);
    }
    fn stop(&self) {
        self.shared.stops.fetch_add(1, Ordering::SeqCst);
    }
    fn disconnect(&self) {}
}

impl PlaybackContextPort for FakePlaybackContext {
    fn state(&self) -> String {
        self.shared.state.lock().unwrap().clone()
    }
    fn set_sink_id(&self, _device_id: String) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn resume(&self) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn close(&self) -> BoxFuture<Result<(), String>> {
        self.shared.closed.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
    fn create_buffer(&self, _channels: usize, length: usize, _sample_rate: u32) -> Arc<dyn PlaybackBufferPort> {
        self.shared.played.lock().unwrap().push(length);
        let _ = length;
        Arc::new(FakePlaybackBuffer)
    }
    fn create_source(&self) -> Arc<dyn PlaybackSourcePort> {
        self.shared.sources.fetch_add(1, Ordering::SeqCst);
        Arc::new(FakePlaybackSource { shared: Arc::clone(&self.shared) })
    }
}

fn finish_playing(shared: &Arc<PlaybackShared>) {
    let callback = shared.ended.lock().unwrap().take();
    if let Some(callback) = callback {
        callback();
    }
}

fn playback_player(state: &str) -> (Arc<PcmPlayer>, Arc<PlaybackShared>) {
    let shared = Arc::new(PlaybackShared::default());
    let shared_hook = Arc::clone(&shared);
    let state = state.to_owned();
    let player = PcmPlayer::new(Arc::new(move || {
        Arc::new(FakePlaybackContext::new(&state, Arc::clone(&shared_hook))) as Arc<dyn PlaybackContextPort>
    }));
    (player, shared)
}

fn tone_pcm(samples: usize, offset: usize) -> Vec<u8> {
    let mut pcm = vec![0u8; samples * 2];
    for n in 0..samples {
        let value =
            (8_000.0 * (2.0 * std::f64::consts::PI * 220.0 * (n + offset) as f64 / 24_000.0).sin()).round() as i16;
        pcm[n * 2..n * 2 + 2].copy_from_slice(&value.to_le_bytes());
    }
    pcm
}

/// ts: a faster speaking speed shortens what plays without dropping the barge-in flush
#[tokio::test]
async fn faster_speaking_speed_shortens_what_plays_without_dropping_barge_in_flush() {
    let (player, shared) = playback_player("running");
    player.set_speed(2.0);
    for _ in 0..4 {
        player.enqueue(tone_pcm(4_800, 0));
    }
    player.end_of_reply();
    for _ in 0..20 {
        if player.idle() {
            break;
        }
        settle().await;
        finish_playing(&shared);
    }
    let total: usize = shared.played.lock().unwrap().iter().sum();
    assert!(total > 9_000 && total < 9_600 + 1_000, "played {total} of 19200 samples at 2x");
    player.enqueue(tone_pcm(4_800, 0));
    player.enqueue(tone_pcm(4_800, 0));
    settle().await;
    player.flush();
    assert_eq!(shared.stops.load(Ordering::SeqCst), 1, "the playing reply stops at once");
    assert!(player.idle(), "nothing queued or held back survives the flush");
    assert_eq!(player.barge_in_count(), 1);
    player.pause_and_flush();
    assert_eq!(player.barge_in_count(), 1, "a resumption's flush is not the user talking over Live");
    player.close().await;
}

/// ts: a reply that streams in small pieces with gaps keeps its speaking speed
#[tokio::test]
async fn reply_streaming_in_small_pieces_with_gaps_keeps_speaking_speed() {
    let (player, shared) = playback_player("running");
    player.set_speed(1.5);
    let chunk = 480;
    for index in 0..60 {
        player.enqueue(tone_pcm(chunk, index * chunk));
        settle().await;
        finish_playing(&shared);
        settle().await;
    }
    player.end_of_reply();
    for _ in 0..20 {
        if player.idle() {
            break;
        }
        settle().await;
        finish_playing(&shared);
    }
    assert!(player.idle());
    let total: usize = shared.played.lock().unwrap().iter().sum();
    let speed = (60 * chunk) as f64 / total as f64;
    assert!(speed > 1.4 && speed < 1.6, "effective speed {speed:.2}x");
    player.close().await;
}

/// ts: audio that stops arriving lets the held tail play without an end-of-reply mark
#[tokio::test]
async fn audio_stopping_lets_held_tail_play_without_end_of_reply_mark() {
    let (player, shared) = playback_player("running");
    player.set_speed(1.5);
    player.enqueue(tone_pcm(4_800, 0));
    settle().await;
    finish_playing(&shared);
    settle().await;
    assert!(!player.idle(), "the stretcher still holds the reply's last moments");
    tokio::time::sleep(Duration::from_millis(320)).await;
    finish_playing(&shared);
    settle().await;
    assert!(player.idle());
    player.close().await;
}

/// ts: provider turn boundaries seal same-speaker transcript turns exactly once
#[tokio::test]
async fn provider_turn_boundaries_seal_same_speaker_transcript_turns_exactly_once() {
    let fixture = mount_hook(Options::default()).await;
    fixture.controller().start().await;
    for text in ["Feel", "free to ask"] {
        fixture.emit(AssistantLiveEvent::Caption {
            session_id: "session-1".to_owned(),
            direction: LiveCaptionDirection::Output,
            text: text.to_owned(),
            final_: true,
            finished: false,
        });
    }
    let captions = fixture.controller().captions();
    assert_eq!(captions.len(), 1);
    assert_eq!(captions[0].text, "Feel free to ask");
    assert!(!captions[0].sealed);
    fixture.emit(AssistantLiveEvent::Turn { session_id: "session-1".to_owned(), state: LiveTurnState::TurnComplete });
    assert!(fixture.controller().captions()[0].sealed);
    fixture.emit(AssistantLiveEvent::Caption {
        session_id: "session-1".to_owned(),
        direction: LiveCaptionDirection::Output,
        text: "What else?".to_owned(),
        final_: true,
        finished: false,
    });
    let captions = fixture.controller().captions();
    assert_eq!(captions.len(), 2);
    assert!(!captions[1].sealed);
    fixture.unmount().await;
}

/// ts: stale availability cannot restore an open session after audio-failure shutdown
#[tokio::test]
async fn stale_availability_cannot_restore_open_session_after_audio_failure_shutdown() {
    let stale_open = Deferred::<Result<AssistantLiveSnapshot, String>>::new();
    let status_calls = Arc::new(AtomicUsize::new(0));
    let api = TestApi::new();
    api.set_snapshot(ok_snapshot(true, "available", "idle", None));
    let status_count = Arc::clone(&status_calls);
    let stale_hook = stale_open.clone();
    let snapshot_current = Arc::clone(&api.snapshot);
    api.set_status_hook(Arc::new(move || {
        let n = status_count.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 2 {
            stale_hook.future()
        } else {
            let snapshot = snapshot_current.lock().unwrap().clone();
            Box::pin(async move { Ok(snapshot) })
        }
    }));
    let snapshot_start = Arc::clone(&api.snapshot);
    let starts = Arc::clone(&api.starts);
    api.set_start_hook(Arc::new(move |_intent| {
        starts.fetch_add(1, Ordering::SeqCst);
        let mut snapshot = snapshot_start.lock().unwrap();
        snapshot.session_id = Some("audio-race".to_owned());
        snapshot.state = "open".to_owned();
        let result = snapshot.clone();
        drop(snapshot);
        Box::pin(async move { Ok(result) })
    }));
    let snapshot_stop = Arc::clone(&api.snapshot);
    let stops = Arc::clone(&api.stops);
    api.set_stop_hook(Arc::new(move || {
        stops.fetch_add(1, Ordering::SeqCst);
        let mut snapshot = snapshot_stop.lock().unwrap();
        snapshot.session_id = None;
        snapshot.state = "idle".to_owned();
        let result = snapshot.clone();
        drop(snapshot);
        Box::pin(async move { Ok(result) })
    }));
    api.set_send_audio_hook(Arc::new(|_, _| Box::pin(async { Ok(false) })));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    fixture.refresh_availability().await;
    assert_eq!(status_calls.load(Ordering::SeqCst), 2);
    fixture.worklets()[0].emit_pcm(vec![0; 640], None);
    settle().await;
    settle().await;
    assert!(!fixture.controller().active());
    stale_open.resolve(Ok(ok_snapshot(true, "available", "open", Some("audio-race"))));
    settle().await;
    assert!(
        !fixture.controller().active(),
        "a refresh started before audio rejection must not restore stale open state"
    );
    fixture.unmount().await;
}

/// ts: audio-failure stop rejection preserves a conservative open-session warning
#[tokio::test]
async fn audio_failure_stop_rejection_preserves_conservative_open_session_warning() {
    let api = TestApi::new();
    api.set_start_hook(Arc::new(|_| {
        Box::pin(async { Ok(ok_snapshot(true, "available", "open", Some("audio-stop-failure"))) })
    }));
    api.set_stop_hook(Arc::new(|| Box::pin(async { Err("ipc failed".to_owned()) })));
    api.set_send_audio_hook(Arc::new(|_, _| Box::pin(async { Ok(false) })));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    fixture.worklets()[0].emit_pcm(vec![0; 640], None);
    settle().await;
    assert!(fixture.controller().active());
    assert!(!fixture.controller().microphone_active());
    let error = fixture.controller().error().unwrap_or_default().to_lowercase();
    assert!(error.contains("provider session may still be open") && error.contains("stop live"));
    fixture.unmount().await;
}

/// ts: deferred disconnect cleanup cannot close replacement playback after reconnect audio
#[tokio::test]
async fn deferred_disconnect_cleanup_cannot_close_replacement_playback_after_reconnect_audio() {
    let old_context_close = Deferred::<Result<(), String>>::new();
    let contexts = Arc::new(AtomicUsize::new(0));
    let world = TestWorld::new();
    let world_hook = world.clone();
    let close_hook = old_context_close.clone();
    let contexts_hook = Arc::clone(&contexts);
    let mut options = Options::default();
    options.world = world.clone();
    options.create_capture_context = Some(Arc::new(move || {
        let n = contexts_hook.fetch_add(1, Ordering::SeqCst) + 1;
        let context = world_hook.new_context();
        if n == 1 {
            let close_hook = close_hook.clone();
            context.set_close_hook(Arc::new(move || close_hook.future()));
        }
        context as Arc<dyn CaptureContextPort>
    }));
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    fixture.emit(AssistantLiveEvent::ReconnectRequired {
        session_id: "session-1".to_owned(),
        reason: "unexpected_disconnect".to_owned(),
    });
    settle().await;
    fixture.controller().start().await;
    fixture.emit(AssistantLiveEvent::Audio {
        session_id: "session-2".to_owned(),
        pcm: vec![0, 0],
        sample_rate: 24_000,
    });
    old_context_close.resolve(Ok(()));
    settle().await;
    assert_eq!(fixture.player().closes.load(Ordering::SeqCst), 0, "stale cleanup must not close replacement playback");
    assert_eq!(fixture.player().enqueues.load(Ordering::SeqCst), 1, "replacement session audio remains admitted");
    assert!(!fixture.tracks()[1].stopped.load(Ordering::SeqCst), "replacement microphone remains active");
    fixture.unmount().await;
}

/// ts: stop failure reconciles an open provider session and leaves a truthful retry state
#[tokio::test]
async fn stop_failure_reconciles_open_provider_session_and_leaves_truthful_retry_state() {
    let started = Arc::new(AtomicBool::new(false));
    let open = ok_snapshot(true, "available", "open", Some("session-failure"));
    let api = TestApi::new();
    let started_status = Arc::clone(&started);
    let open_status = open.clone();
    api.set_status_hook(Arc::new(move || {
        let snapshot = if started_status.load(Ordering::SeqCst) {
            open_status.clone()
        } else {
            ok_snapshot(true, "available", "idle", None)
        };
        Box::pin(async move { Ok(snapshot) })
    }));
    let started_start = Arc::clone(&started);
    let open_start = open.clone();
    api.set_start_hook(Arc::new(move |_| {
        started_start.store(true, Ordering::SeqCst);
        let snapshot = open_start.clone();
        Box::pin(async move { Ok(snapshot) })
    }));
    api.set_stop_hook(Arc::new(|| Box::pin(async { Err("ipc failed".to_owned()) })));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    fixture.controller().stop().await;
    settle().await;
    assert!(fixture.controller().active());
    assert!(!fixture.controller().microphone_active());
    let error = fixture.controller().error().unwrap_or_default().to_lowercase();
    assert!(error.contains("provider session may still be open") && error.contains("stop again"));
    fixture.unmount().await;
}

/// ts: unmount during a pending start stops main and fences the stale start response
#[tokio::test]
async fn unmount_during_pending_start_fences_stale_start_response() {
    let pending_start = Deferred::<Result<AssistantLiveSnapshot, String>>::new();
    let stops = Arc::new(AtomicUsize::new(0));
    let api = TestApi::new();
    let start_hook = pending_start.clone();
    api.set_start_hook(Arc::new(move |_| start_hook.future()));
    let stops_hook = Arc::clone(&stops);
    api.set_stop_hook(Arc::new(move || {
        stops_hook.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(ok_snapshot(false, "live_model_unverified", "idle", None)) })
    }));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    let controller = fixture.controller().clone();
    let starting = tokio::spawn(async move { controller.start().await });
    settle().await;
    let controller = fixture.controller().clone();
    let unmounting = tokio::spawn(async move { controller.unmount().await });
    pending_start.resolve(Ok(ok_snapshot(true, "available", "open", Some("late"))));
    starting.await.unwrap();
    unmounting.await.unwrap();
    assert!(stops.load(Ordering::SeqCst) >= 1, "cleanup stops main while the stale response stays inert");
}

/// ts: a stale start response cannot stop or replace a newer renderer session
#[tokio::test]
async fn stale_start_response_cannot_stop_replace_newer_renderer_session() {
    let first_start = Deferred::<Result<AssistantLiveSnapshot, String>>::new();
    let starts = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let api = TestApi::new();
    let starts_hook = Arc::clone(&starts);
    let first_hook = first_start.clone();
    api.set_start_hook(Arc::new(move |_intent| {
        let n = starts_hook.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 {
            first_hook.future()
        } else {
            Box::pin(async { Ok(ok_snapshot(true, "available", "open", Some("new-session"))) })
        }
    }));
    let stops_hook = Arc::clone(&stops);
    api.set_stop_hook(Arc::new(move || {
        stops_hook.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(ok_snapshot(true, "available", "idle", None)) })
    }));
    let mut options = Options::default();
    options.api = Some(api);
    let fixture = mount_hook(options).await;
    let controller = fixture.controller().clone();
    let stale = tokio::spawn(async move { controller.start().await });
    settle().await;
    fixture.controller().cancel_setup().await;
    settle().await;
    fixture.controller().start().await;
    first_start.resolve(Ok(ok_snapshot(true, "available", "open", Some("old-session"))));
    stale.await.unwrap();
    settle().await;
    assert!(fixture.controller().active());
    assert_eq!(stops.load(Ordering::SeqCst), 1, "only the explicit cancellation stops main");
    assert!(!fixture.tracks()[0].stopped.load(Ordering::SeqCst), "replacement media remains active");
    fixture.unmount().await;
}

/// ts: caption reconciliation updates one interim utterance and finalizes its stable identity
#[test]
fn caption_reconciliation_updates_one_interim_utterance_and_finalizes_its_stable_identity() {
    let mut id = 0u64;
    let mut next = || {
        id += 1;
        id
    };
    let mut captions = reconcile_assistant_live_caption(&[], LiveCaptionDirection::Input, "hel", false, &mut next);
    captions = reconcile_assistant_live_caption(&captions, LiveCaptionDirection::Input, "hello", false, &mut next);
    captions = reconcile_assistant_live_caption(&captions, LiveCaptionDirection::Input, "hello", true, &mut next);
    captions = reconcile_assistant_live_caption(&captions, LiveCaptionDirection::Input, "world", true, &mut next);
    assert_eq!(
        captions,
        vec![AssistantLiveCaption {
            id: 1,
            direction: LiveCaptionDirection::Input,
            text: "hello world".to_owned(),
            final_: true,
            sealed: false,
        }]
    );
    captions = seal_assistant_live_caption(&captions);
    captions =
        reconcile_assistant_live_caption(&captions, LiveCaptionDirection::Input, "A separate turn", true, &mut next);
    assert_eq!(captions.len(), 2);
    assert!(captions[0].sealed);
    assert_eq!(captions[1].text, "A separate turn");
}

// ---------------------------------------------------------------------------------------------
// Voice input / speech onsets.

struct Listening {
    fixture: Fixture,
    heard: Arc<Mutex<Vec<String>>>,
    listener: u64,
}

impl Listening {
    async fn stop(self) {
        self.fixture.bus().remove_listener(self.listener);
        self.fixture.unmount().await;
    }
}

async fn listen_to_voice_input(options: Options) -> Listening {
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let heard_hook = Arc::clone(&heard);
    let listener = fixture.bus().on_voice_input(move |input: LiveVoiceInput| {
        heard_hook.lock().unwrap().push(input.text);
    });
    Listening { fixture, heard, listener }
}

fn mic_packet_values(world: &TestWorld, sample: i16, captured_until: Option<f64>) {
    let mut data = vec![0u8; 640];
    for chunk in data.as_chunks_mut::<2>().0 {
        chunk.copy_from_slice(&sample.to_le_bytes());
    }
    world.worklets()[0].emit_pcm(data, captured_until);
}

/// ts: speech that arrives in pieces is heard as one utterance, so a phrase inside it does not count
#[tokio::test]
async fn speech_that_arrives_in_pieces_is_heard_as_one_utterance_so_phrase_inside_does_not_count() {
    let listening = listen_to_voice_input(Options::default()).await;
    listening.fixture.emit(hear_user("Don't"));
    listening.fixture.emit(hear_user(" allow"));
    listening.fixture.emit(hear_user(" this"));
    assert!(listening.heard.lock().unwrap().is_empty(), "nothing is heard while the user may still be talking");
    listening
        .fixture
        .emit(AssistantLiveEvent::Turn { session_id: "session-1".to_owned(), state: LiveTurnState::TurnComplete });
    assert_eq!(*listening.heard.lock().unwrap(), vec!["Don't allow this"]);
    assert!(match_live_voice_phrase(&listening.heard.lock().unwrap()[0]).is_none());
    listening.stop().await;
}

/// ts: a microphone's reported input latency widens what counts as spoken before a fence
#[tokio::test]
async fn microphone_reported_input_latency_widens_what_counts_as_spoken_before_fence() {
    let world = TestWorld::new();
    let world_hook = world.clone();
    let mut options = Options::default();
    options.world = world.clone();
    options.get_user_media = Some(Arc::new(move || {
        let track = world_hook.new_track();
        *track.latency.lock().unwrap() = Some(3.0);
        Box::pin(async move { Ok(Arc::new(FakeMicStream(vec![track])) as Arc<dyn MicrophoneStreamPort>) })
    }));
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    let inputs: Arc<Mutex<Vec<LiveVoiceInput>>> = Arc::default();
    let inputs_hook = Arc::clone(&inputs);
    let listener = fixture.bus().on_voice_input(move |input| inputs_hook.lock().unwrap().push(input));
    fixture.contexts()[0].set_current_time(50.0);
    let fence = fixture.bus().voice_input_fence();
    for index in 0..15 {
        mic_packet_values(&world, 8_192, Some(53.2 + index as f64 * 0.01));
    }
    for index in 0..30 {
        mic_packet_values(&world, 0, Some(53.4 + index as f64 * 0.02));
    }
    fixture.emit(hear_user_finished("Yes do it"));
    for index in 0..20 {
        mic_packet_values(&world, 8_192, Some(56.0 + index as f64 * 0.02));
    }
    fixture.emit(hear_user_finished("Yes do it"));
    fixture.bus().remove_listener(listener);
    let inputs = inputs.lock().unwrap();
    assert!(inputs[0].started_at <= fence, "within the headset's latency of the fence");
    assert!(inputs[1].started_at > fence, "spoken after the fence");
    fixture.unmount().await;
}

/// ts: a fence taken before the microphone starts lets the first stamped speech after it count
#[tokio::test]
async fn fence_taken_before_microphone_starts_lets_first_stamped_speech_after_it_count() {
    let world = TestWorld::new();
    let mut options = Options::default();
    options.world = world.clone();
    let fixture = mount_hook(options).await;
    let fence = fixture.bus().voice_input_fence();
    fixture.controller().start().await;
    let inputs: Arc<Mutex<Vec<LiveVoiceInput>>> = Arc::default();
    let inputs_hook = Arc::clone(&inputs);
    let listener = fixture.bus().on_voice_input(move |input| inputs_hook.lock().unwrap().push(input));
    for index in 0..20 {
        mic_packet_values(&world, 8_192, Some(0.02 * (index + 1) as f64));
    }
    fixture.emit(hear_user_finished("Allow"));
    fixture.bus().remove_listener(listener);
    let inputs = inputs.lock().unwrap();
    let texts: Vec<&str> = inputs.iter().map(|input| input.text.as_str()).collect();
    assert_eq!(texts, vec!["Allow"]);
    assert!(inputs[0].started_at > fence, "everything this microphone captured came after the fence");
    fixture.unmount().await;
}

/// ts: speech captured before a fence but handled long after it stays before the fence
#[tokio::test]
async fn speech_captured_before_fence_but_handled_long_after_stays_before_fence() {
    let listening = listen_to_voice_input(Options::default()).await;
    let inputs: Arc<Mutex<Vec<LiveVoiceInput>>> = Arc::default();
    let inputs_hook = Arc::clone(&inputs);
    let listener = listening.fixture.bus().on_voice_input(move |input| inputs_hook.lock().unwrap().push(input));
    listening.fixture.contexts()[0].set_current_time(30.0);
    let fence = listening.fixture.bus().voice_input_fence();
    for index in 0..40 {
        mic_packet_values(&listening.fixture.world, 0, Some(29.0 + index as f64 * 0.02));
    }
    for index in 0..15 {
        mic_packet_values(&listening.fixture.world, 8_192, Some(29.8 + index as f64 * 0.01));
    }
    for index in 0..30 {
        mic_packet_values(&listening.fixture.world, 0, Some(30.1 + index as f64 * 0.02));
    }
    listening.fixture.emit(hear_user_finished("Yes do it"));
    for index in 0..20 {
        mic_packet_values(&listening.fixture.world, 8_192, Some(32.0 + index as f64 * 0.02));
    }
    listening.fixture.emit(hear_user_finished("Yes do it"));
    listening.fixture.bus().remove_listener(listener);
    let inputs = inputs.lock().unwrap();
    let texts: Vec<&str> = inputs.iter().map(|input| input.text.as_str()).collect();
    assert_eq!(texts, vec!["Yes do it", "Yes do it"]);
    assert!(inputs[0].started_at <= fence, "captured before the fence, past the handled-audio guard");
    assert!(inputs[1].started_at > fence, "captured after the fence");
    drop(inputs);
    listening.stop().await;
}

/// ts: an utterance keeps the start mark of its first caption, so speech begun before a fence stays before it
#[tokio::test]
async fn utterance_keeps_start_mark_of_first_caption_so_speech_begun_before_fence_stays_before_it() {
    let listening = listen_to_voice_input(Options::default()).await;
    let inputs: Arc<Mutex<Vec<LiveVoiceInput>>> = Arc::default();
    let inputs_hook = Arc::clone(&inputs);
    let listener = listening.fixture.bus().on_voice_input(move |input| inputs_hook.lock().unwrap().push(input));
    for _ in 0..20 {
        mic_packet_values(&listening.fixture.world, 8_192, None);
    }
    listening.fixture.emit(AssistantLiveEvent::Caption {
        session_id: "session-1".to_owned(),
        direction: LiveCaptionDirection::Input,
        text: "Al".to_owned(),
        final_: false,
        finished: false,
    });
    let fence = listening.fixture.bus().voice_input_fence();
    listening.fixture.emit(hear_user("Allow"));
    listening
        .fixture
        .emit(AssistantLiveEvent::Turn { session_id: "session-1".to_owned(), state: LiveTurnState::TurnComplete });
    for _ in 0..300 {
        mic_packet_values(&listening.fixture.world, 0, None);
    }
    for _ in 0..20 {
        mic_packet_values(&listening.fixture.world, 8_192, None);
    }
    listening.fixture.emit(hear_user("Allow"));
    listening
        .fixture
        .emit(AssistantLiveEvent::Turn { session_id: "session-1".to_owned(), state: LiveTurnState::TurnComplete });
    listening.fixture.bus().remove_listener(listener);
    let inputs = inputs.lock().unwrap();
    let texts: Vec<&str> = inputs.iter().map(|input| input.text.as_str()).collect();
    assert_eq!(texts, vec!["Allow", "Allow"]);
    assert!(inputs[0].started_at <= fence, "begun before the fence, finished after it");
    assert!(inputs[1].started_at > fence, "begun after the fence");
    drop(inputs);
    listening.stop().await;
}

/// ts: a fresh utterance right after a finished one lands after a fence taken between them
#[tokio::test]
async fn fresh_utterance_right_after_finished_one_lands_after_fence_taken_between_them() {
    let listening = listen_to_voice_input(Options::default()).await;
    let inputs: Arc<Mutex<Vec<LiveVoiceInput>>> = Arc::default();
    let inputs_hook = Arc::clone(&inputs);
    let listener = listening.fixture.bus().on_voice_input(move |input| inputs_hook.lock().unwrap().push(input));
    for _ in 0..20 {
        mic_packet_values(&listening.fixture.world, 8_192, None);
    }
    for _ in 0..30 {
        mic_packet_values(&listening.fixture.world, 0, None);
    }
    listening.fixture.emit(hear_user_finished("What was that"));
    let fence = listening.fixture.bus().voice_input_fence();
    for _ in 0..30 {
        mic_packet_values(&listening.fixture.world, 0, None);
    }
    for _ in 0..20 {
        mic_packet_values(&listening.fixture.world, 8_192, None);
    }
    listening.fixture.emit(hear_user_finished("Allow"));
    listening.fixture.bus().remove_listener(listener);
    let inputs = inputs.lock().unwrap();
    let texts: Vec<&str> = inputs.iter().map(|input| input.text.as_str()).collect();
    assert_eq!(texts, vec!["What was that", "Allow"]);
    assert!(inputs[0].started_at <= fence);
    assert!(inputs[1].started_at > fence, "the second utterance began after the fence");
    drop(inputs);
    listening.stop().await;
}

/// ts: speech whose onset the microphone cannot vouch for never lands after a fence
#[tokio::test]
async fn speech_whose_onset_microphone_cannot_vouch_for_never_lands_after_fence() {
    let listening = listen_to_voice_input(Options::default()).await;
    let inputs: Arc<Mutex<Vec<LiveVoiceInput>>> = Arc::default();
    let inputs_hook = Arc::clone(&inputs);
    let listener = listening.fixture.bus().on_voice_input(move |input| inputs_hook.lock().unwrap().push(input));
    for _ in 0..20 {
        mic_packet_values(&listening.fixture.world, 8_192, None);
    }
    let fence = listening.fixture.bus().voice_input_fence();
    for _ in 0..400 {
        mic_packet_values(&listening.fixture.world, 0, None);
    }
    listening.fixture.emit(hear_user_finished("Allow"));
    listening.fixture.emit(hear_user_finished("Allow"));
    listening.fixture.bus().remove_listener(listener);
    let inputs = inputs.lock().unwrap();
    let texts: Vec<&str> = inputs.iter().map(|input| input.text.as_str()).collect();
    assert_eq!(texts, vec!["Allow", "Allow"]);
    assert!(inputs[0].started_at <= fence, "a caption later than the onset window stays before the fence");
    assert!(inputs[1].started_at <= fence, "speech the microphone never marked stays before the fence");
    drop(inputs);
    listening.stop().await;
}

/// ts: speech heard at the microphone before a fence keeps that start even when its first caption comes after
#[tokio::test]
async fn speech_heard_at_microphone_before_fence_keeps_that_start_even_when_first_caption_comes_after() {
    let listening = listen_to_voice_input(Options::default()).await;
    let inputs: Arc<Mutex<Vec<LiveVoiceInput>>> = Arc::default();
    let inputs_hook = Arc::clone(&inputs);
    let listener = listening.fixture.bus().on_voice_input(move |input| inputs_hook.lock().unwrap().push(input));
    for _ in 0..20 {
        mic_packet_values(&listening.fixture.world, 8_192, None);
    }
    let fence = listening.fixture.bus().voice_input_fence();
    for _ in 0..50 {
        mic_packet_values(&listening.fixture.world, 0, None);
    }
    listening.fixture.emit(hear_user_finished("Allow"));
    for _ in 0..300 {
        mic_packet_values(&listening.fixture.world, 0, None);
    }
    for _ in 0..20 {
        mic_packet_values(&listening.fixture.world, 8_192, None);
    }
    listening.fixture.emit(hear_user_finished("Allow"));
    listening.fixture.bus().remove_listener(listener);
    let inputs = inputs.lock().unwrap();
    let texts: Vec<&str> = inputs.iter().map(|input| input.text.as_str()).collect();
    assert_eq!(texts, vec!["Allow", "Allow"]);
    assert!(inputs[0].started_at <= fence, "spoken before the fence, captioned after it");
    assert!(inputs[1].started_at > fence, "spoken after the fence");
    drop(inputs);
    listening.stop().await;
}

/// ts: a phrase split across pieces is heard whole and still matches
#[tokio::test]
async fn phrase_split_across_pieces_is_heard_whole_and_still_matches() {
    let listening = listen_to_voice_input(Options::default()).await;
    listening.fixture.emit(hear_user("Allow"));
    listening.fixture.emit(hear_user("."));
    listening
        .fixture
        .emit(AssistantLiveEvent::Turn { session_id: "session-1".to_owned(), state: LiveTurnState::TurnComplete });
    assert_eq!(*listening.heard.lock().unwrap(), vec!["Allow."]);
    assert_eq!(
        match_live_voice_phrase(&listening.heard.lock().unwrap()[0]).map(|m| m.kind),
        Some(LiveVoicePhraseKind::Allow)
    );
    listening.stop().await;
}

/// ts: the user's turn ends once, at whichever comes first: Live's reply, a finished mark, or silence
#[tokio::test]
async fn user_turn_ends_once_on_reply_finished_or_silence() {
    let replying = listen_to_voice_input(Options::default()).await;
    replying.fixture.emit(hear_user("Bye"));
    replying.fixture.emit(caption_event("session-1", LiveCaptionDirection::Output, "Goodbye", true));
    replying
        .fixture
        .emit(AssistantLiveEvent::Turn { session_id: "session-1".to_owned(), state: LiveTurnState::TurnComplete });
    assert_eq!(
        *replying.heard.lock().unwrap(),
        vec!["Bye"],
        "Live's first words end the turn, and the later turn end adds nothing"
    );
    replying.fixture.emit(live_audio("session-1"));
    assert_eq!(*replying.heard.lock().unwrap(), vec!["Bye"]);
    replying.stop().await;

    let audio = listen_to_voice_input(Options::default()).await;
    audio.fixture.emit(hear_user("Deny"));
    audio.fixture.emit(live_audio("session-1"));
    assert_eq!(*audio.heard.lock().unwrap(), vec!["Deny"], "Live's first sound ends the turn");
    audio.stop().await;

    let marked = listen_to_voice_input(Options::default()).await;
    marked.fixture.emit(hear_user("Allow"));
    marked.fixture.emit(hear_user_finished(" once"));
    assert_eq!(*marked.heard.lock().unwrap(), vec!["Allow once"]);
    marked
        .fixture
        .emit(AssistantLiveEvent::Turn { session_id: "session-1".to_owned(), state: LiveTurnState::TurnComplete });
    assert_eq!(*marked.heard.lock().unwrap(), vec!["Allow once"]);
    marked.stop().await;

    let mut options = Options::default();
    options.utterance_quiet_ms = Some(20);
    let quiet = listen_to_voice_input(options).await;
    quiet.fixture.emit(hear_user("Yes,"));
    quiet.fixture.emit(hear_user(" do it"));
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(*quiet.heard.lock().unwrap(), vec!["Yes, do it"], "silence ends a turn Live has not answered");
    quiet.stop().await;
}

/// ts: talking over Live keeps one utterance through the cut-off reply's leftovers
#[tokio::test]
async fn talking_over_live_keeps_one_utterance_through_cutoff_reply_leftovers() {
    let mut options = Options::default();
    options.utterance_quiet_ms = Some(40);
    let listening = listen_to_voice_input(options).await;
    let audio = live_audio("session-1");
    listening.fixture.emit(audio.clone());
    listening.fixture.emit(hear_user("Don't"));
    listening.fixture.emit(AssistantLiveEvent::PlaybackFlush { session_id: "session-1".to_owned() });
    listening.fixture.emit(caption_event("session-1", LiveCaptionDirection::Output, "and then I", true));
    listening.fixture.emit(audio.clone());
    listening
        .fixture
        .emit(AssistantLiveEvent::Turn { session_id: "session-1".to_owned(), state: LiveTurnState::TurnComplete });
    listening.fixture.emit(hear_user(" allow once"));
    assert!(listening.heard.lock().unwrap().is_empty(), "the cut-off reply's leftovers do not end the user's turn");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*listening.heard.lock().unwrap(), vec!["Don't allow once"]);
    assert!(match_live_voice_phrase(&listening.heard.lock().unwrap()[0]).is_none());

    listening.fixture.emit(audio.clone());
    listening.fixture.emit(hear_user_finished("Deny"));
    assert_eq!(*listening.heard.lock().unwrap(), vec!["Don't allow once", "Deny"]);

    listening
        .fixture
        .emit(AssistantLiveEvent::Turn { session_id: "session-1".to_owned(), state: LiveTurnState::TurnComplete });
    listening.fixture.emit(hear_user("Allow once"));
    listening.fixture.emit(audio);
    assert_eq!(*listening.heard.lock().unwrap(), vec!["Don't allow once", "Deny", "Allow once"]);
    listening.stop().await;
}

/// ts: words still pending when Live ends are dropped
#[tokio::test]
async fn words_still_pending_when_live_ends_are_dropped() {
    let mut options = Options::default();
    options.utterance_quiet_ms = Some(20);
    let ended = listen_to_voice_input(options).await;
    ended.fixture.emit(hear_user("Allow"));
    ended.fixture.emit(snapshot_event(ok_snapshot(true, "available", "closed", Some("session-1"))));
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(ended.heard.lock().unwrap().is_empty());
    ended.stop().await;
}

/// ts: caption turns preserve a long response beyond the former fragment cap
#[test]
fn caption_turns_preserve_long_response_beyond_former_fragment_cap() {
    let mut captions: Vec<AssistantLiveCaption> = Vec::new();
    let mut id = 0u64;
    for index in 0..64 {
        id += 1;
        captions = reconcile_assistant_live_caption(
            &captions,
            LiveCaptionDirection::Output,
            &format!("word{index}"),
            true,
            &mut || id,
        );
    }
    assert_eq!(captions.len(), 1);
    assert!(captions[0].text.starts_with("word0 word1"));
    assert!(captions[0].text.ends_with("word63"));
}

/// ts: playback interruption invalidates a pending resume before a source can start
#[tokio::test]
async fn playback_interruption_invalidates_pending_resume_before_source_can_start() {
    let resume = Deferred::<Result<(), String>>::new();
    let shared = Arc::new(PlaybackShared::default());
    let player = PcmPlayer::new({
        let shared = Arc::clone(&shared);
        let resume = resume.clone();
        Arc::new(move || {
            Arc::new(SuspendedPlaybackContext { shared: Arc::clone(&shared), resume: resume.clone() })
                as Arc<dyn PlaybackContextPort>
        })
    });
    player.enqueue(vec![0, 0]);
    settle_once().await;
    settle_once().await;
    player.pause_and_flush();
    resume.resolve(Ok(()));
    settle().await;
    assert_eq!(shared.sources.load(Ordering::SeqCst), 0);
    assert_eq!(shared.starts.load(Ordering::SeqCst), 0);
    player.close().await;
}

struct SuspendedPlaybackContext {
    shared: Arc<PlaybackShared>,
    resume: Deferred<Result<(), String>>,
}

impl PlaybackContextPort for SuspendedPlaybackContext {
    fn state(&self) -> String {
        "suspended".to_owned()
    }
    fn set_sink_id(&self, _device_id: String) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn resume(&self) -> BoxFuture<Result<(), String>> {
        self.resume.future()
    }
    fn close(&self) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn create_buffer(&self, _channels: usize, _length: usize, _sample_rate: u32) -> Arc<dyn PlaybackBufferPort> {
        self.shared.played.lock().unwrap().push(0);
        Arc::new(FakePlaybackBuffer)
    }
    fn create_source(&self) -> Arc<dyn PlaybackSourcePort> {
        self.shared.sources.fetch_add(1, Ordering::SeqCst);
        Arc::new(FakePlaybackSource { shared: Arc::clone(&self.shared) })
    }
}

/// ts: playback interruption stops an already active source
#[tokio::test]
async fn playback_interruption_stops_an_already_active_source() {
    let (player, shared) = playback_player("running");
    player.enqueue(vec![0, 0]);
    settle().await;
    player.pause_and_flush();
    assert_eq!(shared.stops.load(Ordering::SeqCst), 1);
    player.close().await;
}

// ---------------------------------------------------------------------------------------------
// Screen capture tests.

struct FakeDisplayTrack {
    label: String,
    state: Mutex<String>,
    stops: AtomicUsize,
    listeners: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
}

impl FakeDisplayTrack {
    fn new(label: &str) -> Arc<Self> {
        Arc::new(Self {
            label: label.to_owned(),
            state: Mutex::new("live".to_owned()),
            stops: AtomicUsize::new(0),
            listeners: Mutex::new(Vec::new()),
        })
    }

    fn end_externally(&self) {
        *self.state.lock().unwrap() = "ended".to_owned();
        let listeners = self.listeners.lock().unwrap().clone();
        for listener in listeners {
            listener();
        }
    }
}

impl DisplayMediaTrack for FakeDisplayTrack {
    fn ready_state(&self) -> String {
        self.state.lock().unwrap().clone()
    }
    fn add_ended_listener(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.listeners.lock().unwrap().push(listener);
    }
    fn remove_ended_listener(&self, listener: &Arc<dyn Fn() + Send + Sync>) {
        self.listeners.lock().unwrap().retain(|current| !Arc::ptr_eq(current, listener));
    }
    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
        *self.state.lock().unwrap() = "ended".to_owned();
    }
    fn label(&self) -> Option<String> {
        Some(self.label.clone())
    }
}

struct FakeDisplayStream(Vec<Arc<FakeDisplayTrack>>);

impl DisplayMediaStream for FakeDisplayStream {
    fn get_tracks(&self) -> Vec<Arc<dyn DisplayMediaTrack>> {
        self.0.iter().map(|track| Arc::clone(track) as Arc<dyn DisplayMediaTrack>).collect()
    }
}

struct FakeFrameSource {
    captures: AtomicUsize,
    stops: AtomicUsize,
    capture: Arc<dyn Fn() -> BoxFuture<Result<Option<Vec<u8>>, String>> + Send + Sync>,
}

impl DisplayFrameSourcePort for FakeFrameSource {
    fn capture(&self) -> BoxFuture<Result<Option<Vec<u8>>, String>> {
        self.captures.fetch_add(1, Ordering::SeqCst);
        (self.capture)()
    }
    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
    }
}

struct ScreenState {
    snapshot: Mutex<AssistantLiveSnapshot>,
    starts: AtomicUsize,
    start_calls: Mutex<Vec<bool>>,
    frames_sent: Mutex<Vec<(String, Vec<u8>)>>,
    binds: Mutex<Vec<usize>>,
    releases: Mutex<Vec<String>>,
    admit_frames: AtomicBool,
    display_track: Arc<FakeDisplayTrack>,
    frame_source: Arc<FakeFrameSource>,
}

impl ScreenState {
    fn new() -> Arc<Self> {
        let mut snapshot = ok_snapshot(true, "available", "idle", None);
        snapshot.screen_share_allowed = Some(true);
        Arc::new(Self {
            snapshot: Mutex::new(snapshot),
            starts: AtomicUsize::new(0),
            start_calls: Mutex::new(Vec::new()),
            frames_sent: Mutex::new(Vec::new()),
            binds: Mutex::new(Vec::new()),
            releases: Mutex::new(Vec::new()),
            admit_frames: AtomicBool::new(true),
            display_track: FakeDisplayTrack::new("Aiden window"),
            frame_source: Arc::new(FakeFrameSource {
                captures: AtomicUsize::new(0),
                stops: AtomicUsize::new(0),
                capture: Arc::new(|| Box::pin(async { Ok(Some(vec![0xff, 0xd8, 0x2a, 0xff, 0xd9])) })),
            }),
        })
    }

    fn api(self: &Arc<Self>) -> TestApi {
        let api = TestApi::new();
        let snapshot_status = Arc::clone(self);
        api.set_status_hook(Arc::new(move || {
            let snapshot = snapshot_status.snapshot.lock().unwrap().clone();
            Box::pin(async move { Ok(snapshot) })
        }));
        let state = Arc::clone(self);
        api.set_start_hook(Arc::new(move |intent| {
            state.start_calls.lock().unwrap().push(intent.screen == Some(true));
            let n = state.starts.fetch_add(1, Ordering::SeqCst) + 1;
            let snapshot = {
                let mut snapshot = state.snapshot.lock().unwrap();
                snapshot.session_id = Some(format!("screen-{n}"));
                snapshot.state = "open".to_owned();
                snapshot.clone()
            };
            Box::pin(async move { Ok(snapshot) })
        }));
        let state = Arc::clone(self);
        api.set_stop_hook(Arc::new(move || {
            let mut snapshot = state.snapshot.lock().unwrap();
            snapshot.session_id = None;
            snapshot.state = "idle".to_owned();
            let clone = snapshot.clone();
            drop(snapshot);
            Box::pin(async move { Ok(clone) })
        }));
        let state = Arc::clone(self);
        api.set_bind_display_hook(Arc::new(move |_source| {
            let mut binds = state.binds.lock().unwrap();
            binds.push(1);
            let n = binds.len();
            drop(binds);
            Box::pin(async move { Ok(Some(format!("binding-{n}"))) })
        }));
        let state = Arc::clone(self);
        api.set_release_display_hook(Arc::new(move |binding| {
            state.releases.lock().unwrap().push(binding);
            Box::pin(async { Ok(true) })
        }));
        let state = Arc::clone(self);
        api.set_send_frame_hook(Arc::new(move |session_id, frame| {
            state.frames_sent.lock().unwrap().push((session_id, frame));
            let admitted = state.admit_frames.load(Ordering::SeqCst);
            Box::pin(async move { Ok(admitted) })
        }));
        api
    }
}

fn screen_fixture_mount_parts(
    state: Arc<ScreenState>,
    display_media: Option<
        Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>> + Send + Sync>,
    >,
    api: TestApi,
    world: TestWorld,
) -> Options {
    let get_display: Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>> + Send + Sync> =
        match display_media {
            Some(display) => display,
            None => {
                let track = Arc::clone(&state.display_track);
                Arc::new(move || {
                    let track = Arc::clone(&track);
                    let future: BoxFuture<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>> = Box::pin(
                        async move { Ok(Arc::new(FakeDisplayStream(vec![track])) as Arc<dyn DisplayMediaStream>) },
                    );
                    future
                })
            }
        };
    let frame_source = Arc::clone(&state.frame_source);
    let mut options = Options::default();
    options.world = world;
    options.api = Some(api);
    options.get_display_media = Some(get_display);
    options.create_display_frame_source = Some(Arc::new(move |_| {
        let source = Arc::clone(&frame_source);
        Box::pin(async move { Ok(source as Arc<dyn DisplayFrameSourcePort>) })
    }));
    options
}

/// ts: a chosen screen source shares one bounded frame only while its session runs
#[tokio::test]
async fn chosen_screen_source_shares_one_bounded_frame_only_while_session_runs() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    let fixture = mount_hook(screen_fixture_mount_parts(Arc::clone(&state), None, api, world)).await;
    assert!(fixture.controller().screen_share_available());
    assert_eq!(fixture.controller().screen_source_label(), None);
    fixture.controller().choose_screen_source().await;
    settle().await;
    assert_eq!(state.binds.lock().unwrap().len(), 1);
    assert_eq!(fixture.controller().screen_source_label().as_deref(), Some("Aiden window"));
    assert!(state.start_calls.lock().unwrap().is_empty(), "the picker alone never starts Live");
    assert!(state.frames_sent.lock().unwrap().is_empty(), "no frame flows before a session exists");
    fixture.controller().start().await;
    settle().await;
    assert_eq!(*state.start_calls.lock().unwrap(), vec![true]);
    assert!(fixture.controller().screen_active());
    assert_eq!(state.frames_sent.lock().unwrap().len(), 1);
    assert_eq!(state.frames_sent.lock().unwrap()[0].0, "screen-1");
    assert_eq!(state.frame_source.stops.load(Ordering::SeqCst), 0);
    assert_eq!(state.display_track.stops.load(Ordering::SeqCst), 0);
    fixture.controller().stop().await;
    settle().await;
    let sent_at_stop = state.frames_sent.lock().unwrap().len();
    assert_eq!(state.display_track.stops.load(Ordering::SeqCst), 1);
    assert_eq!(state.frame_source.stops.load(Ordering::SeqCst), 1);
    assert!(!fixture.controller().screen_active());
    assert_eq!(fixture.controller().screen_source_label(), None);
    settle().await;
    assert_eq!(state.frames_sent.lock().unwrap().len(), sent_at_stop, "no frame flows after Stop");
    fixture.unmount().await;
}

/// ts: the picker is unavailable until the screen gate admits this document
#[tokio::test]
async fn picker_unavailable_until_screen_gate_admits_document() {
    let state = ScreenState::new();
    {
        let mut snapshot = state.snapshot.lock().unwrap();
        snapshot.screen_share_allowed = Some(false);
    }
    let world = TestWorld::new();
    let api = state.api();
    let fixture = mount_hook(screen_fixture_mount_parts(Arc::clone(&state), None, api, world)).await;
    assert!(!fixture.controller().screen_share_available());
    fixture.controller().choose_screen_source().await;
    settle().await;
    assert!(state.binds.lock().unwrap().is_empty());
    assert_eq!(fixture.controller().screen_source_label(), None);
    fixture.unmount().await;
}

/// ts: a cancelled picker is nonfatal and releases unused binding authority
#[tokio::test]
async fn cancelled_picker_is_nonfatal_and_releases_unused_binding_authority() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    let options = screen_fixture_mount_parts(
        Arc::clone(&state),
        Some(Arc::new(|| Box::pin(async { Err(AssistantLiveError::Cancelled) }))),
        api,
        world,
    );
    let fixture = mount_hook(options).await;
    fixture.controller().choose_screen_source().await;
    settle().await;
    assert_eq!(state.binds.lock().unwrap().len(), 1);
    assert_eq!(state.releases.lock().unwrap().len(), 1, "a failed first pick releases authority");
    assert_eq!(fixture.controller().screen_error(), None);
    assert_eq!(fixture.controller().screen_source_label(), None);
    assert!(!fixture.controller().screen_busy());
    fixture.unmount().await;
}

/// ts: a picker failure that is not cancellation surfaces an accessible error
#[tokio::test]
async fn picker_failure_that_is_not_cancellation_surfaces_accessible_error() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    let options = screen_fixture_mount_parts(
        Arc::clone(&state),
        Some(Arc::new(|| Box::pin(async { Err(AssistantLiveError::Message("display denied".to_owned())) }))),
        api,
        world,
    );
    let fixture = mount_hook(options).await;
    fixture.controller().choose_screen_source().await;
    settle().await;
    assert_eq!(state.releases.lock().unwrap().len(), 1);
    assert!(fixture.controller().screen_error().unwrap_or_default().to_lowercase().contains("screen picker"));
    fixture.unmount().await;
}

/// ts: releasing setup fences and stops a display stream returned by a late picker
#[tokio::test]
async fn releasing_setup_fences_and_stops_display_stream_returned_by_late_picker() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    let picker = Deferred::<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>>::new();
    let picker_hook = picker.clone();
    let options =
        screen_fixture_mount_parts(Arc::clone(&state), Some(Arc::new(move || picker_hook.future())), api, world);
    let fixture = mount_hook(options).await;
    let controller = fixture.controller().clone();
    let choosing = tokio::spawn(async move { controller.choose_screen_source().await });
    settle().await;
    assert!(fixture.controller().screen_busy());
    fixture.controller().start().await;
    assert_eq!(fixture.start_calls(), 0, "Live cannot start while its picker is pending");
    fixture.controller().release_screen();
    settle().await;
    assert!(!fixture.controller().screen_busy());
    picker.resolve(Ok(Arc::new(FakeDisplayStream(vec![Arc::clone(&state.display_track)]))));
    choosing.await.unwrap();
    settle().await;
    assert_eq!(state.display_track.stops.load(Ordering::SeqCst), 1, "the late stream is stopped immediately");
    assert_eq!(*state.releases.lock().unwrap(), vec!["binding-1".to_owned()]);
    assert!(!fixture.controller().screen_busy());
    assert_eq!(fixture.controller().screen_source_label(), None);
    fixture.unmount().await;
}

/// ts: an API refresh cancels a pending picker and re-arms screen choice
#[tokio::test]
async fn api_refresh_cancels_pending_picker_and_rearms_screen_choice() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    let first_picker = Deferred::<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>>::new();
    let picks = Arc::new(AtomicUsize::new(0));
    let picks_hook = Arc::clone(&picks);
    let first_hook = first_picker.clone();
    let display_track = Arc::clone(&state.display_track);
    let get_display: Arc<dyn Fn() -> BoxFuture<Result<Arc<dyn DisplayMediaStream>, AssistantLiveError>> + Send + Sync> =
        Arc::new(move || {
            let n = picks_hook.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                first_hook.future()
            } else {
                let track = Arc::clone(&display_track);
                Box::pin(async move { Ok(Arc::new(FakeDisplayStream(vec![track])) as Arc<dyn DisplayMediaStream>) })
            }
        });
    let options = screen_fixture_mount_parts(Arc::clone(&state), Some(get_display), api, world);
    let fixture = mount_hook(options).await;
    let controller = fixture.controller().clone();
    let stale_choice = tokio::spawn(async move { controller.choose_screen_source().await });
    settle().await;
    assert!(fixture.controller().screen_busy());
    fixture.refresh_api().await;
    assert!(!fixture.controller().screen_busy());
    fixture.controller().choose_screen_source().await;
    settle().await;
    assert_eq!(picks.load(Ordering::SeqCst), 2, "the replacement effect accepts a new picker");
    first_picker.resolve(Ok(Arc::new(FakeDisplayStream(vec![FakeDisplayTrack::new("Aiden window")]))));
    stale_choice.await.unwrap();
    settle().await;
    assert_eq!(fixture.controller().screen_source_label().as_deref(), Some("Aiden window"));
    fixture.unmount().await;
}

/// ts: a rejected screen frame stops capture and releases its exact binding
#[tokio::test]
async fn rejected_screen_frame_stops_capture_and_releases_exact_binding() {
    let state = ScreenState::new();
    state.admit_frames.store(false, Ordering::SeqCst);
    let world = TestWorld::new();
    let api = state.api();
    let options = screen_fixture_mount_parts(Arc::clone(&state), None, api, world);
    let fixture = mount_hook(options).await;
    fixture.controller().choose_screen_source().await;
    settle().await;
    fixture.controller().start().await;
    settle().await;
    settle().await;
    assert_eq!(state.frames_sent.lock().unwrap().len(), 1);
    assert_eq!(state.frame_source.stops.load(Ordering::SeqCst), 1);
    assert_eq!(state.display_track.stops.load(Ordering::SeqCst), 1);
    assert_eq!(*state.releases.lock().unwrap(), vec!["binding-1".to_owned()]);
    assert!(!fixture.controller().screen_active());
    assert_eq!(fixture.controller().screen_source_label(), None);
    fixture.unmount().await;
}

/// ts: a pending Live start blocks display-source replacement
#[tokio::test]
async fn pending_live_start_blocks_display_source_replacement() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    let opening = Deferred::<Result<AssistantLiveSnapshot, String>>::new();
    let opening_hook = opening.clone();
    api.set_start_hook(Arc::new(move |_| opening_hook.future()));
    let options = screen_fixture_mount_parts(Arc::clone(&state), None, api, world);
    let fixture = mount_hook(options).await;
    fixture.controller().choose_screen_source().await;
    let controller = fixture.controller().clone();
    let starting = tokio::spawn(async move { controller.start().await });
    settle().await;
    assert!(fixture.controller().busy());
    fixture.controller().choose_screen_source().await;
    assert_eq!(state.binds.lock().unwrap().len(), 1, "busy start owns the selected binding");
    opening.resolve(Err("provider rejected start".to_owned()));
    starting.await.unwrap();
    settle().await;
    assert_eq!(*state.releases.lock().unwrap(), vec!["binding-1".to_owned()]);
    assert_eq!(fixture.controller().screen_source_label(), None);
    fixture.unmount().await;
}

/// ts: an externally ended display source stops the Live session instead of streaming a dead feed
#[tokio::test]
async fn externally_ended_display_source_stops_live_session_instead_of_streaming_dead_feed() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    let options = screen_fixture_mount_parts(Arc::clone(&state), None, api, world);
    let fixture = mount_hook(options).await;
    fixture.controller().choose_screen_source().await;
    settle().await;
    fixture.controller().start().await;
    settle().await;
    assert!(fixture.controller().screen_active());
    state.display_track.end_externally();
    settle().await;
    settle().await;
    assert!(!fixture.controller().active(), "the session stops with its source");
    assert!(!fixture.controller().screen_active());
    assert_eq!(fixture.controller().screen_source_label(), None);
    fixture.unmount().await;
}

/// ts: Live without a chosen source starts audio-only and the picker stays re-armable
#[tokio::test]
async fn live_without_chosen_source_starts_audio_only_and_picker_stays_rearmable() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    let options = screen_fixture_mount_parts(Arc::clone(&state), None, api, world);
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    settle().await;
    assert_eq!(*state.start_calls.lock().unwrap(), vec![false]);
    assert!(!fixture.controller().screen_active());
    assert_eq!(state.frame_source.captures.load(Ordering::SeqCst), 0);
    fixture.controller().stop().await;
    fixture.unmount().await;
}

/// ts: on Linux under X11 the person picks a screen in Aiden before capture, and cancelling binds nothing
#[tokio::test]
async fn linux_x11_custom_picker_and_cancel_binds_nothing() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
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
    let sources_hook = sources.clone();
    api.set_display_sources_hook(Arc::new(move || {
        let sources = sources_hook.clone();
        Box::pin(async move { Ok(LiveDisplaySources::List(sources)) })
    }));
    let bound_sources: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let bound_hook = Arc::clone(&bound_sources);
    let binds = Arc::new(AtomicUsize::new(0));
    let binds_hook = Arc::clone(&binds);
    api.set_bind_display_hook(Arc::new(move |source| {
        bound_hook.lock().unwrap().push(source);
        let n = binds_hook.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { Ok(Some(format!("binding-{n}"))) })
    }));
    let mut options = screen_fixture_mount_parts(Arc::clone(&state), None, api, world);
    options.platform = Some("linux".to_owned());
    let fixture = mount_hook(options).await;
    let controller = fixture.controller().clone();
    let choosing = tokio::spawn(async move { controller.choose_screen_source().await });
    settle().await;
    settle_until(|| fixture.controller().screen_source_choices().is_some(), "the Linux picker").await;
    assert_eq!(fixture.controller().screen_source_choices(), Some(sources));
    assert!(fixture.controller().screen_busy());
    assert_eq!(binds.load(Ordering::SeqCst), 0, "nothing is bound before the person picks");
    fixture.controller().pick_screen_source(None);
    choosing.await.unwrap();
    settle().await;
    assert_eq!(fixture.controller().screen_source_choices(), None);
    assert_eq!(binds.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.controller().screen_error(), None, "cancelling is not an error");
    assert!(!fixture.controller().screen_busy());
    let controller = fixture.controller().clone();
    let choosing_again = tokio::spawn(async move { controller.choose_screen_source().await });
    settle().await;
    settle_until(|| fixture.controller().screen_source_choices().is_some(), "the Linux picker again").await;
    fixture.controller().pick_screen_source(Some("window:9:0".to_owned()));
    choosing_again.await.unwrap();
    settle().await;
    assert_eq!(*bound_sources.lock().unwrap(), vec![Some("window:9:0".to_owned())]);
    assert_eq!(fixture.controller().screen_source_label().as_deref(), Some("Aiden window"));
    fixture.unmount().await;
}

/// ts: on Wayland the desktop portal picks, so Aiden binds without a source of its own
#[tokio::test]
async fn linux_wayland_uses_portal_system_picker() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    api.set_display_sources_hook(Arc::new(|| Box::pin(async { Ok(LiveDisplaySources::Portal) })));
    let bound_sources: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let bound_hook = Arc::clone(&bound_sources);
    api.set_bind_display_hook(Arc::new(move |source| {
        bound_hook.lock().unwrap().push(source);
        Box::pin(async { Ok(Some("binding-portal".to_owned())) })
    }));
    let mut options = screen_fixture_mount_parts(Arc::clone(&state), None, api, world);
    options.platform = Some("linux".to_owned());
    let fixture = mount_hook(options).await;
    fixture.controller().choose_screen_source().await;
    settle().await;
    assert_eq!(fixture.controller().screen_source_choices(), None, "Aiden shows no picker of its own");
    assert_eq!(*bound_sources.lock().unwrap(), vec![None]);
    assert_eq!(fixture.controller().screen_source_label().as_deref(), Some("Aiden window"));
    fixture.unmount().await;
}

/// ts: closing setup while Aiden's screen picker is open cancels it
#[tokio::test]
async fn closing_setup_while_aidens_screen_picker_is_open_cancels_it() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    let sources = vec![aiden_live::gemini_live::display_source_picker::LiveDisplaySourceSummary {
        id: "screen:0:0".to_owned(),
        name: "Entire screen".to_owned(),
        kind: "screen".to_owned(),
        thumbnail: String::new(),
    }];
    api.set_display_sources_hook(Arc::new(move || {
        let sources = sources.clone();
        Box::pin(async move { Ok(LiveDisplaySources::List(sources)) })
    }));
    let binds = Arc::new(AtomicUsize::new(0));
    let binds_hook = Arc::clone(&binds);
    api.set_bind_display_hook(Arc::new(move |_| {
        binds_hook.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Some("binding-1".to_owned())) })
    }));
    let mut options = screen_fixture_mount_parts(Arc::clone(&state), None, api, world);
    options.platform = Some("linux".to_owned());
    let fixture = mount_hook(options).await;
    fixture.controller().set_setup_open(true).await;
    let controller = fixture.controller().clone();
    let choosing = tokio::spawn(async move { controller.choose_screen_source().await });
    settle().await;
    settle_until(|| fixture.controller().screen_source_choices().is_some(), "the Linux picker").await;
    fixture.controller().set_setup_open(false).await;
    choosing.await.unwrap();
    settle().await;
    assert_eq!(fixture.controller().screen_source_choices(), None);
    assert_eq!(binds.load(Ordering::SeqCst), 0);
    fixture.unmount().await;
}

/// ts: a Linux desktop with nothing to share says so
#[tokio::test]
async fn linux_desktop_with_nothing_to_share_says_so() {
    let state = ScreenState::new();
    let world = TestWorld::new();
    let api = state.api();
    api.set_display_sources_hook(Arc::new(|| Box::pin(async { Ok(LiveDisplaySources::List(Vec::new())) })));
    let mut options = screen_fixture_mount_parts(Arc::clone(&state), None, api, world);
    options.platform = Some("linux".to_owned());
    let fixture = mount_hook(options).await;
    fixture.controller().choose_screen_source().await;
    settle().await;
    assert!(fixture.controller().screen_error().unwrap_or_default().contains("couldn’t find a screen or window"));
    fixture.unmount().await;
}

/// ts: queued deferred Live launch waits through provider refresh when microphone readiness resolves mid-refresh
#[tokio::test]
async fn queued_deferred_live_launch_waits_through_provider_refresh() {
    let initial_status = Deferred::<Result<AssistantLiveSnapshot, String>>::new();
    let refreshed_status = Deferred::<Result<AssistantLiveSnapshot, String>>::new();
    let mic_status = Deferred::<Result<String, String>>::new();
    let status_call_count = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    let opened_settings: Arc<Mutex<Vec<String>>> = Arc::default();
    let api = TestApi::new();
    let count_initial = initial_status.clone();
    let count_refreshed = refreshed_status.clone();
    let count_hook = Arc::clone(&status_call_count);
    api.set_status_hook(Arc::new(move || {
        let n = count_hook.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 { count_initial.future() } else { count_refreshed.future() }
    }));
    let starts_hook = Arc::clone(&starts);
    api.set_start_hook(Arc::new(move |_| {
        starts_hook.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(ok_snapshot(true, "available", "open", Some("session-refreshed"))) })
    }));
    let mic_hook = mic_status.clone();
    let opened_hook = Arc::clone(&opened_settings);
    let mut options = Options::default();
    options.api = Some(api);
    options.availability_refresh_ready = Some(true);
    options.availability_refresh_token = Some(1);
    options.get_microphone_status = Some(Arc::new(move || mic_hook.future()));
    options.computer_use =
        Some(computer_use_with(status_computer_use(false, ComputerUseState::Unsupported, "", false, false, false)));
    options.setup_completed = true;
    options.open_settings = Some(Arc::new(move |section| opened_hook.lock().unwrap().push(section.to_owned())));
    let fixture = mount_hook(options).await;
    fixture.controller().request_open();
    initial_status.resolve(Ok(ok_snapshot(false, "missing_google_credential", "idle", None)));
    settle_until(|| fixture.controller().availability_checked(), "initial availability check to settle").await;
    assert_eq!(fixture.controller().microphone_permission(), AssistantLiveMicrophonePermission::Checking);
    assert!(opened_settings.lock().unwrap().is_empty());
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    fixture.controller().set_availability_refresh_ready(false, 1);
    settle().await;
    assert!(!fixture.controller().availability_checked());
    mic_status.resolve(Ok("granted".to_owned()));
    settle_until(
        || fixture.controller().microphone_permission() == AssistantLiveMicrophonePermission::Granted,
        "microphone status to settle",
    )
    .await;
    settle().await;
    assert!(opened_settings.lock().unwrap().is_empty());
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    fixture.controller().set_availability_refresh_ready(true, 2);
    settle().await;
    assert_eq!(status_call_count.load(Ordering::SeqCst), 2);
    assert!(!fixture.controller().availability_checked());
    assert!(opened_settings.lock().unwrap().is_empty());
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    refreshed_status.resolve(Ok(ok_snapshot(true, "available", "idle", None)));
    settle_until(|| starts.load(Ordering::SeqCst) == 1, "deferred Live launch to start after refreshed status settles")
        .await;
    assert!(fixture.controller().availability_checked());
    assert!(opened_settings.lock().unwrap().is_empty());
    fixture.unmount().await;
}

/// ts: provider refresh re-enables availabilityChecked if the refreshed status request fails
#[tokio::test]
async fn provider_refresh_reenables_availability_checked_on_failure() {
    let attempt = Arc::new(AtomicUsize::new(0));
    let refreshed = Deferred::<Result<AssistantLiveSnapshot, String>>::new();
    let api = TestApi::new();
    let attempt_hook = Arc::clone(&attempt);
    let refreshed_hook = refreshed.clone();
    api.set_status_hook(Arc::new(move || {
        let n = attempt_hook.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 {
            Box::pin(async { Ok(ok_snapshot(false, "missing_google_credential", "idle", None)) })
        } else {
            refreshed_hook.future()
        }
    }));
    api.set_start_hook(Arc::new(|_| {
        Box::pin(async { Ok(ok_snapshot(false, "missing_google_credential", "idle", None)) })
    }));
    api.set_stop_hook(Arc::new(|| {
        Box::pin(async { Ok(ok_snapshot(false, "missing_google_credential", "idle", None)) })
    }));
    let mut options = Options::default();
    options.api = Some(api);
    options.availability_refresh_token = Some(1);
    let fixture = mount_hook(options).await;
    settle_until(|| fixture.controller().availability_checked(), "initial status check").await;
    fixture.controller().refresh_availability();
    settle_until(|| attempt.load(Ordering::SeqCst) == 2, "refreshed status request to start").await;
    assert!(!fixture.controller().availability_checked());
    refreshed.resolve(Err("transient IPC failure".to_owned()));
    settle_until(|| fixture.controller().availability_checked(), "failed status check to settle").await;
    fixture.unmount().await;
}

/// Rust only (the spec's `stop` puts `api.stop()` and the status read in one `try`): a stop whose
/// outcome can not be read stays visible as closing, so the person can stop again.
#[tokio::test]
async fn a_stop_whose_status_can_not_be_read_stays_open_to_a_second_stop() {
    let api = TestApi::new();
    let mut options = Options::default();
    options.api = Some(api.clone());
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    assert!(fixture.controller().active());
    api.set_status_hook(Arc::new(|| Box::pin(async { Err("ipc failed".to_owned()) })));
    fixture.controller().stop().await;
    assert_eq!(fixture.controller().state(), "closing");
    assert!(!fixture.controller().microphone_active());
    let error = fixture.controller().error().unwrap_or_default();
    assert!(error.contains("could not confirm the provider session closed"), "{error}");
    fixture.unmount().await;
}

/// Rust only: presses run on several workers, so two starts can pass the first check together.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn presses_that_race_start_one_session() {
    for _ in 0..40 {
        let api = TestApi::new();
        let mut options = Options::default();
        options.api = Some(api.clone());
        let fixture = mount_hook(options).await;
        // A press before the window knows Live is ready does nothing.
        settle_until_ready_to_start(&fixture).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(4));
        let mut presses = Vec::new();
        for _ in 0..4 {
            let (controller, barrier) = (fixture.controller().clone(), Arc::clone(&barrier));
            presses.push(tokio::spawn(async move {
                barrier.wait().await;
                controller.start().await;
            }));
        }
        for press in presses {
            press.await.unwrap();
        }
        assert!(fixture.controller().error().is_none(), "{:?}", fixture.controller().error());
        assert!(fixture.controller().microphone_active());
        fixture.unmount().await;
    }
}

/// Rust only: a press that was queued while Live started must not start over the running session.
#[tokio::test]
async fn a_late_press_leaves_the_running_session_alone() {
    let api = TestApi::new();
    let mut options = Options::default();
    options.api = Some(api.clone());
    let fixture = mount_hook(options).await;
    fixture.controller().start().await;
    assert!(fixture.controller().microphone_active());
    let restarted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&restarted);
    api.set_start_hook(Arc::new(move |_intent| {
        count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err("a session is already running".to_owned()) })
    }));
    fixture.controller().start().await;
    assert_eq!(restarted.load(Ordering::SeqCst), 0);
    assert!(fixture.controller().error().is_none());
    assert!(fixture.controller().microphone_active());
    fixture.unmount().await;
}
