//! The production broker + bridge launcher (`CuaDriverHost.createSessionInternal` in
//! `main/services/computer-use/host.ts`).
//!
//! The broker starts through LaunchServices (`/usr/bin/open -n -g <CuaDriver.app> --args
//! --control-socket <c> --launch-lease-socket <l>`), so macOS attributes TCC to the signed helper;
//! the Node test harness (`TestCuaDriverHost.directBrokerInvocation`) starts it as a direct child
//! instead. The bridge is Aiden's direct child: `<broker> --bridge --control-socket <c>
//! --launch-lease-socket <l>` with stdio `["pipe", "pipe", "pipe", "ipc", "pipe"]`, where fd 3 is
//! the kernel-authenticated parent channel the bridge audits and fd 4 carries its one readiness
//! line. Placing those two descriptors in the child is the [`BridgeChildSpawner`]'s job (the
//! desktop app's spawner does it between fork and exec).

use std::io::Read as _;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::AsyncReadExt as _;
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

use crate::binary::{CuaDriverInvocation, RunCommandOptions, run_cua_driver_command, terminate_direct_child};
use crate::contract::CuaDriverError;
use crate::driver::{CUA_DRIVER_MAX_READY_BYTES, parse_bridge_ready_payload};
use crate::host::{
    BridgeLaunchRequest, BridgePairLauncher, BridgeProcessVerifier, BridgeStreamPair, SpawnedBridgePair,
};

/// `MAX_BRIDGE_DIAGNOSTIC_BYTES`: the bounded tail of bridge and broker stderr kept for errors.
pub const MAX_BRIDGE_DIAGNOSTIC_BYTES: usize = 8 * 1024;
/// How long the LaunchServices broker start may take (`remainingMilliseconds(deadline)` is bounded
/// by the host's own startup deadline, which also cancels this).
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Poll interval for a direct broker's exit.
const EXIT_POLL: Duration = Duration::from_millis(50);

/// Places the bridge's caller channel at fd 3 and its readiness pipe at fd 4 of the child that
/// `command` spawns (Node's `stdio: ["pipe", "pipe", "pipe", "ipc", "pipe"]`).
pub trait BridgeChildSpawner: Send + Sync {
    /// Arranges `command` so its child gets `ipc` as fd 3 and `ready` as fd 4. The launcher spawns
    /// it and then closes its own copies of both descriptors.
    fn arrange(&self, command: &mut Command, ipc: &OwnedFd, ready: &OwnedFd) -> std::io::Result<()>;
}

/// Launches real broker and bridge processes for [`crate::host::CuaDriverHost`].
pub struct ProcessBridgePairLauncher {
    /// The broker executable (`installation.invocation`), also run with `--bridge`.
    invocation: CuaDriverInvocation,
    spawner: Arc<dyn BridgeChildSpawner>,
    /// `directBrokerInvocation()`: `None` in production (LaunchServices starts the broker).
    direct_broker: Option<CuaDriverInvocation>,
}

impl ProcessBridgePairLauncher {
    /// The production launcher: the broker through LaunchServices, the bridge as a direct child.
    #[must_use]
    pub fn new(invocation: CuaDriverInvocation, spawner: Arc<dyn BridgeChildSpawner>) -> Self {
        Self { invocation, spawner, direct_broker: None }
    }

    /// The test harness launcher (`TestCuaDriverHost`): the broker is a direct child too.
    #[must_use]
    pub fn with_direct_broker(
        invocation: CuaDriverInvocation,
        spawner: Arc<dyn BridgeChildSpawner>,
        broker: CuaDriverInvocation,
    ) -> Self {
        Self { invocation, spawner, direct_broker: Some(broker) }
    }
}

type Diagnostic = Arc<Mutex<String>>;

fn append_diagnostic(diagnostic: &Diagnostic, text: &str) {
    let mut guard = diagnostic.lock().unwrap_or_else(PoisonError::into_inner);
    guard.push_str(text);
    if guard.len() > MAX_BRIDGE_DIAGNOSTIC_BYTES {
        let mut cut = guard.len() - MAX_BRIDGE_DIAGNOSTIC_BYTES;
        while !guard.is_char_boundary(cut) {
            cut += 1;
        }
        guard.drain(..cut);
    }
}

fn collect_stderr<R>(pipe: Option<R>, diagnostic: Diagnostic)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    let Some(mut pipe) = pipe else { return };
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => append_diagnostic(&diagnostic, &String::from_utf8_lossy(&buf[..n])),
            }
        }
    });
}

fn launch_args(request: &BridgeLaunchRequest) -> Vec<String> {
    vec![
        "--control-socket".to_owned(),
        request.control_socket_path.to_string_lossy().into_owned(),
        "--launch-lease-socket".to_owned(),
        request.lease_socket_path.to_string_lossy().into_owned(),
    ]
}

fn startup_cancelled() -> CuaDriverError {
    CuaDriverError::new("cancelled", "Computer Use startup was cancelled.")
}

/// One exact direct child and whether its exit was seen.
struct DirectChild {
    pid: u32,
    child: tokio::sync::Mutex<Child>,
    reaped: AtomicBool,
}

impl DirectChild {
    fn new(child: Child) -> Self {
        Self { pid: child.id().unwrap_or(0), child: tokio::sync::Mutex::new(child), reaped: AtomicBool::new(false) }
    }

    /// `isChildReaped`: a seen exit stays seen; never signal a reaped PID again.
    fn exit_confirmed(&self) -> bool {
        if self.reaped.load(Ordering::SeqCst) {
            return true;
        }
        let Ok(mut child) = self.child.try_lock() else { return false };
        let reaped = matches!(child.try_wait(), Ok(Some(_)));
        if reaped {
            self.reaped.store(true, Ordering::SeqCst);
        }
        reaped
    }

    async fn terminate(&self) {
        if self.exit_confirmed() {
            return;
        }
        let mut child = self.child.lock().await;
        terminate_direct_child(&mut child).await;
        if matches!(child.try_wait(), Ok(Some(_))) {
            self.reaped.store(true, Ordering::SeqCst);
        }
    }
}

#[async_trait]
impl BridgePairLauncher for ProcessBridgePairLauncher {
    async fn launch(
        &self,
        request: BridgeLaunchRequest,
        cancel: CancellationToken,
    ) -> Result<Arc<dyn SpawnedBridgePair>, CuaDriverError> {
        if cancel.is_cancelled() {
            return Err(startup_cancelled());
        }
        let diagnostic: Diagnostic = Arc::new(Mutex::new(String::new()));
        let broker = match &self.direct_broker {
            Some(broker) => {
                let mut command = Command::new(&broker.command);
                command
                    .args(&broker.prefix_args)
                    .args(launch_args(&request))
                    .env_clear()
                    .envs(&request.env)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped());
                let mut child = aiden_core::spawn_lock::with_spawn_lock(|| command.spawn()).map_err(|err| {
                    append_diagnostic(&diagnostic, &err.to_string());
                    CuaDriverError::with_retryable("bridge_failed", "Aiden could not start Computer Use.", true)
                })?;
                collect_stderr(child.stderr.take(), Arc::clone(&diagnostic));
                Some(Arc::new(DirectChild::new(child)))
            }
            None => {
                let mut args = vec!["-n".to_owned(), "-g".to_owned()];
                args.push(request.broker_app_path.to_string_lossy().into_owned());
                args.push("--args".to_owned());
                args.extend(launch_args(&request));
                run_cua_driver_command(
                    &CuaDriverInvocation { command: "/usr/bin/open".to_owned(), prefix_args: Vec::new() },
                    &args,
                    RunCommandOptions {
                        env: request.env.clone(),
                        cancel: Some(cancel.clone()),
                        timeout: OPEN_TIMEOUT,
                        ..RunCommandOptions::default()
                    },
                )
                .await?;
                None
            }
        };

        let spawned = self.spawn_bridge(&request, &diagnostic);
        let (bridge, ipc, ready) = match spawned {
            Ok(parts) => parts,
            Err(err) => {
                if let Some(broker) = &broker {
                    broker.terminate().await;
                }
                return Err(err);
            }
        };
        Ok(Arc::new(ProcessBridgePair {
            bridge,
            broker,
            ipc: Mutex::new(Some(ipc)),
            ready: Mutex::new(Some(ready)),
            diagnostic,
        }))
    }
}

impl ProcessBridgePairLauncher {
    fn spawn_bridge(
        &self,
        request: &BridgeLaunchRequest,
        diagnostic: &Diagnostic,
    ) -> Result<(Arc<DirectChild>, UnixStream, std::io::PipeReader), CuaDriverError> {
        let failed = |err: std::io::Error| {
            append_diagnostic(diagnostic, &err.to_string());
            CuaDriverError::with_retryable("bridge_failed", "Aiden could not start Computer Use.", true)
        };
        let (ipc_parent, ipc_child) = aiden_core::spawn_lock::with_spawn_lock(UnixStream::pair).map_err(failed)?;
        let (ready_reader, ready_writer) = aiden_core::spawn_lock::with_spawn_lock(std::io::pipe).map_err(failed)?;
        let ipc_child = OwnedFd::from(ipc_child);
        let ready_writer = OwnedFd::from(ready_writer);
        let mut command = Command::new(&self.invocation.command);
        command
            .args(&self.invocation.prefix_args)
            .arg("--bridge")
            .args(launch_args(request))
            .env_clear()
            .envs(&request.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);
        self.spawner.arrange(&mut command, &ipc_child, &ready_writer).map_err(failed)?;
        let mut child = aiden_core::spawn_lock::with_spawn_lock(|| command.spawn()).map_err(failed)?;
        // The child holds its own copies now; Aiden keeps only its ends.
        drop(ipc_child);
        drop(ready_writer);
        collect_stderr(child.stderr.take(), Arc::clone(diagnostic));
        if child.id().is_none() {
            return Err(CuaDriverError::with_retryable("bridge_failed", "Aiden could not start Computer Use.", true));
        }
        Ok((Arc::new(DirectChild::new(child)), ipc_parent, ready_reader))
    }
}

/// A spawned broker (direct only under the test harness) and bridge.
struct ProcessBridgePair {
    bridge: Arc<DirectChild>,
    broker: Option<Arc<DirectChild>>,
    /// Aiden's end of fd 3: the bridge exits when it sees this close.
    ipc: Mutex<Option<UnixStream>>,
    ready: Mutex<Option<std::io::PipeReader>>,
    diagnostic: Diagnostic,
}

enum ReadyRead {
    Line(Vec<u8>),
    TooLarge,
    Closed,
    Failed,
}

/// `readBridgeReady`'s reader: bytes up to the first newline (and whatever arrived with it).
fn read_ready_line(mut reader: std::io::PipeReader) -> ReadyRead {
    let mut input = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return ReadyRead::Closed,
            Ok(n) => {
                input.extend_from_slice(&buf[..n]);
                if input.len() > CUA_DRIVER_MAX_READY_BYTES {
                    return ReadyRead::TooLarge;
                }
                if input.contains(&b'\n') {
                    return ReadyRead::Line(input);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return ReadyRead::Failed,
        }
    }
}

#[async_trait]
impl SpawnedBridgePair for ProcessBridgePair {
    fn bridge_pid(&self) -> u32 {
        self.bridge.pid
    }

    fn broker_pid(&self) -> u32 {
        self.broker.as_ref().map_or(0, |broker| broker.pid)
    }

    async fn wait_ready(&self, cancel: CancellationToken) -> Result<(), CuaDriverError> {
        let Some(reader) = self.ready.lock().unwrap_or_else(PoisonError::into_inner).take() else {
            return Err(CuaDriverError::new("bridge_invalid", "Computer Use readiness is unavailable."));
        };
        let read = tokio::task::spawn_blocking(move || read_ready_line(reader));
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(startup_cancelled()),
            outcome = read => outcome,
        };
        match outcome {
            Ok(ReadyRead::Line(input)) => parse_bridge_ready_payload(&input),
            Ok(ReadyRead::TooLarge) => {
                Err(CuaDriverError::new("bridge_invalid", "Computer Use returned too much startup data."))
            }
            Ok(ReadyRead::Closed) => {
                // The readiness pipe closes with the child: tell the two apart as TS's `close`
                // listeners do.
                tokio::time::sleep(Duration::from_millis(10)).await;
                if self.bridge.exit_confirmed() {
                    Err(CuaDriverError::with_retryable(
                        "bridge_closed",
                        "Aiden Computer Use exited during startup.",
                        true,
                    ))
                } else {
                    Err(CuaDriverError::with_retryable(
                        "bridge_closed",
                        "Aiden Computer Use closed its readiness channel before startup.",
                        true,
                    ))
                }
            }
            Ok(ReadyRead::Failed) | Err(_) => {
                Err(CuaDriverError::with_retryable("bridge_failed", "Aiden Computer Use could not start.", true))
            }
        }
    }

    fn take_streams(&self) -> Result<BridgeStreamPair, CuaDriverError> {
        let unavailable = || CuaDriverError::new("bridge_invalid", "Computer Use stdio is unavailable.");
        let mut child = self.bridge.child.try_lock().map_err(|_| unavailable())?;
        let stdout = child.stdout.take().ok_or_else(unavailable)?;
        let stdin = child.stdin.take().ok_or_else(unavailable)?;
        Ok((Box::new(stdout), Box::new(stdin)))
    }

    fn diagnostics(&self) -> String {
        self.diagnostic.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// `bridge.disconnect()` then `terminateDirectChild(bridge)`, then the direct broker.
    async fn terminate(&self) {
        self.ipc.lock().unwrap_or_else(PoisonError::into_inner).take();
        self.bridge.terminate().await;
        if let Some(broker) = &self.broker {
            broker.terminate().await;
        }
    }

    fn exit_confirmed(&self) -> bool {
        self.bridge.exit_confirmed() && self.broker.as_ref().is_none_or(|broker| broker.exit_confirmed())
    }

    /// `brokerLauncher?.once("close", ...)`: only a directly started broker is watched.
    async fn wait_broker_exit(&self) {
        let Some(broker) = &self.broker else {
            std::future::pending::<()>().await;
            return;
        };
        while !broker.exit_confirmed() {
            tokio::time::sleep(EXIT_POLL).await;
        }
    }
}

/// `verifySpawnedBridge` in production: the exact live bridge process is Aiden's signed helper
/// (`verifyCuaDriverBridgeProcess`).
pub struct CodesignBridgeVerifier;

#[async_trait]
impl BridgeProcessVerifier for CodesignBridgeVerifier {
    async fn verify(
        &self,
        pid: u32,
        expected_executable: &Path,
        cancel: CancellationToken,
    ) -> Result<(), CuaDriverError> {
        crate::binary::verify_cua_driver_bridge_process(pid, expected_executable, Some(cancel)).await
    }
}
