//! What the Bot-computer host needs from the rest of Aiden, each behind a trait so tests bring a
//! fake Lume, fake ssh and fake tunnels (`BotComputerHostDependencies` in `host.ts`).

use aiden_core::{Clock as _, SystemClock};
use async_trait::async_trait;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::bounded_process::CancelToken;
use crate::control::BotComputerControlRegistry;
use crate::guest_driver::{GuestDriverHostFactory, SshGuestDriverHostFactory};
use crate::lume_binary::{SystemLumeVerifyDeps, resolve_lume_installation};
use crate::lume_cli::{LumeCommand, LumeInvocation, LumeRunResult, RunLumeOptions, run_lume};
use crate::release::host_macos_supports_bot_computers;
use crate::resources::BotComputerResourceProbe;
use crate::restore_image_download::{DiskSpaceProbe, RestoreImageFetcher, RestoreImageSpec};
use crate::screen_tunnel::GuestVncTunnelOpener;
use crate::sessions::BotComputerActivity;
use crate::shared::BotComputerUnsupportedReason;
use crate::ssh::{ProcessRunner, SystemProcessRunner};
use crate::types::BotComputerError;
use crate::vnc_exposure::vnc_reachable_beyond_loopback;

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

pub(super) fn default_schedule(callback: Arc<dyn Fn() + Send + Sync>, ms: u64) -> ScheduleCancel {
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
}

impl HostPlatformInfo {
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
        Self { supported, unsupported_reason, data_dir }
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

pub(super) struct ResourceDiskProbe(pub(super) Arc<dyn BotComputerResourceProbe>);

#[async_trait]
impl DiskSpaceProbe for ResourceDiskProbe {
    async fn free_disk_bytes(&self, dir: &Path) -> u64 {
        self.0.free_disk_bytes(dir).await.unwrap_or(0)
    }
}

/// Saves the note each migrated Bot gets. It fails when the note was not saved, and the Bot is tried
/// again on the next launch (`onMacosComputerMigrated`).
#[async_trait]
pub trait MigrationNoteWriter: Send + Sync {
    async fn write(&self, bot_id: &str, note: &str) -> Result<(), String>;
}

type Callback = Arc<dyn Fn() + Send + Sync>;

/// Every dependency of [`super::BotComputerHostService`].
pub struct BotComputerHostDependencies {
    /// `<userData>/bot-computers`.
    pub root: PathBuf,
    pub lume_resolver: Arc<dyn LumeResolver>,
    pub lume_runner: Arc<dyn LumeRunner>,
    pub support: Arc<dyn Fn() -> HostSupport + Send + Sync>,
    /// Refuse Set up and Update base, so nothing is downloaded or built, and refuse to make, change or
    /// start a computer, so one that an earlier Aiden set up stays off. Status, stopping, deleting and
    /// Remove everything keep working, and what is saved stays as it is.
    pub set_up_off: bool,
    pub bot_computer_dir: Arc<dyn BotComputerDirProvider>,
    pub bot_name: Option<Arc<dyn BotNameProvider>>,
    pub secrets: Arc<dyn BotComputerSecrets>,
    pub env: BTreeMap<String, String>,
    pub resources: Arc<dyn BotComputerResourceProbe>,
    pub image: RestoreImageSpec,
    /// HTTP transport override for the Debian image (tests pass a fake fetch).
    pub fetcher: Option<Arc<dyn RestoreImageFetcher>>,
    pub now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// Idle timers; tests drive them by hand.
    pub schedule: Scheduler,
    /// Poll gap while a VM starts or stops.
    pub poll_interval_ms: u64,
    pub start_timeout_ms: u64,
    /// How long a start that failed after `lume run` keeps watching for the VM to come up, to turn
    /// it off: Lume's detached run can return first.
    pub launch_settle_ms: u64,
    pub ssh_command: Option<String>,
    pub keygen_command: Option<String>,
    pub keyscan_command: Option<String>,
    pub run_process: Arc<dyn ProcessRunner>,
    pub vnc_exposed: Arc<dyn VncExposureProbe>,
    /// Opens the loopback tunnel to a guest's screen; `None` uses the system ssh.
    pub vnc_tunnel: Option<Arc<dyn GuestVncTunnelOpener>>,
    pub control: Option<BotComputerControlRegistry>,
    pub activity: Option<BotComputerActivity>,
    /// The vendored Linux arm64 `cua-driver`. Without it bases are made for the screen lane only.
    pub guest_driver_executable: Option<Arc<dyn GuestDriverExecutableProvider>>,
    /// `cua-driver`'s licence notice, copied beside the driver in the guest.
    pub guest_driver_notice: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    pub guest_driver_host: Arc<dyn GuestDriverHostFactory>,
    pub on_setup_ready: Option<Callback>,
    /// Remove everything, or the removal of the old macOS computers, finished.
    pub on_removed: Option<Callback>,
    pub migration_notes: Option<Arc<dyn MigrationNoteWriter>>,
    pub analytics_set_up: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    pub log: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

impl BotComputerHostDependencies {
    /// Production defaults; the desktop fills secrets, Lume paths, resources, the guest driver and
    /// callbacks before calling [`super::BotComputerHostService::from_deps`].
    pub fn new(root: PathBuf) -> Self {
        Self {
            lume_resolver: Arc::new(SystemLumeResolver::current()),
            lume_runner: Arc::new(SystemLumeRunner),
            support: Arc::new(HostSupport::supported),
            set_up_off: false,
            bot_computer_dir: Arc::new(DefaultBotComputerDirProvider { root: root.clone() }),
            bot_name: None,
            secrets: Arc::new(UnconfiguredBotComputerSecrets),
            env: BTreeMap::new(),
            resources: Arc::new(UnconfiguredResourceProbe),
            image: RestoreImageSpec::default(),
            fetcher: None,
            now_ms: Arc::new(|| u64::try_from(SystemClock::default().now_ms()).unwrap_or(0)),
            schedule: Arc::new(default_schedule),
            poll_interval_ms: 1_000,
            start_timeout_ms: 240_000,
            launch_settle_ms: 10_000,
            ssh_command: None,
            keygen_command: None,
            keyscan_command: None,
            run_process: Arc::new(SystemProcessRunner),
            vnc_exposed: Arc::new(SystemVncExposureProbe),
            vnc_tunnel: None,
            control: None,
            activity: None,
            guest_driver_executable: None,
            guest_driver_notice: None,
            guest_driver_host: Arc::new(SshGuestDriverHostFactory),
            on_setup_ready: None,
            on_removed: None,
            migration_notes: None,
            analytics_set_up: None,
            log: None,
            root,
        }
    }
}
