//! On-device speech engines for the speech worker process (plan integrations §3.2,
//! `aiden-voice-native`): transcribe.cpp through its C ABI — the same `libtranscribe` build the
//! Electron app ships in `@transcribe-cpp/<host>` — the worker's stdio loop, and the parent-side
//! supervisor that runs the worker as a child process like Electron's utility process.
//!
//! Unsafe code is confined to [`transcribe_ffi`] and [`sherpa_ffi`]; everything else is safe Rust.

#![deny(unsafe_code)]

pub mod host;
pub mod library;
pub mod sherpa_ffi;
pub mod transcribe_ffi;
pub mod worker;

pub use host::{LocalTranscribeRequest, LocalTranscript, NativeEngineStatus, NativeSpeechHost, SpeechWorkerCommand};
pub use worker::{run_worker, run_worker_with, worker_handler, worker_handler_with};

/// The flag that turns the app executable into the speech worker
/// (`<app> --aiden-local-speech-worker [<libtranscribe path>]`).
pub const WORKER_FLAG: &str = "--aiden-local-speech-worker";
