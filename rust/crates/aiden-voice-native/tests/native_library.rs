//! The real transcribe.cpp library this checkout ships (`node_modules/@transcribe-cpp/<host>`):
//! it loads, its struct sizes agree with the captured 0.5.2 layout, and its backends start.
//! Hosts without a transcribe.cpp build have nothing to load.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "a test and a by-hand tool")]

use std::path::Path;

use aiden_voice::local_speech::transcribe_cpp::TranscribeCppModule as _;
use aiden_voice_native::library::{find_transcribe_library, host_package};
use aiden_voice_native::transcribe_ffi::NativeTranscribeCpp;

#[test]
fn the_shipped_transcribe_cpp_library_loads_and_agrees_with_the_binding_layout() {
    if host_package().is_none() {
        return;
    }
    let library = find_transcribe_library(None, Path::new("/nonexistent/bin/aiden"))
        .expect("the checkout carries the transcribe.cpp build for this host (npm install)");
    let mut module = NativeTranscribeCpp::new(library);
    module.initialize().expect("libtranscribe loads, matches the ABI and finds a compute device");
    let error = module.load_model("/nonexistent/model.gguf", "cpu").err().expect("a missing model fails");
    assert!(error.to_string().contains("loading model /nonexistent/model.gguf"), "{error}");
}
