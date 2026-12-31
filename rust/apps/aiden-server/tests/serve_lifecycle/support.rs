//! Shared sandbox, real-daemon subprocess launcher, TLS probe, and fake-control-socket helpers
//! for `tests/serve_lifecycle`.

use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_mcp::rpc::Transport as _;
use aiden_mcp::transport::{McpStdioTransportOptions, StdioTransport};
use aiden_server::serve_lifetime::{atomic_json, daemon_socket, pid_alive, record_serve_mcp_groups};
use serde_json::Value;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixListener;
use tokio::time::{Instant, sleep};

static NEXT_PORT_OFFSET: AtomicU32 = AtomicU32::new(0);

/// Allocates a small block of even candidate ports below the ephemeral range so parallel tests
/// never collide on port 49320.
pub fn alloc_port_candidates() -> Vec<u32> {
    let base = 24_000 + (std::process::id() % 300) * 40;
    let step = NEXT_PORT_OFFSET.fetch_add(1, Ordering::SeqCst);
    let start = base + (step * 10) % 12_000;
    let even_start = if start.is_multiple_of(2) { start } else { start + 1 };
    (0..4).map(|i| even_start + i * 2).collect()
}

/// Isolated test sandbox with `home/`, `agent/` (0700), and a CLI wrapper script that re-execs
/// this test binary in daemon/CLI mode.
pub struct Sandbox {
    pub _root: TempDir,
    pub root_path: PathBuf,
    pub agent_dir: PathBuf,
    pub socket: PathBuf,
    pub lock: PathBuf,
    pub wrapper: PathBuf,
    pub env: EnvSnapshot,
    stop_on_drop: bool,
}

impl Sandbox {
    pub fn new(prefix: &str) -> Self {
        let root = tempfile::Builder::new().prefix(prefix).tempdir().expect("create sandbox tempdir");
        let root_path = root.path().to_path_buf();
        let home = root_path.join("home");
        let agent_dir = root_path.join("agent");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&agent_dir).unwrap();
        fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let wrapper = write_cli_wrapper(&root_path.join("aiden-test-cli"));
        let ports = alloc_port_candidates();
        let ports_csv = ports.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let base_env = EnvSnapshot::capture_all();
        let mut pairs: Vec<(String, String)> = base_env
            .iter()
            .filter(|(k, _)| {
                !matches!(
                    *k,
                    "HOME"
                        | "AIDEN_CODING_AGENT_DIR"
                        | "PI_OFFLINE"
                        | "AIDEN_SERVE_TEST_PORTS"
                        | "AIDEN_SERVE_DETACHED"
                )
            })
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        pairs.push(("HOME".to_owned(), home.to_string_lossy().into_owned()));
        pairs.push(("AIDEN_CODING_AGENT_DIR".to_owned(), agent_dir.to_string_lossy().into_owned()));
        pairs.push(("PI_OFFLINE".to_owned(), "1".to_owned()));
        pairs.push(("AIDEN_SERVE_TEST_PORTS".to_owned(), ports_csv));
        let env = EnvSnapshot::from_pairs(pairs);
        let socket = daemon_socket(&agent_dir);
        let lock = agent_dir.join("serve.lock");
        Self { _root: root, root_path, agent_dir, socket, lock, wrapper, env, stop_on_drop: false }
    }

    /// The same with these variables of the person.
    pub fn with_env(mut self, theirs: &[(&str, &str)]) -> Self {
        let own = self.env.iter().chain(theirs.iter().copied());
        self.env = EnvSnapshot::from_pairs(own.map(|(name, value)| (name.to_owned(), value.to_owned())));
        self
    }

    pub fn stop_server_on_drop(&mut self) {
        self.stop_on_drop = true;
    }

    /// Runs a short-lived CLI subcommand synchronously via the wrapper script.
    pub fn run_cli(&self, args: &[&str], cwd: Option<&Path>) -> Output {
        let mut cmd = Command::new(&self.wrapper);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).env_clear();
        for (k, v) in self.env.iter() {
            cmd.env(k, v);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        cmd.spawn_locked().and_then(Child::wait_with_output).expect("run CLI wrapper")
    }

    /// Spawns a long-running foreground server (`serve ...`) and waits until `ready` appears in
    /// its captured stderr/stdout.
    pub async fn start_foreground(&self, args: &[&str], cwd: Option<&Path>, ready_needle: &str) -> ForegroundServer {
        let mut cmd = Command::new(&self.wrapper);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).env_clear();
        for (k, v) in self.env.iter() {
            cmd.env(k, v);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let mut child = cmd.spawn_locked().expect("spawn foreground server");
        let stdout_buf = Arc::new(Mutex::new(String::new()));
        let stderr_buf = Arc::new(Mutex::new(String::new()));
        if let Some(mut out) = child.stdout.take() {
            let buf = Arc::clone(&stdout_buf);
            std::thread::spawn(move || {
                let mut tmp = [0u8; 4096];
                while let Ok(n) = out.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    buf.lock().unwrap_or_else(PoisonError::into_inner).push_str(&String::from_utf8_lossy(&tmp[..n]));
                }
            });
        }
        if let Some(mut err) = child.stderr.take() {
            let buf = Arc::clone(&stderr_buf);
            std::thread::spawn(move || {
                let mut tmp = [0u8; 4096];
                while let Ok(n) = err.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    buf.lock().unwrap_or_else(PoisonError::into_inner).push_str(&String::from_utf8_lossy(&tmp[..n]));
                }
            });
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let combined = format!(
                "{}{}",
                stdout_buf.lock().unwrap_or_else(PoisonError::into_inner),
                stderr_buf.lock().unwrap_or_else(PoisonError::into_inner)
            );
            if combined.contains(ready_needle) {
                break;
            }
            if let Ok(Some(status)) = child.try_wait() {
                panic!("serve exited early ({status}):\n{combined}");
            }
            assert!(Instant::now() < deadline, "serve did not become ready ({ready_needle}):\n{combined}");
            sleep(Duration::from_millis(25)).await;
        }
        ForegroundServer { child, stdout_buf, stderr_buf }
    }

    /// Spawns a foreground server inside a real POSIX PTY (via `python3`'s `pty.openpty` +
    /// `TIOCSWINSZ`) so `std::io::stdout().is_terminal()` is genuinely `true` in the subprocess.
    pub async fn start_foreground_in_pty(
        &self,
        args: &[&str],
        columns: u16,
        extra_env: &[(&str, &str)],
        ready_needle: &str,
    ) -> ForegroundServer {
        let py_script = r#"
import fcntl, os, pty, select, signal, struct, subprocess, sys, termios

cols = int(sys.argv[1])
cmd = sys.argv[2:]
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, cols, 0, 0))
proc = subprocess.Popen(cmd, stdin=slave, stdout=slave, stderr=slave, close_fds=True)
os.close(slave)

def forward(signum, _frame):
    try:
        proc.send_signal(signum)
    except ProcessLookupError:
        pass

signal.signal(signal.SIGTERM, forward)
signal.signal(signal.SIGINT, forward)

while True:
    try:
        r, _, _ = select.select([master], [], [], 0.05)
    except InterruptedError:
        continue
    if master in r:
        try:
            chunk = os.read(master, 4096)
            if not chunk:
                break
            os.write(1, chunk)
        except OSError:
            break
    if proc.poll() is not None:
        while True:
            try:
                r, _, _ = select.select([master], [], [], 0.02)
                if master not in r:
                    break
                chunk = os.read(master, 4096)
                if not chunk:
                    break
                os.write(1, chunk)
            except OSError:
                break
        break

os.close(master)
sys.exit(proc.wait())
"#;
        let mut cmd = Command::new("python3");
        cmd.arg("-u")
            .arg("-c")
            .arg(py_script)
            .arg(columns.to_string())
            .arg(&self.wrapper)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear();
        for (k, v) in self.env.iter() {
            cmd.env(k, v);
        }
        cmd.env("COLUMNS", columns.to_string());
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn_locked().expect("spawn PTY foreground server");
        let stdout_buf = Arc::new(Mutex::new(String::new()));
        let stderr_buf = Arc::new(Mutex::new(String::new()));
        if let Some(mut out) = child.stdout.take() {
            let buf = Arc::clone(&stdout_buf);
            std::thread::spawn(move || {
                let mut tmp = [0u8; 4096];
                while let Ok(n) = out.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    buf.lock().unwrap_or_else(PoisonError::into_inner).push_str(&String::from_utf8_lossy(&tmp[..n]));
                }
            });
        }
        if let Some(mut err) = child.stderr.take() {
            let buf = Arc::clone(&stderr_buf);
            std::thread::spawn(move || {
                let mut tmp = [0u8; 4096];
                while let Ok(n) = err.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    buf.lock().unwrap_or_else(PoisonError::into_inner).push_str(&String::from_utf8_lossy(&tmp[..n]));
                }
            });
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let combined = format!(
                "{}{}",
                stdout_buf.lock().unwrap_or_else(PoisonError::into_inner),
                stderr_buf.lock().unwrap_or_else(PoisonError::into_inner)
            );
            if combined.contains(ready_needle) {
                break;
            }
            if let Ok(Some(status)) = child.try_wait() {
                panic!("PTY serve exited early ({status}):\n{combined}");
            }
            assert!(Instant::now() < deadline, "PTY serve did not become ready ({ready_needle}):\n{combined}");
            sleep(Duration::from_millis(25)).await;
        }
        ForegroundServer { child, stdout_buf, stderr_buf }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if self.stop_on_drop && self.lock.exists() {
            drop(self.run_cli(&["serve", "stop"], None));
        }
    }
}

/// Handle to a live foreground child server process (SIGKILLed on drop if still running).
pub struct ForegroundServer {
    pub child: Child,
    stdout_buf: Arc<Mutex<String>>,
    stderr_buf: Arc<Mutex<String>>,
}

impl ForegroundServer {
    pub fn stdout(&self) -> String {
        self.stdout_buf.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn stderr(&self) -> String {
        self.stderr_buf.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn send_sigterm(&self) {
        if let Some(pid) = rustix::process::Pid::from_raw(i32::try_from(self.child.id()).unwrap()) {
            rustix::process::kill_process(pid, rustix::process::Signal::TERM).ok();
        }
    }

    pub async fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait child") {
                return status;
            }
            assert!(Instant::now() < deadline, "child did not exit after SIGTERM:\n{}", self.stderr());
            sleep(Duration::from_millis(25)).await;
        }
    }
}

impl Drop for ForegroundServer {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            drop(self.child.kill());
            drop(self.child.wait());
        }
    }
}

/// Writes an executable POSIX shell wrapper that `exec`s the REAL built `aiden-server` binary
/// (`CARGO_BIN_EXE_aiden-server`), forwarding `--port <first_port>` when `AIDEN_SERVE_TEST_PORTS`
/// is set for `serve` start invocations so parallel lifecycle tests bind isolated ports.
/// They run with `--no-bonjour`: a test's server is never announced to the network.
pub fn write_cli_wrapper(path: &Path) -> PathBuf {
    let exe = Path::new(env!("CARGO_BIN_EXE_aiden-server"));
    let exe_str = exe.to_string_lossy().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"serve\" ] && [ \"$2\" != \"stop\" ] && [ \"$2\" != \"status\" ] && [ \"$2\" != \"logs\" ] && [ -n \"$AIDEN_SERVE_TEST_PORTS\" ]; then\n  PORT=\"${{AIDEN_SERVE_TEST_PORTS%%,*}}\"\n  shift\n  exec '{exe_str}' serve --port \"$PORT\" --no-bonjour \"$@\"\nfi\nexec '{exe_str}' \"$@\"\n"
    );
    fs::write(path, script).expect("write CLI wrapper");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod CLI wrapper");
    path.to_path_buf()
}

/// Parses stdout of a successful CLI invocation as JSON.
pub fn parse_cli_json(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "CLI failed ({}): stderr={stderr} stdout={stdout}", output.status);
    let trimmed = stdout.trim_start();
    let payload = trimmed.strip_prefix("running 1 test").unwrap_or(trimmed).trim();
    serde_json::from_str(payload).unwrap_or_else(|e| panic!("invalid JSON ({e}): {stdout}"))
}

/// Sends raw byte chunks over a Unix socket and returns everything the peer wrote before close.
pub fn raw_socket_exchange(socket_path: &Path, writes: &[&[u8]]) -> String {
    let mut stream = StdUnixStream::connect(socket_path).expect("connect control socket");
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    for chunk in writes {
        if let Err(err) = stream.write_all(chunk) {
            if matches!(err.kind(), std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset) {
                break;
            }
            panic!("write raw chunk: {err}");
        }
    }
    let mut reply = Vec::new();
    drop(stream.read_to_end(&mut reply));
    String::from_utf8_lossy(&reply).into_owned()
}

/// Performs an HTTPS request to the local Remote listener trusting `<agentDir>/remote-tls/ca-certificate.pem`
/// and returns `(http_status_code, response_body)`.
pub async fn remote_https_request(
    agent_dir: &Path,
    port: u16,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&str>,
) -> (u16, String) {
    let ca_pem = fs::read(agent_dir.join("remote-tls").join("ca-certificate.pem")).expect("read ca-certificate.pem");
    let mut certs = rustls::RootCertStore::empty();
    let mut cursor = std::io::Cursor::new(ca_pem);
    for cert in rustls_pemfile_certs(&mut cursor) {
        certs.add(cert).expect("add CA cert");
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(aiden_remote_tls::ring_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(certs)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.expect("TCP connect to Remote");
    let server_name = rustls::pki_types::ServerName::try_from("localhost".to_owned()).unwrap();
    let mut tls = connector.connect(server_name, tcp).await.expect("TLS handshake");
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAiden-Protocol-Version: 1\r\nConnection: close\r\n"
    );
    if let Some(tok) = bearer {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if let Some(payload) = body {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n\r\n{payload}", payload.len()));
    } else {
        req.push_str("\r\n");
    }
    tokio::io::AsyncWriteExt::write_all(&mut tls, req.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut tls, &mut response).await.unwrap();
    let text = String::from_utf8_lossy(&response).into_owned();
    let (head, resp_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("unexpected HTTP response: {text}"));
    (status, resp_body.to_owned())
}

/// Performs an unauthenticated HTTPS GET `/api/aiden/v1/workspaces` trusting `<agentDir>/remote-tls/ca-certificate.pem`
/// and returns the HTTP status code.
pub async fn unauthenticated_remote_request(agent_dir: &Path, port: u16) -> u16 {
    remote_https_request(agent_dir, port, "GET", "/api/aiden/v1/workspaces", None, None).await.0
}

pub fn rustls_pemfile_certs(reader: &mut std::io::Cursor<Vec<u8>>) -> Vec<rustls::pki_types::CertificateDer<'static>> {
    use base64::Engine as _;
    let text = String::from_utf8_lossy(reader.get_ref());
    let mut out = Vec::new();
    let mut in_cert = false;
    let mut b64 = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "-----BEGIN CERTIFICATE-----" {
            in_cert = true;
            b64.clear();
        } else if trimmed == "-----END CERTIFICATE-----" && in_cert {
            in_cert = false;
            let der = base64::engine::general_purpose::STANDARD.decode(&b64).expect("decode cert PEM");
            out.push(rustls::pki_types::CertificateDer::from(der));
        } else if in_cert {
            b64.push_str(trimmed);
        }
    }
    out
}

/// A fake Unix control socket server that records incoming commands and responds with `answer`.
pub struct FakeControlDaemon {
    pub _dir: TempDir,
    pub agent_dir: PathBuf,
    pub asked: Arc<Mutex<Vec<String>>>,
    cancel: tokio_util::sync::CancellationToken,
}

impl FakeControlDaemon {
    pub async fn start<F>(answer: F) -> Self
    where
        F: Fn(&str, &[String]) -> Result<Value, String> + Send + Sync + 'static,
    {
        let dir = tempfile::Builder::new().prefix("aiden-serve-fake-").tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        fs::create_dir_all(&agent_dir).unwrap();
        fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let socket_path = daemon_socket(&agent_dir);
        let listener = UnixListener::bind(&socket_path).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let cancel = tokio_util::sync::CancellationToken::new();
        let loop_cancel = cancel.clone();
        let loop_asked = Arc::clone(&asked);
        let answer = Arc::new(answer);
        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    () = loop_cancel.cancelled() => break,
                    res = listener.accept() => res,
                };
                let Ok((stream, _)) = accepted else { break };
                let asked = Arc::clone(&loop_asked);
                let answer = Arc::clone(&answer);
                tokio::spawn(async move {
                    let (read_half, mut write_half) = stream.into_split();
                    let mut reader = BufReader::new(read_half);
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let req: Value = serde_json::from_str(line.trim()).unwrap();
                    let command = req["command"].as_str().unwrap().to_owned();
                    let args: Vec<String> =
                        req["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect();
                    let mut joined = vec![command.clone()];
                    joined.extend(args.clone());
                    asked.lock().unwrap_or_else(PoisonError::into_inner).push(joined.join(" "));
                    let reply = match answer(&command, &args) {
                        Ok(result) => serde_json::json!({ "result": result }),
                        Err(error) => serde_json::json!({ "error": error }),
                    };
                    drop(write_half.write_all(format!("{reply}\n").as_bytes()).await);
                    drop(write_half.shutdown().await);
                });
            }
        });
        Self { _dir: dir, agent_dir, asked, cancel }
    }

    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Drop for FakeControlDaemon {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Checks whether `pid` is running and not a zombie (`Z`).
pub fn is_process_running(pid: i32) -> bool {
    if !pid_alive(pid) {
        return false;
    }
    let mut ps = Command::new("ps");
    ps.args(["-o", "stat=", "-p", &pid.to_string()]).stdout(Stdio::piped()).stderr(Stdio::null());
    let Ok(out) = ps.spawn_locked().and_then(Child::wait_with_output) else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

/// Runs the subprocess harness modes when `AIDEN_SERVE_DAEMON_MODE` is present.
pub fn maybe_run_daemon_harness() {
    let env = EnvSnapshot::capture_all();
    let Some(mode) = env.get("AIDEN_SERVE_DAEMON_MODE") else {
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("build tokio runtime");
    match mode {
        "stuck-orphan-mcp" => {
            let agent_dir = PathBuf::from(env.get("AIDEN_CODING_AGENT_DIR").expect("AIDEN_CODING_AGENT_DIR"));
            let wrapper = PathBuf::from(env.get("AIDEN_TEST_MCP_WRAPPER").expect("AIDEN_TEST_MCP_WRAPPER"));
            let grandchild_file =
                PathBuf::from(env.get("AIDEN_TEST_GRANDCHILD_FILE").expect("AIDEN_TEST_GRANDCHILD_FILE"));
            let pids_file = PathBuf::from(env.get("AIDEN_TEST_PIDS_FILE").expect("AIDEN_TEST_PIDS_FILE"));
            rt.block_on(async move {
                // Ignore SIGTERM like a stuck daemon.
                let mut sigterm =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
                tokio::spawn(async move { while sigterm.recv().await.is_some() {} });
                let _watch = record_serve_mcp_groups(&agent_dir);
                let opts = McpStdioTransportOptions {
                    command: "/bin/sh".to_owned(),
                    args: vec![wrapper.to_string_lossy().into_owned()],
                    env: std::collections::BTreeMap::new(),
                    environment: env.clone(),
                    cwd: None,
                    max_buffer_size: None,
                    close_grace_ms: None,
                    group_still_runs: None,
                    custom_group_probe: false,
                    on_stderr_record: None,
                };
                let transport = StdioTransport::new(opts);
                transport.start().await.expect("start MCP stdio transport");
                let group = transport.pid().expect("transport pid");
                let deadline = Instant::now() + Duration::from_secs(10);
                while !grandchild_file.exists() && Instant::now() < deadline {
                    sleep(Duration::from_millis(25)).await;
                }
                let info: Value = serde_json::from_str(&fs::read_to_string(&grandchild_file).unwrap()).unwrap();
                let mut obj = info.as_object().cloned().unwrap();
                obj.insert("group".to_owned(), Value::from(group));
                atomic_json(&pids_file, &Value::Object(obj)).unwrap();
                std::future::pending::<()>().await;
            });
            std::process::exit(0);
        }
        "stuck-daemon" => {
            let ready_file = PathBuf::from(env.get("AIDEN_TEST_READY_FILE").expect("AIDEN_TEST_READY_FILE"));
            rt.block_on(async move {
                let mut sigterm =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
                tokio::spawn(async move { while sigterm.recv().await.is_some() {} });
                atomic_json(&ready_file, &serde_json::json!({ "ready": true })).unwrap();
                std::future::pending::<()>().await;
            });
            std::process::exit(0);
        }
        other => {
            eprintln!("Unknown AIDEN_SERVE_DAEMON_MODE: {other}");
            std::process::exit(2);
        }
    }
}
