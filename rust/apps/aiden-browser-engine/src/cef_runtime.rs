//! CEF 156.4.0 runtime initialization with background-network/telemetry lockdown
//! (ported from opencode-rune, MIT).

use std::sync::mpsc::Sender;

use cef::rc::Rc as _;
use cef::{
    App, BrowserProcessHandler, CefString, CommandLine, ImplApp, ImplBrowserProcessHandler, ImplCommandLine, ImplTask,
    SchemeRegistrar, Settings, Task, WrapApp, WrapBrowserProcessHandler, WrapTask, sys, wrap_app,
    wrap_browser_process_handler, wrap_task,
};

use crate::profile::Profile;

pub struct CefRuntime {
    pub profile: Profile,
    #[cfg(target_os = "macos")]
    _loader: cef::library_loader::LibraryLoader,
}

impl CefRuntime {
    pub fn initialize(profile: Profile, pump: Sender<i64>) -> Self {
        #[cfg(target_os = "macos")]
        {
            crate::mac_app::ensure_ns_application();
            if started_by_a_test() {
                crate::mac_app::keep_windows_off_screen();
            }
        }

        #[cfg(target_os = "macos")]
        let loader = {
            let exe = std::env::current_exe().expect("current_exe");
            let loader = cef::library_loader::LibraryLoader::new(&exe, false);
            assert!(loader.load(), "failed to load Chromium Embedded Framework");
            loader
        };

        let _ = cef::api_hash(sys::CEF_API_VERSION_LAST, 0);

        #[cfg(unix)]
        let exe_str = std::env::current_exe()
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
            .unwrap_or_else(|| "aiden-browser-engine".into());
        #[cfg(unix)]
        let c_exe = std::ffi::CString::new(exe_str).expect("exe cstring");
        #[cfg(unix)]
        let argv = [c_exe.as_ptr()];
        #[cfg(unix)]
        let main_args = cef::MainArgs { argc: 1, argv: argv.as_ptr() as *mut *mut _ };
        #[cfg(not(unix))]
        let main_args = cef::args::Args::new().as_main_args().clone();

        #[cfg(target_os = "linux")]
        let browser_subprocess_path = std::env::current_exe()
            .ok()
            .map(|exe| exe.with_file_name(format!("aiden-browser-engine-helper{}", std::env::consts::EXE_SUFFIX)))
            .map(|helper| CefString::from(helper.to_string_lossy().as_ref()))
            .unwrap_or_default();
        #[cfg(not(target_os = "linux"))]
        let browser_subprocess_path = CefString::default();

        // The verdict of the preflight `run()` made while it had one thread (`linux_sandbox`).
        #[cfg(target_os = "linux")]
        let no_sandbox = i32::from(!crate::linux_sandbox::mode().is_some_and(|mode| mode.is_enabled()));
        #[cfg(not(target_os = "linux"))]
        let no_sandbox = 0;

        let mut app = AidenCefApp::new(pump, host_resolver_rules(), test_hooks_enabled());
        let settings = Settings {
            browser_subprocess_path,
            windowless_rendering_enabled: 1,
            external_message_pump: 1,
            no_sandbox,
            root_cache_path: CefString::from(profile.root.to_string_lossy().as_ref()),
            cache_path: CefString::from(profile.cache.to_string_lossy().as_ref()),
            persist_session_cookies: i32::from(!profile.temporary),
            log_severity: sys::cef_log_severity_t::LOGSEVERITY_ERROR.into(),
            log_file: CefString::from(profile.root.join("debug.log").to_string_lossy().as_ref()),
            #[cfg(target_os = "macos")]
            keychain_service_name: CefString::from("Aiden Browser Safe Storage"),
            #[cfg(target_os = "macos")]
            keychain_account_name: CefString::from("Aiden Browser"),
            ..Default::default()
        };

        let ok = cef::initialize(Some(&main_args), Some(&settings), Some(&mut app), std::ptr::null_mut());
        assert_eq!(ok, 1, "cef::initialize failed");
        stay_open_without_windows();
        #[cfg(target_os = "linux")]
        if let Some(mode) = crate::linux_sandbox::mode() {
            use std::io::Write as _;
            // Beside Chromium's own lines, where a support bundle looks; a full disk loses only it.
            let line = mode.diagnostic();
            eprintln!("{line}");
            let log = std::fs::OpenOptions::new().create(true).append(true).open(profile.root.join("debug.log"));
            log.and_then(|mut log| writeln!(log, "{line}")).ok();
        }

        Self {
            profile,
            #[cfg(target_os = "macos")]
            _loader: loader,
        }
    }
}

/// Keeps Chromium running when a DevTools window closes. That is the only kind of window this
/// engine has that Chromium counts as a browser window, so closing one, or the tab it inspects,
/// looked like the last window closing: Chromium began to exit and ended the renderer of every
/// tab, without telling CEF. The pages stayed on screen, frozen, and no script answered again.
///
/// `CefRunMessageLoop` holds the application open against that; `CefDoMessageLoopWork`, which
/// drives this engine, does not before CEF 156.0.27 (CEF issue 4353). With the external pump
/// the call below runs one short slice of work and returns, and the hold stays.
fn stay_open_without_windows() {
    cef::run_message_loop();
}

// Ends what `stay_open_without_windows` began, and says so.
wrap_task! {
    struct ReleaseHold {
        done: Sender<()>,
    }

    impl Task {
        fn execute(&self) {
            cef::quit_message_loop();
            self.done.send(()).ok();
        }
    }
}

/// Chromium takes the hold back only inside its message loop, and CEF ignores the request once
/// `cef::shutdown` has begun, so it runs here first. One slice of work may end before its turn.
fn release_hold() {
    let (done, released) = std::sync::mpsc::channel();
    cef::post_task(cef::ThreadId::UI, Some(&mut ReleaseHold::new(done)));
    let give_up = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while released.try_recv().is_err() && std::time::Instant::now() < give_up {
        cef::do_message_loop_work();
    }
}

impl Drop for CefRuntime {
    fn drop(&mut self) {
        release_hold();
        cef::shutdown();
        if self.profile.temporary {
            std::fs::remove_dir_all(&self.profile.root).ok();
        }
    }
}

/// NOTE O-browser9: the one Chromium switch the engine forwards from its own command line, a
/// test's loopback `--host-resolver-rules=…` map (CEF gets only argv[0] on Unix).
fn host_resolver_rules() -> Option<String> {
    std::env::args().find_map(|a| a.strip_prefix("--host-resolver-rules=").map(str::to_owned)).filter(|r| !r.is_empty())
}

/// Whether a test started this engine: the app passes neither flag. (Its own profile can also be a
/// throwaway one, when another engine holds the lock, so the profile does not answer this.)
#[cfg(target_os = "macos")]
fn started_by_a_test() -> bool {
    std::env::args().any(|arg| arg == "--ephemeral" || arg == "--test-hooks")
}

/// Whether this engine process was started with the test-only `--test-hooks` flag.
fn test_hooks_enabled() -> bool {
    std::env::args().any(|a| a == "--test-hooks")
}

/// Background-network and telemetry Chromium features disabled in every engine process.
const DISABLED_NET_FEATURES: [&str; 20] = [
    "MediaRouter",
    "DialMediaRouteProvider",
    "CastMediaRouteProvider",
    "WebRtcHideLocalIpsWithMdns",
    "ConnectionAllowlists",
    "AutofillServerCommunication",
    "NetworkTimeServiceQuerying",
    "AimEnabled",
    "SafeBrowsingHashPrefixRealTimeLookups",
    "ExtensionTelemetry",
    "PasswordLeakDetection",
    "AutofillEnableAccountWalletStorage",
    "BrowsingTopics",
    "Fledge",
    "AdInterestGroupAPI",
    "ConversionMeasurement",
    "SharedStorageAPI",
    "PrivateStateTokens",
    "OptimizationHints",
    "OptimizationHintsFetching",
];

/// Merge Chromium's `disable-features` switch into one deduplicated comma-separated list.
///
/// In `--test-hooks` runs on macOS, also disable Chromium's `kMacAppCodeSignClone` feature so
/// short-lived test engines do not leave `code_sign_clone.*` app-bundle clones in the per-user
/// temporary directory; shipped launches leave Chromium's default enabled.
fn merge_disabled_features(existing: &str, is_browser: bool, disable_code_sign_clone: bool) -> String {
    let mut features: Vec<&str> = existing.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    let mut push_unique = |feat: &'static str| {
        if !features.contains(&feat) {
            features.push(feat);
        }
    };
    if is_browser {
        // NOTE O-browser14: a navigation to the URL a pending navigation is already loading
        // starts it again (Electron's `loadURL`, which TS's same-URL replacement relies on);
        // CEF 156 otherwise drops such a browser-initiated duplicate (`IgnoreDuplicateNavs`).
        push_unique("IgnoreDuplicateNavs");
        if disable_code_sign_clone {
            push_unique("kMacAppCodeSignClone");
        }
    }
    for feat in DISABLED_NET_FEATURES {
        push_unique(feat);
    }
    features.join(",")
}

wrap_app! {
    struct AidenCefApp {
        pump: Sender<i64>,
        host_rules: Option<String>,
        test_hooks: bool,
    }

    impl App {
        fn on_register_custom_schemes(&self, registrar: Option<&mut SchemeRegistrar>) {
            crate::design_scheme::register(registrar);
        }

        fn on_before_command_line_processing(
            &self,
            process_type: Option<&cef::CefStringUtf16>,
            command_line: Option<&mut CommandLine>,
        ) {
            let Some(cmd) = command_line else { return };
            let is_browser = process_type.is_none_or(|p| p.to_string().is_empty());
            if is_browser {
                for sw in [
                    "remote-debugging-port",
                    "disable-web-security",
                    "allow-file-access-from-files",
                    "ignore-certificate-errors",
                    "component-updater",
                    "enable-features",
                    "variations-server-url",
                ] {
                    cmd.remove_switch(Some(&sw.into()));
                }
            }
            if is_browser && let Some(rules) = &self.host_rules {
                cmd.append_switch_with_value(Some(&"host-resolver-rules".into()), Some(&rules.as_str().into()));
                // The map only governs hosts Chromium resolves itself: a system proxy (or PAC)
                // would resolve the real host on its side, so a mapped engine never uses one.
                cmd.append_switch(Some(&"no-proxy-server".into()));
            }
            cmd.append_switch(Some(&"disable-extensions".into()));
            cmd.append_switch(Some(&"disable-component-extensions-with-background-pages".into()));
            cmd.append_switch(Some(&"disable-chrome-login-prompt".into()));
            cmd.append_switch(Some(&"disable-popup-blocking".into()));
            #[cfg(target_os = "macos")]
            if crate::mac_app::cookie_key() == crate::mac_app::CookieKey::Mock {
                cmd.append_switch(Some(&"use-mock-keychain".into()));
            }
            #[cfg(target_os = "linux")]
            cmd.append_switch_with_value(Some(&"password-store".into()), Some(&"basic".into()));
            cmd.append_switch(Some(&"no-startup-window".into()));
            cmd.append_switch(Some(&"noerrdialogs".into()));
            cmd.append_switch(Some(&"hide-crash-restore-bubble".into()));
            cmd.append_switch(Some(&"disable-component-update".into()));
            cmd.append_switch(Some(&"disable-background-networking".into()));
            cmd.append_switch_with_value(
                Some(&"component-updater".into()),
                Some(&"url-source=http://127.0.0.1:9/".into()),
            );
            for sw in [
                "disable-client-side-phishing-detection",
                "safebrowsing-disable-auto-update",
                "safebrowsing-disable-download-protection",
                "disable-sync",
                "disable-field-trial-config",
                "disable-variations-seed-fetch",
            ] {
                cmd.append_switch(Some(&sw.into()));
            }
            cmd.append_switch_with_value(
                Some(&"autoplay-policy".into()),
                Some(&"no-user-gesture-required".into()),
            );
            cmd.append_switch_with_value(
                Some(&"disable-blink-features".into()),
                Some(&"BackgroundFetch,PeriodicBackgroundSync,WebShare".into()),
            );
            let existing = CefString::from(&cmd.switch_value(Some(&"disable-features".into()))).to_string();
            cmd.remove_switch(Some(&"disable-features".into()));
            let merged = merge_disabled_features(&existing, is_browser, cfg!(target_os = "macos") && self.test_hooks);
            cmd.append_switch_with_value(Some(&"disable-features".into()), Some(&merged.as_str().into()));
            cmd.append_switch_with_value(
                Some(&"force-webrtc-ip-handling-policy".into()),
                Some(&"disable_non_proxied_udp".into()),
            );
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(AidenBrowserProcessHandler::new(self.pump.clone()))
        }
    }
}

wrap_browser_process_handler! {
    struct AidenBrowserProcessHandler {
        pump: Sender<i64>,
    }

    impl BrowserProcessHandler {
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            self.pump.send(delay_ms).ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::merge_disabled_features;

    #[test]
    fn merge_disabled_features_disables_code_sign_clone_only_in_test_hooks_browser() {
        let shipped = merge_disabled_features("", true, false);
        let shipped_list: Vec<&str> = shipped.split(',').collect();
        assert!(shipped_list.contains(&"IgnoreDuplicateNavs"));
        assert!(shipped_list.contains(&"MediaRouter"));
        assert!(!shipped_list.contains(&"kMacAppCodeSignClone"));

        let test_run = merge_disabled_features("CustomFeat,MediaRouter", true, true);
        let test_list: Vec<&str> = test_run.split(',').collect();
        assert_eq!(test_list[0], "CustomFeat");
        assert!(test_list.contains(&"IgnoreDuplicateNavs"));
        assert!(test_list.contains(&"kMacAppCodeSignClone"));
        assert_eq!(test_list.iter().filter(|&&f| f == "MediaRouter").count(), 1);

        let helper = merge_disabled_features("", false, true);
        let helper_list: Vec<&str> = helper.split(',').collect();
        assert!(!helper_list.contains(&"IgnoreDuplicateNavs"));
        assert!(!helper_list.contains(&"kMacAppCodeSignClone"));
        assert!(helper_list.contains(&"MediaRouter"));
    }
}
