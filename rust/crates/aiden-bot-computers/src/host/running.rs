//! Starting, using and stopping computers, and the places they run in.

use async_trait::async_trait;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::lume::VmStart;
use super::runtime::{Progress, Runtime, SharedStart, settled};
use super::{
    BotComputerHostService, MIN_MEMORY_BYTES, START_CANCELLED, cancelled_start, error, quitting, spawn_detached,
    until_cancelled, until_passed,
};
use crate::bounded_process::CancelToken;
use crate::guest_driver::{GuestDriverBridgeCommand, GuestDriverBridgeProvider, guest_driver_ssh_bridge};
use crate::guest_driver_install::{GuestDriverLocation, guest_driver_ready};
use crate::lume_output::is_loopback_host;
use crate::provision::generate_guest_password;
use crate::provision::{BOT_COMPUTER_LINUX_VNC_SOCKET, linux_guest_vnc_start_script};
use crate::release::BOT_COMPUTER_LINUX_MEMORY_BYTES;
use crate::resources::{ResourceNeeds, require_resources};
use crate::screen_tunnel::GuestVncTunnel;
use crate::shared::{BotComputerKind, BotComputerRunState};
use crate::ssh::{BOT_COMPUTER_GUEST_USER, GuestCommandOptions, GuestSshTarget, guest_ssh_environment};
use crate::store::{BotComputerVmRecord, BotComputersState};
use crate::types::{
    BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult,
    BotComputerSshEndpoint, BotComputerStartReason, BotComputerStopReason, BotComputerVncEndpoint,
};
use aiden_computer_use::contract::CuaDriverError;
use aiden_computer_use::driver::{CuaDriverHostFactory, CuaDriverHostLike};

const START_DISK_BYTES: u64 = 5 * 1024 * 1024 * 1024;

/// What a start has done so far, so a failure can undo it.
#[derive(Default)]
struct Begun {
    vm_on: bool,
    left_running: bool,
    tunnel: Option<Arc<dyn GuestVncTunnel>>,
}

/// One caller waiting on a shared start. The start is abandoned once every caller has gone.
struct Caller {
    start: Arc<SharedStart>,
    progress: Option<Progress>,
}

impl Caller {
    /// `None` when everyone else gave this start up, so it is ending.
    fn join(start: &Arc<SharedStart>, progress: Option<Progress>) -> Option<Self> {
        let mut callers = start.callers.lock().unwrap();
        if start.cancel.is_cancelled() {
            return None;
        }
        *callers += 1;
        drop(callers);
        if let Some(progress) = &progress {
            start.progress.lock().unwrap().push(Arc::clone(progress));
        }
        Some(Self { start: Arc::clone(start), progress })
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        if let Some(mine) = &self.progress
            && let Ok(mut progress) = self.start.progress.lock()
            && let Some(at) = progress.iter().position(|other| Arc::ptr_eq(other, mine))
        {
            progress.remove(at);
        }
        if let Ok(mut callers) = self.start.callers.lock() {
            *callers -= 1;
            if *callers == 0 && self.start.result.borrow().is_none() {
                self.start.cancel.cancel();
            }
        }
    }
}

/// Counts a command as using the computer until it ends.
struct Using(Arc<Runtime>);

impl Drop for Using {
    fn drop(&mut self) {
        self.0.lock().commands -= 1;
    }
}

/// Starts the Bot's computer, if it is off, whenever the driver is opened.
struct GuestDriverFactory {
    host: BotComputerHostService,
    bot_id: String,
    location: GuestDriverLocation,
}

#[async_trait]
impl GuestDriverBridgeProvider for GuestDriverFactory {
    async fn bridge(&self) -> Result<GuestDriverBridgeCommand, String> {
        let connection = self
            .host
            .ensure_running(&self.bot_id, BotComputerStartReason::Tool, None)
            .await
            .map_err(|failed| failed.message)?;
        self.host.driver_bridge(&target_of(&connection), &self.location).map_err(|failed| failed.message)
    }
}

/// [`GuestDriverFactory`], as the computer-use tools open drivers.
struct SharedDriverFactory(Arc<GuestDriverFactory>);

#[async_trait]
impl CuaDriverHostFactory for SharedDriverFactory {
    async fn create_host(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        let bridge: Arc<dyn GuestDriverBridgeProvider> = Arc::clone(&self.0) as _;
        let opening = CancelToken::new();
        let connect = self.0.host.deps.guest_driver_host.create_host_with_bridge(bridge, Some(opening.clone()));
        tokio::pin!(connect);
        tokio::select! {
            host = &mut connect => host,
            () = cancel.cancelled() => {
                opening.cancel();
                connect.await
            }
        }
        .map_err(|message| CuaDriverError::new("connection_failed", message))
    }
}

fn target_of(connection: &BotComputerConnection) -> GuestSshTarget {
    GuestSshTarget { host: connection.ssh.host.clone(), user: connection.ssh.user.clone() }
}

impl BotComputerHostService {
    pub(super) fn driver_bridge(
        &self,
        target: &GuestSshTarget,
        location: &GuestDriverLocation,
    ) -> Result<GuestDriverBridgeCommand, BotComputerError> {
        guest_driver_ssh_bridge(
            target,
            location,
            &self.ssh_paths,
            guest_ssh_environment(&self.deps.env, &self.dirs.home),
            self.deps.ssh_command.as_deref(),
        )
    }

    // ---- Turning a computer off ----

    /// Turn a computer off once it has been idle for `minutes`.
    pub(super) fn arm_idle(&self, computer_id: &str, entry: &Arc<Runtime>, minutes: u32) {
        let (host, id, timed) = (self.clone(), computer_id.to_owned(), Arc::downgrade(entry));
        let fire = move || {
            let Some(entry) = timed.upgrade() else { return };
            let running = {
                let mut entry = entry.lock();
                entry.cancel_idle = None;
                entry.state == BotComputerRunState::Running
            };
            if !running {
                return;
            }
            if host.is_busy(&id, &entry) {
                host.arm_idle(&id, &entry, minutes);
                return;
            }
            let (host, id) = (host.clone(), id.clone());
            spawn_detached(async move {
                if let Err(failed) = host.stop_vm_runtime(&id, BotComputerStopReason::Idle, None).await {
                    host.log("Idle stop did not finish.", Some(&failed.message));
                }
            });
        };
        entry.lock().disarm_idle();
        let timer = (self.deps.schedule)(Arc::new(fire), u64::from(minutes) * 60_000);
        entry.lock().cancel_idle = Some(timer);
    }

    /// Start a running computer's idle time again. Unread settings leave it on until something else
    /// stops it.
    async fn rearm_idle(&self, computer_id: &str, entry: &Arc<Runtime>) {
        if let Ok(state) = self.read_state().await
            && entry.lock().state == BotComputerRunState::Running
        {
            self.arm_idle(computer_id, entry, state.settings.idle_stop_minutes);
        }
    }

    /// Turn a computer off, ending a start first. `bot_id` is whose computer a failure names.
    pub(super) async fn stop_vm_runtime(
        &self,
        computer_id: &str,
        reason: BotComputerStopReason,
        bot_id: Option<&str>,
    ) -> Result<(), BotComputerError> {
        let Some(entry) = self.existing_runtime(computer_id) else { return Ok(()) };
        let start = entry.lock().start.clone();
        if let Some(start) = start {
            start.cancel.cancel();
            // Its own callers hear how it ended.
            drop(settled(start.result.clone()).await);
        }
        let recorded = self.read_state().await.ok().and_then(|state| Some(state.vms.get(computer_id)?.vm_name.clone()));
        let begun = {
            let mut state = entry.lock();
            if let Some(stopping) = state.stopping.clone() {
                Err(stopping)
            } else if state.state == BotComputerRunState::Running {
                let (done, result) = watch::channel(None);
                state.disarm_idle();
                state.state = BotComputerRunState::Stopping;
                state.stopping = Some(result.clone());
                Ok((done, result, state.connection.take(), state.tunnel.clone()))
            } else {
                return Ok(());
            }
        };
        let (done, result, connection, tunnel) = match begun {
            Ok(begun) => begun,
            // Another stop is under way: this one ends when it does.
            Err(stopping) => return settled(stopping).await,
        };
        self.emit_vm(computer_id);
        let (host, id, bot_id) = (self.clone(), computer_id.to_owned(), bot_id.map(str::to_owned));
        // To its end even when whoever asked stops waiting.
        tokio::spawn(async move {
            let vm_name = connection.as_ref().map(|connection| connection.vm_name.clone()).or(recorded);
            let force = reason == BotComputerStopReason::Quit || connection.is_none();
            let stopped = match &vm_name {
                Some(vm_name) => host.stop_vm(vm_name, force).await.map(drop),
                None => Ok(()),
            };
            let still_running = match (&stopped, &vm_name) {
                (Err(_), Some(vm_name)) => host.is_vm_running(vm_name).await.unwrap_or(true),
                _ => false,
            };
            if still_running {
                host.log("A Bot computer did not stop; it is still running.", None);
                {
                    let mut entry = entry.lock();
                    entry.state = BotComputerRunState::Running;
                    entry.connection = connection;
                    entry.stopping = None;
                }
                host.rearm_idle(&id, &entry).await;
            } else {
                host.finish_stop(&id, &entry, tunnel).await;
            }
            host.emit_vm(&id);
            let stopped = match stopped {
                Err(failed) if failed.code == BotComputerErrorCode::LumeFailed => {
                    Err(host.stop_failed(&id, bot_id).await)
                }
                stopped => stopped,
            };
            // Nobody may be waiting for it.
            let _ = done.send(Some(stopped));
        });
        settled(result).await
    }

    async fn finish_stop(
        &self,
        computer_id: &str,
        entry: &Arc<Runtime>,
        tunnel: Option<(u64, Arc<dyn GuestVncTunnel>)>,
    ) {
        if let Some((_, tunnel)) = tunnel {
            tunnel.close().await;
        }
        for bot_id in self.members(computer_id) {
            self.activity.set(&bot_id, None);
        }
        self.give_back_unless_signing_in(computer_id);
        let last_used_at = entry.lock().last_used_at;
        if let Some(last_used_at) = last_used_at {
            let saved = self.update_state(|state| {
                if let Some(vm) = state.vms.get_mut(computer_id) {
                    vm.last_used_at = Some(last_used_at);
                }
            });
            if let Err(failed) = saved.await {
                self.log("Saving when a computer was last used did not finish.", Some(&failed.message));
            }
        }
        // Last: a start waiting for this stop begins once `stopping` is gone.
        {
            let mut entry = entry.lock();
            entry.state = BotComputerRunState::Stopped;
            entry.connection = None;
            entry.tunnel = None;
            entry.stopping = None;
        }
        self.slot_freed.notify_waiters();
    }

    async fn stop_failed(&self, computer_id: &str, bot_id: Option<String>) -> BotComputerError {
        let only = || match self.members(computer_id).as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        };
        let label = match bot_id.or_else(only) {
            Some(bot_id) => format!("{} computer", self.possessive(&bot_id).await),
            None => "the computer".to_owned(),
        };
        error(BotComputerErrorCode::LumeFailed, format!("Aiden couldn't stop {label}."))
    }

    /// The person or the app turns a Bot's computer off. Pausing one Bot leaves a computer that
    /// others also use on.
    pub async fn stop(&self, bot_id: &str, reason: BotComputerStopReason) -> Result<(), BotComputerError> {
        let state = self.read_state().await?;
        let Some(computer_id) = state.assignments.get(bot_id) else { return Ok(()) };
        self.leave_queue(computer_id, bot_id);
        if reason == BotComputerStopReason::Pause && state.bots_on(computer_id).iter().any(|other| other != bot_id) {
            return Ok(());
        }
        self.stop_vm_runtime(computer_id, reason, Some(bot_id)).await
    }

    // ---- Turning one on ----

    async fn start_vm_runtime(
        &self,
        vm: &BotComputerVmRecord,
        entry: &Arc<Runtime>,
        bot_id: &str,
        start: &SharedStart,
    ) -> Result<BotComputerConnection, BotComputerError> {
        let owner = self.possessive(bot_id).await;
        let mut begun = Begun::default();
        let failed = match self.bring_up(vm, entry, bot_id, &owner, start, &mut begun).await {
            Ok(connection) => return Ok(connection),
            Err(failed) => failed,
        };
        if let Some(tunnel) = begun.tunnel {
            tunnel.close().await;
        }
        if begun.vm_on && self.stop_failed_start(&vm.vm_name, None).await {
            begun.left_running = true;
        }
        {
            let mut entry = entry.lock();
            entry.connection = None;
            entry.tunnel = None;
            entry.state = if begun.left_running { BotComputerRunState::Running } else { BotComputerRunState::Stopped };
        }
        if begun.left_running {
            self.log("A Bot computer whose start failed did not stop; it is still running.", None);
            self.rearm_idle(&vm.id, entry).await;
        } else {
            self.slot_freed.notify_waiters();
        }
        self.emit_vm(&vm.id);
        Err(failed)
    }

    async fn bring_up(
        &self,
        vm: &BotComputerVmRecord,
        entry: &Arc<Runtime>,
        bot_id: &str,
        owner: &str,
        start: &SharedStart,
        begun: &mut Begun,
    ) -> Result<BotComputerConnection, BotComputerError> {
        let cancel = &start.cancel;
        let progress = |text: &str| {
            let listeners = start.progress.lock().unwrap().clone();
            for listener in listeners {
                listener(text);
            }
        };
        let start_failed = |what: &str| error(BotComputerErrorCode::StartFailed, format!("{owner} computer's {what}"));
        self.acquire_slot(&vm.id, entry, cancel, &progress).await?;
        self.emit_vm(&vm.id);
        let memory = if self.occupied() <= 1 { MIN_MEMORY_BYTES } else { BOT_COMPUTER_LINUX_MEMORY_BYTES };
        let needs =
            ResourceNeeds { dir: &self.deps.root, disk_bytes: Some(START_DISK_BYTES), memory_bytes: Some(memory) };
        require_resources(self.deps.resources.as_ref(), needs).await?;
        progress(&match vm.kind {
            BotComputerKind::Shared => format!("Starting {}…", vm.name),
            BotComputerKind::Dedicated => format!("Starting {owner} computer…"),
        });
        let assigned = self.read_state().await?.bots_on(&vm.id);
        let shared_dir = self.shared_dir_for(vm, &assigned, Some(bot_id), true).await?;
        let vm_start = VmStart { vm_name: &vm.vm_name, shared_dir: &shared_dir, owner, mount: None };
        let ip = self.run_and_wait(&vm_start, Some(cancel)).await.map_err(|failed| {
            begun.left_running = failed.left_running;
            failed.error
        })?;
        begun.vm_on = true;

        let target = GuestSshTarget { host: ip.clone(), user: BOT_COMPUTER_GUEST_USER.to_owned() };
        let password = generate_guest_password();
        let options = GuestCommandOptions {
            timeout_ms: 60_000,
            max_output_bytes: 16 * 1024,
            cancel: Some(cancel.clone()),
            stdin: Some(format!("{password}\n")),
            stdin_file: None,
        };
        let screen = self.guest_ssh(&target, &linux_guest_vnc_start_script(), options).await?;
        if screen.exit_code != Some(0) || screen.timed_out {
            return Err(start_failed("screen service didn't start."));
        }
        let closed = || start_failed("screen tunnel closed.");
        let (tunnel_id, exited) = (self.next_id(), Arc::new(AtomicBool::new(false)));
        let on_exit = self.on_tunnel_exit(vm, entry, bot_id, tunnel_id, Arc::clone(&exited));
        let tunnel = self.tunnels.open(&target, BOT_COMPUTER_LINUX_VNC_SOCKET, Some(cancel.clone()), on_exit).await?;
        begun.tunnel = Some(Arc::clone(&tunnel));
        if exited.load(Ordering::SeqCst) {
            return Err(closed());
        }
        let port = tunnel.port();
        if !is_loopback_host(tunnel.host()) {
            return Err(error(
                BotComputerErrorCode::VncNotLoopback,
                format!("{owner} computer offered its screen beyond this Mac, so Aiden stopped it."),
            ));
        }
        if self.deps.vnc_exposed.exposed(port).await {
            return Err(error(
                BotComputerErrorCode::VncNotLoopback,
                format!("{owner} computer's screen was reachable from the network, so Aiden stopped it."),
            ));
        }
        let now = self.now();
        let state = self
            .update_state(|state| {
                if let Some(vm) = state.vms.get_mut(&vm.id) {
                    vm.last_used_at = Some(now);
                }
            })
            .await?;
        let connection = BotComputerConnection {
            vm_name: vm.vm_name.clone(),
            ip,
            vnc: BotComputerVncEndpoint { host: "127.0.0.1".to_owned(), port, password },
            ssh: BotComputerSshEndpoint { host: target.host, user: target.user },
        };
        {
            // An exit is noted before its handler takes this lock, so it is seen here or handled there.
            let mut entry = entry.lock();
            if exited.load(Ordering::SeqCst) {
                return Err(closed());
            }
            entry.state = BotComputerRunState::Running;
            entry.connection = Some(connection.clone());
            entry.tunnel = Some((tunnel_id, tunnel));
            entry.last_used_at = Some(now);
        }
        self.arm_idle(&vm.id, entry, state.settings.idle_stop_minutes);
        self.emit_vm(&vm.id);
        Ok(connection)
    }

    /// Turn a computer off when the tunnel to its screen ends by itself.
    fn on_tunnel_exit(
        &self,
        vm: &BotComputerVmRecord,
        entry: &Arc<Runtime>,
        bot_id: &str,
        tunnel_id: u64,
        exited: Arc<AtomicBool>,
    ) -> Arc<dyn Fn() + Send + Sync> {
        let (host, id, bot_id) = (self.clone(), vm.id.clone(), bot_id.to_owned());
        let entry = Arc::downgrade(entry);
        Arc::new(move || {
            exited.store(true, Ordering::SeqCst);
            let Some(entry) = entry.upgrade() else { return };
            {
                let mut entry = entry.lock();
                let mine = entry.tunnel.as_ref().is_some_and(|(id, _)| *id == tunnel_id);
                if !mine || entry.state != BotComputerRunState::Running {
                    return;
                }
                entry.connection = None;
                entry.tunnel = None;
            }
            host.log("A Bot computer's screen tunnel closed.", None);
            host.emit_vm(&id);
            let (host, id, bot_id) = (host.clone(), id.clone(), bot_id.clone());
            spawn_detached(async move {
                let stopped = host.stop_vm_runtime(&id, BotComputerStopReason::Person, Some(&bot_id)).await;
                if let Err(failed) = stopped {
                    host.log(
                        "Stopping a computer after its screen tunnel closed did not finish.",
                        Some(&failed.message),
                    );
                }
            });
        })
    }

    /// Start the Bot's computer if it is off, and wait until it is ready.
    pub async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.ensure_running_with_progress(bot_id, reason, cancel, None).await
    }

    pub async fn ensure_running_with_progress(
        &self,
        bot_id: &str,
        _reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
        on_progress: Option<Progress>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        loop {
            if let Some(connection) = self.try_running(bot_id, cancel.as_ref(), on_progress.as_ref()).await? {
                return Ok(connection);
            }
        }
    }

    /// One look at the Bot's computer. `None` when something changed underneath, so look again.
    async fn try_running(
        &self,
        bot_id: &str,
        cancel: Option<&CancelToken>,
        on_progress: Option<&Progress>,
    ) -> Result<Option<BotComputerConnection>, BotComputerError> {
        // Remove everything, or a Give, Assign, Reset or Delete of this Bot or computer, finishes first.
        while let Some(gate) = self.turns.holding(bot_id, self.assigned(bot_id).as_deref()) {
            until_passed(gate, cancel, START_CANCELLED).await?;
        }
        if self.shutting_down() {
            return Err(quitting());
        }
        self.ensure_supported()?;
        let state = self.read_state().await?;
        let Some(vm) = state.computer_of(bot_id).cloned() else {
            return Err(self.no_computer(bot_id).await);
        };
        if self.turns.holding(bot_id, Some(&vm.id)).is_some() {
            return Ok(None);
        }
        let vm = if super::status::is_legacy(&vm, &state) {
            let Some(vm) = self.replace_legacy(bot_id, &vm.id, &state).await? else { return Ok(None) };
            vm
        } else {
            vm
        };
        if self.is_stale(&vm.id) {
            let owner = self.possessive(bot_id).await;
            return Err(error(
                BotComputerErrorCode::Stale,
                format!("{owner} computer didn't finish being made. Reset it in the Bot's profile."),
            ));
        }
        let entry = self.runtime(&vm.id);
        let changed = || self.drifted(bot_id, &vm.id, &entry) || self.is_stale(&vm.id);
        let stopping = entry.lock().stopping.clone();
        if let Some(stopping) = stopping {
            settled(stopping).await?;
            return Ok(None);
        }
        let (running, connected, start) = {
            let entry = entry.lock();
            let running = entry.state == BotComputerRunState::Running;
            (running, running && entry.connection.is_some(), entry.start.clone())
        };
        if changed() {
            return Ok(None);
        }
        if connected {
            let latest = self.read_state().await?;
            let Some(vm) = latest.computer_of(bot_id).filter(|latest| latest.id == vm.id) else { return Ok(None) };
            self.shared_dir_for(vm, &latest.bots_on(&vm.id), Some(bot_id), false).await?;
            if changed() {
                return Ok(None);
            }
            self.touch(bot_id);
            return Ok(entry.lock().connection.clone());
        }
        if running {
            // A failed start that couldn't be turned off is turned off first. If that fails again the
            // computer keeps its place.
            self.stop_vm_runtime(&vm.id, BotComputerStopReason::Person, Some(bot_id)).await?;
            return Ok(None);
        }
        if let Some(ending) = start.filter(|start| start.cancel.is_cancelled()) {
            // Every earlier caller gave up on it; this one starts afresh once it has ended.
            drop(settled(ending.result.clone()).await);
            return Ok(None);
        }
        let Some(caller) = self.join_start(&vm, &entry, bot_id, on_progress) else { return Ok(None) };
        // A change asked for since the last look doesn't know of this start.
        if changed() {
            let result = caller.start.result.clone();
            drop(caller);
            drop(settled(result).await);
            return Ok(None);
        }
        let result = tokio::select! {
            biased;
            result = settled(caller.start.result.clone()) => result,
            () = until_cancelled(cancel) => Err(cancelled_start()),
        };
        result.map(Some)
    }

    /// Join the start under way, or begin one. `None` when the computer is no longer off.
    fn join_start(
        &self,
        vm: &BotComputerVmRecord,
        entry: &Arc<Runtime>,
        bot_id: &str,
        on_progress: Option<&Progress>,
    ) -> Option<Caller> {
        let mut state = entry.lock();
        if let Some(start) = &state.start {
            return Caller::join(start, on_progress.cloned());
        }
        if state.state != BotComputerRunState::Stopped || state.stopping.is_some() {
            return None;
        }
        let (done, result) = watch::channel(None);
        let start = Arc::new(SharedStart {
            cancel: CancelToken::new(),
            callers: std::sync::Mutex::default(),
            progress: std::sync::Mutex::default(),
            result,
        });
        let caller = Caller::join(&start, on_progress.cloned());
        state.start = Some(Arc::clone(&start));
        drop(state);
        let (host, vm, entry, bot_id) = (self.clone(), vm.clone(), Arc::clone(entry), bot_id.to_owned());
        tokio::spawn(async move {
            let result = host.start_vm_runtime(&vm, &entry, &bot_id, &start).await;
            entry.lock().start = None;
            // Every caller may have given up.
            let _ = done.send(Some(result));
        });
        caller
    }

    /// Give a Bot whose macOS computer was removed a Linux one, once there is a base. `None` when the
    /// Bot has moved to another computer.
    async fn replace_legacy(
        &self,
        bot_id: &str,
        computer_id: &str,
        state: &BotComputersState,
    ) -> Result<Option<BotComputerVmRecord>, BotComputerError> {
        let needs_base = |state: &BotComputersState| match super::status::ready(state) {
            true => Ok(()),
            false => Err(error(
                BotComputerErrorCode::NotSetUp,
                "Bot computers now run Linux. Set up Bot computers in Settings → Devices & Bots → Bot computers to continue.",
            )),
        };
        needs_base(state)?;
        self.ensure_base(state)?;
        let (host, bot_id, id) = (self.clone(), bot_id.to_owned(), computer_id.to_owned());
        self.to_the_end(async move {
            let _turn = host.turns.enter(super::turns::vm_key(&id), None).await;
            let latest = host.read_state().await?;
            if latest.assignments.get(&bot_id) != Some(&id) {
                return Ok(None);
            }
            let Some(vm) = latest.vms.get(&id).cloned() else {
                return Err(host.no_computer(&bot_id).await);
            };
            if !super::status::is_legacy(&vm, &latest) {
                return Ok(Some(vm));
            }
            needs_base(&latest)?;
            let copying = host.begin_copy()?;
            let vm = host.clone_vm_from_base(&vm, &latest.bots_on(&id), Some(&bot_id), &latest).await?;
            drop(copying);
            host.replace_record(&vm).await?;
            host.emit_vm(&id);
            Ok(Some(vm))
        })
        .await
    }

    // ---- Using a running one ----

    pub fn running_connection(&self, bot_id: &str) -> Option<BotComputerConnection> {
        let entry = self.existing_runtime(&self.assigned(bot_id)?)?;
        let entry = entry.lock();
        entry.connection.clone().filter(|_| entry.state == BotComputerRunState::Running)
    }

    /// Note that a Bot's computer was used just now, which puts its idle stop off.
    pub fn touch(&self, bot_id: &str) {
        let Some(computer_id) = self.assigned(bot_id) else { return };
        let Some(entry) = self.existing_runtime(&computer_id) else { return };
        {
            let mut entry = entry.lock();
            if entry.state != BotComputerRunState::Running {
                return;
            }
            entry.last_used_at = Some(self.now());
        }
        let host = self.clone();
        spawn_detached(async move { host.rearm_idle(&computer_id, &entry).await });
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
        let using = self.assigned(bot_id).map(|id| {
            let entry = self.runtime(&id);
            entry.lock().commands += 1;
            Using(entry)
        });
        let options = GuestCommandOptions { timeout_ms, max_output_bytes, cancel, stdin: None, stdin_file: None };
        let result = self.guest_ssh(&target_of(&connection), command, options).await;
        drop(using);
        self.touch(bot_id);
        result
    }

    /// The driver in the Bot's computer, when that computer has one that Aiden can use. Opening it
    /// starts the computer.
    pub async fn guest_driver(&self, bot_id: &str) -> Option<Arc<dyn CuaDriverHostFactory>> {
        let state = self.read_state().await.ok()?;
        let vm = state.computer_of(bot_id)?;
        // A removed macOS computer is replaced from the base when it starts.
        let driver = if super::status::is_legacy(vm, &state) {
            state.setup.guest_driver.as_ref().filter(|_| super::status::ready(&state))
        } else {
            vm.guest_driver.as_ref()
        };
        let driver = driver.filter(|driver| guest_driver_ready(Some(&driver.version)))?;
        let location = GuestDriverLocation { home: driver.home.clone(), uid: driver.uid };
        let factory = GuestDriverFactory { host: self.clone(), bot_id: bot_id.to_owned(), location };
        Some(Arc::new(SharedDriverFactory(Arc::new(factory))))
    }

    // ---- Quitting ----

    /// No computer starts after this. A `lume run` still starting up is ended now, so it can't launch
    /// a computer once Aiden has gone.
    pub fn begin_quit(&self) {
        self.inner.lock().unwrap().shutting_down = true;
        self.quitting.cancel();
    }

    /// Turn every computer off, for at most `timeout`.
    pub async fn shutdown(&self, timeout: Duration) {
        self.begin_quit();
        self.cancel_set_up();
        self.slot_freed.notify_waiters();
        let (runtimes, setup) = {
            let inner = self.inner.lock().unwrap();
            let setup = inner.setup_task.as_ref().map(|task| task.result.clone());
            (inner.runtimes.iter().map(|(id, entry)| (id.clone(), Arc::clone(entry))).collect::<Vec<_>>(), setup)
        };
        for (id, _) in &runtimes {
            self.clear_queue(id, "Aiden is quitting.", true);
        }
        let mut stopping = JoinSet::new();
        for (id, _) in &runtimes {
            let (host, id) = (self.clone(), id.clone());
            stopping.spawn(async move {
                if let Err(failed) = host.stop_vm_runtime(&id, BotComputerStopReason::Quit, None).await {
                    host.log("Stopping a computer while quitting did not finish.", Some(&failed.message));
                }
            });
        }
        if let Some(setup) = setup {
            stopping.spawn(async move { drop(settled(setup).await) });
        }
        if tokio::time::timeout(timeout, async { while stopping.join_next().await.is_some() {} }).await.is_err() {
            self.log("Turning Bot computers off took too long; Aiden is quitting anyway.", None);
        }
        for (_, entry) in runtimes {
            let tunnel = {
                let mut entry = entry.lock();
                entry.disarm_idle();
                entry.tunnel.take()
            };
            if let Some((_, tunnel)) = tunnel {
                spawn_detached(async move { tunnel.close().await });
            }
        }
    }
}
