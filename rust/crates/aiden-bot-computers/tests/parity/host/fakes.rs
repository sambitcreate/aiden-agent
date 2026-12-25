//! What the host tests swap in for the outside world: Lume, ssh, the image download, the tunnel to
//! a screen, the guest driver, secrets and this Mac's free memory. Nothing here starts a VM, reaches
//! a network or touches the Keychain.

use super::*;

/* ───────────────────────────── Lume ───────────────────────────── */

/// How the fake Lume misbehaves. A test changes it as it goes.
#[derive(Clone, Default)]
pub(super) struct FakeConfig {
    pub(super) stale: HashSet<String>,
    /// How many VMs may run at once; 0 is no limit.
    pub(super) limit: usize,
    /// VMs Lume refuses to make or run for want of disk space.
    pub(super) low_disk: HashSet<String>,
    pub(super) list_fails: bool,
    pub(super) delete_fails: HashSet<String>,
    pub(super) stop_delay_ms: u64,
    pub(super) stop_fails: HashSet<String>,
    /// Stops that fail only while the VM is still coming up.
    pub(super) stop_fails_booting: HashSet<String>,
    pub(super) clone_delay_ms: u64,
    /// Before `run` launches anything.
    pub(super) run_launch_delay_ms: u64,
    /// After `run` launched the VM, before it returns.
    pub(super) run_return_delay_ms: u64,
    pub(super) run_fails_late: HashSet<String>,
    /// After `run` launched the VM, before the VM is up.
    pub(super) boot_delay_ms: u64,
    /// The SSH host key the next created VM makes.
    pub(super) host_key: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct FakeVm {
    os: &'static str,
    /// `stopped`, `starting` or `running`.
    status: &'static str,
    ip: String,
    mac: String,
    host_key: String,
    pid: Option<u64>,
    stop: CancelToken,
    run_id: u64,
}

/// One thing that happened: a Lume call (`cli`), a VM's process (`spawned`), or a VM up (`vnc`).
#[derive(Clone, Debug, Default)]
pub(super) struct LoggedCall {
    pub(super) at: u64,
    pub(super) kind: &'static str,
    pub(super) op: Option<String>,
    pub(super) name: Option<String>,
    pub(super) args: Vec<String>,
    pub(super) env: BTreeMap<String, String>,
    pub(super) pid: Option<u64>,
}

#[derive(Clone)]
pub(super) struct FakeLume(Arc<FakeLumeInner>);

pub(super) struct FakeLumeInner {
    pub(super) config: Mutex<FakeConfig>,
    vms: Mutex<BTreeMap<String, FakeVm>>,
    log: Mutex<Vec<LoggedCall>>,
    vms_dir: PathBuf,
    /// The helper has gone: every call fails to start.
    pub(super) missing: AtomicBool,
    next: AtomicU64,
}

impl std::ops::Deref for FakeLume {
    type Target = FakeLumeInner;

    fn deref(&self) -> &FakeLumeInner {
        &self.0
    }
}

fn lume_ok(stdout: String) -> LumeRunResult {
    LumeRunResult { exit_code: Some(0), stdout, stderr: String::new() }
}

fn lume_failed(message: &str) -> LumeRunResult {
    LumeRunResult { exit_code: Some(1), stdout: String::new(), stderr: format!("Error: {message}\n") }
}

/// Waits, unless whoever asked gives up first.
async fn cancellable_wait(ms: u64, cancel: Option<&CancelToken>) -> Result<(), BotComputerError> {
    if ms == 0 {
        return Ok(());
    }
    let given_up = async {
        match cancel {
            Some(cancel) => cancel.cancelled().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        () = tokio::time::sleep(Duration::from_millis(ms)) => Ok(()),
        () = given_up => Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "The request was cancelled.")),
    }
}

impl FakeLume {
    pub(super) fn new(vms_dir: PathBuf) -> Self {
        Self(Arc::new(FakeLumeInner {
            config: Mutex::default(),
            vms: Mutex::default(),
            log: Mutex::default(),
            vms_dir,
            missing: AtomicBool::new(false),
            next: AtomicU64::new(1_000),
        }))
    }

    fn config(&self) -> FakeConfig {
        self.config.lock().unwrap().clone()
    }

    fn next(&self) -> u64 {
        self.next.fetch_add(1, Ordering::SeqCst)
    }

    fn record(&self, call: LoggedCall) {
        self.log.lock().unwrap().push(LoggedCall { at: wall_ms(), ..call });
    }

    pub(super) fn calls(&self) -> Vec<LoggedCall> {
        self.log.lock().unwrap().clone()
    }

    pub(super) fn vm_names(&self) -> Vec<String> {
        self.vms.lock().unwrap().keys().cloned().collect()
    }

    pub(super) fn is_running(&self, name: &str) -> bool {
        self.vms.lock().unwrap().get(name).is_some_and(|vm| vm.status == "running")
    }

    pub(super) fn vm_pid(&self, name: &str) -> Option<u64> {
        self.vms.lock().unwrap().get(name).and_then(|vm| vm.pid)
    }

    pub(super) fn host_key_at(&self, ip: &str) -> Option<String> {
        self.vms.lock().unwrap().values().find(|vm| vm.ip == ip).map(|vm| vm.host_key.clone())
    }

    /// Lume no longer has this VM.
    pub(super) fn forget(&self, name: &str) -> Option<FakeVm> {
        self.vms.lock().unwrap().remove(name)
    }

    pub(super) fn remember(&self, name: &str, vm: FakeVm) {
        self.vms.lock().unwrap().insert(name.to_owned(), vm);
    }

    /// A stopped VM with `disk` on it, as `create` and `clone` leave one.
    pub(super) fn add(&self, name: &str, os: &'static str, host_key: String, disk: &[u8]) {
        let dir = self.vms_dir.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("disk.img"), disk).unwrap();
        let mut vms = self.vms.lock().unwrap();
        // Never an address a VM already has.
        let place = 10 + self.next() % 200;
        let vm = FakeVm {
            os,
            status: "stopped",
            ip: format!("192.168.64.{place}"),
            mac: format!("a6:4f:2c:9e:13:{place:02x}"),
            host_key,
            pid: None,
            stop: CancelToken::new(),
            run_id: 0,
        };
        vms.insert(name.to_owned(), vm);
    }

    /// An earlier Aiden left this VM running.
    pub(super) fn leave_running(&self, name: &str) {
        let pid = self.next();
        let mut vms = self.vms.lock().unwrap();
        let vm = vms.get_mut(name).unwrap();
        (vm.status, vm.pid) = ("running", Some(pid));
    }

    fn details(&self, storage: &str, name: &str, vm: &FakeVm) -> Value {
        let stale = self.config.lock().unwrap().stale.contains(name);
        let up = vm.status == "running" && !stale;
        json!({
            "name": name,
            "os": vm.os,
            "status": match (stale, up) {
                (true, _) => "provisioning (stale)",
                (false, true) => "running",
                (false, false) => "stopped",
            },
            // Lume's own screen server is off.
            "vncUrl": null,
            "ipAddress": up.then_some(&vm.ip),
            "sshAvailable": up.then_some(true),
            "locationName": storage,
            "macAddress": vm.mac,
        })
    }

    fn create(&self, vm: &LumeLinuxVm) -> LumeRunResult {
        let config = self.config();
        if self.vm_names().contains(&vm.name) {
            return lume_failed(&format!("Virtual machine already exists with name: {}", vm.name));
        }
        if config.low_disk.contains(&vm.name) {
            return LumeRunResult { stderr: LOW_DISK_TEXT.to_owned(), ..lume_failed("") };
        }
        let host_key = config.host_key.unwrap_or_else(|| HOST_KEY.to_owned());
        self.add(&vm.name, "linux", host_key, b"base");
        lume_ok(String::new())
    }

    async fn clone_vm(&self, source: &str, target: &str) -> LumeRunResult {
        let running = |what: &str| self.is_running(source).then(|| lume_failed(what));
        if !self.vm_names().iter().any(|name| name == source) {
            return lume_failed(&format!("Virtual machine not found: {source}"));
        }
        if let Some(refused) = running(&format!("Virtual machine already running: {source}")) {
            return refused;
        }
        if self.vm_names().iter().any(|name| name == target) {
            return lume_failed(&format!("Virtual machine already exists with name: {target}"));
        }
        let delay = self.config().clone_delay_ms;
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            if let Some(torn) = running(&format!("fake lume: {source} started while its disk was being copied")) {
                return torn;
            }
        }
        let copied = self.vms.lock().unwrap().get(source).map(|vm| (vm.os, vm.host_key.clone()));
        let Some((os, host_key)) = copied else {
            return lume_failed(&format!("Virtual machine not found: {source}"));
        };
        self.add(target, os, host_key, b"clone");
        lume_ok(String::new())
    }

    /// The VM's own process: up after the boot delay, unless it was turned off first.
    fn boot(&self, name: &str, run_id: u64, stop: CancelToken) {
        let (lume, name, delay) = (self.clone(), name.to_owned(), self.config().boot_delay_ms);
        tokio::spawn(async move {
            if cancellable_wait(delay, Some(&stop)).await.is_err() || stop.is_cancelled() {
                return;
            }
            let up = {
                let mut vms = lume.vms.lock().unwrap();
                let vm = vms.get_mut(&name).filter(|vm| vm.run_id == run_id && vm.status == "starting");
                vm.map(|vm| vm.status = "running").is_some()
            };
            if up {
                lume.record(LoggedCall { kind: "vnc", name: Some(name), ..LoggedCall::default() });
            }
        });
    }

    async fn run_vm(&self, run: &LumeRun, cancel: Option<&CancelToken>) -> Result<LumeRunResult, BotComputerError> {
        let (name, config) = (&run.name, self.config());
        let shared = Path::new(&run.shared_dir);
        if !shared.is_absolute() || !shared.is_dir() {
            return Ok(lume_failed("shared directory must be an existing absolute path tagged :rw"));
        }
        if run.vnc_password.is_some() {
            return Ok(lume_failed("Aiden never turns Lume's screen server on"));
        }
        if run.mount.as_ref().is_some_and(|mount| !Path::new(mount).is_file()) {
            return Ok(lume_failed("the disk to mount is missing"));
        }
        if !self.vm_names().contains(name) {
            return Ok(lume_failed(&format!("Virtual machine not found: {name}")));
        }
        if self.is_running(name) {
            return Ok(lume_failed(&format!("Virtual machine already running: {name}")));
        }
        if config.stale.contains(name) {
            return Ok(lume_failed(&format!("Virtual machine is still being provisioned: {name}")));
        }
        let log = run.log_file.clone().unwrap_or_default();
        let started = || lume_ok(format!("Started '{name}' in the background.\nLog: {log}\n"));
        let running = self.vms.lock().unwrap().values().filter(|vm| vm.status == "running").count();
        let refusal = match () {
            () if config.low_disk.contains(name) => Some(LOW_DISK_TEXT),
            () if config.limit > 0 && running >= config.limit => Some(VM_LIMIT_TEXT),
            () => None,
        };
        // The detached launch fails, and only its log says so.
        if let Some(refusal) = refusal {
            std::fs::write(&log, refusal).unwrap();
            cancellable_wait(config.run_return_delay_ms, cancel).await?;
            return Ok(started());
        }
        let (run_id, pid, stop) = (self.next(), self.next(), CancelToken::new());
        if let Some(vm) = self.vms.lock().unwrap().get_mut(name) {
            vm.stop.cancel();
            (vm.status, vm.pid, vm.run_id, vm.stop) = ("starting", Some(pid), run_id, stop.clone());
        }
        let spawned = LoggedCall { kind: "spawned", name: Some(name.clone()), pid: Some(pid), ..LoggedCall::default() };
        self.record(spawned);
        self.boot(name, run_id, stop);
        cancellable_wait(config.run_return_delay_ms, cancel).await?;
        if config.run_fails_late.contains(name) {
            // Lume always gets as far as a VM that is up.
            wait_until("the late failure's VM", || self.is_running(name)).await;
            return Ok(lume_failed(&format!("fake lume: '{name}' was launched, then run failed")));
        }
        Ok(started())
    }

    async fn stop_vm(&self, name: &str) -> LumeRunResult {
        let config = self.config();
        let status = self.vms.lock().unwrap().get(name).map(|vm| vm.status);
        let failed = || lume_failed(&format!("Failed to stop virtual machine: {name}"));
        match status {
            None => return lume_failed(&format!("Virtual machine not found: {name}")),
            Some("running") if config.stop_fails.contains(name) => return failed(),
            Some("running") => {}
            Some("starting") if config.stop_fails_booting.contains(name) => return failed(),
            Some(_) => return lume_failed(&format!("Virtual machine not running: {name}")),
        }
        tokio::time::sleep(Duration::from_millis(config.stop_delay_ms)).await;
        if let Some(vm) = self.vms.lock().unwrap().get_mut(name) {
            (vm.status, vm.pid) = ("stopped", None);
            vm.stop.cancel();
        }
        lume_ok(String::new())
    }

    fn delete_vm(&self, name: &str) -> LumeRunResult {
        if self.config.lock().unwrap().delete_fails.contains(name) {
            return lume_failed("lume delete transient failure");
        }
        if self.is_running(name) {
            return lume_failed(&format!("Virtual machine already running: {name}"));
        }
        if self.forget(name).is_none() {
            return lume_failed(&format!("Virtual machine not found: {name}"));
        }
        let _ = std::fs::remove_dir_all(self.vms_dir.join(name));
        lume_ok(String::new())
    }
}

#[async_trait]
impl LumeRunner for FakeLume {
    async fn run(
        &self,
        _invocation: &LumeInvocation,
        command: &LumeCommand,
        options: RunLumeOptions,
    ) -> Result<LumeRunResult, BotComputerError> {
        if self.missing.load(Ordering::SeqCst) {
            return Err(BotComputerError::new(BotComputerErrorCode::LumeFailed, "The Lume helper is missing."));
        }
        let name = match command {
            LumeCommand::CreateLinux(LumeLinuxVm { name, .. })
            | LumeCommand::Create { name, .. }
            | LumeCommand::Clone { target: name, .. }
            | LumeCommand::Run(LumeRun { name, .. })
            | LumeCommand::Get { name }
            | LumeCommand::Stop { name, .. }
            | LumeCommand::Delete { name }
            | LumeCommand::Ssh { name, .. } => Some(name.clone()),
            LumeCommand::List => None,
        };
        self.record(LoggedCall {
            kind: "cli",
            op: Some(command.op_name().to_owned()),
            name,
            args: lume_args(command, &options.storage)?,
            env: options.env.clone().into_iter().collect(),
            pid: Some(self.next()),
            ..LoggedCall::default()
        });
        if let Some(on_spawn) = &options.on_spawn {
            on_spawn();
        }
        let cancel = options.cancel.as_ref();
        Ok(match command {
            LumeCommand::Create { .. } | LumeCommand::Ssh { .. } => lume_failed("Aiden only makes Linux computers"),
            LumeCommand::CreateLinux(vm) => self.create(vm),
            LumeCommand::Clone { source, target } => self.clone_vm(source, target).await,
            LumeCommand::Run(run) => {
                cancellable_wait(self.config().run_launch_delay_ms, cancel).await?;
                self.run_vm(run, cancel).await?
            }
            LumeCommand::Get { name } => {
                let vm = self.vms.lock().unwrap().get(name).cloned();
                match vm {
                    Some(vm) => lume_ok(json!([self.details(&options.storage, name, &vm)]).to_string()),
                    None => lume_failed(&format!("Virtual machine not found: {name}")),
                }
            }
            LumeCommand::List if self.config().list_fails => lume_failed("lume ls transient failure"),
            LumeCommand::List => {
                let vms = self.vms.lock().unwrap().clone();
                let listed = vms.iter().map(|(name, vm)| self.details(&options.storage, name, vm)).collect();
                lume_ok(Value::Array(listed).to_string())
            }
            LumeCommand::Stop { name, .. } => self.stop_vm(name).await,
            LumeCommand::Delete { name } => self.delete_vm(name),
        })
    }
}

/// The verified helper, or why it can't run.
pub(super) struct FakeResolver(pub(super) Option<BotComputerError>);

#[async_trait]
impl LumeResolver for FakeResolver {
    async fn resolve(&self) -> Result<LumeInvocation, BotComputerError> {
        match &self.0 {
            Some(failed) => Err(failed.clone()),
            None => Ok(LumeInvocation { command: "fake-lume".to_owned(), prefix_args: Vec::new() }),
        }
    }
}

/* ───────────────────────────── the download ───────────────────────────── */

/// Serves images by URL; anything else gets the default one.
#[derive(Default)]
pub(super) struct FakeFetcher {
    pub(super) urls: Mutex<Vec<String>>,
    pub(super) served: Mutex<HashMap<String, Vec<u8>>>,
}

#[async_trait]
impl RestoreImageFetcher for FakeFetcher {
    async fn download(
        &self,
        url: &str,
        have: u64,
        partial_path: &Path,
        _total_bytes: u64,
        _cancel: CancelToken,
        on_received: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<(), BotComputerError> {
        use std::io::Write as _;
        self.urls.lock().unwrap().push(url.to_owned());
        let bytes = self.served.lock().unwrap().get(url).cloned().unwrap_or_else(restore_image);
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(partial_path).unwrap();
        file.write_all(&bytes[usize::try_from(have).unwrap()..]).unwrap();
        on_received(bytes.len() as u64);
        Ok(())
    }
}

/* ───────────────────────────── secrets, folders, names, notes ───────────────────────────── */

/// In-memory secrets whose deletion can be made to fail, as while the Keychain is busy.
#[derive(Default)]
pub(super) struct FakeSecrets {
    map: Mutex<HashMap<String, String>>,
    pub(super) delete_fails: AtomicBool,
}

impl FakeSecrets {
    pub(super) fn get_sync(&self, name: &str) -> Option<String> {
        self.map.lock().unwrap().get(name).cloned()
    }

    pub(super) fn set_sync(&self, name: &str, value: &str) {
        self.map.lock().unwrap().insert(name.to_owned(), value.to_owned());
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.map.lock().unwrap().contains_key(name)
    }
}

#[async_trait]
impl BotComputerSecrets for FakeSecrets {
    async fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.get_sync(name))
    }

    async fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.set_sync(name, value);
        Ok(())
    }

    async fn delete_family(&self, prefix: &str) -> Result<(), String> {
        if self.delete_fails.load(Ordering::SeqCst) {
            return Err("Keychain busy".to_owned());
        }
        self.map.lock().unwrap().retain(|key, _| key != prefix && !key.starts_with(&format!("{prefix}:")));
        Ok(())
    }
}

/// Bot names are their ids, capitalised. `hook` runs first, so a test can hold a name back.
#[derive(Default)]
pub(super) struct FakeNames {
    pub(super) hook: Mutex<Option<NameHook>>,
}

pub(super) type NameHook = Arc<dyn Fn(&str) -> BoxFuture<'static, ()> + Send + Sync>;

#[async_trait]
impl BotNameProvider for FakeNames {
    async fn bot_name(&self, bot_id: &str) -> Result<String, String> {
        let hook = self.hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(bot_id).await;
        }
        let (first, rest) = bot_id.split_at(1);
        Ok(first.to_uppercase() + rest)
    }
}

/// Records the notes migrated Bots get, except from Bots whose memory refuses them.
#[derive(Default)]
pub(super) struct FakeNotes {
    pub(super) written: Mutex<Vec<(String, String)>>,
    pub(super) refuse: Mutex<HashSet<String>>,
}

impl FakeNotes {
    pub(super) fn bots(&self) -> Vec<String> {
        self.written.lock().unwrap().iter().map(|(bot_id, _)| bot_id.clone()).collect()
    }
}

#[async_trait]
impl MigrationNoteWriter for FakeNotes {
    async fn write(&self, bot_id: &str, note: &str) -> Result<(), String> {
        if self.refuse.lock().unwrap().contains(bot_id) {
            return Err("Bot memory temporarily locked".to_owned());
        }
        self.written.lock().unwrap().push((bot_id.to_owned(), note.to_owned()));
        Ok(())
    }
}

/* ───────────────────────────── this Mac's resources ───────────────────────────── */

type Reading<T> = Arc<dyn Fn() -> T + Send + Sync>;

pub(super) struct FnProbe {
    pub(super) disk: Reading<u64>,
    pub(super) mem: Reading<u64>,
}

impl FnProbe {
    pub(super) fn plenty() -> Self {
        Self { disk: Arc::new(|| PLENTY_OF_DISK), mem: Arc::new(|| 64 * GIB) }
    }
}

#[async_trait]
impl BotComputerResourceProbe for FnProbe {
    async fn free_disk_bytes(&self, _dir: &Path) -> Result<u64, String> {
        Ok((self.disk)())
    }

    async fn available_memory_bytes(&self) -> Result<u64, String> {
        Ok((self.mem)())
    }
}

/// Its memory reading waits until it is released.
pub(super) struct GateProbe {
    pub(super) released: watch::Sender<bool>,
}

#[async_trait]
impl BotComputerResourceProbe for GateProbe {
    async fn free_disk_bytes(&self, _dir: &Path) -> Result<u64, String> {
        Ok(PLENTY_OF_DISK)
    }

    async fn available_memory_bytes(&self) -> Result<u64, String> {
        self.released.subscribe().wait_for(|released| *released).await.unwrap();
        Ok(64 * GIB)
    }
}

/* ───────────────────────────── the screen ───────────────────────────── */

/// Whether a screen's port answers beyond loopback, as the test says.
#[derive(Default)]
pub(super) struct FlagExposure(pub(super) Arc<AtomicBool>);

#[async_trait]
impl VncExposureProbe for FlagExposure {
    async fn exposed(&self, _port: u16) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Holds one caller until the test lets it go.
#[derive(Default)]
pub(super) struct StartGate(Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>);

pub(super) struct GateArmed {
    pub(super) at_gate: oneshot::Receiver<()>,
    pub(super) release: oneshot::Sender<()>,
}

impl StartGate {
    pub(super) fn arm(&self) -> GateArmed {
        let ((reached, at_gate), (release, released)) = (oneshot::channel(), oneshot::channel());
        *self.0.lock().unwrap() = Some((reached, released));
        GateArmed { at_gate, release }
    }

    /// Waits here if the gate is armed.
    pub(super) async fn pass(&self) {
        let held = self.0.lock().unwrap().take();
        if let Some((reached, released)) = held {
            let _ = reached.send(());
            let _ = released.await;
        }
    }

    pub(super) fn probe(self: &Arc<Self>) -> Arc<dyn VncExposureProbe> {
        Arc::new(GatedExposure(Arc::clone(self)))
    }
}

struct GatedExposure(Arc<StartGate>);

#[async_trait]
impl VncExposureProbe for GatedExposure {
    async fn exposed(&self, _port: u16) -> bool {
        self.0.pass().await;
        false
    }
}

/// One tunnel a test opened. It holds a real loopback listener, so the real exposure check can run
/// against it.
pub(super) struct FakeTunnel {
    host: &'static str,
    pub(super) target: String,
    pub(super) remote_socket: String,
    listener: std::net::TcpListener,
    pub(super) closed: AtomicBool,
    on_exit: Arc<dyn Fn() + Send + Sync>,
}

impl FakeTunnel {
    /// The ssh behind it ended by itself.
    pub(super) fn drop_out(&self) {
        (self.on_exit)();
    }

    pub(super) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl GuestVncTunnel for FakeTunnel {
    fn host(&self) -> &str {
        self.host
    }

    fn port(&self) -> u16 {
        self.listener.local_addr().unwrap().port()
    }

    async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

pub(super) struct FakeTunnels {
    /// Where the next tunnels say they listen.
    pub(super) host: Mutex<&'static str>,
    pub(super) opened: Mutex<Vec<Arc<FakeTunnel>>>,
}

impl Default for FakeTunnels {
    fn default() -> Self {
        Self { host: Mutex::new("127.0.0.1"), opened: Mutex::default() }
    }
}

impl FakeTunnels {
    pub(super) fn all(&self) -> Vec<Arc<FakeTunnel>> {
        self.opened.lock().unwrap().clone()
    }
}

#[async_trait]
impl GuestVncTunnelOpener for FakeTunnels {
    async fn open(
        &self,
        target: &GuestSshTarget,
        remote_socket: &str,
        _cancel: Option<CancelToken>,
        on_exit: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<dyn GuestVncTunnel>, BotComputerError> {
        let tunnel = Arc::new(FakeTunnel {
            host: *self.host.lock().unwrap(),
            target: target.host.clone(),
            remote_socket: remote_socket.to_owned(),
            listener: std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap(),
            closed: AtomicBool::new(false),
            on_exit,
        });
        self.opened.lock().unwrap().push(Arc::clone(&tunnel));
        Ok(tunnel)
    }
}

/* ───────────────────────────── ssh ───────────────────────────── */

#[derive(Clone, Debug)]
pub(super) struct SshCall {
    pub(super) args: Vec<String>,
    pub(super) stdin: Option<String>,
    pub(super) stdin_file: Option<PathBuf>,
}

impl SshCall {
    /// What it ran in the guest.
    pub(super) fn script(&self) -> &str {
        self.args.last().map_or("", String::as_str)
    }
}

pub(super) type SshHook = Arc<dyn Fn(&[String]) -> BoxFuture<'static, ()> + Send + Sync>;
pub(super) type SshFails = Arc<dyn Fn(&[String]) -> bool + Send + Sync>;
pub(super) type SshOutput = Arc<dyn Fn(&[String]) -> Option<String> + Send + Sync>;

/// Plays `ssh`, `ssh-keygen` and `ssh-keyscan`.
pub(super) struct FakeProcessRunner(pub(super) Shared);

impl FakeProcessRunner {
    /// Both guest users write into the folder this Mac shares with the base, as provisioning asks.
    fn answer_folder_probe(&self, script: &str) {
        let Some((_, rest)) = script.split_once(".aiden-shared-host-") else { return };
        let nonce: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
        let shared = self.0.root.join("base-shared").join("Computer");
        let token = std::fs::read_to_string(shared.join(format!(".aiden-shared-host-{nonce}"))).unwrap();
        assert_eq!(token.trim(), format!("aiden-host-{nonce}"), "the guest reads this Mac's file");
        for user in ["lume", "aiden-bot"] {
            let name = format!(".aiden-shared-guest-{user}-{nonce}");
            std::fs::write(shared.join(name), format!("aiden-guest-{user}-{nonce}\n")).unwrap();
        }
    }
}

#[async_trait]
impl ProcessRunner for FakeProcessRunner {
    async fn run(
        &self,
        command: &str,
        args: &[String],
        options: BoundedProcessOptions,
    ) -> Result<BoundedProcessResult, BotComputerError> {
        let done = |exit_code: i32, stdout: String, stderr: &str| BoundedProcessResult {
            exit_code: Some(exit_code),
            stdout,
            stderr: stderr.to_owned(),
            truncated: false,
            timed_out: false,
        };
        let after = |flag: &str| args.iter().position(|arg| arg == flag).and_then(|at| args.get(at + 1));
        if command.ends_with("ssh-keygen") {
            let file = after("-f").unwrap();
            std::fs::write(file, "PRIVATE").unwrap();
            std::fs::write(format!("{file}.pub"), TEST_PUBLIC_KEY).unwrap();
            return Ok(done(0, String::new(), ""));
        }
        if command.ends_with("ssh-keyscan") {
            let ip = args.last().unwrap();
            let key = self.0.lume.host_key_at(ip).unwrap_or_else(|| HOST_KEY.to_owned());
            return Ok(done(0, format!("{ip} {key}\n"), ""));
        }
        self.0.ssh_calls.lock().unwrap().push(SshCall {
            args: args.to_vec(),
            stdin: options.stdin,
            stdin_file: options.stdin_file,
        });
        let hook = self.0.ssh_hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(args).await;
        }
        // As ssh with StrictHostKeyChecking=yes: the guest's own key must be pinned.
        if let Some(key) = after("--").and_then(|ip| self.0.lume.host_key_at(ip)) {
            let pinned = std::fs::read_to_string(self.0.root.join("known_hosts")).unwrap_or_default();
            if !pinned.lines().any(|line| line == format!("aiden-bot-computer {key}")) {
                return Ok(done(255, String::new(), "Host key verification failed.\n"));
            }
        }
        let fails = self.0.ssh_fail.lock().unwrap().clone();
        if fails.is_some_and(|fails| fails(args)) {
            return Ok(done(1, String::new(), "the guest step failed\n"));
        }
        self.answer_folder_probe(args.last().map_or("", String::as_str));
        let answer = self.0.ssh_stdout.lock().unwrap().clone();
        let stdout = answer.and_then(|answer| answer(args)).unwrap_or_else(|| "guest says hi\n".to_owned());
        Ok(done(0, stdout, ""))
    }
}

/* ───────────────────────────── the guest driver ───────────────────────────── */

/// A guest driver that answers the readiness probe, over whichever bridge the host opens.
#[derive(Default)]
pub(super) struct FakeDriver {
    pub(super) bridges: Mutex<Vec<GuestDriverBridgeCommand>>,
    /// The guest's desktop can't be reached, so the probe fails.
    pub(super) no_display: bool,
    pub(super) sessions_open: AtomicUsize,
    pub(super) hosts_open: AtomicUsize,
}

struct FakeDriverHost(Arc<FakeDriver>, Arc<dyn GuestDriverBridgeProvider>);

struct FakeDriverSession(Arc<FakeDriver>, AtomicBool);

pub(super) struct FakeDriverFactory(pub(super) Arc<FakeDriver>);

#[async_trait]
impl GuestDriverHostFactory for FakeDriverFactory {
    async fn create_host_with_bridge(
        &self,
        bridge: Arc<dyn GuestDriverBridgeProvider>,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn CuaDriverHostLike>, String> {
        self.0.hosts_open.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(FakeDriverHost(Arc::clone(&self.0), bridge)))
    }
}

#[async_trait]
impl CuaDriverHostLike for FakeDriverHost {
    async fn create_session(
        &self,
        _cancel: CancellationToken,
    ) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        let bridge = self.1.bridge().await.map_err(|failed| CuaDriverError::new("connection_failed", failed))?;
        self.0.bridges.lock().unwrap().push(bridge);
        self.0.sessions_open.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(FakeDriverSession(Arc::clone(&self.0), AtomicBool::new(true))))
    }

    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        self.0.hosts_open.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl CuaDriverSessionLike for FakeDriverSession {
    fn ready(&self) -> bool {
        true
    }

    fn tool_catalog(&self) -> BTreeMap<String, CuaDriverToolInfo> {
        BTreeMap::new()
    }

    async fn call_tool(
        &self,
        name: &str,
        _args: aiden_json::Object,
        _options: CuaDriverCallOptions,
    ) -> Result<aiden_json::Value, CuaDriverError> {
        let up = !self.0.no_display;
        let answer = match name {
            "check_permissions" => json!({ "x11": up, "atspi": up }),
            "health_report" => {
                json!({ "driver_version": CUA_DRIVER_VERSION, "schema_version": CUA_DRIVER_TOOL_SCHEMA })
            }
            "list_apps" => json!({ "apps": [{ "name": "Chromium", "pid": 10 }] }),
            "list_windows" => json!({ "windows": [{ "pid": 10, "window_id": 99 }] }),
            "get_window_state" => {
                let picture = json!({ "content": [{ "type": "image", "data": "base64img" }] });
                return Ok(aiden_json::to_value(&picture).unwrap());
            }
            other => panic!("the probe doesn't call {other}"),
        };
        Ok(aiden_json::to_value(&json!({ "structuredContent": answer })).unwrap())
    }

    async fn close(&self) -> Result<(), CuaDriverError> {
        if self.1.swap(false, Ordering::SeqCst) {
            self.0.sessions_open.fetch_sub(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

/// The vendored driver, or why there is none.
pub(super) struct FakeExecutable(pub(super) Result<String, String>);

#[async_trait]
impl GuestDriverExecutableProvider for FakeExecutable {
    async fn resolve(&self, _cancel: Option<CancelToken>) -> Result<String, String> {
        self.0.clone()
    }
}
