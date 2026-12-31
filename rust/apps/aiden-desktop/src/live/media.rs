//! Aiden Live's real devices: the microphone (Rune's live capture, never written to disk), the
//! speakers (Rune's streaming output) and, on macOS, still frames of the main display.
//!
//! Nothing here opens a device until the Live controller asks for it, which it does only after
//! the user pressed Start Live or chose a screen. Stopping a track or closing a context releases
//! the device.

#![allow(clippy::disallowed_methods, reason = "follows real audio devices off the UI thread")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aiden_live::assistant_live_controller::{
    AssistantLiveError, AudioNodePort, CaptureContextPort, DisplayFrameSourcePort, MicrophoneStreamPort,
    MicrophoneTrackPort, PlaybackBufferPort, PlaybackContextPort, PlaybackSourcePort, WorkletMessage, WorkletPort,
};
use aiden_live::live_session_bus::BoxFuture;
use aiden_live::media_core::{
    DisplayMediaStream, DisplayMediaTrack, GEMINI_LIVE_FRAME_JPEG_QUALITY, GEMINI_LIVE_MAX_FRAME_BYTES,
    GEMINI_LIVE_WORKLET_SAMPLE_RATE, GeminiLivePcmChunker, gemini_live_scaled_frame_size,
};

use super::audio_devices::{LiveAudio, LiveInput};
use super::voice_unit::{CallSlot, CallState, VOICE_RATE, VoiceCall};
use super::{live_runtime, locked};

/// Live's microphone rate; the system resamples whatever the device records to it.
const MIC_RATE: u32 = GEMINI_LIVE_WORKLET_SAMPLE_RATE;
/// How often a microphone that sends nothing is checked for having been unplugged.
const MIC_CHECK: Duration = Duration::from_millis(500);
/// The gap between packets when several are due at once. The controller sends at most four at a
/// time and drops the rest, so a burst from the device must not outrun it.
const MIC_PACKET_GAP: Duration = Duration::from_millis(2);
/// How often, and how long apart, the microphone is opened again after its unit was lost.
const REOPEN_TRIES: u32 = 5;
const REOPEN_WAIT: Duration = Duration::from_millis(300);
/// How late the system may hand audio over, in seconds. Live adds it to the capture clock when it
/// decides whether speech began before a question, so it errs on the long side.
const MIC_LATENCY_SECONDS: f64 = 0.25;

const PLAYBACK_RATE: u32 = VOICE_RATE;
/// The next reply chunk is asked for this much before the current one runs out, so there is no gap.
const PLAYBACK_LEAD_FRAMES: usize = PLAYBACK_RATE as usize / 25;
/// How much longer than its own length a chunk may take: a device that changes needs a moment.
const PLAYBACK_PATIENCE: Duration = Duration::from_secs(4);

// ---------------------------------------------------------------------------------------------
// Microphone.

type OpenMicrophone = Arc<dyn Fn(rune::AudioInputConfig) -> Result<LiveInput, AssistantLiveError> + Send + Sync>;

/// The microphone Live opens for a session. Each session gets its own [`Capture`].
pub(super) struct LiveMicrophone {
    open_stream: OpenMicrophone,
    current: Mutex<Option<Arc<Capture>>>,
}

impl LiveMicrophone {
    /// The session's microphone.
    pub(super) fn device(user_data: &Path, audio: &Arc<LiveAudio>) -> Arc<Self> {
        // Files an earlier build recorded into, and frames a crash left behind.
        remove_captures(&capture_dir(user_data));
        drop(std::fs::remove_file(user_data.join("live-mic.wav")));
        let audio = Arc::clone(audio);
        Self::new(Arc::new(move |config| audio.open_microphone(config)))
    }

    fn new(open_stream: OpenMicrophone) -> Arc<Self> {
        Arc::new(Self { open_stream, current: Mutex::new(None) })
    }

    /// Opens the device, or says why it can't, before it answers; that can take a moment, so never
    /// on the window's thread. A capture still open is stopped first.
    pub(super) fn open(&self) -> Result<Arc<dyn MicrophoneStreamPort>, AssistantLiveError> {
        self.stop();
        let capture = Arc::new(Capture {
            input: Mutex::new((self.open_stream)(rune::AudioInputConfig::new(MIC_RATE, 1))?),
            open_stream: Arc::clone(&self.open_stream),
            stopped: AtomicBool::new(false),
            following: AtomicBool::new(false),
            handler: Mutex::new(None),
            epoch: Instant::now(),
        });
        *locked(&self.current) = Some(Arc::clone(&capture));
        Ok(Arc::new(MicrophoneStream(capture)))
    }

    /// The capture context over the capture just opened.
    pub(super) fn context(&self) -> Arc<dyn CaptureContextPort> {
        Arc::new(CaptureContext { capture: locked(&self.current).clone(), epoch: Instant::now() })
    }

    /// The packet source over the capture just opened.
    pub(super) fn worklet(&self) -> Arc<dyn WorkletPort> {
        Arc::new(CaptureWorklet(locked(&self.current).clone()))
    }

    /// Releases the microphone, whatever the controller still holds.
    pub(super) fn stop(&self) {
        let capture = locked(&self.current).take();
        if let Some(capture) = capture {
            capture.stop();
        }
    }
}

impl Drop for LiveMicrophone {
    fn drop(&mut self) {
        self.stop();
    }
}

fn capture_dir(user_data: &Path) -> PathBuf {
    user_data.join("live-capture")
}

/// Removes the files this module writes; anything else in the folder stays.
fn remove_captures(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("mic-") || name.starts_with("frame-") {
            drop(std::fs::remove_file(entry.path()));
        }
    }
}

fn create_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|error| error.to_string())?;
    }
    Ok(())
}

type PacketHandler = Arc<dyn Fn(WorkletMessage) + Send + Sync>;

/// What the microphone heard, when it arrived, and whether audio is missing before it.
type Heard = (Vec<f32>, f64, bool);

/// One session's open microphone.
struct Capture {
    input: Mutex<LiveInput>,
    /// Opens the microphone again when an echo-cancelled unit is lost.
    open_stream: OpenMicrophone,
    stopped: AtomicBool,
    following: AtomicBool,
    handler: Mutex<Option<PacketHandler>>,
    /// Zero of the capture clock, shared with [`CaptureContext::current_time`].
    epoch: Instant,
}

impl Capture {
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        locked(&self.handler).take();
        close_input(&locked(&self.input));
    }

    fn seconds(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    /// Starts receiving what the open microphone hears, and its rate.
    fn listen(&self) -> (Receiver<Heard>, u32) {
        let epoch = self.epoch;
        let (heard, arrived) = channel::<Heard>();
        let rate = match &*locked(&self.input) {
            LiveInput::Stream(stream) => {
                stream.set_callback(Some(Arc::new(move |samples: &[f32]| {
                    heard.send((samples.to_vec(), epoch.elapsed().as_secs_f64(), false)).ok();
                })));
                MIC_RATE
            }
            LiveInput::Voice(call) => {
                call.listen(move |samples, gap| {
                    heard.send((samples.to_vec(), epoch.elapsed().as_secs_f64(), gap)).ok();
                });
                VOICE_RATE
            }
        };
        (arrived, rate)
    }

    /// Starts handing packets to the worklet's handler. Audio from before this call is dropped, as
    /// a suspended audio context drops it.
    fn follow(self: &Arc<Self>) -> Result<(), String> {
        if self.stopped.load(Ordering::SeqCst) || self.following.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let (mut arrived, rate) = self.listen();
        let mut packets = Packets::new(rate)?;
        let capture = Arc::clone(self);
        std::thread::spawn(move || {
            while capture.hand_over(&arrived, packets) {
                if !capture.reopen() {
                    return;
                }
                let (again, rate) = capture.listen();
                arrived = again;
                packets = match Packets::new(rate) {
                    Ok(packets) => packets,
                    Err(_) => return,
                };
            }
        });
        Ok(())
    }

    /// Hands packets over until the microphone stops. Whether it was an echo-cancelled unit that
    /// was lost, so that the call goes on with another microphone.
    fn hand_over(&self, arrived: &Receiver<Heard>, mut packets: Packets) -> bool {
        while !self.stopped.load(Ordering::SeqCst) {
            let (samples, at, gap) = match arrived.recv_timeout(MIC_CHECK) {
                Ok(heard) => heard,
                Err(RecvTimeoutError::Timeout) => {
                    if let LiveInput::Stream(stream) = &*locked(&self.input)
                        && !stream.is_running()
                    {
                        eprintln!("aiden: Live's microphone stopped: {:?}", stream.state());
                    } else {
                        continue;
                    }
                    self.stop();
                    return false;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return matches!(&*locked(&self.input), LiveInput::Voice(call) if call.state() == CallState::Lost);
                }
            };
            if gap {
                packets.restart();
            }
            for (data, captured_until) in packets.push(&samples, at) {
                if self.stopped.load(Ordering::SeqCst) {
                    return false;
                }
                let handler = locked(&self.handler).clone();
                if let Some(handler) = handler {
                    handler(WorkletMessage::Pcm { data, captured_until: Some(captured_until) });
                }
                std::thread::sleep(MIC_PACKET_GAP);
            }
        }
        false
    }

    /// Replaces a lost unit. Whether the call has a microphone again.
    fn reopen(&self) -> bool {
        for _ in 0..REOPEN_TRIES {
            // Devices that just changed need a moment.
            std::thread::sleep(REOPEN_WAIT);
            if self.stopped.load(Ordering::SeqCst) {
                return false;
            }
            let Ok(opened) = (self.open_stream)(rune::AudioInputConfig::new(MIC_RATE, 1)) else { continue };
            let mut input = locked(&self.input);
            if self.stopped.load(Ordering::SeqCst) {
                // The call ended meanwhile.
                close_input(&opened);
                return false;
            }
            *input = opened;
            return true;
        }
        eprintln!("aiden: Live's microphone stopped: no microphone could be opened after its unit was lost");
        self.stop();
        false
    }
}

fn close_input(input: &LiveInput) {
    match input {
        LiveInput::Stream(stream) => {
            stream.set_callback(None);
            stream.stop();
        }
        LiveInput::Voice(call) => call.end(),
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Cuts what the microphone heard into 20 ms packets stamped on the capture clock.
struct Packets {
    chunker: GeminiLivePcmChunker,
    /// The microphone's samples per second.
    rate: f64,
    heard: u64,
    /// Samples in the packets handed out so far.
    packed: u64,
    /// When the capture began. Every arrival gives an upper bound (its audio was captured before
    /// it came), so the smallest one is kept.
    began: f64,
}

impl Packets {
    fn new(rate: u32) -> Result<Self, String> {
        let rate = f64::from(rate);
        let chunker = GeminiLivePcmChunker::new(rate)?;
        Ok(Self { chunker, rate, heard: 0, packed: 0, began: f64::INFINITY })
    }

    /// The microphone was silent for an unknown time: what comes next is a new capture.
    fn restart(&mut self) {
        self.chunker.reset();
        (self.heard, self.packed, self.began) = (0, 0, f64::INFINITY);
    }

    fn push(&mut self, samples: &[f32], arrived_at: f64) -> Vec<(Vec<u8>, f64)> {
        self.heard += samples.len() as u64;
        self.began = self.began.min(arrived_at - self.heard as f64 / self.rate);
        let mut stamped = Vec::new();
        for data in self.chunker.push(samples) {
            self.packed += (data.len() / 2) as u64;
            stamped.push((data, self.began + self.packed as f64 / f64::from(MIC_RATE)));
        }
        stamped
    }
}

struct MicrophoneStream(Arc<Capture>);

impl MicrophoneStreamPort for MicrophoneStream {
    fn tracks(&self) -> Vec<Arc<dyn MicrophoneTrackPort>> {
        vec![Arc::new(MicrophoneTrack(Arc::clone(&self.0)))]
    }
}

struct MicrophoneTrack(Arc<Capture>);

impl MicrophoneTrackPort for MicrophoneTrack {
    fn stop(&self) {
        self.0.stop();
    }
    fn latency(&self) -> Option<f64> {
        Some(MIC_LATENCY_SECONDS)
    }
}

/// The device feeds the packets itself, so the node graph has nothing to connect.
struct AudioNode;

impl AudioNodePort for AudioNode {
    fn connect(&self, _to: &Arc<dyn AudioNodePort>) {}
    fn disconnect(&self) {}
}

struct CaptureWorklet(Option<Arc<Capture>>);

impl WorkletPort for CaptureWorklet {
    fn connect(&self, _to: &Arc<dyn AudioNodePort>) {}
    fn disconnect(&self) {}
    fn set_on_message(&self, handler: Option<PacketHandler>) {
        if let Some(capture) = &self.0 {
            *locked(&capture.handler) = handler;
        }
    }
}

struct CaptureContext {
    capture: Option<Arc<Capture>>,
    epoch: Instant,
}

impl CaptureContextPort for CaptureContext {
    fn current_time(&self) -> f64 {
        self.capture.as_ref().map_or_else(|| self.epoch.elapsed().as_secs_f64(), |capture| capture.seconds())
    }
    fn create_media_stream_source(&self) -> Arc<dyn AudioNodePort> {
        Arc::new(AudioNode)
    }
    fn create_gain(&self) -> Arc<dyn AudioNodePort> {
        Arc::new(AudioNode)
    }
    fn destination(&self) -> Arc<dyn AudioNodePort> {
        Arc::new(AudioNode)
    }
    fn resume(&self) -> BoxFuture<Result<(), String>> {
        let resumed = match &self.capture {
            Some(capture) if !capture.stopped.load(Ordering::SeqCst) => capture.follow(),
            _ => Err("The microphone stopped before Live could use it.".to_owned()),
        };
        Box::pin(async move { resumed })
    }
    fn close(&self) -> BoxFuture<Result<(), String>> {
        if let Some(capture) = &self.capture {
            capture.stop();
        }
        Box::pin(async { Ok(()) })
    }
}

// ---------------------------------------------------------------------------------------------
// Speakers.

type OpenOutput = Arc<dyn Fn(rune::AudioOutputSpec, &str) -> Result<rune::AudioOutput, String> + Send + Sync>;

/// Live's speech output (`AudioContext` at 24 kHz). The device opens when a session prepares it.
pub(super) struct PlaybackContext {
    open: OpenOutput,
    /// The session's echo-cancelled unit; speech goes through it for as long as it runs.
    voice: Arc<CallSlot>,
    device: Mutex<String>,
    output: Mutex<Option<rune::AudioOutput>>,
}

impl PlaybackContext {
    /// The session's speaker.
    pub(super) fn device(audio: &Arc<LiveAudio>) -> Arc<Self> {
        let (device, voice, audio) = (audio.session_output(), audio.voice(), Arc::clone(audio));
        let open = move |spec: rune::AudioOutputSpec, device: &str| {
            audio.open_output(spec, device).map_err(|error| match error {
                AssistantLiveError::Device(message) | AssistantLiveError::Message(message) => message,
                AssistantLiveError::Cancelled => "The speaker was not opened.".to_owned(),
            })
        };
        Self::new(Arc::new(open), device, voice)
    }

    fn new(open: OpenOutput, device: String, voice: Arc<CallSlot>) -> Arc<Self> {
        Arc::new(Self { open, voice, device: Mutex::new(device), output: Mutex::new(None) })
    }

    /// Where speech goes now.
    fn speaker(&self) -> Result<Route, String> {
        let call = locked(&self.voice).clone();
        let Some(call) = call else { return self.output().map(|output| Route::To(Speaker::Stream(output))) };
        Ok(match call.state() {
            CallState::Running => {
                // The unit has the speaker now. If it is lost, the speaker opens again.
                let unused = locked(&self.output).take();
                drop(unused);
                Route::To(Speaker::Voice(call))
            }
            CallState::Lost => Route::Switching,
            CallState::Ended => Route::Ended,
        })
    }

    fn output(&self) -> Result<rune::AudioOutput, String> {
        let mut output = locked(&self.output);
        if let Some(output) = output.as_ref() {
            return Ok(output.clone());
        }
        let spec = rune::AudioOutputSpec::new(rune::SampleFormat::I16, PLAYBACK_RATE, 1)
            .app_name("Aiden")
            .stream_name("Aiden Live");
        let opened = (self.open)(spec, &locked(&self.device))?;
        *output = Some(opened.clone());
        Ok(opened)
    }
}

enum Route {
    To(Speaker),
    /// The unit was lost and the microphone is being opened again, maybe with a new unit.
    Switching,
    /// The call is over.
    Ended,
}

/// An open speaker.
#[derive(Clone)]
enum Speaker {
    Stream(rune::AudioOutput),
    Voice(Arc<VoiceCall>),
}

impl Speaker {
    /// Queues speech and plays it; answers how many samples it took.
    fn push(&self, speech: &[i16]) -> Result<usize, String> {
        match self {
            Self::Stream(output) => match output.push_i16(speech) {
                Ok(frames) => {
                    output.play();
                    Ok(frames)
                }
                Err(rune::AudioPushError::Full) => Ok(0),
                Err(error) => Err(error.to_string()),
            },
            // A closed unit is lost or ended, which the next look at the route says.
            Self::Voice(call) => match call.push(speech) {
                Ok(frames) => Ok(frames),
                Err(rune::VoicePushError::Full | rune::VoicePushError::Closed) => Ok(0),
                Err(error) => Err(error.to_string()),
            },
        }
    }

    fn queued(&self) -> usize {
        match self {
            Self::Stream(output) => output.position().queued_frames() as usize,
            Self::Voice(call) => call.queued(),
        }
    }

    fn flush(&self) {
        match self {
            Self::Stream(output) => output.flush(),
            Self::Voice(call) => call.clear(),
        }
    }
}

/// The controller's handle to one [`PlaybackContext`].
pub(super) struct Playback(pub(super) Arc<PlaybackContext>);

impl PlaybackContextPort for Playback {
    fn state(&self) -> String {
        "running".to_owned()
    }
    fn set_sink_id(&self, device_id: String) -> BoxFuture<Result<(), String>> {
        *locked(&self.0.device) = device_id;
        // Opening here lets a missing or busy output fail the start instead of playing nothing.
        let opened = self.0.output().map(drop);
        Box::pin(async move { opened })
    }
    fn resume(&self) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn close(&self) -> BoxFuture<Result<(), String>> {
        let output = locked(&self.0.output).take();
        if let Some(output) = output {
            output.flush();
        }
        Box::pin(async { Ok(()) })
    }
    fn create_buffer(&self, _channels: usize, length: usize, _sample_rate: u32) -> Arc<dyn PlaybackBufferPort> {
        Arc::new(PlaybackBuffer(Mutex::new(vec![0.0; length])))
    }
    fn create_source(&self) -> Arc<dyn PlaybackSourcePort> {
        Arc::new(PlaybackSource {
            context: Arc::clone(&self.0),
            samples: Mutex::new(Vec::new()),
            on_ended: Arc::new(Mutex::new(None)),
            playing: Arc::new(Mutex::new(Playing { stopped: false, speaker: None })),
        })
    }
}

struct PlaybackBuffer(Mutex<Vec<f32>>);

impl PlaybackBufferPort for PlaybackBuffer {
    fn copy_from(&self, samples: &[f32]) {
        *locked(&self.0) = samples.to_vec();
    }
    fn samples(&self) -> Option<Vec<f32>> {
        Some(locked(&self.0).clone())
    }
}

type OnEnded = Box<dyn FnOnce() + Send>;

/// Held while audio is pushed, so a stop can't be followed by more of the stopped chunk.
struct Playing {
    stopped: bool,
    speaker: Option<Speaker>,
}

struct PlaybackSource {
    context: Arc<PlaybackContext>,
    samples: Mutex<Vec<f32>>,
    on_ended: Arc<Mutex<Option<OnEnded>>>,
    playing: Arc<Mutex<Playing>>,
}

impl PlaybackSourcePort for PlaybackSource {
    fn set_buffer(&self, buffer: Arc<dyn PlaybackBufferPort>) {
        if let Some(samples) = buffer.samples() {
            *locked(&self.samples) = samples;
        }
    }

    fn set_on_ended(&self, on_ended: Option<OnEnded>) {
        *locked(&self.on_ended) = on_ended;
    }

    fn start(&self) {
        let pcm: Vec<i16> =
            locked(&self.samples).iter().map(|sample| (sample.clamp(-1.0, 1.0) * 32_767.0) as i16).collect();
        let context = Arc::clone(&self.context);
        let playing = Arc::clone(&self.playing);
        let on_ended = Arc::clone(&self.on_ended);
        if let Some(runtime) = live_runtime() {
            runtime.spawn(async move {
                if let Err(error) = feed(&context, &pcm, &playing).await {
                    eprintln!("aiden: Live couldn't play speech: {error}");
                }
                if locked(&playing).stopped {
                    return;
                }
                let ended = locked(&on_ended).take();
                if let Some(ended) = ended {
                    ended();
                }
            });
        }
    }

    fn stop(&self) {
        let mut playing = locked(&self.playing);
        playing.stopped = true;
        // Whatever this source pushed but nobody heard yet goes too: the user talked over it.
        if let Some(speaker) = playing.speaker.take() {
            speaker.flush();
        }
    }

    fn disconnect(&self) {}
}

/// Pushes `pcm` as the ring takes it, then waits until it is nearly heard. Speech a lost unit did
/// not play yet goes to the speaker that follows it.
async fn feed(context: &PlaybackContext, pcm: &[i16], playing: &Mutex<Playing>) -> Result<(), String> {
    let seconds = pcm.len() as f64 / f64::from(PLAYBACK_RATE);
    // A device that stops consuming must not hold the reply forever.
    let deadline = Instant::now() + Duration::from_secs_f64(seconds) + PLAYBACK_PATIENCE;
    let mut pushed = 0_usize;
    while Instant::now() < deadline {
        let route = context.speaker()?;
        let wait = {
            let mut playing = locked(playing);
            if playing.stopped {
                return Ok(());
            }
            if let Some(Speaker::Voice(call)) = &playing.speaker
                && call.state() == CallState::Lost
            {
                pushed = pushed.saturating_sub(call.queued());
                playing.speaker = None;
            }
            match route {
                Route::Ended => return Ok(()),
                Route::Switching => 10,
                Route::To(speaker) => {
                    if pushed < pcm.len() {
                        pushed += speaker.push(&pcm[pushed..])?;
                    }
                    let queued = speaker.queued();
                    playing.speaker = Some(speaker);
                    if pushed < pcm.len() {
                        10
                    } else if queued > PLAYBACK_LEAD_FRAMES {
                        5
                    } else {
                        return Ok(());
                    }
                }
            }
        };
        tokio::time::sleep(Duration::from_millis(wait)).await;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Screen frames (macOS main display).

/// The one source Aiden can capture itself: the main display, in full.
pub(super) const MAIN_DISPLAY_SOURCE_ID: &str = "screen:0:0";
/// What the user sees while choosing it and while it is shared.
pub(super) const MAIN_DISPLAY_LABEL: &str = "Entire screen";

struct DisplayTrack {
    stopped: AtomicBool,
}

impl DisplayMediaTrack for DisplayTrack {
    fn ready_state(&self) -> String {
        if self.stopped.load(Ordering::SeqCst) { "ended" } else { "live" }.to_owned()
    }
    // Frames are taken one at a time, so there is no system stream that could end on its own.
    fn add_ended_listener(&self, _listener: Arc<dyn Fn() + Send + Sync>) {}
    fn remove_ended_listener(&self, _listener: &Arc<dyn Fn() + Send + Sync>) {}
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
    fn label(&self) -> Option<String> {
        Some(MAIN_DISPLAY_LABEL.to_owned())
    }
}

/// The main display, once the user chose it. Nothing is captured until the session asks for frames.
pub(super) struct MainDisplay(Arc<DisplayTrack>);

impl MainDisplay {
    pub(super) fn new() -> Self {
        Self(Arc::new(DisplayTrack { stopped: AtomicBool::new(false) }))
    }
}

impl DisplayMediaStream for MainDisplay {
    fn get_tracks(&self) -> Vec<Arc<dyn DisplayMediaTrack>> {
        vec![Arc::clone(&self.0) as Arc<dyn DisplayMediaTrack>]
    }
}

/// Takes one still of the main display per request with the system's `screencapture`.
pub(super) struct MainDisplayFrames {
    dir: PathBuf,
    track: Arc<dyn DisplayMediaTrack>,
    sequence: AtomicU64,
}

impl MainDisplayFrames {
    pub(super) fn new(user_data: &Path, track: Arc<dyn DisplayMediaTrack>) -> Self {
        Self { dir: capture_dir(user_data), track, sequence: AtomicU64::new(0) }
    }
}

impl DisplayFrameSourcePort for MainDisplayFrames {
    fn capture(&self) -> BoxFuture<Result<Option<Vec<u8>>, String>> {
        if self.track.ready_state() == "ended" {
            return Box::pin(async { Ok(None) });
        }
        let number = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
        let dir = self.dir.clone();
        let track = Arc::clone(&self.track);
        Box::pin(async move {
            let frame = tokio::task::spawn_blocking(move || {
                create_private_dir(&dir)?;
                let path = dir.join(format!("frame-{number}.png"));
                let captured = screencapture(&path).and_then(|()| std::fs::read(&path).map_err(|e| e.to_string()));
                drop(std::fs::remove_file(&path));
                live_frame(&captured?)
            })
            .await
            .map_err(|error| error.to_string())??;
            // Sharing stopped while the still was taken: it is not Live's any more.
            Ok(if track.ready_state() == "ended" { None } else { frame })
        })
    }

    fn stop(&self) {
        self.track.stop();
    }
}

/// macOS's own screenshot tool takes the still.
fn screencapture(path: &Path) -> Result<(), String> {
    let mut tool = std::process::Command::new("/usr/sbin/screencapture");
    aiden_core::run_bounded_command(tool.args(["-x", "-m", "-t", "png"]).arg(path), Duration::from_secs(10), 64 * 1024)
        .map(drop)
        .map_err(|_| "The screen could not be captured.".to_owned())
}

/// Scales a still to Live's frame size and JPEG budget; `None` when it still doesn't fit.
fn live_frame(png: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let still = image::load_from_memory(png).map_err(|error| error.to_string())?;
    let (width, height) = gemini_live_scaled_frame_size(f64::from(still.width()), f64::from(still.height()))?;
    let scaled = if (width, height) == (still.width(), still.height()) {
        still
    } else {
        still.resize_exact(width, height, image::imageops::FilterType::Triangle)
    };
    let mut jpeg = Vec::new();
    let quality = (GEMINI_LIVE_FRAME_JPEG_QUALITY * 100.0).round() as u8;
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
        .encode_image(&scaled.to_rgb8())
        .map_err(|error| error.to_string())?;
    Ok((jpeg.len() <= GEMINI_LIVE_MAX_FRAME_BYTES).then_some(jpeg))
}

#[cfg(test)]
#[path = "media_tests.rs"]
mod tests;
