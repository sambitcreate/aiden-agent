//! `aiden-server serve | pair | status`.

#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    aiden_server::cli::main()
}
