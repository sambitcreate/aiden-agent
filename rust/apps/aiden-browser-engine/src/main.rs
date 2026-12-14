//! Aiden Browser Engine sidecar binary entrypoint (CEF 156.4.0).
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    let code = aiden_browser_engine::run();
    if code != 0 {
        std::process::exit(code);
    }
}
