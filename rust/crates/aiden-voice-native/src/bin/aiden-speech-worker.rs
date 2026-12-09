//! The speech worker as its own executable:
//! `aiden-speech-worker [<libtranscribe path> [<libsherpa-onnx-c-api path>]]`.
//! The desktop app runs the same loop from its own executable (`--aiden-local-speech-worker`) and
//! honours `SHERPA_ONNX_LIBRARY`; this tool takes the sherpa-onnx library as its second argument.

fn main() {
    let mut args = std::env::args_os().skip(1).map(std::path::PathBuf::from);
    let library = args.next();
    let code = match args.next() {
        Some(sherpa) => aiden_voice_native::run_worker_with(library, Some(sherpa)),
        None => aiden_voice_native::run_worker(library, None),
    };
    std::process::exit(code);
}
