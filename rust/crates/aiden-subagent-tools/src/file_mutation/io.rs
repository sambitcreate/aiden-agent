//! Serialized client over the pinned file-mutator helper
//! (1:1 port of `main/services/subagents/subagent-file-mutator-io.ts`).

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use regex::Regex;
use std::sync::LazyLock;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::file_mutation::core::{
    PreparedSubagentFileMutation, SubagentFileInspection, SubagentWorkspaceRootIdentity,
    assert_prepared_subagent_file_mutation, assert_subagent_file_inspection, canonical_subagent_file_effect_id,
    canonical_subagent_file_relative_path, is_decimal_identity, is_sha256_hex,
};
use crate::file_mutation::helper::{
    MAX_COMMAND_BYTES, MAX_HTML_CONTENT_BYTES as HELPER_MAX_HTML_CONTENT_BYTES, MutatorTestHooks, encode_wire_value,
};
use crate::file_mutation::transaction::FileMutationTransactionClient;

pub const MAX_HTML_CONTENT_BYTES: usize = HELPER_MAX_HTML_CONTENT_BYTES;
const MAX_RESPONSE_BYTES: usize = 725_000;
const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;

static RE_RECOVERY_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\.aiden-subagent-file-[A-Za-z0-9][A-Za-z0-9_-]{0,63}-[a-f0-9-]{36}\.tmp$")
        .unwrap_or_else(|_| unreachable!())
});
static RE_HTML_READ: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^html-read ([A-Za-z0-9_-]{1,64}) ([0-9]+) ([A-Za-z0-9+/=]+|-)$").unwrap_or_else(|_| unreachable!())
});
static RE_INSPECTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^inspected ([A-Za-z0-9_-]{1,64}) ([a-f0-9]{64}) ([0-9]+) ([A-Za-z0-9+/=]+|-)$")
        .unwrap_or_else(|_| unreachable!())
});
static RE_PREPARED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^prepared ([A-Za-z0-9_-]{1,64}) ([a-f0-9]{64}) ([0-9]+)$").unwrap_or_else(|_| unreachable!())
});
static RE_COMMITTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^committed ([A-Za-z0-9_-]{1,64}) ([a-f0-9]{64}) ([0-9]+) (none|\.aiden-subagent-file-[A-Za-z0-9][A-Za-z0-9_-]{0,63}-[a-f0-9-]{36}\.tmp)$",
    )
    .unwrap_or_else(|_| unreachable!())
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubagentFileMutatorFailure {
    Cancelled,
    Conflict,
    Indeterminate,
    InvalidInput,
    IoFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct SubagentFileMutatorError {
    pub failure: SubagentFileMutatorFailure,
    pub message: String,
}

impl SubagentFileMutatorError {
    pub fn new(failure: SubagentFileMutatorFailure) -> Self {
        let message = match failure {
            SubagentFileMutatorFailure::Cancelled => "The workspace file operation was cancelled.",
            SubagentFileMutatorFailure::Conflict => "The workspace file changed and was preserved.",
            SubagentFileMutatorFailure::Indeterminate => {
                "The workspace file operation outcome is unknown. Aiden did not remove any recovery artifact it could verify."
            }
            SubagentFileMutatorFailure::InvalidInput => "The workspace file operation request is invalid.",
            SubagentFileMutatorFailure::IoFailed => "The workspace file operation could not be completed safely.",
        };
        Self { failure, message: message.to_owned() }
    }
}

#[derive(Debug, Clone)]
pub struct SubagentFileMutatorRuntimePaths {
    pub default_app: bool,
    pub resources_path: Option<String>,
    pub cwd: String,
}

/// `resolveSubagentFileMutatorBinary`.
pub fn resolve_subagent_file_mutator_binary(runtime: &SubagentFileMutatorRuntimePaths) -> PathBuf {
    if !runtime.default_app
        && let Some(res) = runtime.resources_path.as_deref().filter(|s| !s.is_empty())
    {
        return normalize_path(Path::new(res).join("..").join("Helpers").join("aiden-subagent-file-mutator"));
    }
    normalize_path(Path::new(&runtime.cwd).join("build").join("native").join("aiden-subagent-file-mutator"))
}

fn normalize_path(path: PathBuf) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentFileMutationCommit {
    pub effect_id: String,
    pub effect_digest: String,
    pub postimage_sha256: String,
    pub postimage_bytes: usize,
    pub recovery_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutatorClientStateKind {
    Idle,
    Inspected,
    Prepared,
    Committed,
    Indeterminate,
    Closed,
}

#[derive(Debug, Clone)]
enum ClientState {
    Idle,
    Inspected(SubagentFileInspection),
    Prepared(PreparedSubagentFileMutation),
    Committed { effect: PreparedSubagentFileMutation, recovery_name: Option<String> },
    Indeterminate { effect: PreparedSubagentFileMutation, recovery_name: Option<String> },
    Closed,
}

impl ClientState {
    fn kind(&self) -> MutatorClientStateKind {
        match self {
            Self::Idle => MutatorClientStateKind::Idle,
            Self::Inspected(_) => MutatorClientStateKind::Inspected,
            Self::Prepared(_) => MutatorClientStateKind::Prepared,
            Self::Committed { .. } => MutatorClientStateKind::Committed,
            Self::Indeterminate { .. } => MutatorClientStateKind::Indeterminate,
            Self::Closed => MutatorClientStateKind::Closed,
        }
    }
}

/// Spawn parameters passed to an injected mutator launcher (mirrors TS `spawnProcess` options).
#[derive(Debug, Clone)]
pub struct MutatorSpawnRequest {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    pub detached: bool,
    pub shell: bool,
}

/// Handle to a running mutator helper process or in-process server.
pub struct SpawnedMutatorProcess {
    pub stdin_tx: mpsc::UnboundedSender<Vec<u8>>,
    pub stdout: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
    pub kill: Arc<dyn Fn() + Send + Sync>,
    pub exit_rx: watch::Receiver<Option<MutatorExit>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutatorExit {
    pub exit_code: Option<i32>,
    pub signal_code: Option<String>,
}

pub type MutatorSpawner = Arc<dyn Fn(MutatorSpawnRequest) -> Result<SpawnedMutatorProcess, String> + Send + Sync>;

pub struct CreateSubagentFileMutatorClientOptions {
    pub workspace_root: SubagentWorkspaceRootIdentity,
    pub binary: Option<String>,
    pub request_timeout_ms: Option<u64>,
    pub effectful_request_timeout_ms: Option<u64>,
    pub hooks: Option<MutatorTestHooks>,
    pub spawner: Option<MutatorSpawner>,
}

fn decode_protocol_text(value: &str, bytes: usize) -> Result<String, SubagentFileMutatorError> {
    if value == "-" {
        if bytes != 0 {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        }
        return Ok(String::new());
    }
    let decoded = BASE64
        .decode(value.as_bytes())
        .map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed))?;
    if decoded.len() != bytes || BASE64.encode(&decoded) != value {
        return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
    }
    String::from_utf8(decoded).map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed))
}

fn parse_native_failure(code: &str) -> Option<SubagentFileMutatorFailure> {
    match code {
        "conflict" => Some(SubagentFileMutatorFailure::Conflict),
        "indeterminate" => Some(SubagentFileMutatorFailure::Indeterminate),
        "invalid_input" => Some(SubagentFileMutatorFailure::InvalidInput),
        "io_failed" => Some(SubagentFileMutatorFailure::IoFailed),
        _ => None,
    }
}

struct LineQueue {
    buf: Vec<u8>,
    queued_line_bytes: usize,
    lines: VecDeque<String>,
    failure: Option<SubagentFileMutatorError>,
    waiting_readers: usize,
}

struct ActiveTransport {
    stdin_tx: StdMutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    kill: Arc<dyn Fn() + Send + Sync>,
    exit_rx: watch::Receiver<Option<MutatorExit>>,
    queue: Arc<StdMutex<LineQueue>>,
    notify: Arc<Notify>,
    closing: Arc<AtomicBool>,
    killed: Arc<AtomicBool>,
}

impl ActiveTransport {
    fn fail(&self, err: SubagentFileMutatorError) {
        {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.failure.is_none() {
                q.failure = Some(err);
            }
        }
        self.notify.notify_waiters();
    }

    fn terminate(&self, err: SubagentFileMutatorError) {
        self.fail(err);
        self.killed.store(true, Ordering::SeqCst);
        (self.kill)();
    }

    async fn next_line(&self) -> Result<String, SubagentFileMutatorError> {
        loop {
            let notified = self.notify.notified();
            {
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(line) = q.lines.pop_front() {
                    q.queued_line_bytes = q.queued_line_bytes.saturating_sub(line.len() + 1);
                    return Ok(line);
                }
                if let Some(err) = &q.failure {
                    return Err(err.clone());
                }
                q.waiting_readers += 1;
            }
            notified.await;
            {
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                q.waiting_readers = q.waiting_readers.saturating_sub(1);
            }
        }
    }

    fn write_line(&self, line: &str) -> Result<(), SubagentFileMutatorError> {
        let tx = self.stdin_tx.lock().unwrap_or_else(|e| e.into_inner());
        let Some(sender) = tx.as_ref() else {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        };
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        sender.send(bytes).map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed))
    }

    fn close_stdin(&self) {
        drop(self.stdin_tx.lock().unwrap_or_else(|e| e.into_inner()).take());
    }

    async fn wait_closed(&self, timeout_ms: u64) {
        let mut rx = self.exit_rx.clone();
        if rx.borrow().is_some() {
            return;
        }
        tokio::time::timeout(Duration::from_millis(timeout_ms), rx.wait_for(Option::is_some)).await.ok();
    }

    async fn kill_and_drain(&self, timeout_ms: u64) {
        self.killed.store(true, Ordering::SeqCst);
        (self.kill)();
        self.close_stdin();
        self.wait_closed(timeout_ms).await;
    }
}

#[cfg(unix)]
fn default_inprocess_spawner(hooks: MutatorTestHooks) -> MutatorSpawner {
    Arc::new(move |req: MutatorSpawnRequest| {
        let root = req.args.get(2).cloned().unwrap_or_default();
        let device = req.args.get(4).cloned().unwrap_or_default();
        let inode = req.args.get(6).cloned().unwrap_or_default();
        let (client_in, server_in) = tokio::io::duplex(512 * 1024);
        let (server_out, client_out) = tokio::io::duplex(512 * 1024);
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (exit_tx, exit_rx) = watch::channel(None);
        let kill_flag = Arc::new(AtomicBool::new(false));
        let kill_notify = Arc::new(Notify::new());

        tokio::spawn(async move {
            let mut w = client_in;
            while let Some(chunk) = stdin_rx.recv().await {
                if w.write_all(&chunk).await.is_err() {
                    break;
                }
                if w.flush().await.is_err() {
                    break;
                }
            }
        });

        let hooks_run = hooks.clone();
        let kill_flag_run = Arc::clone(&kill_flag);
        let kill_notify_run = Arc::clone(&kill_notify);
        let exit_tx_run = exit_tx.clone();
        let handle = tokio::spawn(async move {
            let fut = crate::file_mutation::helper::serve_mutator_streams(
                root, device, inode, hooks_run, server_in, server_out,
            );
            tokio::select! {
                res = fut => {
                    let code = if res.is_ok() { Some(0) } else { Some(1) };
                    exit_tx_run.send(Some(MutatorExit { exit_code: code, signal_code: None })).ok();
                }
                _ = kill_notify_run.notified() => {
                    exit_tx_run.send(Some(MutatorExit { exit_code: None, signal_code: Some("SIGKILL".to_owned()) })).ok();
                }
            }
        });

        let kill: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            kill_flag_run.store(true, Ordering::SeqCst);
            kill_notify.notify_waiters();
            handle.abort();
            exit_tx.send(Some(MutatorExit { exit_code: None, signal_code: Some("SIGKILL".to_owned()) })).ok();
        });

        Ok(SpawnedMutatorProcess { stdin_tx, stdout: Box::new(client_out), kill, exit_rx })
    })
}

pub struct SubagentFileMutatorClient {
    workspace_root: SubagentWorkspaceRootIdentity,
    binary: String,
    request_timeout_ms: u64,
    effectful_request_timeout_ms: u64,
    spawner: MutatorSpawner,
    state_lock: AsyncMutex<()>,
    state: StdMutex<ClientState>,
    transport: StdMutex<Option<Arc<ActiveTransport>>>,
    last_exit: StdMutex<Option<MutatorExit>>,
}

impl SubagentFileMutatorClient {
    #[cfg(unix)]
    pub fn new(options: CreateSubagentFileMutatorClientOptions) -> Result<Self, SubagentFileMutatorError> {
        let req_timeout = options.request_timeout_ms.unwrap_or(DEFAULT_REQUEST_TIMEOUT_MS);
        let eff_timeout = options.effectful_request_timeout_ms.unwrap_or(req_timeout);
        if !Path::new(&options.workspace_root.canonical_path).is_absolute()
            || options.workspace_root.canonical_path.contains('\0')
            || !is_decimal_identity(&options.workspace_root.device)
            || !is_decimal_identity(&options.workspace_root.inode)
            || req_timeout == 0
            || eff_timeout == 0
        {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput));
        }
        let binary = options.binary.unwrap_or_else(|| "aiden-subagent-file-mutator".to_owned());
        let spawner = options.spawner.unwrap_or_else(|| default_inprocess_spawner(options.hooks.unwrap_or_default()));
        Ok(Self {
            workspace_root: options.workspace_root,
            binary,
            request_timeout_ms: req_timeout,
            effectful_request_timeout_ms: eff_timeout,
            spawner,
            state_lock: AsyncMutex::new(()),
            state: StdMutex::new(ClientState::Idle),
            transport: StdMutex::new(None),
            last_exit: StdMutex::new(None),
        })
    }

    pub fn current_state(&self) -> MutatorClientStateKind {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).kind()
    }

    pub fn last_exit(&self) -> Option<MutatorExit> {
        if let Some(tr) = self.transport.lock().unwrap_or_else(|e| e.into_inner()).clone()
            && let Some(ex) = tr.exit_rx.borrow().clone()
        {
            return Some(ex);
        }
        self.last_exit.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    async fn ensure_started(
        &self,
        cancel: Option<&CancellationToken>,
    ) -> Result<Arc<ActiveTransport>, SubagentFileMutatorError> {
        if let Some(existing) = self.transport.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Ok(existing);
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::Cancelled));
        }
        let mut env = BTreeMap::new();
        env.insert("PATH".to_owned(), "/usr/bin:/bin:/usr/sbin:/sbin".to_owned());
        env.insert("LANG".to_owned(), "C".to_owned());
        env.insert("LC_ALL".to_owned(), "C".to_owned());
        let req = MutatorSpawnRequest {
            command: self.binary.clone(),
            args: vec![
                "serve".to_owned(),
                "--root".to_owned(),
                self.workspace_root.canonical_path.clone(),
                "--device".to_owned(),
                self.workspace_root.device.clone(),
                "--inode".to_owned(),
                self.workspace_root.inode.clone(),
            ],
            cwd: "/".to_owned(),
            env,
            detached: false,
            shell: false,
        };
        let spawned =
            (self.spawner)(req).map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed))?;

        let queue = Arc::new(StdMutex::new(LineQueue {
            buf: Vec::new(),
            queued_line_bytes: 0,
            lines: VecDeque::new(),
            failure: None,
            waiting_readers: 0,
        }));
        let notify = Arc::new(Notify::new());
        let closing = Arc::new(AtomicBool::new(false));
        let killed = Arc::new(AtomicBool::new(false));
        let transport = Arc::new(ActiveTransport {
            stdin_tx: StdMutex::new(Some(spawned.stdin_tx)),
            kill: Arc::clone(&spawned.kill),
            exit_rx: spawned.exit_rx,
            queue: Arc::clone(&queue),
            notify: Arc::clone(&notify),
            closing: Arc::clone(&closing),
            killed: Arc::clone(&killed),
        });

        let tr_reader = Arc::clone(&transport);
        let mut stdout = spawned.stdout;
        tokio::spawn(async move {
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                let n = match stdout.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let mut overflow = false;
                {
                    let mut q = tr_reader.queue.lock().unwrap_or_else(|e| e.into_inner());
                    if q.buf.len() + n > MAX_RESPONSE_BYTES {
                        overflow = true;
                    } else {
                        q.buf.extend_from_slice(&chunk[..n]);
                        while let Some(pos) = q.buf.iter().position(|&b| b == b'\n') {
                            let line_bytes: Vec<u8> = q.buf.drain(..=pos).collect();
                            let trimmed = &line_bytes[..line_bytes.len() - 1];
                            let line = String::from_utf8_lossy(trimmed).into_owned();
                            let line_bytes_len = line.len() + 1;
                            q.queued_line_bytes += line_bytes_len;
                            // Reject unsolicited line flooding (>1 queued line without a waiting reader, or >MAX_RESPONSE_BYTES).
                            let max_queued = if q.waiting_readers > 0 { 2 } else { 1 };
                            if q.lines.len() >= max_queued || q.queued_line_bytes > MAX_RESPONSE_BYTES {
                                overflow = true;
                                break;
                            }
                            q.lines.push_back(line);
                        }
                    }
                }
                if overflow {
                    tr_reader.terminate(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
                    break;
                }
                tr_reader.notify.notify_waiters();
            }
            if !tr_reader.closing.load(Ordering::SeqCst) {
                tr_reader.fail(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
            }
        });

        *self.transport.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&transport));

        let handshake = self.bounded_read(&transport, cancel, self.request_timeout_ms, false).await?;
        if handshake != "ready" {
            transport.terminate(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        }
        Ok(transport)
    }

    async fn bounded_read(
        &self,
        transport: &ActiveTransport,
        cancel: Option<&CancellationToken>,
        timeout_ms: u64,
        effectful: bool,
    ) -> Result<String, SubagentFileMutatorError> {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            let err = SubagentFileMutatorError::new(if effectful {
                SubagentFileMutatorFailure::Indeterminate
            } else {
                SubagentFileMutatorFailure::Cancelled
            });
            transport.terminate(err.clone());
            return Err(err);
        }
        let sleep = tokio::time::sleep(Duration::from_millis(timeout_ms));
        tokio::pin!(sleep);
        let cancel_fut = async {
            if let Some(c) = cancel {
                c.cancelled().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            res = transport.next_line() => {
                match res {
                    Ok(line) => Ok(line),
                    Err(e) => Err(if effectful {
                        SubagentFileMutatorError::new(SubagentFileMutatorFailure::Indeterminate)
                    } else {
                        e
                    }),
                }
            }
            _ = &mut sleep => {
                let err = SubagentFileMutatorError::new(if effectful {
                    SubagentFileMutatorFailure::Indeterminate
                } else {
                    SubagentFileMutatorFailure::IoFailed
                });
                transport.terminate(err.clone());
                Err(err)
            }
            _ = cancel_fut => {
                let err = SubagentFileMutatorError::new(if effectful {
                    SubagentFileMutatorFailure::Indeterminate
                } else {
                    SubagentFileMutatorFailure::Cancelled
                });
                transport.terminate(err.clone());
                Err(err)
            }
        }
    }

    async fn request(
        &self,
        command: &str,
        cancel: Option<&CancellationToken>,
        effectful: bool,
    ) -> Result<String, SubagentFileMutatorError> {
        if command.len() > MAX_COMMAND_BYTES {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput));
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::Cancelled));
        }
        let transport = self.ensure_started(cancel).await?;
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::Cancelled));
        }
        if let Some(existing_err) = transport.queue.lock().unwrap_or_else(|e| e.into_inner()).failure.clone() {
            return Err(existing_err);
        }
        transport.write_line(command).map_err(|_| {
            SubagentFileMutatorError::new(if effectful {
                SubagentFileMutatorFailure::Indeterminate
            } else {
                SubagentFileMutatorFailure::IoFailed
            })
        })?;
        let timeout = if effectful { self.effectful_request_timeout_ms } else { self.request_timeout_ms };
        let response = self.bounded_read(&transport, cancel, timeout, effectful).await?;
        if let Some(code) = response.strip_prefix("error ") {
            let failure = parse_native_failure(code).unwrap_or(SubagentFileMutatorFailure::IoFailed);
            return Err(SubagentFileMutatorError::new(failure));
        }
        Ok(response)
    }

    pub async fn read_html(
        &self,
        request_id: &str,
        relative_path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<String, SubagentFileMutatorError> {
        let _guard = self.state_lock.lock().await;
        if self.current_state() != MutatorClientStateKind::Idle {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput));
        }
        let req_id = canonical_subagent_file_effect_id(request_id)
            .map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput))?;
        let rel_path = canonical_subagent_file_relative_path(relative_path)
            .map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput))?;
        let response =
            self.request(&format!("read-html {req_id} {}", encode_wire_value(&rel_path)), cancel, false).await?;
        let Some(caps) = RE_HTML_READ.captures(&response) else {
            self.terminate_active(SubagentFileMutatorFailure::IoFailed);
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        };
        if caps[1] != req_id {
            self.terminate_active(SubagentFileMutatorFailure::IoFailed);
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        }
        let bytes: usize =
            caps[2].parse().map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed))?;
        if !(1..=MAX_HTML_CONTENT_BYTES).contains(&bytes) {
            self.terminate_active(SubagentFileMutatorFailure::IoFailed);
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        }
        decode_protocol_text(&caps[3], bytes)
    }

    pub async fn inspect(
        &self,
        effect_id: &str,
        relative_path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<SubagentFileInspection, SubagentFileMutatorError> {
        let _guard = self.state_lock.lock().await;
        if self.current_state() != MutatorClientStateKind::Idle {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput));
        }
        let eid = canonical_subagent_file_effect_id(effect_id)
            .map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput))?;
        let rel_path = canonical_subagent_file_relative_path(relative_path)
            .map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput))?;
        let response = self.request(&format!("inspect {eid} {}", encode_wire_value(&rel_path)), cancel, false).await?;
        let inspection = if response == format!("inspected {eid} absent") {
            SubagentFileInspection {
                version: 1,
                effect_id: eid,
                workspace_root: self.workspace_root.clone(),
                relative_path: rel_path,
                expected_revision: "absent".to_owned(),
                current_content: None,
            }
        } else {
            let Some(caps) = RE_INSPECTED.captures(&response) else {
                self.terminate_active(SubagentFileMutatorFailure::IoFailed);
                return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
            };
            if caps[1] != eid || !is_sha256_hex(&caps[2]) {
                self.terminate_active(SubagentFileMutatorFailure::IoFailed);
                return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
            }
            let bytes: usize =
                caps[3].parse().map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed))?;
            let current_content = decode_protocol_text(&caps[4], bytes)?;
            SubagentFileInspection {
                version: 1,
                effect_id: eid,
                workspace_root: self.workspace_root.clone(),
                relative_path: rel_path,
                expected_revision: caps[2].to_owned(),
                current_content: Some(current_content),
            }
        };
        if assert_subagent_file_inspection(&inspection).is_err() {
            self.terminate_active(SubagentFileMutatorFailure::IoFailed);
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ClientState::Inspected(inspection.clone());
        Ok(inspection)
    }

    pub async fn prepare(
        &self,
        effect: PreparedSubagentFileMutation,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        // Snapshot & validate before awaiting state lock (immutable owned clone).
        assert_prepared_subagent_file_mutation(&effect)
            .map_err(|_| SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput))?;
        let _guard = self.state_lock.lock().await;
        let current = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if effect.workspace_root != self.workspace_root {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput));
        }
        let cmd = match current {
            ClientState::Inspected(insp) => {
                if effect.effect_id != insp.effect_id
                    || effect.relative_path != insp.relative_path
                    || effect.expected_revision != insp.expected_revision
                {
                    return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput));
                }
                format!(
                    "prepare-inspected {} {} {}",
                    effect.effect_id,
                    effect.expected_revision,
                    encode_wire_value(&effect.postimage.content)
                )
            }
            ClientState::Idle => format!(
                "prepare {} {} {} {}",
                effect.effect_id,
                effect.expected_revision,
                encode_wire_value(&effect.relative_path),
                encode_wire_value(&effect.postimage.content)
            ),
            _ => return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput)),
        };
        let response = self.request(&cmd, cancel, false).await?;
        let Some(caps) = RE_PREPARED.captures(&response) else {
            self.terminate_active(SubagentFileMutatorFailure::IoFailed);
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        };
        let bytes: usize = caps[3].parse().unwrap_or(usize::MAX);
        if caps[1] != effect.effect_id || caps[2] != effect.postimage.sha256 || bytes != effect.postimage.bytes {
            self.terminate_active(SubagentFileMutatorFailure::IoFailed);
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ClientState::Prepared(effect);
        Ok(())
    }

    pub async fn commit(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<SubagentFileMutationCommit, SubagentFileMutatorError> {
        let _guard = self.state_lock.lock().await;
        let current = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let ClientState::Prepared(effect) = current else {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput));
        };
        if effect.effect_id != effect_id {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput));
        }
        let response = match self.request(&format!("commit {effect_id}"), cancel, true).await {
            Ok(resp) => resp,
            Err(err) => {
                match err.failure {
                    SubagentFileMutatorFailure::Conflict | SubagentFileMutatorFailure::IoFailed => {
                        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ClientState::Idle;
                    }
                    SubagentFileMutatorFailure::Indeterminate => {
                        *self.state.lock().unwrap_or_else(|e| e.into_inner()) =
                            ClientState::Indeterminate { effect, recovery_name: None };
                    }
                    SubagentFileMutatorFailure::Cancelled | SubagentFileMutatorFailure::InvalidInput => {}
                }
                return Err(err);
            }
        };
        let Some(caps) = RE_COMMITTED.captures(&response) else {
            self.terminate_active(SubagentFileMutatorFailure::Indeterminate);
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) =
                ClientState::Indeterminate { effect, recovery_name: None };
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::Indeterminate));
        };
        let recovery_name = if &caps[4] == "none" { None } else { Some(caps[4].to_owned()) };
        let bytes: usize = caps[3].parse().unwrap_or(usize::MAX);
        let valid_recovery = match &recovery_name {
            None => effect.expected_revision == "absent",
            Some(name) => {
                effect.expected_revision != "absent"
                    && RE_RECOVERY_NAME.is_match(name)
                    && name.starts_with(&format!(".aiden-subagent-file-{effect_id}-"))
            }
        };
        if &caps[1] != effect_id
            || !is_sha256_hex(&caps[2])
            || caps[2] != effect.postimage.sha256
            || bytes != effect.postimage.bytes
            || !valid_recovery
        {
            self.terminate_active(SubagentFileMutatorFailure::Indeterminate);
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) =
                ClientState::Indeterminate { effect, recovery_name: None };
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::Indeterminate));
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = if let Some(ref rec) = recovery_name {
            ClientState::Committed { effect: effect.clone(), recovery_name: Some(rec.clone()) }
        } else {
            ClientState::Idle
        };
        Ok(SubagentFileMutationCommit {
            effect_id: effect_id.to_owned(),
            effect_digest: effect.effect_digest,
            postimage_sha256: effect.postimage.sha256,
            postimage_bytes: effect.postimage.bytes,
            recovery_name,
        })
    }

    pub async fn finalize(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        let _guard = self.state_lock.lock().await;
        self.finalize_unlocked(effect_id, cancel).await
    }

    async fn finalize_unlocked(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        let current = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (effect, recovery_name) = match current {
            ClientState::Committed { effect, recovery_name } | ClientState::Indeterminate { effect, recovery_name }
                if effect.effect_id == effect_id =>
            {
                (effect, recovery_name)
            }
            _ => return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput)),
        };
        let response = match self.request(&format!("finalize {effect_id}"), cancel, true).await {
            Ok(resp) => resp,
            Err(err) => {
                if err.failure == SubagentFileMutatorFailure::Indeterminate {
                    *self.state.lock().unwrap_or_else(|e| e.into_inner()) =
                        ClientState::Indeterminate { effect, recovery_name };
                }
                return Err(err);
            }
        };
        if response != format!("finalized {effect_id}") {
            self.terminate_active(SubagentFileMutatorFailure::IoFailed);
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ClientState::Idle;
        Ok(())
    }

    pub async fn preserve(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        let _guard = self.state_lock.lock().await;
        self.preserve_unlocked(effect_id, cancel).await
    }

    async fn preserve_unlocked(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        let current = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (effect, recovery_name) = match current {
            ClientState::Committed { effect, recovery_name } | ClientState::Indeterminate { effect, recovery_name }
                if effect.effect_id == effect_id =>
            {
                (effect, recovery_name)
            }
            _ => return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput)),
        };
        let response = match self.request(&format!("preserve {effect_id}"), cancel, true).await {
            Ok(resp) => resp,
            Err(err) => {
                if err.failure == SubagentFileMutatorFailure::Indeterminate {
                    *self.state.lock().unwrap_or_else(|e| e.into_inner()) =
                        ClientState::Indeterminate { effect, recovery_name };
                }
                return Err(err);
            }
        };
        if response != format!("preserved {effect_id}") {
            self.terminate_active(SubagentFileMutatorFailure::IoFailed);
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ClientState::Idle;
        Ok(())
    }

    pub async fn cancel(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        let _guard = self.state_lock.lock().await;
        self.cancel_unlocked(effect_id, cancel).await
    }

    async fn cancel_unlocked(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        let current = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let matches = match &current {
            ClientState::Inspected(i) => i.effect_id == effect_id,
            ClientState::Prepared(e) => e.effect_id == effect_id,
            _ => false,
        };
        if !matches {
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::InvalidInput));
        }
        let response = self.request(&format!("cancel {effect_id}"), cancel, false).await?;
        if response != format!("cancelled {effect_id}") {
            self.terminate_active(SubagentFileMutatorFailure::IoFailed);
            return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ClientState::Idle;
        Ok(())
    }

    pub async fn close(&self, cancel: Option<&CancellationToken>) -> Result<(), SubagentFileMutatorError> {
        let _guard = self.state_lock.lock().await;
        if self.current_state() == MutatorClientStateKind::Closed {
            return Ok(());
        }
        let Some(tr) = self.transport.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ClientState::Closed;
            return Ok(());
        };
        let has_failure = tr.queue.lock().unwrap_or_else(|e| e.into_inner()).failure.is_some();
        if has_failure {
            tr.kill_and_drain(self.request_timeout_ms).await;
            *self.last_exit.lock().unwrap_or_else(|e| e.into_inner()) = tr.exit_rx.borrow().clone();
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ClientState::Closed;
            return Ok(());
        }

        let res: Result<(), SubagentFileMutatorError> = async {
            let cur = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
            match cur {
                ClientState::Inspected(i) => self.cancel_unlocked(&i.effect_id, cancel).await?,
                ClientState::Prepared(e) => self.cancel_unlocked(&e.effect_id, cancel).await?,
                ClientState::Committed { effect, .. } | ClientState::Indeterminate { effect, .. } => {
                    self.preserve_unlocked(&effect.effect_id, cancel).await?;
                }
                ClientState::Idle | ClientState::Closed => {}
            }
            tr.closing.store(true, Ordering::SeqCst);
            if self.request("close", cancel, false).await? != "ok" {
                return Err(SubagentFileMutatorError::new(SubagentFileMutatorFailure::IoFailed));
            }
            tr.close_stdin();
            tr.wait_closed(self.request_timeout_ms).await;
            Ok(())
        }
        .await;

        if res.is_err() {
            tr.kill_and_drain(self.request_timeout_ms).await;
        }
        *self.last_exit.lock().unwrap_or_else(|e| e.into_inner()) = tr.exit_rx.borrow().clone();
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = ClientState::Closed;
        res
    }

    fn terminate_active(&self, failure: SubagentFileMutatorFailure) {
        if let Some(tr) = self.transport.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            tr.terminate(SubagentFileMutatorError::new(failure));
        }
    }
}

#[async_trait]
impl FileMutationTransactionClient for SubagentFileMutatorClient {
    fn current_state(&self) -> MutatorClientStateKind {
        SubagentFileMutatorClient::current_state(self)
    }

    async fn commit(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<SubagentFileMutationCommit, SubagentFileMutatorError> {
        SubagentFileMutatorClient::commit(self, effect_id, cancel).await
    }

    async fn finalize(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        SubagentFileMutatorClient::finalize(self, effect_id, cancel).await
    }

    async fn preserve(
        &self,
        effect_id: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), SubagentFileMutatorError> {
        SubagentFileMutatorClient::preserve(self, effect_id, cancel).await
    }
}
