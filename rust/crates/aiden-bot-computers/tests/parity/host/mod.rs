//! What `main/services/bot-computers/host.test.ts` checks, one part of the host per file.
//! The real host against fakes ([`fakes`]) of Lume, ssh, the download, the screen tunnel and the
//! guest driver.

mod computers;
mod driver;
mod fakes;
mod launches;
mod leases;
mod migration;
mod pool;
mod running;
mod screens;
mod set_up;
mod workspaces;

use aiden_bot_computers::bounded_process::{BoundedProcessOptions, BoundedProcessResult, CancelToken};
use aiden_bot_computers::guest_driver::{
    GuestDriverBridgeCommand, GuestDriverBridgeProvider, GuestDriverHostFactory, SshGuestDriverHostFactory,
};
use aiden_bot_computers::host::{
    BotComputerDirProvider, BotComputerHostDependencies, BotComputerHostService, BotComputerSecrets, BotNameProvider,
    DefaultBotComputerDirProvider, DeleteComputerOptions, GuestDriverExecutableProvider, HostSupport, LumeResolver,
    LumeRunner, MigrationNoteWriter, ScheduleCancel, Scheduler, VncExposureProbe,
};
use aiden_bot_computers::lume_cli::{
    LumeCommand, LumeInvocation, LumeLinuxVm, LumeRun, LumeRunResult, RunLumeOptions, lume_args,
};
use aiden_bot_computers::resources::BotComputerResourceProbe;
use aiden_bot_computers::restore_image_download::{RestoreImageFetcher, RestoreImageSpec};
use aiden_bot_computers::screen_tunnel::{GuestVncTunnel, GuestVncTunnelOpener};
use aiden_bot_computers::shared::{
    BOT_COMPUTER_SET_UP_OFF, BOT_COMPUTER_SHARED_ID, BotComputerAssignTarget, BotComputerController,
    BotComputerDefaultMode, BotComputerKind, BotComputerRunState, BotComputerSetupState, BotComputerUnsupportedReason,
    BotComputerVmStatus, BotComputersSettingsPatch,
};
use aiden_bot_computers::ssh::{GuestSshTarget, ProcessRunner};
use aiden_bot_computers::types::{
    BOT_COMPUTER_GUEST_PASSWORD_SECRET, BOT_COMPUTER_LINUX_MIGRATION_BOT_NOTE, BotComputerConnection, BotComputerError,
    BotComputerErrorCode, BotComputerStartReason, BotComputerStopReason, BotComputerTakeOverSource,
};
use aiden_bot_computers::vm_names::{
    BOT_COMPUTER_BASE_VM, BOT_COMPUTER_SHARED_VM, BOT_COMPUTER_STAGING_BASE_VM, bot_computer_vm_name,
    bot_computer_workspace_dir_name,
};
use aiden_computer_use::contract::{CUA_DRIVER_TOOL_SCHEMA, CUA_DRIVER_VERSION, CuaDriverError, CuaDriverToolInfo};
use aiden_computer_use::driver::{CuaDriverCallOptions, CuaDriverHostLike, CuaDriverSessionLike};
use async_trait::async_trait;
use fakes::*;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const GIB: u64 = 1024 * 1024 * 1024;
const PLENTY_OF_DISK: u64 = 10_000_000_000_000;
const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKfakeHostKeyForAidenBotComputerTests0123456789";
const NEWER_HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOtherInstallMakesItsOwnHostKeyForAidenTests987654";
const TEST_PUBLIC_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAidenKeyForBotComputerProvisioningTests012345678 aiden\n";
const NOT_VENDORED: &str = "The pinned Lume helper has not been vendored. Run npm run bot-computers:vendor.";
/// What Lume 0.8 prints when this Mac already runs as many VMs as it can.
const VM_LIMIT_TEXT: &str = "[2026-10-21T09:14:03Z] ERROR: Failed to start VM name=aiden-bot-7d793037a0760186 error=Error Domain=VZErrorDomain Code=6 \"The virtual machine failed to start.\" UserInfo={NSLocalizedFailure=The virtual machine failed to start., NSLocalizedFailureReason=The number of virtual machines exceeds the limit. The maximum supported number of active virtual machines has been reached.}\nError: The virtual machine failed to start.\n";
/// `fixtures/lume-error-low-disk.txt`, shortened.
const LOW_DISK_TEXT: &str = "Error: Not enough free space on host volume / to run aiden-bot-5d41402abc4b2a76: its writable disks need 2 GB (2147483648 bytes) free, 512 MB (536870912 bytes) is available.\n";

fn restore_image() -> Vec<u8> {
    b"fake Debian disk image for host tests\n".repeat(64)
}

fn newer_image() -> Vec<u8> {
    b"a newer fake Debian disk image for host tests\n".repeat(80)
}

fn pin(build: &str, version: &str, bytes: &[u8]) -> RestoreImageSpec {
    RestoreImageSpec {
        version: version.to_owned(),
        build: build.to_owned(),
        url: format!("https://cloud.debian.org/test/debian-{build}.raw"),
        bytes: bytes.len() as u64,
        sha256: Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect(),
    }
}

/// The image every test starts with.
fn debian_pin() -> RestoreImageSpec {
    pin("25G83", "26.6.2", &restore_image())
}

/// The one a later Aiden release ships.
fn newer_pin(bytes: &[u8]) -> RestoreImageSpec {
    pin("25H5", "26.7", bytes)
}

fn wall_ms() -> u64 {
    u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap()
}

fn last<T>(items: &[T]) -> Option<&T> {
    items.last()
}

async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/* ───────────────────────────── harness ───────────────────────────── */

#[derive(Default)]
struct Events {
    ready: AtomicUsize,
    removed: AtomicUsize,
}

struct IdleEntry {
    callback: Arc<dyn Fn() + Send + Sync>,
    ms: u64,
    cancelled: AtomicBool,
}

impl IdleEntry {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn callback(&self) {
        (self.callback)();
    }
}

/// Everything the hosts of one test share: a relaunch is a new host over the same storage.
#[derive(Clone)]
struct Shared {
    _tmp: Arc<TempDir>,
    dir: PathBuf,
    root: PathBuf,
    lume: FakeLume,
    secrets: Arc<FakeSecrets>,
    names: Arc<FakeNames>,
    notes: Arc<FakeNotes>,
    tunnels: Arc<FakeTunnels>,
    fetcher: Arc<FakeFetcher>,
    ssh_calls: Arc<Mutex<Vec<SshCall>>>,
    ssh_hook: Arc<Mutex<Option<SshHook>>>,
    ssh_fail: Arc<Mutex<Option<SshFails>>>,
    ssh_stdout: Arc<Mutex<Option<SshOutput>>>,
    idle: Arc<Mutex<Vec<Arc<IdleEntry>>>>,
    events: Arc<Events>,
    clock: Arc<AtomicU64>,
}

impl Shared {
    fn new() -> Self {
        let tmp = Arc::new(tempfile::tempdir().unwrap());
        // Resolved, so a path the host resolves compares equal.
        let dir = tmp.path().canonicalize().unwrap();
        let root = dir.join("bot-computers");
        Self {
            lume: FakeLume::new(root.join("vms")),
            _tmp: tmp,
            dir,
            root,
            secrets: Arc::default(),
            names: Arc::default(),
            notes: Arc::default(),
            tunnels: Arc::default(),
            fetcher: Arc::default(),
            ssh_calls: Arc::default(),
            ssh_hook: Arc::default(),
            ssh_fail: Arc::default(),
            ssh_stdout: Arc::default(),
            idle: Arc::default(),
            events: Arc::default(),
            clock: Arc::new(AtomicU64::new(1_000_000_000)),
        }
    }
}

/// What a test changes about a host.
#[derive(Clone, Default)]
struct Overrides {
    resources: Option<Arc<dyn BotComputerResourceProbe>>,
    fetcher: Option<Arc<dyn RestoreImageFetcher>>,
    support: Option<HostSupport>,
    bot_computer_dir: Option<Arc<dyn BotComputerDirProvider>>,
    vnc_exposed: Option<Arc<dyn VncExposureProbe>>,
    vnc_tunnel: Option<Arc<dyn GuestVncTunnelOpener>>,
    lume_error: Option<BotComputerError>,
    image: Option<RestoreImageSpec>,
    driver: Option<Arc<FakeDriver>>,
    driver_executable: Option<Result<String, String>>,
    driver_notice: Option<String>,
    analytics: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    launch_settle_ms: Option<u64>,
    set_up_off: bool,
}

fn build_host(shared: &Shared, spec: &Overrides) -> BotComputerHostService {
    let idle = Arc::clone(&shared.idle);
    let schedule: Scheduler = Arc::new(move |callback, ms| {
        let entry = Arc::new(IdleEntry { callback, ms, cancelled: AtomicBool::new(false) });
        idle.lock().unwrap().push(Arc::clone(&entry));
        ScheduleCancel::new(Arc::new(move || entry.cancelled.store(true, Ordering::SeqCst)))
    });
    let (clock, ready, removed) = (Arc::clone(&shared.clock), Arc::clone(&shared.events), Arc::clone(&shared.events));
    let support = spec.support.unwrap_or_else(HostSupport::supported);
    let notice = spec.driver_notice.clone();
    // Anything Lume shouldn't be told must not reach it.
    let env = [("LANG", "en_US.UTF-8"), ("AIDEN_SECRET", "/must/not/pass/through"), ("LUME_TELEMETRY_ENABLED", "true")];
    let deps = BotComputerHostDependencies {
        lume_resolver: Arc::new(FakeResolver(spec.lume_error.clone())),
        lume_runner: Arc::new(shared.lume.clone()),
        support: Arc::new(move || support),
        set_up_off: spec.set_up_off,
        bot_computer_dir: spec
            .bot_computer_dir
            .clone()
            .unwrap_or_else(|| Arc::new(DefaultBotComputerDirProvider { root: shared.dir.clone() })),
        bot_name: Some(Arc::clone(&shared.names) as _),
        secrets: Arc::clone(&shared.secrets) as _,
        env: env.map(|(name, value)| (name.to_owned(), value.to_owned())).into(),
        resources: spec.resources.clone().unwrap_or_else(|| Arc::new(FnProbe::plenty())),
        image: spec.image.clone().unwrap_or_else(debian_pin),
        fetcher: Some(spec.fetcher.clone().unwrap_or_else(|| Arc::clone(&shared.fetcher) as _)),
        now_ms: Arc::new(move || clock.load(Ordering::SeqCst)),
        schedule,
        poll_interval_ms: 20,
        start_timeout_ms: 20_000,
        launch_settle_ms: spec.launch_settle_ms.unwrap_or(10_000),
        run_process: Arc::new(FakeProcessRunner(shared.clone())),
        vnc_exposed: spec.vnc_exposed.clone().unwrap_or_else(|| Arc::new(FlagExposure::default())),
        vnc_tunnel: Some(spec.vnc_tunnel.clone().unwrap_or_else(|| Arc::clone(&shared.tunnels) as _)),
        guest_driver_executable: spec
            .driver_executable
            .clone()
            .map(|executable| Arc::new(FakeExecutable(executable)) as _),
        guest_driver_notice: Some(Arc::new(move || notice.clone())),
        guest_driver_host: match &spec.driver {
            Some(driver) => Arc::new(FakeDriverFactory(Arc::clone(driver))),
            None => Arc::new(SshGuestDriverHostFactory),
        },
        on_setup_ready: Some(Arc::new(move || {
            ready.ready.fetch_add(1, Ordering::SeqCst);
        })),
        on_removed: Some(Arc::new(move || {
            removed.removed.fetch_add(1, Ordering::SeqCst);
        })),
        migration_notes: Some(Arc::clone(&shared.notes) as _),
        analytics_set_up: spec.analytics.clone(),
        ..BotComputerHostDependencies::new(shared.root.clone())
    };
    BotComputerHostService::from_deps(deps).unwrap()
}

#[derive(Clone)]
pub(crate) struct Harness {
    shared: Shared,
    host: BotComputerHostService,
    spec: Overrides,
    relaunched: Arc<Mutex<Vec<BotComputerHostService>>>,
}

impl Harness {
    fn new(spec: Overrides) -> Self {
        let shared = Shared::new();
        Self { host: build_host(&shared, &spec), shared, spec, relaunched: Arc::default() }
    }

    fn dir(&self) -> &Path {
        &self.shared.dir
    }

    fn root(&self) -> &Path {
        &self.shared.root
    }

    fn config(&self) -> std::sync::MutexGuard<'_, FakeConfig> {
        self.shared.lume.config.lock().unwrap()
    }

    fn advance(&self, ms: u64) {
        self.shared.clock.fetch_add(ms, Ordering::SeqCst);
    }

    fn calls(&self) -> Vec<LoggedCall> {
        self.shared.lume.calls()
    }

    fn cli_calls(&self) -> Vec<LoggedCall> {
        self.calls().into_iter().filter(|call| call.kind == "cli").collect()
    }

    fn ops(&self) -> Vec<String> {
        self.cli_calls().into_iter().filter_map(|call| call.op).collect()
    }

    fn ssh_calls(&self) -> Vec<SshCall> {
        self.shared.ssh_calls.lock().unwrap().clone()
    }

    /// Runs before each guest command.
    fn on_ssh(&self, hook: impl Fn(&[String]) -> BoxFuture<'static, ()> + Send + Sync + 'static) {
        *self.shared.ssh_hook.lock().unwrap() = Some(Arc::new(hook));
    }

    /// Runs before each Bot name is looked up.
    fn on_name(&self, hook: impl Fn(&str) -> BoxFuture<'static, ()> + Send + Sync + 'static) {
        *self.shared.names.hook.lock().unwrap() = Some(Arc::new(hook));
    }

    /// Every download asked for, by URL.
    fn fetches(&self) -> Vec<String> {
        self.shared.fetcher.urls.lock().unwrap().clone()
    }

    fn serve(&self, url: &str, bytes: &[u8]) {
        self.shared.fetcher.served.lock().unwrap().insert(url.to_owned(), bytes.to_vec());
    }

    fn vm_running(&self, vm_name: &str) -> bool {
        self.shared.lume.is_running(vm_name)
    }

    fn vm_pid(&self, vm_name: &str) -> Option<u64> {
        self.shared.lume.vm_pid(vm_name)
    }

    fn vm_names(&self) -> Vec<String> {
        self.shared.lume.vm_names()
    }

    /// An earlier Aiden left this VM behind, off, with some disk used.
    fn leave_vm(&self, name: &str, os: &'static str) {
        self.shared.lume.add(name, os, HOST_KEY.to_owned(), &[1; 64 * 1024]);
    }

    /// The saved state, as it is on disk.
    fn saved(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.root().join("state.json")).unwrap()).unwrap()
    }

    fn save(&self, state: &Value) {
        std::fs::create_dir_all(self.root()).unwrap();
        std::fs::write(self.root().join("state.json"), state.to_string()).unwrap();
    }

    /// A Bot's folder on a computer whose folder is Aiden's.
    fn workspace(&self, computer_id: &str, bot_id: &str) -> PathBuf {
        let bots = self.root().join("computers").join(computer_id).join("Computer").join("bots");
        bots.join(bot_computer_workspace_dir_name(bot_id).unwrap())
    }

    fn last_active_idle(&self) -> Option<Arc<IdleEntry>> {
        self.shared.idle.lock().unwrap().iter().rev().find(|entry| !entry.is_cancelled()).cloned()
    }

    fn relaunch_with(&self, change: impl FnOnce(&mut Overrides)) -> BotComputerHostService {
        let mut spec = self.spec.clone();
        change(&mut spec);
        let host = build_host(&self.shared, &spec);
        self.relaunched.lock().unwrap().push(host.clone());
        host
    }

    fn relaunch_default(&self) -> BotComputerHostService {
        self.relaunch_with(|_| {})
    }

    async fn cleanup(&self) {
        self.host.shutdown(Duration::from_secs(5)).await;
        let relaunched = self.relaunched.lock().unwrap().clone();
        for host in relaunched {
            host.shutdown(Duration::from_secs(5)).await;
        }
    }
}

/// For the integration tests, which put the tools and the viewer on top of a real host.
impl Harness {
    pub(crate) fn integration_default() -> Self {
        Self::new(Overrides::default())
    }

    pub(crate) fn service(&self) -> BotComputerHostService {
        self.host.clone()
    }

    pub(crate) fn base_dir(&self) -> PathBuf {
        self.shared.dir.clone()
    }

    pub(crate) fn vms_root(&self) -> PathBuf {
        self.shared.root.join("vms")
    }

    pub(crate) fn home_dir(&self) -> PathBuf {
        self.shared.root.join("home")
    }

    pub(crate) fn lume_cli_calls(&self) -> Vec<(String, Vec<String>, BTreeMap<String, String>)> {
        self.cli_calls().into_iter().map(|call| (call.op.unwrap_or_default(), call.args, call.env)).collect()
    }

    pub(crate) fn run_calls_for(&self, vm_name: &str) -> Vec<Vec<String>> {
        let runs = call_op(&self.cli_calls(), "run").into_iter();
        runs.filter(|call| call.name.as_deref() == Some(vm_name)).map(|call| call.args).collect()
    }

    /// The password of the last screen a guest was told to start, over ssh's stdin.
    pub(crate) fn guest_vnc_password(&self) -> Option<String> {
        let calls = self.ssh_calls();
        let screen = calls.iter().rfind(|call| call.script().contains("tigervncpasswd"))?;
        screen.stdin.as_deref().map(|stdin| stdin.trim().to_owned())
    }

    pub(crate) async fn shutdown(&self) {
        self.cleanup().await;
    }
}

async fn with_host<F, Fut>(overrides: Overrides, run: F)
where
    F: FnOnce(Harness) -> Fut,
    Fut: Future<Output = ()>,
{
    let context = Harness::new(overrides);
    run(context.clone()).await;
    context.cleanup().await;
    check_lume_calls(&context);
}

/// Whatever a test did, every Lume call named Aiden's storage with telemetry off, and no VM got this
/// Mac's sound, clipboard or an open screen server.
fn check_lume_calls(context: &Harness) {
    let (storage, home) = (context.root().join("vms"), context.root().join("home"));
    for call in context.cli_calls() {
        let op = call.op.clone().unwrap();
        for (name, value) in
            [("LUME_TELEMETRY_ENABLED", "false"), ("LUME_UPDATE_CHECK", "false"), ("HOME", home.to_str().unwrap())]
        {
            assert_eq!(call.env.get(name).map(String::as_str), Some(value), "{op}: {name}");
        }
        assert!(!call.env.contains_key("AIDEN_SECRET"), "{op} is told only what it needs");
        let stores: &[&str] = if op == "clone" { &["--source-storage", "--dest-storage"] } else { &["--storage"] };
        for option in stores {
            assert_eq!(arg_after(&call, option), storage.to_str(), "{op} names Aiden's storage");
        }
        if op == "run" {
            for flag in ["--no-audio-device", "--no-clipboard-device"] {
                assert!(call.args.iter().any(|arg| arg == flag), "every VM starts with {flag}");
            }
            assert!(!call.args.iter().any(|arg| arg == "--clipboard" || arg == "--vnc-password"));
            assert_eq!(arg_after(&call, "--vnc"), Some("disabled"), "Lume's screen server stays off");
        }
    }
}

/// Sets up, and gives each Bot its own computer, as most tests want.
async fn set_up(context: &Harness) {
    context.host.set_up().await.unwrap();
    assert!(is_ready(&context.host).await);
    dedicated(context).await;
}

/// Sets up with the default: Bots share one computer.
async fn set_up_shared(context: &Harness) {
    context.host.set_up().await.unwrap();
    assert!(is_ready(&context.host).await);
}

async fn dedicated(context: &Harness) {
    let mode = Some(BotComputerDefaultMode::Dedicated);
    let patch = BotComputersSettingsPatch { default_computer_mode: mode, ..Default::default() };
    context.host.update_settings(patch).await.unwrap();
}

async fn is_ready(host: &BotComputerHostService) -> bool {
    matches!(host.status().await.unwrap().setup, BotComputerSetupState::Ready { .. })
}

async fn start(host: &BotComputerHostService, bot_id: &str) -> Result<BotComputerConnection, BotComputerError> {
    host.ensure_running(bot_id, BotComputerStartReason::Tool, None).await
}

fn assert_code<T>(outcome: Result<T, BotComputerError>, code: BotComputerErrorCode) {
    match outcome {
        Ok(_) => panic!("expected {code:?}, but it worked"),
        Err(failed) => assert_eq!(failed.code, code, "{}", failed.message),
    }
}

/// Deletes a computer the way Settings does before, or after, the person confirms.
async fn delete_vm(host: &BotComputerHostService, computer_id: &str, force: bool) -> Result<(), BotComputerError> {
    host.delete_computer(computer_id, DeleteComputerOptions { force, ..Default::default() }).await
}

fn new_computer(name: &str) -> BotComputerAssignTarget {
    BotComputerAssignTarget::New { name: Some(name.to_owned()) }
}

fn existing_computer(id: &str) -> BotComputerAssignTarget {
    BotComputerAssignTarget::Existing { computer_id: id.to_owned() }
}

async fn run_state(host: &BotComputerHostService, bot_id: &str) -> BotComputerRunState {
    host.computer(bot_id).await.unwrap().state
}

async fn vm_status(host: &BotComputerHostService, computer_id: &str) -> Option<BotComputerVmStatus> {
    host.status().await.unwrap().vms.into_iter().find(|vm| vm.id == computer_id)
}

fn ready_setup(version: &str, build: &str, update_available: bool) -> BotComputerSetupState {
    BotComputerSetupState::Ready {
        base_version: version.to_owned(),
        base_build: build.to_owned(),
        update_available,
        element_control: None,
    }
}

fn failed_setup(message: &str, resumable: bool) -> BotComputerSetupState {
    BotComputerSetupState::Failed { message: message.to_owned(), resumable }
}

fn call_op(calls: &[LoggedCall], op: &str) -> Vec<LoggedCall> {
    calls.iter().filter(|call| call.kind == "cli" && call.op.as_deref() == Some(op)).cloned().collect()
}

fn arg_after<'a>(call: &'a LoggedCall, option: &str) -> Option<&'a str> {
    let index = call.args.iter().position(|arg| arg == option)?;
    call.args.get(index + 1).map(String::as_str)
}

async fn bot_call_after_give_back(host: BotComputerHostService) -> Result<BotComputerConnection, BotComputerError> {
    let _ = host.control().wait_for_bot("ada", None).await;
    start(&host, "ada").await
}
