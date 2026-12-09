//! The speech worker process (`local-speech-worker.ts`): the routed engine (sherpa-onnx for the
//! ONNX families, transcribe.cpp for GGUF) behind the protocol handler, served on stdin/stdout.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use aiden_voice::local_speech::engine::SpeechEngine;
use aiden_voice::local_speech::opus::decode_ogg_opus_to_pcm16k;
use aiden_voice::local_speech::transcribe_cpp::{TranscribeCppEngine, TranscribeCppModule};
use aiden_voice::local_speech::worker_core::{LocalSpeechMessageHandler, RoutedSpeechEngine};
use aiden_voice::local_speech::worker_engines::SherpaWorkerEngine;
use aiden_voice::local_speech::worker_wire::serve_worker;

use crate::sherpa_ffi::NativeSherpa;
use crate::transcribe_ffi::NativeTranscribeCpp;

/// `warnToStderr`: the parent keeps the worker's stderr tail.
fn warn(message: &str) {
    let mut stderr = std::io::stderr();
    writeln!(stderr, "[local-speech] {message}").ok();
}

/// The worker's message handler over the engines this build has. `library` is the transcribe.cpp
/// library to load (`None` where no build ships for this host); sherpa-onnx is found the same way
/// ([`crate::library::find_sherpa_library`]). `sherpa_override` is the `SHERPA_ONNX_LIBRARY` value
/// the app read from its environment (an app reads the environment, a crate is handed it).
#[must_use]
pub fn worker_handler(library: Option<PathBuf>, sherpa_override: Option<&Path>) -> LocalSpeechMessageHandler {
    let exe = std::env::current_exe().unwrap_or_default();
    let sherpa = crate::library::find_sherpa_library(sherpa_override, &exe);
    worker_handler_with(library, sherpa)
}

/// [`worker_handler`] with an explicit sherpa-onnx library (`None`: no build for this host).
#[must_use]
pub fn worker_handler_with(library: Option<PathBuf>, sherpa: Option<PathBuf>) -> LocalSpeechMessageHandler {
    // `createSileroRegionDetector(loadSherpa)`: the GGUF engine trims silence with sherpa's Silero
    // VAD too, and fails open (decodes the whole clip) when it cannot run.
    let mut vad = NativeSherpa::new(sherpa.clone());
    let gguf = TranscribeCppEngine::new(
        move || match &library {
            Some(path) => Ok(Box::new(NativeTranscribeCpp::new(path.clone())) as Box<dyn TranscribeCppModule>),
            None => Err("no transcribe.cpp build ships for this platform".to_owned()),
        },
        move |vad_model, samples| match vad.speech_regions(vad_model, samples) {
            Ok(regions) => Some(regions),
            Err(error) => {
                warn(&format!("Voice activity detection failed; decoding the whole clip: {error}"));
                None
            }
        },
        Path::exists,
        warn,
    );
    // `speechEngine` over `loadSherpa`: a library that cannot load answers every ONNX request with
    // "On-device engine failed to load: …".
    let mut probe = NativeSherpa::new(sherpa.clone());
    let onnx = match probe.status() {
        Ok(()) => SherpaWorkerEngine::new(SpeechEngine::new(Box::new(probe), Path::exists, warn)),
        Err(reason) => SherpaWorkerEngine::unavailable(reason),
    };
    let engine = RoutedSpeechEngine::new(Box::new(onnx), Some(Box::new(gguf)));
    LocalSpeechMessageHandler::new(
        Box::new(engine),
        Some(Box::new(|bytes: &[u8], max: usize| decode_ogg_opus_to_pcm16k(bytes, Some(max)))),
    )
}

/// Runs the worker on this process's stdin/stdout until the parent closes the pipe; returns the
/// exit code. `sherpa_override` is as in [`worker_handler`].
#[must_use]
pub fn run_worker(library: Option<PathBuf>, sherpa_override: Option<&Path>) -> i32 {
    serve(worker_handler(library, sherpa_override))
}

/// [`run_worker`] with an explicit sherpa-onnx library.
#[must_use]
pub fn run_worker_with(library: Option<PathBuf>, sherpa: Option<PathBuf>) -> i32 {
    serve(worker_handler_with(library, sherpa))
}

fn serve(mut handler: LocalSpeechMessageHandler) -> i32 {
    let stdin = std::io::stdin().lock();
    let stdout = std::io::stdout().lock();
    match serve_worker(stdin, stdout, &mut handler) {
        Ok(()) => 0,
        Err(error) => {
            warn(&format!("pipe closed: {error}"));
            1
        }
    }
}
