//! `main/services/foundation-models-connection.ts`: runs the native Apple Foundation Models helper.
//!
//! The helper is an app bundle, so macOS launches it through `open -W -n` and the request and its
//! answer travel as files in a private folder. The helper is therefore not our child: stopping it
//! means leaving a cancellation file, ending the PID it recorded (only while that PID still runs
//! the helper) and ending `open`.

use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_core::{Clock, SystemClock};
use aiden_pi_ai::AbortHandle;

use crate::foundation_models::{
    FoundationModelsError, HelperProcesses, HelperRequest, HelperResponse, PendingHelperStops, RunHelperRequest,
    parse_foundation_models_response, stop_recorded_helper_process,
};

/// The helper's app bundle.
pub const HELPER_APP_NAME: &str = "Aiden Foundation Models Helper.app";
/// What the helper may know of Aiden's environment, besides a fixed `PATH`.
pub const HELPER_ENV_NAMES: [&str; 6] = ["HOME", "LANG", "LC_ALL", "TMPDIR", "USER", "__CF_USER_TEXT_ENCODING"];
/// What quitting grants the helper stops still looking up their PID.
pub const HELPER_STOP_BUDGET: Duration = Duration::from_millis(1_500);

const HELPER_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";
const MAX_REQUEST_BYTES: usize = 20_000;
const MAX_STDOUT_BYTES: u64 = 64 * 1024;
const MAX_STDERR_BYTES: u64 = 8 * 1024;
/// A recorded PID is a few digits; anything longer is not one.
const MAX_PROCESS_FILE_BYTES: u64 = 64;
/// How long a stopped `open` may take to exit before the request is answered without it.
const FORCED_FINISH: Duration = Duration::from_secs(2);
/// How often a running request looks at its process and the caller's abort flag.
const POLL: Duration = Duration::from_millis(20);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(1);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn cancelled() -> FoundationModelsError {
    FoundationModelsError::new("cancelled", "Title generation was cancelled.")
}

fn failed() -> FoundationModelsError {
    FoundationModelsError::new("helper_failed", "The native helper failed.")
}

fn unavailable(missing: bool) -> FoundationModelsError {
    let code = if missing { "helper_missing" } else { "helper_failed" };
    FoundationModelsError::new(code, "The Apple Foundation Models helper is unavailable.")
}

/// `helperEnvironment()`: the few variables the helper gets, read through `get`.
pub fn helper_environment(get: impl Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let mut env = vec![("PATH".to_owned(), HELPER_PATH.to_owned())];
    for name in HELPER_ENV_NAMES {
        if let Some(value) = get(name).filter(|value| !value.is_empty()) {
            env.push((name.to_owned(), value));
        }
    }
    env
}

/// `defaultHelperPath()`: beside the resources of a packaged app, else in the checkout's native
/// build output.
pub fn helper_app_path(is_packaged: bool, resources_path: &Path, app_path: &Path) -> PathBuf {
    if is_packaged {
        // `<Aiden.app>/Contents/Resources` → `<Aiden.app>/Contents/Helpers`.
        resources_path.parent().unwrap_or(resources_path).join("Helpers").join(HELPER_APP_NAME)
    } else {
        app_path.join("build").join("native").join(HELPER_APP_NAME)
    }
}

/// How the helper is launched.
#[derive(Debug, Clone)]
pub struct HelperLaunch {
    /// The program that launches the bundle and waits for it (`/usr/bin/open`).
    pub open_program: PathBuf,
    /// The helper's app bundle.
    pub helper_app: PathBuf,
    /// Where the private exchange folders are made.
    pub temp_dir: PathBuf,
    /// The helper's whole environment ([`helper_environment`]).
    pub env: Vec<(String, String)>,
}

impl HelperLaunch {
    /// Launches `helper_app` through `/usr/bin/open`.
    pub fn new(helper_app: PathBuf, env: Vec<(String, String)>) -> Self {
        Self { open_program: PathBuf::from("/usr/bin/open"), helper_app, temp_dir: std::env::temp_dir(), env }
    }
}

/// [`HelperProcesses`] over `/bin/ps` and SIGTERM.
#[derive(Debug, Clone)]
pub struct SystemHelperProcesses {
    /// The environment `ps` runs with.
    pub env: Vec<(String, String)>,
}

impl HelperProcesses for SystemHelperProcesses {
    fn executable(&self, pid: u32) -> Option<String> {
        let mut child = Command::new("/bin/ps")
            .args(["-o", "comm=", "-p", &pid.to_string()])
            .env_clear()
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn_locked()
            .ok()?;
        let stdout = child.stdout.take();
        let (done, answer) = channel();
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let read = stdout.map(|stdout| stdout.take(16 * 1024).read_to_end(&mut text));
            drop(done.send(matches!(read, Some(Ok(_))).then_some(text)));
        });
        let text = answer.recv_timeout(LOOKUP_TIMEOUT);
        if text.is_err() {
            child.kill().ok();
        }
        let succeeded = child.wait().is_ok_and(|status| status.success());
        let text = text.ok().flatten().filter(|_| succeeded)?;
        let executable = String::from_utf8_lossy(&text).trim().to_owned();
        (!executable.is_empty()).then_some(executable)
    }

    fn terminate(&self, pid: u32) -> bool {
        terminate_process(pid)
    }
}

#[cfg(unix)]
fn terminate_process(pid: u32) -> bool {
    use rustix::process::{Pid, Signal, kill_process};
    let pid = i32::try_from(pid).ok().and_then(Pid::from_raw);
    pid.is_some_and(|pid| kill_process(pid, Signal::TERM).is_ok())
}

#[cfg(not(unix))]
fn terminate_process(_pid: u32) -> bool {
    false
}

/// A shared [`HelperProcesses`], for the stop's own thread.
struct SharedProcesses(Arc<dyn HelperProcesses + Send + Sync>);

impl HelperProcesses for SharedProcesses {
    fn executable(&self, pid: u32) -> Option<String> {
        self.0.executable(pid)
    }
    fn terminate(&self, pid: u32) -> bool {
        self.0.terminate(pid)
    }
}

/// `fs.mkdtemp` with mode 0700: a new folder only this user can open. Creating it fails when the
/// name is taken, so a folder planted in advance is never used.
fn create_exchange_folder(base: &Path) -> std::io::Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut attempts = 0;
    loop {
        let mut random = [0_u8; 12];
        let filled = std::fs::File::open("/dev/urandom").and_then(|mut source| source.read_exact(&mut random));
        let suffix = if filled.is_ok() {
            random.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        } else {
            format!("{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
        };
        let folder = base.join(format!("aiden-foundation-models-{suffix}"));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        attempts += 1;
        match builder.create(&folder) {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempts < 16 => {}
            Err(error) => return Err(error),
        }
    }
}

/// Writes a new file only this user can read.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// Reads at most `limit` bytes and one more, so the caller can tell a longer file.
fn read_bounded(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The files one request exchanges with the helper; the folder goes when this does.
struct Exchange(PathBuf);

impl Exchange {
    fn request(&self) -> PathBuf {
        self.0.join("request.json")
    }
    fn response(&self) -> PathBuf {
        self.0.join("response.json")
    }
    fn process(&self) -> PathBuf {
        self.0.join("process-id")
    }
    fn cancellation(&self) -> PathBuf {
        self.0.join("cancelled")
    }
    fn remove(&self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

impl Drop for Exchange {
    fn drop(&mut self) {
        self.remove();
    }
}

enum Event {
    /// The helper wrote more than it may; the error says where.
    TooLarge(&'static str),
    /// One of the two output pipes ended.
    PipeClosed,
    /// The connection was disposed.
    Disposed,
}

/// `open` while it runs.
struct Running {
    child: Option<Child>,
    status: Option<ExitStatus>,
}

impl Running {
    /// The exit status once `open` has exited. A failed look counts as still running.
    fn exited(&mut self) -> Option<ExitStatus> {
        if self.status.is_none()
            && let Some(child) = &mut self.child
        {
            self.status = child.try_wait().ok().flatten();
        }
        self.status
    }
}

struct ActiveRequest {
    id: u64,
    exchange: Exchange,
    running: Mutex<Running>,
    events: Sender<Event>,
}

impl ActiveRequest {
    /// `terminateHelper()`.
    fn terminate(&self, inner: &Inner) {
        // Without it, removing the request still keeps a late launch from generating.
        write_private(&self.exchange.cancellation(), b"").ok();
        let mut running = lock(&self.running);
        // `open -W` exits with the helper, so once it is gone the recorded PID may already belong
        // to another process.
        if running.exited().is_some() {
            return;
        }
        if let Ok(recorded) = read_bounded(&self.exchange.process(), MAX_PROCESS_FILE_BYTES) {
            let recorded = String::from_utf8_lossy(&recorded).into_owned();
            let helper_app = inner.launch.helper_app.to_string_lossy().into_owned();
            let processes = SharedProcesses(Arc::clone(&inner.processes));
            inner.stops.track(move || {
                stop_recorded_helper_process(&recorded, &helper_app, &processes);
            });
        }
        // Not yet reaped (checked above, under the same lock), so this PID is still `open`.
        if let Some(child) = &running.child {
            terminate_process(child.id());
        }
    }

    /// Takes the end of `open` off this thread, so that it never stays a zombie.
    fn reap_later(&self) {
        let mut running = lock(&self.running);
        if running.exited().is_none()
            && let Some(mut child) = running.child.take()
        {
            std::thread::spawn(move || child.wait());
        }
    }
}

#[derive(Default)]
struct Registry {
    disposing: bool,
    next_id: u64,
    active: Vec<Arc<ActiveRequest>>,
}

struct Inner {
    launch: HelperLaunch,
    processes: Arc<dyn HelperProcesses + Send + Sync>,
    clock: Arc<dyn Clock>,
    registry: Mutex<Registry>,
    stops: PendingHelperStops,
}

/// Runs helper requests, and stops them when Aiden quits.
#[derive(Clone)]
pub struct FoundationModelsHelper(Arc<Inner>);

impl std::fmt::Debug for FoundationModelsHelper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FoundationModelsHelper").field("launch", &self.0.launch).finish_non_exhaustive()
    }
}

/// Counts what one output pipe carries. It keeps reading past the limit, so the writer never
/// blocks on a full pipe while it is being stopped.
fn watch_pipe(pipe: Option<impl Read + Send + 'static>, limit: u64, too_large: &'static str, events: Sender<Event>) {
    std::thread::spawn(move || {
        if let Some(mut pipe) = pipe {
            let mut buffer = [0_u8; 8 * 1024];
            let mut total = 0_u64;
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        let within = total <= limit;
                        total += count as u64;
                        if within && total > limit {
                            drop(events.send(Event::TooLarge(too_large)));
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        }
        drop(events.send(Event::PipeClosed));
    });
}

impl FoundationModelsHelper {
    /// A runner over this Mac's processes.
    pub fn new(launch: HelperLaunch) -> Self {
        let processes = SystemHelperProcesses { env: launch.env.clone() };
        Self::with_processes(launch, Arc::new(processes))
    }

    /// A runner that looks up and stops recorded PIDs through `processes`.
    pub fn with_processes(launch: HelperLaunch, processes: Arc<dyn HelperProcesses + Send + Sync>) -> Self {
        Self(Arc::new(Inner {
            launch,
            processes,
            clock: Arc::new(SystemClock::new()),
            registry: Mutex::default(),
            stops: PendingHelperStops::default(),
        }))
    }

    /// This runner as the connection asks it.
    pub fn requests(&self) -> Arc<RunHelperRequest> {
        let helper = self.clone();
        Arc::new(move |request, timeout, abort| helper.run(request, timeout, abort))
    }

    /// `runHelperRequest`: asks the helper once and blocks until it answers, fails, runs out of
    /// `timeout`, is aborted, or the connection is disposed.
    ///
    /// # Errors
    /// `invalid_request`, `cancelled`, `timeout`, `helper_missing`, `helper_failed`,
    /// `output_too_large` or `invalid_response`.
    pub fn run(
        &self,
        request: HelperRequest<'_>,
        timeout: Duration,
        abort: Option<&AbortHandle>,
    ) -> Result<HelperResponse, FoundationModelsError> {
        let inner = &self.0;
        let payload = aiden_json::to_string(&request.to_value());
        if payload.len() > MAX_REQUEST_BYTES {
            return Err(FoundationModelsError::new("invalid_request", "The native title request is too large."));
        }
        let aborted = || abort.is_some_and(AbortHandle::is_aborted);
        if aborted() || lock(&inner.registry).disposing {
            return Err(cancelled());
        }
        // `open` reports a missing bundle only as a failed exit, so look first.
        if !inner.launch.helper_app.exists() {
            return Err(unavailable(true));
        }
        let unprepared =
            |_| FoundationModelsError::new("helper_failed", "The native title request could not be prepared.");
        let exchange = Exchange(create_exchange_folder(&inner.launch.temp_dir).map_err(unprepared)?);
        write_private(&exchange.request(), payload.as_bytes()).map_err(unprepared)?;

        let deadline = inner.clock.monotonic() + timeout;
        let (active, events) = self.launch(exchange, &aborted)?;
        let result = self.wait(&active, &events, deadline, &aborted);
        lock(&inner.registry).active.retain(|other| other.id != active.id);
        active.reap_later();
        active.exchange.remove();
        result
    }

    /// Starts `open` and registers the request, unless the connection was disposed meanwhile. One
    /// lock covers both, so `dispose` either sees this request or keeps it from launching.
    fn launch(
        &self,
        exchange: Exchange,
        aborted: &dyn Fn() -> bool,
    ) -> Result<(Arc<ActiveRequest>, Receiver<Event>), FoundationModelsError> {
        let inner = &self.0;
        let mut registry = lock(&inner.registry);
        if registry.disposing || aborted() {
            return Err(cancelled());
        }
        let mut child = Command::new(&inner.launch.open_program)
            .args(["-W", "-n"])
            .arg(&inner.launch.helper_app)
            .arg("--args")
            .arg("--request-file")
            .arg(exchange.request())
            .arg("--response-file")
            .arg(exchange.response())
            .arg("--process-file")
            .arg(exchange.process())
            .arg("--cancellation-file")
            .arg(exchange.cancellation())
            .env_clear()
            .envs(inner.launch.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn_locked()
            .map_err(|error| unavailable(error.kind() == std::io::ErrorKind::NotFound))?;
        let (events, received) = channel();
        watch_pipe(child.stdout.take(), MAX_STDOUT_BYTES, "The native helper returned too much data.", events.clone());
        watch_pipe(
            child.stderr.take(),
            MAX_STDERR_BYTES,
            "The native helper returned too much diagnostic data.",
            events.clone(),
        );
        registry.next_id += 1;
        let active = Arc::new(ActiveRequest {
            id: registry.next_id,
            exchange,
            running: Mutex::new(Running { child: Some(child), status: None }),
            events,
        });
        registry.active.push(Arc::clone(&active));
        Ok((active, received))
    }

    fn wait(
        &self,
        active: &ActiveRequest,
        events: &Receiver<Event>,
        deadline: Duration,
        aborted: &dyn Fn() -> bool,
    ) -> Result<HelperResponse, FoundationModelsError> {
        let inner = &self.0;
        let mut open_pipes = 2;
        // Why the request was stopped, and when to stop waiting for `open` to notice.
        let mut stopping: Option<(FoundationModelsError, Duration)> = None;
        loop {
            // This request holds a sender itself, so the channel never disconnects first.
            let event = events.recv_timeout(POLL).ok();
            let mut stop = None;
            match event {
                Some(Event::Disposed) => return Err(cancelled()),
                Some(Event::PipeClosed) => open_pipes -= 1,
                Some(Event::TooLarge(message)) => stop = Some(FoundationModelsError::new("output_too_large", message)),
                None => {}
            }
            let now = inner.clock.monotonic();
            if let Some((error, forced_at)) = &stopping {
                let closed = open_pipes == 0 && lock(&active.running).exited().is_some();
                if closed || now >= *forced_at {
                    return Err(error.clone());
                }
                continue;
            }
            if stop.is_none() {
                if lock(&inner.registry).disposing {
                    return Err(cancelled());
                }
                if open_pipes == 0
                    && let Some(status) = lock(&active.running).exited()
                {
                    return read_response(active, status);
                }
                if aborted() {
                    stop = Some(cancelled());
                } else if now >= deadline {
                    stop = Some(FoundationModelsError {
                        retryable: true,
                        ..FoundationModelsError::new("timeout", "The native helper timed out.")
                    });
                }
            }
            if let Some(error) = stop {
                active.terminate(inner);
                stopping = Some((error, now + FORCED_FINISH));
            }
        }
    }

    /// `disposeFoundationModelsConnection()`: cancels every running request and refuses new ones.
    /// The helper stops it starts are tracked before it returns.
    pub fn dispose(&self) {
        // The lock is held to the end: an ending `run` takes it before it removes its exchange
        // folder, which would lose the recorded PID before `terminate` has read it.
        let mut registry = lock(&self.0.registry);
        registry.disposing = true;
        for request in std::mem::take(&mut registry.active) {
            request.events.send(Event::Disposed).ok();
            request.terminate(&self.0);
            request.exchange.remove();
        }
    }

    /// `settleFoundationModelsHelperStops(budgetMs)`: waits, bounded, for helper stops still
    /// checking the recorded PID before signalling it.
    pub fn settle_stops(&self, budget: Duration) -> bool {
        self.0.stops.settle_within(budget)
    }
}

fn read_response(active: &ActiveRequest, status: ExitStatus) -> Result<HelperResponse, FoundationModelsError> {
    if !status.success() {
        return Err(FoundationModelsError::new("helper_failed", "The Apple Foundation Models helper failed."));
    }
    let response = read_bounded(&active.exchange.response(), MAX_STDOUT_BYTES).map_err(|_| failed())?;
    if response.len() as u64 > MAX_STDOUT_BYTES {
        return Err(FoundationModelsError::new("output_too_large", "The native helper returned too much data."));
    }
    parse_foundation_models_response(&String::from_utf8_lossy(&response))
}
