//! The desktop binding of product analytics (`main/services/analytics/analytics-main.ts`): the
//! settings store, the build's transport (the development debug log or a distribution PostHog
//! key), the diagnostics journal's crash tap, and the launch/quit run marker.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_analytics::crash::{CrashDiagnosticDetail, CrashDiagnosticEvent};
use aiden_analytics::service::{
    AnalyticsService, AnalyticsStateStore, IntervalScheduler, ServiceOptions, StoreError, TransportFactory,
};
use aiden_analytics::transport::{LogTransport, ServiceTransport};
use aiden_analytics::{AnalyticsState, SuperProperties};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, EnvSnapshot, IdSource};

use crate::providers::analytics::{analytics_state, update_analytics_state};

/// The settings store the analytics service reads and writes.
struct DesktopAnalyticsStore(Arc<PortableConfigStores>);

impl AnalyticsStateStore for DesktopAnalyticsStore {
    fn read(&self) -> Result<AnalyticsState, StoreError> {
        Ok(analytics_state(&self.0))
    }

    fn update(
        &self,
        mutate: &mut dyn FnMut(AnalyticsState) -> AnalyticsState,
        _is_current: Option<&dyn Fn() -> bool>,
    ) -> Result<AnalyticsState, StoreError> {
        let mut next = AnalyticsState::default();
        let mut failed = None;
        let _ignored = update_analytics_state(&self.0, |state| {
            let value = mutate(state);
            next = value.clone();
            value
        })
        .map_err(|error| failed = Some(error));
        match failed {
            Some(error) => Err(StoreError(error)),
            None => Ok(next),
        }
    }
}

/// The hourly daily-activity check on a background thread.
struct ThreadScheduler {
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl ThreadScheduler {
    fn new() -> Self {
        Self { stop: Arc::new(AtomicBool::new(false)), thread: Mutex::new(None) }
    }
}

impl IntervalScheduler for ThreadScheduler {
    fn start(&self, callback: Box<dyn Fn() + Send + Sync>, interval_ms: u64) {
        let stop = Arc::clone(&self.stop);
        stop.store(false, Ordering::SeqCst);
        let handle = std::thread::Builder::new().name("aiden-analytics-active".to_owned()).spawn(move || {
            let tick = std::time::Duration::from_millis(100);
            let ticks_per_check = (interval_ms / 100).max(1);
            let mut ticks = 0u64;
            while !stop.load(Ordering::SeqCst) {
                #[allow(clippy::disallowed_methods, reason = "the real active-time scheduler thread")]
                std::thread::sleep(tick);
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                ticks += 1;
                if ticks >= ticks_per_check {
                    ticks = 0;
                    callback();
                }
            }
        });
        if let Ok(handle) = handle {
            *self.thread.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
        }
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            let _ignored = handle.join();
        }
    }
}

fn platform_value() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "win32",
        _ => "other",
    }
}

fn arch_value() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => "other",
    }
}

fn os_major() -> i64 {
    static OS_MAJOR: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OS_MAJOR.get_or_init(|| {
        // macOS reports its own major (26); elsewhere this is the kernel major.
        let output = if cfg!(target_os = "macos") {
            std::process::Command::new("sw_vers").arg("-productVersion").output()
        } else {
            std::process::Command::new("uname").arg("-r").output()
        };
        let text = output.ok().and_then(|output| String::from_utf8(output.stdout).ok()).unwrap_or_default();
        let digits: String = text.trim().chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<i64>().ok().filter(|major| (0..=999).contains(major)).unwrap_or(0)
    })
}

fn super_properties(env: &crate::LaunchEnv) -> SuperProperties {
    SuperProperties {
        app_version: env.version.clone(),
        platform: platform_value().to_owned(),
        arch: arch_value().to_owned(),
        os_major: os_major(),
        surface: "desktop".to_owned(),
        channel: aiden_analytics::ANALYTICS_BUILD_CONFIG.channel.as_str().to_owned(),
    }
}

/// `transportFactory`: a keyed distribution build sends; a source build with
/// `AIDEN_ANALYTICS_DEBUG=1` writes would-be events to the dev log; everything else has no key.
fn transport_factory(env: &crate::LaunchEnv, log_path: &std::path::Path) -> Option<TransportFactory> {
    let config = aiden_analytics::ANALYTICS_BUILD_CONFIG;
    if let Some(key) = config.project_key {
        #[cfg(feature = "distribution")]
        {
            return Some(Box::new(move || {
                Ok(Arc::new(aiden_analytics::transport::PostHogTransport::new(
                    key,
                    Box::new(|error_type: &str| eprintln!("analytics: usage data could not be sent ({error_type})")),
                )) as Arc<dyn ServiceTransport>)
            }));
        }
        #[cfg(not(feature = "distribution"))]
        {
            let _ = key;
        }
    }
    let debug = env.env_snapshot.get("AIDEN_ANALYTICS_DEBUG") == Some("1");
    if !aiden_profile::is_packaged_runtime(&env.env_snapshot) && debug {
        let path = log_path.to_path_buf();
        return Some(Box::new(move || {
            let path = path.clone();
            let write = Box::new(move |line: &str| {
                if let Some(parent) = path.parent() {
                    let _ignored = std::fs::create_dir_all(parent);
                }
                if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                    use std::io::Write;
                    let _ignored = writeln!(file, "{line}");
                }
            });
            Ok(Arc::new(LogTransport::new(write)) as Arc<dyn ServiceTransport>)
        }));
    }
    None
}

/// Build the desktop analytics service over the real settings store and run directory.
pub fn desktop_analytics(
    env: &crate::LaunchEnv,
    stores: &Arc<PortableConfigStores>,
    run_directory: &std::path::Path,
    log_path: &std::path::Path,
) -> Arc<AnalyticsService> {
    let clock: Arc<dyn Clock> = env.clock.clone();
    let ids: Arc<dyn IdSource> = env.ids.clone();
    let env_snapshot: EnvSnapshot = env.env_snapshot.clone();
    let super_properties = super_properties(env);
    let read_stores = Arc::clone(stores);
    let run = run_directory.to_path_buf();
    let launch_ms = clock.now_ms();
    let uptime_clock = Arc::clone(&clock);
    let app_root = std::env::current_exe().ok().and_then(|exe| exe.parent().map(std::path::Path::to_path_buf));
    let service = AnalyticsService::new(ServiceOptions {
        store: Box::new(DesktopAnalyticsStore(Arc::clone(stores))),
        env: env_snapshot,
        create_transport: transport_factory(env, log_path),
        super_properties,
        app_roots: app_root.into_iter().map(|path| path.to_string_lossy().into_owned()).collect(),
        run_directory: run,
        is_builtin_provider: Box::new(crate::providers::services::is_builtin),
        clock: Arc::clone(&clock),
        ids,
        local_offset_ms: None,
        scheduler: Box::new(ThreadScheduler::new()),
        log: Some(Box::new(|message: &str| eprintln!("analytics: {message}"))),
        on_sending_changed: None,
        read_state_sync: Some(Box::new(move || Some(analytics_state(&read_stores)))),
        uptime_seconds: Some(Box::new(move || ((uptime_clock.now_ms() - launch_ms) as f64) / 1_000.0)),
    });
    let service = Arc::new(service);
    service.begin_run();
    service.start_async();
    service
}

/// `installAnalyticsCrashCapture`: the diagnostics journal's one observer taps analytics.
pub fn install_crash_capture(
    service: &Arc<AnalyticsService>,
    journal: &Arc<aiden_analytics::diagnostic_journal::Journal>,
) {
    let analytics = Arc::clone(service);
    journal.observe(Some(Arc::new(move |event, detail| {
        let crash_event = CrashDiagnosticEvent { event: event.event.clone(), fields: event.fields.clone() };
        let crash_detail = detail.map(|detail| CrashDiagnosticDetail {
            raw_error: detail.raw_error.clone(),
            during_shutdown: detail.during_shutdown,
        });
        analytics.handle_diagnostic_event(&crash_event, crash_detail.as_ref());
    })));
}

/// Unit tests that install their own process-global analytics reporter hold this for writing; an
/// app built by a parallel test installs its reporter under a read hold, so it cannot replace a
/// test's capture mid-test (the e2e harness's `hold_process_seams`).
#[cfg(test)]
pub(crate) static TEST_REPORTER_SEAM: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// `installAnalyticsReporter` (TS `analytics-main.ts`): shared services report named registry
/// events through `analytics_report`, and each report keeps the consent the action began under.
pub fn install_reporter(service: &Arc<AnalyticsService>) {
    #[cfg(test)]
    let _seam = TEST_REPORTER_SEAM.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    let tracked = Arc::clone(service);
    let actions = Arc::clone(service);
    aiden_analytics::report::set_analytics_reporter(
        Some(Arc::new(move |event: &str, props: Option<&aiden_json::Object>| {
            tracked.track_raw(event, props);
        })),
        Some(Arc::new(move || {
            let report = actions.action_reporter();
            Arc::new(move |event: &str, props: Option<&aiden_json::Object>| report.report_raw(event, props))
                as aiden_analytics::report::Reporter
        })),
    );
}
