//! Running Lume for the host: finding, stopping and deleting VMs, and starting one until it answers.

use regex::Regex;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::time::Instant;

use super::{BotComputerHostService, cancelled_start, error, is_cancelled, private_dir, tail, until_cancelled};
use crate::bounded_process::CancelToken;
use crate::lume_cli::{LumeCommand, LumeInvocation, LumeRun, LumeRunResult, RunLumeOptions, lume_environment};
use crate::lume_output::{LumeErrorKind, LumeVmInfo, LumeVmState, classify_lume_error, parse_lume_vm_info};
use crate::types::{BotComputerError, BotComputerErrorCode};

/// What Lume's detached launch writes to its log when it fails: the VM isn't coming up.
static LAUNCH_FAILED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^Error:").expect("lume log error regex"));
const LOG_TAIL_BYTES: u64 = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopOutcome {
    Stopped,
    NotRunning,
    NotFound,
}

pub(super) fn failure_kind(result: &LumeRunResult) -> LumeErrorKind {
    classify_lume_error(&format!("{}\n{}", result.stderr, result.stdout), result.exit_code)
}

pub(super) fn start_failure(kind: LumeErrorKind, owner: &str) -> BotComputerError {
    match kind {
        LumeErrorKind::VmLimit => error(
            BotComputerErrorCode::VmLimit,
            "Another virtual machine is using the last available slot. Stop another virtual machine or Bot's computer, then try again.",
        ),
        LumeErrorKind::LowDisk => error(
            BotComputerErrorCode::LowDisk,
            format!(
                "{owner} computer didn't start because this Mac doesn't have enough free disk space. Free up space and try again."
            ),
        ),
        LumeErrorKind::NotFound | LumeErrorKind::Stale => error(
            BotComputerErrorCode::Stale,
            format!("{owner} computer is missing or incomplete. Reset it in the Bot's profile."),
        ),
        _ => error(BotComputerErrorCode::StartFailed, format!("{owner} computer didn't start.")),
    }
}

/// The end of Lume's log. The launch watch reads it again and again while it grows.
fn log_tail(file: &Path) -> String {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(file)?;
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(LOG_TAIL_BYTES)))?;
        let mut end = Vec::new();
        file.take(LOG_TAIL_BYTES).read_to_end(&mut end)?;
        Ok(end)
    };
    read().map_or_else(|_| String::new(), |end| String::from_utf8_lossy(&end).into_owned())
}

/// How far `lume run` got: not started, maybe launching the VM, or known to have launched nothing.
#[derive(Default)]
struct Launch(AtomicU8);

impl Launch {
    const LAUNCHING: u8 = 1;
    const ENDED: u8 = 2;

    fn set(&self, phase: u8) {
        self.0.store(phase, Ordering::SeqCst);
    }

    fn phase(&self) -> u8 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A Linux VM to start.
pub(super) struct VmStart<'a> {
    pub(super) vm_name: &'a str,
    pub(super) shared_dir: &'a Path,
    /// Whose computer it is, as failures name it: `Ada's`, or `The base`.
    pub(super) owner: &'a str,
    /// The first-boot disk.
    pub(super) mount: Option<&'a Path>,
}

/// A start that failed, and whether Lume still runs the VM.
pub(super) struct FailedStart {
    pub(super) error: BotComputerError,
    pub(super) left_running: bool,
}

impl BotComputerHostService {
    /// The verified Lume, checked on first use.
    pub(super) async fn invocation(&self) -> Result<LumeInvocation, BotComputerError> {
        let mut found = self.lume_invocation.lock().await;
        if let Some(found) = &*found {
            return Ok(found.clone());
        }
        Ok(found.insert(self.deps.lume_resolver.resolve().await?).clone())
    }

    async fn lume_with(
        &self,
        command: &LumeCommand,
        timeout_ms: u64,
        cancel: Option<&CancelToken>,
        on_spawn: Option<Arc<dyn Fn() + Send + Sync>>,
        kill_on_abort: bool,
    ) -> Result<LumeRunResult, BotComputerError> {
        // Verified first: Aiden's VM storage only appears once Lume can run, so a Mac whose helper is
        // missing never makes later deletes or startups run it.
        let lume = self.invocation().await?;
        for dir in [&self.dirs.vms, &self.dirs.home] {
            private_dir(dir).map_err(|failed| error(BotComputerErrorCode::LumeFailed, failed.to_string()))?;
        }
        let options = RunLumeOptions {
            storage: self.dirs.vms.to_string_lossy().into_owned(),
            env: lume_environment(&self.deps.env, &self.dirs.home.to_string_lossy())?,
            cancel: cancel.cloned(),
            timeout_ms,
            max_stdout_bytes: 1024 * 1024,
            on_spawn,
            kill_on_abort,
        };
        self.deps.lume_runner.run(&lume, command, options).await
    }

    pub(super) async fn lume(
        &self,
        command: LumeCommand,
        timeout_ms: u64,
        cancel: Option<&CancelToken>,
    ) -> Result<LumeRunResult, BotComputerError> {
        self.lume_with(&command, timeout_ms, cancel, None, false).await
    }

    pub(super) fn log_lume(&self, what: &str, result: &LumeRunResult) {
        self.log(&format!("lume {what} failed: {}", tail(&result.stderr)), None);
    }

    pub(super) async fn clone_vm(&self, source: &str, target: &str, failed: &str) -> Result<(), BotComputerError> {
        let command = LumeCommand::Clone { source: source.to_owned(), target: target.to_owned() };
        let result = self.lume(command, 600_000, None).await?;
        if result.exit_code == Some(0) {
            return Ok(());
        }
        self.log_lume("clone", &result);
        Err(error(BotComputerErrorCode::LumeFailed, failed))
    }

    /// Delete a VM; one Lume no longer has counts as deleted. A VM still running is turned off
    /// first: Lume refuses to delete it, and Remove everything would otherwise delete its files
    /// underneath it and leave it running where nothing can see it.
    pub(super) async fn delete_vm(&self, vm_name: &str) -> Result<(), BotComputerError> {
        if !self.dirs.vms.exists() {
            return Ok(());
        }
        if self.is_vm_running(vm_name).await == Ok(true) {
            self.stop_vm(vm_name, true).await?;
        }
        let result = self.lume(LumeCommand::Delete { name: vm_name.to_owned() }, 300_000, None).await?;
        if result.exit_code == Some(0) || failure_kind(&result) == LumeErrorKind::NotFound {
            return Ok(());
        }
        self.log_lume("delete", &result);
        Err(error(BotComputerErrorCode::LumeFailed, "Aiden couldn't delete the computer. Try again."))
    }

    /// Turn a VM off, by force when asking it doesn't work, and say what Lume found.
    pub(super) async fn stop_vm(&self, vm_name: &str, force: bool) -> Result<StopOutcome, BotComputerError> {
        let attempts: &[(bool, u32, u64)] =
            if force { &[(true, 0, 30_000)] } else { &[(false, 30, 75_000), (true, 0, 30_000)] };
        for &(force, seconds, timeout_ms) in attempts {
            let command = LumeCommand::Stop { name: vm_name.to_owned(), force, timeout_seconds: Some(seconds) };
            let result = self.lume(command, timeout_ms, None).await?;
            if result.exit_code == Some(0) {
                return Ok(StopOutcome::Stopped);
            }
            match failure_kind(&result) {
                LumeErrorKind::NotRunning => return Ok(StopOutcome::NotRunning),
                LumeErrorKind::NotFound => return Ok(StopOutcome::NotFound),
                _ if force => self.log_lume("stop", &result),
                _ => {}
            }
        }
        Err(error(BotComputerErrorCode::LumeFailed, "Aiden couldn't stop the computer."))
    }

    pub(super) async fn get_vm(
        &self,
        vm_name: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<LumeVmInfo>, BotComputerError> {
        let result = self.lume(LumeCommand::Get { name: vm_name.to_owned() }, 30_000, cancel).await?;
        if result.exit_code == Some(0) {
            return parse_lume_vm_info(&result.stdout)
                .map(Some)
                .map_err(|message| error(BotComputerErrorCode::LumeFailed, message));
        }
        if failure_kind(&result) == LumeErrorKind::NotFound {
            return Ok(None);
        }
        Err(error(BotComputerErrorCode::LumeFailed, "Aiden couldn't read the computer's state."))
    }

    pub(super) async fn is_vm_running(&self, vm_name: &str) -> Result<bool, BotComputerError> {
        Ok(self.get_vm(vm_name, None).await?.is_some_and(|info| info.state == LumeVmState::Running))
    }

    async fn pause_between_polls(&self, cancel: Option<&CancelToken>) -> Result<(), BotComputerError> {
        if is_cancelled(cancel) {
            return Err(cancelled_start());
        }
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(self.deps.poll_interval_ms.max(1))) => Ok(()),
            () = until_cancelled(cancel) => Err(cancelled_start()),
        }
    }

    /// Turn off what a failed start may have launched, and say whether Lume still runs it.
    ///
    /// `launch_log` names the log of a launch not known to have failed: the VM may still come up. One
    /// that isn't running yet is then watched for the settle time and turned off once it is, until
    /// that log shows Lume's error. When even a forced stop fails, the VM counts as off only if Lume
    /// says so once the watch is over, and an unreadable state counts as on.
    pub(super) async fn stop_failed_start(&self, vm_name: &str, launch_log: Option<&Path>) -> bool {
        let until = Instant::now() + Duration::from_millis(self.deps.launch_settle_ms);
        let watching =
            || launch_log.is_some_and(|log| Instant::now() < until && !LAUNCH_FAILED.is_match(&log_tail(log)));
        loop {
            match self.stop_vm(vm_name, true).await {
                Ok(outcome) => {
                    if outcome != StopOutcome::NotRunning || !watching() {
                        return false;
                    }
                }
                Err(failed) => {
                    self.log("Stopping a failed start did not finish.", Some(&failed.message));
                    let running = self.is_vm_running(vm_name).await.unwrap_or(true);
                    if running || !watching() {
                        return running;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(self.deps.poll_interval_ms.max(1))).await;
        }
    }

    /// Start a VM with Lume's screen server off, and wait until ssh answers; resolves its address.
    /// A start that fails or is cancelled once Lume has begun launching the VM turns it off first.
    pub(super) async fn run_and_wait(
        &self,
        start: &VmStart<'_>,
        cancel: Option<&CancelToken>,
    ) -> Result<String, FailedStart> {
        let log = self.dirs.logs.join(format!("{}.log", start.vm_name));
        let launch = Arc::new(Launch::default());
        let error = match self.launch(start, &log, &launch, cancel).await {
            Ok(ip) => return Ok(ip),
            Err(error) => error,
        };
        let left_running = match launch.phase() {
            Launch::LAUNCHING => self.stop_failed_start(start.vm_name, Some(&log)).await,
            Launch::ENDED => self.stop_failed_start(start.vm_name, None).await,
            // A Lume that never ran launched nothing.
            _ => false,
        };
        Err(FailedStart { error, left_running })
    }

    async fn launch(
        &self,
        start: &VmStart<'_>,
        log: &PathBuf,
        launch: &Arc<Launch>,
        cancel: Option<&CancelToken>,
    ) -> Result<String, BotComputerError> {
        let owner = start.owner;
        private_dir(&self.dirs.logs).map_err(|failed| error(BotComputerErrorCode::StartFailed, failed.to_string()))?;
        if let Err(failed) = std::fs::remove_file(log)
            && failed.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error(BotComputerErrorCode::StartFailed, failed.to_string()));
        }
        if is_cancelled(cancel) {
            return Err(cancelled_start());
        }
        let command = LumeCommand::Run(LumeRun {
            name: start.vm_name.to_owned(),
            vnc_password: None,
            shared_dir: start.shared_dir.to_string_lossy().into_owned(),
            log_file: Some(log.to_string_lossy().into_owned()),
            mount: start.mount.map(|mount| mount.to_string_lossy().into_owned()),
            disk_path: None,
        });
        let spawned = Arc::clone(launch);
        // `run --detach` launches the VM in the background before it returns, and the VM can come up
        // after that. A cancel therefore doesn't cut it short, which could stop it partway through
        // launching: it is bounded, and the cancel is honoured once it returns. Quit does end it, at
        // once: a `run` still starting up would launch the VM after Aiden has gone.
        let started = self
            .lume_with(
                &command,
                60_000,
                Some(&self.quitting),
                Some(Arc::new(move || spawned.set(Launch::LAUNCHING))),
                true,
            )
            .await?;
        let refusal = (started.exit_code != Some(0)).then(|| failure_kind(&started));
        if let Some(LumeErrorKind::NotFound | LumeErrorKind::Stale | LumeErrorKind::VmLimit | LumeErrorKind::LowDisk) =
            refusal
        {
            // Lume refused this VM, so nothing is coming up. Any other failure may have launched it.
            launch.set(Launch::ENDED);
        }
        if is_cancelled(cancel) {
            return Err(cancelled_start());
        }
        if let Some(kind) = refusal {
            return Err(start_failure(kind, owner));
        }
        let deadline = self.now().saturating_add(self.deps.start_timeout_ms);
        let mut first = true;
        loop {
            let info = self.get_vm(start.vm_name, cancel).await?;
            let info = info.ok_or_else(|| start_failure(LumeErrorKind::NotFound, owner))?;
            if info.stale == Some(true) {
                return Err(start_failure(LumeErrorKind::Stale, owner));
            }
            let running = info.state == LumeVmState::Running;
            if running
                && info.ssh_available == Some(true)
                && let Some(ip) = info.ip
            {
                return Ok(ip);
            }
            if !running && !first {
                let end = log_tail(log);
                if LAUNCH_FAILED.is_match(&end) {
                    launch.set(Launch::ENDED);
                    return Err(start_failure(classify_lume_error(&end, Some(1)), owner));
                }
            }
            first = false;
            if self.now() > deadline {
                return Err(error(
                    BotComputerErrorCode::StartFailed,
                    format!("{owner} computer didn't start in time."),
                ));
            }
            self.pause_between_polls(cancel).await?;
        }
    }

    /// A clean guest shutdown, so the disk every clone copies is consistent.
    pub(super) async fn shut_down_base(&self, vm_name: &str, cancel: &CancelToken) -> Result<(), BotComputerError> {
        let command = LumeCommand::Stop { name: vm_name.to_owned(), force: false, timeout_seconds: Some(120) };
        let result = self.lume(command, 180_000, Some(cancel)).await?;
        if result.exit_code == Some(0) {
            return Ok(());
        }
        Err(error(BotComputerErrorCode::StartFailed, "The base computer didn't shut down."))
    }
}
