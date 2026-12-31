//! The microphones and speakers a test's computer has.

use std::any::Any;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use aiden_desktop::live::{LiveAudioDevice, LiveAudioDevices, LiveAudioHost, OpenVoice};

type Changed = Arc<dyn Fn() + Send + Sync>;

/// Devices that exist only here: a microphone hears what the test says into it and a speaker is
/// silent.
#[derive(Default)]
pub struct FakeLiveAudio {
    devices: Mutex<Vec<LiveAudioDevice>>,
    unlisted: Mutex<Option<String>>,
    followers: Mutex<Vec<Weak<Changed>>>,
    unopenable: Mutex<Option<rune::AudioInputError>>,
    recorded: Mutex<Vec<(Option<String>, rune::AudioInputFeeder)>>,
    played: Mutex<Vec<Option<String>>>,
    system: Mutex<LiveAudioDevices>,
    voices: Mutex<Option<Vec<rune::FakeVoice>>>,
    voice_failure: Mutex<Option<String>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeLiveAudio {
    /// Plugs in exactly `devices`, each `(kind, id, label)`, and tells whoever follows them.
    pub fn plug_in(&self, devices: &[(&str, &str, &str)]) {
        *locked(&self.devices) = devices
            .iter()
            .map(|(kind, id, label)| LiveAudioDevice {
                kind: (*kind).to_owned(),
                device_id: (*id).to_owned(),
                label: (*label).to_owned(),
            })
            .collect();
        for changed in locked(&self.followers).iter().filter_map(Weak::upgrade) {
            changed();
        }
    }

    /// Makes listing fail with `error`, or work again.
    pub fn fail_listing(&self, error: Option<&str>) {
        *locked(&self.unlisted) = error.map(str::to_owned);
    }

    /// How many listeners follow the devices.
    pub fn followers(&self) -> usize {
        locked(&self.followers).iter().filter(|follower| follower.strong_count() > 0).count()
    }

    /// Makes every microphone refuse to open with `error`, or work again.
    pub fn fail_microphones(&self, error: Option<rune::AudioInputError>) {
        *locked(&self.unopenable) = error;
    }

    /// The microphone of every recording started, `None` for the system's.
    pub fn recorded(&self) -> Vec<Option<String>> {
        locked(&self.recorded).iter().map(|(device, _)| device.clone()).collect()
    }

    /// Says 16 kHz mono `samples` into the microphone opened last. `false` once it was released.
    pub fn speak(&self, samples: &[f32]) -> bool {
        locked(&self.recorded).last().is_some_and(|(_, microphone)| microphone.push_samples(samples) == samples.len())
    }

    /// The speaker of every output opened, `None` for the system's.
    pub fn played(&self) -> Vec<Option<String>> {
        locked(&self.played).clone()
    }

    /// Makes `input` and `output` the system's microphone and speaker.
    pub fn use_by_default(&self, input: &str, output: &str) {
        *locked(&self.system) = LiveAudioDevices { input: input.to_owned(), output: output.to_owned() };
    }

    /// From now on this computer has an echo-cancelled unit, as a Mac has.
    pub fn add_voice_unit(&self) {
        locked(&self.voices).get_or_insert_default();
    }

    /// Makes every echo-cancelled unit fail to start with `error`, or work again.
    pub fn fail_voice_units(&self, error: Option<&str>) {
        *locked(&self.voice_failure) = error.map(str::to_owned);
    }

    /// Every echo-cancelled unit opened, oldest first.
    pub fn voices(&self) -> Vec<rune::FakeVoice> {
        locked(&self.voices).clone().unwrap_or_default()
    }

    fn has(&self, kind: &str, id: &str) -> bool {
        locked(&self.devices).iter().any(|device| device.kind == kind && device.device_id == id)
    }
}

impl LiveAudioHost for FakeLiveAudio {
    fn devices(&self) -> Result<Vec<LiveAudioDevice>, String> {
        locked(&self.unlisted).clone().map_or_else(|| Ok(locked(&self.devices).clone()), Err)
    }

    fn watch(&self, changed: Changed) -> Option<Box<dyn Any + Send>> {
        let follower = Arc::new(changed);
        locked(&self.followers).push(Arc::downgrade(&follower));
        Some(Box::new(follower))
    }

    fn open_microphone(&self, config: rune::AudioInputConfig) -> Result<rune::AudioInputStream, rune::AudioInputError> {
        if let Some(error) = locked(&self.unopenable).clone() {
            return Err(error);
        }
        // The synthetic stream keeps the device the caller asked for.
        let (stream, feeder) = rune::AudioInputStream::open_synthetic(config)?;
        let device = stream.device_id();
        if let Some(id) = device.as_ref().filter(|id| !self.has("audioinput", id)) {
            return Err(rune::AudioInputError::DeviceNotFound(id.clone()));
        }
        locked(&self.recorded).push((device, feeder));
        Ok(stream)
    }

    fn open_output(&self, spec: rune::AudioOutputSpec) -> Result<rune::AudioOutput, String> {
        // The silent output keeps the device the caller asked for.
        let output = rune::AudioOutput::open_silent(spec).map_err(|error| error.to_string())?;
        let device = output.device_id();
        if let Some(id) = device.as_ref().filter(|id| !self.has("audiooutput", id)) {
            return Err(format!("output device '{id}' was not found"));
        }
        locked(&self.played).push(device);
        Ok(output)
    }

    fn system_devices(&self) -> LiveAudioDevices {
        locked(&self.system).clone()
    }

    fn open_voice(&self, spec: rune::VoiceSpec) -> Result<OpenVoice, rune::VoiceError> {
        let mut voices = locked(&self.voices);
        let Some(voices) = voices.as_mut() else { return Err(rune::VoiceError::Unsupported) };
        // A real unit gives the app this long to give it up before it moves to other devices.
        let voice = rune::FakeVoice::new().with_settle_delay(std::time::Duration::from_millis(200));
        let opened = rune::Voice::open_fake(spec, &voice)?;
        if let Some(error) = locked(&self.voice_failure).clone() {
            voice.fail_next_start(error);
        }
        // A real unit hears the room as soon as it runs.
        voice.push_mic(&[0.0; 240]);
        voices.push(voice);
        Ok(opened)
    }
}
