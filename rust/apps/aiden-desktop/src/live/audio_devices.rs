//! Which microphone and speaker Live uses (`renderer/lib/live-audio-devices.ts`), and the list
//! Settings → Aiden Live chooses them from (`live-audio-settings.tsx`).
//!
//! Devices are listed only while that page is open, off the UI thread, and listing never asks for
//! the microphone. A device the person chose is the only one used: when it is gone, Live says so.

use std::any::Any;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

pub use aiden_feature_live::settings::{LiveAudioDevice, LiveAudioDevices};
use aiden_json::{Object, Value};
use aiden_live::assistant_live_controller::AssistantLiveError;
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;
use aiden_voice::sounds::{
    DeviceStorage, MediaCaptureError, capture_live_microphone, read_live_audio_devices, route_live_audio_output,
};

use super::voice_unit::{CallSlot, VOICE_RATE, VoiceCall};
use super::{cues, locked};
use crate::app::{App, WakeSlot};

const DEFAULT: &str = "default";
const LIST_FAILED: &str = "Could not list audio devices. Check microphone permission, then refresh.";

/// The name `getUserMedia` rejects with for the same failure.
const fn dom_error_name(error: &rune::AudioInputError) -> &'static str {
    match error {
        rune::AudioInputError::DeviceNotFound(_) => "NotFoundError",
        rune::AudioInputError::OpenFailed(_) => "NotReadableError",
        rune::AudioInputError::PermissionDenied(_) => "NotAllowedError",
        _ => "Error",
    }
}

/// This computer's microphones and speakers. Tests put fake ones here.
pub trait LiveAudioHost: Send + Sync {
    /// Every microphone and speaker.
    fn devices(&self) -> Result<Vec<LiveAudioDevice>, String>;
    /// Calls `changed`, from any thread, whenever a device comes, goes or becomes the default, for
    /// as long as the answer is kept.
    fn watch(&self, changed: Arc<dyn Fn() + Send + Sync>) -> Option<Box<dyn Any + Send>>;
    /// Opens the microphone `config` names, or the system's. The answer comes once the device runs
    /// or could not be opened.
    fn open_microphone(&self, config: rune::AudioInputConfig) -> Result<rune::AudioInputStream, rune::AudioInputError>;
    /// Opens the speaker `spec` names, or the system's.
    fn open_output(&self, spec: rune::AudioOutputSpec) -> Result<rune::AudioOutput, String>;
    /// The ids of the microphone and speaker the system uses now; empty when it has none.
    fn system_devices(&self) -> LiveAudioDevices;
    /// Opens the system's microphone and speaker as one unit that takes what the speaker plays out
    /// of what the microphone hears. Nothing records or plays before it is started.
    fn open_voice(&self, spec: rune::VoiceSpec) -> Result<OpenVoice, rune::VoiceError>;
}

/// An open echo-cancelled unit, its microphone and its speaker.
pub type OpenVoice = (rune::Voice, rune::VoiceMic, rune::VoiceSpeaker);

struct SystemAudio;

impl LiveAudioHost for SystemAudio {
    fn devices(&self) -> Result<Vec<LiveAudioDevice>, String> {
        // A device without a name is reported under its id, which says nothing to a person.
        let device = |kind: &str, id: String, name: String| LiveAudioDevice {
            kind: kind.to_owned(),
            label: if name == id { String::new() } else { name },
            device_id: id,
        };
        let inputs = rune::list_audio_input_devices().into_iter().map(|d| device("audioinput", d.id, d.name));
        let outputs = rune::list_audio_output_devices().into_iter().map(|d| device("audiooutput", d.id, d.name));
        Ok(inputs.chain(outputs).collect())
    }

    fn watch(&self, changed: Arc<dyn Fn() + Send + Sync>) -> Option<Box<dyn Any + Send>> {
        match rune::AudioDeviceWatcher::open(changed) {
            Ok(watcher) => Some(Box::new(watcher)),
            Err(error) => {
                eprintln!("aiden: audio device changes can't be followed: {error}");
                None
            }
        }
    }

    fn open_microphone(&self, config: rune::AudioInputConfig) -> Result<rune::AudioInputStream, rune::AudioInputError> {
        rune::AudioInputStream::open(config)
    }

    fn open_output(&self, spec: rune::AudioOutputSpec) -> Result<rune::AudioOutput, String> {
        rune::AudioOutput::open(spec).map_err(|error| error.to_string())
    }

    fn system_devices(&self) -> LiveAudioDevices {
        let input = rune::list_audio_input_devices().into_iter().find(|device| device.is_default);
        let output = rune::list_audio_output_devices().into_iter().find(|device| device.is_default);
        LiveAudioDevices {
            input: input.map(|device| device.id).unwrap_or_default(),
            output: output.map(|device| device.id).unwrap_or_default(),
        }
    }

    fn open_voice(&self, spec: rune::VoiceSpec) -> Result<OpenVoice, rune::VoiceError> {
        rune::Voice::open(spec)
    }
}

/// This computer's microphones and speakers now. Listing them asks for no permission.
pub(crate) fn system_audio_devices() -> Vec<LiveAudioDevice> {
    SystemAudio.devices().unwrap_or_default()
}

/// The window's saved layout as the `localStorage` the Live device choice is kept in.
struct UiStateDevices<'a>(&'a Object);

impl DeviceStorage for UiStateDevices<'_> {
    fn get_item(&self, key: &str) -> Option<String> {
        self.0.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
    }

    fn set_item(&mut self, _key: &str, _value: &str) -> Result<(), String> {
        Err("read only".to_owned())
    }
}

/// `readLiveAudioDevices`.
pub(super) fn saved_choice(ui_state: &Object) -> LiveAudioDevices {
    let saved = read_live_audio_devices(&UiStateDevices(ui_state));
    LiveAudioDevices { input: saved.input, output: saved.output }
}

/// The devices Live's microphone, speech and sounds use.
pub(super) struct LiveAudio {
    host: Mutex<Arc<dyn LiveAudioHost>>,
    /// The saved choice.
    chosen: Mutex<LiveAudioDevices>,
    /// The choice as the running session found it; a change waits for the next one.
    session: Mutex<LiveAudioDevices>,
    /// The session's echo-cancelled unit, once its microphone runs through one.
    voice: Arc<CallSlot>,
}

/// An open microphone of a session.
pub(super) enum LiveInput {
    /// The microphone alone.
    Stream(rune::AudioInputStream),
    /// The microphone of an echo-cancelled unit, which the session also speaks through.
    Voice(Arc<VoiceCall>),
}

impl LiveAudio {
    pub(super) fn new(chosen: LiveAudioDevices) -> Arc<Self> {
        Arc::new(Self {
            host: Mutex::new(Arc::new(SystemAudio)),
            session: Mutex::new(chosen.clone()),
            chosen: Mutex::new(chosen),
            voice: Arc::default(),
        })
    }

    pub(super) fn set_host(&self, host: Arc<dyn LiveAudioHost>) {
        *locked(&self.host) = host;
    }

    fn host(&self) -> Arc<dyn LiveAudioHost> {
        Arc::clone(&locked(&self.host))
    }

    fn choose(&self, devices: LiveAudioDevices) {
        *locked(&self.chosen) = devices;
    }

    /// `devices = readLiveAudioDevices()`: a session starts; its speaker.
    pub(super) fn begin_session(&self) -> String {
        let chosen = locked(&self.chosen).clone();
        let output = chosen.output.clone();
        *locked(&self.session) = chosen;
        *locked(&self.voice) = None;
        output
    }

    /// The running session's speaker.
    pub(super) fn session_output(&self) -> String {
        locked(&self.session).output.clone()
    }

    /// The unit the session's speech goes through, if any.
    pub(super) fn voice(&self) -> Arc<CallSlot> {
        Arc::clone(&self.voice)
    }

    /// Opens the session's microphone (`captureLiveMicrophone`), with its speaker where echo can be
    /// cancelled.
    pub(super) fn open_microphone(&self, config: rune::AudioInputConfig) -> Result<LiveInput, AssistantLiveError> {
        let devices = locked(&self.session).clone();
        let host = self.host();
        let opened = capture_live_microphone(&devices.input, |wanted| {
            if wanted.echo_cancellation {
                match open_voice(&host, devices.clone()) {
                    Ok(call) => return Ok(LiveInput::Voice(call)),
                    Err(reason) => {
                        eprintln!("aiden: Live runs without echo cancellation and can hear itself: {reason}");
                    }
                }
            }
            let config = match wanted.exact_device_id {
                Some(id) => config.device_id(id),
                None => config,
            };
            host.open_microphone(config).map(LiveInput::Stream).map_err(|error| {
                eprintln!("aiden: Live's microphone could not be opened: {error}");
                MediaCaptureError { name: dom_error_name(&error).to_owned(), message: error.to_string() }
            })
        });
        *locked(&self.voice) = match &opened {
            Ok(LiveInput::Voice(call)) => Some(Arc::clone(call)),
            _ => None,
        };
        opened.map_err(|error| match error {
            Ok(unavailable) => AssistantLiveError::Device(unavailable.0),
            Err(other) => AssistantLiveError::Message(other.message),
        })
    }

    /// Opens `device` (`routeLiveAudioOutput`); the error of a chosen speaker is shown as it is.
    pub(super) fn open_output(
        &self,
        spec: rune::AudioOutputSpec,
        device: &str,
    ) -> Result<rune::AudioOutput, AssistantLiveError> {
        let host = self.host();
        if device == DEFAULT {
            return host.open_output(spec).map_err(AssistantLiveError::Message);
        }
        let mut opened = None;
        route_live_audio_output(
            device,
            Some(|id: &str| {
                opened = Some(host.open_output(spec.device_id(id)).inspect_err(|error| {
                    eprintln!("aiden: Live's speaker could not be opened: {error}");
                })?);
                Ok(())
            }),
        )
        .map_err(|error| AssistantLiveError::Device(error.0))?;
        opened.ok_or_else(|| AssistantLiveError::Message("The speaker was not opened.".to_owned()))
    }
}

/// Opens the echo-cancelled unit for `devices`. It has no way to name a device, so a chosen one has
/// to be the system's.
fn open_voice(host: &Arc<dyn LiveAudioHost>, devices: LiveAudioDevices) -> Result<Arc<VoiceCall>, String> {
    let systems = Arc::clone(host);
    let may_use_devices = move || {
        if devices.input == DEFAULT && devices.output == DEFAULT {
            return true;
        }
        let system = systems.system_devices();
        let usable = |chosen: &str, system: &str| chosen == DEFAULT || chosen == system;
        usable(&devices.input, &system.input) && usable(&devices.output, &system.output)
    };
    if !may_use_devices() {
        return Err("a device chosen for Live is not the one the system uses".to_owned());
    }
    let unit = host.open_voice(rune::VoiceSpec::new(VOICE_RATE, 1)).map_err(|error| error.to_string())?;
    VoiceCall::start(unit, Box::new(may_use_devices))
}

enum Command {
    List,
    Stop,
}

type Listed = Result<Vec<LiveAudioDevice>, String>;

/// Lists the devices, and again after every change, until dropped.
pub(super) struct DeviceList {
    commands: Sender<Command>,
    listed: Arc<Mutex<Option<Listed>>>,
}

impl DeviceList {
    fn start(host: Arc<dyn LiveAudioHost>, wake: WakeSlot) -> Self {
        let (commands, received) = channel();
        let listed = Arc::new(Mutex::new(None));
        let (changes, slot) = (commands.clone(), Arc::clone(&listed));
        commands.send(Command::List).ok();
        std::thread::spawn(move || {
            let _watching = host.watch(Arc::new(move || {
                changes.send(Command::List).ok();
            }));
            while let Ok(Command::List) = received.recv() {
                // One device can bring several changes at once; they need one list.
                for command in received.try_iter() {
                    if matches!(command, Command::Stop) {
                        return;
                    }
                }
                let devices = host.devices();
                *locked(&slot) = Some(devices);
                wake.wake();
            }
        });
        Self { commands, listed }
    }
}

impl Drop for DeviceList {
    fn drop(&mut self) {
        self.commands.send(Command::Stop).ok();
    }
}

/// Follows the devices while Settings → Aiden Live shows, and takes in the speaker test's end.
pub(super) fn poll(app: &mut App) -> bool {
    let shown = matches!(app.route(), Route::Settings { .. }) && app.settings_ui.section == SettingsSection::GeminiLive;
    let live = &mut app.live;
    let page = &mut live.settings_page.audio;
    let mut changed = false;
    if let Some(played) = live.speaker_test.finished() {
        page.testing = false;
        page.error = (shown && !played).then(|| cues::TEST_SOUND_FAILED.to_owned());
        changed = true;
    }
    if !shown {
        if live.device_list.take().is_some() {
            // The page opens afresh next time.
            (page.devices, page.error) = (None, None);
        }
        return changed;
    }
    let (audio, wake) = (&live.audio, &live.wake);
    let list = live.device_list.get_or_insert_with(|| DeviceList::start(audio.host(), wake.clone()));
    let listed = locked(&list.listed).take();
    match listed {
        None => return changed,
        Some(Ok(devices)) => (page.devices, page.error) = (Some(devices), None),
        Some(Err(error)) => {
            eprintln!("aiden: audio devices could not be listed: {error}");
            page.devices.get_or_insert_default();
            page.error = Some(LIST_FAILED.to_owned());
        }
    }
    true
}

/// "Refresh devices".
pub(super) fn refresh(app: &App) {
    if let Some(list) = &app.live.device_list {
        list.commands.send(Command::List).ok();
    }
}

/// "Test speaker": plays the connected sound on the chosen speaker.
pub(super) fn test_speaker(app: &mut App) {
    let page = &mut app.live.settings_page.audio;
    (page.testing, page.error) = (true, None);
    app.live.speaker_test.start(&app.live.audio, page.value.output.clone(), app.services.wake.clone());
}

/// `saveLiveAudioDevices`: a choice for this computer, kept beside the window's layout.
pub(super) fn save_choice(app: &mut App, devices: LiveAudioDevices) {
    let value = aiden_json::json!({ "input": devices.input.clone(), "output": devices.output.clone() });
    let key = aiden_voice::sounds::LIVE_AUDIO_DEVICES_STORAGE_KEY;
    let saved = crate::ui_state::try_persist(app, key, &aiden_json::to_string(&value));
    let page = &mut app.live.settings_page.audio;
    if saved {
        app.live.audio.choose(devices.clone());
        (page.value, page.error) = (devices, None);
    } else {
        page.error = Some("Could not save the audio device selection. Try again.".to_owned());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const MIC_UNAVAILABLE: &str =
        "The selected microphone is unavailable or busy. Reconnect it or choose another input in Aiden Live settings.";

    /// Rune's fake devices stand in for the system's, so nothing real is listed or opened.
    #[test]
    fn the_systems_devices_are_listed_followed_and_opened_by_their_ids() {
        let system = rune::FakeAudioDevices::new()
            .input(rune::AudioInputDevice::new("mic-uid", "Desk microphone", true, 1, 48_000))
            .input(rune::AudioInputDevice::new("unnamed-uid", "", false, 1, 48_000))
            .output(rune::AudioOutputDevice::new("speaker-uid", "Desk speakers", true, 2, 48_000));
        let _installed = system.install();
        let listed = SystemAudio.devices().unwrap();
        let listed: Vec<_> = listed.iter().map(|d| (d.kind.as_str(), d.device_id.as_str(), d.label.as_str())).collect();
        assert_eq!(
            listed,
            [
                ("audioinput", "mic-uid", "Desk microphone"),
                ("audioinput", "unnamed-uid", ""),
                ("audiooutput", "speaker-uid", "Desk speakers"),
            ]
        );

        let changes = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&changes);
        let watching = SystemAudio.watch(Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }));
        system.add_output(rune::AudioOutputDevice::new("second-uid", "Headphones", false, 2, 48_000));
        assert!(watching.is_some() && changes.load(Ordering::SeqCst) > 0, "a new speaker is noticed");

        let spec = || rune::AudioOutputSpec::new(rune::SampleFormat::I16, 24_000, 1);
        let audio = LiveAudio::new(LiveAudioDevices::default());
        let system_devices = SystemAudio.system_devices();
        assert_eq!((system_devices.input.as_str(), system_devices.output.as_str()), ("mic-uid", "speaker-uid"));
        let chosen = audio.open_output(spec(), "second-uid").unwrap();
        assert_eq!(chosen.device_id().as_deref(), Some("second-uid"));
        assert_eq!(audio.open_output(spec(), "default").unwrap().device_id(), None);
        assert!(matches!(audio.open_output(spec(), "gone-uid"), Err(AssistantLiveError::Device(_))));

        // The system says at once that the chosen microphone is gone; no other one is opened.
        let gone = LiveAudio::new(LiveAudioDevices {
            input: "aiden-test-no-such-microphone".to_owned(),
            ..Default::default()
        });
        let config = rune::AudioInputConfig::new(16_000, 1);
        let refused = gone.open_microphone(config).err();
        assert_eq!(refused, Some(AssistantLiveError::Device(MIC_UNAVAILABLE.to_owned())));
    }
}
