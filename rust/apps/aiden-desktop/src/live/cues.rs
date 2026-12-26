//! Live's connection sounds, and Settings → Aiden Live's Test speaker (`playLiveConnectionCue`).

#![allow(clippy::disallowed_methods, reason = "waits for a real speaker off the UI thread")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aiden_live::assistant_live_controller::LiveConnectionCue;
use aiden_voice::sounds::{LiveCueKind, live_cue_oscillator_config};

use super::audio_devices::LiveAudio;
use super::{live_runtime, locked};
use crate::app::WakeSlot;

/// Shown when the test sound could not be played.
pub(super) const TEST_SOUND_FAILED: &str =
    "Could not play the test sound. Reconnect your speaker or choose System default.";

const RATE: u32 = 48_000;
/// How long the sound rises to its full level, so it starts without a click.
const RISE_SECONDS: f64 = 0.01;

/// The tone main's oscillator plays: up to its level in 10 ms, then down to silence.
fn tone(cue: LiveConnectionCue) -> Vec<i16> {
    let config = live_cue_oscillator_config(match cue {
        LiveConnectionCue::Connected => LiveCueKind::Connected,
        LiveConnectionCue::Disconnected => LiveCueKind::Disconnected,
    });
    let seconds = Duration::from_millis(config.duration_ms).as_secs_f64();
    (0..(seconds * f64::from(RATE)) as u32)
        .map(|sample| {
            let at = f64::from(sample) / f64::from(RATE);
            let level = (at / RISE_SECONDS).min((seconds - at) / (seconds - RISE_SECONDS));
            let wave = (std::f64::consts::TAU * config.frequency * at).sin();
            (wave * level * config.gain * f64::from(i16::MAX)) as i16
        })
        .collect()
}

/// Plays `cue` on `device` and waits until it was heard.
pub(super) async fn play(audio: &LiveAudio, cue: LiveConnectionCue, device: &str) -> Result<(), String> {
    let spec = rune::AudioOutputSpec::new(rune::SampleFormat::I16, RATE, 1)
        .app_name("Aiden")
        .stream_name("Aiden Live")
        .buffer_duration(Duration::from_secs(1));
    let output = audio.open_output(spec, device).map_err(|error| format!("{error:?}"))?;
    let tone = tone(cue);
    output.push_i16(&tone).map_err(|error| error.to_string())?;
    output.play();
    output.finish();
    // A device that takes no audio must not hold the test forever.
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        match output.state() {
            rune::AudioOutputState::Ended => return Ok(()),
            rune::AudioOutputState::DeviceLost(error) => return Err(error),
            _ if Instant::now() >= deadline => return Err("the speaker did not play".to_owned()),
            _ => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

/// The Test speaker button's one running test.
#[derive(Default)]
pub(super) struct SpeakerTest(Arc<Mutex<Option<bool>>>);

impl SpeakerTest {
    /// Plays the connected cue on `device` off the UI thread and wakes the window when it ends.
    pub(super) fn start(&self, audio: &Arc<LiveAudio>, device: String, wake: WakeSlot) {
        let (slot, audio) = (Arc::clone(&self.0), Arc::clone(audio));
        let test = async move {
            let played = play(&audio, LiveConnectionCue::Connected, &device).await;
            if let Err(error) = &played {
                eprintln!("aiden: the test sound could not be played: {error}");
            }
            *locked(&slot) = Some(played.is_ok());
            wake.wake();
        };
        match live_runtime() {
            Some(runtime) => drop(runtime.spawn(test)),
            None => *locked(&self.0) = Some(false),
        }
    }

    /// Whether the test that just ended played, once.
    pub(super) fn finished(&self) -> Option<bool> {
        locked(&self.0).take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sounds_are_mains_tones() {
        let connected = tone(LiveConnectionCue::Connected);
        assert_eq!(connected.len(), 10_560, "220 ms");
        assert_eq!((connected[0], tone(LiveConnectionCue::Disconnected).len()), (0, 7_680));
        let peak = connected.iter().map(|sample| sample.unsigned_abs()).max().unwrap();
        assert!((4_300..=4_588).contains(&peak), "a gain of 0.14: {peak}");
        assert!(connected.last().unwrap().unsigned_abs() < 40, "it fades out");
        let rising = connected.windows(2).filter(|pair| pair[0] < 0 && pair[1] >= 0).count();
        assert!((191..=194).contains(&rising), "880 Hz for 220 ms: {rising}");
    }
}
