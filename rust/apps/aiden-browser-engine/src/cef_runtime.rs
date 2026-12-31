//! CEF 156.4.0 runtime initialization with background-network/telemetry lockdown
//! (ported from opencode-rune, MIT).

use std::sync::mpsc::Sender;

use cef::rc::Rc as _;
use cef::{
    App, BrowserProcessHandler, CefString, CommandLine, ImplApp, ImplBrowserProcessHandler, ImplCommandLine,
    SchemeRegistrar, Settings, WrapApp, WrapBrowserProcessHandler, sys, wrap_app, wrap_browser_process_handler,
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

        // Without these CEF takes the outermost app around this program for its own. In a packaged Aiden
        // that is Aiden itself, which holds no Chromium, and Chromium ends at once.
        #[cfg(target_os = "macos")]
        let bundle = std::env::current_exe().and_then(std::fs::canonicalize).ok().and_then(|exe| own_bundle(&exe));
        #[cfg(target_os = "macos")]
        let path = |path: std::path::PathBuf| CefString::from(path.to_string_lossy().as_ref());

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
            framework_dir_path: bundle
                .as_ref()
                .map(|bundle| path(bundle.join("Contents/Frameworks/Chromium Embedded Framework.framework")))
                .unwrap_or_default(),
            #[cfg(target_os = "macos")]
            main_bundle_path: bundle.map(path).unwrap_or_default(),
            #[cfg(target_os = "macos")]
            keychain_service_name: CefString::from("Aiden Browser Safe Storage"),
            #[cfg(target_os = "macos")]
            keychain_account_name: CefString::from("Aiden Browser"),
            ..Default::default()
        };

        let ok = cef::initialize(Some(&main_args), Some(&settings), Some(&mut app), std::ptr::null_mut());
        assert_eq!(ok, 1, "cef::initialize failed");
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

/// `work` with an autorelease pool of its own, as `-[NSApplication run]` gives each of its turns.
/// Without one an object AppKit hands out stays for good, and a window that is never freed never
/// closes for Chromium.
#[cfg(target_os = "macos")]
pub fn with_pool<T>(work: impl FnOnce() -> T) -> T {
    objc2::rc::autoreleasepool(|_| work())
}

/// Only macOS has autorelease pools.
#[cfg(not(target_os = "macos"))]
pub fn with_pool<T>(work: impl FnOnce() -> T) -> T {
    work()
}

/// Lets Chromium do what is waiting on its UI thread.
pub fn pump_chromium() {
    with_pool(cef::do_message_loop_work);
}

/// The app `executable` is the program of; `None` for a bare binary, as cargo builds it.
#[cfg(target_os = "macos")]
fn own_bundle(executable: &std::path::Path) -> Option<std::path::PathBuf> {
    let contents = executable.parent().filter(|folder| folder.ends_with("Contents/MacOS"))?.parent()?;
    contents.parent().map(std::path::Path::to_path_buf)
}

impl Drop for CefRuntime {
    fn drop(&mut self) {
        let clean = crate::dev_tools::release();
        if clean {
            // The engine's own part of a quit ends here (`dev_tools_window.rs` holds it to its time).
            eprintln!("aiden-browser-engine: shutting Chromium down");
            cef::shutdown();
        }
        if self.profile.temporary {
            // Without `cef::shutdown` Chromium may still write a cache file or two; the next throwaway
            // engine removes those (`remove_dead_scratch`).
            std::fs::remove_dir_all(&self.profile.root).ok();
        }
        if !clean {
            eprintln!("aiden-browser-engine: a window did not close in time, leaving without cef::shutdown");
            // A panic drops the runtime too, and keeps the code a Rust panic ends with.
            leave_now(if std::thread::panicking() { 101 } else { LEFT_WITHOUT_SHUTDOWN });
        }
    }
}

/// The exit code of an engine that was asked to quit and left without `cef::shutdown`, its cookies
/// saved. The app takes any end it asked for as a normal one; the code tells the two ways apart.
const LEFT_WITHOUT_SHUTDOWN: i32 = 40;

/// Ends the process at once: what a normal exit runs would find Chromium still working.
fn leave_now(code: i32) -> ! {
    // SAFETY: `_exit` only ends the process; nothing after it runs.
    #[cfg(unix)]
    unsafe {
        libc::_exit(code)
    }
    #[cfg(not(unix))]
    std::process::exit(code)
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
/// On macOS, Chrome keeps a copy of its app in the per-user temporary folder while it runs, for an
/// update that replaces the app under it. Aiden's update waits until the engine is gone, and the
/// helper that removes the copy ends at once inside a packaged Aiden (it is started without the
/// engine's bundle path), so every launch would leave one: `MacAppCodeSignClone` is off.
///
/// In `--test-hooks` runs, also disable `LocalNetworkAccessChecks`, so a guest page can stand in for
/// one whose origins are on the internet while its server is on loopback.
fn merge_disabled_features(existing: &str, is_browser: bool, test_hooks: bool) -> String {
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
        push_unique("MacAppCodeSignClone");
        if test_hooks {
            push_unique("LocalNetworkAccessChecks");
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
                // The loopback server a test maps such a host onto has only a certificate of its own.
                if self.test_hooks && std::env::args().any(|arg| arg == "--ignore-certificate-errors") {
                    cmd.append_switch(Some(&"ignore-certificate-errors".into()));
                }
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
            let merged = merge_disabled_features(&existing, is_browser, self.test_hooks);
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
    fn merge_disabled_features_keeps_the_given_ones_and_leaves_browser_ones_out_of_helpers() {
        let shipped = merge_disabled_features("", true, false);
        let shipped_list: Vec<&str> = shipped.split(',').collect();
        assert!(shipped_list.contains(&"IgnoreDuplicateNavs"));
        assert!(shipped_list.contains(&"MediaRouter"));
        assert!(shipped_list.contains(&"MacAppCodeSignClone"));
        assert!(!shipped_list.contains(&"LocalNetworkAccessChecks"));

        let test_run = merge_disabled_features("CustomFeat,MediaRouter", true, true);
        let test_list: Vec<&str> = test_run.split(',').collect();
        assert_eq!(test_list[0], "CustomFeat");
        assert!(test_list.contains(&"IgnoreDuplicateNavs"));
        assert!(test_list.contains(&"LocalNetworkAccessChecks"));
        assert_eq!(test_list.iter().filter(|&&f| f == "MediaRouter").count(), 1);

        let helper = merge_disabled_features("", false, true);
        let helper_list: Vec<&str> = helper.split(',').collect();
        assert!(!helper_list.contains(&"IgnoreDuplicateNavs"));
        assert!(!helper_list.contains(&"MacAppCodeSignClone"));
        assert!(helper_list.contains(&"MediaRouter"));
    }
}
