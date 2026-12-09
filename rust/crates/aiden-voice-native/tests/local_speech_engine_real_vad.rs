//! The real Silero VAD case of the sherpa-onnx engine, run against the pinned sherpa-onnx C API
//! library this checkout ships and the bundled `silero_vad.onnx`.
//! port-of: main/services/local-speech-engine.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "a test")]

use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_voice::local_speech::catalog::speech_model;
use aiden_voice::local_speech::engine::{
    EngineTranscribeRequest, OfflineRecognizerHandle, RecognizerOutput, SherpaBackend, SpeechEngine, SpeechTask,
};
use aiden_voice::local_speech::vad::{SampleRange, VAD_PAD_SAMPLES};
use aiden_voice_native::library::{find_sherpa_library, vad_model_path};
use aiden_voice_native::sherpa_ffi::NativeSherpa;

/// Two seconds of recorded speech (LibriSpeech test-clean 1089-134686-0000, CC BY 4.0).
fn recorded_speech() -> Vec<f32> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("main/services/fixtures/speech-librispeech-1089-134686-0000-2s.wav");
    let bytes = std::fs::read(path).unwrap();
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        if &bytes[offset..offset + 4] == b"data" {
            return bytes[offset + 8..offset + 8 + size]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(i16::from_le_bytes(*c)) / 32_768.0)
                .collect();
        }
        offset += 8 + size + (size & 1);
    }
    panic!("speech fixture has no data chunk");
}

/// First sample whose 10 ms frame RMS clearly rises above the noise floor.
fn energy_onset(samples: &[f32], rate: usize) -> usize {
    let frame = rate / 100;
    let mut start = 0;
    while start + frame <= samples.len() {
        let sum: f32 = samples[start..start + frame].iter().map(|s| s * s).sum();
        #[allow(clippy::cast_precision_loss, reason = "a 160-sample frame")]
        if (sum / frame as f32).sqrt() > 0.02 {
            return start;
        }
        start += frame;
    }
    panic!("no speech energy in fixture");
}

/// Real Silero VAD plus a recorder recognizer that notes each decoded window's length; the start of
/// each window is recovered from the samples' address within the padded clip.
struct WithRealVad {
    real: NativeSherpa,
    decoded: Arc<Mutex<Vec<SampleRange>>>,
    base: Arc<Mutex<usize>>,
}

struct Recorder {
    decoded: Arc<Mutex<Vec<SampleRange>>>,
    base: Arc<Mutex<usize>>,
}

impl OfflineRecognizerHandle for Recorder {
    fn set_config(&mut self, _config: &Value) -> Result<(), String> {
        Ok(())
    }

    fn decode(&mut self, samples: &[f32]) -> Result<RecognizerOutput, String> {
        let base = *self.base.lock().unwrap();
        let start = (samples.as_ptr() as usize).wrapping_sub(base) / std::mem::size_of::<f32>();
        self.decoded.lock().unwrap().push(SampleRange { start, end: start + samples.len() });
        Ok(RecognizerOutput { text: "speech".to_owned(), lang: String::new() })
    }
}

impl SherpaBackend for WithRealVad {
    fn create_recognizer(&mut self, _config: &Value) -> Result<Box<dyn OfflineRecognizerHandle>, String> {
        Ok(Box::new(Recorder { decoded: Arc::clone(&self.decoded), base: Arc::clone(&self.base) }))
    }

    fn detect_vad_regions(&mut self, vad_model_path: &str, samples: &[f32]) -> Result<Vec<SampleRange>, String> {
        *self.base.lock().unwrap() = samples.as_ptr() as usize;
        self.real.detect_vad_regions(vad_model_path, samples)
    }
}

fn request(samples: Vec<f32>) -> EngineTranscribeRequest {
    EngineTranscribeRequest {
        spec: *speech_model("whisper-turbo").unwrap(),
        model_directory: "/m".to_owned(),
        samples,
        language: None,
        task: SpeechTask::Transcribe,
        trim_silence: true,
        vad_model_path: vad_model_path(Path::new("/nonexistent/bin/aiden")).to_string_lossy().into_owned(),
        vocabulary: Vec::new(),
    }
}

fn engine(sherpa: &Path, decoded: &Arc<Mutex<Vec<SampleRange>>>) -> SpeechEngine {
    let backend = WithRealVad {
        real: NativeSherpa::new(Some(sherpa.to_path_buf())),
        decoded: Arc::clone(decoded),
        base: Arc::default(),
    };
    SpeechEngine::new(Box::new(backend), |_| true, |_| {})
}

/// ts: real Silero VAD finds speech after a second of silence and ignores pure silence
#[test]
fn real_silero_vad_finds_speech_after_a_second_of_silence_and_ignores_pure_silence() {
    // TS skips when sherpa-onnx-node cannot load; hosts without a sherpa build do the same.
    let Some(sherpa) = find_sherpa_library(None, Path::new("/nonexistent/bin/aiden")) else { return };
    let speech = recorded_speech();
    let sr = 16_000usize;
    let mut samples = vec![0.0f32; sr + speech.len() + sr];
    samples[sr..sr + speech.len()].copy_from_slice(&speech);
    let decoded = Arc::new(Mutex::new(Vec::new()));
    let result = engine(&sherpa, &decoded).transcribe(&request(samples)).unwrap();
    assert_eq!(result.text, "speech");
    let decoded = decoded.lock().unwrap().clone();
    assert_eq!(decoded.len(), 1);
    #[allow(clippy::cast_precision_loss, reason = "sample counts in seconds")]
    let (expected_start, region_start) =
        ((sr + energy_onset(&speech, sr)) as f64 / sr as f64, (decoded[0].start + VAD_PAD_SAMPLES) as f64 / sr as f64);
    assert!(
        (region_start - expected_start).abs() <= 0.25,
        "speech region starts at {region_start}s; speech energy starts at {expected_start}s"
    );
    assert!(decoded[0].end >= sr + speech.len() - sr / 2, "the decoded range keeps the end of the speech");

    let silent = Arc::new(Mutex::new(Vec::new()));
    let quiet = engine(&sherpa, &silent).transcribe(&request(vec![0.0; sr * 3])).unwrap();
    assert_eq!(quiet.text, "");
    assert_eq!(silent.lock().unwrap().len(), 0);
}
