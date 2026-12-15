//! Dictation cues (`renderer/lib/dictation-sounds.ts`, played by `pill-app.tsx` when
//! `dictationSounds` is on). The pill's Web Audio sine (10 ms attack, linear fade to silence at
//! the cue's length) is rendered to a WAV and handed to the system player, since Rune has no
//! audio output: `afplay` on macOS; `pw-play`, `paplay` or `aplay` on Linux.

use aiden_voice::sounds::{DictationCue, OscillatorConfig, cue_oscillator_config};
use aiden_voice::wav_audio::encode_mono_int16_wav;

/// The cue's sample rate.
pub const CUE_SAMPLE_RATE: u32 = 44_100;

/// The cue as PCM16: `gain.linearRampToValueAtTime(gain, +0.01)` then to 0 at `durationMs`.
#[must_use]
pub fn cue_samples(spec: OscillatorConfig) -> Vec<i16> {
    let rate = f64::from(CUE_SAMPLE_RATE);
    let total = ((spec.duration_ms as f64) / 1000.0 * rate).round() as usize;
    let attack = (0.01 * rate).round();
    (0..total)
        .map(|i| {
            let i = i as f64;
            let envelope = if i < attack {
                spec.gain * i / attack
            } else {
                spec.gain * (1.0 - (i - attack) / (total as f64 - attack).max(1.0))
            };
            let sample = (2.0 * std::f64::consts::PI * spec.frequency * i / rate).sin() * envelope.max(0.0);
            (sample * f64::from(i16::MAX)).round() as i16
        })
        .collect()
}

/// The cue as a WAV file.
#[must_use]
pub fn cue_wav(kind: DictationCue) -> Vec<u8> {
    encode_mono_int16_wav(&cue_samples(cue_oscillator_config(kind)), CUE_SAMPLE_RATE)
}

/// The player for this platform, given which programs are on PATH.
#[must_use]
pub fn cue_player(macos: bool, has: impl Fn(&str) -> bool) -> Option<&'static str> {
    if macos {
        return Some("/usr/bin/afplay");
    }
    ["pw-play", "paplay", "aplay"].into_iter().find(|p| has(p))
}

/// This computer's audio player, when it has one.
#[must_use]
pub fn system_player() -> Option<&'static str> {
    cue_player(cfg!(target_os = "macos"), on_path)
}

/// `playDictationCue(kind)` when `dictationSounds` is on: writes the cue under `dir` once and
/// plays it without waiting. A missing player is silent, as a failed `AudioContext` is.
pub fn play_cue(dir: &std::path::Path, kind: DictationCue) {
    let name = match kind {
        DictationCue::Start => "start",
        DictationCue::Stop => "stop",
        DictationCue::Success => "success",
        DictationCue::Error => "error",
    };
    let path = dir.join(format!("cue-{name}.wav"));
    if !path.exists() && (std::fs::create_dir_all(dir).is_err() || std::fs::write(&path, cue_wav(kind)).is_err()) {
        return;
    }
    let Some(player) = system_player() else { return };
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

#[allow(clippy::disallowed_methods, reason = "PATH lookup for the system audio player")]
fn on_path(name: &str) -> bool {
    let path = std::env::var("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

/// The cue a pill state plays (`pill-app.tsx`'s `dictation:state` handler); `recording` plays
/// Start only once the microphone opened.
#[must_use]
pub fn cue_for_state(state: &str) -> Option<DictationCue> {
    match state {
        "stopping" => Some(DictationCue::Stop),
        "pasted" | "copied" => Some(DictationCue::Success),
        "error" => Some(DictationCue::Error),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cue_is_its_oscillator_rendered_with_the_pill_envelope() {
        let spec = cue_oscillator_config(DictationCue::Start);
        let samples = cue_samples(spec);
        assert_eq!(samples.len(), 3_087, "70 ms at 44.1 kHz");
        assert_eq!(samples[0], 0, "the attack starts silent");
        let peak = samples.iter().map(|s| i32::from(*s).abs()).max().unwrap_or_default();
        let ceiling = (spec.gain * f64::from(i16::MAX)).round() as i32;
        assert!(peak <= ceiling && peak > ceiling * 9 / 10, "peaks at the cue's gain: {peak} vs {ceiling}");
        assert!(i32::from(samples[samples.len() - 1]).abs() < 40, "fades to silence");
        let wav = cue_wav(DictationCue::Error);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(wav.len(), 44 + 2 * 4_851, "110 ms error cue");
    }

    #[test]
    fn linux_plays_through_the_first_player_installed() {
        assert_eq!(cue_player(true, |_| false), Some("/usr/bin/afplay"));
        assert_eq!(cue_player(false, |p| p == "paplay" || p == "aplay"), Some("paplay"));
        assert_eq!(cue_player(false, |p| p == "aplay"), Some("aplay"));
        assert_eq!(cue_player(false, |_| false), None);
    }

    #[test]
    fn pill_states_play_the_pills_cues() {
        assert_eq!(cue_for_state("stopping"), Some(DictationCue::Stop));
        assert_eq!(cue_for_state("pasted"), Some(DictationCue::Success));
        assert_eq!(cue_for_state("copied"), Some(DictationCue::Success));
        assert_eq!(cue_for_state("error"), Some(DictationCue::Error));
        assert_eq!(cue_for_state("finalizing"), None);
    }
}
