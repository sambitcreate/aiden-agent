//! What the Bot computer tests swap in for the outside world: Lume, ssh, the Debian download, the
//! tunnel to a screen, secrets and this Mac's memory. Nothing here starts a VM, reaches a network or
//! touches the Keychain.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_computers::bounded_process::{BoundedProcessOptions, BoundedProcessResult, CancelToken};
use aiden_bot_computers::host::{
    BotComputerHostDependencies, BotComputerSecrets, HostSupport, LumeResolver, LumeRunner, VncExposureProbe,
};
use aiden_bot_computers::lume_cli::{LumeCommand, LumeInvocation, LumeRunResult, RunLumeOptions};
use aiden_bot_computers::resources::BotComputerResourceProbe;
use aiden_bot_computers::restore_image_download::{RestoreImageFetcher, RestoreImageSpec};
use aiden_bot_computers::screen_tunnel::{GuestVncTunnel, GuestVncTunnelOpener};
use aiden_bot_computers::ssh::{GuestSshTarget, ProcessRunner};
use aiden_bot_computers::types::{BotComputerError, BotComputerErrorCode};
use aiden_e2e::AppHarness;
use serde_json::{Value, json};

const GIB: u64 = 1024 * 1024 * 1024;
const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKfakeHostKeyForAidenDesktopE2eTests0123456789";
const PUBLIC_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAidenKeyForBotComputerDesktopE2eTests012345 aiden\n";
/// The build the fake Debian image says it is.
pub(crate) const BUILD: &str = "20261123-2671";
pub(crate) const IMAGE_BYTES: u64 = 2_560;
const IMAGE_SHA256: &str = "16f5bd9895049308961543068d87bf39bca67c3cb2ce00037a51304994a1cc7a";

fn debian_image() -> Vec<u8> {
    b"fake Debian disk image for the e2e test\n".repeat(64)
}

/// A command only the guest can answer, and its answer.
pub(crate) const GUEST_COMMAND: &str = "cat /etc/debian_version";
pub(crate) const GUEST_ANSWER: &str = "13.2 inside the guest";

/// `state.json` as Electron's own `store.ts` writes it after Set up: a ready base, `bot-planner` on
/// the shared computer and `bot-grocer` on one of its own.
pub(crate) fn electron_state() -> Value {
    let saved = include_str!("../../../../../crates/aiden-bot-computers/tests/fixtures/electron-linux-state.json");
    serde_json::from_str(saved).unwrap()
}

/// What the app did to the outside world.
#[derive(Default)]
pub(crate) struct Calls {
    pub(crate) downloads: AtomicUsize,
    pub(crate) resolves: AtomicUsize,
    pub(crate) memory_checks: AtomicUsize,
    lume: Mutex<Vec<(&'static str, String)>>,
    /// The folder each started VM shares with this Mac, in order.
    shared: Mutex<Vec<(String, String)>>,
}

impl Calls {
    /// The folder `name` shared with this Mac when it was started last.
    pub(crate) fn shared_dir(&self, name: &str) -> Option<String> {
        let shared = self.shared.lock().unwrap();
        shared.iter().rev().find(|(started, _)| started == name).map(|(_, dir)| dir.clone())
    }

    /// The names given to each `lume <op>`, in order.
    pub(crate) fn lume(&self, op: &str) -> Vec<String> {
        let calls = self.lume.lock().unwrap();
        calls.iter().filter(|(called, _)| *called == op).map(|(_, name)| name.clone()).collect()
    }

    /// Nothing was looked up, downloaded, made or started.
    pub(crate) fn assert_untouched(&self, when: &str) {
        assert_eq!(self.resolves.load(Ordering::SeqCst), 0, "{when} never looks for Lume");
        assert_eq!(self.downloads.load(Ordering::SeqCst), 0, "{when} never downloads");
        assert!(self.lume.lock().unwrap().is_empty(), "{when} never runs Lume");
    }
}

/// What a test changes about the world.
#[derive(Clone, Copy)]
pub(crate) struct World {
    /// Half the image arrives, then nothing until Cancel.
    pub(crate) download_stalls: bool,
    pub(crate) free_memory: u64,
    /// As the app ships: no Set up, and no computer starts.
    pub(crate) set_up_off: bool,
    pub(crate) support: HostSupport,
}

impl Default for World {
    fn default() -> Self {
        Self { download_stalls: false, free_memory: 64 * GIB, set_up_off: false, support: HostSupport::supported() }
    }
}

/// The app's Bot computers over fakes.
pub(crate) struct Computers {
    _folder: tempfile::TempDir,
    lume: Arc<FakeLume>,
    pub(crate) calls: Arc<Calls>,
}

impl Computers {
    pub(crate) fn install(app: &mut AppHarness, world: World) -> Self {
        Self::install_over(app, world, None)
    }

    /// Lume has `name` from an earlier launch, stopped.
    pub(crate) fn have_vm(&self, name: &str) {
        self.lume.add(name);
    }

    /// With what an earlier launch saved.
    pub(crate) fn install_over(app: &mut AppHarness, world: World, saved: Option<&Value>) -> Self {
        let folder = tempfile::tempdir().unwrap();
        // Resolved, so a path the host resolves compares equal.
        let root = folder.path().canonicalize().unwrap().join("bot-computers");
        let calls = Arc::new(Calls::default());
        let lume = Arc::new(FakeLume::new(Arc::clone(&calls), root.join("vms")));
        if let Some(saved) = saved {
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("state.json"), saved.to_string()).unwrap();
        }
        let deps = BotComputerHostDependencies {
            lume_resolver: Arc::new(FakeResolver(Arc::clone(&calls))),
            lume_runner: Arc::clone(&lume) as _,
            support: Arc::new(move || world.support),
            set_up_off: world.set_up_off,
            secrets: Arc::new(MemorySecrets::default()),
            resources: Arc::new(FakeProbe { calls: Arc::clone(&calls), free_memory: world.free_memory }),
            fetcher: Some(Arc::new(FakeFetcher { calls: Arc::clone(&calls), stalls: world.download_stalls })),
            image: RestoreImageSpec {
                version: "13".to_owned(),
                build: BUILD.to_owned(),
                url: "https://cloud.debian.org/test/debian-13-generic-arm64.raw".to_owned(),
                bytes: IMAGE_BYTES,
                sha256: IMAGE_SHA256.to_owned(),
            },
            poll_interval_ms: 5,
            launch_settle_ms: 1,
            run_process: Arc::new(FakeSsh { root: root.clone() }),
            vnc_exposed: Arc::new(NeverExposed),
            vnc_tunnel: Some(Arc::new(FakeTunnels)),
            ..BotComputerHostDependencies::new(root)
        };
        app.state().services.bot_computers.install_dependencies(true, deps);
        Self { _folder: folder, lume, calls }
    }
}

/* ───────────────────────────── Lume ───────────────────────────── */

struct FakeVm {
    running: bool,
    address: u64,
}

struct FakeLume {
    calls: Arc<Calls>,
    vms_dir: PathBuf,
    vms: Mutex<BTreeMap<String, FakeVm>>,
    next_address: AtomicU64,
}

fn ok(stdout: String) -> LumeRunResult {
    LumeRunResult { exit_code: Some(0), stdout, stderr: String::new() }
}

fn failed(message: &str) -> LumeRunResult {
    LumeRunResult { exit_code: Some(1), stdout: String::new(), stderr: format!("Error: {message}\n") }
}

impl FakeLume {
    fn new(calls: Arc<Calls>, vms_dir: PathBuf) -> Self {
        Self { calls, vms_dir, vms: Mutex::default(), next_address: AtomicU64::new(10) }
    }

    /// A stopped VM with a disk, as `create` and `clone` leave one.
    fn add(&self, name: &str) -> LumeRunResult {
        let mut vms = self.vms.lock().unwrap();
        if vms.contains_key(name) {
            return failed(&format!("Virtual machine already exists with name: {name}"));
        }
        let dir = self.vms_dir.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("disk.img"), b"disk").unwrap();
        let address = self.next_address.fetch_add(1, Ordering::SeqCst);
        vms.insert(name.to_owned(), FakeVm { running: false, address });
        ok(String::new())
    }

    fn details(&self, name: &str, vm: &FakeVm) -> Value {
        json!({
            "name": name,
            "os": "linux",
            "status": if vm.running { "running" } else { "stopped" },
            "vncUrl": null,
            "ipAddress": vm.running.then(|| format!("192.168.64.{}", vm.address)),
            "sshAvailable": vm.running.then_some(true),
            "locationName": self.vms_dir.to_string_lossy(),
            "macAddress": format!("a6:4f:2c:9e:13:{:02x}", vm.address),
        })
    }

    /// Turns `name` on or off.
    fn switch(&self, name: &str, on: bool) -> LumeRunResult {
        match self.vms.lock().unwrap().get_mut(name) {
            None => failed(&format!("Virtual machine not found: {name}")),
            Some(vm) if vm.running == on => {
                failed(&format!("Virtual machine {} running: {name}", if on { "already" } else { "not" }))
            }
            Some(vm) => {
                vm.running = on;
                ok(String::new())
            }
        }
    }
}

#[async_trait::async_trait]
impl LumeRunner for FakeLume {
    async fn run(
        &self,
        _invocation: &LumeInvocation,
        command: &LumeCommand,
        options: RunLumeOptions,
    ) -> Result<LumeRunResult, BotComputerError> {
        let name: &str = match command {
            LumeCommand::CreateLinux(vm) => &vm.name,
            LumeCommand::Run(run) => &run.name,
            LumeCommand::Clone { target: name, .. }
            | LumeCommand::Create { name, .. }
            | LumeCommand::Get { name }
            | LumeCommand::Stop { name, .. }
            | LumeCommand::Delete { name }
            | LumeCommand::Ssh { name, .. } => name,
            LumeCommand::List => "",
        };
        self.calls.lume.lock().unwrap().push((command.op_name(), name.to_owned()));
        if let Some(on_spawn) = &options.on_spawn {
            on_spawn();
        }
        Ok(match command {
            LumeCommand::Create { .. } | LumeCommand::Ssh { .. } => failed("Aiden only makes Linux computers"),
            LumeCommand::Clone { source, .. } if !self.vms.lock().unwrap().contains_key(source) => {
                failed(&format!("Virtual machine not found: {source}"))
            }
            LumeCommand::CreateLinux(_) | LumeCommand::Clone { .. } => self.add(name),
            LumeCommand::Run(run) => {
                assert_eq!(run.vnc_password, None, "Lume's own screen server stays off");
                self.calls.shared.lock().unwrap().push((name.to_owned(), run.shared_dir.clone()));
                self.switch(name, true)
            }
            LumeCommand::Stop { .. } => self.switch(name, false),
            LumeCommand::Get { .. } => match self.vms.lock().unwrap().get(name) {
                Some(vm) => ok(json!([self.details(name, vm)]).to_string()),
                None => failed(&format!("Virtual machine not found: {name}")),
            },
            LumeCommand::List => {
                let vms = self.vms.lock().unwrap();
                let listed = vms.iter().map(|(name, vm)| self.details(name, vm)).collect();
                ok(Value::Array(listed).to_string())
            }
            LumeCommand::Delete { .. } => match self.vms.lock().unwrap().remove(name) {
                None => failed(&format!("Virtual machine not found: {name}")),
                Some(_) => {
                    std::fs::remove_dir_all(self.vms_dir.join(name)).unwrap();
                    ok(String::new())
                }
            },
        })
    }
}

struct FakeResolver(Arc<Calls>);

#[async_trait::async_trait]
impl LumeResolver for FakeResolver {
    async fn resolve(&self) -> Result<LumeInvocation, BotComputerError> {
        self.0.resolves.fetch_add(1, Ordering::SeqCst);
        Ok(LumeInvocation { command: "fake-lume".to_owned(), prefix_args: Vec::new() })
    }
}

/* ───────────────────────────── the rest ───────────────────────────── */

struct FakeFetcher {
    calls: Arc<Calls>,
    stalls: bool,
}

#[async_trait::async_trait]
impl RestoreImageFetcher for FakeFetcher {
    async fn download(
        &self,
        _url: &str,
        _have: u64,
        partial_path: &Path,
        _total_bytes: u64,
        cancel: CancelToken,
        on_received: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<(), BotComputerError> {
        self.calls.downloads.fetch_add(1, Ordering::SeqCst);
        let image = debian_image();
        let arrives = if self.stalls { &image[..image.len() / 2] } else { &image[..] };
        std::fs::write(partial_path, arrives).unwrap();
        on_received(arrives.len() as u64);
        if self.stalls {
            cancel.cancelled().await;
            let why = "Setting up Bot computers was cancelled.";
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, why));
        }
        Ok(())
    }
}

#[derive(Default)]
struct MemorySecrets(Mutex<BTreeMap<String, String>>);

#[async_trait::async_trait]
impl BotComputerSecrets for MemorySecrets {
    async fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(name).cloned())
    }

    async fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    async fn delete_family(&self, prefix: &str) -> Result<(), String> {
        self.0.lock().unwrap().retain(|key, _| key != prefix && !key.starts_with(&format!("{prefix}:")));
        Ok(())
    }
}

struct FakeProbe {
    calls: Arc<Calls>,
    free_memory: u64,
}

#[async_trait::async_trait]
impl BotComputerResourceProbe for FakeProbe {
    async fn free_disk_bytes(&self, _dir: &Path) -> Result<u64, String> {
        Ok(250 * GIB)
    }

    async fn available_memory_bytes(&self) -> Result<u64, String> {
        self.calls.memory_checks.fetch_add(1, Ordering::SeqCst);
        Ok(self.free_memory)
    }
}

struct NeverExposed;

#[async_trait::async_trait]
impl VncExposureProbe for NeverExposed {
    async fn exposed(&self, _port: u16) -> bool {
        false
    }
}

/// Tunnels to nothing: a loopback port that is taken, and closed with the tunnel.
struct FakeTunnels;

struct FakeTunnel(std::net::TcpListener);

#[async_trait::async_trait]
impl GuestVncTunnel for FakeTunnel {
    fn host(&self) -> &str {
        "127.0.0.1"
    }

    fn port(&self) -> u16 {
        self.0.local_addr().unwrap().port()
    }

    async fn close(&self) {}
}

#[async_trait::async_trait]
impl GuestVncTunnelOpener for FakeTunnels {
    async fn open(
        &self,
        _target: &GuestSshTarget,
        _remote_socket: &str,
        _cancel: Option<CancelToken>,
        _on_exit: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<dyn GuestVncTunnel>, BotComputerError> {
        Ok(Arc::new(FakeTunnel(std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap())))
    }
}

/// Plays `ssh`, `ssh-keygen` and `ssh-keyscan`.
struct FakeSsh {
    root: PathBuf,
}

impl FakeSsh {
    /// Both guest users write into the folder this Mac shares with the base, as provisioning asks.
    fn answer_folder_probe(&self, script: &str) {
        let Some((_, rest)) = script.split_once(".aiden-shared-host-") else { return };
        let nonce: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
        let shared = self.root.join("base-shared").join("Computer");
        for user in ["lume", "aiden-bot"] {
            let file = shared.join(format!(".aiden-shared-guest-{user}-{nonce}"));
            std::fs::write(file, format!("aiden-guest-{user}-{nonce}\n")).unwrap();
        }
    }
}

#[async_trait::async_trait]
impl ProcessRunner for FakeSsh {
    async fn run(
        &self,
        command: &str,
        args: &[String],
        _options: BoundedProcessOptions,
    ) -> Result<BoundedProcessResult, BotComputerError> {
        let mut stdout = String::new();
        if command.ends_with("ssh-keygen") {
            let file = args.iter().position(|arg| arg == "-f").and_then(|at| args.get(at + 1)).unwrap();
            std::fs::write(file, "PRIVATE").unwrap();
            std::fs::write(format!("{file}.pub"), PUBLIC_KEY).unwrap();
        } else if command.ends_with("ssh-keyscan") {
            stdout = format!("{} {HOST_KEY}\n", args.last().unwrap());
        } else {
            let script = args.last().map_or("", String::as_str);
            self.answer_folder_probe(script);
            if script.contains(GUEST_COMMAND) {
                stdout = format!("{GUEST_ANSWER}\n");
            }
        }
        Ok(BoundedProcessResult {
            exit_code: Some(0),
            stdout,
            stderr: String::new(),
            truncated: false,
            timed_out: false,
        })
    }
}
