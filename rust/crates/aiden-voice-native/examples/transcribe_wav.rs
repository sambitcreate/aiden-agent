//! By-hand check of the on-device path: `transcribe_wav <worker exe> <model id> <model dir> <wav>`
//! decodes the WAV to 16 kHz PCM16 and transcribes it through a real worker process.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "a test and a by-hand tool")]

use std::path::{Path, PathBuf};

use aiden_voice::local_speech::catalog::speech_model;
use aiden_voice_native::library::{find_transcribe_library, vad_model_path};
use aiden_voice_native::{LocalTranscribeRequest, NativeSpeechHost, SpeechWorkerCommand};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, worker, model_id, model_dir, wav] = args.as_slice() else {
        eprintln!("usage: transcribe_wav <worker exe> <model id> <model dir> <wav>");
        std::process::exit(2);
    };
    let library = find_transcribe_library(None, Path::new(worker));
    let host = NativeSpeechHost::new(SpeechWorkerCommand {
        program: PathBuf::from(worker),
        args: library.into_iter().map(PathBuf::into_os_string).collect(),
    });
    let spec = *speech_model(model_id).expect("a catalog model id");
    println!("engine status: {:?}", host.engine_status(spec.family));
    let pcm = aiden_voice::wav_audio::decode_wav_to_pcm16_16k(&std::fs::read(wav).expect("wav")).expect("pcm16");
    let request = LocalTranscribeRequest {
        spec,
        model_directory: model_dir.clone(),
        language: None,
        translate: false,
        trim_silence: true,
        vad_model_path: vad_model_path(Path::new(worker)).to_string_lossy().into_owned(),
        vocabulary: vec!["Aiden".to_owned()],
    };
    match host.transcribe(&request, pcm) {
        Ok(result) => println!("transcript: {:?} (language {:?})", result.text, result.language),
        Err(error) => println!("error: {error} {:?}", host.last_stderr()),
    }
}
