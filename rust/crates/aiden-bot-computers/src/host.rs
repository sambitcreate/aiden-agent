//! Bot computers host orchestrator (`main/services/bot-computers/host.ts`).
//!
//! Enforces Plan §10 (Linux VMs only in v0.5, manual-only setup/downloads) and AGENTS.md
//! Network/Privacy invariants:
//! - Listing/status/startup/onboarding NEVER starts a VM or downloads a restore image.
//! - A Bot computer starts ONLY for its call (`Tool`), a `Routine`, its Computer tab (`Viewer`),
//!   or the sign-in card.
//! - Set up and Update base start the base computer only.

use aiden_computer_use::driver::{CuaDriverHostFactory, CuaDriverHostLike, CuaDriverSessionLike};
use aiden_core::{Clock as _, SystemClock};
use async_trait::async_trait;
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::bounded_process::CancelToken;
use crate::control::BotComputerControlRegistry;
use crate::guest_driver::{
    GuestDriverBridgeCommand, GuestDriverBridgeProvider, GuestDriverHostFactory, SessionToolCallerAdapter,
    SshGuestDriverHostFactory, guest_driver_ssh_bridge,
};
use crate::guest_driver_install::{
    GuestDriverInstallContext, GuestDriverLocation, GuestDriverPermissions, GuestDriverPin,
    guest_driver_permissions_cancel, guest_driver_ready, guest_driver_restart_script, install_guest_driver,
    probe_guest_driver_cancel,
};
use crate::lume_binary::{SystemLumeVerifyDeps, resolve_lume_installation};
use crate::lume_cli::{LumeCommand, LumeInvocation, LumeRunResult, RunLumeOptions, lume_environment, run_lume};
use crate::lume_output::{
    LumeErrorKind, LumeVmInfo, LumeVmState, classify_lume_error, is_loopback_host, parse_lume_vm_info,
    parse_lume_vm_list,
};
use crate::provision::{
    BaseBuildDependencies, LumeSshOutput, ProvisionContext, ProvisionGuestDriver, ProvisionStepId, build_base_vm,
    generate_guest_password,
};
use crate::release::{
    BOT_COMPUTER_BASE_DISK_RESERVE_BYTES, BOT_COMPUTER_BASE_SIZE_BYTES, BOT_COMPUTER_VM_MEMORY_BYTES,
    host_macos_supports_bot_computers,
};
use crate::resources::{BotComputerResourceProbe, ResourceNeeds, allocated_bytes, require_resources};
use crate::restore_image_download::{
    DiskSpaceProbe, RestoreImageDownloader, RestoreImageDownloaderOptions, RestoreImageFetcher, RestoreImagePhase,
    RestoreImageProgress, RestoreImageSpec,
};
use crate::sessions::BotComputerActivity;
use crate::shared::{
    BotComputerBuildStep, BotComputerController, BotComputerGuestPermissions, BotComputerRunState,
    BotComputerSetupState, BotComputerStatus, BotComputerUnsupportedReason, BotComputersRequirements,
    BotComputersSettings, BotComputersSettingsPatch, BotComputersStatus,
};
use crate::ssh::{
    BOT_COMPUTER_GUEST_USER, GuestCommandOptions, GuestSshPaths, GuestSshTarget, ProcessRunner, SystemProcessRunner,
    ensure_key_pair, guest_ssh_environment, guest_ssh_paths, run_guest_command as run_ssh_command, write_known_host,
};
use crate::store::{BotComputerGuestDriverRecord, BotComputerRecord, BotComputersState, BotComputersStore};
use crate::types::{
    BOT_COMPUTER_GUEST_PASSWORD_SECRET, BOT_COMPUTER_SECRET_FAMILY, BotComputerConnection, BotComputerError,
    BotComputerErrorCode, BotComputerGuestCommandResult, BotComputerSshEndpoint, BotComputerStartReason,
    BotComputerStopReason, BotComputerTakeOverSource, BotComputerVncEndpoint,
};
use crate::vm_names::{BOT_COMPUTER_BASE_VM, BOT_COMPUTER_STAGING_BASE_VM, bot_computer_vm_name, is_aiden_vm_name};
use crate::vnc_exposure::vnc_reachable_beyond_loopback;

/// A computer used this recently is in use, not idle, even between actions.
const ACTIVE_USE_MS: u64 = 60_000;
const START_DISK_BYTES: u64 = 5 * 1024 * 1024 * 1024;
const VNC_PASSWORD_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
/// The line Lume's detached launch writes to its log when it fails: the VM isn't coming up.
static LUME_LOG_ERROR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^Error:").expect("lume log error regex"));
const LOG_TAIL_BYTES: u64 = 16_384;
const DISK_CACHE_MS: u64 = 30_000;
static GUEST_PASSWORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9]{16,128}$").expect("guest password regex"));

fn now_ms() -> u64 {
    SystemClock::default().now_ms().max(0) as u64
}

fn vnc_password() -> String {
    let mut out = String::with_capacity(32);
    while out.len() < 32 {
        let mut raw = [0u8; 64];
        // Like `randomBytes`, no randomness means no password, never a predictable one.
        getrandom::fill(&mut raw).expect("the system random source");
        let limit = (256 / VNC_PASSWORD_ALPHABET.len()) * VNC_PASSWORD_ALPHABET.len();
        for b in raw {
            if usize::from(b) < limit {
                out.push(VNC_PASSWORD_ALPHABET[usize::from(b) % VNC_PASSWORD_ALPHABET.len()] as char);
                if out.len() == 32 {
                    break;
                }
            }
        }
    }
    out
}

fn cancelled_start() -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::Cancelled, "Starting the computer was cancelled.")
}

fn setup_cancelled() -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::Cancelled, "Setting up Bot computers was cancelled.")
}

fn store_error(err: String) -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::LumeFailed, err)
}

fn failure_message(error: &BotComputerError) -> String {
    error.message.clone()
}

/// Cancellation of an idle-stop timer.
#[derive(Clone)]
pub struct ScheduleCancel(Arc<dyn Fn() + Send + Sync>);

impl ScheduleCancel {
    pub fn new(cancel: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self(cancel)
    }

    pub fn cancel(&self) {
        (self.0)();
    }
}

impl std::fmt::Debug for ScheduleCancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ScheduleCancel")
    }
}

/// Idle timer scheduler; `None` in [`BotComputerHostDependencies::new`] uses tokio timers.
pub type Scheduler = Arc<dyn Fn(Arc<dyn Fn() + Send + Sync>, u64) -> ScheduleCancel + Send + Sync>;

fn default_schedule(callback: Arc<dyn Fn() + Send + Sync>, ms: u64) -> ScheduleCancel {
    let handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        callback();
    });
    let abort = handle.abort_handle();
    ScheduleCancel(Arc::new(move || abort.abort()))
}

/// Host platform support (`hostSupport()` in `bot-computers-main.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostSupport {
    pub ok: bool,
    pub reason: Option<BotComputerUnsupportedReason>,
}

impl HostSupport {
    pub fn supported() -> Self {
        Self { ok: true, reason: None }
    }

    pub fn unsupported(reason: BotComputerUnsupportedReason) -> Self {
        Self { ok: false, reason: Some(reason) }
    }
}

/// Platform capabilities for Bot computers.
#[derive(Clone)]
pub struct HostPlatformInfo {
    pub supported: bool,
    pub unsupported_reason: Option<BotComputerUnsupportedReason>,
    pub data_dir: PathBuf,
    pub shared_dir_for_bot: Arc<dyn Fn(&str) -> PathBuf + Send + Sync>,
}

impl HostPlatformInfo {
    pub fn supported(data_dir: PathBuf) -> Self {
        let base = data_dir.clone();
        Self {
            supported: true,
            unsupported_reason: None,
            data_dir,
            shared_dir_for_bot: Arc::new(move |bot_id| base.join("shared").join(bot_id)),
        }
    }

    /// `hostSupport()` in `bot-computers-main.ts`: Bot computers run only where
    /// `hostPlatformCapabilities().botComputers` holds (an Apple-silicon Mac), and only on a
    /// macOS new enough for the pinned guest. Accepts Node's (`darwin`/`arm64`) and Rust's
    /// (`macos`/`aarch64`) names. A Linux or Intel host is `platform`-unsupported; "Linux VMs
    /// only" (plan §10) is about the guests, never about running VMs on a Linux host.
    pub fn from_host_os(platform: &str, arch: &str, os_version: Option<&str>, data_dir: PathBuf) -> Self {
        let darwin = matches!(platform, "darwin" | "macos");
        let apple_silicon = matches!(arch, "arm64" | "aarch64");
        let (supported, unsupported_reason) = if darwin && apple_silicon {
            if host_macos_supports_bot_computers(os_version) {
                (true, None)
            } else {
                (false, Some(BotComputerUnsupportedReason::HostOs))
            }
        } else {
            (false, Some(BotComputerUnsupportedReason::Platform))
        };
        let base = data_dir.clone();
        Self {
            supported,
            unsupported_reason,
            data_dir,
            shared_dir_for_bot: Arc::new(move |bot_id| base.join("shared").join(bot_id)),
        }
    }

    pub fn support(&self) -> HostSupport {
        if self.supported {
            HostSupport::supported()
        } else {
            HostSupport::unsupported(self.unsupported_reason.unwrap_or(BotComputerUnsupportedReason::Platform))
        }
    }
}

/// Lume resolution and runner seams (production: vendored Lume; tests: fake Lume).
#[async_trait]
pub trait LumeResolver: Send + Sync {
    async fn resolve(&self) -> Result<LumeInvocation, BotComputerError>;
}

#[async_trait]
pub trait LumeRunner: Send + Sync {
    async fn run(
        &self,
        invocation: &LumeInvocation,
        command: &LumeCommand,
        options: RunLumeOptions,
    ) -> Result<LumeRunResult, BotComputerError>;
}

/// Production runner: the bounded process runner of `lume-cli.ts`.
pub struct SystemLumeRunner;

#[async_trait]
impl LumeRunner for SystemLumeRunner {
    async fn run(
        &self,
        invocation: &LumeInvocation,
        command: &LumeCommand,
        options: RunLumeOptions,
    ) -> Result<LumeRunResult, BotComputerError> {
        run_lume(invocation, command, options).await
    }
}

/// Production resolver: verifies the vendored Lume bundle (`resolveLumeInstallation`).
pub struct SystemLumeResolver {
    pub platform: &'static str,
    pub arch: &'static str,
    pub is_packaged: bool,
    pub resources_path: PathBuf,
    pub app_path: PathBuf,
}

impl SystemLumeResolver {
    pub fn current() -> Self {
        let exe = std::env::current_exe().ok();
        let is_packaged =
            exe.as_deref().map(|path| path.to_string_lossy().contains(".app/Contents/MacOS")).unwrap_or(false);
        let resources_path = exe
            .as_deref()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .map(|contents| contents.join("Resources"))
            .unwrap_or_default();
        let app_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).map(Path::to_path_buf).unwrap_or_default();
        Self {
            platform: if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS },
            arch: if cfg!(target_arch = "aarch64") { "arm64" } else { std::env::consts::ARCH },
            is_packaged,
            resources_path,
            app_path,
        }
    }
}

#[async_trait]
impl LumeResolver for SystemLumeResolver {
    async fn resolve(&self) -> Result<LumeInvocation, BotComputerError> {
        let deps = SystemLumeVerifyDeps;
        let installation = resolve_lume_installation(crate::lume_binary::LumeInstallationOptions {
            platform: self.platform,
            arch: self.arch,
            is_packaged: self.is_packaged,
            resources_path: self.resources_path.clone(),
            app_path: self.app_path.clone(),
            cancel: None,
            deps: &deps,
        })
        .await?;
        Ok(installation.invocation)
    }
}

/// Secret storage seam (`BotComputerSecrets`: `secrets.getKeyStrict` / `setInternalKey` / `deleteKeyFamily`).
#[async_trait]
pub trait BotComputerSecrets: Send + Sync {
    async fn get(&self, name: &str) -> Result<Option<String>, String>;
    async fn set(&self, name: &str, value: &str) -> Result<(), String>;
    async fn delete_family(&self, prefix: &str) -> Result<(), String>;
}

/// In-memory secrets for tests and fakes.
#[derive(Default)]
pub struct MemoryBotComputerSecrets {
    map: Mutex<HashMap<String, String>>,
}

impl MemoryBotComputerSecrets {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.map.lock().unwrap().contains_key(name)
    }

    pub fn get_sync(&self, name: &str) -> Option<String> {
        self.map.lock().unwrap().get(name).cloned()
    }

    pub fn set_sync(&self, name: &str, value: &str) {
        self.map.lock().unwrap().insert(name.to_owned(), value.to_owned());
    }
}

#[async_trait]
impl BotComputerSecrets for MemoryBotComputerSecrets {
    async fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.map.lock().unwrap().get(name).cloned())
    }

    async fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.map.lock().unwrap().insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    async fn delete_family(&self, prefix: &str) -> Result<(), String> {
        self.map.lock().unwrap().retain(|key, _| key != prefix && !key.starts_with(&format!("{prefix}:")));
        Ok(())
    }
}

/// Rejects every secret access: a production host must be given the real key store.
pub struct UnconfiguredBotComputerSecrets;

#[async_trait]
impl BotComputerSecrets for UnconfiguredBotComputerSecrets {
    async fn get(&self, _name: &str) -> Result<Option<String>, String> {
        Err("Secret storage is not configured for Bot computers.".to_owned())
    }

    async fn set(&self, _name: &str, _value: &str) -> Result<(), String> {
        Err("Secret storage is not configured for Bot computers.".to_owned())
    }

    async fn delete_family(&self, _prefix: &str) -> Result<(), String> {
        Err("Secret storage is not configured for Bot computers.".to_owned())
    }
}

/// Resolves `<botHome>/Computer` (`botComputerDir` in `bot-computers-main.ts`).
#[async_trait]
pub trait BotComputerDirProvider: Send + Sync {
    async fn bot_computer_dir(&self, bot_id: &str) -> Result<PathBuf, String>;
}

/// Default folder layout for tests: `<root>/bots/<botId>/Computer`.
pub struct DefaultBotComputerDirProvider {
    pub root: PathBuf,
}

#[async_trait]
impl BotComputerDirProvider for DefaultBotComputerDirProvider {
    async fn bot_computer_dir(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(self.root.join("bots").join(bot_id).join("Computer"))
    }
}

/// Bot display name seam (`botName(botId)`).
#[async_trait]
pub trait BotNameProvider: Send + Sync {
    async fn bot_name(&self, bot_id: &str) -> Result<String, String>;
}

/// Whether a running VM's VNC port answers on another interface (`vncReachableBeyondLoopback`).
#[async_trait]
pub trait VncExposureProbe: Send + Sync {
    async fn exposed(&self, port: u16) -> bool;
}

/// Production probe: `vncReachableBeyondLoopback(port)`.
pub struct SystemVncExposureProbe;

#[async_trait]
impl VncExposureProbe for SystemVncExposureProbe {
    async fn exposed(&self, port: u16) -> bool {
        vnc_reachable_beyond_loopback(port, None, Duration::from_millis(400)).await
    }
}

/// Resolves Aiden's vendored `cua-driver` executable (`guestDriverExecutable`).
#[async_trait]
pub trait GuestDriverExecutableProvider: Send + Sync {
    async fn resolve(&self, cancel: Option<CancelToken>) -> Result<String, String>;
}

/// Resource probe that must be configured explicitly (the desktop wires the real one).
pub struct UnconfiguredResourceProbe;

#[async_trait]
impl BotComputerResourceProbe for UnconfiguredResourceProbe {
    async fn free_disk_bytes(&self, _dir: &Path) -> Result<u64, String> {
        Err("Resource probe is not configured for Bot computers.".to_owned())
    }

    async fn available_memory_bytes(&self) -> Result<u64, String> {
        Err("Resource probe is not configured for Bot computers.".to_owned())
    }
}

struct ResourceDiskProbe(Arc<dyn BotComputerResourceProbe>);

#[async_trait]
impl DiskSpaceProbe for ResourceDiskProbe {
    async fn free_disk_bytes(&self, dir: &Path) -> u64 {
        self.0.free_disk_bytes(dir).await.unwrap_or(0)
    }
}

/// Every dependency of [`BotComputerHostService`] (`BotComputerHostDependencies` in `host.ts`).
pub struct BotComputerHostDependencies {
    /// `<userData>/bot-computers`.
    pub root: PathBuf,
    pub lume_resolver: Arc<dyn LumeResolver>,
    pub lume_runner: Arc<dyn LumeRunner>,
    pub support: Arc<dyn Fn() -> HostSupport + Send + Sync>,
    pub bot_computer_dir: Arc<dyn BotComputerDirProvider>,
    pub bot_name: Option<Arc<dyn BotNameProvider>>,
    pub secrets: Arc<dyn BotComputerSecrets>,
    pub env: BTreeMap<String, String>,
    pub resources: Arc<dyn BotComputerResourceProbe>,
    pub image: RestoreImageSpec,
    /// HTTP transport override for the restore image (tests pass a fake fetch).
    pub fetcher: Option<Arc<dyn RestoreImageFetcher>>,
    pub now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub schedule: Scheduler,
    pub poll_interval_ms: u64,
    pub start_timeout_ms: u64,
    pub launch_settle_ms: u64,
    pub ssh_command: Option<String>,
    pub keygen_command: Option<String>,
    pub run_process: Arc<dyn ProcessRunner>,
    pub vnc_exposed: Arc<dyn VncExposureProbe>,
    pub control: Option<BotComputerControlRegistry>,
    pub activity: Option<BotComputerActivity>,
    pub guest_driver_executable: Option<Arc<dyn GuestDriverExecutableProvider>>,
    pub guest_driver_notice: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    pub guest_driver_host: Arc<dyn GuestDriverHostFactory>,
    pub permission_wait_ms: u64,
    pub permission_poll_ms: u64,
    pub on_setup_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_removed: Option<Arc<dyn Fn() + Send + Sync>>,
    pub analytics_set_up: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    pub log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

impl BotComputerHostDependencies {
    /// Production defaults; the desktop fills secrets, Lume build paths, resources, guest driver
    /// executable and callbacks before calling [`BotComputerHostService::from_deps`].
    pub fn new(root: PathBuf) -> Self {
        let dir_root = root.clone();
        Self {
            root,
            lume_resolver: Arc::new(SystemLumeResolver::current()),
            lume_runner: Arc::new(SystemLumeRunner),
            support: Arc::new(HostSupport::supported),
            bot_computer_dir: Arc::new(DefaultBotComputerDirProvider { root: dir_root }),
            bot_name: None,
            secrets: Arc::new(UnconfiguredBotComputerSecrets),
            env: BTreeMap::new(),
            resources: Arc::new(UnconfiguredResourceProbe),
            image: RestoreImageSpec::default(),
            fetcher: None,
            now_ms: Arc::new(now_ms),
            schedule: Arc::new(default_schedule),
            poll_interval_ms: 1_000,
            start_timeout_ms: 240_000,
            launch_settle_ms: 10_000,
            ssh_command: None,
            keygen_command: None,
            run_process: Arc::new(SystemProcessRunner),
            vnc_exposed: Arc::new(SystemVncExposureProbe),
            control: None,
            activity: None,
            guest_driver_executable: None,
            guest_driver_notice: None,
            guest_driver_host: Arc::new(SshGuestDriverHostFactory),
            permission_wait_ms: 30 * 60_000,
            permission_poll_ms: 3_000,
            on_setup_ready: None,
            on_removed: None,
            analytics_set_up: None,
            log: None,
        }
    }
}

/// VM runtime backend port kept for source compatibility with older callers.
#[async_trait]
pub trait VmRuntimeBackend: Send + Sync {
    async fn list_vms(&self) -> Result<Vec<LumeVmInfo>, BotComputerError>;
    async fn get_vm(&self, name: &str) -> Result<Option<LumeVmInfo>, BotComputerError>;
    async fn clone_vm(&self, source: &str, target: &str) -> Result<(), BotComputerError>;
    async fn start_vm(
        &self,
        name: &str,
        vnc_password: &str,
        shared_dir: &str,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError>;
    async fn stop_vm(&self, name: &str, force: bool) -> Result<(), BotComputerError>;
    async fn delete_vm(&self, name: &str) -> Result<(), BotComputerError>;
    async fn run_guest_command(
        &self,
        connection: &BotComputerConnection,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError>;
    async fn build_base(&self, cancel: CancelToken) -> Result<(String, String), BotComputerError>;
    async fn check_vnc_exposed(&self, _port: u16) -> bool {
        false
    }
}

struct Dirs {
    vms: PathBuf,
    home: PathBuf,
    logs: PathBuf,
    images: PathBuf,
    base_shared: PathBuf,
}

impl Dirs {
    fn all(&self) -> [&PathBuf; 5] {
        [&self.vms, &self.home, &self.logs, &self.images, &self.base_shared]
    }
}

struct SharedStart {
    cancel: CancelToken,
    callers: Mutex<usize>,
    progress: Mutex<Vec<Arc<dyn Fn(&str) + Send + Sync>>>,
    result: tokio::sync::watch::Receiver<Option<Result<BotComputerConnection, BotComputerError>>>,
}

struct Stopping {
    result: tokio::sync::watch::Receiver<Option<Result<(), BotComputerError>>>,
}

struct Runtime {
    state: BotComputerRunState,
    connection: Option<BotComputerConnection>,
    start: Option<Arc<SharedStart>>,
    stopping: Option<Stopping>,
    cancel_idle: Option<ScheduleCancel>,
    last_used_at: Option<u64>,
    leases: u32,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            state: BotComputerRunState::Stopped,
            connection: None,
            start: None,
            stopping: None,
            cancel_idle: None,
            last_used_at: None,
            leases: 0,
        }
    }
}

struct SetupShared {
    cancel: CancelToken,
    result: tokio::sync::watch::Receiver<Option<Result<(), BotComputerError>>>,
}

struct TurnGate {
    id: u64,
    done: tokio::sync::watch::Receiver<Option<()>>,
}

enum GateKind {
    Turn(Option<String>, u64),
    Copy(u64),
}

/// Opens a turn's or copy's gate when it ends, including when its caller is dropped halfway: a
/// gate left behind would hold every later start of that computer.
struct GateGuard {
    inner: Arc<Mutex<HostInner>>,
    kind: GateKind,
    done: tokio::sync::watch::Sender<Option<()>>,
}

impl Drop for GateGuard {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.lock() {
            match &self.kind {
                GateKind::Copy(id) => inner.copies.retain(|(copy, _)| copy != id),
                GateKind::Turn(key, id) => {
                    if inner.turns.get(key).is_some_and(|gate| gate.id == *id) {
                        inner.turns.remove(key);
                    }
                }
            }
        }
        let _ = self.done.send(Some(()));
    }
}

struct PermissionWait {
    wake: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    skipping: CancelToken,
}

type ChangeListener = Arc<dyn Fn(Option<&str>) + Send + Sync>;

struct HostInner {
    setup_state: Option<BotComputerSetupState>,
    element_control_note: Option<String>,
    setup_task: Option<SetupShared>,
    setup_abort: Option<CancelToken>,
    shutting_down: bool,
    quitting: CancelToken,
    base_holds_slot: bool,
    base_view: Option<BotComputerConnection>,
    permission_wait: Option<PermissionWait>,
    runtimes: HashMap<String, Runtime>,
    stale: HashSet<String>,
    turns: HashMap<Option<String>, TurnGate>,
    copies: Vec<(u64, tokio::sync::watch::Receiver<Option<()>>)>,
    disk_cache: Option<(u64, u64)>,
    slot_waiters: Vec<(u64, oneshot::Sender<()>)>,
    listeners: Vec<(u64, ChangeListener)>,
    next_id: u64,
    unsubscribes: Vec<Box<dyn FnOnce() + Send + 'static>>,
    control: BotComputerControlRegistry,
    activity: BotComputerActivity,
}

/// Main Bot-computer host service (`createBotComputerHost`).
#[derive(Clone)]
pub struct BotComputerHostService {
    deps: Arc<BotComputerHostDependencies>,
    dirs: Arc<Dirs>,
    ssh_paths: GuestSshPaths,
    store: BotComputersStore,
    downloader: RestoreImageDownloader,
    inner: Arc<Mutex<HostInner>>,
    lume_invocation: Arc<tokio::sync::Mutex<Option<LumeInvocation>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchPhase {
    None,
    Launching,
    Ended,
}

struct StartedVm {
    ip: String,
    vnc_port: u16,
    password: String,
    #[allow(dead_code)]
    info: LumeVmInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopOutcome {
    Stopped,
    NotRunning,
    NotFound,
}

impl BotComputerHostService {
    /// Build the host from [`BotComputerHostDependencies`] (`createBotComputerHost(deps)`).
    pub fn from_deps(deps: BotComputerHostDependencies) -> Result<Self, String> {
        let root = deps.root.clone();
        let dirs = Arc::new(Dirs {
            vms: root.join("vms"),
            home: root.join("home"),
            logs: root.join("logs"),
            images: root.join("restore-images"),
            base_shared: root.join("base-shared"),
        });
        let ssh_paths = guest_ssh_paths(&root);
        let store = BotComputersStore::new(root.join("state.json"));
        let downloader = RestoreImageDownloader::new(RestoreImageDownloaderOptions {
            dir: dirs.images.clone(),
            image: deps.image.clone(),
            disk_probe: Arc::new(ResourceDiskProbe(Arc::clone(&deps.resources))),
            reserve_bytes: BOT_COMPUTER_BASE_DISK_RESERVE_BYTES,
            connect_timeout: Duration::from_secs(30),
            stall_timeout: Duration::from_secs(60),
            progress_interval: Duration::from_millis(250),
            fetcher: deps.fetcher.clone(),
        })?;
        let control = deps.control.clone().unwrap_or_default();
        let activity = deps.activity.clone().unwrap_or_default();
        let inner = HostInner {
            setup_state: None,
            element_control_note: None,
            setup_task: None,
            setup_abort: None,
            shutting_down: false,
            quitting: CancelToken::new(),
            base_holds_slot: false,
            base_view: None,
            permission_wait: None,
            runtimes: HashMap::new(),
            stale: HashSet::new(),
            turns: HashMap::new(),
            copies: Vec::new(),
            disk_cache: None,
            slot_waiters: Vec::new(),
            listeners: Vec::new(),
            next_id: 1,
            unsubscribes: Vec::new(),
            control,
            activity,
        };
        let host = Self {
            deps: Arc::new(deps),
            dirs,
            ssh_paths,
            store,
            downloader,
            inner: Arc::new(Mutex::new(inner)),
            lume_invocation: Arc::new(tokio::sync::Mutex::new(None)),
        };
        let control_ch = host.control();
        let host_c = host.clone();
        let unsub_control = control_ch.on_change(move |bot_id| host_c.emit(Some(bot_id)));
        let activity_ch = host.activity();
        let host_a = host.clone();
        let unsub_activity = activity_ch.on_change(move |bot_id| host_a.emit(Some(bot_id)));
        {
            let mut inner = host.inner.lock().unwrap();
            inner.unsubscribes.push(Box::new(unsub_control));
            inner.unsubscribes.push(Box::new(unsub_activity));
        }
        Ok(host)
    }

    pub fn control(&self) -> BotComputerControlRegistry {
        self.inner.lock().unwrap().control.clone()
    }

    pub fn activity(&self) -> BotComputerActivity {
        self.inner.lock().unwrap().activity.clone()
    }

    pub fn root(&self) -> &Path {
        &self.deps.root
    }

    fn log(&self, message: &str, error: Option<&str>) {
        if let Some(log) = &self.deps.log {
            let full = match error {
                Some(err) => format!("{message} {err}"),
                None => message.to_owned(),
            };
            log(&full);
        }
    }

    fn now(&self) -> u64 {
        (self.deps.now_ms)()
    }

    fn support(&self) -> HostSupport {
        (self.deps.support)()
    }

    fn emit(&self, bot_id: Option<&str>) {
        let listeners: Vec<ChangeListener> = {
            let mut inner = self.inner.lock().unwrap();
            inner.disk_cache = None;
            inner.listeners.iter().map(|(_, cb)| Arc::clone(cb)).collect()
        };
        for cb in listeners {
            cb(bot_id);
        }
    }

    pub fn on_change(&self, listener: ChangeListener) -> impl FnOnce() + Send + 'static {
        let id = {
            let mut inner = self.inner.lock().unwrap();
            let id = inner.next_id;
            inner.next_id += 1;
            inner.listeners.push((id, listener));
            id
        };
        let inner = Arc::clone(&self.inner);
        move || {
            inner.lock().unwrap().listeners.retain(|(lid, _)| *lid != id);
        }
    }

    fn next_id(&self) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next_id;
        inner.next_id += 1;
        id
    }

    fn wake_slot_waiters(&self) {
        let waiters = {
            let mut inner = self.inner.lock().unwrap();
            std::mem::take(&mut inner.slot_waiters)
        };
        for (_, tx) in waiters {
            let _ = tx.send(());
        }
    }

    fn occupied(&self) -> usize {
        Self::occupied_in(&self.inner.lock().unwrap())
    }

    /// Places in use. A caller that takes a place checks and marks it under one lock, so two
    /// starts never share the last one (macOS runs at most two macOS VMs).
    fn occupied_in(inner: &HostInner) -> usize {
        let slots = inner
            .runtimes
            .values()
            .filter(|rt| {
                matches!(
                    rt.state,
                    BotComputerRunState::Starting | BotComputerRunState::Running | BotComputerRunState::Stopping
                )
            })
            .count();
        slots + usize::from(inner.base_holds_slot)
    }

    /// Emit server-side activity updates into status (`activity.set` also emits via activity listener).
    pub fn set_activity(&self, bot_id: &str, text: Option<&str>) {
        self.activity().set(bot_id, text);
    }

    /// Re-announce a change (used by the desktop to surface a state transition).
    pub fn request_emit(&self, bot_id: Option<&str>) {
        self.emit(bot_id);
    }

    async fn invocation(&self) -> Result<LumeInvocation, BotComputerError> {
        let mut guard = self.lume_invocation.lock().await;
        if let Some(found) = guard.clone() {
            return Ok(found);
        }
        let resolved = self.deps.lume_resolver.resolve().await?;
        *guard = Some(resolved.clone());
        Ok(resolved)
    }

    async fn lume(
        &self,
        command: LumeCommand,
        timeout_ms: u64,
        cancel: Option<&CancelToken>,
        on_spawn: Option<Arc<dyn Fn() + Send + Sync>>,
        kill_on_abort: bool,
    ) -> Result<LumeRunResult, BotComputerError> {
        let resolved = self.invocation().await?;
        mkdir_0700(&self.dirs.vms).map_err(|e| BotComputerError::new(BotComputerErrorCode::LumeFailed, e))?;
        mkdir_0700(&self.dirs.home).map_err(|e| BotComputerError::new(BotComputerErrorCode::LumeFailed, e))?;
        let env = lume_environment(&self.deps.env, &self.dirs.home.to_string_lossy())?;
        self.deps
            .lume_runner
            .run(
                &resolved,
                &command,
                RunLumeOptions {
                    storage: self.dirs.vms.to_string_lossy().into_owned(),
                    env,
                    cancel: cancel.cloned(),
                    timeout_ms,
                    max_stdout_bytes: 1024 * 1024,
                    on_spawn,
                    kill_on_abort,
                },
            )
            .await
    }

    fn failure_kind(result: &LumeRunResult) -> LumeErrorKind {
        let combined = format!("{}\n{}", result.stderr, result.stdout);
        classify_lume_error(&combined, result.exit_code)
    }

    async fn lume_or_throw(
        &self,
        command: LumeCommand,
        timeout_ms: u64,
        message: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<LumeRunResult, BotComputerError> {
        let op = command.op_name();
        let result = self.lume(command, timeout_ms, cancel, None, false).await?;
        if result.exit_code != Some(0) {
            let tail = tail_chars(&result.stderr, 600);
            self.log(&format!("lume {op} failed: {tail}"), None);
            return Err(BotComputerError::new(BotComputerErrorCode::LumeFailed, message));
        }
        Ok(result)
    }

    async fn delete_vm(&self, vm_name: &str) -> Result<(), BotComputerError> {
        if !self.dirs.vms.exists() {
            return Ok(());
        }
        let info = self.get_vm(vm_name, None).await.ok().flatten();
        if info.as_ref().is_some_and(|i| i.state == LumeVmState::Running) {
            self.stop_vm(vm_name, true, "the").await?;
        }
        let result = self.lume(LumeCommand::Delete { name: vm_name.to_owned() }, 300_000, None, None, false).await?;
        if result.exit_code == Some(0) || Self::failure_kind(&result) == LumeErrorKind::NotFound {
            return Ok(());
        }
        let tail = tail_chars(&result.stderr, 600);
        self.log(&format!("lume delete failed: {tail}"), None);
        Err(BotComputerError::new(BotComputerErrorCode::LumeFailed, "Aiden couldn't delete the computer. Try again."))
    }

    fn stop_vm<'a>(
        &'a self,
        vm_name: &'a str,
        force: bool,
        owner: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<StopOutcome, BotComputerError>> + Send + 'a>> {
        Box::pin(async move {
            let command = LumeCommand::Stop {
                name: vm_name.to_owned(),
                force,
                timeout_seconds: Some(if force { 0 } else { 30 }),
            };
            let timeout = if force { 30_000 } else { 75_000 };
            let result = self.lume(command, timeout, None, None, false).await?;
            if result.exit_code == Some(0) {
                return Ok(StopOutcome::Stopped);
            }
            let kind = Self::failure_kind(&result);
            if kind == LumeErrorKind::NotRunning {
                return Ok(StopOutcome::NotRunning);
            }
            if kind == LumeErrorKind::NotFound {
                return Ok(StopOutcome::NotFound);
            }
            if !force {
                return self.stop_vm(vm_name, true, owner).await;
            }
            let tail = tail_chars(&result.stderr, 600);
            self.log(&format!("lume stop failed: {tail}"), None);
            Err(BotComputerError::new(
                BotComputerErrorCode::LumeFailed,
                format!("Aiden couldn't stop {owner} computer."),
            ))
        })
    }

    async fn get_vm(
        &self,
        vm_name: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<LumeVmInfo>, BotComputerError> {
        let result = self.lume(LumeCommand::Get { name: vm_name.to_owned() }, 30_000, cancel, None, false).await?;
        if result.exit_code != Some(0) {
            if Self::failure_kind(&result) == LumeErrorKind::NotFound {
                return Ok(None);
            }
            return Err(BotComputerError::new(
                BotComputerErrorCode::LumeFailed,
                "Aiden couldn't read the computer's state.",
            ));
        }
        parse_lume_vm_info(&result.stdout)
            .map(Some)
            .map_err(|err| BotComputerError::new(BotComputerErrorCode::LumeFailed, err))
    }

    async fn log_tail(&self, file: &Path) -> String {
        use std::io::{Read as _, Seek as _, SeekFrom};
        let Ok(mut handle) = std::fs::File::open(file) else {
            return String::new();
        };
        let Ok(meta) = handle.metadata() else {
            return String::new();
        };
        let size = meta.len();
        let length = size.min(LOG_TAIL_BYTES);
        let start = size.saturating_sub(length);
        if handle.seek(SeekFrom::Start(start)).is_err() {
            return String::new();
        }
        let mut buf = vec![0u8; length as usize];
        match handle.read_exact(&mut buf) {
            Ok(()) => String::from_utf8_lossy(&buf).into_owned(),
            Err(_) => String::new(),
        }
    }

    fn start_failure(kind: LumeErrorKind, owner: &str) -> BotComputerError {
        match kind {
            LumeErrorKind::VmLimit => BotComputerError::new(
                BotComputerErrorCode::VmLimit,
                "macOS runs at most two virtual machines at once, and another app is using one. Quit it or stop another Bot's computer, then try again.",
            ),
            LumeErrorKind::NotFound | LumeErrorKind::Stale => BotComputerError::new(
                BotComputerErrorCode::Stale,
                format!("{owner} computer is missing or incomplete. Reset it in the Bot's profile."),
            ),
            _ => BotComputerError::new(BotComputerErrorCode::StartFailed, format!("{owner} computer didn't start.")),
        }
    }

    async fn watching_launch_log(&self, launch_log: Option<&Path>, watch_until: Option<Instant>) -> bool {
        let (Some(log), Some(until)) = (launch_log, watch_until) else {
            return false;
        };
        if Instant::now() >= until {
            return false;
        }
        let tail = self.log_tail(log).await;
        !LUME_LOG_ERROR.is_match(&tail)
    }

    async fn stop_failed_start(&self, vm_name: &str, launch_log: Option<PathBuf>) -> Result<bool, BotComputerError> {
        let watch_until =
            launch_log.as_ref().map(|_| Instant::now() + Duration::from_millis(self.deps.launch_settle_ms));
        loop {
            match self.stop_vm(vm_name, true, "the").await {
                Ok(outcome) => {
                    let watching = self.watching_launch_log(launch_log.as_deref(), watch_until).await;
                    if outcome != StopOutcome::NotRunning || !watching {
                        return Ok(false);
                    }
                }
                Err(err) => {
                    self.log("Stopping a failed start did not finish.", Some(&err.message));
                    let running = match self.get_vm(vm_name, None).await {
                        Ok(info) => info.is_some_and(|i| i.state == LumeVmState::Running),
                        Err(_) => true,
                    };
                    let watching = self.watching_launch_log(launch_log.as_deref(), watch_until).await;
                    if running || !watching {
                        return Ok(running);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(self.deps.poll_interval_ms.max(1))).await;
        }
    }

    async fn delay_or_cancel(&self, ms: u64, cancel: Option<&CancelToken>) -> Result<(), BotComputerError> {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(cancelled_start());
        }
        match cancel {
            Some(tok) => {
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_millis(ms)) => Ok(()),
                    () = tok.cancelled() => Err(cancelled_start()),
                }
            }
            None => {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                Ok(())
            }
        }
    }

    async fn run_and_wait(
        &self,
        vm_name: &str,
        shared_dir: &str,
        owner: &str,
        signal: Option<&CancelToken>,
        require_ssh: bool,
        on_left_running: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<StartedVm, BotComputerError> {
        let password = vnc_password();
        mkdir_0700(&self.dirs.logs).map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e))?;
        let log_file = self.dirs.logs.join(format!("{vm_name}.log"));
        let _ = std::fs::remove_file(&log_file);
        let mut polls = 0u32;
        let launch = Arc::new(Mutex::new(LaunchPhase::None));
        let quitting = self.inner.lock().unwrap().quitting.clone();
        let launch_flag = Arc::clone(&launch);
        let on_spawn: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            *launch_flag.lock().unwrap() = LaunchPhase::Launching;
        });
        let outcome: Result<StartedVm, BotComputerError> = {
            let password = password.clone();
            let log_file = log_file.clone();
            async {
                if signal.is_some_and(CancelToken::is_cancelled) {
                    return Err(cancelled_start());
                }
                let started = self
                    .lume(
                        LumeCommand::Run {
                            name: vm_name.to_owned(),
                            vnc_password: password.clone(),
                            shared_dir: shared_dir.to_owned(),
                            log_file: Some(log_file.to_string_lossy().into_owned()),
                        },
                        60_000,
                        Some(&quitting),
                        Some(Arc::clone(&on_spawn)),
                        true,
                    )
                    .await?;
                let refusal = if started.exit_code == Some(0) { None } else { Some(Self::failure_kind(&started)) };
                if matches!(
                    refusal,
                    Some(LumeErrorKind::NotFound) | Some(LumeErrorKind::Stale) | Some(LumeErrorKind::VmLimit)
                ) {
                    *launch.lock().unwrap() = LaunchPhase::Ended;
                }
                if signal.is_some_and(CancelToken::is_cancelled) {
                    return Err(cancelled_start());
                }
                if let Some(kind) = refusal {
                    return Err(Self::start_failure(kind, owner));
                }
                let deadline = self.now().saturating_add(self.deps.start_timeout_ms);
                loop {
                    polls += 1;
                    let info = self.get_vm(vm_name, signal).await?;
                    let Some(info) = info else {
                        return Err(Self::start_failure(LumeErrorKind::NotFound, owner));
                    };
                    if info.stale == Some(true) {
                        return Err(Self::start_failure(LumeErrorKind::Stale, owner));
                    }
                    if info.state == LumeVmState::Running
                        && info.ip.is_some()
                        && info.vnc.is_some()
                        && (!require_ssh || info.ssh_available == Some(true))
                    {
                        let vnc = info.vnc.clone().unwrap();
                        if !is_loopback_host(&vnc.host) {
                            return Err(BotComputerError::new(
                                BotComputerErrorCode::VncNotLoopback,
                                format!("{owner} computer offered its screen beyond this Mac, so Aiden stopped it."),
                            ));
                        }
                        if self.deps.vnc_exposed.exposed(vnc.port).await {
                            return Err(BotComputerError::new(
                                BotComputerErrorCode::VncNotLoopback,
                                format!(
                                    "{owner} computer's screen was reachable from the network, so Aiden stopped it."
                                ),
                            ));
                        }
                        return Ok(StartedVm {
                            ip: info.ip.clone().unwrap(),
                            vnc_port: vnc.port,
                            password: password.clone(),
                            info,
                        });
                    }
                    if info.state != LumeVmState::Running && polls > 1 {
                        let tail = self.log_tail(&log_file).await;
                        if LUME_LOG_ERROR.is_match(&tail) {
                            *launch.lock().unwrap() = LaunchPhase::Ended;
                            return Err(Self::start_failure(classify_lume_error(&tail, Some(1)), owner));
                        }
                    }
                    if self.now() > deadline {
                        return Err(BotComputerError::new(
                            BotComputerErrorCode::StartFailed,
                            format!("{owner} computer didn't start in time."),
                        ));
                    }
                    self.delay_or_cancel(self.deps.poll_interval_ms.max(1), signal).await?;
                }
            }
            .await
        };
        match outcome {
            Ok(vm) => Ok(vm),
            Err(err) => {
                let phase = *launch.lock().unwrap();
                if phase != LaunchPhase::None {
                    let watch_log = if phase == LaunchPhase::Launching { Some(log_file.clone()) } else { None };
                    if self.stop_failed_start(vm_name, watch_log).await?
                        && let Some(cb) = &on_left_running
                    {
                        cb();
                    }
                }
                Err(err)
            }
        }
    }

    fn idle_candidate(&self, except: Option<&str>) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        let current = self.now();
        let mut candidate: Option<(String, u64)> = None;
        for (bot_id, entry) in &inner.runtimes {
            if Some(bot_id.as_str()) == except || entry.state != BotComputerRunState::Running || entry.leases > 0 {
                continue;
            }
            if inner.control.controller(bot_id) == BotComputerController::Person
                || inner.control.active_actions(bot_id) > 0
            {
                continue;
            }
            let last_used_at = entry.last_used_at.unwrap_or(0);
            if current.saturating_sub(last_used_at) < ACTIVE_USE_MS {
                continue;
            }
            if candidate.as_ref().is_none_or(|(_, last)| last_used_at < *last) {
                candidate = Some((bot_id.clone(), last_used_at));
            }
        }
        candidate.map(|(bot_id, _)| bot_id)
    }

    async fn acquire_slot(
        &self,
        bot_id: &str,
        cancel: &CancelToken,
        on_progress: Option<&Arc<dyn Fn(&str) + Send + Sync>>,
    ) -> Result<(), BotComputerError> {
        loop {
            if cancel.is_cancelled() {
                return Err(cancelled_start());
            }
            if self.inner.lock().unwrap().shutting_down {
                return Err(BotComputerError::new(BotComputerErrorCode::Busy, "Aiden is quitting."));
            }
            let settings = self.store.read().await.map_err(store_error)?.settings;
            let max_running = usize::from(settings.max_running);
            {
                let mut inner = self.inner.lock().unwrap();
                if Self::occupied_in(&inner) < max_running {
                    let entry = inner.runtimes.entry(bot_id.to_owned()).or_default();
                    entry.state = BotComputerRunState::Starting;
                    return Ok(());
                }
            }
            if let Some(idle) = self.idle_candidate(Some(bot_id)) {
                self.stop_computer(&idle, BotComputerStopReason::Limit).await?;
                continue;
            }
            {
                let mut inner = self.inner.lock().unwrap();
                let entry = inner.runtimes.entry(bot_id.to_owned()).or_default();
                if entry.state != BotComputerRunState::WaitingForSlot {
                    entry.state = BotComputerRunState::WaitingForSlot;
                    drop(inner);
                    self.emit(Some(bot_id));
                }
            }
            if let Some(cb) = on_progress {
                cb("Waiting for another Bot's computer");
            }
            let id = self.next_id();
            let (tx, rx) = oneshot::channel();
            {
                let mut inner = self.inner.lock().unwrap();
                if Self::occupied_in(&inner) < max_running {
                    // A place opened up before this start was listed as waiting for one.
                    continue;
                }
                inner.slot_waiters.push((id, tx));
            }
            let wait_result = tokio::select! {
                res = rx => res.map_err(|_| cancelled_start()),
                () = cancel.cancelled() => {
                    let mut inner = self.inner.lock().unwrap();
                    inner.slot_waiters.retain(|(wid, _)| *wid != id);
                    Err(cancelled_start())
                }
            };
            wait_result?;
        }
    }

    async fn acquire_base_slot(&self, signal: &CancelToken) -> Result<(), BotComputerError> {
        loop {
            if signal.is_cancelled() {
                return Err(setup_cancelled());
            }
            if self.inner.lock().unwrap().shutting_down {
                return Err(BotComputerError::new(BotComputerErrorCode::Busy, "Aiden is quitting."));
            }
            let settings = self.store.read().await.map_err(store_error)?.settings;
            {
                let mut inner = self.inner.lock().unwrap();
                if Self::occupied_in(&inner) < usize::from(settings.max_running) {
                    inner.base_holds_slot = true;
                    return Ok(());
                }
            }
            let Some(idle) = self.idle_candidate(None) else {
                return Err(BotComputerError::new(
                    BotComputerErrorCode::Busy,
                    "Building the base computer needs one of the places Bot computers run in, and they're all in use. Stop a Bot's computer in its profile, then try again.",
                ));
            };
            self.stop_computer(&idle, BotComputerStopReason::Limit).await?;
        }
    }

    fn release_base_slot(&self) {
        let mut inner = self.inner.lock().unwrap();
        if !inner.base_holds_slot {
            return;
        }
        inner.base_holds_slot = false;
        drop(inner);
        self.wake_slot_waiters();
    }

    fn starts_held(&self, bot_id: &str) -> Option<tokio::sync::watch::Receiver<Option<()>>> {
        let inner = self.inner.lock().unwrap();
        inner.turns.get(&None).or_else(|| inner.turns.get(&Some(bot_id.to_owned()))).map(|gate| gate.done.clone())
    }

    async fn until_done(
        gate: tokio::sync::watch::Receiver<Option<()>>,
        cancel: Option<&CancelToken>,
    ) -> Result<(), BotComputerError> {
        let wait = wait_settled(gate);
        match cancel {
            Some(tok) => {
                if tok.is_cancelled() {
                    return Err(cancelled_start());
                }
                tokio::select! {
                    () = wait => Ok(()),
                    () = tok.cancelled() => Err(cancelled_start()),
                }
            }
            None => {
                wait.await;
                Ok(())
            }
        }
    }

    async fn join_start(
        start: Arc<SharedStart>,
        signal: Option<CancelToken>,
        on_progress: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        {
            let mut callers = start.callers.lock().unwrap();
            *callers += 1;
            if let Some(cb) = &on_progress {
                start.progress.lock().unwrap().push(Arc::clone(cb));
            }
        }
        let mut rx = start.result.clone();
        let leave = {
            let start = Arc::clone(&start);
            let on_progress = on_progress.clone();
            move |left: &mut bool| -> bool {
                if *left {
                    return false;
                }
                *left = true;
                if let Some(cb) = &on_progress {
                    let mut list = start.progress.lock().unwrap();
                    if let Some(index) = list.iter().position(|item| Arc::ptr_eq(item, cb)) {
                        list.remove(index);
                    }
                }
                let mut callers = start.callers.lock().unwrap();
                *callers = callers.saturating_sub(1);
                if *callers == 0 {
                    start.cancel.cancel();
                }
                true
            }
        };
        enum Outcome {
            Result(Result<BotComputerConnection, BotComputerError>),
            Cancelled,
        }
        let mut left = false;
        let outcome = tokio::select! {
            res = async {
                loop {
                    if let Some(res) = rx.borrow().as_ref() {
                        return res.clone();
                    }
                    if rx.changed().await.is_err() {
                        return Err(cancelled_start());
                    }
                }
            } => Outcome::Result(res),
            () = async {
                match &signal {
                    Some(tok) => tok.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => Outcome::Cancelled,
        };
        match outcome {
            Outcome::Result(res) => {
                leave(&mut left);
                res
            }
            Outcome::Cancelled => {
                leave(&mut left);
                Err(cancelled_start())
            }
        }
    }

    async fn vms_in_use(&self) -> HashSet<String> {
        let mut names = HashSet::new();
        let (setup_active, base_holds) = {
            let inner = self.inner.lock().unwrap();
            (inner.setup_task.is_some(), inner.base_holds_slot)
        };
        if setup_active || base_holds {
            names.insert(BOT_COMPUTER_BASE_VM.to_owned());
            names.insert(BOT_COMPUTER_STAGING_BASE_VM.to_owned());
        }
        let state = self.store.read().await.ok();
        let inner = self.inner.lock().unwrap();
        for (bot_id, entry) in &inner.runtimes {
            if entry.state == BotComputerRunState::Stopped && entry.start.is_none() && entry.stopping.is_none() {
                continue;
            }
            let vm_name = entry
                .connection
                .as_ref()
                .map(|c| c.vm_name.clone())
                .or_else(|| state.as_ref().and_then(|s| s.computers.get(bot_id).map(|r| r.vm_name.clone())));
            if let Some(vm_name) = vm_name {
                names.insert(vm_name);
            }
        }
        names
    }

    fn arm_idle(&self, bot_id: &str, minutes: u32) {
        let callback: Arc<dyn Fn() + Send + Sync> = {
            let host = self.clone();
            let id = bot_id.to_owned();
            Arc::new(move || {
                let still_wanted = {
                    let mut inner = host.inner.lock().unwrap();
                    let Some(entry) = inner.runtimes.get_mut(&id) else {
                        return;
                    };
                    entry.cancel_idle = None;
                    if entry.state != BotComputerRunState::Running {
                        return;
                    }
                    let held = entry.leases > 0
                        || inner.control.controller(&id) == BotComputerController::Person
                        || inner.control.active_actions(&id) > 0;
                    if held {
                        drop(inner);
                        host.arm_idle(&id, minutes);
                        return;
                    }
                    true
                };
                if still_wanted {
                    let host = host.clone();
                    let id = id.clone();
                    spawn_detached(async move {
                        if let Err(err) = host.stop_computer(&id, BotComputerStopReason::Idle).await {
                            host.log("Idle stop did not finish.", Some(&err.message));
                        }
                    });
                }
            })
        };
        let cancel = (self.deps.schedule)(callback, u64::from(minutes) * 60_000);
        let mut inner = self.inner.lock().unwrap();
        if let Some(entry) = inner.runtimes.get_mut(bot_id)
            && let Some(previous) = entry.cancel_idle.replace(cancel)
        {
            previous.cancel();
        }
    }

    async fn shared_dir_for(&self, bot_id: &str) -> Result<String, BotComputerError> {
        let dir = self
            .deps
            .bot_computer_dir
            .bot_computer_dir(bot_id)
            .await
            .map_err(|e| BotComputerError::new(BotComputerErrorCode::Invalid, e))?;
        let text = dir.to_string_lossy().into_owned();
        if !dir.is_absolute() || text.contains(':') {
            return Err(BotComputerError::new(
                BotComputerErrorCode::Invalid,
                "The Bot's Computer folder path can't contain a colon.",
            ));
        }
        mkdir_0700(&dir).map_err(|e| BotComputerError::new(BotComputerErrorCode::Invalid, e))?;
        Ok(text)
    }

    async fn name(&self, bot_id: &str) -> String {
        match &self.deps.bot_name {
            Some(provider) => provider.bot_name(bot_id).await.unwrap_or_else(|_| "the Bot".to_owned()),
            None => "the Bot".to_owned(),
        }
    }

    async fn possessive(&self, bot_id: &str) -> String {
        format!("{}'s", self.name(bot_id).await)
    }

    async fn start_computer(
        &self,
        bot_id: String,
        record: BotComputerRecord,
        start: Arc<SharedStart>,
        cancel: CancelToken,
    ) -> Result<BotComputerConnection, BotComputerError> {
        let owner = self.possessive(&bot_id).await;
        let left_running = Arc::new(AtomicBool::new(false));
        let on_progress: Arc<dyn Fn(&str) + Send + Sync> = {
            let start = Arc::clone(&start);
            Arc::new(move |text: &str| {
                let listeners: Vec<Arc<dyn Fn(&str) + Send + Sync>> =
                    start.progress.lock().unwrap().iter().map(Arc::clone).collect();
                for listener in listeners {
                    listener(text);
                }
            })
        };
        let result: Result<BotComputerConnection, BotComputerError> = async {
            self.acquire_slot(&bot_id, &cancel, Some(&on_progress)).await?;
            self.emit(Some(&bot_id));
            require_resources(
                self.deps.resources.as_ref(),
                ResourceNeeds {
                    dir: &self.deps.root,
                    disk_bytes: Some(START_DISK_BYTES),
                    memory_bytes: Some(BOT_COMPUTER_VM_MEMORY_BYTES),
                },
            )
            .await?;
            on_progress(&format!("Starting {owner} computer…"));
            let shared_dir = self.shared_dir_for(&bot_id).await?;
            let left_flag = Arc::clone(&left_running);
            let on_left: Arc<dyn Fn() + Send + Sync> = Arc::new(move || left_flag.store(true, Ordering::SeqCst));
            let started =
                self.run_and_wait(&record.vm_name, &shared_dir, &owner, Some(&cancel), false, Some(on_left)).await?;
            let connection = BotComputerConnection {
                vm_name: record.vm_name.clone(),
                ip: started.ip.clone(),
                vnc: BotComputerVncEndpoint {
                    host: "127.0.0.1".to_owned(),
                    port: started.vnc_port,
                    password: started.password.clone(),
                },
                ssh: BotComputerSshEndpoint { host: started.ip.clone(), user: BOT_COMPUTER_GUEST_USER.to_owned() },
            };
            let ts = self.now();
            {
                let mut inner = self.inner.lock().unwrap();
                let entry = inner.runtimes.entry(bot_id.clone()).or_default();
                entry.state = BotComputerRunState::Running;
                entry.connection = Some(connection.clone());
                entry.last_used_at = Some(ts);
            }
            let _ = self
                .store
                .update(|draft| {
                    if let Some(current) = draft.computers.get_mut(&bot_id) {
                        current.last_used_at = Some(ts);
                    }
                })
                .await;
            let idle_minutes = self.store.read().await.map(|s| s.settings.idle_stop_minutes).unwrap_or(10);
            self.arm_idle(&bot_id, idle_minutes);
            self.emit(Some(&bot_id));
            Ok(connection)
        }
        .await;
        if result.is_err() {
            let leave_running = left_running.load(Ordering::SeqCst);
            let reset_to_running = {
                let mut inner = self.inner.lock().unwrap();
                let state_now = inner.runtimes.get(&bot_id).map(|e| e.state);
                if state_now != Some(BotComputerRunState::Running) {
                    if let Some(entry) = inner.runtimes.get_mut(&bot_id) {
                        entry.connection = None;
                    }
                    if leave_running {
                        self.log("A Bot computer whose start failed did not stop; it is still running.", None);
                        if let Some(entry) = inner.runtimes.get_mut(&bot_id) {
                            entry.state = BotComputerRunState::Running;
                        }
                        true
                    } else {
                        if let Some(entry) = inner.runtimes.get_mut(&bot_id) {
                            entry.state = BotComputerRunState::Stopped;
                        }
                        drop(inner);
                        self.wake_slot_waiters();
                        self.emit(Some(&bot_id));
                        return result;
                    }
                } else {
                    drop(inner);
                    return result;
                }
            };
            if reset_to_running {
                let minutes = self.store.read().await.ok().map(|s| s.settings.idle_stop_minutes);
                let still_running = self.inner.lock().unwrap().runtimes.get(&bot_id).map(|e| e.state)
                    == Some(BotComputerRunState::Running);
                if let Some(minutes) = minutes
                    && still_running
                {
                    self.arm_idle(&bot_id, minutes);
                }
                self.emit(Some(&bot_id));
            }
        }
        result
    }

    async fn perform_stop(
        &self,
        bot_id: &str,
        vm_name: Option<String>,
        connection: Option<BotComputerConnection>,
        reason: BotComputerStopReason,
    ) -> Result<(), BotComputerError> {
        let mut still_running = false;
        let mut result: Result<(), BotComputerError> = Ok(());
        if let Some(vm) = &vm_name {
            let force = reason == BotComputerStopReason::Quit || connection.is_none();
            if let Err(err) = self.stop_vm(vm, force, "the").await {
                let running = match self.get_vm(vm, None).await {
                    Ok(info) => info.is_some_and(|i| i.state == LumeVmState::Running),
                    Err(_) => true,
                };
                still_running = running;
                let possessive = self.possessive(bot_id).await;
                result = Err(if err.code == BotComputerErrorCode::LumeFailed {
                    BotComputerError::new(
                        BotComputerErrorCode::LumeFailed,
                        format!("Aiden couldn't stop {possessive} computer."),
                    )
                } else {
                    err
                });
            }
        }
        let last_used = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(entry) = inner.runtimes.get_mut(bot_id) {
                entry.stopping = None;
            }
            if still_running {
                self.log("A Bot computer did not stop; it is still running.", None);
                if let Some(entry) = inner.runtimes.get_mut(bot_id) {
                    entry.state = BotComputerRunState::Running;
                    entry.connection = connection.clone();
                }
                None
            } else {
                let mut last = None;
                if let Some(entry) = inner.runtimes.get_mut(bot_id) {
                    entry.state = BotComputerRunState::Stopped;
                    last = entry.last_used_at;
                }
                last
            }
        };
        if still_running {
            let minutes = self.store.read().await.ok().map(|s| s.settings.idle_stop_minutes);
            let running_now =
                self.inner.lock().unwrap().runtimes.get(bot_id).map(|e| e.state) == Some(BotComputerRunState::Running);
            if let Some(minutes) = minutes
                && running_now
            {
                self.arm_idle(bot_id, minutes);
            }
            self.emit(Some(bot_id));
            return result;
        }
        let (activity, control) = {
            let inner = self.inner.lock().unwrap();
            (inner.activity.clone(), inner.control.clone())
        };
        activity.set(bot_id, None);
        if control.controller(bot_id) == BotComputerController::Person
            && control.taken_over_by(bot_id) != Some(BotComputerTakeOverSource::SignIn)
        {
            control.give_back(bot_id);
        }
        if let Some(last) = last_used {
            let _ = self
                .store
                .update(|draft| {
                    if let Some(current) = draft.computers.get_mut(bot_id) {
                        current.last_used_at = Some(last);
                    }
                })
                .await;
        }
        self.wake_slot_waiters();
        self.emit(Some(bot_id));
        result
    }

    async fn stop_computer(&self, bot_id: &str, reason: BotComputerStopReason) -> Result<(), BotComputerError> {
        let start = {
            let inner = self.inner.lock().unwrap();
            let Some(entry) = inner.runtimes.get(bot_id) else {
                return Ok(());
            };
            entry.start.clone()
        };
        if let Some(start) = start {
            start.cancel.cancel();
            let mut rx = start.result.clone();
            let _ = wait_result(&mut rx).await;
        }
        enum Phase {
            Stopping(tokio::sync::watch::Receiver<Option<Result<(), BotComputerError>>>),
            NeedVmName(Option<BotComputerConnection>),
            Done,
        }
        let phase = {
            let inner = self.inner.lock().unwrap();
            let Some(entry) = inner.runtimes.get(bot_id) else {
                return Ok(());
            };
            if let Some(stopping) = &entry.stopping {
                Phase::Stopping(stopping.result.clone())
            } else if entry.state != BotComputerRunState::Running {
                Phase::Done
            } else {
                Phase::NeedVmName(entry.connection.clone())
            }
        };
        let connection = match phase {
            Phase::Done => return Ok(()),
            Phase::Stopping(mut rx) => return wait_result(&mut rx).await,
            Phase::NeedVmName(connection) => connection,
        };
        let vm_name = match &connection {
            Some(conn) => Some(conn.vm_name.clone()),
            None => self.store.read().await.ok().and_then(|s| s.computers.get(bot_id).map(|r| r.vm_name.clone())),
        };
        enum Gate {
            Stopping(tokio::sync::watch::Receiver<Option<Result<(), BotComputerError>>>),
            Created(
                tokio::sync::watch::Sender<Option<Result<(), BotComputerError>>>,
                tokio::sync::watch::Receiver<Option<Result<(), BotComputerError>>>,
            ),
            Done,
        }
        let gate = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(stopping) = inner.runtimes.get(bot_id).and_then(|e| e.stopping.as_ref()) {
                Gate::Stopping(stopping.result.clone())
            } else if inner.runtimes.get(bot_id).is_none_or(|e| e.state != BotComputerRunState::Running) {
                Gate::Done
            } else {
                let (tx, rx) = tokio::sync::watch::channel(None);
                let entry = inner.runtimes.get_mut(bot_id).unwrap();
                if let Some(cancel) = entry.cancel_idle.take() {
                    cancel.cancel();
                }
                entry.state = BotComputerRunState::Stopping;
                entry.connection = None;
                entry.stopping = Some(Stopping { result: rx.clone() });
                Gate::Created(tx, rx)
            }
        };
        match gate {
            Gate::Done => Ok(()),
            Gate::Stopping(mut rx) => wait_result(&mut rx).await,
            Gate::Created(tx, rx) => {
                self.emit(Some(bot_id));
                let host = self.clone();
                let bot = bot_id.to_owned();
                spawn_detached(async move {
                    let res = host.perform_stop(&bot, vm_name, connection, reason).await;
                    let _ = tx.send(Some(res));
                });
                let mut rx = rx;
                wait_result(&mut rx).await
            }
        }
    }

    fn copying_base<'a, T, Fut>(
        &'a self,
        fut: Fut,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>
    where
        T: Send + 'a,
        Fut: std::future::Future<Output = T> + Send + 'a,
    {
        Box::pin(async move {
            let id = self.next_id();
            let (tx, rx) = tokio::sync::watch::channel::<Option<()>>(None);
            self.inner.lock().unwrap().copies.push((id, rx));
            let _copy = GateGuard { inner: Arc::clone(&self.inner), kind: GateKind::Copy(id), done: tx };
            fut.await
        })
    }

    async fn copies_settled(&self) {
        loop {
            let gates: Vec<tokio::sync::watch::Receiver<Option<()>>> = {
                let inner = self.inner.lock().unwrap();
                inner.copies.iter().map(|(_, rx)| rx.clone()).collect()
            };
            if gates.is_empty() {
                return;
            }
            for gate in gates {
                wait_settled(gate).await;
            }
        }
    }

    async fn in_turn<T, E, F, Fut>(&self, bot_id: Option<&str>, work: F) -> Result<T, E>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, E>>,
    {
        let key: Option<String> = bot_id.map(str::to_owned);
        let before: Vec<tokio::sync::watch::Receiver<Option<()>>> = {
            let inner = self.inner.lock().unwrap();
            if key.is_none() {
                inner.turns.values().map(|gate| gate.done.clone()).collect()
            } else {
                inner.turns.get(&None).into_iter().chain(inner.turns.get(&key)).map(|gate| gate.done.clone()).collect()
            }
        };
        let turn_id = self.next_id();
        let (tx, rx) = tokio::sync::watch::channel::<Option<()>>(None);
        {
            let mut inner = self.inner.lock().unwrap();
            if key.is_none() {
                inner.turns.clear();
            }
            inner.turns.insert(key.clone(), TurnGate { id: turn_id, done: rx });
        }
        let _turn = GateGuard { inner: Arc::clone(&self.inner), kind: GateKind::Turn(key, turn_id), done: tx };
        for gate in before {
            wait_settled(gate).await;
        }
        work().await
    }

    async fn require_record(&self, bot_id: &str) -> Result<BotComputerRecord, BotComputerError> {
        let state = self.store.read().await.map_err(store_error)?;
        match state.computers.get(bot_id).cloned() {
            Some(record) => Ok(record),
            None => Err(BotComputerError::new(
                BotComputerErrorCode::NoComputer,
                format!("{} doesn't have a computer yet.", self.name(bot_id).await),
            )),
        }
    }

    fn ensure_supported(&self) -> Result<(), BotComputerError> {
        let support = self.support();
        if support.ok {
            return Ok(());
        }
        let message = match support.reason {
            Some(BotComputerUnsupportedReason::HostOs) => "Bot computers need macOS 26 or later.",
            _ => "Bot computers need a Mac with Apple silicon.",
        };
        Err(BotComputerError::new(BotComputerErrorCode::Unsupported, message))
    }

    fn ready(state: &BotComputersState) -> bool {
        state.setup.base_build.is_some()
    }

    fn current_setup(&self, state: &BotComputersState) -> BotComputerSetupState {
        let support = self.support();
        if !support.ok {
            return BotComputerSetupState::Unsupported {
                reason: support.reason.unwrap_or(BotComputerUnsupportedReason::Platform),
            };
        }
        let inner = self.inner.lock().unwrap();
        if let Some(setup_state) = &inner.setup_state {
            return setup_state.clone();
        }
        if let Some(base_build) = &state.setup.base_build {
            let element_control = guest_driver_ready(state.setup.guest_driver.as_ref().map(|g| g.version.as_str()));
            let note = if !element_control { inner.element_control_note.clone() } else { None };
            return BotComputerSetupState::Ready {
                base_version: state.setup.base_version.clone().unwrap_or_else(|| self.deps.image.version.clone()),
                base_build: base_build.clone(),
                update_available: base_build != &self.deps.image.build,
                element_control: Some(element_control),
                element_control_note: note,
            };
        }
        BotComputerSetupState::NotSetUp
    }

    fn computer_status(
        &self,
        bot_id: &str,
        record: &BotComputerRecord,
        state: &BotComputersState,
    ) -> BotComputerStatus {
        let inner = self.inner.lock().unwrap();
        let entry = inner.runtimes.get(bot_id);
        let last_used_at = entry.and_then(|e| e.last_used_at).or(record.last_used_at);
        let text = inner.activity.get(bot_id);
        let run_state = if inner.stale.contains(bot_id) {
            BotComputerRunState::Stale
        } else {
            entry.map(|e| e.state).unwrap_or(BotComputerRunState::Stopped)
        };
        let outdated = state.setup.base_build.as_deref().is_some_and(|build| build != record.base_build);
        BotComputerStatus {
            bot_id: bot_id.to_owned(),
            vm_name: record.vm_name.clone(),
            state: run_state,
            base_build: record.base_build.clone(),
            outdated,
            last_used_at,
            controller: inner.control.controller(bot_id),
            activity: text,
        }
    }

    async fn clone_from_base(
        &self,
        bot_id: &str,
        state: &BotComputersState,
    ) -> Result<BotComputerRecord, BotComputerError> {
        let vm_name =
            bot_computer_vm_name(bot_id).map_err(|e| BotComputerError::new(BotComputerErrorCode::Invalid, e))?;
        self.shared_dir_for(bot_id).await?;
        self.delete_vm(&vm_name).await?;
        self.lume_or_throw(
            LumeCommand::Clone { source: BOT_COMPUTER_BASE_VM.to_owned(), target: vm_name.clone() },
            600_000,
            "Aiden couldn't make the computer from the base. Try again.",
            None,
        )
        .await?;
        Ok(BotComputerRecord {
            vm_name,
            base_build: state.setup.base_build.clone().unwrap_or_else(|| self.deps.image.build.clone()),
            created_at: self.now(),
            last_used_at: None,
            guest_driver: state.setup.guest_driver.clone(),
        })
    }

    async fn shut_down_base(&self, vm_name: &str, signal: Option<&CancelToken>) -> Result<(), BotComputerError> {
        let result = self
            .lume(
                LumeCommand::Stop { name: vm_name.to_owned(), force: false, timeout_seconds: Some(120) },
                180_000,
                signal,
                None,
                false,
            )
            .await?;
        if result.exit_code != Some(0) {
            return Err(BotComputerError::new(
                BotComputerErrorCode::StartFailed,
                "The base computer didn't shut down.",
            ));
        }
        Ok(())
    }

    fn guest_ssh_to(&self, target: GuestSshTarget, signal: CancelToken) -> GuestSshTo {
        GuestSshTo { host: self.clone(), target, signal }
    }

    async fn open_guest_driver(
        &self,
        target: &GuestSshTarget,
        location: &GuestDriverLocation,
        signal: CancelToken,
    ) -> Result<(Arc<dyn CuaDriverSessionLike>, Arc<dyn CuaDriverHostLike>), String> {
        let bridge_cmd = guest_driver_ssh_bridge(
            target,
            location,
            &self.ssh_paths,
            guest_ssh_environment(&self.deps.env, &self.dirs.home),
            self.deps.ssh_command.as_deref(),
        )
        .map_err(|e| e.message)?;
        let provider = SshGuestDriverHostFactory::fixed(bridge_cmd);
        let host = self.deps.guest_driver_host.create_host_with_bridge(provider, Some(signal.clone())).await?;
        // Skip and Cancel end a session that is still opening, as the one signal does in TS.
        let opening = CancellationToken::new();
        let session = {
            let connect = host.create_session(opening.clone());
            tokio::pin!(connect);
            tokio::select! {
                session = &mut connect => session,
                () = signal.cancelled() => {
                    opening.cancel();
                    connect.await
                }
            }
        };
        match session {
            Ok(session) => Ok((session, host)),
            Err(err) => {
                let _ = host.shutdown().await;
                Err(err.message)
            }
        }
    }

    async fn await_grants(
        &self,
        base: &BotComputerConnection,
        location: &GuestDriverLocation,
        password: &str,
        signal: &CancelToken,
        _password_for_restart: &str,
    ) -> Result<Option<BotComputerGuestDriverRecord>, BotComputerError> {
        let target = GuestSshTarget { host: base.ip.clone(), user: BOT_COMPUTER_GUEST_USER.to_owned() };
        let skipping = CancelToken::new();
        let step = linked_cancel(signal, &skipping);
        let skipped_note = "Element control was skipped, so Bots act on the screen only.";
        {
            let mut inner = self.inner.lock().unwrap();
            inner.permission_wait =
                Some(PermissionWait { wake: Arc::new(Mutex::new(None)), skipping: skipping.clone() });
            inner.base_view = Some(base.clone());
        }
        fn shared(p: GuestDriverPermissions) -> BotComputerGuestPermissions {
            BotComputerGuestPermissions { accessibility: p.accessibility, screen_recording: p.screen_recording }
        }
        // The driver connection in use; whatever is still open when the wait ends is closed below.
        let mut open: Option<(Arc<dyn CuaDriverSessionLike>, Arc<dyn CuaDriverHostLike>)> = None;
        let outcome: Result<Option<BotComputerGuestDriverRecord>, BotComputerError> = async {
            let mut permissions = BotComputerGuestPermissions { accessibility: false, screen_recording: false };
            self.show_setup_step(BotComputerBuildStep::Permissions, Some(permissions));
            let (session, host) = self.open_guest_driver(&target, location, step.clone()).await.map_err(|_| {
                BotComputerError::new(BotComputerErrorCode::StartFailed, "The guest driver did not open.")
            })?;
            let adapter = SessionToolCallerAdapter::new(Arc::clone(&session), Some(step.clone()));
            open = Some((session, host));
            let perms = guest_driver_permissions_cancel(&adapter, true, Some(&step))
                .await
                .map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e))?;
            permissions = shared(perms);
            let deadline = self.now().saturating_add(self.deps.permission_wait_ms);
            while !(permissions.accessibility && permissions.screen_recording) {
                self.show_setup_step(BotComputerBuildStep::Permissions, Some(permissions));
                let rx = {
                    let inner = self.inner.lock().unwrap();
                    inner.permission_wait.as_ref().map(|wait| Arc::clone(&wait.wake))
                };
                let (tx, mut wait_rx) = oneshot::channel::<()>();
                if let Some(wake) = &rx {
                    *wake.lock().unwrap() = Some(tx);
                }
                {
                    let poll_ms = self.deps.permission_poll_ms.max(1);
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(poll_ms)) => {}
                        _ = &mut wait_rx => {}
                        () = step.cancelled() => {}
                    }
                }
                if let Some(wake) = &rx {
                    *wake.lock().unwrap() = None;
                }
                if signal.is_cancelled() {
                    return Err(setup_cancelled());
                }
                if skipping.is_cancelled() {
                    self.inner.lock().unwrap().element_control_note = Some(skipped_note.to_owned());
                    return Ok(None);
                }
                if self.now() > deadline {
                    self.inner.lock().unwrap().element_control_note =
                        Some("The permissions weren't allowed in time, so Bots act on the screen only.".to_owned());
                    return Ok(None);
                }
                permissions = shared(
                    guest_driver_permissions_cancel(&adapter, false, Some(&step))
                        .await
                        .map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e))?,
                );
            }
            self.show_setup_step(BotComputerBuildStep::Permissions, Some(permissions));
            close_guest_driver(open.take()).await;
            let ssh_to = self.guest_ssh_to(target.clone(), step.clone());
            let restart_cmd = guest_driver_restart_script(location);
            let restarted = ssh_to.run(&restart_cmd, Some(&format!("{password}\n")), None, 30_000).await?;
            if restarted.exit_code != Some(0) || restarted.timed_out {
                return Err(BotComputerError::new(
                    BotComputerErrorCode::StartFailed,
                    "The guest driver didn't restart.",
                ));
            }
            let (new_session, new_host) =
                self.open_guest_driver(&target, location, step.clone()).await.map_err(|_| {
                    BotComputerError::new(BotComputerErrorCode::StartFailed, "The guest driver did not open.")
                })?;
            let probe_adapter = SessionToolCallerAdapter::new(Arc::clone(&new_session), Some(step.clone()));
            open = Some((new_session, new_host));
            let probe = probe_guest_driver_cancel(&probe_adapter, Some(&step))
                .await
                .map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e))?;
            if skipping.is_cancelled() {
                self.inner.lock().unwrap().element_control_note = Some(skipped_note.to_owned());
                return Ok(None);
            }
            if !probe.ready {
                let reason =
                    probe.reason.map(|r| format!("{r:?}").to_ascii_lowercase()).unwrap_or_else(|| "unknown".to_owned());
                self.log(&format!("The guest driver probe did not pass ({reason})."), None);
                self.inner.lock().unwrap().element_control_note = Some(
                    "Aiden's helper in the base computer didn't pass its check, so Bots act on the screen only."
                        .to_owned(),
                );
                return Ok(None);
            }
            self.inner.lock().unwrap().element_control_note = None;
            Ok(Some(BotComputerGuestDriverRecord {
                version: aiden_computer_use::contract::CUA_DRIVER_VERSION.to_owned(),
                home: location.home.clone(),
                uid: location.uid,
            }))
        }
        .await;
        close_guest_driver(open.take()).await;
        let final_result = match outcome {
            Ok(done) => Ok(done),
            Err(err) => {
                if signal.is_cancelled() {
                    Err(setup_cancelled())
                } else if skipping.is_cancelled() {
                    self.inner.lock().unwrap().element_control_note = Some(skipped_note.to_owned());
                    Ok(None)
                } else {
                    self.log("Waiting for the guest driver's permissions did not finish.", Some(&err.message));
                    self.inner.lock().unwrap().element_control_note = Some(
                        "Aiden couldn't check the permissions in the base computer, so Bots act on the screen only."
                            .to_owned(),
                    );
                    Ok(None)
                }
            }
        };
        {
            let mut inner = self.inner.lock().unwrap();
            inner.permission_wait = None;
            inner.base_view = None;
        }
        self.emit(None);
        final_result
    }

    fn show_setup_step(&self, step: BotComputerBuildStep, permissions: Option<BotComputerGuestPermissions>) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.setup_state = Some(BotComputerSetupState::BuildingBase { step, permissions });
        }
        self.emit(None);
    }

    async fn install_guest_driver_hooks(
        &self,
        base: &BotComputerConnection,
        password: &str,
        signal: &CancelToken,
        location_state: Arc<Mutex<Option<GuestDriverLocation>>>,
    ) -> Result<(), BotComputerError> {
        self.inner.lock().unwrap().element_control_note = None;
        let Some(provider) = self.deps.guest_driver_executable.clone() else {
            return Ok(());
        };
        self.show_setup_step(BotComputerBuildStep::GuestDriver, None);
        let target = GuestSshTarget { host: base.ip.clone(), user: BOT_COMPUTER_GUEST_USER.to_owned() };
        let driver_path = match provider.resolve(Some(signal.clone())).await {
            Ok(path) => path,
            Err(_) => {
                if signal.is_cancelled() {
                    return Err(setup_cancelled());
                }
                self.log("Installing the guest driver did not finish; Bot computers act on the screen only.", None);
                self.inner.lock().unwrap().element_control_note = Some(
                    "Aiden couldn't install its helper in the base computer, so Bots act on the screen only."
                        .to_owned(),
                );
                return Ok(());
            }
        };
        let notice_path = self.deps.guest_driver_notice.as_ref().and_then(|notice| notice());
        let ssh_to = self.guest_ssh_to(target, signal.clone());
        let pin = Self::guest_driver_pin();
        struct InstallCtx<'a> {
            ssh_to: &'a GuestSshTo,
            driver_path: &'a str,
            notice_path: Option<&'a str>,
            pin: &'a GuestDriverPin,
            password: &'a str,
            cancel: &'a CancelToken,
        }
        #[async_trait]
        impl GuestDriverInstallContext for InstallCtx<'_> {
            async fn guest_ssh(
                &self,
                command: &str,
                stdin: Option<&str>,
                stdin_file: Option<&str>,
                timeout_ms: u64,
            ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
                self.ssh_to.run(command, stdin, stdin_file.map(Path::new), timeout_ms).await
            }
            fn driver_path(&self) -> &str {
                self.driver_path
            }
            fn notice_path(&self) -> Option<&str> {
                self.notice_path
            }
            fn pin(&self) -> &GuestDriverPin {
                self.pin
            }
            fn password(&self) -> &str {
                self.password
            }
            fn cancel(&self) -> Option<&CancelToken> {
                Some(self.cancel)
            }
        }
        let ctx = InstallCtx {
            ssh_to: &ssh_to,
            driver_path: &driver_path,
            notice_path: notice_path.as_deref(),
            pin: &pin,
            password,
            cancel: signal,
        };
        match install_guest_driver(&ctx, None).await {
            Ok(location) => {
                *location_state.lock().unwrap() = Some(location);
                Ok(())
            }
            Err(err) => {
                if signal.is_cancelled() {
                    return Err(setup_cancelled());
                }
                self.log(
                    "Installing the guest driver did not finish; Bot computers act on the screen only.",
                    Some(&err.message),
                );
                self.inner.lock().unwrap().element_control_note = Some(
                    "Aiden couldn't install its helper in the base computer, so Bots act on the screen only."
                        .to_owned(),
                );
                Ok(())
            }
        }
    }

    fn guest_driver_pin() -> GuestDriverPin {
        GuestDriverPin {
            version: aiden_computer_use::contract::CUA_DRIVER_VERSION.to_owned(),
            binary_sha256: aiden_computer_use::binary::CUA_DRIVER_BINARY_SHA256.to_owned(),
            signing_requirement: aiden_computer_use::binary::CUA_DRIVER_UPSTREAM_SIGNING_REQUIREMENT.to_owned(),
        }
    }

    async fn perform_element_control_setup(&self, signal: &CancelToken) -> Result<bool, BotComputerError> {
        self.copies_settled().await;
        let state = self.store.read().await.map_err(store_error)?;
        if !Self::ready(&state) {
            return Err(BotComputerError::new(
                BotComputerErrorCode::NotSetUp,
                "Set up Bot computers in Settings first.",
            ));
        }
        if guest_driver_ready(state.setup.guest_driver.as_ref().map(|g| g.version.as_str())) {
            return Ok(false);
        }
        let password = self.deps.secrets.get(BOT_COMPUTER_GUEST_PASSWORD_SECRET).await.map_err(store_error)?;
        let Some(password) = password.filter(|p| GUEST_PASSWORD_RE.is_match(p)) else {
            return Err(BotComputerError::new(
                BotComputerErrorCode::StartFailed,
                "Aiden doesn't have the base computer's password. Update the base to set up element control.",
            ));
        };
        self.show_setup_step(BotComputerBuildStep::GuestDriver, None);
        let mut record: Option<BotComputerGuestDriverRecord> = None;
        self.acquire_base_slot(signal).await?;
        let inner_result: Result<(), BotComputerError> = async {
            require_resources(
                self.deps.resources.as_ref(),
                ResourceNeeds {
                    dir: &self.deps.root,
                    disk_bytes: None,
                    memory_bytes: Some(BOT_COMPUTER_VM_MEMORY_BYTES),
                },
            )
            .await?;
            mkdir_0700(&self.dirs.base_shared)
                .map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e))?;
            let started = self
                .run_and_wait(
                    BOT_COMPUTER_BASE_VM,
                    &self.dirs.base_shared.to_string_lossy(),
                    "The base",
                    Some(signal),
                    true,
                    None,
                )
                .await?;
            let base = BotComputerConnection {
                vm_name: BOT_COMPUTER_BASE_VM.to_owned(),
                ip: started.ip.clone(),
                vnc: BotComputerVncEndpoint {
                    host: "127.0.0.1".to_owned(),
                    port: started.vnc_port,
                    password: started.password.clone(),
                },
                ssh: BotComputerSshEndpoint { host: started.ip.clone(), user: BOT_COMPUTER_GUEST_USER.to_owned() },
            };
            let location_state = Arc::new(Mutex::new(None));
            let driver_outcome: Result<Option<BotComputerGuestDriverRecord>, BotComputerError> = async {
                self.install_guest_driver_hooks(&base, &password, signal, Arc::clone(&location_state)).await?;
                let location = location_state.lock().unwrap().clone();
                if let Some(location) = location {
                    return self.await_grants(&base, &location, &password, signal, &password).await;
                }
                Ok(None)
            }
            .await;
            self.show_setup_step(BotComputerBuildStep::Provision, None);
            if let Err(err) = self.shut_down_base(BOT_COMPUTER_BASE_VM, None).await {
                self.log("The base didn't shut down cleanly after element control setup.", Some(&err.message));
                self.stop_vm(BOT_COMPUTER_BASE_VM, true, "the").await?;
            }
            record = driver_outcome?;
            Ok(())
        }
        .await;
        self.release_base_slot();
        inner_result?;
        let Some(record) = record else {
            return Ok(false);
        };
        let stored = record;
        self.store
            .update(|draft| {
                draft.setup.guest_driver = Some(stored.clone());
            })
            .await
            .map_err(store_error)?;
        Ok(guest_driver_ready(Some(stored.version.as_str())))
    }

    async fn build_and_install_base(
        &self,
        mode: &str,
        target: &str,
        ipsw: &str,
        signal: &CancelToken,
    ) -> Result<Option<BotComputerGuestDriverRecord>, BotComputerError> {
        struct DriverState {
            base: Option<BotComputerConnection>,
            location: Arc<Mutex<Option<GuestDriverLocation>>>,
            result: Arc<Mutex<Option<BotComputerGuestDriverRecord>>>,
        }
        self.show_setup_step(BotComputerBuildStep::Create, None);
        let key_env = guest_ssh_environment(&self.deps.env, &self.dirs.home);
        mkdir_0700(&self.dirs.home).map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e))?;
        let public_key = ensure_key_pair(
            &self.ssh_paths,
            key_env,
            self.deps.keygen_command.as_deref(),
            self.deps.run_process.as_ref(),
            Some(signal.clone()),
        )
        .await?;
        mkdir_0700(&self.dirs.base_shared).map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e))?;
        let stored = self
            .deps
            .secrets
            .get(BOT_COMPUTER_GUEST_PASSWORD_SECRET)
            .await
            .map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e))?;
        let guest_password = stored.filter(|p| GUEST_PASSWORD_RE.is_match(p));
        let driver_state = Arc::new(Mutex::new(DriverState {
            base: None,
            location: Arc::new(Mutex::new(None)),
            result: Arc::new(Mutex::new(None)),
        }));
        let dirs = Arc::clone(&self.dirs);
        let host_for_deps = self.clone();
        struct BuildDeps<'a> {
            host: &'a BotComputerHostService,
            target: &'a str,
            ipsw: &'a str,
            public_key: &'a str,
            guest_password: Option<&'a str>,
            signal: &'a CancelToken,
            driver_state: Arc<Mutex<DriverState>>,
            dirs: Arc<Dirs>,
        }
        #[async_trait]
        impl BaseBuildDependencies for BuildDeps<'_> {
            async fn delete_vm(&self) -> Result<(), BotComputerError> {
                self.host.delete_vm(self.target).await
            }
            async fn create(&self) -> Result<(), BotComputerError> {
                let result = self
                    .host
                    .lume(
                        LumeCommand::Create {
                            name: self.target.to_owned(),
                            ipsw: self.ipsw.to_owned(),
                            unattended: "tahoe".to_owned(),
                        },
                        3 * 60 * 60_000,
                        Some(self.signal),
                        None,
                        false,
                    )
                    .await?;
                if result.exit_code == Some(0) {
                    return Ok(());
                }
                let tail = tail_chars(&result.stderr, 600);
                self.host.log(&format!("lume create failed: {tail}"), None);
                if BotComputerHostService::failure_kind(&result) == LumeErrorKind::VmLimit {
                    return Err(BotComputerHostService::start_failure(LumeErrorKind::VmLimit, "The base"));
                }
                Err(BotComputerError::new(
                    BotComputerErrorCode::LumeFailed,
                    "Installing macOS on the base computer failed. Choose Set up to try again.",
                ))
            }
            async fn start(&self) -> Result<String, BotComputerError> {
                let started = self
                    .host
                    .run_and_wait(
                        self.target,
                        &self.dirs.base_shared.to_string_lossy(),
                        "The base",
                        Some(self.signal),
                        true,
                        None,
                    )
                    .await?;
                let base = BotComputerConnection {
                    vm_name: self.target.to_owned(),
                    ip: started.ip.clone(),
                    vnc: BotComputerVncEndpoint {
                        host: "127.0.0.1".to_owned(),
                        port: started.vnc_port,
                        password: started.password.clone(),
                    },
                    ssh: BotComputerSshEndpoint { host: started.ip.clone(), user: BOT_COMPUTER_GUEST_USER.to_owned() },
                };
                let location_state = Arc::new(Mutex::new(None));
                {
                    let mut guard = self.driver_state.lock().unwrap();
                    guard.base = Some(base.clone());
                    guard.location = location_state;
                }
                Ok(started.ip)
            }
            fn provision_context(&self, ip: &str) -> Box<dyn ProvisionContext> {
                let location_state = Arc::clone(&self.driver_state.lock().unwrap().location);
                let result_state = Arc::clone(&self.driver_state.lock().unwrap().result);
                let hooks: Arc<Hooks> = Arc::new(Hooks {
                    host: self.host.clone(),
                    base: self.driver_state.lock().unwrap().base.clone().unwrap(),
                    signal: self.signal.clone(),
                    location_state,
                    result_state,
                });
                Box::new(HostProvisionContext {
                    host: self.host.clone(),
                    vm_name: self.target.to_owned(),
                    ip: ip.to_owned(),
                    public_key: self.public_key.to_owned(),
                    guest_password: self.guest_password.map(str::to_owned),
                    signal: self.signal.clone(),
                    hooks,
                })
            }
            async fn stop(&self) -> Result<(), BotComputerError> {
                self.host.stop_vm(self.target, true, "the").await.map(|_| ())
            }
            async fn remove_ipsw(&self) -> Result<(), BotComputerError> {
                self.host.downloader.remove().await;
                Ok(())
            }
            fn on_step(&self, phase: &str, detail: Option<ProvisionStepId>) {
                if matches!(detail, Some(ProvisionStepId::GuestDriver) | Some(ProvisionStepId::Permissions)) {
                    return;
                }
                let step = match phase {
                    "create" => BotComputerBuildStep::Create,
                    _ => BotComputerBuildStep::Provision,
                };
                self.host.show_setup_step(step, None);
            }
            fn cancel(&self) -> Option<&CancelToken> {
                Some(self.signal)
            }
        }
        struct Hooks {
            host: BotComputerHostService,
            base: BotComputerConnection,
            signal: CancelToken,
            location_state: Arc<Mutex<Option<GuestDriverLocation>>>,
            result_state: Arc<Mutex<Option<BotComputerGuestDriverRecord>>>,
        }
        #[async_trait]
        impl ProvisionGuestDriver for Hooks {
            async fn install(&self, password: &str) -> Result<(), BotComputerError> {
                self.host
                    .install_guest_driver_hooks(&self.base, password, &self.signal, Arc::clone(&self.location_state))
                    .await
            }
            async fn grant(&self, password: &str) -> Result<(), BotComputerError> {
                let location = self.location_state.lock().unwrap().clone();
                if let Some(location) = location {
                    let copy = self.base.clone();
                    let granted = self.host.await_grants(&copy, &location, password, &self.signal, password).await?;
                    match granted {
                        Some(record) => {
                            *self.result_state.lock().unwrap() = Some(record);
                            Ok(())
                        }
                        None => Ok(()),
                    }
                } else {
                    Ok(())
                }
            }
        }
        struct HostProvisionContext {
            host: BotComputerHostService,
            vm_name: String,
            ip: String,
            public_key: String,
            guest_password: Option<String>,
            signal: CancelToken,
            hooks: Arc<Hooks>,
        }
        #[async_trait]
        impl ProvisionContext for HostProvisionContext {
            async fn lume_ssh(&self, command: &str, timeout_seconds: u32) -> Result<LumeSshOutput, BotComputerError> {
                let result = self
                    .host
                    .lume(
                        LumeCommand::Ssh {
                            name: self.vm_name.clone(),
                            command: command.to_owned(),
                            timeout_seconds: Some(timeout_seconds),
                        },
                        u64::from(timeout_seconds + 15) * 1_000,
                        Some(&self.signal),
                        None,
                        false,
                    )
                    .await?;
                Ok(LumeSshOutput { exit_code: result.exit_code, stdout: result.stdout, stderr: result.stderr })
            }
            async fn guest_ssh(
                &self,
                command: &str,
                stdin: Option<&str>,
                timeout_ms: u64,
            ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
                let env = guest_ssh_environment(&self.host.deps.env, &self.host.dirs.home);
                let target = GuestSshTarget { host: self.ip.clone(), user: BOT_COMPUTER_GUEST_USER.to_owned() };
                run_ssh_command(
                    &target,
                    command,
                    GuestCommandOptions {
                        timeout_ms,
                        max_output_bytes: 64 * 1024,
                        cancel: Some(self.signal.clone()),
                        stdin: stdin.map(str::to_owned),
                        stdin_file: None,
                    },
                    &self.host.ssh_paths,
                    env,
                    self.host.deps.ssh_command.as_deref(),
                    self.host.deps.run_process.as_ref(),
                )
                .await
            }
            async fn stop_base(&self) -> Result<(), BotComputerError> {
                self.host.shut_down_base(&self.vm_name, Some(&self.signal)).await
            }
            fn public_key(&self) -> &str {
                &self.public_key
            }
            async fn write_known_host(&self, host_public_key: &str) -> Result<(), BotComputerError> {
                write_known_host(&self.host.ssh_paths, host_public_key)
            }
            fn new_password(&self) -> String {
                self.guest_password.clone().unwrap_or_else(|| generate_guest_password(32))
            }
            async fn store_password(&self, password: &str) -> Result<(), BotComputerError> {
                self.host
                    .deps
                    .secrets
                    .set(BOT_COMPUTER_GUEST_PASSWORD_SECRET, password)
                    .await
                    .map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e))
            }
            fn guest_driver(&self) -> Option<&dyn ProvisionGuestDriver> {
                Some(self.hooks.as_ref())
            }
            fn cancel(&self) -> Option<&CancelToken> {
                Some(&self.signal)
            }
        }
        let deps = BuildDeps {
            host: self,
            target,
            ipsw,
            public_key: &public_key,
            guest_password: guest_password.as_deref(),
            signal,
            driver_state: Arc::clone(&driver_state),
            dirs,
        };
        let _ = host_for_deps;
        build_base_vm(&deps).await?;
        if mode == "update" {
            self.delete_vm(BOT_COMPUTER_BASE_VM).await?;
            self.lume_or_throw(
                LumeCommand::Clone {
                    source: BOT_COMPUTER_STAGING_BASE_VM.to_owned(),
                    target: BOT_COMPUTER_BASE_VM.to_owned(),
                },
                600_000,
                "Aiden couldn't swap in the new base.",
                None,
            )
            .await?;
            self.delete_vm(BOT_COMPUTER_STAGING_BASE_VM).await?;
        }
        Ok(driver_state.lock().unwrap().result.lock().unwrap().clone())
    }

    async fn perform_setup(&self, mode: &str, signal: &CancelToken) -> Result<(), BotComputerError> {
        let target = if mode == "setup" { BOT_COMPUTER_BASE_VM } else { BOT_COMPUTER_STAGING_BASE_VM };
        self.copies_settled().await;
        self.invocation().await?;
        if self.occupied() == 0 {
            require_resources(
                self.deps.resources.as_ref(),
                ResourceNeeds {
                    dir: &self.deps.root,
                    disk_bytes: None,
                    memory_bytes: Some(BOT_COMPUTER_VM_MEMORY_BYTES),
                },
            )
            .await?;
        }
        let total_bytes = self.deps.image.bytes;
        {
            let mut inner = self.inner.lock().unwrap();
            inner.setup_state = Some(BotComputerSetupState::Downloading {
                received_bytes: self.downloader.partial_bytes(),
                total_bytes,
            });
        }
        self.emit(None);
        let host_progress = self.clone();
        let on_progress: Arc<dyn Fn(RestoreImageProgress) + Send + Sync> = Arc::new(move |progress| {
            {
                let mut inner = host_progress.inner.lock().unwrap();
                inner.setup_state = Some(match progress.phase {
                    RestoreImagePhase::Verifying => BotComputerSetupState::Verifying,
                    RestoreImagePhase::Downloading => BotComputerSetupState::Downloading {
                        received_bytes: progress.received_bytes,
                        total_bytes: progress.total_bytes,
                    },
                });
            }
            host_progress.emit(None);
        });
        let ipsw = self.downloader.download(Some(on_progress)).await?;
        if signal.is_cancelled() {
            return Err(setup_cancelled());
        }
        {
            let ipsw_text = ipsw.to_string_lossy().into_owned();
            self.store
                .update(|draft| {
                    draft.setup.ipsw_path = Some(ipsw_text);
                })
                .await
                .map_err(store_error)?;
        }
        self.acquire_base_slot(signal).await?;
        let result: Result<Option<BotComputerGuestDriverRecord>, BotComputerError> = async {
            require_resources(
                self.deps.resources.as_ref(),
                ResourceNeeds {
                    dir: &self.deps.root,
                    disk_bytes: None,
                    memory_bytes: Some(BOT_COMPUTER_VM_MEMORY_BYTES),
                },
            )
            .await?;
            self.build_and_install_base(mode, target, &ipsw.to_string_lossy(), signal).await
        }
        .await;
        self.release_base_slot();
        let guest_driver = result?;
        let build = self.deps.image.build.clone();
        let version = self.deps.image.version.clone();
        self.store
            .update(|draft| {
                draft.setup = crate::store::BotComputersSetupRecord {
                    base_build: Some(build.clone()),
                    base_version: Some(version.clone()),
                    ipsw_path: None,
                    guest_driver: guest_driver.clone(),
                };
            })
            .await
            .map_err(store_error)?;
        self.inner.lock().unwrap().setup_state = None;
        if let Some(on_ready) = &self.deps.on_setup_ready {
            on_ready();
        }
        Ok(())
    }

    fn spawn_setup(
        &self,
        mode: &'static str,
    ) -> Result<tokio::sync::watch::Receiver<Option<Result<(), BotComputerError>>>, BotComputerError> {
        {
            let inner = self.inner.lock().unwrap();
            if let Some(task) = &inner.setup_task {
                return Ok(task.result.clone());
            }
        }
        self.ensure_supported()?;
        if self.inner.lock().unwrap().shutting_down {
            return Err(BotComputerError::new(BotComputerErrorCode::Busy, "Aiden is quitting."));
        }
        let cancel = CancelToken::new();
        let (tx, rx) = tokio::sync::watch::channel(None);
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(task) = &inner.setup_task {
                return Ok(task.result.clone());
            }
            inner.setup_abort = Some(cancel.clone());
            inner.setup_task = Some(SetupShared { cancel: cancel.clone(), result: rx.clone() });
        }
        let host = self.clone();
        spawn_detached(async move {
            let res: Result<(), BotComputerError> = async {
                match host.perform_setup(mode, &cancel).await {
                    Ok(()) => {
                        if mode == "setup" {
                            let state = host.store.read().await.ok();
                            let element_control = state
                                .and_then(|s| {
                                    s.setup.guest_driver.map(|g| guest_driver_ready(Some(g.version.as_str())))
                                })
                                .unwrap_or(false);
                            if let Some(analytics) = &host.deps.analytics_set_up {
                                analytics(element_control);
                            }
                        }
                        Ok(())
                    }
                    Err(err) => {
                        let resumable = host.downloader.partial_bytes() > 0 || host.downloader.final_path().exists();
                        let cancelled = err.code == BotComputerErrorCode::Cancelled;
                        let ready = host.store.read().await.ok().is_some_and(|state| Self::ready(&state));
                        {
                            let mut inner = host.inner.lock().unwrap();
                            if cancelled && (ready || !resumable) {
                                inner.setup_state = None;
                            } else {
                                let message = if cancelled {
                                    "Set up was cancelled. Choose Set up to continue where it stopped.".to_owned()
                                } else {
                                    failure_message(&err)
                                };
                                inner.setup_state = Some(BotComputerSetupState::Failed { message, resumable });
                            }
                        }
                        if !cancelled {
                            host.log("Bot computer setup failed.", Some(&err.message));
                            Err(err)
                        } else {
                            Ok(())
                        }
                    }
                }
            }
            .await;
            {
                let mut inner = host.inner.lock().unwrap();
                inner.setup_task = None;
                inner.setup_abort = None;
            }
            host.emit(None);
            let _ = tx.send(Some(res));
        });
        Ok(rx)
    }

    fn spawn_element_control_setup(
        &self,
    ) -> Result<tokio::sync::watch::Receiver<Option<Result<(), BotComputerError>>>, BotComputerError> {
        {
            let inner = self.inner.lock().unwrap();
            if let Some(task) = &inner.setup_task {
                return Ok(task.result.clone());
            }
        }
        self.ensure_supported()?;
        if self.inner.lock().unwrap().shutting_down {
            return Err(BotComputerError::new(BotComputerErrorCode::Busy, "Aiden is quitting."));
        }
        let cancel = CancelToken::new();
        let (tx, rx) = tokio::sync::watch::channel(None);
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(task) = &inner.setup_task {
                return Ok(task.result.clone());
            }
            inner.setup_abort = Some(cancel.clone());
            inner.setup_task = Some(SetupShared { cancel: cancel.clone(), result: rx.clone() });
        }
        let host = self.clone();
        spawn_detached(async move {
            let res: Result<(), BotComputerError> = async {
                let added = host.perform_element_control_setup(&cancel).await;
                match added {
                    Ok(added) => {
                        if added && let Some(analytics) = &host.deps.analytics_set_up {
                            analytics(true);
                        }
                    }
                    Err(err) => {
                        let cancelled = err.code == BotComputerErrorCode::Cancelled;
                        let mut inner = host.inner.lock().unwrap();
                        inner.element_control_note = if cancelled {
                            None
                        } else {
                            let message = format!("Element control wasn't set up: {}", failure_message(&err));
                            Some(message.chars().take(300).collect())
                        };
                        drop(inner);
                        if !cancelled {
                            host.log("Setting up element control failed.", Some(&err.message));
                        }
                    }
                }
                Ok(())
            }
            .await;
            {
                let mut inner = host.inner.lock().unwrap();
                inner.setup_state = None;
                inner.setup_task = None;
                inner.setup_abort = None;
            }
            host.emit(None);
            let _ = tx.send(Some(res));
        });
        Ok(rx)
    }

    pub fn requirements(&self) -> BotComputersRequirements {
        BotComputersRequirements {
            download_bytes: self.deps.image.bytes,
            base_disk_bytes: BOT_COMPUTER_BASE_SIZE_BYTES,
            setup_free_bytes: self.deps.image.bytes + BOT_COMPUTER_BASE_DISK_RESERVE_BYTES,
            memory_per_computer_bytes: BOT_COMPUTER_VM_MEMORY_BYTES,
            base_version: self.deps.image.version.clone(),
        }
    }

    pub async fn status(&self) -> Result<BotComputersStatus, BotComputerError> {
        let state = self.store.read().await.map_err(store_error)?;
        let free_disk_bytes = self.deps.resources.free_disk_bytes(&self.deps.root).await.ok();
        let setup = self.current_setup(&state);
        let computers: Vec<BotComputerStatus> =
            state.computers.iter().map(|(bot_id, record)| self.computer_status(bot_id, record, &state)).collect();
        let disk_used_bytes = self.disk_used().await;
        Ok(BotComputersStatus {
            setup,
            settings: state.settings,
            disk_used_bytes,
            free_disk_bytes,
            computers,
            requirements: self.requirements(),
        })
    }

    async fn disk_used(&self) -> u64 {
        {
            let inner = self.inner.lock().unwrap();
            if let Some((at, bytes)) = inner.disk_cache
                && self.now().saturating_sub(at) < DISK_CACHE_MS
            {
                return bytes;
            }
        }
        let bytes = if self.deps.root.exists() { allocated_bytes(&self.deps.root, 20_000) } else { 0 };
        self.inner.lock().unwrap().disk_cache = Some((self.now(), bytes));
        bytes
    }

    pub async fn base_ready(&self) -> bool {
        self.support().ok && self.store.read().await.ok().is_some_and(|s| Self::ready(&s))
    }

    pub async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus> {
        let state = self.store.read().await.ok()?;
        let record = state.computers.get(bot_id)?;
        Some(self.computer_status(bot_id, record, &state))
    }

    /// Explicit user-triggered Set up (builds the base computer only). With a working base it
    /// retries the update beside it, never rebuilding in place the base the Bots' computers use.
    pub async fn set_up(&self) -> Result<(), BotComputerError> {
        let has_setup_task = self.inner.lock().unwrap().setup_task.is_some();
        let ready = self.store.read().await.map(|s| Self::ready(&s)).unwrap_or(false);
        if !has_setup_task && ready {
            return self.update_base().await;
        }
        let rx = self.spawn_setup("setup")?;
        let mut rx = rx;
        wait_result(&mut rx).await
    }

    pub fn cancel_set_up(&self) {
        let (abort, task_cancel) = {
            let inner = self.inner.lock().unwrap();
            (inner.setup_abort.clone(), inner.setup_task.as_ref().map(|t| t.cancel.clone()))
        };
        if let Some(abort) = abort {
            abort.cancel();
        } else if let Some(cancel) = task_cancel {
            cancel.cancel();
        }
        self.downloader.cancel();
    }

    pub async fn update_base(&self) -> Result<(), BotComputerError> {
        let state = self.store.read().await.map_err(store_error)?;
        if !Self::ready(&state) {
            let rx = self.spawn_setup("setup")?;
            let mut rx = rx;
            return wait_result(&mut rx).await;
        }
        if state.setup.base_build.as_deref() == Some(self.deps.image.build.as_str()) {
            return Ok(());
        }
        let rx = self.spawn_setup("update")?;
        let mut rx = rx;
        wait_result(&mut rx).await
    }

    pub async fn remove_everything(&self) -> Result<(), BotComputerError> {
        let host = self.clone();
        host.in_turn(None, || async {
            let host = self.clone();
            host.cancel_set_up();
            let setup_rx = {
                let inner = host.inner.lock().unwrap();
                inner.setup_task.as_ref().map(|t| t.result.clone())
            };
            if let Some(mut rx) = setup_rx {
                let _ = wait_result(&mut rx).await;
            }
            let ids: Vec<String> = host.inner.lock().unwrap().runtimes.keys().cloned().collect();
            let mut stops = Vec::new();
            for bot_id in &ids {
                let h = host.clone();
                let id = bot_id.clone();
                stops.push(tokio::spawn(async move {
                    let _ = h.stop_computer(&id, BotComputerStopReason::Quit).await;
                }));
            }
            for stop in stops {
                let _ = stop.await;
            }
            if host.dirs.vms.exists() {
                match host.lume(LumeCommand::List, 30_000, None, None, false).await {
                    Ok(listed) if listed.exit_code == Some(0) => {
                        if let Ok(vms) = parse_lume_vm_list(&listed.stdout) {
                            for info in vms {
                                if (is_aiden_vm_name(&info.name) || info.name == BOT_COMPUTER_STAGING_BASE_VM)
                                    && let Err(err) = host.delete_vm(&info.name).await
                                {
                                    host.log("Deleting a VM did not finish.", Some(&err.message));
                                }
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) => host.log("Listing VMs before removal did not finish.", Some(&err.message)),
                }
            }
            host.downloader.remove().await;
            for dir in host.dirs.all() {
                let _ = std::fs::remove_dir_all(dir);
            }
            for file in [&host.ssh_paths.private_key, &host.ssh_paths.public_key, &host.ssh_paths.known_hosts] {
                let _ = std::fs::remove_file(file);
            }
            host.deps
                .secrets
                .delete_family(BOT_COMPUTER_SECRET_FAMILY)
                .await
                .map_err(|e| BotComputerError::new(BotComputerErrorCode::Invalid, e))?;
            host.store.clear().await.map_err(store_error)?;
            let control = {
                let mut inner = host.inner.lock().unwrap();
                inner.runtimes.clear();
                inner.stale.clear();
                inner.setup_state = None;
                inner.control.clone()
            };
            for bot_id in &ids {
                control.forget(bot_id);
            }
            host.emit(None);
            if let Some(on_removed) = &host.deps.on_removed {
                on_removed();
            }
            Ok(())
        })
        .await
    }

    pub async fn update_settings(
        &self,
        patch: BotComputersSettingsPatch,
    ) -> Result<BotComputersSettings, BotComputerError> {
        if let Some(max_running) = patch.max_running
            && max_running != 1
            && max_running != 2
        {
            return Err(BotComputerError::new(
                BotComputerErrorCode::Invalid,
                "At most one or two Bot computers can run at once.",
            ));
        }
        if let Some(idle) = patch.idle_stop_minutes
            && !crate::shared::BOT_COMPUTER_IDLE_STOP_CHOICES.contains(&idle)
        {
            return Err(BotComputerError::new(
                BotComputerErrorCode::Invalid,
                "Choose one of the offered idle stop times.",
            ));
        }
        let updated = self
            .store
            .update(|draft| {
                if let Some(max_running) = patch.max_running {
                    draft.settings.max_running = max_running;
                }
                if let Some(idle) = patch.idle_stop_minutes {
                    draft.settings.idle_stop_minutes = idle;
                }
            })
            .await
            .map_err(store_error)?;
        if patch.idle_stop_minutes.is_some() {
            let running: Vec<String> = {
                let inner = self.inner.lock().unwrap();
                inner
                    .runtimes
                    .iter()
                    .filter(|(_, entry)| entry.state == BotComputerRunState::Running)
                    .map(|(bot_id, _)| bot_id.clone())
                    .collect()
            };
            for bot_id in running {
                self.arm_idle(&bot_id, updated.settings.idle_stop_minutes);
            }
        }
        self.wake_slot_waiters();
        self.emit(None);
        Ok(updated.settings)
    }

    pub async fn give(&self, bot_id: &str) -> Result<BotComputerStatus, BotComputerError> {
        self.ensure_supported()?;
        let host = self.clone();
        host.in_turn(Some(bot_id), || async {
            let host = self.clone();
            let state = host.store.read().await.map_err(store_error)?;
            if let Some(existing) = state.computers.get(bot_id) {
                return Ok(host.computer_status(bot_id, existing, &state));
            }
            if !Self::ready(&state) {
                return Err(BotComputerError::new(
                    BotComputerErrorCode::NotSetUp,
                    "Set up Bot computers in Settings first.",
                ));
            }
            if host.inner.lock().unwrap().setup_task.is_some() {
                return Err(BotComputerError::new(
                    BotComputerErrorCode::Busy,
                    "Wait for the base computer to finish updating.",
                ));
            }
            let record = host.copying_base(host.clone_from_base(bot_id, &state)).await?;
            let next = host
                .store
                .update(|draft| {
                    draft.computers.insert(bot_id.to_owned(), record.clone());
                })
                .await
                .map_err(store_error)?;
            host.inner.lock().unwrap().stale.remove(bot_id);
            host.emit(Some(bot_id));
            Ok(host.computer_status(bot_id, &record, &next))
        })
        .await
    }

    pub async fn reset(&self, bot_id: &str) -> Result<BotComputerStatus, BotComputerError> {
        self.ensure_supported()?;
        let host = self.clone();
        host.in_turn(Some(bot_id), || async {
            let host = self.clone();
            let state = host.store.read().await.map_err(store_error)?;
            let Some(record) = state.computers.get(bot_id).cloned() else {
                return Err(BotComputerError::new(
                    BotComputerErrorCode::NoComputer,
                    format!("{} doesn't have a computer yet.", host.name(bot_id).await),
                ));
            };
            if !Self::ready(&state) {
                return Err(BotComputerError::new(
                    BotComputerErrorCode::NotSetUp,
                    "Set up Bot computers in Settings first.",
                ));
            }
            if host.inner.lock().unwrap().setup_task.is_some() {
                return Err(BotComputerError::new(
                    BotComputerErrorCode::Busy,
                    "Wait for the base computer to finish updating.",
                ));
            }
            let fresh = host
                .copying_base(async {
                    host.stop_computer(bot_id, BotComputerStopReason::Person).await?;
                    host.delete_vm(&record.vm_name).await?;
                    host.clone_from_base(bot_id, &state).await
                })
                .await?;
            let next = host
                .store
                .update(|draft| {
                    draft.computers.insert(bot_id.to_owned(), fresh.clone());
                })
                .await
                .map_err(store_error)?;
            host.inner.lock().unwrap().stale.remove(bot_id);
            host.emit(Some(bot_id));
            Ok(host.computer_status(bot_id, &fresh, &next))
        })
        .await
    }

    pub async fn delete_for_bot(&self, bot_id: &str) -> Result<(), BotComputerError> {
        let host = self.clone();
        host.in_turn(Some(bot_id), || async {
            let host = self.clone();
            if let Err(err) = host.stop_computer(bot_id, BotComputerStopReason::Quit).await {
                host.log("Stopping a deleted Bot's computer did not finish.", Some(&err.message));
            }
            let record = host.store.read().await.map_err(store_error)?.computers.get(bot_id).cloned();
            match &record {
                Some(rec) => host.delete_vm(&rec.vm_name).await?,
                None => match bot_computer_vm_name(bot_id) {
                    Ok(vm_name) => {
                        if let Err(err) = host.delete_vm(&vm_name).await {
                            host.log("Deleting a VM no record names did not finish.", Some(&err.message));
                        }
                    }
                    Err(err) => host.log("Deleting a VM no record names did not finish.", Some(&err)),
                },
            }
            if record.is_some() {
                host.store
                    .update(|draft| {
                        draft.computers.shift_remove(bot_id);
                    })
                    .await
                    .map_err(store_error)?;
            }
            let (control, activity) = {
                let mut inner = host.inner.lock().unwrap();
                if let Some(entry) = inner.runtimes.get(bot_id)
                    && let Some(cancel) = &entry.cancel_idle
                {
                    cancel.cancel();
                }
                inner.runtimes.remove(bot_id);
                inner.stale.remove(bot_id);
                (inner.control.clone(), inner.activity.clone())
            };
            control.forget(bot_id);
            activity.set(bot_id, None);
            host.emit(Some(bot_id));
            Ok(())
        })
        .await
    }

    /// Ensure a Bot's computer is running (ONLY called for tool, routine, viewer, or sign-in).
    pub async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.ensure_running_with_progress(bot_id, reason, cancel, None).await
    }

    /// [`Self::ensure_running`] forwarding start progress to `on_progress`.
    pub async fn ensure_running_with_progress(
        &self,
        bot_id: &str,
        _reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        loop {
            while let Some(gate) = self.starts_held(bot_id) {
                Self::until_done(gate, cancel.as_ref()).await?;
            }
            if self.inner.lock().unwrap().shutting_down {
                return Err(BotComputerError::new(BotComputerErrorCode::Busy, "Aiden is quitting."));
            }
            self.ensure_supported()?;
            let record = self.require_record(bot_id).await?;
            if self.inner.lock().unwrap().stale.contains(bot_id) {
                return Err(BotComputerError::new(
                    BotComputerErrorCode::Stale,
                    format!(
                        "{} computer didn't finish being made. Reset it in the Bot's profile.",
                        self.possessive(bot_id).await
                    ),
                ));
            }
            enum Check {
                Stopping(tokio::sync::watch::Receiver<Option<Result<(), BotComputerError>>>),
                Running(BotComputerConnection),
                StopFirst,
                Joining(Arc<SharedStart>, bool),
                Fresh,
            }
            let check = {
                let mut inner = self.inner.lock().unwrap();
                let entry = inner.runtimes.entry(bot_id.to_owned()).or_default();
                if let Some(stopping) = &entry.stopping {
                    Check::Stopping(stopping.result.clone())
                } else if entry.state == BotComputerRunState::Running && entry.connection.is_some() {
                    Check::Running(entry.connection.clone().unwrap())
                } else if entry.state == BotComputerRunState::Running {
                    Check::StopFirst
                } else if let Some(start) = &entry.start {
                    let aborted = start.cancel.is_cancelled();
                    Check::Joining(Arc::clone(start), aborted)
                } else {
                    Check::Fresh
                }
            };
            match check {
                Check::Stopping(mut rx) => {
                    // The VM is still shutting down: starting it now would race its stop.
                    wait_result(&mut rx).await?;
                    continue;
                }
                Check::Running(conn) => {
                    self.touch(bot_id);
                    return Ok(conn);
                }
                Check::StopFirst => {
                    self.stop_computer(bot_id, BotComputerStopReason::Person).await?;
                    continue;
                }
                Check::Joining(start, aborted) => {
                    if aborted {
                        let mut rx = start.result.clone();
                        let _ = wait_result(&mut rx).await;
                        continue;
                    }
                    if self.starts_held(bot_id).is_some() {
                        continue;
                    }
                    return Self::join_start(start, cancel, on_progress).await;
                }
                Check::Fresh => {}
            }
            if self.starts_held(bot_id).is_some() {
                continue;
            }
            let start_cancel = CancelToken::new();
            let (tx, rx) = tokio::sync::watch::channel(None);
            let start = Arc::new(SharedStart {
                cancel: start_cancel.clone(),
                callers: Mutex::new(0),
                progress: Mutex::new(Vec::new()),
                result: rx,
            });
            {
                let mut inner = self.inner.lock().unwrap();
                let entry = inner.runtimes.entry(bot_id.to_owned()).or_default();
                if entry.start.is_some() {
                    continue;
                }
                entry.start = Some(Arc::clone(&start));
            }
            let host = self.clone();
            let bot = bot_id.to_owned();
            let start_for_task = Arc::clone(&start);
            spawn_detached(async move {
                let res = host.start_computer(bot.clone(), record, Arc::clone(&start_for_task), start_cancel).await;
                {
                    let mut inner = host.inner.lock().unwrap();
                    if let Some(entry) = inner.runtimes.get_mut(&bot)
                        && entry.start.as_ref().is_some_and(|s| Arc::ptr_eq(s, &start_for_task))
                    {
                        entry.start = None;
                    }
                }
                let _ = tx.send(Some(res));
            });
            return Self::join_start(start, cancel, on_progress).await;
        }
    }

    pub fn running_connection(&self, bot_id: &str) -> Option<BotComputerConnection> {
        let inner = self.inner.lock().unwrap();
        inner
            .runtimes
            .get(bot_id)
            .filter(|e| e.state == BotComputerRunState::Running)
            .and_then(|e| e.connection.clone())
    }

    pub fn touch(&self, bot_id: &str) {
        {
            let mut inner = self.inner.lock().unwrap();
            let Some(entry) = inner.runtimes.get_mut(bot_id) else {
                return;
            };
            if entry.state != BotComputerRunState::Running {
                return;
            }
            entry.last_used_at = Some(self.now());
        }
        let host = self.clone();
        let bot = bot_id.to_owned();
        spawn_detached(async move {
            if let Ok(state) = host.store.read().await {
                let still_running = host.inner.lock().unwrap().runtimes.get(&bot).map(|e| e.state)
                    == Some(BotComputerRunState::Running);
                if still_running {
                    host.arm_idle(&bot, state.settings.idle_stop_minutes);
                }
            }
        });
    }

    pub async fn stop(&self, bot_id: &str, reason: BotComputerStopReason) -> Result<(), BotComputerError> {
        self.stop_computer(bot_id, reason).await
    }

    pub async fn run_guest_command(
        &self,
        bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        let connection = self.ensure_running(bot_id, BotComputerStartReason::Tool, cancel.clone()).await?;
        {
            let mut inner = self.inner.lock().unwrap();
            let entry = inner.runtimes.entry(bot_id.to_owned()).or_default();
            entry.leases += 1;
        }
        let env = guest_ssh_environment(&self.deps.env, &self.dirs.home);
        let result = run_ssh_command(
            &GuestSshTarget { host: connection.ssh.host.clone(), user: connection.ssh.user.clone() },
            command,
            GuestCommandOptions { timeout_ms, max_output_bytes, cancel, stdin: None, stdin_file: None },
            &self.ssh_paths,
            env,
            self.deps.ssh_command.as_deref(),
            self.deps.run_process.as_ref(),
        )
        .await;
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(entry) = inner.runtimes.get_mut(bot_id) {
                entry.leases = entry.leases.saturating_sub(1);
            }
        }
        self.touch(bot_id);
        result
    }

    /// The guest driver lane for this Bot's computer (when its base passed the probe).
    pub async fn guest_driver(&self, bot_id: &str) -> Option<Arc<dyn CuaDriverHostFactory>> {
        let record = self.store.read().await.ok()?.computers.get(bot_id).cloned()?;
        let driver = record.guest_driver.as_ref()?;
        if !guest_driver_ready(Some(driver.version.as_str())) {
            return None;
        }
        let location = GuestDriverLocation { home: driver.home.clone(), uid: driver.uid };
        Some(Arc::new(LazyGuestDriverFactory { host: self.clone(), bot_id: bot_id.to_owned(), location }))
    }

    pub async fn set_up_element_control(&self) -> Result<(), BotComputerError> {
        let rx = self.spawn_element_control_setup()?;
        let mut rx = rx;
        wait_result(&mut rx).await
    }

    pub fn check_permissions(&self) {
        let wake = {
            let inner = self.inner.lock().unwrap();
            inner.permission_wait.as_ref().map(|wait| Arc::clone(&wait.wake))
        };
        if let Some(wake) = wake
            && let Some(tx) = wake.lock().unwrap().take()
        {
            let _ = tx.send(());
        }
    }

    pub fn skip_permissions(&self) {
        let (wake, skipping) = {
            let inner = self.inner.lock().unwrap();
            inner.permission_wait.as_ref().map(|wait| (Arc::clone(&wait.wake), wait.skipping.clone())).unzip()
        };
        if let Some(skipping) = skipping {
            skipping.cancel();
        }
        if let Some(wake) = wake
            && let Some(tx) = wake.lock().unwrap().take()
        {
            let _ = tx.send(());
        }
    }

    pub fn base_view(&self) -> Option<BotComputerConnection> {
        self.inner.lock().unwrap().base_view.clone()
    }

    pub async fn reconcile(&self) -> Result<(), BotComputerError> {
        if !self.support().ok || !self.dirs.vms.exists() {
            return Ok(());
        }
        let state = self.store.read().await.map_err(store_error)?;
        let listed = self.lume(LumeCommand::List, 30_000, None, None, false).await?;
        if listed.exit_code != Some(0) {
            let tail = tail_chars(&listed.stderr, 600);
            self.log(&format!("lume ls failed: {tail}"), None);
            return Ok(());
        }
        let vms = parse_lume_vm_list(&listed.stdout)
            .map_err(|err| BotComputerError::new(BotComputerErrorCode::LumeFailed, err))?;
        let by_name: HashMap<String, LumeVmInfo> = vms.iter().map(|info| (info.name.clone(), info.clone())).collect();
        for info in &vms {
            if !(is_aiden_vm_name(&info.name) || info.name == BOT_COMPUTER_STAGING_BASE_VM) {
                continue;
            }
            if self.vms_in_use().await.contains(&info.name) {
                continue;
            }
            if info.state == LumeVmState::Running
                && let Err(err) = self.stop_vm(&info.name, true, "the").await
            {
                self.log("Stopping an orphaned VM did not finish.", Some(&err.message));
            }
            if info.state == LumeVmState::Provisioning
                && info.stale == Some(true)
                && (info.name == BOT_COMPUTER_BASE_VM || info.name == BOT_COMPUTER_STAGING_BASE_VM)
            {
                if let Err(err) = self.delete_vm(&info.name).await {
                    self.log("Deleting an interrupted base did not finish.", Some(&err.message));
                }
                if info.name == BOT_COMPUTER_BASE_VM && !Self::ready(&state) {
                    self.inner.lock().unwrap().setup_state = Some(BotComputerSetupState::Failed {
                        message: "Set up was interrupted. Choose Set up to try again.".to_owned(),
                        resumable: true,
                    });
                }
            }
        }
        let has_setup_task = self.inner.lock().unwrap().setup_task.is_some();
        if Self::ready(&state) && !by_name.contains_key(BOT_COMPUTER_BASE_VM) && !has_setup_task {
            self.store
                .update(|draft| {
                    draft.setup = crate::store::BotComputersSetupRecord::default();
                })
                .await
                .map_err(store_error)?;
        }
        {
            let mut inner = self.inner.lock().unwrap();
            for (bot_id, record) in &state.computers {
                let info = by_name.get(&record.vm_name);
                let is_stale = match info {
                    None => true,
                    Some(info) => info.state == LumeVmState::Provisioning && info.stale == Some(true),
                };
                if is_stale {
                    inner.stale.insert(bot_id.clone());
                } else {
                    inner.stale.remove(bot_id);
                }
            }
        }
        self.emit(None);
        Ok(())
    }

    pub fn begin_quit(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.shutting_down = true;
        inner.quitting.cancel();
    }

    pub async fn shutdown(&self, timeout_ms: u64) {
        self.begin_quit();
        self.cancel_set_up();
        self.wake_slot_waiters();
        let ids: Vec<String> = self.inner.lock().unwrap().runtimes.keys().cloned().collect();
        let mut handles = Vec::new();
        for id in ids {
            let host = self.clone();
            handles.push(tokio::spawn(async move {
                let _ = host.stop_computer(&id, BotComputerStopReason::Quit).await;
            }));
        }
        let setup_rx = self.inner.lock().unwrap().setup_task.as_ref().map(|t| t.result.clone());
        if let Some(mut rx) = setup_rx {
            handles.push(tokio::spawn(async move {
                let _ = wait_result(&mut rx).await;
            }));
        }
        let join_all = async move {
            for handle in handles {
                let _ = handle.await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_millis(timeout_ms), join_all).await;
        let inner = self.inner.lock().unwrap();
        for entry in inner.runtimes.values() {
            if let Some(cancel) = &entry.cancel_idle {
                cancel.cancel();
            }
        }
    }
}

struct GuestSshTo {
    host: BotComputerHostService,
    target: GuestSshTarget,
    signal: CancelToken,
}

impl GuestSshTo {
    async fn run(
        &self,
        command: &str,
        stdin: Option<&str>,
        stdin_file: Option<&Path>,
        timeout_ms: u64,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        let env = guest_ssh_environment(&self.host.deps.env, &self.host.dirs.home);
        run_ssh_command(
            &self.target,
            command,
            GuestCommandOptions {
                timeout_ms,
                max_output_bytes: 64 * 1024,
                cancel: Some(self.signal.clone()),
                stdin: stdin.map(str::to_owned),
                stdin_file: stdin_file.map(Path::to_path_buf),
            },
            &self.host.ssh_paths,
            env,
            self.host.deps.ssh_command.as_deref(),
            self.host.deps.run_process.as_ref(),
        )
        .await
    }
}

struct LazyGuestDriverFactory {
    host: BotComputerHostService,
    bot_id: String,
    location: GuestDriverLocation,
}

#[async_trait]
impl CuaDriverHostFactory for LazyGuestDriverFactory {
    async fn create_host(
        &self,
        cancel: CancellationToken,
    ) -> Result<Arc<dyn CuaDriverHostLike>, aiden_computer_use::contract::CuaDriverError> {
        struct LazyBridge {
            host: BotComputerHostService,
            bot_id: String,
            location: GuestDriverLocation,
        }
        #[async_trait]
        impl GuestDriverBridgeProvider for LazyBridge {
            async fn bridge(&self) -> Result<GuestDriverBridgeCommand, String> {
                let connection = self
                    .host
                    .ensure_running(&self.bot_id, BotComputerStartReason::Tool, None)
                    .await
                    .map_err(|e| e.message)?;
                let target = GuestSshTarget { host: connection.ssh.host.clone(), user: connection.ssh.user.clone() };
                guest_driver_ssh_bridge(
                    &target,
                    &self.location,
                    &self.host.ssh_paths,
                    guest_ssh_environment(&self.host.deps.env, &self.host.dirs.home),
                    self.host.deps.ssh_command.as_deref(),
                )
                .map_err(|e| e.message)
            }
        }
        let bridge = Arc::new(LazyBridge {
            host: self.host.clone(),
            bot_id: self.bot_id.clone(),
            location: self.location.clone(),
        });
        let opening = CancelToken::new();
        let connect = self.host.deps.guest_driver_host.create_host_with_bridge(bridge, Some(opening.clone()));
        tokio::pin!(connect);
        tokio::select! {
            host = &mut connect => host,
            () = cancel.cancelled() => {
                opening.cancel();
                connect.await
            }
        }
        .map_err(|message| aiden_computer_use::contract::CuaDriverError::new("connection_failed", message))
    }
}

async fn close_guest_driver(open: Option<(Arc<dyn CuaDriverSessionLike>, Arc<dyn CuaDriverHostLike>)>) {
    if let Some((session, host)) = open {
        let _ = session.close().await;
        let _ = host.shutdown().await;
    }
}

fn linked_cancel(a: &CancelToken, b: &CancelToken) -> CancelToken {
    let target = CancelToken::new();
    if a.is_cancelled() || b.is_cancelled() {
        target.cancel();
        return target;
    }
    for source in [a.clone(), b.clone()] {
        let target = target.clone();
        spawn_detached(async move {
            source.cancelled().await;
            target.cancel();
        });
    }
    target
}

fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    text.chars().skip(count - max).collect()
}

fn mkdir_0700(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub(crate) fn spawn_detached<F: std::future::Future<Output = ()> + Send + 'static>(fut: F) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else {
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
            if let Ok(rt) = rt {
                rt.block_on(fut);
            }
        });
    }
}

async fn wait_settled(mut rx: tokio::sync::watch::Receiver<Option<()>>) {
    loop {
        if rx.borrow().is_some() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

async fn wait_result<T: Clone>(
    rx: &mut tokio::sync::watch::Receiver<Option<Result<T, BotComputerError>>>,
) -> Result<T, BotComputerError> {
    loop {
        if let Some(res) = rx.borrow().as_ref() {
            return res.clone();
        }
        if rx.changed().await.is_err() {
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "The task ended without a result."));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(platform: &str, arch: &str, version: Option<&str>) -> HostPlatformInfo {
        HostPlatformInfo::from_host_os(platform, arch, version, PathBuf::from("/tmp/aiden-bot-computers"))
    }

    #[test]
    fn only_an_apple_silicon_mac_on_a_new_enough_macos_hosts_bot_computers() {
        for (platform, arch) in [("darwin", "arm64"), ("macos", "aarch64")] {
            let ok = info(platform, arch, Some("26.0.1"));
            assert!(ok.supported && ok.unsupported_reason.is_none(), "{platform}/{arch}");
            let old = info(platform, arch, Some("15.6"));
            assert!(!old.supported);
            assert_eq!(old.unsupported_reason, Some(BotComputerUnsupportedReason::HostOs));
            let unknown = info(platform, arch, None);
            assert_eq!(unknown.unsupported_reason, Some(BotComputerUnsupportedReason::HostOs));
        }
        for (platform, arch) in [("linux", "x86_64"), ("linux", "aarch64"), ("darwin", "x64"), ("macos", "x86_64")] {
            let refused = info(platform, arch, Some("27.0"));
            assert!(!refused.supported, "{platform}/{arch} must not host Bot computers");
            assert_eq!(refused.unsupported_reason, Some(BotComputerUnsupportedReason::Platform));
        }
    }
}
