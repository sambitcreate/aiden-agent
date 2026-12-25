//! The microphones and speakers a test's computer has.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use aiden_desktop::live::{CaptureRecorder, LiveAudioDevice, LiveAudioHost, MediaCaptureError};

type Changed = Arc<dyn Fn() + Send + Sync>;

/// Devices that exist only here: a recording is an empty file and a speaker is silent.
#[derive(Default)]
pub struct FakeLiveAudio {
    devices: Mutex<Vec<LiveAudioDevice>>,
    unlisted: Mutex<Option<String>>,
    followers: Mutex<Vec<Weak<Changed>>>,
    recorded: Mutex<Vec<(PathBuf, Option<String>)>>,
    played: Mutex<Vec<Option<String>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct EmptyRecording;

impl CaptureRecorder for EmptyRecording {
    fn cancel(&self) {}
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

    /// The microphone of every recording started, `None` for the system's.
    pub fn recorded(&self) -> Vec<Option<String>> {
        locked(&self.recorded).iter().map(|(_, device)| device.clone()).collect()
    }

    /// The speaker of every output opened, `None` for the system's.
    pub fn played(&self) -> Vec<Option<String>> {
        locked(&self.played).clone()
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

    fn record(&self, path: &Path, device: Option<&str>) -> Result<Box<dyn CaptureRecorder>, MediaCaptureError> {
        let failed = |name: &str, message: String| MediaCaptureError { name: name.to_owned(), message };
        if let Some(id) = device.filter(|id| !self.has("audioinput", id)) {
            return Err(failed("NotFoundError", format!("input device '{id}' was not found")));
        }
        std::fs::write(path, b"").map_err(|error| failed("Error", error.to_string()))?;
        locked(&self.recorded).push((path.to_owned(), device.map(str::to_owned)));
        Ok(Box::new(EmptyRecording))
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
}
