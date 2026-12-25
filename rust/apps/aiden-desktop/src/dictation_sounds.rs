//! Dictation cues (`renderer/lib/dictation-sounds.ts`, played by `pill-app.tsx` when
//! `dictationSounds` is on). The pill's Web Audio sine (10 ms attack, linear fade to silence at
//! the cue's length) is rendered to a WAV and handed to the system player, since Rune has no
//! audio output: `afplay` on macOS; `pw-play`, `paplay` or `aplay` on Linux.

use aiden_core::spawn_lock::SpawnLocked as _;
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

/// Resolves the absolute path of the platform's audio player from `path_env`, skipping empty or
/// relative `PATH` entries and non-executable files.
#[must_use]
pub fn cue_player_in_path(macos: bool, path_env: &str) -> Option<std::path::PathBuf> {
    if macos {
        return Some(std::path::PathBuf::from("/usr/bin/afplay"));
    }
    ["pw-play", "paplay", "aplay"].into_iter().find_map(|name| find_executable_in_path(path_env, name))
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

/// Absolute path to this computer's audio player, when it has one.
#[allow(clippy::disallowed_methods, reason = "PATH lookup for the system audio player")]
#[must_use]
pub fn system_player_path() -> Option<std::path::PathBuf> {
    let path_env = std::env::var("PATH").unwrap_or_default();
    cue_player_in_path(cfg!(target_os = "macos"), &path_env)
}

/// `playDictationCue(kind)` when `dictationSounds` is on: writes the cue under `dir` once and
/// plays it without waiting. A missing player is silent, as a failed `AudioContext` is.
pub fn play_cue(dir: &std::path::Path, kind: DictationCue) {
    let player = system_player_path();
    play_cue_with(dir, kind, player.as_deref());
}

/// [`play_cue`] with an explicit player path (for deterministic tests without host audio).
pub fn play_cue_with(dir: &std::path::Path, kind: DictationCue, player: Option<&std::path::Path>) {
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
    let Some(player) = player else { return };
    if let Ok(mut child) = std::process::Command::new(player)
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn_locked()
    {
        std::thread::spawn(move || drop(child.wait()));
    }
}

fn is_executable_file(path: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_executable_in_path(path_env: &str, name: &str) -> Option<std::path::PathBuf> {
    std::env::split_paths(path_env).find_map(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return None;
        }
        let candidate = dir.join(name);
        is_executable_file(&candidate).then_some(candidate)
    })
}

#[allow(clippy::disallowed_methods, reason = "PATH lookup for the system audio player")]
fn on_path(name: &str) -> bool {
    let path = std::env::var("PATH").unwrap_or_default();
    find_executable_in_path(&path, name).is_some()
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

    #[cfg(unix)]
    #[test]
    fn linux_path_probe_requires_execute_bit_and_skips_relative_entries() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("temp dir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        // Non-executable pw-play must be skipped in favor of executable paplay.
        let pw = bin.join("pw-play");
        std::fs::write(&pw, "#!/bin/sh\n").expect("write pw-play");
        std::fs::set_permissions(&pw, std::fs::Permissions::from_mode(0o644)).expect("non-exec");
        let pa = bin.join("paplay");
        std::fs::write(&pa, "#!/bin/sh\n").expect("write paplay");
        std::fs::set_permissions(&pa, std::fs::Permissions::from_mode(0o755)).expect("exec");

        let path_env = format!(":relative/dir:{}", bin.display());
        assert_eq!(cue_player_in_path(false, &path_env), Some(pa));
        assert_eq!(cue_player_in_path(false, ":relative/dir:"), None);
    }

    #[cfg(unix)]
    #[test]
    fn play_cue_with_writes_wav_and_invokes_injected_player() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("temp dir");
        let seen = dir.path().join("seen-arg.txt");
        let tmp = dir.path().join("seen-arg.tmp");
        let player = dir.path().join("fake-pw-play");
        std::fs::write(
            &player,
            format!(
                "#!/bin/sh\nprintf '%s' \"$1\" > '{}' && mv '{}' '{}'\n",
                tmp.display(),
                tmp.display(),
                seen.display()
            ),
        )
        .expect("write player");
        std::fs::set_permissions(&player, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        let cues = dir.path().join("cues");
        play_cue_with(&cues, DictationCue::Success, Some(&player));
        let expected = cues.join("cue-success.wav");
        assert!(expected.is_file(), "WAV cue file written");
        assert_eq!(&std::fs::read(&expected).expect("wav bytes")[..4], b"RIFF");
        let (_k, tick) = std::sync::mpsc::channel::<()>();
        for _ in 0..200 {
            if seen.is_file() {
                break;
            }
            tick.recv_timeout(std::time::Duration::from_millis(10)).ok();
        }
        assert_eq!(std::fs::read_to_string(&seen).expect("seen arg"), expected.display().to_string());
    }
}
