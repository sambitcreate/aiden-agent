//! Desktop Bot computers service wiring (`main/services/bot-computers/*`, Plan §10).
//!
//! Enforces AGENTS.md Network/Privacy & Plan §10 invariants:
//! - Linux VMs only in v0.5.
//! - Manual-only: listing/status/startup/onboarding NEVER downloads a restore image or starts a VM.
//! - A Bot computer starts ONLY for its tool call, routine, Computer tab, or sign-in card.
//! - Set up and Update base build/start the base computer only.

use aiden_bot_computers::bounded_process::{BoundedProcessOptions, CancelToken, OverflowPolicy, run_bounded_process};
use aiden_bot_computers::control::BotComputerControlRegistry;
use aiden_bot_computers::guest_driver::SshGuestDriverHostFactory;
use aiden_bot_computers::host::{
    BotComputerDirProvider, BotComputerHostDependencies, BotComputerHostService, BotComputerSecrets,
    GuestDriverExecutableProvider, HostPlatformInfo, HostSupport, SystemLumeResolver, SystemLumeRunner,
    SystemVncExposureProbe,
};
use aiden_bot_computers::resources::{BotComputerResourceProbe, available_memory_bytes, parse_vm_stat};
use aiden_bot_computers::rfb_screen::{BotComputerImageEncoder, DefaultImageEncoder, LoopbackRfbConnector, RfbScreen};
use aiden_bot_computers::sessions::{BotComputerActivity, BotComputerScreenFactory, BotComputerSessionsRegistry};
use aiden_bot_computers::shared::{
    BotComputerUnsupportedReason, BotComputersSettingsPatch, BotComputersStatus, bot_computer_setup_busy,
};
use aiden_bot_computers::ssh::SystemProcessRunner;
use aiden_bot_computers::types::{BotComputerConnection, BotComputerError, BotComputerScreen, BotComputerViewerGrant};
use aiden_bot_computers::viewer_main::{BotComputerViewer, BotComputerViewerDependencies};
use aiden_bot_runtime::bot_computer_candidates::{
    BotComputerHostServices, BotComputerSessionServices, BotComputerToolServices,
};
use aiden_bot_runtime::error::BotResult;
use aiden_core::Platform;
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// `systemResourceProbe` (`resources.ts`): the volume's real free space (`statfs`, nearest existing
/// parent) and the memory a VM can take without swapping (`/usr/bin/vm_stat`, run only when a step
/// checks memory: before a start, never from listing or status).
struct SystemResourceProbe;

#[async_trait]
impl BotComputerResourceProbe for SystemResourceProbe {
    async fn free_disk_bytes(&self, dir: &Path) -> Result<u64, String> {
        aiden_worktrees::statfs_available_bytes(dir).map_err(|error| error.to_string())
    }

    async fn available_memory_bytes(&self) -> Result<u64, String> {
        let env = [("PATH", "/usr/bin:/bin:/usr/sbin:/sbin"), ("LANG", "C"), ("LC_ALL", "C")]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect();
        let result = run_bounded_process(
            "/usr/bin/vm_stat",
            &[],
            BoundedProcessOptions {
                env,
                timeout_ms: 5_000,
                max_stdout_bytes: 16 * 1024,
                overflow: OverflowPolicy::Fail,
                ..BoundedProcessOptions::default()
            },
        )
        .await
        .map_err(|error| error.message)?;
        if result.timed_out || result.exit_code != Some(0) {
            return Err("vm_stat did not answer.".to_owned());
        }
        Ok(available_memory_bytes(parse_vm_stat(&result.stdout)?))
    }
}

/// `process.getSystemVersion()` on macOS: `ProductVersion` from `SystemVersion.plist` (a file read,
/// no process). `None` elsewhere or when unreadable, which `hostSupport()` treats as unsupported.
pub(crate) fn host_macos_version() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let plist = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
    let after_key = &plist[plist.find("<key>ProductVersion</key>")? + "<key>ProductVersion</key>".len()..];
    let start = after_key.find("<string>")? + "<string>".len();
    let end = after_key[start..].find("</string>")?;
    Some(after_key[start..start + end].trim().to_owned())
}

/// `hostSupport()` in `bot-computers-main.ts`: the app's platform flag (`hostPlatformCapabilities`)
/// narrowed by Apple silicon and the macOS version gate.
fn desktop_support(supported: bool) -> HostSupport {
    if !supported {
        return HostSupport::unsupported(BotComputerUnsupportedReason::Platform);
    }
    HostPlatformInfo::from_host_os(
        std::env::consts::OS,
        std::env::consts::ARCH,
        host_macos_version().as_deref(),
        PathBuf::new(),
    )
    .support()
}

type KeyStore = aiden_secrets::provider_keys::ProviderKeyStore;

/// The app's key store once it is shared, otherwise one over the same file, made on first use.
/// Sharing matters: a store serializes only its own writes.
struct ProviderKeyStoreSecrets {
    user_data: PathBuf,
    shared: Arc<OnceLock<Arc<KeyStore>>>,
}

impl ProviderKeyStoreSecrets {
    fn store(&self) -> Arc<KeyStore> {
        Arc::clone(self.shared.get_or_init(|| {
            let platform = if cfg!(target_os = "macos") { Platform::MacOs } else { Platform::Other };
            let env = aiden_core::EnvSnapshot::empty();
            crate::providers::services::key_store(self.user_data.clone(), platform, &env)
        }))
    }
}

#[async_trait]
impl BotComputerSecrets for ProviderKeyStoreSecrets {
    async fn get(&self, name: &str) -> Result<Option<String>, String> {
        self.store()
            .get_key_strict(name)
            .map(|value| value.map(|secret| secret.to_string()))
            .map_err(|error| error.to_string())
    }

    async fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.store().set_internal_key(name, value, 256).map_err(|error| error.to_string())
    }

    async fn delete_family(&self, prefix: &str) -> Result<(), String> {
        self.store().delete_key_family(prefix).map_err(|error| error.to_string())
    }
}

struct DesktopBotDirProvider {
    user_data: PathBuf,
}

#[async_trait]
impl BotComputerDirProvider for DesktopBotDirProvider {
    async fn bot_computer_dir(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(self.user_data.join("bots").join(bot_id).join("home").join("Computer"))
    }
}

struct VendoredGuestDriver {
    build: crate::computer_use::ComputerUseBuild,
}

impl VendoredGuestDriver {
    fn path_options(&self) -> aiden_computer_use::binary::CuaDriverPathOptions {
        aiden_computer_use::binary::CuaDriverPathOptions {
            app_path: self.build.app_path.clone(),
            is_packaged: self.build.is_packaged,
            platform: "darwin".to_owned(),
            resources_path: self.build.resources_path.clone(),
        }
    }
}

#[async_trait]
impl GuestDriverExecutableProvider for VendoredGuestDriver {
    async fn resolve(&self, cancel: Option<CancelToken>) -> Result<String, String> {
        let token = CancellationToken::new();
        if let Some(cancel) = &cancel {
            if cancel.is_cancelled() {
                token.cancel();
            } else {
                let token = token.clone();
                let cancel = cancel.clone();
                tokio::spawn(async move {
                    cancel.cancelled().await;
                    token.cancel();
                });
            }
        }
        aiden_computer_use::binary::resolve_vendored_cua_driver_executable(&self.path_options(), Some(token))
            .await
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|error| error.message)
    }
}

type LogLine = Arc<dyn Fn(&str) + Send + Sync>;

struct DesktopRfbScreenFactory {
    encoder: Arc<dyn BotComputerImageEncoder>,
    recordings_dir: Option<PathBuf>,
    log: Option<LogLine>,
}

#[async_trait]
impl BotComputerScreenFactory for DesktopRfbScreenFactory {
    async fn open(
        &self,
        connection: &BotComputerConnection,
        cancel: CancelToken,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        let connector = LoopbackRfbConnector {
            connection: connection.clone(),
            recordings_dir: self.recordings_dir.clone(),
            now_ms: None,
            log: self.log.clone(),
        };
        RfbScreen::connect(Arc::new(connector), Arc::clone(&self.encoder), Duration::from_secs(15), Some(cancel))
            .await
            .map(|screen| screen as Arc<dyn BotComputerScreen>)
            .map_err(|message| {
                BotComputerError::new(aiden_bot_computers::types::BotComputerErrorCode::StartFailed, message)
            })
    }
}

/// Normalize a Bot sign-in origin using `aiden-browser`'s shared policy.
pub fn normalize_bot_sign_in_origin(url: &str) -> Option<String> {
    aiden_browser::policies::normalize_sign_in_origin(url).ok()
}

/// Build the Bot credential-boundary field-detection expression from `aiden-browser`.
pub fn bot_credential_boundary_script(selector: &str) -> String {
    aiden_browser::credential_boundary::browser_boundary_selectors_expression(selector)
}

#[derive(Default)]
struct HostHooks {
    on_setup_ready: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    on_removed: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// Quit's whole budget for Bot computers (`shutdownBotComputers(4_000)` in `main/index.ts`).
const SHUTDOWN_BUDGET: Duration = Duration::from_millis(4_000);
/// `VIEWER_CLOSE_BUDGET_MS`: a viewer that won't close can't hold up the stops.
const VIEWER_CLOSE_BUDGET: Duration = Duration::from_millis(500);
/// How long the first Settings render waits for the status before showing "Checking…".
const FIRST_STATUS_WAIT: Duration = Duration::from_millis(250);
/// How long a press waits to show its result; the work itself goes on in the background.
const PRESS_WAIT: Duration = Duration::from_millis(500);
/// A status older than this is read again in the background when the page is drawn.
const STATUS_STALE: Duration = Duration::from_secs(30);
const QUITTING: &str = "Aiden is quitting.";

type StatusResult = Result<BotComputersStatus, String>;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[allow(
    clippy::disallowed_methods,
    reason = "a status's age and quit's deadline are real time, never shown or persisted"
)]
fn monotonic_now() -> Instant {
    Instant::now()
}

fn log_line(message: &str) {
    eprintln!("bot-computers: {message}");
}

#[derive(Default)]
struct FeedState {
    cached: Option<(Instant, StatusResult)>,
    /// Reads asked for and the newest one answered: a caller that needs a status taken after its
    /// own change waits for its number.
    requested: u64,
    answered: u64,
    first_wait_spent: bool,
}

/// The last status read, kept current off the UI thread: the page draws what is here and never
/// waits for the disk walk behind `host.status()`.
#[derive(Default)]
struct StatusFeed {
    state: Mutex<FeedState>,
    updated: Condvar,
    refresh: tokio::sync::Notify,
}

impl StatusFeed {
    fn request(&self) -> u64 {
        let ticket = {
            let mut state = locked(&self.state);
            state.requested += 1;
            state.requested
        };
        self.refresh.notify_one();
        ticket
    }

    fn wait(&self, timeout: Duration, done: impl Fn(&FeedState) -> bool) {
        let state = locked(&self.state);
        drop(self.updated.wait_timeout_while(state, timeout, |state| !done(state)));
    }
}

/// The event loop's waker and whether something changed since the last `poll`.
#[derive(Default)]
struct UiSignal {
    wake: Mutex<crate::app::WakeSlot>,
    changed: AtomicBool,
}

impl UiSignal {
    fn raise(&self) {
        self.changed.store(true, Ordering::SeqCst);
        let wake = locked(&self.wake).clone();
        wake.wake();
    }
}

/// Connection status for the base-computer live screen pixel stream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum BaseScreenStreamStatus {
    #[default]
    Connecting,
    Live,
    Disconnected(String),
}

struct BaseScreenFrameState {
    pixels: rune::Pixels,
    device_id: Option<String>,
    frame_size: Option<(u32, u32)>,
    frame_count: u64,
    status: BaseScreenStreamStatus,
    reader_cancel: Option<CancelToken>,
    reader_task: Option<tokio::task::JoinHandle<()>>,
}

impl Default for BaseScreenFrameState {
    fn default() -> Self {
        Self {
            pixels: rune::Pixels::new(),
            device_id: None,
            frame_size: None,
            frame_count: 0,
            status: BaseScreenStreamStatus::Connecting,
            reader_cancel: None,
            reader_task: None,
        }
    }
}

impl BaseScreenFrameState {
    fn stop_reader(&mut self) {
        if let Some(cancel) = self.reader_cancel.take() {
            cancel.cancel();
        }
        if let Some(task) = self.reader_task.take() {
            task.abort();
        }
    }

    fn reset(&mut self) {
        self.stop_reader();
        self.pixels = rune::Pixels::new();
        self.device_id = None;
        self.frame_size = None;
        self.frame_count = 0;
        self.status = BaseScreenStreamStatus::Connecting;
    }

    fn update_rgba(&mut self, device_id: &str, width: u32, height: u32, rgba: Vec<u8>) {
        self.pixels.set(width, height, rgba);
        self.device_id = Some(device_id.to_owned());
        self.frame_size = Some((width, height));
        self.frame_count = self.frame_count.saturating_add(1);
        self.status = BaseScreenStreamStatus::Live;
    }
}

/// Extract the next complete JPEG frame (`0xFF 0xD8` .. `0xFF 0xD9`) from an MJPEG byte buffer.
fn take_next_jpeg_frame(buffer: &mut Vec<u8>) -> Option<Vec<u8>> {
    let start = buffer.windows(2).position(|w| w == [0xFF, 0xD8])?;
    if start > 0 {
        buffer.drain(..start);
    }
    let end_rel = buffer[2..].windows(2).position(|w| w == [0xFF, 0xD9])?;
    let end = 2 + end_rel + 2;
    Some(buffer.drain(..end).collect())
}

async fn stream_base_screen_mjpeg(
    grant: BotComputerViewerGrant,
    frames: Arc<Mutex<BaseScreenFrameState>>,
    signal: Arc<UiSignal>,
    cancel: CancelToken,
) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let authority = grant
        .grant
        .origin
        .strip_prefix("http://")
        .or_else(|| grant.grant.origin.strip_prefix("https://"))
        .unwrap_or(&grant.grant.origin)
        .trim_end_matches('/')
        .to_owned();
    let device_id = grant.device_id.clone();
    let mut stream = match tokio::select! {
        () = cancel.cancelled() => return,
        res = tokio::net::TcpStream::connect(&authority) => res,
    } {
        Ok(stream) => stream,
        Err(error) => {
            locked(&frames).status = BaseScreenStreamStatus::Disconnected(error.to_string());
            signal.raise();
            return;
        }
    };
    let req = format!(
        "GET /vendor/serve-sim/helper/{}/stream.mjpeg?host={}&t={} HTTP/1.1\r\nHost: {authority}\r\nOrigin: file://\r\nConnection: close\r\n\r\n",
        grant.device_id, grant.host_id, grant.grant.token,
    );
    if let Err(error) = stream.write_all(req.as_bytes()).await {
        if !cancel.is_cancelled() {
            locked(&frames).status = BaseScreenStreamStatus::Disconnected(error.to_string());
            signal.raise();
        }
        return;
    }
    let mut buf = Vec::with_capacity(64 * 1024);
    let mut chunk = [0u8; 16 * 1024];
    let mut headers_done = false;
    loop {
        let read = tokio::select! {
            () = cancel.cancelled() => return,
            res = stream.read(&mut chunk) => res,
        };
        let n = match read {
            Ok(0) => {
                if !cancel.is_cancelled() {
                    locked(&frames).status =
                        BaseScreenStreamStatus::Disconnected("The screen stream ended.".to_owned());
                    signal.raise();
                }
                return;
            }
            Ok(n) => n,
            Err(error) => {
                if !cancel.is_cancelled() {
                    locked(&frames).status = BaseScreenStreamStatus::Disconnected(error.to_string());
                    signal.raise();
                }
                return;
            }
        };
        buf.extend_from_slice(&chunk[..n]);
        if !headers_done {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let header = String::from_utf8_lossy(&buf[..pos]);
                if !header.starts_with("HTTP/1.1 200") && !header.starts_with("HTTP/1.0 200") {
                    let status_line = header.lines().next().unwrap_or("HTTP error").to_owned();
                    locked(&frames).status = BaseScreenStreamStatus::Disconnected(status_line);
                    signal.raise();
                    return;
                }
                buf.drain(..pos + 4);
                headers_done = true;
            } else if buf.len() > 16 * 1024 {
                locked(&frames).status = BaseScreenStreamStatus::Disconnected("Malformed stream header.".to_owned());
                signal.raise();
                return;
            } else {
                continue;
            }
        }
        while let Some(jpeg) = take_next_jpeg_frame(&mut buf) {
            if let Ok(decoded) = image::load_from_memory(&jpeg) {
                let rgba = decoded.to_rgba8();
                locked(&frames).update_rgba(&device_id, rgba.width(), rgba.height(), rgba.into_raw());
                signal.raise();
            }
        }
        // Prevent unbounded growth if a non-JPEG heartbeat arrives without a delimiter.
        if buf.len() > 8 * 1024 * 1024 {
            buf.clear();
        }
    }
}

/// What main answered when Settings asked for the base computer's screen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum BaseScreenLoan {
    #[default]
    Idle,
    Asking,
    Lent {
        host_id: String,
        device_id: String,
    },
    Refused(String),
}

/// The service's own runtime. It keeps running between calls: idle stops, the viewer proxy and
/// setup all make progress while the window does something else.
enum RuntimeSlot {
    NotStarted,
    Running(tokio::runtime::Runtime),
    Closed,
}

/// Desktop-owned Bot computers coordinator wired into `AppServices` and Settings → Bot computers.
///
/// Every method is safe to call on the UI thread: a long step (Set up, Update base, element
/// control) is started and reported through the status. Only Remove everything waits for its end.
pub struct DesktopBotComputers {
    data_dir: PathBuf,
    supported: RwLock<bool>,
    host: RwLock<BotComputerHostService>,
    pub control: BotComputerControlRegistry,
    activity: BotComputerActivity,
    pub sessions: RwLock<BotComputerSessionsRegistry>,
    viewer: RwLock<Arc<BotComputerViewer>>,
    feed: RwLock<Arc<StatusFeed>>,
    /// Keeps `feed` current for the installed host; replaced with it.
    watcher: Mutex<Option<tokio::task::JoinHandle<()>>>,
    signal: Arc<UiSignal>,
    /// The base computer's screen, as last lent to Settings.
    base_screen: Arc<Mutex<BaseScreenLoan>>,
    /// Live RFB/MJPEG decoded pixel buffer for the base computer's screen.
    base_screen_frames: Arc<Mutex<BaseScreenFrameState>>,
    runtime: Mutex<RuntimeSlot>,
    key_store: Arc<OnceLock<Arc<KeyStore>>>,
    hooks: Arc<HostHooks>,
}

fn production_dependencies(
    data_dir: &Path,
    support: HostSupport,
    control: BotComputerControlRegistry,
    activity: BotComputerActivity,
    hooks: &Arc<HostHooks>,
    key_store: Arc<OnceLock<Arc<KeyStore>>>,
) -> BotComputerHostDependencies {
    let user_data = data_dir.parent().unwrap_or(data_dir).to_path_buf();
    let build = crate::computer_use::ComputerUseBuild::current(Platform::MacOs);
    let driver = Arc::new(VendoredGuestDriver { build });
    let notice_driver = Arc::clone(&driver);
    let hooks_ready = Arc::clone(hooks);
    let hooks_removed = Arc::clone(hooks);
    let mut deps = BotComputerHostDependencies::new(data_dir.to_path_buf());
    deps.lume_resolver = Arc::new(SystemLumeResolver::current());
    deps.lume_runner = Arc::new(SystemLumeRunner);
    deps.support = Arc::new(move || support);
    deps.secrets = Arc::new(ProviderKeyStoreSecrets { user_data: user_data.clone(), shared: key_store });
    deps.bot_computer_dir = Arc::new(DesktopBotDirProvider { user_data });
    deps.resources = Arc::new(SystemResourceProbe);
    deps.run_process = Arc::new(SystemProcessRunner);
    deps.vnc_exposed = Arc::new(SystemVncExposureProbe);
    deps.control = Some(control);
    deps.activity = Some(activity);
    deps.guest_driver_executable = Some(driver);
    deps.guest_driver_notice = Some(Arc::new(move || {
        Some(
            aiden_computer_use::binary::vendored_cua_driver_notice_path(&notice_driver.path_options())
                .to_string_lossy()
                .into_owned(),
        )
    }));
    deps.guest_driver_host = Arc::new(SshGuestDriverHostFactory);
    deps.on_setup_ready = Some(Arc::new(move || {
        if let Some(callback) = locked(&hooks_ready.on_setup_ready).clone() {
            callback();
        }
    }));
    deps.on_removed = Some(Arc::new(move || {
        if let Some(callback) = locked(&hooks_removed.on_removed).clone() {
            callback();
        }
    }));
    deps.log = Some(Arc::new(log_line));
    // `process.env` in TS; the child environments allow only the locale, temp and user names.
    deps.env = aiden_core::EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    deps
}

fn build_sessions(
    host: BotComputerHostService,
    control: BotComputerControlRegistry,
    activity: BotComputerActivity,
) -> BotComputerSessionsRegistry {
    let bot_name: Arc<dyn Fn(&str) -> String + Send + Sync> = Arc::new(|_| "The Bot".to_owned());
    BotComputerSessionsRegistry::new(Arc::new(host), control, Some(activity), Some(bot_name))
}

fn build_viewer(
    host: BotComputerHostService,
    sessions: BotComputerSessionsRegistry,
    control: BotComputerControlRegistry,
    data_dir: &Path,
) -> Arc<BotComputerViewer> {
    let log: Option<LogLine> = Some(Arc::new(log_line));
    let recordings_dir = if aiden_core::EnvSnapshot::capture(["AIDEN_BOT_COMPUTERS_RECORD_RFB"])
        .flag("AIDEN_BOT_COMPUTERS_RECORD_RFB")
    {
        Some(data_dir.join("rfb-recordings"))
    } else {
        None
    };
    let screen_factory: Arc<dyn BotComputerScreenFactory> =
        Arc::new(DesktopRfbScreenFactory { encoder: Arc::new(DefaultImageEncoder), recordings_dir, log: log.clone() });
    sessions.set_screen_factory(Arc::clone(&screen_factory));
    Arc::new(BotComputerViewer::new(BotComputerViewerDependencies {
        host: Arc::new(host),
        sessions: Arc::new(sessions),
        control: Arc::new(control),
        base_screen: Some(screen_factory),
        bot_name: None,
        allowed_origins: vec!["file://".to_owned()],
        log,
    }))
}

impl DesktopBotComputers {
    /// Construct the desktop Bot computers service for `data_dir`.
    /// NEVER spawns a VM or starts any download on creation. A Mac that never set Bot computers up
    /// starts no thread either; one that did gets TS's startup check (`reconcileBotComputers`),
    /// which only stops VMs an earlier launch left running and marks interrupted ones for Reset.
    ///
    /// `supported` is the app's macOS flag; like `hostPlatformCapabilities().botComputers` it is
    /// narrowed to Apple silicon, and `hostSupport()`'s macOS-version check decides whether Set up
    /// is offered or the page says why not.
    pub fn new(data_dir: PathBuf, supported: bool) -> Self {
        let support = desktop_support(supported);
        let supported = support.ok;
        let control = BotComputerControlRegistry::new();
        let activity = BotComputerActivity::new();
        let hooks = Arc::new(HostHooks::default());
        let key_store = Arc::default();
        let deps = production_dependencies(
            &data_dir,
            support,
            control.clone(),
            activity.clone(),
            &hooks,
            Arc::clone(&key_store),
        );
        #[allow(clippy::expect_used, reason = "fails only for a malformed restore-image pin, which is compiled in")]
        let host = BotComputerHostService::from_deps(deps).expect("production Bot computers host");
        // Only macOS guests can be built here, and Aiden has replaced those with Linux ones.
        // Remove this once the Linux lane runs (docs/electron-cutover.md, Bot computers).
        host.turn_off_set_up();
        let sessions = build_sessions(host.clone(), control.clone(), activity.clone());
        let viewer = build_viewer(host.clone(), sessions.clone(), control.clone(), &data_dir);
        let service = Self {
            data_dir,
            supported: RwLock::new(supported),
            host: RwLock::new(host),
            control,
            activity,
            sessions: RwLock::new(sessions),
            viewer: RwLock::new(viewer),
            feed: RwLock::new(Arc::default()),
            watcher: Mutex::new(None),
            signal: Arc::default(),
            base_screen: Arc::default(),
            base_screen_frames: Arc::default(),
            runtime: Mutex::new(RuntimeSlot::NotStarted),
            key_store,
            hooks,
        };
        service.follow(&service.host());
        if supported && service.data_dir.join("vms").exists() {
            service.reconcile();
        }
        service
    }

    /// Lets a status change wake the event loop; `poll` then reports it.
    pub fn set_wake(&self, wake: crate::app::WakeSlot) {
        *locked(&self.signal.wake) = wake;
    }

    /// Saves the base computer's password through the app's own key store, so its writes and the
    /// Providers page's never overlap. Only the first call before any use counts.
    pub fn share_key_store(&self, store: Arc<KeyStore>) {
        if self.key_store.set(store).is_err() {
            log_line("The key store was already in use.");
        }
    }

    /// Whether the status changed since the last call (the app redraws when it did).
    pub fn poll(&self) -> bool {
        self.signal.changed.swap(false, Ordering::SeqCst)
    }

    fn reconcile(&self) {
        let host = self.host();
        if let Some(handle) = self.handle() {
            handle.spawn(async move {
                if let Err(error) = host.reconcile().await {
                    log_line(&format!("Bot computer startup check did not finish. {}", error.message));
                }
            });
        }
    }

    /// Gives `host` a fresh status feed that every change of it refreshes.
    fn follow(&self, host: &BotComputerHostService) {
        let feed = Arc::new(StatusFeed::default());
        let changed = Arc::clone(&feed);
        // The listener lives as long as its host.
        let _unsubscribe = host.on_change(Arc::new(move |_| {
            changed.request();
        }));
        if let Ok(mut guard) = self.feed.write() {
            *guard = feed;
        }
        if let Some(watcher) = locked(&self.watcher).take() {
            watcher.abort();
        }
    }

    fn feed(&self) -> Arc<StatusFeed> {
        Arc::clone(&self.feed.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Starts the feed's reader once.
    fn watch(&self) {
        let Some(handle) = self.handle() else { return };
        let mut watcher = locked(&self.watcher);
        if watcher.is_some() {
            return;
        }
        let (feed, host, signal) = (self.feed(), self.host(), Arc::clone(&self.signal));
        *watcher = Some(handle.spawn(async move {
            loop {
                feed.refresh.notified().await;
                let ticket = locked(&feed.state).requested;
                let status = host.status().await.map_err(|error| error.message);
                let changed = {
                    let mut state = locked(&feed.state);
                    let changed = state.cached.as_ref().is_none_or(|(_, last)| *last != status);
                    state.cached = Some((monotonic_now(), status));
                    state.answered = ticket;
                    changed
                };
                feed.updated.notify_all();
                if changed {
                    signal.raise();
                }
            }
        }));
    }

    /// Reads the status again and waits a moment for it, so the next draw shows this press.
    fn refresh_now(&self) {
        self.watch();
        let feed = self.feed();
        let ticket = feed.request();
        feed.wait(PRESS_WAIT, |state| state.answered >= ticket);
    }

    /// Replace the host, sessions and viewer with an explicit dependency set (tests / e2e).
    /// Keeps this coordinator's control and activity registries so every layer shares them.
    pub fn install_dependencies(&self, supported: bool, mut deps: BotComputerHostDependencies) {
        let ok = supported && (deps.support)().ok;
        deps.control = Some(self.control.clone());
        deps.activity = Some(self.activity.clone());
        let hooks_ready = Arc::clone(&self.hooks);
        if deps.on_setup_ready.is_none() {
            deps.on_setup_ready = Some(Arc::new(move || {
                if let Some(callback) = locked(&hooks_ready.on_setup_ready).clone() {
                    callback();
                }
            }));
        }
        let hooks_removed = Arc::clone(&self.hooks);
        if deps.on_removed.is_none() {
            deps.on_removed = Some(Arc::new(move || {
                if let Some(callback) = locked(&hooks_removed.on_removed).clone() {
                    callback();
                }
            }));
        }
        #[allow(clippy::expect_used, reason = "fails only for a malformed restore-image pin, which is compiled in")]
        let host = BotComputerHostService::from_deps(deps).expect("Bot computers host");
        if let Ok(mut guard) = self.supported.write() {
            *guard = ok;
        }
        self.wire(host);
    }

    fn wire(&self, host: BotComputerHostService) {
        let sessions = build_sessions(host.clone(), self.control.clone(), self.activity.clone());
        let viewer = build_viewer(host.clone(), sessions.clone(), self.control.clone(), &self.data_dir);
        if let Ok(mut guard) = self.host.write() {
            *guard = host.clone();
        }
        if let Ok(mut guard) = self.sessions.write() {
            *guard = sessions;
        }
        if let Ok(mut guard) = self.viewer.write() {
            *guard = viewer;
        }
        self.follow(&host);
    }

    /// What a ready base and Remove everything tell the Bot runtime (`onSetupReady`/`onRemoved`).
    pub fn set_hooks(
        &self,
        on_setup_ready: Option<Arc<dyn Fn() + Send + Sync>>,
        on_removed: Option<Arc<dyn Fn() + Send + Sync>>,
    ) {
        *locked(&self.hooks.on_setup_ready) = on_setup_ready;
        *locked(&self.hooks.on_removed) = on_removed;
    }

    pub fn host(&self) -> BotComputerHostService {
        self.host.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn viewer(&self) -> Arc<BotComputerViewer> {
        Arc::clone(&self.viewer.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn supported(&self) -> bool {
        self.supported.read().map(|g| *g).unwrap_or(false)
    }

    /// The service's runtime, started on first use; `None` once the app is quitting.
    pub fn handle(&self) -> Option<tokio::runtime::Handle> {
        let mut slot = locked(&self.runtime);
        if matches!(*slot, RuntimeSlot::NotStarted) {
            match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("bot-computers")
                .enable_all()
                .build()
            {
                Ok(runtime) => *slot = RuntimeSlot::Running(runtime),
                Err(error) => log_line(&format!("The Bot computers runtime did not start. {error}")),
            }
        }
        match &*slot {
            RuntimeSlot::Running(runtime) => Some(runtime.handle().clone()),
            RuntimeSlot::NotStarted | RuntimeSlot::Closed => None,
        }
    }

    /// Runs `work` on the service's runtime and waits for it. The work keeps its own thread, so
    /// this is safe from the UI thread and from another runtime's worker.
    fn run<T, F>(&self, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, BotComputerError>> + Send + 'static,
    {
        let handle = self.handle().ok_or_else(|| QUITTING.to_owned())?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        handle.spawn(async move {
            // A caller that went away has no use for the result.
            drop(tx.send(work.await));
        });
        rx.recv().map_err(|_| QUITTING.to_owned())?.map_err(|error| error.message)
    }

    /// Starts a setup step and returns once the status shows it (`botComputers:setUp` answers the
    /// same way). How it ends is the status's to say, as in TS; a failure is also logged.
    fn start<F>(&self, what: &'static str, work: F) -> Result<(), String>
    where
        F: Future<Output = Result<(), BotComputerError>> + Send + 'static,
    {
        let handle = self.handle().ok_or_else(|| QUITTING.to_owned())?;
        self.watch();
        let feed = self.feed();
        let ended = Arc::new(AtomicBool::new(false));
        let (task_feed, task_ended) = (Arc::clone(&feed), Arc::clone(&ended));
        handle.spawn(async move {
            if let Err(error) = work.await {
                log_line(&format!("{what} did not finish. {}", error.message));
            }
            {
                let _state = locked(&task_feed.state);
                task_ended.store(true, Ordering::SeqCst);
            }
            task_feed.updated.notify_all();
        });
        feed.wait(PRESS_WAIT, |state| {
            ended.load(Ordering::SeqCst)
                || matches!(&state.cached, Some((_, Ok(status))) if bot_computer_setup_busy(&status.setup))
        });
        if ended.load(Ordering::SeqCst) {
            self.refresh_now();
        }
        Ok(())
    }

    /// The current status (store-only; never starts a VM or downloads an image). `None` while the
    /// first read is still running, and without the capability.
    pub fn status_snapshot(&self) -> Option<StatusResult> {
        if !self.supported() {
            return None;
        }
        self.watch();
        let feed = self.feed();
        let (missing, stale) = {
            let mut state = locked(&feed.state);
            let missing = state.cached.is_none() && !std::mem::replace(&mut state.first_wait_spent, true);
            (missing, state.cached.as_ref().is_some_and(|(at, _)| at.elapsed() >= STATUS_STALE))
        };
        if missing || stale {
            feed.request();
        }
        if missing {
            feed.wait(FIRST_STATUS_WAIT, |state| state.cached.is_some());
        }
        locked(&feed.state).cached.as_ref().map(|(_, status)| status.clone())
    }

    /// Starts setup: the pinned download, then the base computer. Returns at once.
    pub fn set_up(&self) -> Result<(), String> {
        let host = self.host();
        self.start("Setting up Bot computers", async move { host.set_up().await })
    }

    pub fn cancel_set_up(&self) -> Result<(), String> {
        let handle = self.handle().ok_or_else(|| QUITTING.to_owned())?;
        let _context = handle.enter();
        self.host().cancel_set_up();
        self.refresh_now();
        Ok(())
    }

    /// Starts building the newer pinned base. Returns at once.
    pub fn update_base(&self) -> Result<(), String> {
        let host = self.host();
        self.start("Updating the base computer", async move { host.update_base().await })
    }

    /// Starts adding element control to the base. Returns at once.
    pub fn set_up_element_control(&self) -> Result<(), String> {
        let host = self.host();
        self.start("Setting up element control", async move { host.set_up_element_control().await })
    }

    pub fn check_permissions(&self) -> Result<(), String> {
        let handle = self.handle().ok_or_else(|| QUITTING.to_owned())?;
        let _context = handle.enter();
        self.host().check_permissions();
        Ok(())
    }

    pub fn skip_permissions(&self) -> Result<(), String> {
        let handle = self.handle().ok_or_else(|| QUITTING.to_owned())?;
        let _context = handle.enter();
        self.host().skip_permissions();
        self.refresh_now();
        Ok(())
    }

    pub fn update_settings(&self, patch: BotComputersSettingsPatch) -> Result<(), String> {
        let host = self.host();
        let saved = self.run(async move { host.update_settings(patch).await }).map(|_| ());
        self.refresh_now();
        saved
    }

    /// Stops and deletes every VM, the base and the download. Waits for the end, because the page
    /// says "removed" when this returns.
    pub fn remove_everything(&self) -> Result<(), String> {
        let host = self.host();
        let removed = self.run(async move { host.remove_everything().await });
        self.refresh_now();
        removed
    }

    /// Lend the Computer tab a device stream grant; `start` boots a stopped computer as a viewer.
    /// Waits for the boot: call it off the UI thread.
    pub fn viewer_grant(&self, bot_id: &str, start: bool) -> Result<BotComputerViewerGrant, String> {
        let (viewer, bot_id) = (self.viewer(), bot_id.to_owned());
        self.run(async move { viewer.grant(&bot_id, start, None).await })
    }

    /// Whether main lends Settings the base computer's screen while setup waits for the person's
    /// grants. The first call asks once, off the UI thread; the event loop wakes with the answer.
    pub fn base_screen(&self) -> BaseScreenLoan {
        let mut loan = locked(&self.base_screen);
        if *loan == BaseScreenLoan::Idle {
            let Some(handle) = self.handle() else { return BaseScreenLoan::Refused(QUITTING.to_owned()) };
            *loan = BaseScreenLoan::Asking;
            let (viewer, slot, frames, signal) = (
                self.viewer(),
                Arc::clone(&self.base_screen),
                Arc::clone(&self.base_screen_frames),
                Arc::clone(&self.signal),
            );
            let reader_handle = handle.clone();
            handle.spawn(async move {
                let grant_res = viewer.grant_base().await;
                let (answer, granted) = match grant_res {
                    Ok(grant) => (
                        BaseScreenLoan::Lent { host_id: grant.host_id.clone(), device_id: grant.device_id.clone() },
                        Some(grant),
                    ),
                    Err(error) => (BaseScreenLoan::Refused(error.message), None),
                };
                let accepted = {
                    let mut loan = locked(&slot);
                    // Setup moved on while this was asked.
                    if *loan == BaseScreenLoan::Asking {
                        *loan = answer;
                        true
                    } else {
                        false
                    }
                };
                if accepted && let Some(grant) = granted {
                    let cancel = CancelToken::new();
                    let task_frames = Arc::clone(&frames);
                    let task_signal = Arc::clone(&signal);
                    let task_cancel = cancel.clone();
                    let task = reader_handle.spawn(async move {
                        stream_base_screen_mjpeg(grant, task_frames, task_signal, task_cancel).await;
                    });
                    let mut state = locked(&frames);
                    state.stop_reader();
                    state.status = BaseScreenStreamStatus::Connecting;
                    state.reader_cancel = Some(cancel);
                    state.reader_task = Some(task);
                }
                signal.raise();
            });
        }
        loan.clone()
    }

    /// Forgets the last answer, so the next [`Self::base_screen`] asks again.
    pub fn forget_base_screen(&self) {
        *locked(&self.base_screen) = BaseScreenLoan::Idle;
        locked(&self.base_screen_frames).reset();
    }

    /// Feed a decoded RGBA frame into the base-computer screen buffer and wake the UI.
    pub fn push_base_screen_frame(&self, device_id: &str, width: u32, height: u32, rgba: Vec<u8>) {
        locked(&self.base_screen_frames).update_rgba(device_id, width, height, rgba);
        self.signal.raise();
    }

    /// Decode an encoded image frame (JPEG/PNG) into the base-computer screen buffer and wake the UI.
    pub fn push_base_screen_jpeg(&self, device_id: &str, encoded: &[u8]) -> Result<(), String> {
        let decoded = image::load_from_memory(encoded).map_err(|e| e.to_string())?;
        let rgba = decoded.to_rgba8();
        self.push_base_screen_frame(device_id, rgba.width(), rgba.height(), rgba.into_raw());
        Ok(())
    }

    /// Mark the base-computer screen stream as disconnected with a human-readable reason.
    pub fn set_base_screen_disconnected(&self, reason: impl Into<String>) {
        locked(&self.base_screen_frames).status = BaseScreenStreamStatus::Disconnected(reason.into());
        self.signal.raise();
    }

    /// Current decoded pixel dimensions of the base-computer screen, if a live frame has arrived.
    pub fn base_screen_frame_size(&self) -> Option<(u32, u32)> {
        locked(&self.base_screen_frames).frame_size
    }

    pub fn viewer_proxy_origin(&self) -> Option<String> {
        self.viewer().proxy_origin()
    }

    pub fn mint_viewer_proxy_grant(&self) -> Option<aiden_bot_computers::shared::DeviceStreamGrant> {
        self.viewer().mint_proxy_grant()
    }

    fn sessions_snapshot(&self) -> BotComputerSessionsRegistry {
        self.sessions.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The real host, screens and control registry a Bot turn's computer tools run on.
    pub fn tool_services(&self) -> BotComputerToolServices {
        let host = Arc::new(DesktopComputerToolHost {
            host: Arc::new(self.host()),
            sessions: Arc::new(self.sessions_snapshot()),
        });
        BotComputerToolServices {
            host: Arc::clone(&host) as Arc<dyn BotComputerHostServices>,
            sessions: host,
            control: self.control.clone(),
        }
    }

    /// Build the Bot's `computer` tool backed by this desktop Bot computer host, control registry,
    /// and RFB sessions registry.
    pub fn computer_tool(
        &self,
        bot_id: &str,
        bot_name: &str,
        routine: bool,
    ) -> aiden_bot_computers::computer_tool::BotComputerTool {
        let host = Arc::new(DesktopComputerToolHost {
            host: Arc::new(self.host()),
            sessions: Arc::new(self.sessions_snapshot()),
        });
        let state = aiden_bot_computers::computer_tool::BotComputerToolState::new(&self.control);
        aiden_bot_computers::computer_tool::BotComputerTool::new(
            bot_id,
            bot_name,
            host,
            self.control.clone(),
            state,
            aiden_bot_computers::computer_tool::BotComputerToolTurn { routine, ..Default::default() },
            None,
        )
    }

    /// Build the Bot's `computer_shell` tool backed by this desktop Bot computer host and control
    /// registry.
    pub fn computer_shell_tool(
        &self,
        bot_id: &str,
        bot_name: &str,
        routine: bool,
    ) -> aiden_bot_computers::computer_shell_tool::BotComputerShellTool {
        let host = Arc::new(DesktopComputerToolHost {
            host: Arc::new(self.host()),
            sessions: Arc::new(self.sessions_snapshot()),
        });
        aiden_bot_computers::computer_shell_tool::BotComputerShellTool::new(
            bot_id,
            bot_name,
            host,
            self.control.clone(),
            aiden_bot_computers::computer_shell_tool::ShellTurnOptions {
                routine,
                unattended: None,
                give_back_budget: None,
                unattended_wait_ms: None,
            },
        )
    }

    /// Construct the IPC `BotComputerHandlers` over this desktop's real host, viewer, control
    /// registry, and sessions registry.
    pub fn handlers(
        &self,
        bot_exists: Arc<dyn aiden_bot_computers::handlers::BotExistsLookup>,
        broadcaster: Arc<dyn aiden_bot_computers::handlers::StatusBroadcaster>,
    ) -> aiden_bot_computers::handlers::BotComputerHandlers {
        aiden_bot_computers::handlers::BotComputerHandlers::new(
            Arc::new(self.host()),
            self.viewer(),
            self.control.clone(),
            Arc::new(self.sessions_snapshot()),
            bot_exists,
            broadcaster,
            100,
        )
    }

    /// Render the live base-computer viewer surface when setup has lent a base-screen grant.
    ///
    /// Draws decoded RFB/MJPEG pixels via [`rune::Pixels`] once frames arrive, or a clean
    /// loading/disconnected state while the stream connects or drops.
    pub fn base_screen_surface(
        &self,
        host_id: &str,
        device_id: &str,
        look: &aiden_feature_settings::Look,
    ) -> Option<Box<rune::El>> {
        let (pixels, frame_size, status) = {
            let state = locked(&self.base_screen_frames);
            (state.pixels.clone(), state.frame_size, state.status.clone())
        };
        let label = format!("Base computer screen ({host_id}/{device_id})");
        let surface = match (status, frame_size) {
            (BaseScreenStreamStatus::Live, Some((width, height))) => rune::col()
                .key("bot-computers-base-screen-live")
                .role("region")
                .label(label.clone())
                .w_full()
                .h(240.0)
                .radius(aiden_theme::generated::RADII.card)
                .fill(look.p.well)
                .child(
                    rune::el()
                        .key("bot-computers-base-screen-frame")
                        .role("img")
                        .label(format!("{label} ({width}×{height})"))
                        .w_full()
                        .h_full()
                        .pixels(&pixels),
                ),
            (BaseScreenStreamStatus::Disconnected(reason), _) => rune::col()
                .key("bot-computers-base-screen-live")
                .role("region")
                .label(label)
                .w_full()
                .h(240.0)
                .radius(aiden_theme::generated::RADII.card)
                .fill(look.p.well)
                .items_center()
                .justify_center()
                .gap(4.0)
                .child(rune::text("Base computer screen disconnected").font(look.t.small_strong).color(look.p.text))
                .child(rune::text(reason).font(look.t.mini).color(look.p.text3)),
            _ => {
                let origin = self.viewer_proxy_origin().unwrap_or_default();
                rune::col()
                    .key("bot-computers-base-screen-live")
                    .role("region")
                    .label(label)
                    .w_full()
                    .h(240.0)
                    .radius(aiden_theme::generated::RADII.card)
                    .fill(look.p.well)
                    .items_center()
                    .justify_center()
                    .gap(4.0)
                    .child(
                        rune::text("Connecting to base computer screen…").font(look.t.small_strong).color(look.p.text),
                    )
                    .child(
                        rune::text(if origin.is_empty() {
                            format!("Stream {device_id}")
                        } else {
                            format!("{origin} · {device_id}")
                        })
                        .font(look.t.mini)
                        .color(look.p.text3),
                    )
            }
        };
        Some(Box::new(surface))
    }

    /// Quit (`shutdownBotComputers`): ends what is still launching, closes the viewers, then stops
    /// every running computer, all within [`SHUTDOWN_BUDGET`]. Later calls do nothing.
    pub fn shutdown(&self) {
        locked(&self.base_screen_frames).stop_reader();
        let slot = std::mem::replace(&mut *locked(&self.runtime), RuntimeSlot::Closed);
        let RuntimeSlot::Running(runtime) = slot else { return };
        let began = monotonic_now();
        let (host, viewer) = (self.host(), self.viewer());
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        runtime.spawn(async move {
            host.begin_quit();
            if tokio::time::timeout(VIEWER_CLOSE_BUDGET, viewer.close()).await.is_err() {
                log_line("The viewer did not close in time.");
            }
            let left = SHUTDOWN_BUDGET.saturating_sub(began.elapsed());
            host.shutdown(u64::try_from(left.as_millis()).unwrap_or(0)).await;
            tx.send(()).ok();
        });
        // The stops are bounded above; the extra moment only covers a busy machine.
        if rx.recv_timeout(SHUTDOWN_BUDGET + VIEWER_CLOSE_BUDGET).is_err() {
            log_line("Bot computers did not stop in time.");
        }
        // Never wait here for a blocked read; the process is ending.
        runtime.shutdown_background();
    }
}

impl Drop for DesktopBotComputers {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct DesktopComputerToolHost {
    host: Arc<BotComputerHostService>,
    sessions: Arc<BotComputerSessionsRegistry>,
}

#[async_trait]
impl BotComputerHostServices for DesktopComputerToolHost {
    async fn computer(&self, bot_id: &str) -> BotResult<Option<aiden_bot_computers::shared::BotComputerStatus>> {
        Ok(self.host.computer(bot_id).await)
    }

    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: aiden_bot_computers::types::BotComputerStartReason,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.host.ensure_running_with_progress(bot_id, reason, cancel, on_progress).await
    }

    fn touch(&self, bot_id: &str) {
        self.host.touch(bot_id);
    }

    async fn run_guest_command(
        &self,
        bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
        cancel: CancelToken,
    ) -> Result<aiden_bot_computers::types::BotComputerGuestCommandResult, BotComputerError> {
        self.host.run_guest_command(bot_id, command, timeout_ms, max_output_bytes, Some(cancel)).await
    }

    async fn guest_driver(
        &self,
        bot_id: &str,
    ) -> BotResult<Option<Arc<dyn aiden_computer_use::driver::CuaDriverHostFactory>>> {
        Ok(self.host.guest_driver(bot_id).await)
    }
}

#[async_trait]
impl BotComputerSessionServices for DesktopComputerToolHost {
    async fn screen(
        &self,
        bot_id: &str,
        reason: aiden_bot_computers::types::BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, aiden_bot_computers::computer_tool::ScreenOpenError> {
        self.sessions
            .screen(bot_id, cancel, reason)
            .await
            .map_err(aiden_bot_computers::computer_tool::ScreenOpenError::Bot)
    }

    fn record_pointer(&self, bot_id: &str, pointer: aiden_bot_computers::types::BotComputerPointer) {
        self.sessions.record_pointer(bot_id, pointer);
    }

    fn set_activity(&self, bot_id: &str, text: Option<&str>) {
        self.sessions.set_activity(bot_id, text);
    }
}

#[async_trait]
impl aiden_bot_computers::computer_tool::ComputerToolHostPort for DesktopComputerToolHost {
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: aiden_bot_computers::types::BotComputerStartReason,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.host.ensure_running_with_progress(bot_id, reason, cancel, on_progress).await
    }

    async fn screen(
        &self,
        bot_id: &str,
        reason: aiden_bot_computers::types::BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, aiden_bot_computers::computer_tool::ScreenOpenError> {
        self.sessions
            .screen(bot_id, cancel, reason)
            .await
            .map_err(aiden_bot_computers::computer_tool::ScreenOpenError::Bot)
    }

    fn running_connection(&self, bot_id: &str) -> Option<BotComputerConnection> {
        self.host.running_connection(bot_id)
    }

    fn record_pointer(&self, bot_id: &str, pointer: aiden_bot_computers::types::BotComputerPointer) {
        self.sessions.record_pointer(bot_id, pointer);
    }

    fn touch(&self, bot_id: &str) {
        self.host.touch(bot_id);
    }

    fn set_activity(&self, bot_id: &str, text: Option<&str>) {
        self.sessions.set_activity(bot_id, text);
    }
}

#[async_trait]
impl aiden_bot_computers::computer_shell_tool::ShellHostPort for DesktopComputerToolHost {
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: aiden_bot_computers::types::BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.host.ensure_running(bot_id, reason, cancel).await
    }

    async fn run_guest_command(
        &self,
        bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
        cancel: CancelToken,
    ) -> Result<aiden_bot_computers::types::BotComputerGuestCommandResult, BotComputerError> {
        self.host.run_guest_command(bot_id, command, timeout_ms, max_output_bytes, Some(cancel)).await
    }

    fn touch(&self, bot_id: &str) {
        self.host.touch(bot_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_rune_test::Harness;

    fn test_look() -> aiden_feature_settings::Look {
        let scheme = aiden_theme::Scheme::Dark;
        aiden_feature_settings::Look {
            p: aiden_ui::Pal::fallback(scheme),
            t: aiden_ui::Type::at(14.0, 12.0),
            m: aiden_ui::Motion::new(true),
        }
    }

    #[test]
    fn base_screen_surface_renders_connecting_live_pixels_and_disconnected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let svc = Arc::new(DesktopBotComputers::new(dir.path().to_path_buf(), false));

        // Initial state: connecting (never the old static placeholder text).
        let h_connecting = Harness::mount(
            Arc::clone(&svc),
            |s, _| *s.base_screen_surface("bot-computer", "aiden-base", &test_look()).expect("surface"),
            (640.0, 320.0),
            true,
        );
        assert!(h_connecting.by_key("bot-computers-base-screen-live").is_some());
        assert!(h_connecting.by_key("bot-computers-base-screen-frame").is_none());
        assert!(h_connecting.by_label("Connecting to base computer screen…").is_some());
        assert!(h_connecting.by_label("Base computer live screen connected").is_none());

        // Feed a real encoded PNG/JPEG frame: switches to live pixel image rendering.
        let img = image::RgbaImage::from_pixel(32, 24, image::Rgba([40, 120, 220, 255]));
        let mut encoded = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut encoded), image::ImageFormat::Png)
            .expect("encode png");
        svc.push_base_screen_jpeg("aiden-base", &encoded).expect("push frame");
        assert_eq!(svc.base_screen_frame_size(), Some((32, 24)));

        let h_live = Harness::mount(
            Arc::clone(&svc),
            |s, _| *s.base_screen_surface("bot-computer", "aiden-base", &test_look()).expect("surface"),
            (640.0, 320.0),
            true,
        );
        assert!(h_live.by_key("bot-computers-base-screen-frame").is_some());
        assert!(h_live.by_role("img", "Base computer screen (bot-computer/aiden-base) (32×24)").is_some());
        assert!(h_live.by_label("Base computer live screen connected").is_none());

        // Disconnected state renders cleanly.
        svc.set_base_screen_disconnected("VNC connection closed");
        let h_disc = Harness::mount(
            Arc::clone(&svc),
            |s, _| *s.base_screen_surface("bot-computer", "aiden-base", &test_look()).expect("surface"),
            (640.0, 320.0),
            true,
        );
        assert!(h_disc.by_label("Base computer screen disconnected").is_some());
        assert!(h_disc.by_label("VNC connection closed").is_some());

        // Forgetting the screen clears frame dimensions and returns to connecting.
        svc.forget_base_screen();
        assert_eq!(svc.base_screen_frame_size(), None);
    }

    #[test]
    fn take_next_jpeg_frame_extracts_complete_frames_from_mjpeg_stream() {
        let mut buf =
            b"--frame\r\nContent-Type: image/jpeg\r\n\r\n\xFF\xD8\x01\x02\xFF\xD9\r\n--frame\r\n\xFF\xD8\x03".to_vec();
        let first = take_next_jpeg_frame(&mut buf).expect("first frame");
        assert_eq!(first, vec![0xFF, 0xD8, 0x01, 0x02, 0xFF, 0xD9]);
        assert!(take_next_jpeg_frame(&mut buf).is_none());
        buf.extend_from_slice(&[0x04, 0xFF, 0xD9]);
        let second = take_next_jpeg_frame(&mut buf).expect("second frame");
        assert_eq!(second, vec![0xFF, 0xD8, 0x03, 0x04, 0xFF, 0xD9]);
    }
}
