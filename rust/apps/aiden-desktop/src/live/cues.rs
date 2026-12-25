//! Live's connection sounds, and Settings → Aiden Live's Test speaker (`playLiveConnectionCue`).

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_live::assistant_live_controller::LiveConnectionCue;

use super::locked;
use crate::app::WakeSlot;

/// Shown when the test sound could not be played.
pub(super) const TEST_SOUND_FAILED: &str =
    "Could not play the test sound. Reconnect your speaker or choose System default.";

const RATE: u32 = 44_100;

/// This computer's audio player, when it has one.
pub(super) fn player() -> Option<&'static str> {
    crate::dictation_sounds::system_player()
}

/// Writes `cue` under `user_data` once and starts playing it; `None` when it can't be played.
#[allow(clippy::disallowed_methods, reason = "the system audio player is the desktop cue output")]
pub(super) fn play(user_data: &Path, cue: LiveConnectionCue, player: Option<&str>) -> Option<Playing> {
    let dir = user_data.join("live");
    std::fs::create_dir_all(&dir).ok()?;
    let (name, frequency) = match cue {
        LiveConnectionCue::Connected => ("connect.wav", 660.0),
        LiveConnectionCue::Disconnected => ("disconnect.wav", 392.0),
    };
    let path = dir.join(name);
    if !path.exists() {
        let samples: Vec<i16> = (0..RATE / 8)
            .map(|n| {
                let value = (2.0 * std::f64::consts::PI * frequency * f64::from(n) / f64::from(RATE)).sin() * 0.18;
                (value * f64::from(i16::MAX)) as i16
            })
            .collect();
        std::fs::write(&path, aiden_voice::wav_audio::encode_mono_int16_wav(&samples, RATE)).ok()?;
    }
    let child = Command::new(player?)
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_locked()
        .ok()?;
    Some(Playing(Some(child)))
}

/// A sound being played. Dropping it lets the player finish and collects it.
pub(super) struct Playing(Option<Child>);

impl Playing {
    /// Waits for the sound; whether the player could play it.
    fn finish(mut self) -> bool {
        self.0.take().is_some_and(|mut child| child.wait().is_ok_and(|status| status.success()))
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            std::thread::spawn(move || drop(child.wait()));
        }
    }
}

/// The Test speaker button's one running test.
#[derive(Default)]
pub(super) struct SpeakerTest(Arc<Mutex<Option<bool>>>);

impl SpeakerTest {
    /// Plays the connected cue off the UI thread and wakes the window when it ends.
    pub(super) fn start(&self, user_data: &Path, player: Option<&'static str>, wake: WakeSlot) {
        let (slot, dir) = (Arc::clone(&self.0), user_data.to_path_buf());
        std::thread::spawn(move || {
            let played = play(&dir, LiveConnectionCue::Connected, player).is_some_and(Playing::finish);
            *locked(&slot) = Some(played);
            wake.wake();
        });
    }

    /// Whether the test that just ended played, once.
    pub(super) fn finished(&self) -> Option<bool> {
        locked(&self.0).take()
    }
}
