//! Live's microphone and speaker as one echo-cancelled unit, which is what `echoCancellation` asks
//! the browser for. On loudspeakers Live would otherwise hear itself, interrupt itself and answer
//! its own voice.
//!
//! The unit always uses the system's microphone and speaker and follows them. A device the person
//! chose is the only one Live may use, so the unit runs only while each chosen device is also the
//! system's; otherwise, and wherever no unit can be opened, Live uses a plain stream for each.

#![allow(clippy::disallowed_methods, reason = "follows a real audio device off the UI thread")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::audio_devices::OpenVoice;
use super::locked;

/// The unit's one rate for both directions: the rate Live speaks at.
pub(super) const VOICE_RATE: u32 = 24_000;
/// How long a unit may take until it hears the room.
const START_LIMIT: Duration = Duration::from_secs(4);
const POLL: Duration = Duration::from_millis(10);

/// Where a call's unit is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CallState {
    Running,
    /// The unit had to be given up in the middle of the call; other streams take over.
    Lost,
    /// The microphone was released: the call is over.
    Ended,
}

/// The unit of one call.
pub(super) struct VoiceCall {
    /// `None` once the unit was released.
    voice: Mutex<Option<rune::Voice>>,
    state: Mutex<CallState>,
    microphone: Mutex<Option<rune::VoiceMic>>,
    speaker: Mutex<rune::VoiceSpeaker>,
    /// Whether the system's devices are still ones this call may use.
    may_use_devices: Box<dyn Fn() -> bool + Send + Sync>,
}

/// The unit of the running call, shared by its microphone and its speech.
pub(super) type CallSlot = Mutex<Option<Arc<VoiceCall>>>;

/// Lets go of the microphone at once and closes the unit; closing waits for the device.
fn release(voice: rune::Voice) {
    voice.stop();
    std::thread::spawn(move || drop(voice));
}

impl VoiceCall {
    /// Starts the unit and answers once it hears the room, or says why it doesn't.
    pub(super) fn start(
        (voice, microphone, speaker): OpenVoice,
        may_use_devices: Box<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Arc<Self>, String> {
        voice.start();
        let deadline = Instant::now() + START_LIMIT;
        let failed = loop {
            match voice.state() {
                rune::VoiceState::Failed(reason) => break Some(reason),
                rune::VoiceState::Running if microphone.available_frames() > 0 => break None,
                _ if Instant::now() >= deadline => break Some("it did not start in time".to_owned()),
                _ => std::thread::sleep(POLL),
            }
        };
        if let Some(reason) = failed {
            release(voice);
            return Err(reason);
        }
        Ok(Arc::new(Self {
            voice: Mutex::new(Some(voice)),
            state: Mutex::new(CallState::Running),
            microphone: Mutex::new(Some(microphone)),
            speaker: Mutex::new(speaker),
            may_use_devices,
        }))
    }

    pub(super) fn state(&self) -> CallState {
        *locked(&self.state)
    }

    /// Hands what the microphone hears from now on to `heard`, with whether audio is missing before
    /// it, and drops `heard` when the call ends or the unit is lost.
    pub(super) fn listen(self: &Arc<Self>, heard: impl Fn(&[f32], bool) + Send + 'static) {
        let Some(mut microphone) = locked(&self.microphone).take() else { return };
        microphone.clear();
        let call = Arc::clone(self);
        std::thread::spawn(move || {
            let mut samples = vec![0.0; VOICE_RATE as usize / 10];
            let mut gap = false;
            loop {
                let frames = microphone.read(&mut samples);
                // Asked after the read: what another device heard must not reach Live.
                let Some(rebuilt) = call.check() else { return };
                gap |= rebuilt;
                if frames == 0 {
                    std::thread::sleep(POLL);
                } else {
                    heard(&samples[..frames], std::mem::take(&mut gap));
                }
            }
        });
    }

    /// Whether the unit was rebuilt since the last check; `None` once it is gone.
    fn check(&self) -> Option<bool> {
        let (state, rebuilt) = {
            let voice = locked(&self.voice);
            let voice = voice.as_ref()?;
            let state = voice.state();
            let changed = |event| matches!(event, rune::VoiceEvent::DeviceChanged | rune::VoiceEvent::MediaServerReset);
            (state, voice.take_events().into_iter().any(changed))
        };
        if let rune::VoiceState::Failed(reason) = state {
            self.lose(&reason);
            return None;
        }
        // A unit that is about to use other devices waits a moment for them to settle; one that may
        // not is given up before it opens them.
        if (rebuilt || state == rune::VoiceState::Rebuilding) && !(self.may_use_devices)() {
            self.lose("the system now uses another device than the one chosen for Live");
            return None;
        }
        Some(rebuilt)
    }

    fn lose(&self, reason: &str) {
        {
            let mut state = locked(&self.state);
            if *state != CallState::Running {
                return;
            }
            *state = CallState::Lost;
        }
        eprintln!("aiden: Live's echo-cancelled audio stopped: {reason}");
        self.release();
    }

    /// The call is over: the microphone and the speaker are released.
    pub(super) fn end(&self) {
        *locked(&self.state) = CallState::Ended;
        self.release();
    }

    fn release(&self) {
        let voice = locked(&self.voice).take();
        if let Some(voice) = voice {
            release(voice);
        }
    }

    /// Queues speech; answers how many samples it took.
    pub(super) fn push(&self, speech: &[i16]) -> Result<usize, rune::VoicePushError> {
        let mut speaker = locked(&self.speaker);
        let room = speech.len().min(speaker.free_frames());
        let speech: Vec<f32> = speech[..room].iter().map(|sample| f32::from(*sample) / 32_768.0).collect();
        speaker.push(&speech)
    }

    /// How many samples of the queued speech nobody heard yet.
    pub(super) fn queued(&self) -> usize {
        locked(&self.speaker).queued_frames()
    }

    /// Drops the queued speech.
    pub(super) fn clear(&self) {
        locked(&self.speaker).clear();
    }
}

impl Drop for VoiceCall {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
#[path = "voice_unit_tests.rs"]
mod tests;
