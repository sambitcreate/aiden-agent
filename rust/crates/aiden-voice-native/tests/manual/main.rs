//! Opt-in on-device speech smoke test, the Rust app's counterpart of `scripts/stt-smoke.test.ts`:
//! downloads every portable (sherpa-onnx) catalog model (over 2 GB) into a temporary folder and
//! transcribes macOS `say` phrases and a silent clip through the speech worker the app uses.
//!
//! Run it by hand, on a Mac with the "Samantha" voice ("Anna" adds the German checks):
//! `cargo xtask test --profile manual -p aiden-voice-native`. It is never part of `cargo test` or CI.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "a test and a by-hand tool")]
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_voice::local_speech::catalog::{SpeechModelFamily, SpeechModelSpec, portable_speech_models};
use aiden_voice::local_speech::downloads::{SpeechModelManager, SpeechModelManagerOptions};
use aiden_voice_native::library::{find_sherpa_library, vad_model_path};
use aiden_voice_native::{LocalTranscribeRequest, NativeSpeechHost, SpeechWorkerCommand};

const ENGLISH_VOICE: &str = "Samantha";
const GERMAN_VOICE: &str = "Anna";

fn installed_voices() -> Vec<String> {
    let output = Command::new("say").args(["-v", "?"]).output().unwrap();
    // "Anna (German (Germany)) de_DE    # Hallo!" or "Albert      en_US    # Hello!"
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.split(" (").next().unwrap_or(line).split("  ").next().unwrap_or(line).trim().to_owned())
        .collect()
}

/// Speaks `phrase` with macOS `say` and returns 16 kHz mono PCM.
fn spoken(scratch: &Path, voice: &str, phrase: &str) -> Vec<i16> {
    let (aiff, wav) = (scratch.join("smoke.aiff"), scratch.join("smoke.wav"));
    assert!(Command::new("say").args(["-v", voice, "-o"]).arg(&aiff).arg(phrase).status().unwrap().success());
    let convert = ["-f", "WAVE", "-d", "LEI16@16000", "-c", "1"];
    assert!(Command::new("afconvert").args(convert).arg(&aiff).arg(&wav).status().unwrap().success());
    let bytes = std::fs::read(&wav).unwrap();
    let data = bytes.windows(4).position(|w| w == b"data").expect("afconvert writes a data chunk");
    let length = u32::from_le_bytes(bytes[data + 4..data + 8].try_into().unwrap()) as usize;
    bytes[data + 8..data + 8 + length].as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c)).collect()
}

struct Smoke<'a> {
    host: &'a NativeSpeechHost,
    spec: SpeechModelSpec,
    directory: PathBuf,
}

impl Smoke<'_> {
    fn heard(&self, samples: &[i16], language: Option<&str>, translate: bool) -> String {
        let request = LocalTranscribeRequest {
            spec: self.spec,
            model_directory: self.directory.to_string_lossy().into_owned(),
            language: language.map(str::to_owned),
            translate,
            trim_silence: true,
            vad_model_path: vad_model_path(Path::new("/nonexistent/bin/aiden")).to_string_lossy().into_owned(),
            vocabulary: Vec::new(),
        };
        let text = self.host.transcribe(&request, samples.to_vec()).unwrap().text;
        eprintln!("{} language={language:?} translate={translate}: {text}", self.spec.id);
        text.to_lowercase()
    }
}

#[test]
fn every_catalog_model_transcribes_a_spoken_phrase_and_returns_nothing_for_silence() {
    let voices = installed_voices();
    assert!(
        voices.iter().any(|v| v == ENGLISH_VOICE),
        "add the {ENGLISH_VOICE} voice in System Settings > Accessibility > Spoken Content"
    );
    let sherpa = find_sherpa_library(None, Path::new("/nonexistent/bin/aiden")).expect("run npm install first");
    let root = tempfile::tempdir().unwrap();
    let manager = SpeechModelManager::new(SpeechModelManagerOptions::new(root.path().join("voice-models")));
    let speech = spoken(root.path(), ENGLISH_VOICE, "The quick brown fox jumps over the lazy dog");
    let german = voices
        .iter()
        .any(|v| v == GERMAN_VOICE)
        .then(|| spoken(root.path(), GERMAN_VOICE, "Guten Morgen, ich möchte heute einen Kaffee trinken."));
    // About 90 seconds, so the first and last sentence survive the split into Whisper's 30 s windows.
    let long: Vec<String> = (1..=24)
        .map(|i| match i {
            1 => "Pineapple begins the long recording.".to_owned(),
            24 => "Elephant ends the long recording.".to_owned(),
            _ => format!("Sentence {i}. The weather report says the river stays calm and the boats keep sailing."),
        })
        .collect();
    let long = spoken(root.path(), ENGLISH_VOICE, &long.join(" "));
    let silence = vec![0_i16; 10 * 16_000];
    let host = NativeSpeechHost::new(SpeechWorkerCommand {
        program: PathBuf::from(env!("CARGO_BIN_EXE_aiden-speech-worker")),
        args: vec![PathBuf::from("/nonexistent/libtranscribe.dylib").into(), sherpa.into()],
    });

    for spec in portable_speech_models() {
        manager.download_model(spec.id).unwrap();
        assert!(manager.is_model_installed(spec.id), "{} installed", spec.id);
        let model = Smoke { host: &host, spec: *spec, directory: manager.model_dir(spec.id) };

        let text = model.heard(&speech, None, false);
        if spec.family == SpeechModelFamily::SenseVoice {
            assert!(!text.trim().is_empty(), "{} returned no text", spec.id);
        } else {
            assert!(text.contains("quick") && text.contains("fox"), "{} heard {text:?}", spec.id);
        }

        if spec.family == SpeechModelFamily::Whisper {
            // The language switches in place and back to detection.
            assert!(!model.heard(&speech, Some("de"), false).trim().is_empty());
            assert!(!model.heard(&speech, None, false).trim().is_empty());
            if let Some(german) = &german {
                assert!(model.heard(german, None, false).contains("morgen"));
                let forced = model.heard(german, Some("en"), false);
                assert!(forced.contains("morning") && !forced.contains("morgen"), "forced en heard {forced:?}");
                assert!(model.heard(german, None, false).contains("morgen"));
            }
            let text = model.heard(&long, None, false);
            assert!(text.contains("pineapple") && text.contains("elephant"), "long clip heard {text:?}");
        }

        if let (SpeechModelFamily::NemoCanary, Some(german)) = (spec.family, &german) {
            assert!(model.heard(german, Some("de"), false).contains("morgen"));
            assert!(model.heard(german, Some("de"), true).contains("morning"));
        }

        assert_eq!(model.heard(&silence, None, false), "", "{} transcribed silence", spec.id);
        host.release();
        manager.delete_model(spec.id).unwrap();
    }
}
