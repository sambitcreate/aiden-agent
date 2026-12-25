//! `aiden-server serve | pair | status`.

#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    // `serve`, `run` and what they start.
    aiden_core::raise_open_file_limit();
    // The on-device speech worker is this executable too (`aiden_server::speech`).
    if std::env::args_os().nth(1).is_some_and(|flag| flag == aiden_voice_native::WORKER_FLAG) {
        #[allow(clippy::disallowed_methods, reason = "the server reads the worker's library override once")]
        let sherpa = std::env::var_os("SHERPA_ONNX_LIBRARY").map(std::path::PathBuf::from);
        std::process::exit(aiden_voice_native::run_worker(None, sherpa.as_deref()));
    }
    aiden_server::cli::main()
}
