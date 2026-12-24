//! End-to-end tests for Bot computers Settings & manual-only invariants (Plan §10, AGENTS.md).
//!
//! Exercises the real desktop `AppHarness` + `DesktopBotComputers` + Settings → Computers & VMs →
//! Bot computers through the real host, wired with fake Lume/SSH/fetch/secrets edges (never
//! spawning real VMs, downloading images, touching Keychain, or reaching the network).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use, clippy::type_complexity)]
#![allow(clippy::disallowed_methods, reason = "how long a press holds the window is real time")]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_computers::bounded_process::{BoundedProcessOptions, BoundedProcessResult, CancelToken};
use aiden_bot_computers::host::{
    BotComputerHostDependencies, BotComputerSecrets, HostSupport, LumeResolver, LumeRunner, VncExposureProbe,
};
use aiden_bot_computers::lume_cli::{LumeCommand, LumeInvocation, LumeRun, LumeRunResult, RunLumeOptions};
use aiden_bot_computers::resources::BotComputerResourceProbe;
use aiden_bot_computers::restore_image_download::{RestoreImageFetcher, RestoreImageSpec};
use aiden_bot_computers::shared::BotComputersStatus;
use aiden_bot_computers::ssh::ProcessRunner;
use aiden_bot_computers::types::{BotComputerError, BotComputerErrorCode};
use aiden_bot_computers::vm_names::BOT_COMPUTER_BASE_VM;
use aiden_desktop::bot_computers::{bot_credential_boundary_script, normalize_bot_sign_in_origin};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::bot_computers::{
    CANCEL_KEY, REMOVE_CONFIRM_KEY, REMOVE_DIALOG_KEY, REMOVE_EVERYTHING_KEY, SET_UP_KEY,
};

const RESTORE_BYTES_LEN: u64 = 2688;
const RESTORE_SHA256: &str = "275fa1ad7bca9b1c0df6717905db621829c027ebe8568c46fd66315346f19e40";
const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKfakeHostKeyForAidenDesktopE2eTests0123456789";

fn restore_image() -> Vec<u8> {
    b"fake macOS restore image for the e2e test\n".repeat(64)
}

/* ───────────────────────────── fake edges ───────────────────────────── */

#[derive(Clone)]
struct FakeVm {
    status: String,
    ip: String,
    host_key: String,
    vnc_password: Option<String>,
    port: Option<u16>,
}

#[derive(Default)]
struct FakeCounts {
    fetch: AtomicUsize,
    resolve: AtomicUsize,
    lume: Mutex<Vec<(String, String)>>,
    started: AtomicUsize,
}

struct FakeResolver {
    counts: Arc<FakeCounts>,
}

#[async_trait::async_trait]
impl LumeResolver for FakeResolver {
    async fn resolve(&self) -> Result<LumeInvocation, BotComputerError> {
        self.counts.resolve.fetch_add(1, Ordering::SeqCst);
        Ok(LumeInvocation { command: "fake-lume".to_owned(), prefix_args: Vec::new() })
    }
}

struct FakeLume {
    counts: Arc<FakeCounts>,
    vms_dir: PathBuf,
    state: Mutex<HashMap<String, FakeVm>>,
    next_port: AtomicUsize,
}

impl FakeLume {
    fn new(counts: Arc<FakeCounts>, vms_dir: PathBuf) -> Self {
        Self { counts, vms_dir, state: Mutex::new(HashMap::new()), next_port: AtomicUsize::new(59001) }
    }

    fn record(&self, op: &str, name: &str) {
        self.counts.lume.lock().unwrap().push((op.to_owned(), name.to_owned()));
    }

    fn details(&self, name: &str, vm: &FakeVm) -> serde_json::Value {
        let running = vm.status == "running";
        serde_json::json!({
            "name": name,
            "os": "macOS",
            "status": vm.status,
            "provisioningOperation": serde_json::Value::Null,
            "vncUrl": if running {
                serde_json::json!(format!(
                    "vnc://:{}@127.0.0.1:{}",
                    vm.vnc_password.as_deref().unwrap_or(""),
                    vm.port.unwrap_or(0)
                ))
            } else {
                serde_json::Value::Null
            },
            "ipAddress": if running { serde_json::json!(vm.ip) } else { serde_json::Value::Null },
            "sshAvailable": if running { serde_json::json!(true) } else { serde_json::Value::Null },
            "locationName": self.vms_dir.to_string_lossy(),
            "macAddress": "a6:4f:2c:9e:13:10",
        })
    }

    fn fail(message: &str) -> LumeRunResult {
        LumeRunResult { exit_code: Some(1), stdout: String::new(), stderr: format!("Error: {message}\n") }
    }
}

#[async_trait::async_trait]
impl LumeRunner for FakeLume {
    async fn run(
        &self,
        _invocation: &LumeInvocation,
        command: &LumeCommand,
        _options: RunLumeOptions,
    ) -> Result<LumeRunResult, BotComputerError> {
        let ok = || LumeRunResult { exit_code: Some(0), stdout: String::new(), stderr: String::new() };
        match command {
            LumeCommand::Create { name, ipsw, .. } => {
                if !Path::new(ipsw).exists() {
                    return Ok(Self::fail("restore image not found"));
                }
                self.record("create", name);
                let mut state = self.state.lock().unwrap();
                if state.contains_key(name) {
                    return Ok(Self::fail(&format!("Virtual machine already exists with name: {name}")));
                }
                let dir = self.vms_dir.join(name);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("disk.img"), b"base").unwrap();
                let n = state.len();
                state.insert(
                    name.clone(),
                    FakeVm {
                        status: "stopped".to_owned(),
                        ip: format!("192.168.64.{}", 20 + n),
                        host_key: HOST_KEY.to_owned(),
                        vnc_password: None,
                        port: None,
                    },
                );
                Ok(ok())
            }
            LumeCommand::Clone { source, target } => {
                self.record("clone", target);
                let mut state = self.state.lock().unwrap();
                let Some(vm) = state.get(source).cloned() else {
                    return Ok(Self::fail(&format!("Virtual machine not found: {source}")));
                };
                if state.contains_key(target) {
                    return Ok(Self::fail(&format!("Virtual machine already exists with name: {target}")));
                }
                let dir = self.vms_dir.join(target);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("disk.img"), b"clone").unwrap();
                state.insert(
                    target.clone(),
                    FakeVm { status: "stopped".to_owned(), vnc_password: None, port: None, ..vm },
                );
                Ok(ok())
            }
            LumeCommand::Run(LumeRun { name, vnc_password, shared_dir, .. }) => {
                self.record("run", name);
                self.counts.started.fetch_add(1, Ordering::SeqCst);
                if !Path::new(shared_dir).is_absolute() || !Path::new(shared_dir).exists() {
                    return Ok(Self::fail("shared directory must be an existing absolute path tagged :rw"));
                }
                let port = self.next_port.fetch_add(1, Ordering::SeqCst) as u16;
                let mut state = self.state.lock().unwrap();
                let Some(vm) = state.get_mut(name) else {
                    return Ok(Self::fail(&format!("Virtual machine not found: {name}")));
                };
                if vm.status == "running" {
                    return Ok(Self::fail(&format!("Virtual machine already running: {name}")));
                }
                vm.status = "running".to_owned();
                vm.vnc_password = vnc_password.clone();
                vm.port = Some(port);
                Ok(LumeRunResult {
                    exit_code: Some(0),
                    stdout: format!("Started '{name}' in the background (PID 4242).\n"),
                    stderr: String::new(),
                })
            }
            LumeCommand::Get { name } => {
                self.record("get", name);
                let state = self.state.lock().unwrap();
                let Some(vm) = state.get(name) else {
                    return Ok(Self::fail(&format!("Virtual machine not found: {name}")));
                };
                let details = self.details(name, vm);
                Ok(LumeRunResult {
                    exit_code: Some(0),
                    stdout: format!("{}\n", serde_json::to_string(&serde_json::json!([details])).unwrap()),
                    stderr: String::new(),
                })
            }
            LumeCommand::List => {
                self.record("list", "");
                let state = self.state.lock().unwrap();
                let entries: Vec<serde_json::Value> = state.iter().map(|(name, vm)| self.details(name, vm)).collect();
                Ok(LumeRunResult {
                    exit_code: Some(0),
                    stdout: format!("{}\n", serde_json::to_string(&serde_json::json!(entries)).unwrap()),
                    stderr: String::new(),
                })
            }
            LumeCommand::Stop { name, .. } => {
                self.record("stop", name);
                let mut state = self.state.lock().unwrap();
                let Some(vm) = state.get_mut(name) else {
                    return Ok(Self::fail(&format!("Virtual machine not found: {name}")));
                };
                if vm.status != "running" {
                    return Ok(Self::fail(&format!("Virtual machine not running: {name}")));
                }
                vm.status = "stopped".to_owned();
                vm.port = None;
                Ok(ok())
            }
            LumeCommand::Delete { name } => {
                self.record("delete", name);
                let mut state = self.state.lock().unwrap();
                if let Some(vm) = state.get(name) {
                    if vm.status == "running" {
                        return Ok(Self::fail(&format!("Virtual machine already running: {name}")));
                    }
                } else {
                    return Ok(Self::fail(&format!("Virtual machine not found: {name}")));
                }
                state.remove(name);
                let _ = std::fs::remove_dir_all(self.vms_dir.join(name));
                Ok(ok())
            }
            LumeCommand::Ssh { name, command, .. } => {
                self.record("ssh", name);
                let state = self.state.lock().unwrap();
                let Some(vm) = state.get(name) else {
                    return Ok(Self::fail(&format!("VM '{name}' not found")));
                };
                if vm.status != "running" {
                    return Ok(Self::fail(&format!("VM '{name}' is not running")));
                }
                let stdout = if command.trim() == "cat /etc/ssh/ssh_host_ed25519_key.pub" {
                    format!("{} root@guest\n", vm.host_key)
                } else {
                    String::new()
                };
                Ok(LumeRunResult { exit_code: Some(0), stdout, stderr: String::new() })
            }
            LumeCommand::CreateLinux(_) => Ok(Self::fail("linux VM not implemented in macOS fake")),
        }
    }
}

struct FakeFetcher {
    counts: Arc<FakeCounts>,
    /// Half the image arrives, then nothing until Cancel.
    stalls: bool,
}

#[async_trait::async_trait]
impl RestoreImageFetcher for FakeFetcher {
    async fn download(
        &self,
        _url: &str,
        have: u64,
        partial_path: &Path,
        _total_bytes: u64,
        cancel: CancelToken,
        on_received: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<(), BotComputerError> {
        self.counts.fetch.fetch_add(1, Ordering::SeqCst);
        if cancel.is_cancelled() {
            return Err(BotComputerError::new(
                BotComputerErrorCode::Cancelled,
                "Setting up Bot computers was cancelled.",
            ));
        }
        let bytes = restore_image();
        if self.stalls {
            let half = bytes.len() / 2;
            std::fs::write(partial_path, &bytes[..half]).unwrap();
            on_received(half as u64);
            cancel.cancelled().await;
            return Err(BotComputerError::new(
                BotComputerErrorCode::Cancelled,
                "Setting up Bot computers was cancelled.",
            ));
        }
        if have > 0 {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new().append(true).open(partial_path).unwrap();
            file.write_all(&bytes[have as usize..]).unwrap();
        } else {
            std::fs::write(partial_path, &bytes).unwrap();
        }
        on_received(bytes.len() as u64);
        Ok(())
    }
}

struct MemorySecrets {
    values: Mutex<BTreeMap<String, String>>,
}

impl MemorySecrets {
    fn new() -> Self {
        Self { values: Mutex::new(BTreeMap::new()) }
    }
}

#[async_trait::async_trait]
impl BotComputerSecrets for MemorySecrets {
    async fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.values.lock().unwrap().get(name).cloned())
    }
    async fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.values.lock().unwrap().insert(name.to_owned(), value.to_owned());
        Ok(())
    }
    async fn delete_family(&self, prefix: &str) -> Result<(), String> {
        self.values.lock().unwrap().retain(|key, _| key != prefix && !key.starts_with(&format!("{prefix}:")));
        Ok(())
    }
}

struct PlentyProbe;

#[async_trait::async_trait]
impl BotComputerResourceProbe for PlentyProbe {
    async fn free_disk_bytes(&self, _dir: &Path) -> Result<u64, String> {
        Ok(250 * 1024 * 1024 * 1024)
    }
    async fn available_memory_bytes(&self) -> Result<u64, String> {
        Ok(64 * 1024 * 1024 * 1024)
    }
}

struct NeverExposed;

#[async_trait::async_trait]
impl VncExposureProbe for NeverExposed {
    async fn exposed(&self, _port: u16) -> bool {
        false
    }
}

struct FakeProcessRunner;

#[async_trait::async_trait]
impl ProcessRunner for FakeProcessRunner {
    async fn run(
        &self,
        command: &str,
        args: &[String],
        _options: BoundedProcessOptions,
    ) -> Result<BoundedProcessResult, BotComputerError> {
        if command.ends_with("ssh-keygen") {
            let file =
                args.iter().position(|a| a == "-f").and_then(|index| args.get(index + 1)).cloned().unwrap_or_default();
            std::fs::write(&file, b"PRIVATE").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
            }
            std::fs::write(
                format!("{file}.pub"),
                "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAidenKeyForBotComputerDesktopE2eTests012345 aiden\n",
            )
            .unwrap();
        }
        Ok(BoundedProcessResult {
            exit_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
        })
    }
}

struct World {
    _tmp: tempfile::TempDir,
    counts: Arc<FakeCounts>,
}

impl World {
    fn install(app: &mut AppHarness, supported: bool) -> Self {
        Self::install_with(app, supported, false)
    }

    fn install_with(app: &mut AppHarness, supported: bool, stalls: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("bot-computers");
        let counts = Arc::new(FakeCounts::default());
        let lume = Arc::new(FakeLume::new(Arc::clone(&counts), root.join("vms")));
        let mut deps = BotComputerHostDependencies::new(root);
        deps.lume_resolver = Arc::new(FakeResolver { counts: Arc::clone(&counts) });
        deps.lume_runner = lume;
        deps.support = Arc::new(HostSupport::supported);
        deps.secrets = Arc::new(MemorySecrets::new());
        deps.resources = Arc::new(PlentyProbe);
        deps.fetcher = Some(Arc::new(FakeFetcher { counts: Arc::clone(&counts), stalls }));
        deps.image = RestoreImageSpec {
            version: "26.6.2".to_owned(),
            build: "25G83".to_owned(),
            url: "https://updates.cdn-apple.com/test/UniversalMac_26.6.2_25G83_Restore.ipsw".to_owned(),
            bytes: RESTORE_BYTES_LEN,
            sha256: RESTORE_SHA256.to_owned(),
        };
        deps.poll_interval_ms = 5;
        deps.launch_settle_ms = 1;
        deps.run_process = Arc::new(FakeProcessRunner);
        deps.vnc_exposed = Arc::new(NeverExposed);
        deps.guest_driver_executable = None;
        deps.guest_driver_notice = None;
        app.state().services.bot_computers.install_dependencies(supported, deps);
        Self { _tmp: tmp, counts }
    }
}

#[test]
fn settings_bot_computers_is_manual_only_and_sets_up_and_removes_base() {
    let mut app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    app.finish_lm_studio_onboarding();

    let world = World::install(&mut app, true);

    // Verify Browser Bot credential policy helpers are reachable from desktop code.
    assert_eq!(normalize_bot_sign_in_origin("https://example.com/login").as_deref(), Some("https://example.com"));
    assert!(bot_credential_boundary_script("input[type=password]").contains("password"));

    // Opening Settings → Devices & Bots → Bot computers must NOT resolve/download/start anything.
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::BotComputers);
    app.wait_until("Set up disclosure", |a| a.has_text_containing("Nothing is downloaded until you choose Set up."));

    assert_eq!(world.counts.resolve.load(Ordering::SeqCst), 0, "listing never resolves Lume");
    assert_eq!(world.counts.fetch.load(Ordering::SeqCst), 0, "listing never downloads the restore image");
    assert_eq!(world.counts.started.load(Ordering::SeqCst), 0, "listing never starts a VM");
    assert!(world.counts.lume.lock().unwrap().is_empty(), "listing never runs Lume");
    let before = app.state().services.bot_computers.status_snapshot().unwrap().unwrap();
    assert_eq!(before.setup, aiden_bot_computers::shared::BotComputerSetupState::NotSetUp);

    // Explicit Set up builds the base computer only (downloads the pinned image, creates and
    // provisions the base, never starts a Bot VM).
    app.click_key(SET_UP_KEY);
    app.wait_until("Base ready", |a| a.has_text_containing("Give a Bot its own computer from its profile."));
    assert_eq!(world.counts.fetch.load(Ordering::SeqCst), 1, "one pinned download");
    let calls = world.counts.lume.lock().unwrap().clone();
    let created: Vec<String> = calls.iter().filter(|(op, _)| op == "create").map(|(_, n)| n.clone()).collect();
    assert_eq!(created, vec![BOT_COMPUTER_BASE_VM.to_owned()], "Set up creates the base only");
    let cloned: Vec<String> = calls.iter().filter(|(op, _)| op == "clone").map(|(_, n)| n.clone()).collect();
    assert!(cloned.is_empty(), "Set up starts no Bot computer: {cloned:?}");
    let runs: Vec<String> = calls.iter().filter(|(op, _)| op == "run").map(|(_, n)| n.clone()).collect();
    assert!(runs.iter().all(|name| name == BOT_COMPUTER_BASE_VM), "only the base runs during Set up: {runs:?}");
    assert_eq!(world.counts.started.load(Ordering::SeqCst), 1, "only the base run happened");
    let status: BotComputersStatus = app.state().services.bot_computers.status_snapshot().unwrap().unwrap();
    assert!(matches!(status.setup, aiden_bot_computers::shared::BotComputerSetupState::Ready { .. }));
    assert!(status.computers.is_empty());
    // The viewer proxy starts lazily on the first real grant; no Bot has a computer.
    assert!(app.state().services.bot_computers.viewer_proxy_origin().is_none());
    let err = app.state().services.bot_computers.viewer_grant("bot-none", true).unwrap_err();
    assert!(err.contains("has been removed"), "error: {err}");
    assert!(app.state().services.bot_computers.viewer_proxy_origin().is_none());

    // Remove everything asks first, then empties back to Set up and deletes the base.
    app.click_key(REMOVE_EVERYTHING_KEY);
    app.wait_until("Remove dialog", |a| a.h.by_key(REMOVE_DIALOG_KEY).is_some());
    app.click_key(REMOVE_CONFIRM_KEY);
    app.wait_until("Back to Set up", |a| a.h.by_key(SET_UP_KEY).is_some());
    let calls = world.counts.lume.lock().unwrap().clone();
    assert!(
        calls.iter().any(|(op, name)| op == "delete" && name == BOT_COMPUTER_BASE_VM),
        "Remove everything deletes the base: {calls:?}"
    );
    let status: BotComputersStatus = app.state().services.bot_computers.status_snapshot().unwrap().unwrap();
    assert_eq!(status.setup, aiden_bot_computers::shared::BotComputerSetupState::NotSetUp);
    assert_eq!(status.computers.len(), 0);
    assert_eq!(world.counts.started.load(Ordering::SeqCst), 1, "removing never started another VM");

    // Let the async viewer proxy close before the harness drops.
    app.state().services.bot_computers.shutdown();
}

/// Set up takes tens of minutes on a real Mac. The window must stay usable while it runs: the press
/// returns at once, the download shows, and Cancel ends it.
#[test]
fn a_running_set_up_leaves_the_window_usable_and_cancel_ends_it() {
    let mut app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    app.finish_lm_studio_onboarding();
    let world = World::install_with(&mut app, true, true);
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::BotComputers);
    app.wait_until("Set up", |a| a.h.by_key(SET_UP_KEY).is_some());

    let pressed = std::time::Instant::now();
    app.click_key(SET_UP_KEY);
    assert!(pressed.elapsed() < std::time::Duration::from_secs(5), "Set up held the window");
    app.wait_until("the download and Cancel", |a| {
        a.h.by_key(CANCEL_KEY).is_some() && a.has_text_containing("Downloading macOS")
    });
    // The status can show just before the download thread makes its one request.
    app.wait_until("one download", |_| world.counts.fetch.load(Ordering::SeqCst) == 1);
    // The service keeps working between presses and `app::poll` drains its change flag to redraw.
    let service = Arc::clone(&app.state().services.bot_computers);
    app.wait_until("half the image", |_| {
        matches!(
            service.status_snapshot(),
            Some(Ok(BotComputersStatus {
                setup: aiden_bot_computers::shared::BotComputerSetupState::Downloading { received_bytes, .. },
                ..
            })) if received_bytes == RESTORE_BYTES_LEN / 2
        )
    });
    app.pump();
    assert!(!service.poll(), "the event loop drained the change flag");
    drop(service);

    app.click_key(CANCEL_KEY);
    app.wait_until("setup offered again", |a| a.h.by_key(SET_UP_KEY).is_some());
    assert!(app.h.by_key(CANCEL_KEY).is_none());
    assert!(world.counts.lume.lock().unwrap().iter().all(|(op, _)| op != "create" && op != "run"), "no VM was made");
}

/// Quitting while setup runs stays inside its budget, and nothing starts afterwards.
#[test]
fn quitting_during_set_up_is_bounded_and_final() {
    let mut app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    app.finish_lm_studio_onboarding();
    let world = World::install_with(&mut app, true, true);
    let service = Arc::clone(&app.state().services.bot_computers);
    service.set_up().unwrap();
    app.wait_until("the download", |_| world.counts.fetch.load(Ordering::SeqCst) == 1);
    let began = std::time::Instant::now();
    service.shutdown();
    assert!(began.elapsed() < std::time::Duration::from_secs(5), "quit waits at most its budget");
    assert!(service.set_up().is_err(), "nothing starts once Aiden is quitting");
    service.shutdown();
    assert_eq!(world.counts.fetch.load(Ordering::SeqCst), 1);
    assert_eq!(world.counts.started.load(Ordering::SeqCst), 0);
}

#[test]
fn settings_host_wires_base_screen_retry_status_and_float_over_apps() {
    use aiden_feature_settings::SettingsHost as _;
    use aiden_feature_settings::bot_computers::BotComputersBaseScreen;

    let mut mac_app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    mac_app.finish_lm_studio_onboarding();
    let _world = World::install(&mut mac_app, true);

    assert!(mac_app.state().bot_bubbles_float_over_apps_available());

    // The grant is asked for off the UI thread. Before setup no base is waiting, so the real viewer
    // service refuses and the page says why; Try again asks once more.
    let look = mac_app.state().settings_look();
    let refused = |a: &AppHarness| {
        matches!(a.state().bot_computers_base_screen(&look), BotComputersBaseScreen::Error(error)
            if error == "The base computer isn't waiting for you.")
    };
    assert!(matches!(mac_app.state().bot_computers_base_screen(&look), BotComputersBaseScreen::Connecting));
    mac_app.wait_until("the refusal", refused);
    mac_app.h.update(|s, _| s.bot_computers_retry_base_screen().unwrap());
    assert!(matches!(mac_app.state().bot_computers_base_screen(&look), BotComputersBaseScreen::Connecting));
    mac_app.wait_until("the second refusal", refused);

    // Retry status runs a real `host.status()` read on the runtime and stores the fresh snapshot.
    mac_app.h.update(|s, _| s.bot_computers_retry_status());
    let retried = mac_app.state().settings_ui.bot_computers.retried_status.as_ref().expect("retried status populated");
    assert!(retried.is_ok(), "real status retry should succeed: {retried:?}");

    mac_app.state().services.bot_computers.shutdown();

    let linux_app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::Linux));
    assert!(!linux_app.state().bot_bubbles_float_over_apps_available());
}

/// The app as it ships, with nothing swapped in: no profile is offered a macOS computer, because this
/// version can't build the Linux one that replaced it.
#[test]
fn the_shipped_app_offers_no_set_up_and_downloads_nothing() {
    use aiden_bot_computers::shared::{BOT_COMPUTER_SET_UP_OFF, BotComputerSetupState, BotComputerUnsupportedReason};

    let mut app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    app.finish_lm_studio_onboarding();
    let service = Arc::clone(&app.state().services.bot_computers);
    let status = service.status_snapshot().unwrap().unwrap();
    assert!(status.set_up_off);
    let BotComputerSetupState::Unsupported { reason } = status.setup else {
        panic!("Set up is offered: {:?}", status.setup);
    };

    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::BotComputers);
    // Other hosts are refused for their own reason; a new enough Mac gets this one.
    if reason == BotComputerUnsupportedReason::SetUpOff {
        app.wait_until("why Set up is off", |a| a.has_text_containing(BOT_COMPUTER_SET_UP_OFF));
    }
    app.pump();
    assert!(app.h.by_key(SET_UP_KEY).is_none());

    // A caller that skips the page is refused too, before the image or Lume is touched.
    let host = service.host();
    let refused = service.handle().unwrap().block_on(async move { (host.set_up().await, host.update_base().await) });
    assert_eq!(refused.0.unwrap_err().message, BOT_COMPUTER_SET_UP_OFF);
    assert_eq!(refused.1.unwrap_err().message, BOT_COMPUTER_SET_UP_OFF);
    let root = app.paths().user_data.join("bot-computers");
    assert!(!root.join("restore-images").exists() && !root.join("vms").exists(), "nothing was made in {root:?}");
    service.shutdown();
}
