//! Owns every Bot computer: one Linux VM Bots share, dedicated ones, and the base they are cloned
//! from (`main/services/bot-computers/host.ts`).
//!
//! - Listing, status, startup and onboarding never start a VM or download anything.
//! - A computer starts only for a Bot's call, a routine, its Computer tab, or the sign-in card.
//! - Set up and Update base start the base only.
//! - A guest's screen is reached through ssh from this Mac's loopback; Lume's own screen server
//!   stays off, because it listens on every address.

mod base_build;
mod computers;
mod deps;
mod leases;
mod lume;
mod places;
mod reconcile;
mod running;
mod runtime;
mod setup;
mod status;
mod turns;
mod workspace;

pub use computers::{BotComputerAssignResult, CreatedComputer, DeleteComputerOptions};
pub use deps::{
    BotComputerDirProvider, BotComputerHostDependencies, BotComputerSecrets, BotNameProvider,
    DefaultBotComputerDirProvider, GuestDriverExecutableProvider, HostPlatformInfo, HostSupport, LumeResolver,
    LumeRunner, MemoryBotComputerSecrets, MigrationNoteWriter, ScheduleCancel, Scheduler, SystemLumeResolver,
    SystemLumeRunner, SystemVncExposureProbe, UnconfiguredBotComputerSecrets, UnconfiguredResourceProbe,
    VncExposureProbe,
};
pub use leases::BotComputerLease;

use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::bounded_process::CancelToken;
use crate::control::BotComputerControlRegistry;
use crate::lume_cli::LumeInvocation;
use crate::release::BOT_COMPUTER_LINUX_MEMORY_BYTES;
use crate::restore_image_download::{RestoreImageDownloader, RestoreImageDownloaderOptions};
use crate::screen_tunnel::{GuestVncTunnelOpener, SshVncTunnelOpener};
use crate::sessions::BotComputerActivity;
use crate::shared::{
    BOT_COMPUTER_MAX_RUNNING_CHOICES, BOT_COMPUTER_SET_UP_OFF, BotComputerRunState, BotComputerSetupState,
    BotComputerUnsupportedReason,
};
use crate::ssh::{
    GuestCommandOptions, GuestSshPaths, GuestSshTarget, guest_ssh_environment, guest_ssh_paths, run_guest_command,
};
use crate::store::{BotComputersState, BotComputersStore};
use crate::types::{BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult};
use runtime::{Runtime, Settled};
use turns::{Gate, Turns};

/// The least memory a base, or the only running computer, starts with.
const MIN_MEMORY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const NOT_SET_UP: &str = "Set up Bot computers in Settings first.";
const BASE_BUSY: &str = "Wait for the base computer to finish updating.";
const LEASE_CANCELLED: &str = "Waiting for the computer was cancelled.";
const START_CANCELLED: &str = "Starting the computer was cancelled.";

fn error(code: BotComputerErrorCode, message: impl Into<String>) -> BotComputerError {
    BotComputerError::new(code, message)
}

fn cancelled(message: &str) -> BotComputerError {
    error(BotComputerErrorCode::Cancelled, message)
}

fn cancelled_start() -> BotComputerError {
    cancelled(START_CANCELLED)
}

fn setup_cancelled() -> BotComputerError {
    cancelled("Setting up Bot computers was cancelled.")
}

fn quitting() -> BotComputerError {
    error(BotComputerErrorCode::Busy, "Aiden is quitting.")
}

fn invalid(message: impl Into<String>) -> BotComputerError {
    error(BotComputerErrorCode::Invalid, message)
}

/// The state file couldn't be read or written.
fn state_error(message: String) -> BotComputerError {
    error(BotComputerErrorCode::LumeFailed, message)
}

fn is_cancelled(cancel: Option<&CancelToken>) -> bool {
    cancel.is_some_and(CancelToken::is_cancelled)
}

async fn until_cancelled(cancel: Option<&CancelToken>) {
    match cancel {
        Some(cancel) => cancel.cancelled().await,
        None => std::future::pending().await,
    }
}

/// Wait for a turn to pass; only this caller's wait ends when it gives up (`untilDone`).
async fn until_passed(gate: Gate, cancel: Option<&CancelToken>, message: &str) -> Result<(), BotComputerError> {
    if is_cancelled(cancel) {
        return Err(cancelled(message));
    }
    tokio::select! {
        () = turns::passed(gate) => Ok(()),
        () = until_cancelled(cancel) => Err(cancelled(message)),
    }
}

struct Dirs {
    vms: PathBuf,
    /// The Computer folder of every computer that isn't one Bot's older own.
    computers: PathBuf,
    home: PathBuf,
    logs: PathBuf,
    images: PathBuf,
    base_shared_root: PathBuf,
    base_shared: PathBuf,
}

impl Dirs {
    fn new(root: &Path) -> Self {
        let base_shared_root = root.join("base-shared");
        Self {
            vms: root.join("vms"),
            computers: root.join("computers"),
            home: root.join("home"),
            logs: root.join("logs"),
            images: root.join("restore-images"),
            base_shared: base_shared_root.join("Computer"),
            base_shared_root,
        }
    }

    fn all(&self) -> [&Path; 6] {
        [&self.vms, &self.computers, &self.home, &self.logs, &self.images, &self.base_shared_root]
    }
}

struct SetupTask {
    cancel: CancelToken,
    result: Settled<()>,
}

struct DiskUse {
    at: u64,
    total_bytes: u64,
    by_computer: HashMap<String, u64>,
}

type ChangeListener = Arc<dyn Fn(Option<&str>) + Send + Sync>;

struct HostInner {
    setup_state: Option<BotComputerSetupState>,
    setup_task: Option<SetupTask>,
    shutting_down: bool,
    /// A base being built boots as a VM too, so it holds one of the running places.
    base_holds_slot: bool,
    /// By computer id. Taken before any one runtime's own lock.
    runtimes: IndexMap<String, Arc<Runtime>>,
    stale: HashSet<String>,
    /// Which change made a computer, so undoing that change can delete it and nothing else can.
    creation_tokens: HashMap<String, String>,
    /// Clones reading the base's disk. Set up and Update base wait for them.
    copies: Vec<(u64, Gate)>,
    disk_use: Option<DiskUse>,
    listeners: Vec<(u64, ChangeListener)>,
    next_id: u64,
}

/// `createBotComputerHost`.
#[derive(Clone)]
pub struct BotComputerHostService {
    deps: Arc<BotComputerHostDependencies>,
    dirs: Arc<Dirs>,
    ssh_paths: GuestSshPaths,
    store: BotComputersStore,
    downloader: RestoreImageDownloader,
    tunnels: Arc<dyn GuestVncTunnelOpener>,
    control: BotComputerControlRegistry,
    activity: BotComputerActivity,
    turns: Turns,
    /// Which computer each Bot is on, for answers that can't wait for the state file. Its lock is
    /// never held while another is taken.
    assignments: Arc<Mutex<IndexMap<String, String>>>,
    /// Held from reading the state file to noting its assignments, so an older read never replaces a
    /// newer one.
    state_order: Arc<tokio::sync::Mutex<()>>,
    inner: Arc<Mutex<HostInner>>,
    /// Told whenever a place computers run in may be free.
    slot_freed: Arc<tokio::sync::Notify>,
    /// Cancelled first when Aiden quits: it ends any `lume run` still launching, at once.
    quitting: CancelToken,
    lume_invocation: Arc<tokio::sync::Mutex<Option<LumeInvocation>>>,
}

/// Ends when a clone has finished reading the base.
struct Copying {
    host: BotComputerHostService,
    id: u64,
    over: tokio::sync::watch::Sender<bool>,
}

impl Drop for Copying {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.host.inner.lock() {
            inner.copies.retain(|(id, _)| *id != self.id);
        }
        let _ = self.over.send(true);
    }
}

impl BotComputerHostService {
    /// `createBotComputerHost(deps)`.
    pub fn from_deps(deps: BotComputerHostDependencies) -> Result<Self, String> {
        let dirs = Dirs::new(&deps.root);
        let ssh_paths = guest_ssh_paths(&deps.root);
        let downloader = RestoreImageDownloader::new(RestoreImageDownloaderOptions {
            image: deps.image.clone(),
            fetcher: deps.fetcher.clone(),
            ..RestoreImageDownloaderOptions::new(
                dirs.images.clone(),
                Arc::new(deps::ResourceDiskProbe(Arc::clone(&deps.resources))),
            )
        })?;
        let tunnels = deps.vnc_tunnel.clone().unwrap_or_else(|| {
            Arc::new(SshVncTunnelOpener {
                paths: ssh_paths.clone(),
                env: guest_ssh_environment(&deps.env, &dirs.home),
                ssh_command: deps.ssh_command.clone().unwrap_or_else(|| "/usr/bin/ssh".to_owned()),
                timeout: Duration::from_secs(15),
            })
        });
        let control = deps.control.clone().unwrap_or_default();
        let activity = deps.activity.clone().unwrap_or_default();
        let assignments: Arc<Mutex<IndexMap<String, String>>> = Arc::default();
        let (scopes, members) = (Arc::clone(&assignments), Arc::clone(&assignments));
        control.set_scope_resolver(
            move |bot_id| scopes.lock().unwrap().get(bot_id).cloned().unwrap_or_else(|| bot_id.to_owned()),
            move |scope| bots_on(&members.lock().unwrap(), scope),
        );
        let host = Self {
            store: BotComputersStore::new(deps.root.join("state.json")),
            deps: Arc::new(deps),
            dirs: Arc::new(dirs),
            ssh_paths,
            downloader,
            tunnels,
            control,
            activity,
            turns: Turns::default(),
            assignments,
            state_order: Arc::default(),
            inner: Arc::new(Mutex::new(HostInner {
                setup_state: None,
                setup_task: None,
                shutting_down: false,
                base_holds_slot: false,
                runtimes: IndexMap::new(),
                stale: HashSet::new(),
                creation_tokens: HashMap::new(),
                copies: Vec::new(),
                disk_use: None,
                listeners: Vec::new(),
                next_id: 1,
            })),
            slot_freed: Arc::default(),
            quitting: CancelToken::new(),
            lume_invocation: Arc::default(),
        };
        // Both registries live as long as the host's own clones of them, so neither is unsubscribed.
        let changed = host.clone();
        drop(host.control.on_change(move |bot_id| changed.emit(Some(bot_id))));
        let changed = host.clone();
        drop(host.activity.on_change(move |bot_id| changed.emit(Some(bot_id))));
        Ok(host)
    }

    pub fn control(&self) -> BotComputerControlRegistry {
        self.control.clone()
    }

    pub fn activity(&self) -> BotComputerActivity {
        self.activity.clone()
    }

    pub fn root(&self) -> &Path {
        &self.deps.root
    }

    pub fn on_change(&self, listener: ChangeListener) -> impl FnOnce() + Send + 'static {
        let id = self.next_id();
        self.inner.lock().unwrap().listeners.push((id, listener));
        let inner = Arc::clone(&self.inner);
        move || inner.lock().unwrap().listeners.retain(|(listener, _)| *listener != id)
    }

    /// Tell listeners something changed: for one Bot, or for all of them.
    fn emit(&self, bot_id: Option<&str>) {
        let listeners: Vec<ChangeListener> = {
            let mut inner = self.inner.lock().unwrap();
            inner.disk_use = None;
            inner.listeners.iter().map(|(_, listener)| Arc::clone(listener)).collect()
        };
        for listener in listeners {
            listener(bot_id);
        }
    }

    fn emit_vm(&self, computer_id: &str) {
        match self.members(computer_id).as_slice() {
            [only] => self.emit(Some(only)),
            _ => self.emit(None),
        }
    }

    fn log(&self, message: &str, error: Option<&str>) {
        if let Some(log) = &self.deps.log {
            match error {
                Some(error) => log(&format!("{message} {error}")),
                None => log(message),
            }
        }
    }

    fn now(&self) -> u64 {
        (self.deps.now_ms)()
    }

    fn next_id(&self) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        inner.next_id += 1;
        inner.next_id
    }

    /// The Bots on a computer, as last read.
    fn members(&self, computer_id: &str) -> Vec<String> {
        bots_on(&self.assignments.lock().unwrap(), computer_id)
    }

    /// The computer a Bot is on, as last read.
    fn assigned(&self, bot_id: &str) -> Option<String> {
        self.assignments.lock().unwrap().get(bot_id).cloned()
    }

    fn remember(&self, state: BotComputersState) -> BotComputersState {
        self.assignments.lock().unwrap().clone_from(&state.assignments);
        state
    }

    async fn read_state(&self) -> Result<BotComputersState, BotComputerError> {
        let _order = self.state_order.lock().await;
        self.store.read().await.map(|state| self.remember(state)).map_err(state_error)
    }

    async fn update_state(
        &self,
        change: impl FnOnce(&mut BotComputersState) + Send,
    ) -> Result<BotComputersState, BotComputerError> {
        let _order = self.state_order.lock().await;
        self.store.update(change).await.map(|state| self.remember(state)).map_err(state_error)
    }

    async fn clear_state(&self) -> Result<(), BotComputerError> {
        let _order = self.state_order.lock().await;
        self.store.clear().await.map_err(state_error)?;
        self.assignments.lock().unwrap().clear();
        Ok(())
    }

    fn existing_runtime(&self, computer_id: &str) -> Option<Arc<Runtime>> {
        self.inner.lock().unwrap().runtimes.get(computer_id).cloned()
    }

    fn runtime(&self, computer_id: &str) -> Arc<Runtime> {
        Arc::clone(self.inner.lock().unwrap().runtimes.entry(computer_id.to_owned()).or_default())
    }

    /// Whether `entry` is still this computer's runtime: a deleted one has none.
    fn is_current(&self, computer_id: &str, entry: &Arc<Runtime>) -> bool {
        self.existing_runtime(computer_id).is_none_or(|current| Arc::ptr_eq(&current, entry))
    }

    /// Whether the Bot left this computer, or something is changing either (`assignmentDrifted`).
    fn drifted(&self, bot_id: &str, computer_id: &str, entry: &Arc<Runtime>) -> bool {
        self.turns.holding(bot_id, Some(computer_id)).is_some()
            || self.assigned(bot_id).as_deref() != Some(computer_id)
            || !self.is_current(computer_id, entry)
    }

    fn is_stale(&self, computer_id: &str) -> bool {
        self.inner.lock().unwrap().stale.contains(computer_id)
    }

    fn shutting_down(&self) -> bool {
        self.inner.lock().unwrap().shutting_down
    }

    fn is_live(&self, computer_id: &str) -> bool {
        self.existing_runtime(computer_id).is_some_and(|entry| entry.lock().live())
    }

    /// Whether anyone is using, or waiting to use, a computer.
    fn is_busy(&self, computer_id: &str, entry: &Runtime) -> bool {
        let in_use = {
            let entry = entry.lock();
            entry.commands > 0 || entry.active_bot_id.is_some() || !entry.waiters.is_empty()
        };
        in_use
            || self.control.controller_for_scope(computer_id) == crate::shared::BotComputerController::Person
            || self.control.active_actions_for_scope(computer_id) > 0
    }

    /// Places in use. A caller that takes one checks and marks it under one lock, so two starts
    /// never share the last.
    fn occupied_in(inner: &HostInner) -> usize {
        inner.runtimes.values().filter(|entry| entry.lock().holds_slot()).count() + usize::from(inner.base_holds_slot)
    }

    fn occupied(&self) -> usize {
        Self::occupied_in(&self.inner.lock().unwrap())
    }

    /// How many computers this Mac's memory allows at once, from 1 to 4. What running ones already
    /// use counts as available; a starting one's memory is still free, so it isn't counted twice.
    async fn max_running_limit(&self) -> u8 {
        let Ok(available) = self.deps.resources.available_memory_bytes().await else {
            return 2;
        };
        let running = {
            let inner = self.inner.lock().unwrap();
            inner.runtimes.values().filter(|entry| entry.lock().state == BotComputerRunState::Running).count()
        };
        let total = available.saturating_add(running as u64 * BOT_COMPUTER_LINUX_MEMORY_BYTES);
        let most = BOT_COMPUTER_MAX_RUNNING_CHOICES.last().copied().unwrap_or(1);
        u8::try_from(total / BOT_COMPUTER_LINUX_MEMORY_BYTES).unwrap_or(most).clamp(1, most)
    }

    async fn name(&self, bot_id: &str) -> String {
        let name = match &self.deps.bot_name {
            Some(names) => names.bot_name(bot_id).await.ok(),
            None => None,
        };
        name.unwrap_or_else(|| "the Bot".to_owned())
    }

    async fn possessive(&self, bot_id: &str) -> String {
        format!("{}'s", self.name(bot_id).await)
    }

    async fn no_computer(&self, bot_id: &str) -> BotComputerError {
        error(BotComputerErrorCode::NoComputer, format!("{} doesn't have a computer yet.", self.name(bot_id).await))
    }

    /// Refuse to make, change or start a computer: where none can run, and while `set_up_off`. Every
    /// start passes here, so computers that an earlier Aiden set up stay off too.
    fn ensure_supported(&self) -> Result<(), BotComputerError> {
        let support = (self.deps.support)();
        if support.ok {
            if self.deps.set_up_off {
                return Err(error(BotComputerErrorCode::Unsupported, BOT_COMPUTER_SET_UP_OFF));
            }
            return Ok(());
        }
        Err(error(
            BotComputerErrorCode::Unsupported,
            match support.reason {
                Some(BotComputerUnsupportedReason::HostOs) => "Bot computers need macOS 14 or later.",
                _ => "Bot computers need a Mac with Apple silicon.",
            },
        ))
    }

    /// Refuse a clone while there is no base, or while Set up or Update base is making one.
    fn ensure_base(&self, state: &BotComputersState) -> Result<(), BotComputerError> {
        if !status::ready(state) {
            return Err(error(BotComputerErrorCode::NotSetUp, NOT_SET_UP));
        }
        if self.inner.lock().unwrap().setup_task.is_some() {
            return Err(error(BotComputerErrorCode::Busy, BASE_BUSY));
        }
        Ok(())
    }

    /// Hold the base still while a clone reads it. Refused, in the same step, once a build began.
    fn begin_copy(&self) -> Result<Copying, BotComputerError> {
        let mut inner = self.inner.lock().unwrap();
        if inner.setup_task.is_some() {
            return Err(error(BotComputerErrorCode::Busy, BASE_BUSY));
        }
        inner.next_id += 1;
        let id = inner.next_id;
        let (over, gate) = tokio::sync::watch::channel(false);
        inner.copies.push((id, gate));
        drop(inner);
        Ok(Copying { host: self.clone(), id, over })
    }

    async fn copies_settled(&self) {
        loop {
            let Some(gate) = self.inner.lock().unwrap().copies.first().map(|(_, gate)| gate.clone()) else {
                return;
            };
            turns::passed(gate).await;
        }
    }

    /// Run a change to its end even when the caller stops waiting for it: a clone left halfway would
    /// have a VM that no record names.
    async fn to_the_end<T: Send + 'static>(
        &self,
        change: impl Future<Output = Result<T, BotComputerError>> + Send + 'static,
    ) -> Result<T, BotComputerError> {
        match tokio::spawn(change).await {
            Ok(result) => result,
            Err(failed) => {
                self.log("A Bot computer change stopped unexpectedly.", Some(&failed.to_string()));
                Err(error(BotComputerErrorCode::LumeFailed, "Something went wrong with the Bot's computer. Try again."))
            }
        }
    }

    /// Run a command in a guest as the desktop user, over ssh.
    async fn guest_ssh(
        &self,
        target: &GuestSshTarget,
        command: &str,
        options: GuestCommandOptions,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        run_guest_command(
            target,
            command,
            options,
            &self.ssh_paths,
            guest_ssh_environment(&self.deps.env, &self.dirs.home),
            self.deps.ssh_command.as_deref(),
            self.deps.run_process.as_ref(),
        )
        .await
    }
}

fn bots_on(assignments: &IndexMap<String, String>, computer_id: &str) -> Vec<String> {
    assignments.iter().filter(|(_, id)| *id == computer_id).map(|(bot_id, _)| bot_id.clone()).collect()
}

/// The end of a tool's output, for the log.
fn tail(text: &str) -> &str {
    let from = text.char_indices().rev().nth(599).map_or(0, |(index, _)| index);
    &text[from..]
}

fn random_hex(bytes: usize) -> String {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).expect("the system random source");
    raw.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Make a folder only this Mac's user can open.
fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    set_mode(path, 0o700)
}

fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Run on the current runtime, or on one of its own when called from a plain thread.
pub(crate) fn spawn_detached(task: impl Future<Output = ()> + Send + 'static) {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(task);
        return;
    }
    std::thread::spawn(move || {
        if let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            runtime.block_on(task);
        }
    });
}
