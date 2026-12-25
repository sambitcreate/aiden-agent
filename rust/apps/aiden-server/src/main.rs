//! `aiden-server serve | pair | status`.

#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    // `serve`, `run` and what they start.
    aiden_core::raise_open_file_limit();
    aiden_server::cli::main()
}
