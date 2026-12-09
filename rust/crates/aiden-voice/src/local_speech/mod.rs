//! On-device local speech engine, catalog, manual-only downloads, VAD, Opus,
//! worker protocol, supervision, and preloading for dictation.

pub mod catalog;
pub mod downloads;
pub mod engine;
pub mod idle_unload;
pub mod lane;
pub mod live;
pub mod model_state;
pub mod opus;
pub mod preload;
pub mod process_core;
pub mod protocol;
pub mod transcribe_cpp;
pub mod vad;
pub mod worker_core;
pub mod worker_engines;
pub mod worker_host;
pub mod worker_wire;
