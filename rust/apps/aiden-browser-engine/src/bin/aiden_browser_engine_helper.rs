//! CEF subprocess helper executable on macOS (`Helper`, `Helper (GPU)`, `Helper (Renderer)`,
//! `Helper (Plugin)`, `Helper (Alerts)`) and Linux.
//!
//! On macOS, Seatbelt V2 sandbox initialization MUST run before loading
//! `Chromium Embedded Framework.framework`.
#![cfg_attr(windows, windows_subsystem = "windows")]

use cef::args::Args;

fn main() {
    let args = Args::new();

    #[cfg(target_os = "macos")]
    let _sandbox = {
        let mut sandbox = cef::sandbox::Sandbox::new();
        sandbox.initialize(args.as_main_args());
        sandbox
    };

    #[cfg(target_os = "macos")]
    let _loader = {
        let exe = std::env::current_exe().expect("helper current_exe");
        let loader = cef::library_loader::LibraryLoader::new(&exe, true);
        assert!(loader.load(), "failed to load Chromium Embedded Framework in helper");
        loader
    };

    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    let mut app = aiden_browser_engine::helper::new_helper_app();
    let code = cef::execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut());
    #[cfg(target_os = "macos")]
    drop(_loader);
    #[cfg(target_os = "macos")]
    drop(_sandbox);
    std::process::exit(code);
}
