//! Deterministic Workspace LSP Pre-Pass IO Runner
//! (1:1 port of `main/services/subagents/watchdog/lsp-prepass-io.ts`).

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::watchdog::lsp_prepass_core::{
    LSP_PREPASS_TIMEOUT_MS, MAX_LSP_FILE_BYTES, MAX_LSP_FILES, RawLspDiagnostic, SubagentDiagnosticLedger,
    SubagentLspFinding, canonical_lsp_relative_path, lsp_language_id_for_path,
};

pub const FIXED_LSP_STANDARD_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"];
pub const FIXED_LSP_STANDARD_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin";

pub const MAX_LSP_HEADER_BYTES: usize = 8 * 1024;
pub const MAX_LSP_MESSAGE_BYTES: usize = 1024 * 1024;
pub const MAX_LSP_TOTAL_STDOUT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_LSP_STDERR_BYTES: usize = 8 * 1024;

const LSP_BINARY_NAME: &str = "typescript-language-server";
const LSP_SHUTDOWN_RPC_GRACE_MS: u64 = 250;
const LSP_EXIT_GRACE_MS: u64 = 150;
const LSP_SIGTERM_GRACE_MS: u64 = 250;
const LSP_SIGKILL_GRACE_MS: u64 = 750;
const DEFAULT_LSP_SETTLE_MS: u64 = 150;
const HEADER_SEPARATOR: &[u8] = b"\r\n\r\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LspBaselineSnapshot {
    Existed(String),
    Missing,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedLspSource {
    Workspace,
    StandardPath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWorkspaceLspBinary {
    pub binary_path: PathBuf,
    pub source: ResolvedLspSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceLspPrepassResult {
    pub available: bool,
    pub findings: Vec<SubagentLspFinding>,
    pub blockers: Vec<SubagentLspFinding>,
    pub concerns: Vec<SubagentLspFinding>,
    pub blocker_lines: Vec<String>,
    pub truncated: bool,
}

fn empty_result(available: bool, truncated: bool) -> WorkspaceLspPrepassResult {
    WorkspaceLspPrepassResult {
        available,
        findings: Vec::new(),
        blockers: Vec::new(),
        concerns: Vec::new(),
        blocker_lines: Vec::new(),
        truncated,
    }
}

pub struct RunWorkspaceLspPrepassInput {
    pub workspace_root: PathBuf,
    pub changed_files: Vec<String>,
    pub baseline_snapshots: HashMap<String, LspBaselineSnapshot>,
    pub signal: Option<CancellationToken>,
    pub timeout_ms: Option<u64>,
    pub settle_ms: Option<u64>,
    pub enabled: bool,
    pub standard_path_dirs: Option<Vec<PathBuf>>,
}

fn is_path_inside_dir(root: &Path, candidate: &Path) -> bool {
    candidate.starts_with(root) && candidate != root
}

fn is_executable_regular_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111) != 0
}

/// `resolveWorkspaceLspBinary`.
pub fn resolve_workspace_lsp_binary(
    workspace_root: &Path,
    standard_path_dirs: Option<&[PathBuf]>,
) -> Option<ResolvedWorkspaceLspBinary> {
    let real_root = fs::canonicalize(workspace_root).ok()?;
    if !fs::metadata(&real_root).ok()?.is_dir() {
        return None;
    }

    let node_modules = real_root.join("node_modules");
    if let Ok(real_nm) = fs::canonicalize(&node_modules)
        && real_nm == node_modules
        && is_path_inside_dir(&real_root, &real_nm)
    {
        let local_bin = real_nm.join(".bin").join(LSP_BINARY_NAME);
        if let Ok(real_bin) = fs::canonicalize(&local_bin)
            && is_path_inside_dir(&real_nm, &real_bin)
            && is_executable_regular_file(&real_bin)
        {
            return Some(ResolvedWorkspaceLspBinary { binary_path: real_bin, source: ResolvedLspSource::Workspace });
        }
    }

    let defaults: Vec<PathBuf> = FIXED_LSP_STANDARD_DIRS.iter().map(PathBuf::from).collect();
    let dirs = standard_path_dirs.unwrap_or(&defaults);
    for dir in dirs {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(LSP_BINARY_NAME);
        if let Ok(real_cand) = fs::canonicalize(&candidate)
            && is_executable_regular_file(&real_cand)
        {
            return Some(ResolvedWorkspaceLspBinary {
                binary_path: real_cand,
                source: ResolvedLspSource::StandardPath,
            });
        }
    }
    None
}

enum ContainedRead {
    Ok { content: String, real_path: PathBuf },
    Missing,
    Skipped,
}

fn read_contained_lsp_file(real_root: &Path, raw_relative: &str, max_bytes: usize) -> ContainedRead {
    let Some(rel) = canonical_lsp_relative_path(raw_relative) else {
        return ContainedRead::Skipped;
    };
    let mut target = real_root.to_path_buf();
    for seg in rel.split('/') {
        target.push(seg);
    }
    if !is_path_inside_dir(real_root, &target) {
        return ContainedRead::Skipped;
    }
    let Some(parent_dir) = target.parent() else {
        return ContainedRead::Skipped;
    };
    let real_parent = match fs::canonicalize(parent_dir) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ContainedRead::Missing,
        Err(_) => return ContainedRead::Skipped,
    };
    if real_parent != real_root && !is_path_inside_dir(real_root, &real_parent) {
        return ContainedRead::Skipped;
    }
    let Some(file_name) = target.file_name() else {
        return ContainedRead::Skipped;
    };
    let contained = real_parent.join(file_name);
    if !is_path_inside_dir(real_root, &contained) {
        return ContainedRead::Skipped;
    }

    #[cfg(target_os = "macos")]
    const O_NOFOLLOW: i32 = 0x0100;
    #[cfg(target_os = "linux")]
    const O_NOFOLLOW: i32 = 0x20000;

    let mut file = match OpenOptions::new().read(true).custom_flags(O_NOFOLLOW).open(&contained) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ContainedRead::Missing,
        Err(_) => return ContainedRead::Skipped,
    };
    let Ok(meta) = file.metadata() else {
        return ContainedRead::Skipped;
    };
    if !meta.is_file() || meta.len() as usize > max_bytes {
        return ContainedRead::Skipped;
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() + n > max_bytes {
                    return ContainedRead::Skipped;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(_) => return ContainedRead::Skipped,
        }
    }
    let content = String::from_utf8_lossy(&buf).into_owned();
    ContainedRead::Ok { content, real_path: contained }
}

/// `snapshotWorkspaceLspBaselineFile`.
pub fn snapshot_workspace_lsp_baseline_file(workspace_root: &Path, raw_relative_path: &str) -> LspBaselineSnapshot {
    let Ok(real_root) = fs::canonicalize(workspace_root) else {
        return LspBaselineSnapshot::Unavailable;
    };
    match read_contained_lsp_file(&real_root, raw_relative_path, MAX_LSP_FILE_BYTES) {
        ContainedRead::Ok { content, .. } => LspBaselineSnapshot::Existed(content),
        ContainedRead::Missing => LspBaselineSnapshot::Missing,
        ContainedRead::Skipped => LspBaselineSnapshot::Unavailable,
    }
}

pub struct LspFrameDecoderLimits {
    pub max_header_bytes: usize,
    pub max_message_bytes: usize,
    pub max_total_bytes: usize,
}

impl Default for LspFrameDecoderLimits {
    fn default() -> Self {
        Self {
            max_header_bytes: MAX_LSP_HEADER_BYTES,
            max_message_bytes: MAX_LSP_MESSAGE_BYTES,
            max_total_bytes: MAX_LSP_TOTAL_STDOUT_BYTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LspFrameEvent {
    Message(Object),
    ProtocolError(String),
}

/// Bounded JSON-RPC 2.0 `Content-Length` frame decoder (`createLspJsonRpcFrameDecoder`).
pub struct LspJsonRpcFrameDecoder {
    limits: LspFrameDecoderLimits,
    buf: Vec<u8>,
    total_bytes: usize,
    expected_body_bytes: Option<usize>,
    failed: bool,
}

impl LspJsonRpcFrameDecoder {
    pub fn new(limits: LspFrameDecoderLimits) -> Self {
        Self { limits, buf: Vec::new(), total_bytes: 0, expected_body_bytes: None, failed: false }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<LspFrameEvent> {
        let mut events = Vec::new();
        if self.failed || chunk.is_empty() {
            return events;
        }
        self.total_bytes = self.total_bytes.saturating_add(chunk.len());
        if self.total_bytes > self.limits.max_total_bytes {
            self.failed = true;
            self.buf.clear();
            events.push(LspFrameEvent::ProtocolError("LSP stdout exceeded total byte budget.".to_owned()));
            return events;
        }
        self.buf.extend_from_slice(chunk);

        while !self.failed {
            if self.expected_body_bytes.is_none() {
                let sep_pos = self.buf.windows(HEADER_SEPARATOR.len()).position(|w| w == HEADER_SEPARATOR);
                let Some(sep_idx) = sep_pos else {
                    if self.buf.len() > self.limits.max_header_bytes {
                        self.failed = true;
                        self.buf.clear();
                        events.push(LspFrameEvent::ProtocolError("LSP header exceeded maximum byte size.".to_owned()));
                    }
                    return events;
                };
                if sep_idx > self.limits.max_header_bytes {
                    self.failed = true;
                    self.buf.clear();
                    events.push(LspFrameEvent::ProtocolError("LSP header exceeded maximum byte size.".to_owned()));
                    return events;
                }
                let header_text = String::from_utf8_lossy(&self.buf[..sep_idx]);
                let mut content_length: Option<usize> = None;
                let mut duplicate = false;
                for line in header_text.split("\r\n") {
                    let trimmed = line.trim();
                    if let Some((k, v)) = trimmed.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        if content_length.is_some() {
                            duplicate = true;
                            break;
                        }
                        let v_trim = v.trim();
                        if v_trim.is_empty() || !v_trim.bytes().all(|b| b.is_ascii_digit()) {
                            duplicate = true;
                            break;
                        }
                        match v_trim.parse::<usize>() {
                            Ok(n) => content_length = Some(n),
                            Err(_) => {
                                duplicate = true;
                                break;
                            }
                        }
                    }
                }
                let Some(len) = content_length else {
                    self.failed = true;
                    self.buf.clear();
                    events.push(LspFrameEvent::ProtocolError(
                        "LSP frame Content-Length is invalid or exceeds limit.".to_owned(),
                    ));
                    return events;
                };
                if duplicate || len == 0 || len > self.limits.max_message_bytes {
                    self.failed = true;
                    self.buf.clear();
                    events.push(LspFrameEvent::ProtocolError(
                        "LSP frame Content-Length is invalid or exceeds limit.".to_owned(),
                    ));
                    return events;
                }
                self.buf.drain(..sep_idx + HEADER_SEPARATOR.len());
                self.expected_body_bytes = Some(len);
            }

            let expected = self.expected_body_bytes.unwrap_or(0);
            if self.buf.len() < expected {
                return events;
            }
            let body: Vec<u8> = self.buf.drain(..expected).collect();
            self.expected_body_bytes = None;
            if let Ok(text) = std::str::from_utf8(&body)
                && let Ok(Value::Object(obj)) = aiden_json::parse(text)
            {
                events.push(LspFrameEvent::Message(obj));
            }
        }
        events
    }
}

fn encode_json_rpc_frame(payload: &Value) -> Vec<u8> {
    let body = aiden_json::to_string(payload);
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut out = Vec::with_capacity(header.len() + body.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(body.as_bytes());
    out
}

fn signal_process_group(pid: u32, sig: rustix::process::Signal) {
    if let Some(p) = rustix::process::Pid::from_raw(pid as i32) {
        rustix::process::kill_process_group(p, sig).ok();
    }
}

struct SessionFile {
    relative_path: String,
    uri: String,
    language_id: &'static str,
    baseline_content: Option<String>,
    post_edit_content: String,
}

struct PhaseState {
    expected_version_by_uri: HashMap<String, u32>,
    diagnostics_by_uri: HashMap<String, Vec<RawLspDiagnostic>>,
    reported_uris: HashSet<String>,
}

/// `runWorkspaceLspPrepass`.
pub async fn run_workspace_lsp_prepass(input: RunWorkspaceLspPrepassInput) -> WorkspaceLspPrepassResult {
    if !input.enabled {
        return empty_result(false, false);
    }
    if input.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return empty_result(false, true);
    }

    let mut canonical_files = Vec::new();
    let mut seen = HashSet::new();
    for raw in &input.changed_files {
        if canonical_files.len() >= MAX_LSP_FILES {
            break;
        }
        if let Some(canon) = canonical_lsp_relative_path(raw)
            && seen.insert(canon.clone())
        {
            canonical_files.push(canon);
        }
    }
    if canonical_files.is_empty() {
        return empty_result(false, false);
    }

    let Ok(real_root) = fs::canonicalize(&input.workspace_root) else {
        return empty_result(false, false);
    };
    if !fs::metadata(&real_root).is_ok_and(|m| m.is_dir()) {
        return empty_result(false, false);
    }

    let Some(resolved_binary) = resolve_workspace_lsp_binary(&real_root, input.standard_path_dirs.as_deref()) else {
        return empty_result(false, false);
    };

    let mut session_files = Vec::new();
    for rel in canonical_files {
        let baseline = input.baseline_snapshots.get(&rel);
        if matches!(baseline, Some(LspBaselineSnapshot::Unavailable)) {
            continue;
        }
        let ContainedRead::Ok { content, real_path } = read_contained_lsp_file(&real_root, &rel, MAX_LSP_FILE_BYTES)
        else {
            continue;
        };
        let Ok(url) = Url::from_file_path(&real_path) else {
            continue;
        };
        let baseline_content = match baseline {
            Some(LspBaselineSnapshot::Existed(c)) => Some(c.clone()),
            _ => None,
        };
        session_files.push(SessionFile {
            language_id: lsp_language_id_for_path(&rel),
            relative_path: rel,
            uri: url.to_string(),
            baseline_content,
            post_edit_content: content,
        });
    }
    if session_files.is_empty() {
        return empty_result(true, false);
    }

    let timeout_ms = input.timeout_ms.unwrap_or(LSP_PREPASS_TIMEOUT_MS).clamp(50, LSP_PREPASS_TIMEOUT_MS);
    let settle_ms = input.settle_ms.unwrap_or(DEFAULT_LSP_SETTLE_MS).min(500);

    // Ephemeral 0700 temp HOME cleaned up on drop.
    struct TempHomeGuard(PathBuf);
    impl Drop for TempHomeGuard {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }
    let temp_home = std::env::temp_dir().join(format!("aiden-lsp-home-{}", Uuid::new_v4()));
    if fs::create_dir_all(&temp_home).is_err() {
        return empty_result(true, true);
    }
    let _temp_guard = TempHomeGuard(temp_home.clone());
    fs::set_permissions(&temp_home, fs::Permissions::from_mode(0o700)).ok();

    let mut cmd = Command::new(&resolved_binary.binary_path);
    cmd.arg("--stdio")
        .current_dir(&real_root)
        .env_clear()
        .env("PATH", FIXED_LSP_STANDARD_PATH)
        .env("HOME", &temp_home)
        .env("TMPDIR", &temp_home)
        .env("NODE_ENV", "production")
        .env("LANG", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let Ok(mut child) = cmd.spawn() else {
        return empty_result(true, true);
    };
    let child_pid = child.id().unwrap_or(0);
    let (Some(mut child_stdin), Some(mut child_stdout), Some(mut child_stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return empty_result(true, true);
    };

    // Always drain stderr so child never deadlocks.
    let stderr_task = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        let mut total = 0usize;
        while let Ok(n) = child_stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            if total < MAX_LSP_STDERR_BYTES {
                total = total.saturating_add(n);
            }
        }
    });

    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let stdin_task = tokio::spawn(async move {
        while let Some(bytes) = stdin_rx.recv().await {
            if child_stdin.write_all(&bytes).await.is_err() {
                break;
            }
        }
        child_stdin.shutdown().await.ok();
    });

    let send_msg =
        |tx: &mpsc::UnboundedSender<Vec<u8>>, val: &Value| -> bool { tx.send(encode_json_rpc_frame(val)).is_ok() };

    let uri_to_rel: HashMap<String, String> =
        session_files.iter().map(|f| (f.uri.clone(), f.relative_path.clone())).collect();
    let opened_uris = Arc::new(Mutex::new(HashSet::<String>::new()));
    let pending_rpcs = Arc::new(Mutex::new(HashMap::<u64, tokio::sync::oneshot::Sender<()>>::new()));
    let active_phase: Arc<Mutex<Option<PhaseState>>> = Arc::new(Mutex::new(None));
    let phase_notify = Arc::new(Notify::new());
    let protocol_failed = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let opened_r = Arc::clone(&opened_uris);
    let pending_r = Arc::clone(&pending_rpcs);
    let phase_r = Arc::clone(&active_phase);
    let notify_r = Arc::clone(&phase_notify);
    let proto_err_r = Arc::clone(&protocol_failed);
    let stdin_reply_tx = stdin_tx.clone();
    let uri_to_rel_r = uri_to_rel.clone();

    let stdout_task = tokio::spawn(async move {
        let mut decoder = LspJsonRpcFrameDecoder::new(LspFrameDecoderLimits::default());
        let mut buf = [0u8; 8192];
        loop {
            match child_stdout.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for ev in decoder.push(&buf[..n]) {
                        match ev {
                            LspFrameEvent::ProtocolError(_) => {
                                proto_err_r.store(true, std::sync::atomic::Ordering::SeqCst);
                                pending_r.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
                                notify_r.notify_waiters();
                                return;
                            }
                            LspFrameEvent::Message(msg) => {
                                if msg.get("id").is_some() && msg.get("method").is_none() {
                                    if let Some(id) = msg.get("id").and_then(Value::as_f64).map(|n| n as u64)
                                        && let Some(tx) = pending_r
                                            .lock()
                                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                                            .remove(&id)
                                    {
                                        tx.send(()).ok();
                                    }
                                    continue;
                                }
                                if msg.get("id").is_some() && msg.get("method").and_then(Value::as_str).is_some() {
                                    if let Some(id_val) = msg.get("id") {
                                        let reply = aiden_json::json!({
                                            "jsonrpc": "2.0",
                                            "id": id_val,
                                            "result": null
                                        });
                                        let _ = send_msg(&stdin_reply_tx, &reply);
                                    }
                                    continue;
                                }
                                if msg.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics")
                                    && let Some(params) = msg.get("params").and_then(Value::as_object)
                                    && let Some(uri) = params.get("uri").and_then(Value::as_str)
                                    && opened_r.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(uri)
                                    && uri_to_rel_r.contains_key(uri)
                                    && let Some(raw_diags) = params.get("diagnostics").and_then(Value::as_array)
                                {
                                    let version = params.get("version").and_then(Value::as_f64).map(|n| n as u32);
                                    let mut guard = phase_r.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                                    if let Some(ref mut phase) = *guard
                                        && let Some(&expected_ver) = phase.expected_version_by_uri.get(uri)
                                    {
                                        if let Some(v) = version
                                            && v < expected_ver
                                        {
                                            continue;
                                        }
                                        let parsed: Vec<RawLspDiagnostic> =
                                            raw_diags.iter().filter_map(RawLspDiagnostic::from_json).collect();
                                        phase.diagnostics_by_uri.insert(uri.to_owned(), parsed);
                                        phase.reported_uris.insert(uri.to_owned());
                                        notify_r.notify_waiters();
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        notify_r.notify_waiters();
    });

    let parent_sig = input.signal.clone().unwrap_or_default();
    let total_deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    let mut truncated = false;
    let mut ledger = SubagentDiagnosticLedger::default();

    let await_rpc = |id: u64, payload: Value, max_wait: Duration| {
        let tx = stdin_tx.clone();
        let pending = Arc::clone(&pending_rpcs);
        let sig = parent_sig.clone();
        async move {
            let (otx, orx) = tokio::sync::oneshot::channel();
            pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(id, otx);
            if !send_msg(&tx, &payload) {
                pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id);
                return false;
            }
            tokio::select! {
                res = orx => res.is_ok(),
                () = tokio::time::sleep(max_wait) => {
                    pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id);
                    false
                }
                () = sig.cancelled() => {
                    pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id);
                    false
                }
            }
        }
    };

    let collect_phase = |expected: HashMap<String, u32>, phase_dur: Duration| {
        let phase_arc = Arc::clone(&active_phase);
        let notify = Arc::clone(&phase_notify);
        let sig = parent_sig.clone();
        let proto = Arc::clone(&protocol_failed);
        async move {
            let needed = expected.len();
            *phase_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(PhaseState {
                expected_version_by_uri: expected,
                diagnostics_by_uri: HashMap::new(),
                reported_uris: HashSet::new(),
            });
            let deadline = tokio::time::Instant::now() + phase_dur;
            let mut timed_out = false;
            loop {
                let done = {
                    let g = phase_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    g.as_ref().is_none_or(|p| p.reported_uris.len() >= needed)
                };
                if done || proto.load(std::sync::atomic::Ordering::SeqCst) || sig.is_cancelled() {
                    break;
                }
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    timed_out = true;
                    break;
                }
                tokio::select! {
                    () = notify.notified() => {}
                    () = tokio::time::sleep(deadline - now) => {
                        timed_out = true;
                        break;
                    }
                    () = sig.cancelled() => {
                        timed_out = true;
                        break;
                    }
                }
            }
            if !timed_out && settle_ms > 0 && !proto.load(std::sync::atomic::Ordering::SeqCst) && !sig.is_cancelled() {
                let settle_end = tokio::time::Instant::now() + Duration::from_millis(settle_ms);
                loop {
                    let now = tokio::time::Instant::now();
                    if now >= settle_end {
                        break;
                    }
                    tokio::select! {
                        () = notify.notified() => {}
                        () = tokio::time::sleep(settle_end - now) => break,
                        () = sig.cancelled() => break,
                    }
                }
            }
            let finished = phase_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            (finished, timed_out)
        }
    };

    let root_uri = Url::from_file_path(&real_root).map(|u| u.to_string()).unwrap_or_default();
    let rem = total_deadline.saturating_duration_since(tokio::time::Instant::now());
    let init_ok = await_rpc(
        1,
        aiden_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": null,
                "rootUri": root_uri,
                "workspaceFolders": [{ "uri": root_uri, "name": "workspace" }],
                "capabilities": {
                    "textDocument": {
                        "synchronization": { "didSave": false, "willSave": false },
                        "publishDiagnostics": { "relatedInformation": false }
                    }
                }
            }
        }),
        rem,
    )
    .await;

    if init_ok && !protocol_failed.load(std::sync::atomic::Ordering::SeqCst) && !parent_sig.is_cancelled() {
        let _ = send_msg(&stdin_tx, &aiden_json::json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));

        // Phase 1: Baseline pass.
        let baseline_files: Vec<&SessionFile> = session_files.iter().filter(|f| f.baseline_content.is_some()).collect();
        let mut baseline_verified = HashSet::new();
        if !baseline_files.is_empty() {
            let mut expected = HashMap::new();
            {
                let mut opened = opened_uris.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                for f in &baseline_files {
                    opened.insert(f.uri.clone());
                    expected.insert(f.uri.clone(), 1);
                }
            }
            let phase_rem = total_deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .min(Duration::from_millis(((timeout_ms as f64) * 0.45).max(100.0) as u64));
            let phase_fut = collect_phase(expected, phase_rem);
            for f in &baseline_files {
                let _ = send_msg(
                    &stdin_tx,
                    &aiden_json::json!({
                        "jsonrpc": "2.0",
                        "method": "textDocument/didOpen",
                        "params": {
                            "textDocument": {
                                "uri": f.uri,
                                "languageId": f.language_id,
                                "version": 1,
                                "text": f.baseline_content.as_deref().unwrap_or("")
                            }
                        }
                    }),
                );
            }
            let (phase_opt, timed_out) = phase_fut.await;
            if timed_out {
                truncated = true;
            }
            if let Some(phase) = phase_opt {
                for uri in phase.reported_uris {
                    baseline_verified.insert(uri.clone());
                    if let (Some(rel), Some(diags)) = (uri_to_rel.get(&uri), phase.diagnostics_by_uri.get(&uri)) {
                        ledger.record_baseline(rel, diags);
                    }
                }
            }
        }

        // Phase 2: Post-edit pass.
        let rem_post = total_deadline.saturating_duration_since(tokio::time::Instant::now());
        if !protocol_failed.load(std::sync::atomic::Ordering::SeqCst)
            && !parent_sig.is_cancelled()
            && !rem_post.is_zero()
        {
            let post_files: Vec<&SessionFile> = session_files
                .iter()
                .filter(|f| f.baseline_content.is_none() || baseline_verified.contains(&f.uri))
                .collect();
            if !post_files.is_empty() {
                let mut expected = HashMap::new();
                {
                    let mut opened = opened_uris.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    for f in &post_files {
                        opened.insert(f.uri.clone());
                        expected.insert(f.uri.clone(), if f.baseline_content.is_some() { 2 } else { 1 });
                    }
                }
                let phase_fut = collect_phase(expected, rem_post);
                for f in &post_files {
                    if f.baseline_content.is_some() {
                        let _ = send_msg(
                            &stdin_tx,
                            &aiden_json::json!({
                                "jsonrpc": "2.0",
                                "method": "textDocument/didChange",
                                "params": {
                                    "textDocument": { "uri": f.uri, "version": 2 },
                                    "contentChanges": [{ "text": f.post_edit_content }]
                                }
                            }),
                        );
                    } else {
                        let _ = send_msg(
                            &stdin_tx,
                            &aiden_json::json!({
                                "jsonrpc": "2.0",
                                "method": "textDocument/didOpen",
                                "params": {
                                    "textDocument": {
                                        "uri": f.uri,
                                        "languageId": f.language_id,
                                        "version": 1,
                                        "text": f.post_edit_content
                                    }
                                }
                            }),
                        );
                    }
                }
                let (phase_opt, timed_out) = phase_fut.await;
                if timed_out {
                    truncated = true;
                }
                if let Some(phase) = phase_opt {
                    for (uri, diags) in phase.diagnostics_by_uri {
                        if let Some(rel) = uri_to_rel.get(&uri) {
                            ledger.record_post_edit(rel, &diags);
                        }
                    }
                }
            }
        }

        // Graceful shutdown.
        if !protocol_failed.load(std::sync::atomic::Ordering::SeqCst) && !parent_sig.is_cancelled() {
            let _ = await_rpc(
                2,
                aiden_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "shutdown", "params": null }),
                Duration::from_millis(LSP_SHUTDOWN_RPC_GRACE_MS),
            )
            .await;
            let _ = send_msg(&stdin_tx, &aiden_json::json!({ "jsonrpc": "2.0", "method": "exit", "params": null }));
        }
    } else {
        truncated = true;
    }

    drop(stdin_tx);
    let exited_gracefully = tokio::time::timeout(Duration::from_millis(LSP_EXIT_GRACE_MS), child.wait()).await.is_ok();
    if !exited_gracefully {
        signal_process_group(child_pid, rustix::process::Signal::TERM);
        let exited_term = tokio::time::timeout(Duration::from_millis(LSP_SIGTERM_GRACE_MS), child.wait()).await.is_ok();
        if !exited_term {
            signal_process_group(child_pid, rustix::process::Signal::KILL);
            child.kill().await.ok();
            tokio::time::timeout(Duration::from_millis(LSP_SIGKILL_GRACE_MS), child.wait()).await.ok();
        }
    }
    stdin_task.abort();
    stdout_task.abort();
    stderr_task.abort();

    if protocol_failed.load(std::sync::atomic::Ordering::SeqCst) || parent_sig.is_cancelled() {
        truncated = true;
    }

    WorkspaceLspPrepassResult {
        available: true,
        findings: ledger.findings(),
        blockers: ledger.blockers(),
        concerns: ledger.concerns(),
        blocker_lines: ledger.blocker_lines(),
        truncated,
    }
}
