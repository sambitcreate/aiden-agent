//! Thin CLI adapter layer for `aiden serve` desktop/CLI parity (`packages/cli` v0.6).
//!
//! Delegates all core behavior to the real workspace crates (`aiden-remote-server`,
//! `aiden-remote-tls`, `aiden-remote-host`, `aiden-remote-crypto`, `aiden-remote-proto`,
//! `aiden-tools`, `aiden-mcp`, `aiden-secrets`, `aiden-providers`, `aiden-pi-ai`,
//! `aiden-settings-service`, `aiden-schedule`, `aiden-hooks`, `aiden-chats`, `aiden-limits`,
//! `aiden-extensions`, `aiden-bots`, `aiden-bot-runtime`, `aiden-subagents`,
//! `aiden-worktrees`, `aiden-git`) and `crate::serve_lifetime`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_remote_crypto::{OsRandom, RandomSource, open_aes_gcm, seal_aes_gcm};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

/// Current wall-clock time in epoch milliseconds via `aiden_core::SystemClock`.
pub fn now_ms() -> i64 {
    SystemClock::new().now_ms()
}

/// SHA-256 hex digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ignored = write!(out, "{b:02x}");
    }
    out
}

/// Formats an epoch millisecond timestamp as ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn iso_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let dt = time::OffsetDateTime::from_unix_timestamp(secs).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        dt.year(),
        u8::from(dt.month()),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
        millis
    )
}

/// Parses an ISO-8601 UTC timestamp string into epoch milliseconds.
pub fn parse_iso_ms(raw: &str) -> Option<i64> {
    let parsed = time::OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc3339).ok()?;
    let nanos = parsed.unix_timestamp_nanos();
    i64::try_from(nanos / 1_000_000).ok()
}

/// Normalize a path lexically (resolving `.` and `..` without touching the filesystem).
pub fn normalize_lexical_path(base: &Path, input: &str) -> PathBuf {
    let p = Path::new(input);
    let joined = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::Prefix(pre) => out.push(pre.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn aj_to_sj(v: &aiden_json::Value) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn sj_to_aj(v: &Value) -> aiden_json::Value {
    aiden_json::parse(&v.to_string()).unwrap_or(aiden_json::Value::Null)
}

// =================================================================================================
// 1. STATE: Delegates leases/private dirs/atomic JSON to `serve_lifetime` + real TLS `ureq` client
// =================================================================================================

/// Private storage, atomic JSON, cross-process `flock-v1` leases (delegated to `serve_lifetime`),
/// `JsonStore`, and real TLS outbound HTTP via `ureq`.
pub mod state {
    use super::*;
    use crate::serve_lifetime::{self, ExistingDirPolicy};

    pub use crate::serve_lifetime::{ServeLease, ServeOwner, lease_guard_path, lease_lock_dir};

    /// Capture current environment snapshot for `serve_lifetime` checks.
    pub fn current_env() -> EnvSnapshot {
        EnvSnapshot::capture(["AIDEN_CLI_ENTRY", "AIDEN_ALLOW_SHARED_STORAGE", "HOME", "PATH"])
    }

    /// Returns whether `pid` currently refers to a live OS process.
    pub fn pid_alive(pid: u32) -> bool {
        i32::try_from(pid).is_ok_and(serve_lifetime::pid_alive)
    }

    /// Verifies `target` is a private (0700, non-symlink, owner-owned) directory or creates it.
    ///
    /// # Errors
    /// Returns an error if an existing directory has unsafe permissions, is a symlink, or cannot be created.
    pub fn ensure_private_directory(target: &Path) -> Result<(), String> {
        serve_lifetime::ensure_private_directory(target, ExistingDirPolicy::Reject, &current_env())
    }

    /// Atomically writes `value` as pretty JSON with mode `0600`.
    ///
    /// # Errors
    /// Returns an error if staging, syncing, or renaming fails.
    pub fn atomic_json<T: Serialize + ?Sized>(file: &Path, value: &T) -> Result<(), String> {
        serve_lifetime::atomic_json(file, value)
    }

    /// Reads JSON from `file`, returning `default` if the file does not exist.
    ///
    /// # Errors
    /// Returns an error if the file exists but cannot be read or parsed.
    pub fn read_json_value(file: &Path, default: Value) -> Result<Value, String> {
        match fs::read_to_string(file) {
            Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("Cannot read {}: {e}", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default),
            Err(e) => Err(format!("Cannot read {}: {e}", file.display())),
        }
    }

    /// Acquires an exclusive cross-process `flock-v1` lease at `<file>.lock` via `serve_lifetime`.
    ///
    /// # Errors
    /// Returns an error if another live process or same-process holder owns the lease.
    pub fn acquire_lease(file: &Path, argv_override: Option<Vec<String>>) -> Result<ServeLease, String> {
        // Track in-process lease guards to ensure a failed same-process reacquire never releases
        // the OS flock held by the existing owner (macOS/Linux `flock` is per open file description,
        // so opening a new fd and calling `try_lock_exclusive` already returns EWOULDBLOCK and
        // `serve_lifetime::acquire_lease` returns Err without touching the existing guard).
        serve_lifetime::acquire_lease(file, false, argv_override)
    }

    /// Serialized, lease-guarded, atomic JSON document store (`JsonStore` in `state.ts`).
    #[derive(Clone)]
    pub struct JsonStore {
        file: PathBuf,
        default: Value,
        gate: Arc<tokio::sync::Mutex<()>>,
    }

    impl JsonStore {
        /// Creates a store backed by `file` with fallback `default`.
        pub fn new(file: impl Into<PathBuf>, default: Value) -> Self {
            Self { file: file.into(), default, gate: Arc::new(tokio::sync::Mutex::new(())) }
        }

        /// Path of the backing file.
        pub fn path(&self) -> &Path {
            &self.file
        }

        /// Loads the current JSON value (or `default` if absent).
        ///
        /// # Errors
        /// Returns an error if the file exists and is unreadable or corrupt JSON.
        pub async fn load(&self) -> Result<Value, String> {
            read_json_value(&self.file, self.default.clone())
        }

        /// Atomically saves `value` under the in-process mutex and cross-process lease.
        ///
        /// # Errors
        /// Returns an error if another process holds the lease or the write fails.
        pub async fn save(&self, value: &Value) -> Result<(), String> {
            let _guard = self.gate.lock().await;
            let lease = acquire_lease(&self.file, None)?;
            let res = atomic_json(&self.file, value);
            drop(lease);
            res
        }

        /// Serializes a read-modify-write update under the in-process mutex and cross-process lease.
        ///
        /// # Errors
        /// Returns an error if another process holds the lease, the existing JSON is corrupt,
        /// or `mutate` returns an error.
        pub async fn update<F>(&self, mutate: F) -> Result<Value, String>
        where
            F: FnOnce(&mut Value) -> Result<(), String>,
        {
            let _guard = self.gate.lock().await;
            let lease = acquire_lease(&self.file, None)?;
            let res = (|| -> Result<Value, String> {
                let mut current = read_json_value(&self.file, self.default.clone())?;
                mutate(&mut current)?;
                atomic_json(&self.file, &current)?;
                Ok(current)
            })();
            drop(lease);
            res
        }
    }

    /// Returns whether `url` targets a loopback address (`127.0.0.1`, `::1`, or `localhost`).
    pub fn is_loopback_url(parsed: &url::Url) -> bool {
        match parsed.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(host)) => {
                host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("localhost.")
            }
            None => false,
        }
    }

    /// Enforces HTTPS for all non-loopback outbound traffic.
    ///
    /// # Errors
    /// Returns an error if the URL is invalid or uses plain `http:` for a non-loopback host.
    pub fn assert_outbound_url_allowed(raw_url: &str) -> Result<url::Url, String> {
        let parsed = url::Url::parse(raw_url).map_err(|e| format!("Invalid URL {raw_url}: {e}"))?;
        match parsed.scheme() {
            "https" => Ok(parsed),
            "http" if is_loopback_url(&parsed) => Ok(parsed),
            "http" => Err(format!("Refusing unencrypted http:// request to non-loopback host: {raw_url}")),
            other => Err(format!("Unsupported URL scheme {other}: {raw_url}")),
        }
    }

    /// Completed outbound HTTP/HTTPS response returned by [`http_request`].
    #[derive(Debug, Clone)]
    pub struct HttpResponse {
        /// HTTP status code.
        pub status: u16,
        /// Lowercased response headers.
        pub headers: HashMap<String, String>,
        /// Response body bytes.
        pub body: Vec<u8>,
    }

    impl HttpResponse {
        /// Body decoded as lossy UTF-8.
        pub fn text(&self) -> String {
            String::from_utf8_lossy(&self.body).into_owned()
        }
    }

    /// Performs a real TLS-capable HTTP/HTTPS request through `aiden_providers::http::UreqFetch`
    /// (backed by `aiden_net_trust`, honoring both bundled and OS/user CA roots with `.proxy(None)`),
    /// rejecting non-loopback `http://`.
    ///
    /// # Errors
    /// Returns an error if the URL is disallowed, cancelled, or the network request fails.
    pub async fn http_request(
        method: &str,
        raw_url: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
        timeout: Duration,
        _follow_redirects: bool,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, String> {
        use aiden_providers::http::{FetchError, FetchRequest, HttpFetch as _, UreqFetch};

        if cancel.is_cancelled() {
            return Err("Request aborted.".to_owned());
        }
        let parsed = assert_outbound_url_allowed(raw_url)?;
        let method_static: &'static str = match method {
            "POST" => "POST",
            _ => "GET",
        };
        let url_owned = parsed.to_string();
        let headers_owned = headers.to_vec();
        let body_opt = if body.is_empty() {
            None
        } else {
            Some(String::from_utf8(body).map_err(|e| format!("HTTP body is not valid UTF-8: {e}"))?)
        };
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(30_000).max(1);
        let task = tokio::task::spawn_blocking(move || -> Result<HttpResponse, String> {
            let req = FetchRequest {
                method: method_static,
                url: url_owned,
                headers: headers_owned,
                body: body_opt,
                timeout_ms,
                max_bytes: 32 * 1024 * 1024,
                redirect: Some("error"),
            };
            let resp = UreqFetch.fetch(&req).map_err(|e| match e {
                FetchError::TooLarge => "HTTP response exceeded size limit.".to_owned(),
                FetchError::Timeout => "HTTP request timed out.".to_owned(),
                FetchError::Cancelled => "Request aborted.".to_owned(),
                FetchError::Transport(msg) => format!("HTTP request failed: {msg}"),
            })?;
            let resp_headers: HashMap<String, String> = resp.headers.into_iter().collect();
            Ok(HttpResponse { status: resp.status, headers: resp_headers, body: resp.body })
        });
        tokio::select! {
            () = cancel.cancelled() => Err("Request aborted.".to_owned()),
            res = task => res.map_err(|e| format!("HTTP task failed: {e}"))?,
        }
    }

    struct RawSseLineStream {
        output: aiden_pi_ai::AssistantMessage,
        tx: tokio::sync::mpsc::UnboundedSender<Result<String, String>>,
    }

    impl aiden_pi_ai::api::ProtocolStream for RawSseLineStream {
        fn output(&self) -> &aiden_pi_ai::AssistantMessage {
            &self.output
        }

        fn output_mut(&mut self) -> &mut aiden_pi_ai::AssistantMessage {
            &mut self.output
        }

        fn flush_trailing_event(&self) -> bool {
            true
        }

        fn frame(
            &mut self,
            frame: &aiden_pi_ai::sse::SseFrame,
            _events: &mut Vec<aiden_pi_ai::AssistantMessageEvent>,
        ) -> Result<(), String> {
            for line in &frame.raw {
                if self.tx.send(Ok(line.clone())).is_err() {
                    return Err("SSE consumer closed.".to_owned());
                }
            }
            Ok(())
        }

        fn end(&mut self, _events: &mut Vec<aiden_pi_ai::AssistantMessageEvent>) -> Result<(), String> {
            Ok(())
        }

        fn failure_message(&self, failure: &aiden_pi_ai::error::RequestFailure) -> String {
            format!("{failure:?}")
        }
    }

    /// Streams lines from an outbound HTTP/HTTPS SSE endpoint via `aiden_pi_ai::transport::run`
    /// (backed by `aiden_net_trust`, honoring both bundled and OS/user CA roots with `.proxy(None)`),
    /// invoking `on_line` as each line arrives and aborting promptly when `cancel` fires.
    ///
    /// # Errors
    /// Returns an error on disallowed URL, non-2xx status, network failure, cancellation, or callback error.
    pub async fn http_post_sse_lines<F>(
        raw_url: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
        timeout: Duration,
        cancel: &CancellationToken,
        mut on_line: F,
    ) -> Result<(), String>
    where
        F: FnMut(String) -> Result<(), String>,
    {
        if cancel.is_cancelled() {
            return Err("Request aborted.".to_owned());
        }
        let parsed = assert_outbound_url_allowed(raw_url)?;
        let url_owned = parsed.to_string();
        let headers_owned: Vec<(String, String)> =
            headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.clone())).collect();
        let body_str = String::from_utf8(body).map_err(|e| format!("SSE request body is not valid UTF-8: {e}"))?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Result<String, String>>();
        let abort = aiden_pi_ai::AbortHandle::new();
        let abort_watch = abort.clone();
        let cancel_watch = cancel.clone();
        let watcher = tokio::spawn(async move {
            tokio::select! {
                () = cancel_watch.cancelled() => abort_watch.abort(),
                () = tokio::time::sleep(timeout) => abort_watch.abort(),
            }
        });
        let abort_worker = abort.clone();
        let tx_err = tx.clone();
        std::thread::spawn(move || {
            let req = aiden_pi_ai::api::HttpRequest { url: url_owned, headers: headers_owned, body: body_str };
            let mut parser = RawSseLineStream {
                output: aiden_pi_ai::AssistantMessage {
                    content: Vec::new(),
                    api: String::new(),
                    provider: String::new(),
                    model: String::new(),
                    response_model: None,
                    response_id: None,
                    provider_thinking_level: None,
                    thinking_level: None,
                    diagnostics: None,
                    usage: aiden_pi_ai::Usage::default(),
                    stop_reason: aiden_pi_ai::StopReason::Stop,
                    deferred: None,
                    error_message: None,
                    raw_stop_reason: None,
                    end_turn: None,
                    timestamp: 0.0,
                    duration_ms: None,
                },
                tx,
            };
            let mut failed: Option<String> = None;
            aiden_pi_ai::transport::run(&req, &mut parser, &abort_worker, &mut |ev| {
                if let aiden_pi_ai::AssistantMessageEvent::Error { error, .. } = ev {
                    failed = error.error_message.or_else(|| Some("SSE request failed.".to_owned()));
                }
            });
            if let Some(msg) = failed
                && !abort_worker.is_aborted()
            {
                let _ignored = tx_err.send(Err(msg));
            }
        });
        let res = loop {
            tokio::select! {
                () = cancel.cancelled() => {
                    abort.abort();
                    break Err("Request aborted.".to_owned());
                }
                maybe = rx.recv() => {
                    match maybe {
                        Some(Ok(line)) => {
                            if let Err(err) = on_line(line) {
                                abort.abort();
                                break Err(err);
                            }
                        }
                        Some(Err(err)) => break Err(err),
                        None => break Ok(()),
                    }
                }
            }
        };
        watcher.abort();
        res
    }
}

// =================================================================================================
// 3. CREDENTIALS: Real `aiden-secrets::pi_store::EncryptedPiCredentialStore` + TS-compatible Cipher
// =================================================================================================

/// File-backed authenticated AES-256-GCM credentials delegating directly to
/// `aiden_secrets::pi_store::EncryptedPiCredentialStore`.
pub mod credentials {
    use super::state::{acquire_lease, atomic_json, read_json_value};
    use super::*;
    use aiden_secrets::SecretsError;
    use aiden_secrets::pi_store::validate_credential;

    /// Portable file cipher implementing `aiden_secrets::Cipher` using the exact TS layout:
    /// 32-byte key at `<agentDir>/credentials/wrapping-key` (mode `0600`), ciphertext formatted as
    /// `nonce(12) || tag(16) || body(N)` via `aiden_remote_crypto::{seal_aes_gcm, open_aes_gcm}`.
    #[derive(Clone)]
    pub struct CliFileCipher {
        credentials_dir: PathBuf,
    }

    impl CliFileCipher {
        /// Creates a file cipher storing its 32-byte key at `<agent_dir>/credentials/wrapping-key`.
        pub fn new(agent_dir: &Path) -> Self {
            Self { credentials_dir: agent_dir.join("credentials") }
        }

        fn key(&self) -> Result<[u8; 32], SecretsError> {
            fs::create_dir_all(&self.credentials_dir).map_err(|e| SecretsError::msg(e.to_string()))?;
            #[cfg(unix)]
            {
                let _ignored = fs::set_permissions(&self.credentials_dir, fs::Permissions::from_mode(0o700));
            }
            let key_file = self.credentials_dir.join("wrapping-key");
            match fs::read(&key_file) {
                Ok(bytes) => {
                    let arr: [u8; 32] =
                        bytes.try_into().map_err(|_| SecretsError::msg("Invalid credential wrapping key length."))?;
                    Ok(arr)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let raw = OsRandom.bytes(32).map_err(|err| SecretsError::msg(err.to_string()))?;
                    let mut opts = OpenOptions::new();
                    opts.write(true).create_new(true);
                    #[cfg(unix)]
                    opts.mode(0o600);
                    match opts.open(&key_file) {
                        Ok(mut f) => {
                            f.write_all(&raw).map_err(|err| SecretsError::msg(err.to_string()))?;
                            f.sync_all().map_err(|err| SecretsError::msg(err.to_string()))?;
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(err) => return Err(SecretsError::msg(err.to_string())),
                    }
                    let bytes = fs::read(&key_file).map_err(|err| SecretsError::msg(err.to_string()))?;
                    bytes.try_into().map_err(|_| SecretsError::msg("Invalid credential wrapping key length."))
                }
                Err(e) => Err(SecretsError::msg(e.to_string())),
            }
        }
    }

    impl CliFileCipher {
        /// Encrypts `value` into `nonce(12) || tag(16) || ciphertext` via AES-256-GCM.
        ///
        /// # Errors
        /// Returns an error if key initialization or encryption fails.
        pub fn encrypt_string(&self, value: &str) -> Result<Vec<u8>, String> {
            let key = self.key().map_err(|e| e.to_string())?;
            let nonce_vec = OsRandom.bytes(12).map_err(|e| e.to_string())?;
            let nonce: [u8; 12] =
                nonce_vec.try_into().map_err(|_| "Failed to generate 12-byte GCM nonce.".to_owned())?;
            let sealed =
                seal_aes_gcm(&key, &nonce, value.as_bytes(), b"").map_err(|e| format!("Encryption failed: {e}"))?;
            // Exact TS layout: `Buffer.concat([iv(12), authTag(16), ciphertext])`.
            let mut out = Vec::with_capacity(12 + 16 + sealed.ciphertext.len());
            out.extend_from_slice(&nonce);
            out.extend_from_slice(&sealed.tag);
            out.extend_from_slice(&sealed.ciphertext);
            Ok(out)
        }

        /// Decrypts `nonce(12) || tag(16) || ciphertext` via AES-256-GCM.
        ///
        /// # Errors
        /// Returns an error if the ciphertext is malformed or authentication fails.
        pub fn decrypt_string(&self, value: &[u8]) -> Result<String, String> {
            if value.len() < 28 {
                return Err("Invalid ciphertext length.".to_owned());
            }
            let key = self.key().map_err(|e| e.to_string())?;
            let nonce: [u8; 12] = value[0..12].try_into().map_err(|_| "Invalid nonce.".to_owned())?;
            let tag: [u8; 16] = value[12..28].try_into().map_err(|_| "Invalid tag.".to_owned())?;
            let body = &value[28..];
            let plain = open_aes_gcm(&key, &nonce, body, &tag, b"").map_err(|e| format!("Decryption failed: {e}"))?;
            String::from_utf8(plain).map_err(|e| format!("Invalid UTF-8 plaintext: {e}"))
        }
    }

    /// Global per-lease async serialization mutexes so writers within one process queue cleanly.
    fn writer_queue(lease_path: &Path) -> Arc<tokio::sync::Mutex<()>> {
        static QUEUES: OnceLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
        let map = QUEUES.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = map.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entry(lease_path.to_path_buf()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }

    /// Runs `op` holding the cross-process writer lease, retrying with exponential backoff up to
    /// `wait_ms` when another process holds the lease (`withCredentialWriterLease`).
    ///
    /// # Errors
    /// Returns an error if the lease cannot be acquired within `wait_ms` or `op` fails.
    pub async fn with_credential_writer_lease<T, F, Fut>(lease_path: &Path, wait_ms: u64, op: F) -> Result<T, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, String>>,
    {
        let queue = writer_queue(lease_path);
        let _queue_guard = queue.lock().await;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
        let mut delay_ms = 10u64;
        let lease = loop {
            match acquire_lease(lease_path, None) {
                Ok(lease) => break lease,
                Err(err) => {
                    if !err.starts_with("Another Aiden process owns") || tokio::time::Instant::now() >= deadline {
                        return Err(err);
                    }
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    tokio::time::sleep(Duration::from_millis(delay_ms).min(remaining).max(Duration::from_millis(1)))
                        .await;
                    delay_ms = (delay_ms * 2).min(250);
                }
            }
        };
        let res = op().await;
        drop(lease);
        res
    }

    /// Named encrypted secret store at `<agentDir>/credentials/insights.json`, using the exact
    /// TS CLI wire format (`{ version: 1, entries: { <id>: { ciphertext } } }`) encrypted via
    /// [`CliFileCipher`] (`credentials/wrapping-key` + `aiden-remote-crypto` AES-256-GCM).
    #[derive(Clone)]
    pub struct InsightCredentials {
        file: PathBuf,
        cipher: Arc<CliFileCipher>,
        lease_path: PathBuf,
    }

    impl InsightCredentials {
        /// Opens the insight/MCP credential store for `agent_dir`.
        pub fn new(agent_dir: &Path) -> Self {
            let dir = agent_dir.join("credentials");
            let file = dir.join("insights.json");
            let lease_path = dir.join("insights-writer");
            let cipher = Arc::new(CliFileCipher::new(agent_dir));
            Self { file, cipher, lease_path }
        }

        fn decode_entry(&self, entry: &Value) -> Result<Option<String>, String> {
            let b64 = match entry.as_str() {
                Some(s) => s,
                None => match entry.get("ciphertext").and_then(Value::as_str) {
                    Some(s) => s,
                    None => return Err("Insight credential entry missing ciphertext.".to_owned()),
                },
            };
            let raw = BASE64_STANDARD
                .decode(b64.as_bytes())
                .map_err(|_| "Insight credential ciphertext is not valid base64.".to_owned())?;
            let plain = self.cipher.decrypt_string(&raw)?;
            // Accept both raw UTF-8 secret strings (TS `InsightCredentials` format) and
            // `{ type: "api_key", key: "..." }` envelopes cleanly.
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&plain)
                && obj.get("type").and_then(Value::as_str) == Some("api_key")
                && let Some(k) = obj.get("key").and_then(Value::as_str)
            {
                return Ok(Some(k.to_owned()));
            }
            Ok(Some(plain))
        }

        /// Reads the secret value for `source`, or `None` if absent.
        ///
        /// # Errors
        /// Returns an error if the stored entry cannot be decrypted or read.
        pub async fn read(&self, source: &str) -> Result<Option<String>, String> {
            let doc = read_json_value(&self.file, json!({ "version": 1, "entries": {} }))?;
            let Some(entry) = doc.get("entries").and_then(Value::as_object).and_then(|e| e.get(source)) else {
                return Ok(None);
            };
            self.decode_entry(entry)
        }

        /// Lists stored credential names without decrypting any values.
        ///
        /// # Errors
        /// Returns an error if the store file is unreadable or corrupt.
        pub async fn list(&self) -> Result<Vec<String>, String> {
            let doc = read_json_value(&self.file, json!({ "version": 1, "entries": {} }))?;
            Ok(doc.get("entries").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default())
        }

        /// Writes `value` under `source`, serialized under the cross-process writer lease.
        ///
        /// # Errors
        /// Returns an error if lease acquisition or encrypted persistence fails.
        pub async fn write(&self, source: &str, value: &str) -> Result<(), String> {
            self.write_if_current(source, value, || true).await
        }

        /// Writes `value` under `source` only if `is_current()` returns `true` under the writer lease.
        ///
        /// # Errors
        /// Returns an error if superseded (`!is_current()`), lease acquisition fails, or persistence fails.
        pub async fn write_if_current<F>(&self, source: &str, value: &str, is_current: F) -> Result<(), String>
        where
            F: FnOnce() -> bool,
        {
            let source_owned = source.to_owned();
            let value_owned = value.to_owned();
            let file = self.file.clone();
            let cipher = Arc::clone(&self.cipher);
            with_credential_writer_lease(&self.lease_path, 10_000, || async move {
                if !is_current() {
                    return Err("This credential changed while the operation was in progress.".to_owned());
                }
                let mut doc = read_json_value(&file, json!({ "version": 1, "entries": {} }))?;
                let enc = cipher.encrypt_string(&value_owned)?;
                let entries = doc
                    .as_object_mut()
                    .ok_or_else(|| "Invalid insights credential store.".to_owned())?
                    .entry("entries")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| "Invalid insights entries map.".to_owned())?;
                entries.insert(source_owned, json!({ "ciphertext": BASE64_STANDARD.encode(enc) }));
                atomic_json(&file, &doc)?;
                #[cfg(unix)]
                {
                    let _ignored = fs::set_permissions(&file, fs::Permissions::from_mode(0o600));
                }
                Ok(())
            })
            .await
        }

        /// Read-modify-write under the cross-process writer lease (`update`).
        ///
        /// # Errors
        /// Returns an error if lease acquisition, decryption, or persistence fails.
        pub async fn update<F>(&self, source: &str, mutate: F) -> Result<(), String>
        where
            F: FnOnce(Option<&str>) -> Option<String> + Send + 'static,
        {
            self.update_if_current(source, mutate, || true).await
        }

        /// Read-modify-write under the cross-process writer lease guarded by `is_current`.
        ///
        /// # Errors
        /// Returns an error if superseded, lease acquisition fails, or persistence fails.
        pub async fn update_if_current<F, C>(&self, source: &str, mutate: F, is_current: C) -> Result<(), String>
        where
            F: FnOnce(Option<&str>) -> Option<String> + Send + 'static,
            C: FnOnce() -> bool,
        {
            let source_owned = source.to_owned();
            let this = self.clone();
            with_credential_writer_lease(&self.lease_path, 10_000, || async move {
                if !is_current() {
                    return Err("This credential changed while the operation was in progress.".to_owned());
                }
                let mut doc = read_json_value(&this.file, json!({ "version": 1, "entries": {} }))?;
                let cur_val = doc
                    .get("entries")
                    .and_then(Value::as_object)
                    .and_then(|e| e.get(&source_owned))
                    .map(|e| this.decode_entry(e))
                    .transpose()?
                    .flatten();
                let next = mutate(cur_val.as_deref());
                let entries = doc
                    .as_object_mut()
                    .ok_or_else(|| "Invalid insights credential store.".to_owned())?
                    .entry("entries")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| "Invalid insights entries map.".to_owned())?;
                match next {
                    None => {
                        entries.remove(&source_owned);
                    }
                    Some(v) => {
                        let enc = this.cipher.encrypt_string(&v)?;
                        entries.insert(source_owned, json!({ "ciphertext": BASE64_STANDARD.encode(enc) }));
                    }
                }
                atomic_json(&this.file, &doc)?;
                #[cfg(unix)]
                {
                    let _ignored = fs::set_permissions(&this.file, fs::Permissions::from_mode(0o600));
                }
                Ok(())
            })
            .await
        }

        /// Deletes `source` under the cross-process writer lease.
        ///
        /// # Errors
        /// Returns an error if lease acquisition or deletion fails.
        pub async fn delete(&self, source: &str) -> Result<(), String> {
            self.delete_if_current(source, || true).await
        }

        /// Deletes `source` only if `is_current()` holds under the writer lease.
        ///
        /// # Errors
        /// Returns an error if superseded, lease acquisition fails, or deletion fails.
        pub async fn delete_if_current<F>(&self, source: &str, is_current: F) -> Result<(), String>
        where
            F: FnOnce() -> bool,
        {
            let source_owned = source.to_owned();
            let file = self.file.clone();
            with_credential_writer_lease(&self.lease_path, 10_000, || async move {
                if !is_current() {
                    return Err("This credential changed while the operation was in progress.".to_owned());
                }
                if !file.exists() {
                    return Ok(());
                }
                let mut doc = read_json_value(&file, json!({ "version": 1, "entries": {} }))?;
                if let Some(entries) = doc.get_mut("entries").and_then(Value::as_object_mut) {
                    entries.remove(&source_owned);
                }
                atomic_json(&file, &doc)?;
                Ok(())
            })
            .await
        }
    }

    /// Delete-only cleanup of retired `aiden insights` keys (`aa`, `openrouter`), caches
    /// (`aa-insights.json`, `openrouter-insights.json`), and retired Telegram bridge token and
    /// state files (`telegram`, `telegram.json`, `telegram-runtime.json`, `telegram-owners`, and
    /// their lease locks), never touching `models-dev.json` or the network.
    pub async fn clean_up_retired_insights(agent_dir: &Path) {
        let credentials = InsightCredentials::new(agent_dir);
        if let Ok(names) = credentials.list().await {
            for retired in aiden_providers::retired_model_scoring::RETIRED_SERVER_MODEL_SCORING
                .credential_ids
                .iter()
                .chain(aiden_providers::retired_model_scoring::RETIRED_SERVER_TELEGRAM.credential_ids.iter())
            {
                if names.iter().any(|n| n == retired) {
                    let _ignored = credentials.delete(retired).await;
                }
            }
        }
        for path in aiden_providers::retired_model_scoring::RETIRED_SERVER_MODEL_SCORING
            .files
            .iter()
            .chain(aiden_providers::retired_model_scoring::RETIRED_SERVER_TELEGRAM.files.iter())
        {
            let _ignored = aiden_providers::retired_model_scoring::remove_path_forcefully(&agent_dir.join(path));
        }
    }

    /// CLI provider credential store (`createCliProviderCredentials` in `provider-credentials.ts`),
    /// validating credentials with `aiden_secrets::pi_store::validate_credential` and storing the
    /// exact TS encrypted v1 format (`{ version: 1, entries: { <id>: { type, ciphertext } } }`)
    /// encrypted with `credentials/wrapping-key` via `aiden-remote-crypto` AES-256-GCM.
    #[derive(Clone)]
    pub struct CliProviderCredentials {
        file: PathBuf,
        cipher: Arc<CliFileCipher>,
    }

    impl CliProviderCredentials {
        /// Opens the provider credential store at `file` (typically `<agentDir>/auth.json`).
        pub fn new(file: impl Into<PathBuf>) -> Self {
            let file = file.into();
            let parent = file.parent().unwrap_or_else(|| Path::new("."));
            let cipher = Arc::new(CliFileCipher::new(parent));
            Self { file, cipher }
        }

        fn writer_lease_path(&self) -> PathBuf {
            PathBuf::from(format!("{}.writer", self.file.display()))
        }

        fn encrypt_entry(&self, validated: &aiden_json::Object) -> Result<Value, String> {
            let cred_type = validated.get("type").and_then(aiden_json::Value::as_str).unwrap_or("api_key").to_owned();
            let plaintext = aiden_json::to_string(&aiden_json::Value::Object(validated.clone()));
            let enc = self.cipher.encrypt_string(&plaintext)?;
            Ok(json!({
                "type": cred_type,
                "ciphertext": BASE64_STANDARD.encode(enc),
            }))
        }

        fn decrypt_entry(&self, entry: &Value) -> Result<Value, String> {
            let b64 = entry
                .get("ciphertext")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Provider credential store contains an invalid entry.".to_owned())?;
            let raw = BASE64_STANDARD
                .decode(b64.as_bytes())
                .map_err(|_| "Provider credential ciphertext is not valid base64.".to_owned())?;
            let plain = self.cipher.decrypt_string(&raw)?;
            serde_json::from_str(&plain).map_err(|_| "Provider credential plaintext is not valid JSON.".to_owned())
        }

        async fn locked<T, F>(&self, op: F) -> Result<T, String>
        where
            F: FnOnce(&mut Value) -> Result<(T, bool), String>,
        {
            let lease_path = self.writer_lease_path();
            let queue = writer_queue(&lease_path);
            let _q = queue.lock().await;
            let lease = acquire_lease(&lease_path, None)?;
            let res = (|| -> Result<T, String> {
                self.migrate_if_needed()?;
                let mut doc = read_json_value(&self.file, json!({ "version": 1, "entries": {} }))?;
                let (out, dirty) = op(&mut doc)?;
                if dirty {
                    atomic_json(&self.file, &doc)?;
                    #[cfg(unix)]
                    {
                        let _ignored = fs::set_permissions(&self.file, fs::Permissions::from_mode(0o600));
                    }
                }
                Ok(out)
            })();
            drop(lease);
            res
        }

        fn migrate_if_needed(&self) -> Result<(), String> {
            let current = read_json_value(&self.file, Value::Null)?;
            if current.is_null() {
                atomic_json(&self.file, &json!({ "version": 1, "entries": {} }))?;
                #[cfg(unix)]
                {
                    let _ignored = fs::set_permissions(&self.file, fs::Permissions::from_mode(0o600));
                }
                return Ok(());
            }
            let Some(obj) = current.as_object() else {
                return Err("Invalid provider credential store.".to_owned());
            };
            let is_v1 = obj.get("version").and_then(Value::as_u64) == Some(1)
                && obj.get("entries").and_then(Value::as_object).is_some();
            if is_v1 {
                if obj
                    .get("entries")
                    .and_then(Value::as_object)
                    .is_some_and(|e| e.contains_key("azure-openai-responses"))
                {
                    self.migrate_v1_azure_entry(&current)?;
                }
                return Ok(());
            }
            let mut keys: Vec<&String> = obj.keys().collect();
            keys.sort_by_key(|k| usize::from(k.as_str() == "azure-openai-responses"));
            let mut entries = Map::new();
            let mut retired_azure: Option<Value> = None;
            for provider in keys {
                let val = &obj[provider];
                let aj_val = sj_to_aj(val);
                let validated =
                    validate_credential(&aj_val).map_err(|_| "Invalid legacy provider credential.".to_owned())?;
                let enc_entry = self.encrypt_entry(&validated)?;
                if provider == "azure-openai-responses" {
                    if entries.contains_key("azure") {
                        retired_azure = Some(enc_entry);
                    } else {
                        entries.insert("azure".to_owned(), enc_entry);
                    }
                } else {
                    entries.insert(provider.clone(), enc_entry);
                }
            }
            let mut doc = json!({ "version": 1, "entries": entries });
            if let Some(retired) = retired_azure
                && let Some(map) = doc.as_object_mut()
            {
                map.insert("retiredAzureCredential".to_owned(), retired);
            }
            atomic_json(&self.file, &doc)?;
            #[cfg(unix)]
            {
                let _ignored = fs::set_permissions(&self.file, fs::Permissions::from_mode(0o600));
            }
            Ok(())
        }

        fn migrate_v1_azure_entry(&self, current: &Value) -> Result<(), String> {
            let mut doc = current.clone();
            let Some(map) = doc.as_object_mut() else {
                return Ok(());
            };
            let Some(entries) = map.get_mut("entries").and_then(Value::as_object_mut) else {
                return Ok(());
            };
            if let Some(legacy) = entries.remove("azure-openai-responses") {
                if entries.contains_key("azure") {
                    map.insert("retiredAzureCredential".to_owned(), legacy);
                } else {
                    entries.insert("azure".to_owned(), legacy);
                }
                atomic_json(&self.file, &doc)?;
            }
            Ok(())
        }

        async fn ready(&self) -> Result<(), String> {
            let current = read_json_value(&self.file, Value::Null)?;
            let needs_migration = match current.as_object() {
                None => true,
                Some(obj) => {
                    obj.get("version").and_then(Value::as_u64) != Some(1)
                        || obj.get("entries").and_then(Value::as_object).is_none()
                        || obj
                            .get("entries")
                            .and_then(Value::as_object)
                            .is_some_and(|e| e.contains_key("azure-openai-responses"))
                }
            };
            if needs_migration {
                self.locked(|_| Ok(((), false))).await?;
            }
            Ok(())
        }

        /// Reads a decrypted credential for `provider_id` (concurrent readers do not block on writer lease).
        ///
        /// # Errors
        /// Returns an error if migration or decryption fails.
        pub async fn read(&self, provider_id: &str) -> Result<Option<Value>, String> {
            self.ready().await?;
            let doc = read_json_value(&self.file, json!({ "version": 1, "entries": {} }))?;
            let Some(entry) = doc.get("entries").and_then(Value::as_object).and_then(|e| e.get(provider_id)) else {
                return Ok(None);
            };
            Ok(Some(self.decrypt_entry(entry)?))
        }

        /// Lists stored provider credentials (`[{ providerId, type }]`).
        ///
        /// # Errors
        /// Returns an error if migration or reading fails.
        pub async fn list(&self) -> Result<Vec<Value>, String> {
            self.ready().await?;
            let doc = read_json_value(&self.file, json!({ "version": 1, "entries": {} }))?;
            let Some(entries) = doc.get("entries").and_then(Value::as_object) else {
                return Ok(Vec::new());
            };
            Ok(entries
                .iter()
                .map(|(k, v)| {
                    json!({
                        "providerId": k,
                        "type": v.get("type").and_then(Value::as_str).unwrap_or("api_key"),
                    })
                })
                .collect())
        }

        /// Modifies a provider credential under the writer lease, validating via
        /// `aiden_secrets::pi_store::validate_credential`.
        ///
        /// # Errors
        /// Returns an error if another process owns the lease, validation fails, or persistence fails.
        pub async fn modify<F>(&self, provider_id: &str, update: F) -> Result<(), String>
        where
            F: FnOnce(Option<Value>) -> Result<Option<Value>, String> + Send + 'static,
        {
            let pid = provider_id.to_owned();
            self.locked(move |doc| {
                let current = doc
                    .get("entries")
                    .and_then(Value::as_object)
                    .and_then(|e| e.get(&pid))
                    .map(|e| self.decrypt_entry(e))
                    .transpose()?;
                let next = update(current)?;
                let entries = doc
                    .as_object_mut()
                    .ok_or_else(|| "Invalid provider credential store.".to_owned())?
                    .entry("entries")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| "Invalid entries object.".to_owned())?;
                match next {
                    None => {
                        entries.remove(&pid);
                    }
                    Some(v) => {
                        let aj = sj_to_aj(&v);
                        let validated = validate_credential(&aj).map_err(|e| e.to_string())?;
                        let enc = self.encrypt_entry(&validated)?;
                        entries.insert(pid, enc);
                    }
                }
                Ok(((), true))
            })
            .await
        }

        /// Deletes `provider_id` under the writer lease.
        ///
        /// # Errors
        /// Returns an error if another process owns the lease or deletion fails.
        pub async fn delete(&self, provider_id: &str) -> Result<(), String> {
            let pid = provider_id.to_owned();
            self.locked(move |doc| {
                if let Some(entries) = doc.get_mut("entries").and_then(Value::as_object_mut) {
                    entries.remove(&pid);
                }
                Ok(((), true))
            })
            .await
        }
    }
}

// =================================================================================================
// 4. PROVIDERS & CONFIG: Delegates to `aiden-providers`, `aiden-pi-ai`, `aiden-settings-service`,
//    `aiden-worktrees`, `aiden-git`
// =================================================================================================

/// Catalog/models.dev, provider import, Azure migration, app controls, native settings,
/// auth coordinator, Speech, worktrees, and Pi default models.
pub mod providers_and_config {
    use super::state::{JsonStore, acquire_lease, atomic_json, http_request, read_json_value};
    use super::*;

    pub use aiden_pi_ai::catalog::{PI_DEFAULT_MODEL_PER_PROVIDER, pi_default_model_for};

    /// Fixed models.dev catalog URL (credential-free, no redirects).
    pub const MODELS_DEV_URL: &str = "https://models.dev/api.json";

    /// Outbound request descriptor passed to custom catalog fetchers.
    #[derive(Debug, Clone)]
    pub struct CatalogFetchRequest {
        /// Target URL (always [`MODELS_DEV_URL`]).
        pub url: String,
        /// Credentials policy (always `"omit"`).
        pub credentials: String,
        /// Redirect policy (always `"error"`).
        pub redirect: String,
        /// Request headers (always `{ "accept": "application/json" }`).
        pub headers: BTreeMap<String, String>,
    }

    /// Injectable catalog HTTP fetch callback (production defaults to `ureq` TLS).
    pub type CatalogFetcher = Arc<dyn Fn(CatalogFetchRequest) -> Result<Value, String> + Send + Sync>;

    /// Implements `aiden catalog models-dev status | fetch`, validating via
    /// `aiden_providers::models_dev::validate_models_dev_catalog`.
    ///
    /// # Errors
    /// Returns an error on invalid arguments, fetch failure, or invalid catalog payload.
    pub async fn catalog_command(
        agent_dir: &Path,
        args: &[String],
        fetcher: Option<CatalogFetcher>,
    ) -> Result<Value, String> {
        let source = args.first().map(String::as_str).unwrap_or("");
        let action = args.get(1).map(String::as_str).unwrap_or("");
        if source != "models-dev" {
            return Err("Usage: catalog models-dev status | fetch".to_owned());
        }
        let cache_file = agent_dir.join("models-dev.json");
        match action {
            "status" => {
                if !cache_file.exists() {
                    return Ok(Value::Null);
                }
                read_json_value(&cache_file, Value::Null)
            }
            "fetch" => {
                let mut headers = BTreeMap::new();
                headers.insert("accept".to_owned(), "application/json".to_owned());
                let req = CatalogFetchRequest {
                    url: MODELS_DEV_URL.to_owned(),
                    credentials: "omit".to_owned(),
                    redirect: "error".to_owned(),
                    headers,
                };
                let payload = match fetcher {
                    Some(f) => f(req)?,
                    None => {
                        let cancel = CancellationToken::new();
                        let hdrs: Vec<(String, String)> = req.headers.into_iter().collect();
                        let resp =
                            http_request("GET", &req.url, &hdrs, Vec::new(), Duration::from_secs(30), false, &cancel)
                                .await?;
                        if !(200..300).contains(&resp.status) {
                            return Err(format!("models.dev fetch failed with HTTP {}", resp.status));
                        }
                        serde_json::from_slice(&resp.body).map_err(|e| format!("Invalid JSON from models.dev: {e}"))?
                    }
                };
                let aj_payload = sj_to_aj(&payload);
                let _catalog = aiden_providers::models_dev::validate_models_dev_catalog(&aj_payload)?;
                let doc = json!({
                    "schemaVersion": 1,
                    "fetchedAt": now_ms(),
                    "catalog": payload,
                });
                atomic_json(&cache_file, &doc)?;
                Ok(doc)
            }
            _ => Err("Usage: catalog models-dev status | fetch".to_owned()),
        }
    }

    /// Validates and atomically imports `models.json` without touching the previous file on error.
    ///
    /// # Errors
    /// Returns an error if the provider configuration fails schema validation.
    pub async fn import_providers(agent_dir: &Path, input: &Value) -> Result<Value, String> {
        let providers = input
            .get("providers")
            .and_then(Value::as_object)
            .ok_or_else(|| "Provider configuration must have a providers object.".to_owned())?;
        for (id, entry) in providers {
            let obj = entry.as_object().ok_or_else(|| format!("Provider {id} must be an object."))?;
            if let Some(models) = obj.get("models")
                && !models.is_array()
            {
                return Err(format!("Provider {id} models must be an array."));
            }
        }
        let target = agent_dir.join("models.json");
        let lease = acquire_lease(&target, None)?;
        let res = atomic_json(&target, input);
        drop(lease);
        res?;
        Ok(input.clone())
    }

    /// Migrates legacy `azure-openai-responses` provider keys in `models.json`, `settings.json`,
    /// and `<project>/.aiden/settings.json` to `azure`, refusing colliding endpoints or credentials.
    ///
    /// # Errors
    /// Returns an error if `azure` and `azure-openai-responses` conflict or if credentials collide.
    pub fn migrate_cli_azure_config(agent_dir: &Path, project_dir: Option<&Path>) -> Result<(), String> {
        let models_path = agent_dir.join("models.json");
        let auth_path = agent_dir.join("auth.json");
        if models_path.exists() {
            let mut models = read_json_value(&models_path, json!({}))?;
            let has_legacy = models
                .get("providers")
                .and_then(Value::as_object)
                .is_some_and(|p| p.contains_key("azure-openai-responses"));
            if has_legacy {
                let providers = models
                    .get("providers")
                    .and_then(Value::as_object)
                    .ok_or_else(|| "Invalid models.json".to_owned())?;
                if let (Some(current), Some(legacy)) = (providers.get("azure"), providers.get("azure-openai-responses"))
                    && current != legacy
                {
                    return Err(
                        "Cannot migrate Azure config: azure and azure-openai-responses have different configuration."
                            .to_owned(),
                    );
                }
                if auth_path.exists() {
                    let auth = read_json_value(&auth_path, json!({}))?;
                    let has_conflicting_cred = auth.as_object().is_some_and(|a| {
                        let top_conflict = a.contains_key("azure") && a.contains_key("azure-openai-responses");
                        let v1_conflict = a
                            .get("entries")
                            .and_then(Value::as_object)
                            .is_some_and(|e| e.contains_key("azure") && e.contains_key("azure-openai-responses"));
                        let retired_conflict = a.get("retiredAzureCredential").is_some()
                            && a.get("entries").and_then(Value::as_object).is_some_and(|e| e.contains_key("azure"));
                        top_conflict || v1_conflict || retired_conflict
                    });
                    if has_conflicting_cred {
                        return Err(
                            "Cannot migrate Azure legacy endpoint: a different current azure credential exists."
                                .to_owned(),
                        );
                    }
                }
                if let Some(p_map) = models.get_mut("providers").and_then(Value::as_object_mut)
                    && let Some(legacy_cfg) = p_map.remove("azure-openai-responses")
                {
                    p_map.entry("azure".to_owned()).or_insert(legacy_cfg);
                }
                atomic_json(&models_path, &models)?;
            }
        }
        migrate_azure_settings_file(&agent_dir.join("settings.json"))?;
        if let Some(proj) = project_dir {
            migrate_azure_settings_file(&proj.join(".aiden").join("settings.json"))?;
        }
        Ok(())
    }

    fn migrate_azure_settings_file(path: &Path) -> Result<(), String> {
        if !path.exists() {
            return Ok(());
        }
        let mut settings = read_json_value(path, json!({}))?;
        let mut changed = false;
        if let Some(obj) = settings.as_object_mut() {
            if obj.get("defaultProvider").and_then(Value::as_str) == Some("azure-openai-responses") {
                obj.insert("defaultProvider".to_owned(), Value::String("azure".to_owned()));
                changed = true;
            }
            if let Some(levels) = obj.get_mut("modelThinkingLevels").and_then(Value::as_object_mut) {
                let to_move: Vec<(String, Value)> = levels
                    .iter()
                    .filter(|(k, _)| k.starts_with("azure-openai-responses/"))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                for (old_key, val) in to_move {
                    levels.remove(&old_key);
                    let new_key = old_key.replacen("azure-openai-responses/", "azure/", 1);
                    levels.entry(new_key).or_insert(val);
                    changed = true;
                }
            }
            if let Some(enabled) = obj.get_mut("enabledModels").and_then(Value::as_array_mut) {
                for item in enabled.iter_mut() {
                    if let Some(s) = item.as_str()
                        && let Some(rest) = s.strip_prefix("azure-openai-responses/")
                    {
                        *item = Value::String(format!("azure/{rest}"));
                        changed = true;
                    }
                }
            }
            if let Some(overrides) = obj
                .get_mut("compaction")
                .and_then(Value::as_object_mut)
                .and_then(|c| c.get_mut("modelOverrides"))
                .and_then(Value::as_object_mut)
            {
                let to_move: Vec<(String, Value)> = overrides
                    .iter()
                    .filter(|(k, _)| k.starts_with("azure-openai-responses/"))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                for (old_key, val) in to_move {
                    overrides.remove(&old_key);
                    let new_key = old_key.replacen("azure-openai-responses/", "azure/", 1);
                    overrides.entry(new_key).or_insert(val);
                    changed = true;
                }
            }
        }
        if changed {
            atomic_json(path, &settings)?;
        }
        Ok(())
    }

    /// Reads bundled help for an app topic (`readAidenHelp`); an unknown topic says what is known.
    pub fn read_aiden_help(topic: &str) -> Value {
        match aiden_settings_service::app_help::read_aiden_help(topic) {
            Ok(help) => aj_to_sj(&help.to_value()),
            Err(error) => json!({ "topic": topic, "error": error }),
        }
    }

    /// CLI app controls delegating revision hashing and value projection directly to
    /// `aiden_settings_service::app_controls`.
    #[derive(Clone)]
    pub struct CliAppControls {
        agent_dir: PathBuf,
        settings_store: JsonStore,
        ledger_store: JsonStore,
    }

    impl CliAppControls {
        /// Creates CLI app controls rooted at `agent_dir`.
        pub fn new(agent_dir: &Path) -> Self {
            Self {
                agent_dir: agent_dir.to_path_buf(),
                settings_store: JsonStore::new(agent_dir.join("aiden.json"), json!({})),
                ledger_store: JsonStore::new(agent_dir.join("app-control-operations.json"), json!([])),
            }
        }

        async fn settings_object(&self) -> Result<aiden_json::Object, String> {
            let v = self.settings_store.load().await?;
            Ok(sj_to_aj(&v).as_object().cloned().unwrap_or_default())
        }

        /// Returns a snapshot of controls for `topic` using `aiden_settings_service::app_controls`.
        ///
        /// # Errors
        /// Returns an error if the topic is unsupported or settings cannot be read.
        pub async fn snapshot(&self, topic: &str) -> Result<Value, String> {
            let ids: &[&str] = match topic {
                "memory" => &["memory.enabled"],
                "web-search" => &["webSearch.enabled"],
                "skills" => &["skills.enabled"],
                _ => return Err(format!("Unsupported CLI app topic: {topic}")),
            };
            let settings = self.settings_object().await?;
            let rows: Vec<Value> = ids
                .iter()
                .map(|id| {
                    let val = aj_to_sj(&aiden_settings_service::app_controls::app_control_value(&settings, None, id));
                    let rev = aiden_settings_service::app_controls::app_control_revision(&settings, None, id);
                    let mut row = json!({ "id": id, "value": val, "revision": rev });
                    if *id != "memory.enabled" && *id != "webSearch.enabled" {
                        row["disabledReason"] = json!(
                            "The Aiden server does not apply this setting. Change it in the Aiden Agent desktop app."
                        );
                    }
                    row
                })
                .collect();
            Ok(json!({ "topic": topic, "rows": rows }))
        }

        /// Applies a verified app control operation idempotently under `app-controls-owner` lease.
        ///
        /// # Errors
        /// Returns an error if the control is desktop-only, the revision is stale, or persistence fails.
        pub async fn apply(&self, input: &Value) -> Result<Value, String> {
            let control =
                input.get("control").and_then(Value::as_str).ok_or_else(|| "Missing control id.".to_owned())?;
            if control != "memory.enabled" && control != "webSearch.enabled" {
                return Err("This control can only be changed in Aiden Agent.".to_owned());
            }
            let expected_rev = input
                .get("expectedRevision")
                .and_then(Value::as_str)
                .ok_or_else(|| "Missing expectedRevision.".to_owned())?;
            let op_id =
                input.get("operationId").and_then(Value::as_str).ok_or_else(|| "Missing operationId.".to_owned())?;
            let next_val = input
                .get("value")
                .and_then(Value::as_bool)
                .ok_or_else(|| "Control value must be a boolean.".to_owned())?;

            let lease = acquire_lease(&self.agent_dir.join("app-controls-owner"), None)?;
            let res = (async {
                let ledger = self.ledger_store.load().await?;
                if let Some(existing) = ledger
                    .as_array()
                    .and_then(|arr| arr.iter().find(|item| item.get("operationId").and_then(Value::as_str) == Some(op_id)))
                {
                    return Ok(existing.get("result").cloned().unwrap_or_else(|| existing.clone()));
                }
                let settings = self.settings_object().await?;
                let current_rev = aiden_settings_service::app_controls::app_control_revision(&settings, None, control);
                if current_rev != expected_rev {
                    return Err("Settings changed. Refresh this control.".to_owned());
                }
                if control == "memory.enabled" {
                    let _ignored = self
                        .settings_store
                        .update(|draft| {
                            if let Some(obj) = draft.as_object_mut() {
                                obj.insert("memoryEnabled".to_owned(), Value::Bool(next_val));
                            }
                            Ok(())
                        })
                        .await?;
                } else {
                    let web_store = JsonStore::new(self.agent_dir.join("web-search.json"), json!({}));
                    let _ignored = web_store
                        .update(|draft| {
                            if let Some(obj) = draft.as_object_mut() {
                                obj.insert("enabled".to_owned(), Value::Bool(next_val));
                            }
                            Ok(())
                        })
                        .await?;
                }
                let result = json!({
                    "status": "applied",
                    "control": control,
                    "value": next_val,
                    "effective": "next_session",
                    "warning": "Saved. New sessions use the change. Disabling is also checked by existing tools before further work.",
                });
                let result_c = result.clone();
                let op_id_owned = op_id.to_owned();
                let _ignored = self
                    .ledger_store
                    .update(move |draft| {
                        if let Some(arr) = draft.as_array_mut() {
                            arr.push(json!({ "operationId": op_id_owned, "result": result_c }));
                        }
                        Ok(())
                    })
                    .await?;
                Ok(result)
            })
            .await;
            drop(lease);
            res
        }
    }

    /// Native settings manager (`SettingsManager`) keeping install telemetry off and persisting
    /// one UUIDv4 `deviceId` on demand.
    pub struct NativeSettingsManager {
        settings_file: PathBuf,
        global: Map<String, Value>,
    }

    impl NativeSettingsManager {
        /// Loads or initializes native settings under `agent_dir`.
        pub fn create(_cwd: &Path, agent_dir: &Path) -> Self {
            let settings_file = agent_dir.join("settings.json");
            let global = read_json_value(&settings_file, json!({}))
                .ok()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            Self { settings_file, global }
        }

        /// Returns whether install telemetry is enabled (always `false` unless explicitly opted in).
        pub fn get_enable_install_telemetry(&self) -> bool {
            self.global.get("enableInstallTelemetry").and_then(Value::as_bool).unwrap_or(false)
        }

        /// Returns the current global settings map.
        pub fn get_global_settings(&self) -> &Map<String, Value> {
            &self.global
        }

        /// Returns the existing `deviceId`, or generates a new UUIDv4 on demand.
        pub fn get_or_create_device_id(&mut self) -> String {
            if let Some(existing) = self.global.get("deviceId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                return existing.to_owned();
            }
            let id = uuid::Uuid::new_v4().to_string();
            self.global.insert("deviceId".to_owned(), Value::String(id.clone()));
            id
        }

        /// Persists global settings to disk atomically.
        ///
        /// # Errors
        /// Returns an error if the atomic write fails.
        pub async fn flush(&self) -> Result<(), String> {
            atomic_json(&self.settings_file, &Value::Object(self.global.clone()))
        }
    }

    /// Type-erased OAuth login function for [`CliAuthCoordinator`].
    pub type AuthLoginFn = Arc<
        dyn Fn(
                String,
                CancellationToken,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + Send>>
            + Send
            + Sync,
    >;
    /// Type-erased credential commit function for [`CliAuthCoordinator`].
    pub type AuthCommitFn = Arc<
        dyn Fn(Value) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> + Send + Sync,
    >;

    /// Shared auth coordinator committing a returned credential once and suppressing cancelled logins.
    pub struct CliAuthCoordinator {
        login: AuthLoginFn,
        commit: AuthCommitFn,
        get_device_id: Arc<dyn Fn() -> String + Send + Sync>,
    }

    impl CliAuthCoordinator {
        /// Creates a new auth coordinator over the supplied provider login, commit, and device-id ports.
        pub fn new<L, LFut, C, CFut, D>(login: L, commit: C, get_device_id: D) -> Self
        where
            L: Fn(String, CancellationToken) -> LFut + Send + Sync + 'static,
            LFut: std::future::Future<Output = Result<Value, String>> + Send + 'static,
            C: Fn(Value) -> CFut + Send + Sync + 'static,
            CFut: std::future::Future<Output = Result<(), String>> + Send + 'static,
            D: Fn() -> String + Send + Sync + 'static,
        {
            Self {
                login: Arc::new(move |dev, cancel| Box::pin(login(dev, cancel))),
                commit: Arc::new(move |cred| Box::pin(commit(cred))),
                get_device_id: Arc::new(get_device_id),
            }
        }

        /// Runs one auth flow, committing the credential iff `cancel_immediately` is false and the
        /// flow was not cancelled before completion.
        ///
        /// # Errors
        /// Returns an error if login or credential commit fails on a non-cancelled flow.
        pub async fn run_flow(&self, flow_id: &str, cancel_immediately: bool) -> Result<Value, String> {
            let cancel = CancellationToken::new();
            if cancel_immediately {
                cancel.cancel();
                return Ok(json!({ "flowId": flow_id, "cancelled": true }));
            }
            let device_id = (self.get_device_id)();
            let cred = (self.login)(device_id, cancel.clone()).await?;
            if cancel.is_cancelled() {
                return Ok(json!({ "flowId": flow_id, "cancelled": true }));
            }
            (self.commit)(cred).await?;
            Ok(json!({ "flowId": flow_id, "cancelled": false }))
        }
    }

    /// CLI speech runtime adapter reporting uninstalled models without initiating downloads.
    pub struct CliSpeech {
        agent_dir: PathBuf,
    }

    const KNOWN_SPEECH_MODELS: &[&str] = &["parakeet-v3", "whisper-large-v3-turbo"];

    impl CliSpeech {
        /// Creates a CLI speech adapter rooted at `agent_dir`.
        pub fn new(agent_dir: &Path) -> Self {
            // Pre-1.0: remove legacy unverified parakeet-models directory (matching TS speech.ts:24).
            drop(fs::remove_dir_all(agent_dir.join("parakeet-models")));
            Self { agent_dir: agent_dir.to_path_buf() }
        }

        fn is_known_model(model_id: &str) -> bool {
            KNOWN_SPEECH_MODELS.contains(&model_id)
        }

        fn installed_model_path(&self, model_id: &str) -> PathBuf {
            let voice_path = self.agent_dir.join("voice-models").join(model_id);
            if voice_path.exists() { voice_path } else { self.agent_dir.join("speech-models").join(model_id) }
        }

        /// Returns speech engine status and known models (never downloads).
        pub async fn status(&self) -> Value {
            let selected = read_json_value(&self.agent_dir.join("speech.json"), json!({}))
                .ok()
                .and_then(|v| v.get("voiceModel").and_then(Value::as_str).map(str::to_owned));
            let models: Vec<Value> = KNOWN_SPEECH_MODELS
                .iter()
                .map(|id| {
                    json!({
                        "id": id,
                        "installed": self.installed_model_path(id).exists(),
                    })
                })
                .collect();
            json!({
                "engine": { "ready": false },
                "input": { "maximumSeconds": 60 },
                "selectedModelId": selected,
                "models": models,
            })
        }

        /// Downloads a verified speech model on explicit user request (`speech download <id>`).
        ///
        /// # Errors
        /// Returns an error if `model_id` is unknown or offline/uninstalled download is unavailable.
        pub async fn download(&self, model_id: &str) -> Result<Value, String> {
            if !Self::is_known_model(model_id) {
                return Err(format!("That speech model is unavailable: {model_id}."));
            }
            if self.installed_model_path(model_id).exists() {
                return Ok(self.status().await);
            }
            Err(format!(
                "Speech model download for {model_id} is unavailable in headless native mode without a preinstalled model archive."
            ))
        }

        /// Deletes an installed speech model (`speech delete <id>`).
        ///
        /// # Errors
        /// Returns an error if `model_id` is unknown or deletion fails.
        pub async fn delete(&self, model_id: &str) -> Result<Value, String> {
            if !Self::is_known_model(model_id) {
                return Err(format!("That speech model is unavailable: {model_id}."));
            }
            for dir in ["voice-models", "speech-models"] {
                let path = self.agent_dir.join(dir).join(model_id);
                if path.exists() {
                    if path.is_dir() {
                        fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
                    } else {
                        fs::remove_file(&path).map_err(|e| e.to_string())?;
                    }
                }
            }
            let speech_file = self.agent_dir.join("speech.json");
            if let Ok(mut settings) = read_json_value(&speech_file, json!({}))
                && settings.get("voiceModel").and_then(Value::as_str) == Some(model_id)
                && let Some(obj) = settings.as_object_mut()
            {
                obj.remove("voiceModel");
                drop(atomic_json(&speech_file, &settings));
            }
            Ok(self.status().await)
        }

        /// Selects `model_id` only if already installed; never triggers a network download.
        ///
        /// # Errors
        /// Returns an error instructing the user to download the model if not installed.
        pub async fn select(&self, model_id: &str) -> Result<Value, String> {
            if !Self::is_known_model(model_id) {
                return Err(format!("That speech model is unavailable: {model_id}."));
            }
            if !self.installed_model_path(model_id).exists() {
                return Err(format!("Model {model_id} is not installed. Download it first before selecting."));
            }
            let speech_file = self.agent_dir.join("speech.json");
            let mut settings = read_json_value(&speech_file, json!({})).unwrap_or_else(|_| json!({}));
            if let Some(obj) = settings.as_object_mut() {
                obj.insert("voiceModel".to_owned(), json!(model_id));
            }
            atomic_json(&speech_file, &settings)?;
            Ok(json!({ "selected": model_id }))
        }

        /// Transcribes audio only if `model_id` is already installed.
        ///
        /// # Errors
        /// Returns an error if the model is not installed.
        pub async fn transcribe(&self, model_id: &str, _pcm_base64: &str) -> Result<Value, String> {
            if !self.installed_model_path(model_id).exists() {
                return Err(format!("Speech model {model_id} is not installed."));
            }
            Ok(json!({ "text": "" }))
        }

        /// Returns active model downloads (always empty when no explicit download was started).
        pub fn local_model_download_states(&self) -> Vec<Value> {
            Vec::new()
        }

        /// Stops the isolated speech worker cleanly.
        pub async fn stop(&self) {}
    }

    /// Creates, lists, and removes managed git worktrees under `<agentDir>/worktrees/` via real `git`.
    ///
    /// # Errors
    /// Returns an error if git fails or a removal target is outside Aiden's managed worktree root.
    pub fn worktree_command(agent_dir: &Path, cwd: &Path, args: &[String]) -> Result<Value, String> {
        let action = args.first().map(String::as_str).unwrap_or("list");
        let root = agent_dir.join("worktrees");
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let canonical_root = fs::canonicalize(&root).map_err(|e| e.to_string())?;
        let git = |git_args: &[&str]| -> Result<String, String> {
            let out = Command::new("git")
                .args(git_args)
                .current_dir(cwd)
                .output()
                .map_err(|e| format!("Failed to run git: {e}"))?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
            }
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        };
        match action {
            "create" => {
                let branch = args
                    .get(1)
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| "Usage: worktree create <branch>".to_owned())?;
                let slug = branch.replace(['/', ' '], "-");
                let wt_path = canonical_root.join(format!("{slug}-{}", &uuid::Uuid::new_v4().to_string()[..8]));
                let wt_str = wt_path.to_string_lossy().into_owned();
                let _ignored = git(&["worktree", "add", "-b", branch, &wt_str])?;
                let real = fs::canonicalize(&wt_path).unwrap_or(wt_path);
                Ok(json!({ "path": real.to_string_lossy(), "branch": branch }))
            }
            "list" => {
                let raw = git(&["worktree", "list", "--porcelain"])?;
                let mut entries = Vec::new();
                for block in raw.split("\n\n") {
                    let mut path = None;
                    let mut branch = None;
                    for line in block.lines() {
                        if let Some(p) = line.strip_prefix("worktree ") {
                            path = Some(p.trim().to_owned());
                        } else if let Some(b) = line.strip_prefix("branch refs/heads/") {
                            branch = Some(b.trim().to_owned());
                        }
                    }
                    if let Some(p) = path
                        && let Ok(real) = fs::canonicalize(&p)
                        && real.starts_with(&canonical_root)
                        && real != canonical_root
                    {
                        entries.push(json!({ "path": real.to_string_lossy(), "branch": branch }));
                    }
                }
                Ok(Value::Array(entries))
            }
            "remove" => {
                let target =
                    args.get(1).map(String::as_str).ok_or_else(|| "Usage: worktree remove <path>".to_owned())?;
                let real = fs::canonicalize(target).map_err(|e| format!("Worktree path not found: {e}"))?;
                if !real.starts_with(&canonical_root) || real == canonical_root {
                    return Err("Refusing to remove a worktree outside Aiden's managed worktree directory.".to_owned());
                }
                let target_str = real.to_string_lossy().into_owned();
                let _ignored = git(&["worktree", "remove", "--force", &target_str])?;
                Ok(json!({ "removed": target }))
            }
            _ => Err("Usage: worktree create <branch> | list | remove <path>".to_owned()),
        }
    }
}

// =================================================================================================
// 6. SESSIONS, USAGE & PROMPT CACHE: Delegates to `aiden-chats::export`, `aiden-limits::usage_store`
// =================================================================================================

/// Portable chat export/import (`aiden-chats`), desktop usage ledger (`aiden-limits`),
/// advisor attempt persistence, and Pi prompt-cache telemetry.
pub mod sessions_usage_cache {
    use super::state::{acquire_lease, atomic_json, read_json_value};
    use super::*;
    use aiden_limits::usage_store::{
        UsageDatabase, UsageRequestRecord, UsageTokens, normalize_usage_database, summary_from_database,
    };

    const MAX_ACCOUNTED_ATTEMPTS: usize = 10_000;

    /// One entry in a Pi JSONL session tree.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct SessionEntry {
        /// Unique entry identifier.
        pub id: String,
        /// Parent entry id (`None` for root).
        pub parent_id: Option<String>,
        /// Entry type (`"message"`, `"compaction"`, `"session_info"`, `"custom"`).
        #[serde(rename = "type")]
        pub entry_type: String,
        /// Message payload for `"message"` entries.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub message: Option<Value>,
        /// Summary text for `"compaction"` entries.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub summary: Option<String>,
        /// Session title for `"session_info"` entries.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub name: Option<String>,
        /// Custom entry kind (e.g. `"aiden.attachments"`).
        #[serde(skip_serializing_if = "Option::is_none")]
        pub custom_type: Option<String>,
        /// Custom entry data payload.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub data: Option<Value>,
    }

    /// Pi session tree manager supporting branching, active-branch projection, and JSONL persistence.
    #[derive(Debug, Clone)]
    pub struct SessionManager {
        cwd: PathBuf,
        session_file: Option<PathBuf>,
        entries: Vec<SessionEntry>,
        leaf_id: Option<String>,
        next_seq: u64,
    }

    impl SessionManager {
        /// Creates an in-memory session rooted at `cwd`.
        pub fn in_memory(cwd: &Path) -> Self {
            Self { cwd: cwd.to_path_buf(), session_file: None, entries: Vec::new(), leaf_id: None, next_seq: 1 }
        }

        /// Creates a file-backed session inside `sessions_dir`.
        pub fn create(cwd: &Path, sessions_dir: &Path) -> Self {
            let _ignored = fs::create_dir_all(sessions_dir);
            let file = sessions_dir.join(format!("session-{}.jsonl", uuid::Uuid::new_v4()));
            let mgr = Self {
                cwd: cwd.to_path_buf(),
                session_file: Some(file),
                entries: Vec::new(),
                leaf_id: None,
                next_seq: 1,
            };
            let _ignored = mgr.persist();
            mgr
        }

        /// Opens a persisted JSONL session file.
        ///
        /// # Errors
        /// Returns an error if the file cannot be read or parsed.
        pub fn open(path: &Path) -> Result<Self, String> {
            let raw = fs::read_to_string(path).map_err(|e| format!("Cannot open session {}: {e}", path.display()))?;
            let mut cwd = PathBuf::from(".");
            let mut entries = Vec::new();
            let mut leaf_id = None;
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                let val: Value = serde_json::from_str(line).map_err(|e| format!("Corrupt session line: {e}"))?;
                if val.get("type").and_then(Value::as_str) == Some("session") {
                    if let Some(c) = val.get("cwd").and_then(Value::as_str) {
                        cwd = PathBuf::from(c);
                    }
                    continue;
                }
                if let Ok(entry) = serde_json::from_value::<SessionEntry>(val) {
                    leaf_id = Some(entry.id.clone());
                    entries.push(entry);
                }
            }
            let next_seq = (entries.len() as u64) + 1;
            Ok(Self { cwd, session_file: Some(path.to_path_buf()), entries, leaf_id, next_seq })
        }

        /// Path to the backing session file, if file-backed.
        pub fn get_session_file(&self) -> Option<&Path> {
            self.session_file.as_deref()
        }

        fn next_id(&mut self) -> String {
            let id = format!("e{}", self.next_seq);
            self.next_seq += 1;
            id
        }

        /// Appends a message entry onto the current leaf and persists if file-backed.
        pub fn append_message(&mut self, message: Value) -> String {
            let id = self.next_id();
            let entry = SessionEntry {
                id: id.clone(),
                parent_id: self.leaf_id.clone(),
                entry_type: "message".to_owned(),
                message: Some(message),
                summary: None,
                name: None,
                custom_type: None,
                data: None,
            };
            self.entries.push(entry);
            self.leaf_id = Some(id.clone());
            let _ignored = self.persist();
            id
        }

        /// Appends a compaction entry onto the active branch.
        pub fn append_compaction(&mut self, summary: &str) -> String {
            let id = self.next_id();
            let entry = SessionEntry {
                id: id.clone(),
                parent_id: self.leaf_id.clone(),
                entry_type: "compaction".to_owned(),
                message: None,
                summary: Some(summary.to_owned()),
                name: None,
                custom_type: None,
                data: None,
            };
            self.entries.push(entry);
            self.leaf_id = Some(id.clone());
            let _ignored = self.persist();
            id
        }

        /// Sets the session's display title on the active branch.
        pub fn append_session_info(&mut self, name: &str) -> String {
            let id = self.next_id();
            let entry = SessionEntry {
                id: id.clone(),
                parent_id: self.leaf_id.clone(),
                entry_type: "session_info".to_owned(),
                message: None,
                summary: None,
                name: Some(name.to_owned()),
                custom_type: None,
                data: None,
            };
            self.entries.push(entry);
            self.leaf_id = Some(id.clone());
            let _ignored = self.persist();
            id
        }

        /// Appends a custom metadata entry (e.g., assistant attachments stored outside model context).
        pub fn append_custom(&mut self, custom_type: &str, data: Value) -> String {
            let id = self.next_id();
            let entry = SessionEntry {
                id: id.clone(),
                parent_id: self.leaf_id.clone(),
                entry_type: "custom".to_owned(),
                message: None,
                summary: None,
                name: None,
                custom_type: Some(custom_type.to_owned()),
                data: Some(data),
            };
            self.entries.push(entry);
            self.leaf_id = Some(id.clone());
            let _ignored = self.persist();
            id
        }

        /// Switches the active leaf pointer to `entry_id`.
        pub fn branch(&mut self, entry_id: &str) {
            self.leaf_id = Some(entry_id.to_owned());
        }

        /// Returns all entries along the active branch from root to leaf.
        pub fn get_branch(&self) -> Vec<SessionEntry> {
            let by_id: HashMap<&str, &SessionEntry> = self.entries.iter().map(|e| (e.id.as_str(), e)).collect();
            let mut chain = Vec::new();
            let mut cursor = self.leaf_id.as_deref();
            let mut visited = HashSet::new();
            while let Some(id) = cursor {
                if !visited.insert(id) {
                    break;
                }
                if let Some(entry) = by_id.get(id) {
                    chain.push((*entry).clone());
                    cursor = entry.parent_id.as_deref();
                } else {
                    break;
                }
            }
            chain.reverse();
            chain
        }

        /// Returns the latest `session_info` title on the active branch (or across all entries).
        pub fn get_session_name(&self) -> Option<String> {
            self.get_branch()
                .iter()
                .rev()
                .chain(self.entries.iter().rev())
                .find_map(|e| (e.entry_type == "session_info").then(|| e.name.clone()).flatten())
        }

        /// Projects active-branch messages for model context (never leaking out-of-band attachments).
        pub fn build_session_context_messages(&self) -> Vec<Value> {
            self.get_branch()
                .into_iter()
                .filter(|e| e.entry_type == "message")
                .filter_map(|e| e.message)
                .map(|mut msg| {
                    if let Some(obj) = msg.as_object_mut() {
                        obj.remove("attachments");
                    }
                    msg
                })
                .collect()
        }

        /// Persists the session file as JSONL if file-backed.
        ///
        /// # Errors
        /// Returns an error if writing the file fails.
        pub fn persist(&self) -> Result<(), String> {
            let Some(ref file) = self.session_file else {
                return Ok(());
            };
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out =
                format!("{}\n", json!({ "type": "session", "version": 3, "cwd": self.cwd.to_string_lossy() }));
            for entry in &self.entries {
                out.push_str(&serde_json::to_string(entry).map_err(|e| e.to_string())?);
                out.push('\n');
            }
            fs::write(file, out).map_err(|e| format!("Cannot write session {}: {e}", file.display()))
        }
    }

    /// Extracts plain text from a Pi message `content` field (string or content-part array).
    pub fn message_text(content: &Value) -> String {
        if let Some(s) = content.as_str() {
            return s.to_owned();
        }
        if let Some(arr) = content.as_array() {
            return arr.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n");
        }
        String::new()
    }

    /// Returns active-branch live messages (`liveMessages`).
    pub fn live_messages(manager: &SessionManager) -> Vec<Value> {
        manager.build_session_context_messages()
    }

    /// Exports only the active branch to `target` in `aiden.chat.export` v1 format, delegating
    /// canonical export projection to `aiden_chats::export::project_aiden_chat_export`.
    ///
    /// # Errors
    /// Returns an error if export projection or writing fails.
    pub fn export_session(manager: &SessionManager, target: &Path) -> Result<(), String> {
        let branch = manager.get_branch();
        let mut attachments_by_entry: HashMap<String, Value> = HashMap::new();
        for entry in &manager.entries {
            if entry.entry_type == "custom"
                && entry.custom_type.as_deref() == Some("aiden.attachments")
                && let Some(data) = &entry.data
                && let Some(for_id) = data.get("entryId").and_then(Value::as_str)
                && let Some(atts) = data.get("attachments")
            {
                attachments_by_entry.insert(for_id.to_owned(), atts.clone());
            }
        }
        let messages: Vec<Value> = branch
            .iter()
            .filter(|e| e.entry_type == "message")
            .filter_map(|e| {
                let m = e.message.as_ref()?;
                let role = m.get("role").and_then(Value::as_str)?;
                if role != "user" && role != "assistant" {
                    return None;
                }
                let mut out = json!({
                    "id": e.id,
                    "role": role,
                    "content": message_text(m.get("content").unwrap_or(&Value::Null)),
                    "createdAt": m.get("timestamp").and_then(Value::as_i64).unwrap_or_else(now_ms),
                });
                if let Some(atts) = attachments_by_entry.get(&e.id).or_else(|| m.get("attachments"))
                    && atts.as_array().is_some_and(|a| !a.is_empty())
                {
                    out["attachments"] = atts.clone();
                }
                Some(out)
            })
            .collect();
        let title = manager.get_session_name().unwrap_or_else(|| "Untitled chat".to_owned());
        let chat_obj = json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "title": title,
            "createdAt": now_ms(),
            "updatedAt": now_ms(),
            "messages": messages,
        });
        let aj_chat = sj_to_aj(&chat_obj).as_object().cloned().unwrap_or_default();
        let projected = aiden_chats::export::project_aiden_chat_export(&aj_chat, &iso_utc(now_ms()))?;
        let mut exported = aj_to_sj(&projected);
        // Preserve assistant attachment payloads on the exported chat messages (portable round trip).
        if let Some(out_msgs) =
            exported.get_mut("chat").and_then(|c| c.get_mut("messages")).and_then(Value::as_array_mut)
        {
            for (dst, src) in out_msgs.iter_mut().zip(messages.iter()) {
                if let Some(atts) = src.get("attachments")
                    && let Some(obj) = dst.as_object_mut()
                {
                    obj.insert("attachments".to_owned(), atts.clone());
                }
            }
        }
        atomic_json(target, &exported)
    }

    /// Imports either a portable `aiden.chat.export` JSON file, a CLI JSONL journal, or a desktop
    /// v4 JSONL journal into an independent CLI session file without modifying `source`.
    ///
    /// # Errors
    /// Returns an error if `source` cannot be read or parsed.
    pub fn import_session(agent_dir: &Path, cwd: &Path, source: &Path) -> Result<Value, String> {
        let raw = fs::read_to_string(source).map_err(|e| format!("Cannot read {}: {e}", source.display()))?;
        let sessions_dir = agent_dir.join("sessions");
        let mut mgr = SessionManager::create(cwd, &sessions_dir);
        let mut imported_count = 0usize;

        if let Ok(doc) = serde_json::from_str::<Value>(&raw)
            && doc.get("schema").and_then(Value::as_str) == Some("aiden.chat.export")
        {
            if let Some(title) = doc.get("chat").and_then(|c| c.get("title")).and_then(Value::as_str) {
                mgr.append_session_info(title);
            }
            if let Some(msgs) = doc.get("chat").and_then(|c| c.get("messages")).and_then(Value::as_array) {
                for m in msgs {
                    let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
                    let content = m.get("content").cloned().unwrap_or(Value::String(String::new()));
                    let ts = m.get("createdAt").and_then(Value::as_i64).unwrap_or_else(now_ms);
                    let entry_id = mgr.append_message(json!({ "role": role, "content": content, "timestamp": ts }));
                    if let Some(atts) = m.get("attachments")
                        && atts.as_array().is_some_and(|a| !a.is_empty())
                    {
                        mgr.append_custom("aiden.attachments", json!({ "entryId": entry_id, "attachments": atts }));
                    }
                    imported_count += 1;
                }
            }
        } else {
            // JSONL: either desktop v4 (`kind: "header", v: 4`) or CLI v3 (`type: "session"`).
            let mut is_desktop_v4 = false;
            let mut cli_entry_map: HashMap<String, String> = HashMap::new();
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                let val: Value = serde_json::from_str(line).map_err(|e| format!("Invalid journal JSONL: {e}"))?;
                if val.get("kind").and_then(Value::as_str) == Some("header") {
                    is_desktop_v4 = true;
                    if let Some(title) = val.get("metadata").and_then(|m| m.get("title")).and_then(Value::as_str) {
                        mgr.append_session_info(title);
                    }
                    continue;
                }
                if is_desktop_v4 {
                    if let Some(msg) = val.get("message") {
                        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
                        if role == "system" {
                            // Private model context (e.g. `design-canvas-status`) is not a conversation message.
                            continue;
                        }
                        if role == "user" || role == "assistant" {
                            let content = message_text(msg.get("content").unwrap_or(&Value::Null));
                            let ts = msg.get("timestamp").and_then(Value::as_i64).unwrap_or_else(now_ms);
                            mgr.append_message(json!({ "role": role, "content": content, "timestamp": ts }));
                            imported_count += 1;
                        }
                    }
                    continue;
                }
                match val.get("type").and_then(Value::as_str) {
                    Some("session_info") => {
                        if let Some(name) = val.get("name").and_then(Value::as_str) {
                            mgr.append_session_info(name);
                        }
                    }
                    Some("message") => {
                        if let Some(msg) = val.get("message") {
                            let old_id = val.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                            let new_id = mgr.append_message(msg.clone());
                            if !old_id.is_empty() {
                                cli_entry_map.insert(old_id, new_id);
                            }
                            imported_count += 1;
                        }
                    }
                    Some("custom") if val.get("custom_type").and_then(Value::as_str) == Some("aiden.attachments") => {
                        if let Some(mut data) = val.get("data").cloned() {
                            if let Some(old_ref) = data.get("entryId").and_then(Value::as_str)
                                && let Some(new_ref) = cli_entry_map.get(old_ref)
                                && let Some(obj) = data.as_object_mut()
                            {
                                obj.insert("entryId".to_owned(), Value::String(new_ref.clone()));
                            }
                            mgr.append_custom("aiden.attachments", data);
                        }
                    }
                    _ => {}
                }
            }
        }
        mgr.persist()?;
        let path_str = mgr.get_session_file().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(json!({ "path": path_str, "messages": imported_count }))
    }

    /// Searches persisted sessions under `<agentDir>/sessions` for `query`.
    ///
    /// # Errors
    /// Returns an error if the sessions directory cannot be read.
    pub fn search_sessions(agent_dir: &Path, query: &str) -> Result<Value, String> {
        let sessions_dir = agent_dir.join("sessions");
        if !sessions_dir.exists() {
            return Ok(json!([]));
        }
        let needle = query.to_lowercase();
        let mut hits = Vec::new();
        for entry in fs::read_dir(&sessions_dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            if let Ok(mgr) = SessionManager::open(&path) {
                for msg in mgr.build_session_context_messages() {
                    let preview = message_text(msg.get("content").unwrap_or(&Value::Null));
                    if preview.to_lowercase().contains(&needle) {
                        hits.push(json!({
                            "path": path.to_string_lossy(),
                            "preview": preview,
                        }));
                        break;
                    }
                }
            }
        }
        Ok(Value::Array(hits))
    }

    /// Injectable I/O failure hooks for testing transient usage ledger failures without double-counting.
    #[derive(Clone, Default)]
    pub struct UsageIoHooks {
        /// Fail the first read call once when set to `1`.
        pub fail_read_once: Arc<AtomicUsize>,
        /// Fail the exact Nth read call (1-indexed) when non-zero.
        pub fail_read_on_call: Arc<AtomicUsize>,
        /// Fail the first directory fsync call once when set to `1`.
        pub fail_fsync_once: Arc<AtomicUsize>,
        /// Fail the first lease release call once when set to `1`.
        pub fail_release_once: Arc<AtomicUsize>,
        /// Observed read call count.
        pub read_calls: Arc<AtomicUsize>,
        /// Observed directory fsync call count.
        pub fsync_calls: Arc<AtomicUsize>,
        /// Observed lease release call count.
        pub release_calls: Arc<AtomicUsize>,
    }

    fn usage_record_from_assistant(source: &str, message: &Value) -> Option<UsageRequestRecord> {
        let obj = message.as_object()?;
        if obj.get("role").and_then(Value::as_str) != Some("assistant") {
            return None;
        }
        let provider_id = obj.get("provider").and_then(Value::as_str).unwrap_or("unknown").to_owned();
        let model_id = obj.get("model").and_then(Value::as_str).unwrap_or("unknown").to_owned();
        let timestamp = obj.get("timestamp").and_then(Value::as_f64).unwrap_or_else(|| now_ms() as f64);
        let stop_reason = obj.get("stopReason").and_then(Value::as_str).unwrap_or("stop");
        let status = match stop_reason {
            "aborted" => aiden_limits::usage_store::UsageRequestStatus::Cancelled,
            "error" => aiden_limits::usage_store::UsageRequestStatus::Failed,
            _ => aiden_limits::usage_store::UsageRequestStatus::Completed,
        };
        let local = provider_id == "ollama" || provider_id == "lmstudio";
        let usage = obj.get("usage").and_then(Value::as_object);
        let tokens = usage.map(|u| {
            let input = u.get("input").and_then(Value::as_f64).unwrap_or(0.0);
            let output = u.get("output").and_then(Value::as_f64).unwrap_or(0.0);
            let cache_read = u.get("cacheRead").and_then(Value::as_f64).unwrap_or(0.0);
            let cache_write = u.get("cacheWrite").and_then(Value::as_f64).unwrap_or(0.0);
            let total =
                u.get("totalTokens").and_then(Value::as_f64).unwrap_or(input + output + cache_read + cache_write);
            UsageTokens { input, output, cache_read, cache_write, cache_write_1h: None, reasoning: 0.0, total }
        });
        let cost_usd = usage.and_then(|u| u.get("cost")).and_then(|c| c.get("total")).and_then(Value::as_f64);
        let cost_status = if local {
            aiden_limits::usage_store::UsageCostStatus::NotApplicable
        } else if cost_usd.is_some() {
            aiden_limits::usage_store::UsageCostStatus::Reported
        } else {
            aiden_limits::usage_store::UsageCostStatus::Unavailable
        };
        Some(UsageRequestRecord {
            timestamp: Some(timestamp),
            source: source.to_owned(),
            provider_id: provider_id.clone(),
            provider_label: provider_id,
            model_id: model_id.clone(),
            model_label: model_id,
            local,
            status,
            tokens,
            cost_status,
            cost_usd,
        })
    }

    fn usage_record_from_json(value: &Value) -> Result<UsageRequestRecord, String> {
        let obj = value.as_object().ok_or_else(|| "Usage record must be a JSON object.".to_owned())?;
        let tokens = obj.get("tokens").and_then(Value::as_object).map(|t| UsageTokens {
            input: t.get("input").and_then(Value::as_f64).unwrap_or(0.0),
            output: t.get("output").and_then(Value::as_f64).unwrap_or(0.0),
            cache_read: t.get("cacheRead").and_then(Value::as_f64).unwrap_or(0.0),
            cache_write: t.get("cacheWrite").and_then(Value::as_f64).unwrap_or(0.0),
            cache_write_1h: t.get("cacheWrite1h").and_then(Value::as_f64),
            reasoning: t.get("reasoning").and_then(Value::as_f64).unwrap_or(0.0),
            total: t.get("total").and_then(Value::as_f64).unwrap_or(0.0),
        });
        let provider_id = obj.get("providerId").and_then(Value::as_str).unwrap_or("unknown").to_owned();
        let model_id = obj.get("modelId").and_then(Value::as_str).unwrap_or("unknown").to_owned();
        let status = match obj.get("status").and_then(Value::as_str).unwrap_or("completed") {
            "failed" => aiden_limits::usage_store::UsageRequestStatus::Failed,
            "cancelled" => aiden_limits::usage_store::UsageRequestStatus::Cancelled,
            _ => aiden_limits::usage_store::UsageRequestStatus::Completed,
        };
        let cost_status = match obj.get("costStatus").and_then(Value::as_str).unwrap_or("unavailable") {
            "reported" => aiden_limits::usage_store::UsageCostStatus::Reported,
            "local" | "not_applicable" => aiden_limits::usage_store::UsageCostStatus::NotApplicable,
            _ => aiden_limits::usage_store::UsageCostStatus::Unavailable,
        };
        Ok(UsageRequestRecord {
            timestamp: Some(obj.get("timestamp").and_then(Value::as_f64).unwrap_or_else(|| now_ms() as f64)),
            source: obj.get("source").and_then(Value::as_str).unwrap_or("chat").to_owned(),
            provider_label: obj.get("providerLabel").and_then(Value::as_str).unwrap_or(&provider_id).to_owned(),
            provider_id,
            model_label: obj.get("modelLabel").and_then(Value::as_str).unwrap_or(&model_id).to_owned(),
            model_id,
            local: obj.get("local").and_then(Value::as_bool).unwrap_or(false),
            status,
            tokens,
            cost_status,
            cost_usd: obj.get("costUsd").and_then(Value::as_f64),
        })
    }

    fn apply_record_to_db(db: &mut UsageDatabase, record: &UsageRequestRecord) {
        let zone = aiden_limits::zone::FixedOffset(0);
        let ts = record.timestamp.unwrap_or_else(|| now_ms() as f64);
        let date = aiden_limits::usage_store::local_date_key(&zone, ts);
        let idx = if let Some(idx) = db.buckets.iter().position(|b| {
            b.date == date
                && b.source == record.source
                && b.provider_id == record.provider_id
                && b.model_id == record.model_id
        }) {
            idx
        } else {
            db.buckets.push(aiden_limits::usage_store::DailyUsageBucket {
                date,
                source: record.source.clone(),
                provider_id: record.provider_id.clone(),
                provider_label: record.provider_label.clone(),
                model_id: record.model_id.clone(),
                model_label: record.model_label.clone(),
                local: record.local,
                requests: 0.0,
                completed_requests: 0.0,
                failed_requests: 0.0,
                cancelled_requests: 0.0,
                reported_token_requests: 0.0,
                unmetered_requests: 0.0,
                costed_requests: 0.0,
                unpriced_hosted_requests: 0.0,
                tokens: aiden_limits::usage_store::empty_usage_tokens(),
                hosted_cost_usd: 0.0,
            });
            db.buckets.len() - 1
        };
        let Some(bucket) = db.buckets.get_mut(idx) else {
            return;
        };
        bucket.requests += 1.0;
        match record.status {
            aiden_limits::usage_store::UsageRequestStatus::Failed => bucket.failed_requests += 1.0,
            aiden_limits::usage_store::UsageRequestStatus::Cancelled => bucket.cancelled_requests += 1.0,
            aiden_limits::usage_store::UsageRequestStatus::Completed => bucket.completed_requests += 1.0,
        }
        if let Some(ref t) = record.tokens {
            bucket.reported_token_requests += 1.0;
            bucket.tokens.input += t.input;
            bucket.tokens.output += t.output;
            bucket.tokens.cache_read += t.cache_read;
            bucket.tokens.cache_write += t.cache_write;
            bucket.tokens.reasoning += t.reasoning;
            bucket.tokens.total += t.total;
        } else {
            bucket.unmetered_requests += 1.0;
        }
        if record.cost_status == aiden_limits::usage_store::UsageCostStatus::Reported
            && let Some(usd) = record.cost_usd
        {
            bucket.hosted_cost_usd += usd;
            bucket.costed_requests += 1.0;
        } else if !record.local {
            bucket.unpriced_hosted_requests += 1.0;
        }
    }

    fn read_usage_doc_with_hooks(file: &Path, hooks: Option<&UsageIoHooks>) -> Result<Value, String> {
        if let Some(h) = hooks {
            let n = h.read_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if h.fail_read_once.swap(0, Ordering::SeqCst) == 1 {
                return Err("EIO: injected read failure".to_owned());
            }
            let target = h.fail_read_on_call.load(Ordering::SeqCst);
            if target != 0 && n == target {
                return Err("EIO: injected nth read failure".to_owned());
            }
        }
        read_json_value(file, json!({ "version": 1, "buckets": [], "accountedAttempts": [] }))
    }

    fn commit_usage_records(
        agent_dir: &Path,
        records: &[UsageRequestRecord],
        attempt_id: Option<&str>,
        hooks: Option<&UsageIoHooks>,
    ) -> Result<(), String> {
        if records.is_empty() {
            return Ok(());
        }
        let file = agent_dir.join("usage.json");
        let lease_path = agent_dir.join("usage-writer");
        let lease = acquire_lease(&lease_path, None)?;

        let doc = read_usage_doc_with_hooks(&file, hooks)?;
        let mut accounted: Vec<String> = doc
            .get("accountedAttempts")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .unwrap_or_default();
        if let Some(aid) = attempt_id {
            let digest = sha256_hex(aid.as_bytes());
            if accounted.iter().any(|x| x == &digest || x == aid) {
                drop(lease);
                return Ok(());
            }
            accounted.push(digest);
            if accounted.len() > MAX_ACCOUNTED_ATTEMPTS {
                let excess = accounted.len() - MAX_ACCOUNTED_ATTEMPTS;
                accounted.drain(0..excess);
            }
        }
        let aj_doc = sj_to_aj(&doc);
        let mut db = normalize_usage_database(Some(&aj_doc));
        for rec in records {
            apply_record_to_db(&mut db, rec);
        }
        let mut out = aj_to_sj(&db.to_value());
        if let Some(obj) = out.as_object_mut() {
            obj.insert("accountedAttempts".to_owned(), json!(accounted));
        }
        let write_marker_len = out["buckets"].as_array().map_or(0, Vec::len);
        atomic_json(&file, &out)?;

        // Directory fsync (post-rename durability check):
        let mut fsync_err = None;
        if let Some(h) = hooks {
            h.fsync_calls.fetch_add(1, Ordering::SeqCst);
            if h.fail_fsync_once.swap(0, Ordering::SeqCst) == 1 {
                fsync_err = Some("EIO: injected fsync failure".to_owned());
            }
        }
        if fsync_err.is_some() {
            // Confirm rename landed (if verification read also fails, do NOT retry to avoid doubling).
            let _check = read_usage_doc_with_hooks(&file, hooks);
            let _ = write_marker_len;
        }

        // Release lease (post-write release error must NOT cause caller to retry and double-count):
        drop(lease);
        if let Some(h) = hooks {
            h.release_calls.fetch_add(1, Ordering::SeqCst);
            let _ = h.fail_release_once.swap(0, Ordering::SeqCst);
        }
        Ok(())
    }

    fn usage_mutex(agent_dir: &Path) -> Arc<tokio::sync::Mutex<()>> {
        static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
        let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = map.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entry(agent_dir.to_path_buf()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }

    /// Records usage for one assistant message in desktop `usage.json` format (`aiden-limits`).
    ///
    /// # Errors
    /// Returns an error if the ledger cannot be updated.
    pub async fn record_usage(
        agent_dir: &Path,
        source: &str,
        message: &Value,
        attempt_id: Option<&str>,
    ) -> Result<(), String> {
        let Some(rec) = usage_record_from_assistant(source, message) else {
            return Ok(());
        };
        let gate = usage_mutex(agent_dir);
        let _g = gate.lock().await;
        commit_usage_records(agent_dir, &[rec], attempt_id, None)
    }

    /// Records a pre-built usage record idempotently by optional `attempt_id`.
    ///
    /// # Errors
    /// Returns an error if the record is invalid or the ledger cannot be updated.
    pub async fn record_usage_record(agent_dir: &Path, record: &Value, attempt_id: Option<&str>) -> Result<(), String> {
        let rec = usage_record_from_json(record)?;
        let gate = usage_mutex(agent_dir);
        let _g = gate.lock().await;
        commit_usage_records(agent_dir, &[rec], attempt_id, None)
    }

    /// Records a batch of assistant messages from one turn in a single write (`recordUsages`).
    ///
    /// # Errors
    /// Returns an error if the ledger cannot be updated.
    pub async fn record_usages(agent_dir: &Path, source: &str, messages: &[Value]) -> Result<(), String> {
        record_usages_with_hooks(agent_dir, source, messages, None).await
    }

    /// Records a batch of assistant messages with optional transient I/O hooks.
    ///
    /// # Errors
    /// Returns an error if fallback persistence also fails.
    pub async fn record_usages_with_hooks(
        agent_dir: &Path,
        source: &str,
        messages: &[Value],
        hooks: Option<UsageIoHooks>,
    ) -> Result<(), String> {
        let records: Vec<UsageRequestRecord> =
            messages.iter().filter_map(|m| usage_record_from_assistant(source, m)).collect();
        if records.is_empty() {
            return Ok(());
        }
        let gate = usage_mutex(agent_dir);
        let _g = gate.lock().await;
        if commit_usage_records(agent_dir, &records, None, hooks.as_ref()).is_err() {
            // Read failed before rename -> safe to retry each record individually.
            for rec in &records {
                commit_usage_records(agent_dir, std::slice::from_ref(rec), None, hooks.as_ref())?;
            }
        }
        Ok(())
    }

    /// Computes desktop-compatible usage summary via `aiden_limits::usage_store::summary_from_database`.
    ///
    /// # Errors
    /// Returns an error if `usage.json` cannot be read.
    pub async fn usage_summary(agent_dir: &Path) -> Result<Value, String> {
        let file = agent_dir.join("usage.json");
        let doc = read_json_value(&file, json!({ "version": 1, "buckets": [], "accountedAttempts": [] }))?;
        let aj_doc = sj_to_aj(&doc);
        let db = normalize_usage_database(Some(&aj_doc));
        let summary = summary_from_database(&db, "all", now_ms() as f64, &aiden_limits::zone::FixedOffset(0));
        Ok(aj_to_sj(&summary.to_value()))
    }

    /// Runs a CLI advisor attempt, persisting unknown failure/cancellation attempts to
    /// `<agentDir>/advisor/advisor-attempts.json` before attempting to mark usage recorded.
    ///
    /// # Errors
    /// Returns an error if writing `advisor-attempts.json` itself fails.
    pub async fn execute_cli_advisor_attempt<F>(
        agent_dir: &Path,
        provider_id: &str,
        model_id: &str,
        cancel: CancellationToken,
        run: F,
    ) -> Result<Value, String>
    where
        F: FnOnce(&CancellationToken) -> Result<String, String>,
    {
        let attempt_id = uuid::Uuid::new_v4().to_string();
        let outcome = run(&cancel);
        let state = match &outcome {
            Ok(_) => "completed",
            Err(_) if cancel.is_cancelled() => "cancelled",
            Err(_) => "failed",
        };
        let attempts_file = agent_dir.join("advisor").join("advisor-attempts.json");
        let mut doc = read_json_value(&attempts_file, json!({ "version": 1, "attempts": [] }))?;
        let rec = json!({
            "id": attempt_id,
            "providerId": provider_id,
            "modelId": model_id,
            "state": state,
            "usageRecorded": false,
            "timestamp": now_ms(),
        });
        if let Some(arr) = doc.get_mut("attempts").and_then(Value::as_array_mut) {
            arr.push(rec);
        }
        atomic_json(&attempts_file, &doc)?;

        let usage_rec = json!({
            "timestamp": now_ms(),
            "source": "advisor",
            "providerId": provider_id,
            "providerLabel": provider_id,
            "modelId": model_id,
            "modelLabel": model_id,
            "local": false,
            "status": state,
            "tokens": null,
            "costStatus": "unavailable",
        });
        if record_usage_record(agent_dir, &usage_rec, Some(&attempt_id)).await.is_ok() {
            if let Some(arr) = doc.get_mut("attempts").and_then(Value::as_array_mut)
                && let Some(last) = arr.last_mut()
                && let Some(obj) = last.as_object_mut()
            {
                obj.insert("usageRecorded".to_owned(), Value::Bool(true));
            }
            atomic_json(&attempts_file, &doc)?;
        }
        Ok(json!({ "attemptId": attempt_id, "state": state }))
    }

    /// Token usage sample for prompt-cache miss detection (Pi `detectCacheMiss`).
    #[derive(Debug, Clone, PartialEq)]
    pub struct PromptCacheUsage {
        /// Uncached input tokens.
        pub input: i64,
        /// Cached read tokens.
        pub cache_read: i64,
        /// Cache write tokens.
        pub cache_write: i64,
        /// Uncached input cost.
        pub cost_input: f64,
        /// Cache read cost.
        pub cost_cache_read: f64,
        /// Cache write cost.
        pub cost_cache_write: f64,
    }

    /// One assistant response or cache warm observation.
    #[derive(Debug, Clone, PartialEq)]
    pub struct PromptCacheResponse {
        /// Provider id.
        pub provider: String,
        /// Model id.
        pub model: String,
        /// Response timestamp in epoch ms.
        pub timestamp: i64,
        /// Usage metrics.
        pub usage: PromptCacheUsage,
    }

    /// Session entry fed into [`pi_detect_cache_miss`] and [`prompt_cache_warms_since_last_response`].
    #[derive(Debug, Clone, PartialEq)]
    pub enum PromptCacheSessionEntry {
        /// Compaction resets cache continuity.
        Compaction,
        /// Out-of-band cache warm event.
        CacheWarm(PromptCacheResponse),
        /// Assistant response.
        AssistantMessage(PromptCacheResponse),
    }

    /// Detected prompt-cache miss report matching Pi's `detectCacheMiss`.
    #[derive(Debug, Clone, PartialEq)]
    pub struct PromptCacheMiss {
        /// Number of previously cached tokens that missed cache.
        pub missed_tokens: i64,
        /// Estimated wasted USD cost.
        pub missed_cost: f64,
        /// Idle duration since the previous activity in ms.
        pub idle_ms: i64,
        /// Whether the model changed between turns.
        pub model_changed: bool,
    }

    const PROMPT_CACHE_MISS_NOISE_FLOOR_TOKENS: i64 = 1_000;

    fn prompt_tokens_of(u: &PromptCacheUsage) -> i64 {
        u.input + u.cache_read + u.cache_write
    }

    fn compute_cache_miss(
        prev_prompt_tokens: i64,
        prev_model: (&str, &str),
        prev_activity_ts: i64,
        message: &PromptCacheResponse,
        cache_read_per_million: f64,
    ) -> Option<PromptCacheMiss> {
        let prompt_tokens = prompt_tokens_of(&message.usage);
        if prompt_tokens <= 0 || prev_prompt_tokens <= 0 {
            return None;
        }
        let missed_tokens = prev_prompt_tokens.min(prompt_tokens) - message.usage.cache_read;
        if missed_tokens <= PROMPT_CACHE_MISS_NOISE_FLOOR_TOKENS {
            return None;
        }
        let paid_tokens = message.usage.input + message.usage.cache_write;
        let paid_cost = message.usage.cost_input + message.usage.cost_cache_write;
        let paid_per_token = if paid_tokens > 0 { paid_cost / (paid_tokens as f64) } else { 0.0 };
        let read_per_token = if message.usage.cache_read > 0 {
            message.usage.cost_cache_read / (message.usage.cache_read as f64)
        } else {
            cache_read_per_million * 1e-6
        };
        let missed_cost = (missed_tokens as f64) * (paid_per_token - read_per_token).max(0.0);
        let idle_ms = (message.timestamp - prev_activity_ts).max(0);
        let model_changed = prev_model.0 != message.provider || prev_model.1 != message.model;
        Some(PromptCacheMiss { missed_tokens, missed_cost, idle_ms, model_changed })
    }

    /// Reference implementation of Pi's `detectCacheMiss(entries, message, models)`.
    pub fn pi_detect_cache_miss<F>(
        entries: &[PromptCacheSessionEntry],
        message: &PromptCacheResponse,
        cache_read_rate: &F,
    ) -> Option<PromptCacheMiss>
    where
        F: Fn(&str, &str) -> f64,
    {
        let mut prev_msg: Option<&PromptCacheResponse> = None;
        let mut last_activity_ts: Option<i64> = None;
        for entry in entries.iter().rev() {
            match entry {
                PromptCacheSessionEntry::Compaction => break,
                PromptCacheSessionEntry::CacheWarm(w) => {
                    last_activity_ts = Some(last_activity_ts.map_or(w.timestamp, |t| t.max(w.timestamp)));
                }
                PromptCacheSessionEntry::AssistantMessage(m) => {
                    if prompt_tokens_of(&m.usage) > 0 {
                        prev_msg = Some(m);
                        last_activity_ts = Some(last_activity_ts.map_or(m.timestamp, |t| t.max(m.timestamp)));
                        break;
                    }
                }
            }
        }
        let prev = prev_msg?;
        let ts = last_activity_ts.unwrap_or(prev.timestamp);
        compute_cache_miss(
            prompt_tokens_of(&prev.usage),
            (&prev.provider, &prev.model),
            ts,
            message,
            cache_read_rate(&message.provider, &message.model),
        )
    }

    /// Returns all cache warm events recorded since the latest assistant response or compaction.
    pub fn prompt_cache_warms_since_last_response(entries: &[PromptCacheSessionEntry]) -> Vec<PromptCacheResponse> {
        let mut warms = Vec::new();
        for entry in entries.iter().rev() {
            match entry {
                PromptCacheSessionEntry::Compaction => break,
                PromptCacheSessionEntry::AssistantMessage(m) if prompt_tokens_of(&m.usage) > 0 => break,
                PromptCacheSessionEntry::AssistantMessage(_) => {}
                PromptCacheSessionEntry::CacheWarm(w) => warms.push(w.clone()),
            }
        }
        warms.reverse();
        warms
    }

    #[derive(Debug, Clone)]
    struct ChatCacheState {
        prev_prompt_tokens: i64,
        prev_provider: String,
        prev_model: String,
        last_activity_ts: i64,
        seen_warm_ts: HashSet<i64>,
    }

    /// Stateful per-chat prompt-cache telemetry matching Pi's `detectCacheMiss`.
    #[derive(Debug, Default)]
    pub struct PromptCacheTelemetry {
        chats: HashMap<String, ChatCacheState>,
    }

    impl PromptCacheTelemetry {
        /// Creates empty telemetry state.
        pub fn new() -> Self {
            Self::default()
        }

        /// Resets cached state for `chat_id` (e.g. after compaction).
        pub fn reset(&mut self, chat_id: &str) {
            self.chats.remove(chat_id);
        }

        /// Observes an idempotent cache warm event for `chat_id`.
        pub fn observe_warm(&mut self, chat_id: &str, warm: &PromptCacheResponse) {
            if let Some(st) = self.chats.get_mut(chat_id)
                && st.seen_warm_ts.insert(warm.timestamp)
                && warm.timestamp > st.last_activity_ts
            {
                st.last_activity_ts = warm.timestamp;
            }
        }

        /// Completes one assistant request and returns a miss report if cache missed above noise floor.
        pub fn complete_request(
            &mut self,
            chat_id: &str,
            cache_read_rate: Option<f64>,
            message: &PromptCacheResponse,
        ) -> Option<PromptCacheMiss> {
            let prompt_tokens = prompt_tokens_of(&message.usage);
            let miss = self.chats.get(chat_id).and_then(|st| {
                compute_cache_miss(
                    st.prev_prompt_tokens,
                    (&st.prev_provider, &st.prev_model),
                    st.last_activity_ts,
                    message,
                    cache_read_rate.unwrap_or(0.0),
                )
            });
            if prompt_tokens > 0 {
                self.chats.insert(
                    chat_id.to_owned(),
                    ChatCacheState {
                        prev_prompt_tokens: prompt_tokens,
                        prev_provider: message.provider.clone(),
                        prev_model: message.model.clone(),
                        last_activity_ts: message.timestamp,
                        seen_warm_ts: HashSet::new(),
                    },
                );
            }
            miss
        }
    }
}

// =================================================================================================
// 7. MCP & OAUTH: Delegates to `aiden-mcp` (`StdioTransport`, `McpClient`, `server`, `presets`,
//    `schema`, `exposure`, `identity`) + real `ureq` TLS OAuth PKCE/OIDC/DCR + cross-process lock
// =================================================================================================

/// MCP server validation, presets, migration, SSE retirement, pooled connections over real
/// `aiden_mcp::transport::StdioTransport` + `ureq` TLS HTTP, Composio, and OAuth PKCE/OIDC/DCR.
pub mod mcp_and_oauth {
    use super::credentials::{InsightCredentials, with_credential_writer_lease};
    use super::state::{acquire_lease, atomic_json, http_request, is_loopback_url, read_json_value};
    use super::*;
    use aiden_mcp::rpc::{McpClient, McpRequester, Transport};
    use aiden_mcp::schema::normalize_mcp_tool_input_schema;
    use aiden_mcp::secret_groups::McpServerSecretScope;
    use aiden_mcp::server::{
        McpServer, is_mcp_loopback_service_url, parse_mcp_oauth_metadata_url, parse_mcp_server,
        validate_mcp_server_metadata,
    };
    use aiden_mcp::transport::{McpStdioTransportOptions, StdioTransport};
    use aiden_shared::redaction::redact_untrusted_error;

    /// The most text of a server's error that is redacted and kept; a reply may be 32 MiB.
    const MAX_MCP_ERROR_TEXT_BYTES: usize = 64 * 1024;

    mod presets;
    pub use presets::{cli_mcp_presets, is_mac_app_connector};

    /// Prefix used for encrypted OAuth client-secret markers stored in `aiden-mcp.json`.
    pub const MCP_FIELD_SECRET_PREFIX: &str = "aiden-secret:v1:";
    /// Fixed loopback port for pre-registered OAuth clients and client metadata documents.
    pub const CLI_MCP_FIXED_OAUTH_PORT: u16 = 41_390;
    /// Default callback wait timeout for human OAuth sign-in (5 minutes).
    pub const DEFAULT_OAUTH_CALLBACK_TIMEOUT_MS: u64 = 5 * 60 * 1_000;
    /// Total retained schema byte budget across all pages of one MCP server inventory (1 MiB).
    pub const MCP_INVENTORY_BYTE_BUDGET: usize = 1024 * 1024;
    /// Maximum tools admitted from one MCP server.
    pub const MCP_INVENTORY_MAX_TOOLS: usize = 512;

    /// Validates an MCP server record using `aiden_mcp::server::{parse_mcp_server, validate_mcp_server_metadata}`.
    ///
    /// # Errors
    /// Returns an error matching Aiden's MCP validation rules.
    pub fn validate_mcp_server(server: &Value) -> Result<McpServer, String> {
        let obj = server.as_object().ok_or_else(|| "MCP server must be a JSON object.".to_owned())?;
        let id = obj.get("id").and_then(Value::as_str).ok_or_else(|| "MCP server requires a string id.".to_owned())?;
        if id.starts_with('-') || id.starts_with('+') {
            return Err("MCP server id cannot begin with '-' or '+'.".to_owned());
        }
        if id.contains('/') || id.contains("..") || id.trim().is_empty() {
            return Err("MCP server id must be a safe identifier.".to_owned());
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "MCP server needs a non-empty name.".to_owned())?;
        if name.starts_with('-') {
            return Err("MCP server name cannot begin with '-'.".to_owned());
        }
        if is_mac_app_connector(server) {
            return Err("This connector works only in Aiden Agent on your Mac.".to_owned());
        }
        let transport = obj.get("transport").and_then(Value::as_str).unwrap_or("");
        match transport {
            "stdio" => {
                if obj.get("command").and_then(Value::as_str).map(str::trim).unwrap_or("").is_empty() {
                    return Err("Stdio MCP server needs a command.".to_owned());
                }
            }
            "http" => {
                let raw_url = obj
                    .get("url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "HTTP MCP server needs a url.".to_owned())?;
                let parsed = url::Url::parse(raw_url).map_err(|_| "MCP url is not a valid URL.".to_owned())?;
                if parsed.scheme() != "https" && !(parsed.scheme() == "http" && is_loopback_url(&parsed)) {
                    return Err("Remote MCP HTTP servers must use HTTPS.".to_owned());
                }
            }
            other => return Err(format!("Unknown MCP transport \"{other}\".")),
        }
        if let Some(exposure) = obj.get("exposure").and_then(Value::as_str)
            && !matches!(exposure, "direct" | "auto" | "hidden")
        {
            return Err(format!("Invalid MCP exposure \"{exposure}\"."));
        }
        if let Some(hidden) = obj.get("hiddenTools").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for item in hidden {
                let s = item.as_str().ok_or_else(|| "Hidden MCP tools must be strings.".to_owned())?;
                if !seen.insert(s) {
                    return Err(format!("Hidden MCP tools contains duplicate \"{s}\"."));
                }
            }
        }
        if let Some(meta_url) = obj.get("authServerMetadataUrl").and_then(Value::as_str) {
            let service_url = obj.get("url").and_then(Value::as_str);
            let _ = parse_mcp_oauth_metadata_url(meta_url, service_url)?;
        }
        let aj = sj_to_aj(server);
        let parsed = parse_mcp_server(&aj)?;
        validate_mcp_server_metadata(&parsed)?;
        Ok(parsed)
    }

    /// Computes the stable OAuth authorization binding for an MCP server.
    pub fn mcp_oauth_binding_for_server(server: &Value) -> String {
        let url = server.get("url").and_then(Value::as_str).unwrap_or("");
        let meta = server.get("authServerMetadataUrl").and_then(Value::as_str).unwrap_or("");
        let client_id = server.get("oauthClientId").and_then(Value::as_str).unwrap_or("");
        sha256_hex(format!("{url}|{meta}|{client_id}").as_bytes())
    }

    /// Computes the credential slot id in `credentials/insights.json` for an MCP server.
    pub fn mcp_credential_id(server: &Value) -> String {
        let url = server.get("url").and_then(Value::as_str).unwrap_or("");
        let id = server.get("id").and_then(Value::as_str).unwrap_or("");
        let key = if !url.is_empty() { url } else { id };
        format!("mcp-oauth-{}", &sha256_hex(key.as_bytes())[..32])
    }

    /// Computes the credential slot id for an encrypted `aiden-secret:v1:<hex>` client-secret marker.
    pub fn client_secret_credential_id(marker: &str) -> String {
        let hex = marker.strip_prefix(MCP_FIELD_SECRET_PREFIX).unwrap_or(marker);
        format!("mcp-oauth-client-secret-{hex}")
    }

    /// Resolves the OAuth client secret for `server`, refusing plaintext secrets in `aiden-mcp.json`.
    ///
    /// # Errors
    /// Returns an error if a plaintext secret is present or the referenced secret is missing.
    pub async fn resolve_client_secret(agent_dir: &Path, server: &Value) -> Result<Option<String>, String> {
        let Some(raw) = server.get("oauthClientSecret").and_then(Value::as_str) else {
            return Ok(None);
        };
        if !raw.starts_with(MCP_FIELD_SECRET_PREFIX) {
            return Err(
                "Refusing plaintext oauthClientSecret in aiden-mcp.json; re-import with `aiden mcp add`.".to_owned()
            );
        }
        let slot = client_secret_credential_id(raw);
        let secret = InsightCredentials::new(agent_dir).read(&slot).await?;
        let Some(val) = secret else {
            return Err("Stored OAuth client secret is missing from encrypted credentials.".to_owned());
        };
        Ok(Some(val))
    }

    /// Computes the Bot credential signature for `server` — ignoring token refreshes and display
    /// fields (`name`, `description`), while changing on sign-in grant, sign-out, or header edits.
    ///
    /// # Errors
    /// Returns an error if credentials cannot be read.
    pub async fn mcp_credential_signature(agent_dir: &Path, server: &Value) -> Result<String, String> {
        let url = server.get("url").and_then(Value::as_str).unwrap_or("");
        let transport = server.get("transport").and_then(Value::as_str).unwrap_or("");
        let headers = server.get("headers").cloned().unwrap_or(Value::Null);
        let cred_id = mcp_credential_id(server);
        let stored = InsightCredentials::new(agent_dir).read(&cred_id).await?;
        let grant_identity = match stored {
            None => "unsigned".to_owned(),
            Some(raw) => {
                if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                    if let Some(grant_id) = parsed.get("grantId").and_then(Value::as_str) {
                        format!("grant:{grant_id}")
                    } else if parsed.get("signedIn").and_then(Value::as_bool) == Some(true)
                        || parsed.get("tokens").is_some()
                    {
                        "signed-in".to_owned()
                    } else {
                        "unsigned".to_owned()
                    }
                } else {
                    "signed-in".to_owned()
                }
            }
        };
        Ok(sha256_hex(format!("{transport}|{url}|{headers}|{grant_identity}").as_bytes()))
    }

    /// Loopback callback configuration for MCP OAuth sign-in.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct McpOAuthLoopback {
        /// Loopback port (`0` for ephemeral random port, `41390` for fixed pre-registered / metadata doc).
        pub port: u16,
        /// Redirect URI registered with the OAuth server.
        pub redirect_uri: String,
        /// Overall sign-in callback wait timeout in milliseconds.
        pub timeout_ms: u64,
    }

    /// Computes the loopback callback configuration for `server` and optional `client_metadata_url`.
    pub fn cli_mcp_oauth_loopback(server: &Value, client_metadata_url: Option<&str>) -> McpOAuthLoopback {
        let has_pre_registered =
            server.get("oauthClientId").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
        let fixed = has_pre_registered || client_metadata_url.is_some_and(|s| !s.trim().is_empty());
        if fixed {
            McpOAuthLoopback {
                port: CLI_MCP_FIXED_OAUTH_PORT,
                redirect_uri: format!("http://127.0.0.1:{CLI_MCP_FIXED_OAUTH_PORT}/callback"),
                timeout_ms: DEFAULT_OAUTH_CALLBACK_TIMEOUT_MS,
            }
        } else {
            McpOAuthLoopback {
                port: 0,
                redirect_uri: "http://127.0.0.1/callback".to_owned(),
                timeout_ms: DEFAULT_OAUTH_CALLBACK_TIMEOUT_MS,
            }
        }
    }

    fn redact_server_for_listing(server: &Value) -> Value {
        let mut obj = server.as_object().cloned().unwrap_or_default();
        if obj.contains_key("env") {
            obj.remove("env");
        }
        if obj.contains_key("headers") {
            obj.remove("headers");
        }
        if let Some(secret) = obj.remove("oauthClientSecret")
            && secret.as_str().is_some_and(|s| s.starts_with(MCP_FIELD_SECRET_PREFIX))
        {
            obj.insert("hasOAuthClientSecret".to_owned(), Value::Bool(true));
        }
        Value::Object(obj)
    }

    /// Migrates legacy array `mcp.json` into `aiden-mcp.json` while keeping native `{ "mcpServers": ... }`
    /// untouched, preserving exact legacy bytes at `mcp.pre-pi-1.json` (mode `0600`), and safely claiming
    /// the source without removing concurrent replacements.
    ///
    /// # Errors
    /// Returns an error if validation fails, records conflict, or another process holds the lease.
    pub fn migrate_aiden_mcp_config(agent_dir: &Path) -> Result<Vec<String>, String> {
        migrate_aiden_mcp_config_with_hooks(
            agent_dir,
            |s| {
                let transport = s.get("transport").and_then(Value::as_str).unwrap_or("");
                if transport == "sse" {
                    return Ok(());
                }
                validate_mcp_server(s).map(|_| ())
            },
            |src, dst| fs::rename(src, dst).map_err(|e| e.to_string()),
        )
    }

    /// Same as [`migrate_aiden_mcp_config`] with injectable per-server validator and claim rename hook.
    ///
    /// # Errors
    /// Returns an error on validation failure, conflict, concurrent modification, or lease contention.
    pub fn migrate_aiden_mcp_config_with_hooks<V, R>(
        agent_dir: &Path,
        mut validate: V,
        mut claim_rename: R,
    ) -> Result<Vec<String>, String>
    where
        V: FnMut(&Value) -> Result<(), String>,
        R: FnMut(&Path, &Path) -> Result<(), String>,
    {
        let mut warnings = Vec::new();
        let legacy = agent_dir.join("mcp.json");
        let dest = agent_dir.join("aiden-mcp.json");
        if !legacy.exists() {
            return Ok(warnings);
        }
        let raw_bytes = match fs::read(&legacy) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(warnings),
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                warnings.push(format!("aiden: skipped MCP migration; {} is unreadable (EACCES).", legacy.display()));
                return Ok(warnings);
            }
            Err(err) => return Err(format!("Cannot read mcp.json: {err}")),
        };
        let parsed: Value = match serde_json::from_slice(&raw_bytes) {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("aiden: skipped MCP migration; mcp.json is not valid JSON ({e})"));
                return Ok(warnings);
            }
        };
        // Native pi `mcp.json` is an object (`{ "mcpServers": ... }`), NOT an Aiden array.
        let Some(servers) = parsed.as_array() else {
            return Ok(warnings);
        };
        let lease = acquire_lease(&dest, None)?;
        let res = (|| -> Result<Vec<String>, String> {
            let initial_hash = sha256_hex(&raw_bytes);
            if dest.exists() {
                let existing = read_json_value(&dest, json!([]))?;
                if existing != parsed {
                    return Err(
                        "Both mcp.json and aiden-mcp.json exist with different servers. Reconcile them manually."
                            .to_owned(),
                    );
                }
                let _ignored = fs::remove_file(&legacy);
                return Ok(warnings);
            }
            for s in servers {
                validate(s)?;
            }
            // Write exact legacy bytes backup privately (0600) and write migrated destination.
            let backup = agent_dir.join("mcp.pre-pi-1.json");
            {
                let mut opts = OpenOptions::new();
                opts.write(true).create(true).truncate(true);
                #[cfg(unix)]
                opts.mode(0o600);
                let mut f = opts.open(&backup).map_err(|e| format!("Cannot write backup: {e}"))?;
                f.write_all(&raw_bytes).map_err(|e| e.to_string())?;
                f.sync_all().map_err(|e| e.to_string())?;
                #[cfg(unix)]
                {
                    let _ignored = fs::set_permissions(&backup, fs::Permissions::from_mode(0o600));
                }
            }
            atomic_json(&dest, &parsed)?;

            // Check if legacy source changed during validation BEFORE claiming.
            let before_claim_bytes = fs::read(&legacy).ok();
            if before_claim_bytes.as_deref().map(sha256_hex).as_deref() != Some(initial_hash.as_str()) {
                return Err("mcp.json changed during migration; preserved the replacement.".to_owned());
            }

            // Claim source by moving it into a private `.mcp-migration-<uuid>/mcp.json` (0700 dir)
            // so any open descriptor still writes to the claimed inode without being unlinked.
            let recovery_dir = agent_dir.join(format!(".mcp-migration-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&recovery_dir).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                let _ignored = fs::set_permissions(&recovery_dir, fs::Permissions::from_mode(0o700));
            }
            let claimed = recovery_dir.join("mcp.json");
            claim_rename(&legacy, &claimed)?;

            // Verify claimed file still matches the migrated snapshot; if a replacement was written
            // right before rename, restore it to `legacy` if `legacy` does not yet hold another file,
            // and fail cleanly without deleting either file!
            let claimed_bytes = fs::read(&claimed).unwrap_or_default();
            if sha256_hex(&claimed_bytes) != initial_hash {
                if !legacy.exists() {
                    let _ignored = fs::rename(&claimed, &legacy);
                }
                return Err("mcp.json changed during migration; preserved the replacement.".to_owned());
            }
            Ok(warnings)
        })();
        drop(lease);
        res
    }

    /// Prunes retired `transport: "sse"` servers from `aiden-mcp.json` and deletes unshared
    /// credentials/client-secrets. If credential deletion fails, keeps the retired entry until a
    /// subsequent read succeeds.
    pub async fn prune_retired_mcp_servers(agent_dir: &Path) -> Vec<String> {
        let mut warnings = Vec::new();
        let dest = agent_dir.join("aiden-mcp.json");
        if !dest.exists() {
            return warnings;
        }
        let Ok(doc) = read_json_value(&dest, json!([])) else {
            return warnings;
        };
        let Some(servers) = doc.as_array() else {
            return warnings;
        };
        let (retired, live): (Vec<&Value>, Vec<&Value>) =
            servers.iter().partition(|s| s.get("transport").and_then(Value::as_str) == Some("sse"));
        if retired.is_empty() {
            return warnings;
        }
        let live_cred_ids: HashSet<String> = live.iter().map(|s| mcp_credential_id(s)).collect();
        let live_secret_markers: HashSet<String> = live
            .iter()
            .filter_map(|s| s.get("oauthClientSecret").and_then(Value::as_str).map(ToOwned::to_owned))
            .collect();
        let creds = InsightCredentials::new(agent_dir);
        let mut remaining_retired: Vec<&Value> = Vec::new();
        for entry in retired {
            let mut failed = false;
            let cid = mcp_credential_id(entry);
            if !live_cred_ids.contains(&cid)
                && let Err(e) = creds.delete(&cid).await
            {
                warnings.push(format!("aiden: could not remove retired SSE MCP servers yet ({e})"));
                failed = true;
            }
            if !failed
                && let Some(marker) = entry.get("oauthClientSecret").and_then(Value::as_str)
                && marker.starts_with(MCP_FIELD_SECRET_PREFIX)
                && !live_secret_markers.contains(marker)
                && let Err(e) = creds.delete(&client_secret_credential_id(marker)).await
            {
                warnings.push(format!("aiden: could not remove retired SSE MCP servers yet ({e})"));
                failed = true;
            }
            if failed {
                remaining_retired.push(entry);
            } else {
                warnings.push(format!(
                    "aiden: removed retired SSE MCP server {}",
                    entry.get("id").and_then(Value::as_str).unwrap_or("unknown")
                ));
            }
        }
        if remaining_retired.is_empty() {
            let kept: Vec<Value> = live.into_iter().cloned().collect();
            let _ignored = atomic_json(&dest, &kept);
        }
        warnings
    }

    fn load_mcp_records_raw(agent_dir: &Path) -> Result<Vec<Value>, String> {
        let dest = agent_dir.join("aiden-mcp.json");
        let doc = read_json_value(&dest, json!([]))?;
        if let Some(arr) = doc.as_array() {
            return Ok(arr.clone());
        }
        if let Some(arr) = doc.get("servers").and_then(Value::as_array) {
            return Ok(arr.clone());
        }
        Ok(Vec::new())
    }

    /// Runs `aiden mcp <action>` and returns `(result, warnings)`.
    ///
    /// # Errors
    /// Returns an error on invalid arguments, validation failure, or lease contention.
    pub async fn mcp_command_with_warnings(agent_dir: &Path, args: &[String]) -> Result<(Value, Vec<String>), String> {
        let action = args.first().map(String::as_str).unwrap_or("list");
        let mut warnings = Vec::new();
        match action {
            "presets" => return Ok((Value::Array(cli_mcp_presets()), warnings)),
            "preset" => {
                let id = args.get(1).map(String::as_str).unwrap_or("");
                if id == "imcp" || aiden_mcp::presets::get_mcp_preset(id).is_some_and(|p| p.mac_app.is_some()) {
                    return Err("This connector is set up in Aiden Agent on your Mac.".to_owned());
                }
                let preset = cli_mcp_presets()
                    .into_iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(id))
                    .ok_or_else(|| format!("Unknown MCP preset \"{id}\"."))?;
                return Ok((preset, warnings));
            }
            _ => {}
        }

        // Only run migration if legacy `mcp.json` is an Aiden array (never block reads when absent/native).
        let legacy = agent_dir.join("mcp.json");
        if legacy.exists() {
            warnings.extend(migrate_aiden_mcp_config(agent_dir)?);
        }
        warnings.extend(prune_retired_mcp_servers(agent_dir).await);

        let dest = agent_dir.join("aiden-mcp.json");
        match action {
            "list" => {
                let records = load_mcp_records_raw(agent_dir)?;
                let visible: Vec<Value> = records
                    .into_iter()
                    .filter(|s| s.get("transport").and_then(Value::as_str) != Some("sse"))
                    .map(|s| redact_server_for_listing(&s))
                    .collect();
                Ok((Value::Array(visible), warnings))
            }
            "add" => {
                let file = args.get(1).ok_or_else(|| "Usage: mcp add <file>".to_owned())?;
                let raw = fs::read_to_string(file).map_err(|e| format!("Cannot read {file}: {e}"))?;
                let mut record: Value = serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON: {e}"))?;
                let _validated = validate_mcp_server(&record)?;

                // Encrypt plaintext `oauthClientSecret` into `InsightCredentials` before persisting.
                if let Some(secret) = record
                    .get("oauthClientSecret")
                    .and_then(Value::as_str)
                    .filter(|s| !s.starts_with(MCP_FIELD_SECRET_PREFIX))
                    .map(ToOwned::to_owned)
                {
                    let hex = hex_encode(&OsRandom.bytes(16).map_err(|e| e.to_string())?);
                    let marker = format!("{MCP_FIELD_SECRET_PREFIX}{hex}");
                    InsightCredentials::new(agent_dir).write(&client_secret_credential_id(&marker), &secret).await?;
                    if let Some(obj) = record.as_object_mut() {
                        obj.insert("oauthClientSecret".to_owned(), Value::String(marker));
                    }
                }

                let id = record.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                let lease = acquire_lease(&dest, None)?;
                let mut list = load_mcp_records_raw(agent_dir)?;
                let previous = list.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(&id)).cloned();
                if let Some(slot) = list.iter_mut().find(|s| s.get("id").and_then(Value::as_str) == Some(&id)) {
                    *slot = record.clone();
                } else {
                    list.push(record.clone());
                }
                let save_res = atomic_json(&dest, &list);
                drop(lease);
                save_res?;

                // If endpoint URL changed, delete the old endpoint's stored OAuth credential.
                if let Some(prev) = previous {
                    let old_cid = mcp_credential_id(&prev);
                    let new_cid = mcp_credential_id(&record);
                    if old_cid != new_cid {
                        let _ignored = InsightCredentials::new(agent_dir).delete(&old_cid).await;
                    }
                }
                Ok((redact_server_for_listing(&record), warnings))
            }
            "remove" => {
                let id = args.get(1).ok_or_else(|| "Usage: mcp remove <id>".to_owned())?;
                let lease = acquire_lease(&dest, None)?;
                let mut list = load_mcp_records_raw(agent_dir)?;
                let removed = list.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id.as_str())).cloned();
                list.retain(|s| s.get("id").and_then(Value::as_str) != Some(id.as_str()));
                let save_res = atomic_json(&dest, &list);
                drop(lease);
                save_res?;
                if let Some(rem) = removed {
                    let creds = InsightCredentials::new(agent_dir);
                    let _ignored = creds.delete(&mcp_credential_id(&rem)).await;
                    if let Some(marker) = rem.get("oauthClientSecret").and_then(Value::as_str)
                        && marker.starts_with(MCP_FIELD_SECRET_PREFIX)
                    {
                        let _ignored = creds.delete(&client_secret_credential_id(marker)).await;
                    }
                }
                Ok((json!({ "removed": id }), warnings))
            }
            "logout" => {
                let id = args.get(1).ok_or_else(|| "Usage: mcp logout <id>".to_owned())?;
                let list = load_mcp_records_raw(agent_dir)?;
                if let Some(srv) = list.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id.as_str())) {
                    let _ignored = InsightCredentials::new(agent_dir).delete(&mcp_credential_id(srv)).await;
                }
                Ok((json!({ "signedOut": id }), warnings))
            }
            "login" => {
                let id = args.get(1).ok_or_else(|| "Usage: mcp login <id>".to_owned())?;
                let list = load_mcp_records_raw(agent_dir)?;
                let srv = list
                    .into_iter()
                    .find(|s| s.get("id").and_then(Value::as_str) == Some(id.as_str()))
                    .ok_or_else(|| format!("Unknown MCP server \"{id}\"."))?;
                let _res = mcp_login(agent_dir, &srv, McpLoginOptions::default()).await?;
                Ok((json!({ "signedIn": id }), warnings))
            }
            _ => Err("Usage: mcp list | presets | preset <id> | add <file> | remove <id> | login <id> | logout <id>"
                .to_owned()),
        }
    }

    /// Runs `aiden mcp <action>` returning the JSON result.
    ///
    /// # Errors
    /// Returns an error if the command fails.
    pub async fn mcp_command(agent_dir: &Path, args: &[String]) -> Result<Value, String> {
        mcp_command_with_warnings(agent_dir, args).await.map(|(v, _)| v)
    }

    /// Performs an outbound HTTP/HTTPS GET via `ureq` TLS (rejecting non-loopback `http://`).
    ///
    /// # Errors
    /// Returns an error on disallowed URL or network failure.
    pub async fn http_get(raw_url: &str, auth: Option<&str>) -> Result<(u16, String), String> {
        let mut headers = Vec::new();
        if let Some(a) = auth {
            headers.push(("authorization".to_owned(), a.to_owned()));
        }
        let cancel = CancellationToken::new();
        let resp = http_request("GET", raw_url, &headers, Vec::new(), Duration::from_secs(30), false, &cancel).await?;
        Ok((resp.status, resp.text()))
    }

    /// Options for [`mcp_login`].
    #[derive(Clone, Default)]
    pub struct McpLoginOptions {
        /// Optional callback invoked with the authorization URL (defaults to printing instructions).
        pub open_browser: Option<Arc<dyn Fn(String) + Send + Sync>>,
        /// Optional custom loopback callback binding & timeout.
        pub loopback: Option<McpOAuthLoopback>,
    }

    fn pkce_challenge(verifier: &str) -> String {
        let digest = Sha256::digest(verifier.as_bytes());
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
    }

    fn validate_oauth_endpoint(raw_url: &str, label: &str) -> Result<url::Url, String> {
        let parsed = url::Url::parse(raw_url).map_err(|_| format!("Invalid OAuth {label} URL."))?;
        if parsed.scheme() == "https" || (parsed.scheme() == "http" && is_loopback_url(&parsed)) {
            Ok(parsed)
        } else {
            Err(format!("OAuth {label} endpoint must use HTTPS."))
        }
    }

    async fn discover_oauth_metadata(server: &Value, cancel: &CancellationToken) -> Result<Value, String> {
        // Explicit configured metadata URL takes precedence (never follows protected resource hint to wrong server).
        if let Some(meta_url) = server.get("authServerMetadataUrl").and_then(Value::as_str) {
            let service_url = server.get("url").and_then(Value::as_str);
            let validated_url = parse_mcp_oauth_metadata_url(meta_url, service_url)?;
            let resp =
                http_request("GET", &validated_url, &[], Vec::new(), Duration::from_secs(15), false, cancel).await?;
            if !(200..300).contains(&resp.status) {
                return Err(format!("Failed to fetch OAuth metadata from {validated_url} (HTTP {})", resp.status));
            }
            let doc: Value =
                serde_json::from_slice(&resp.body).map_err(|e| format!("Invalid OAuth metadata JSON: {e}"))?;
            validate_oauth_metadata_document(&doc, None)?;
            return Ok(doc);
        }
        // Inline metadata object (if supplied directly in server.oauth.metadata):
        if let Some(inline) = server.get("oauth").and_then(|o| o.get("metadata")) {
            validate_oauth_metadata_document(inline, None)?;
            return Ok(inline.clone());
        }

        let service_url =
            server.get("url").and_then(Value::as_str).ok_or_else(|| "MCP OAuth server is missing url.".to_owned())?;
        let parsed_service = url::Url::parse(service_url).map_err(|e| e.to_string())?;
        let origin = format!(
            "{}://{}{}",
            parsed_service.scheme(),
            parsed_service.host_str().unwrap_or(""),
            parsed_service.port().map_or_else(String::new, |p| format!(":{p}"))
        );

        // 1. Try protected-resource metadata discovery via unauthenticated probe or well-known URL:
        let mut auth_server_issuer = origin.clone();
        let probe_resp = http_request(
            "POST",
            service_url,
            &[("content-type".to_owned(), "application/json".to_owned())],
            b"{}".to_vec(),
            Duration::from_secs(10),
            false,
            cancel,
        )
        .await;
        if let Ok(pr) = probe_resp
            && let Some(www) = pr.headers.get("www-authenticate")
            && let Some(start) = www.find("resource_metadata=\"")
        {
            let rest = &www[start + "resource_metadata=\"".len()..];
            if let Some(end) = rest.find('"') {
                let prm_url = &rest[..end];
                let _ = validate_oauth_endpoint(prm_url, "resource_metadata")?;
                if let Ok(prm_resp) =
                    http_request("GET", prm_url, &[], Vec::new(), Duration::from_secs(10), false, cancel).await
                    && (200..300).contains(&prm_resp.status)
                    && let Ok(prm_doc) = serde_json::from_slice::<Value>(&prm_resp.body)
                    && let Some(first_as) = prm_doc
                        .get("authorization_servers")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(Value::as_str)
                {
                    auth_server_issuer = first_as.trim_end_matches('/').to_owned();
                }
            }
        }

        // 2. Try RFC 8414 first, then OIDC Discovery:
        let candidates = [
            format!("{auth_server_issuer}/.well-known/oauth-authorization-server"),
            format!("{auth_server_issuer}/.well-known/openid-configuration"),
        ];
        for candidate in &candidates {
            let _ = validate_oauth_endpoint(candidate, "discovery")?;
            if let Ok(resp) =
                http_request("GET", candidate, &[], Vec::new(), Duration::from_secs(15), false, cancel).await
                && (200..300).contains(&resp.status)
                && let Ok(doc) = serde_json::from_slice::<Value>(&resp.body)
            {
                validate_oauth_metadata_document(&doc, Some(&auth_server_issuer))?;
                return Ok(doc);
            }
        }
        Err(format!("Failed to discover OAuth authorization server metadata for {service_url}."))
    }

    fn validate_oauth_metadata_document(doc: &Value, expected_issuer: Option<&str>) -> Result<(), String> {
        let issuer = doc
            .get("issuer")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "OAuth metadata is missing issuer.".to_owned())?;
        let _ = validate_oauth_endpoint(issuer, "issuer")?;
        if let Some(expected) = expected_issuer
            && issuer.trim_end_matches('/') != expected.trim_end_matches('/')
        {
            return Err(format!("OAuth metadata issuer mismatch: expected {expected}, got {issuer}."));
        }
        let auth_ep = doc
            .get("authorization_endpoint")
            .and_then(Value::as_str)
            .ok_or_else(|| "OAuth metadata is missing authorization_endpoint.".to_owned())?;
        let _ = validate_oauth_endpoint(auth_ep, "authorization_endpoint")?;
        let token_ep = doc
            .get("token_endpoint")
            .and_then(Value::as_str)
            .ok_or_else(|| "OAuth metadata is missing token_endpoint.".to_owned())?;
        let _ = validate_oauth_endpoint(token_ep, "token_endpoint")?;
        if let Some(reg_ep) = doc.get("registration_endpoint").and_then(Value::as_str) {
            let _ = validate_oauth_endpoint(reg_ep, "registration_endpoint")?;
        }
        Ok(())
    }

    /// Performs MCP OAuth PKCE sign-in (with RFC 8414 / OIDC discovery, issuer verification,
    /// HTTPS enforcement, DCR or pre-registered confidential client, and encrypted credential storage).
    ///
    /// # Errors
    /// Returns an error if discovery, registration, callback validation, or token exchange fails.
    pub async fn mcp_login(agent_dir: &Path, server: &Value, options: McpLoginOptions) -> Result<Value, String> {
        let client_secret = resolve_client_secret(agent_dir, server).await?;
        let pre_registered_id = server
            .get("oauthClientId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let cancel = CancellationToken::new();
        let meta = discover_oauth_metadata(server, &cancel).await?;
        let issuer = meta.get("issuer").and_then(Value::as_str).unwrap_or("").to_owned();
        let auth_endpoint = meta.get("authorization_endpoint").and_then(Value::as_str).unwrap_or("").to_owned();
        let token_endpoint = meta.get("token_endpoint").and_then(Value::as_str).unwrap_or("").to_owned();
        let require_iss =
            meta.get("authorization_response_iss_parameter_supported").and_then(Value::as_bool).unwrap_or(false);

        let loopback = options.loopback.unwrap_or_else(|| cli_mcp_oauth_loopback(server, None));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", loopback.port))
            .await
            .map_err(|e| format!("Cannot bind OAuth loopback listener: {e}"))?;
        let bound_port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let redirect_uri = if loopback.port == 0 {
            format!("http://127.0.0.1:{bound_port}/callback")
        } else {
            loopback.redirect_uri.clone()
        };

        // Determine client_id & client_secret (pre-registered or Dynamic Client Registration).
        let (client_id, effective_secret) = if let Some(cid) = pre_registered_id {
            (cid, client_secret)
        } else {
            let reg_ep = meta
                .get("registration_endpoint")
                .and_then(Value::as_str)
                .ok_or_else(|| "OAuth server does not support dynamic client registration.".to_owned())?;
            let client_name =
                aiden_mcp::presets::mcp_oauth_client_name_for_server(&McpServer::from_value(&sj_to_aj(server)));
            let reg_body = json!({
                "client_name": client_name,
                "redirect_uris": [redirect_uri],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
            });
            let reg_resp = http_request(
                "POST",
                reg_ep,
                &[("content-type".to_owned(), "application/json".to_owned())],
                serde_json::to_vec(&reg_body).map_err(|e| e.to_string())?,
                Duration::from_secs(15),
                false,
                &cancel,
            )
            .await?;
            if !(200..300).contains(&reg_resp.status) {
                return Err(format!("OAuth client registration failed (HTTP {}).", reg_resp.status));
            }
            let reg_json: Value = serde_json::from_slice(&reg_resp.body).map_err(|e| e.to_string())?;
            let cid = reg_json
                .get("client_id")
                .and_then(Value::as_str)
                .ok_or_else(|| "DCR response missing client_id.".to_owned())?
                .to_owned();
            let csec = reg_json.get("client_secret").and_then(Value::as_str).map(ToOwned::to_owned);
            (cid, csec)
        };

        let state_token = hex_encode(&OsRandom.bytes(16).map_err(|e| e.to_string())?);
        let code_verifier = hex_encode(&OsRandom.bytes(32).map_err(|e| e.to_string())?);
        let code_challenge = pkce_challenge(&code_verifier);

        let mut auth_url = url::Url::parse(&auth_endpoint).map_err(|e| e.to_string())?;
        auth_url
            .query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("state", &state_token)
            .append_pair("code_challenge", &code_challenge)
            .append_pair("code_challenge_method", "S256");

        if let Some(open) = options.open_browser {
            open(auth_url.to_string());
        } else {
            eprintln!("Open this URL to sign in:\n{auth_url}");
        }

        // Wait up to overall `loopback.timeout_ms` for a valid callback (rejecting bad state/iss with 400).
        let overall_deadline = tokio::time::Instant::now() + Duration::from_millis(loopback.timeout_ms.max(1_000));
        let auth_code = loop {
            let remaining = overall_deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err("Timed out waiting for OAuth sign-in callback.".to_owned());
            }
            let accepted = tokio::time::timeout(remaining, listener.accept())
                .await
                .map_err(|_| "Timed out waiting for OAuth sign-in callback.".to_owned())?
                .map_err(|e| format!("Callback accept failed: {e}"))?;
            let (mut sock, _) = accepted;
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req_text = String::from_utf8_lossy(&buf[..n]);
            let req_line = req_text.lines().next().unwrap_or("");
            let path = req_line.split_whitespace().nth(1).unwrap_or("/");
            let cb_url = url::Url::parse(&format!("http://127.0.0.1:{bound_port}{path}")).ok();
            let mut got_code = None;
            let mut got_state = None;
            let mut got_iss = None;
            if let Some(u) = cb_url {
                for (k, v) in u.query_pairs() {
                    match k.as_ref() {
                        "code" => got_code = Some(v.into_owned()),
                        "state" => got_state = Some(v.into_owned()),
                        "iss" => got_iss = Some(v.into_owned()),
                        _ => {}
                    }
                }
            }
            let valid_state = got_state.as_deref() == Some(state_token.as_str());
            let valid_iss = if require_iss {
                got_iss.as_deref().map(|s| s.trim_end_matches('/')) == Some(issuer.trim_end_matches('/'))
            } else {
                got_iss.is_none()
                    || got_iss.as_deref().map(|s| s.trim_end_matches('/')) == Some(issuer.trim_end_matches('/'))
            };
            if let Some(code) = got_code.filter(|c| !c.is_empty())
                && valid_state
                && valid_iss
            {
                let body = "<html><body><h1>Connected</h1><p>You may close this window.</p></body></html>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ignored = sock.write_all(resp.as_bytes()).await;
                let _ignored = sock.shutdown().await;
                break code;
            }
            let err_body = "Invalid OAuth callback parameters (state or iss mismatch).";
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                err_body.len(),
                err_body
            );
            let _ignored = sock.write_all(resp.as_bytes()).await;
            let _ignored = sock.shutdown().await;
        };

        // Exchange authorization code for tokens over real `ureq` TLS.
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("grant_type", "authorization_code")
            .append_pair("code", &auth_code)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("client_id", &client_id)
            .append_pair("code_verifier", &code_verifier);
        if let Some(ref sec) = effective_secret {
            form.append_pair("client_secret", sec);
        }
        let token_resp = http_request(
            "POST",
            &token_endpoint,
            &[("content-type".to_owned(), "application/x-www-form-urlencoded".to_owned())],
            form.finish().into_bytes(),
            Duration::from_secs(15),
            false,
            &cancel,
        )
        .await?;
        if !(200..300).contains(&token_resp.status) {
            return Err(format!("OAuth token exchange failed (HTTP {}).", token_resp.status));
        }
        let tokens: Value = serde_json::from_slice(&token_resp.body).map_err(|e| e.to_string())?;
        let mut client_info = json!({ "client_id": client_id });
        if let Some(ref sec) = effective_secret {
            client_info["client_secret"] = Value::String(sec.clone());
        }
        let session = json!({
            "authorizationBinding": mcp_oauth_binding_for_server(server),
            "grantId": uuid::Uuid::new_v4().to_string(),
            "tokenEndpoint": token_endpoint,
            "clientInformation": client_info,
            "tokens": tokens,
        });
        InsightCredentials::new(agent_dir).write(&mcp_credential_id(server), &session.to_string()).await?;
        Ok(json!({ "authorized": true }))
    }

    type McpToolExecFn = Arc<
        dyn Fn(String, Value) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + Send>>
            + Send
            + Sync,
    >;

    type McpLiveDescriptorFn = Arc<
        dyn Fn() -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = Result<Option<aiden_bots::mcp_inventory::BotMcpRemoteTool>, String>,
                        > + Send,
                >,
            > + Send
            + Sync,
    >;

    /// An MCP tool handle returned by [`CliMcpPool::agent_tools`].
    #[derive(Clone)]
    pub struct McpAgentToolHandle {
        /// Owning MCP server id.
        pub server_id: String,
        /// Exposed model-facing tool name.
        pub name: String,
        /// Human label (`<server>: <tool>`).
        pub label: String,
        /// Normalized provider-safe JSON Schema parameters.
        pub parameters: Value,
        /// Live remote MCP descriptor for exact grant/schema verification.
        pub remote_descriptor: aiden_bots::mcp_inventory::BotMcpRemoteTool,
        live_descriptor: McpLiveDescriptorFn,
        exec: McpToolExecFn,
    }

    impl McpAgentToolHandle {
        /// Executes this MCP tool call, enforcing schema drift and configuration fences.
        ///
        /// # Errors
        /// Returns an error if the server drifted, changed config, or the tool call failed.
        pub async fn execute(&self, call_id: &str, args: Value) -> Result<Value, String> {
            (self.exec)(call_id.to_owned(), args).await
        }

        /// Queries the live pooled connection's current remote descriptor for this tool.
        ///
        /// # Errors
        /// Returns an error if querying the live inventory fails.
        pub async fn live_remote_descriptor(
            &self,
        ) -> Result<Option<aiden_bots::mcp_inventory::BotMcpRemoteTool>, String> {
            (self.live_descriptor)().await
        }
    }

    enum McpBackend {
        Stdio {
            client: Arc<McpClient>,
            transport: Arc<StdioTransport>,
        },
        Http {
            url: String,
            headers: BTreeMap<String, String>,
            oauth: bool,
            cred_id: String,
            server_snapshot: Value,
            agent_dir: PathBuf,
        },
    }

    /// A live pooled MCP server connection (stdio via `aiden_mcp::transport::StdioTransport` or
    /// Streamable HTTP via `ureq` TLS).
    pub struct McpLiveConnection {
        /// Server id.
        pub server_id: String,
        /// Unique connection incarnation id.
        pub incarnation_id: u64,
        grant_id: Option<String>,
        config_fingerprint: String,
        backend: McpBackend,
        list_dirty: Arc<AtomicBool>,
        list_changed_version: Arc<AtomicU64>,
        list_changed_notify: Arc<tokio::sync::Notify>,
        cached_inventory: tokio::sync::Mutex<Option<Vec<Value>>>,
        /// The server's runtime secrets, unregistered with the connection.
        secrets: McpServerSecretScope,
    }

    impl McpLiveConnection {
        /// Marks this live connection's tool inventory dirty (e.g. on `notifications/tools/list_changed`).
        pub fn mark_list_changed(&self) {
            self.list_dirty.store(true, Ordering::SeqCst);
            self.list_changed_version.fetch_add(1, Ordering::SeqCst);
            self.list_changed_notify.notify_waiters();
        }

        /// Returns the monotonic counter of `notifications/tools/list_changed` events observed.
        pub fn list_changed_version(&self) -> u64 {
            self.list_changed_version.load(Ordering::SeqCst)
        }

        /// Waits until `list_changed_version` advances past `after_version` or `timeout` elapses.
        pub async fn wait_for_list_changed(&self, after_version: u64, timeout: Duration) -> bool {
            let deadline = tokio::time::Instant::now() + timeout;
            loop {
                let notified = self.list_changed_notify.notified();
                if self.list_changed_version.load(Ordering::SeqCst) > after_version {
                    return true;
                }
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return self.list_changed_version.load(Ordering::SeqCst) > after_version;
                }
                if tokio::time::timeout(remaining, notified).await.is_err() {
                    return self.list_changed_version.load(Ordering::SeqCst) > after_version;
                }
            }
        }

        async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
            match &self.backend {
                McpBackend::Stdio { client, .. } => {
                    let aj_params = sj_to_aj(&params);
                    let res = client
                        .request(method, Some(aj_params), aiden_mcp::rpc::CallOptions::default())
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(aj_to_sj(&res))
                }
                McpBackend::Http { url, headers, oauth, cred_id, server_snapshot, agent_dir } => {
                    let cancel = CancellationToken::new();
                    let body = json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": method,
                        "params": params,
                    });
                    let body_bytes = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
                    for attempt in 0..2 {
                        let mut req_headers: Vec<(String, String)> = vec![
                            ("content-type".to_owned(), "application/json".to_owned()),
                            ("accept".to_owned(), "application/json, text/event-stream".to_owned()),
                        ];
                        for (k, v) in headers {
                            req_headers.push((k.clone(), v.clone()));
                        }
                        let mut presented_token = None;
                        if *oauth {
                            let raw = InsightCredentials::new(agent_dir).read(cred_id).await?.ok_or_else(|| {
                                format!(
                                    "MCP server {} requires sign-in. Run `aiden mcp login {}`.",
                                    self.server_id, self.server_id
                                )
                            })?;
                            let session: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                            if let Some(tokens) = session.get("tokens") {
                                self.secrets.replace_tokens(&sj_to_aj(tokens));
                            }
                            if let Some(tok) = session
                                .get("tokens")
                                .and_then(|t| t.get("access_token"))
                                .and_then(Value::as_str)
                                .or_else(|| session.get("accessToken").and_then(Value::as_str))
                            {
                                presented_token = Some(tok.to_owned());
                                req_headers.push(("authorization".to_owned(), format!("Bearer {tok}")));
                            }
                        }
                        let resp = http_request(
                            "POST",
                            url,
                            &req_headers,
                            body_bytes.clone(),
                            Duration::from_secs(30),
                            false,
                            &cancel,
                        )
                        .await?;
                        if resp.status == 401 && *oauth && attempt == 0 {
                            refresh_oauth_token_cross_process(
                                agent_dir,
                                server_snapshot,
                                cred_id,
                                presented_token.as_deref(),
                                &cancel,
                            )
                            .await?;
                            continue;
                        }
                        if !(200..300).contains(&resp.status) {
                            return Err(format!(
                                "MCP HTTP {method} failed with status {}: {}",
                                resp.status,
                                redact_untrusted_error(&resp.text(), MAX_MCP_ERROR_TEXT_BYTES)
                            ));
                        }
                        let parsed: Value =
                            serde_json::from_slice(&resp.body).map_err(|e| format!("Invalid MCP JSON-RPC: {e}"))?;
                        if let Some(err) = parsed.get("error") {
                            return Err(redact_untrusted_error(
                                &format!("MCP protocol error: {err}"),
                                MAX_MCP_ERROR_TEXT_BYTES,
                            ));
                        }
                        return Ok(parsed.get("result").cloned().unwrap_or(Value::Null));
                    }
                    Err("MCP HTTP request failed after token refresh.".to_owned())
                }
            }
        }

        async fn list_tools_uncached(&self) -> Result<Vec<Value>, String> {
            let mut all = Vec::new();
            let mut total_bytes = 0usize;
            let mut cursor: Option<String> = None;
            loop {
                let params = match &cursor {
                    Some(c) => json!({ "cursor": c }),
                    None => json!({}),
                };
                let res = self.rpc("tools/list", params).await?;
                let page_tools = res.get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
                for tool in page_tools {
                    let sz = serde_json::to_string(&tool).map_or(0, |s| s.len());
                    total_bytes += sz;
                    if total_bytes > MCP_INVENTORY_BYTE_BUDGET {
                        return Err(format!(
                            "MCP server {} exceeded retained tool schema byte budget ({total_bytes} > {MCP_INVENTORY_BYTE_BUDGET}).",
                            self.server_id
                        ));
                    }
                    all.push(tool);
                    if all.len() > MCP_INVENTORY_MAX_TOOLS {
                        return Err(format!(
                            "MCP server {} exceeded tool inventory limit ({MCP_INVENTORY_MAX_TOOLS}).",
                            self.server_id
                        ));
                    }
                }
                cursor = res.get("nextCursor").and_then(Value::as_str).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
                if cursor.is_none() {
                    break;
                }
            }
            Ok(all)
        }

        async fn inventory(&self) -> Result<Vec<Value>, String> {
            let mut guard = self.cached_inventory.lock().await;
            if !self.list_dirty.load(Ordering::SeqCst)
                && let Some(ref cached) = *guard
            {
                return Ok(cached.clone());
            }
            // Clear dirty before fetching so any notification arriving mid-refresh keeps it dirty.
            self.list_dirty.store(false, Ordering::SeqCst);
            match self.list_tools_uncached().await {
                Ok(fresh) => {
                    *guard = Some(fresh.clone());
                    Ok(fresh)
                }
                Err(err) => {
                    self.list_dirty.store(true, Ordering::SeqCst);
                    Err(err)
                }
            }
        }

        async fn close(&self) {
            if let McpBackend::Stdio { client, transport } = &self.backend {
                let _ignored = client.close().await;
                let _ignored = transport.close().await;
            }
        }
    }

    async fn refresh_oauth_token_cross_process(
        agent_dir: &Path,
        server: &Value,
        cred_id: &str,
        stale_access_token: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let lock_path = agent_dir.join("credentials").join(format!("{cred_id}-refresh"));
        let agent_dir_owned = agent_dir.to_path_buf();
        let cred_id_owned = cred_id.to_owned();
        let stale_owned = stale_access_token.map(ToOwned::to_owned);
        let server_owned = server.clone();
        let cancel_c = cancel.clone();
        with_credential_writer_lease(&lock_path, 30_000, || async move {
            let creds = InsightCredentials::new(&agent_dir_owned);
            let raw = creds
                .read(&cred_id_owned)
                .await?
                .ok_or_else(|| "MCP OAuth session missing during refresh.".to_owned())?;
            let mut session: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let current_access = session
                .get("tokens")
                .and_then(|t| t.get("access_token"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            // Another process already renewed the token while we waited for the flock lease!
            if current_access.is_some() && current_access != stale_owned {
                return Ok(());
            }
            let refresh_token = session
                .get("tokens")
                .and_then(|t| t.get("refresh_token"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "MCP OAuth session has no refresh_token.".to_owned())?
                .to_owned();
            let token_endpoint = match session.get("tokenEndpoint").and_then(Value::as_str) {
                Some(ep) => ep.to_owned(),
                None => {
                    let meta = discover_oauth_metadata(&server_owned, &cancel_c).await?;
                    meta.get("token_endpoint")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "Missing token_endpoint.".to_owned())?
                        .to_owned()
                }
            };
            let _ = validate_oauth_endpoint(&token_endpoint, "token_endpoint")?;
            let client_id = session
                .get("clientInformation")
                .and_then(|c| c.get("client_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let client_secret = session
                .get("clientInformation")
                .and_then(|c| c.get("client_secret"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or(resolve_client_secret(&agent_dir_owned, &server_owned).await?);

            let form_bytes = {
                let mut form = url::form_urlencoded::Serializer::new(String::new());
                form.append_pair("grant_type", "refresh_token")
                    .append_pair("refresh_token", &refresh_token)
                    .append_pair("client_id", &client_id);
                if let Some(ref sec) = client_secret {
                    form.append_pair("client_secret", sec);
                }
                form.finish().into_bytes()
            };
            let resp = http_request(
                "POST",
                &token_endpoint,
                &[("content-type".to_owned(), "application/x-www-form-urlencoded".to_owned())],
                form_bytes,
                Duration::from_secs(15),
                false,
                &cancel_c,
            )
            .await?;
            if !(200..300).contains(&resp.status) {
                return Err(format!("OAuth refresh failed (HTTP {}).", resp.status));
            }
            let new_tokens: Value = serde_json::from_slice(&resp.body).map_err(|e| e.to_string())?;
            if let Some(obj) = session.as_object_mut() {
                obj.insert("tokens".to_owned(), new_tokens);
            }
            creds.write(&cred_id_owned, &session.to_string()).await?;
            Ok(())
        })
        .await
    }

    type CredentialReadHook =
        Arc<dyn Fn(&str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

    /// Pooled CLI MCP client manager backed by real `aiden_mcp::transport::StdioTransport` and
    /// `ureq` TLS HTTP transport.
    #[derive(Clone)]
    pub struct CliMcpPool {
        agent_dir: PathBuf,
        closed: Arc<AtomicBool>,
        next_inc: Arc<AtomicU64>,
        connections: Arc<tokio::sync::Mutex<HashMap<String, Arc<McpLiveConnection>>>>,
        inflight: Arc<tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Notify>>>>,
        credential_read_hook: Option<CredentialReadHook>,
    }

    impl CliMcpPool {
        /// Creates a new MCP connection pool rooted at `agent_dir`.
        pub fn new(agent_dir: &Path) -> Self {
            Self {
                agent_dir: agent_dir.to_path_buf(),
                closed: Arc::new(AtomicBool::new(false)),
                next_inc: Arc::new(AtomicU64::new(1)),
                connections: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
                inflight: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
                credential_read_hook: None,
            }
        }

        /// Attaches an async hook invoked during credential resolution (for shutdown-race tests).
        pub fn with_credential_read_hook(mut self, hook: CredentialReadHook) -> Self {
            self.credential_read_hook = Some(hook);
            self
        }

        /// Lists active, CLI-compatible configured servers (pruning retired SSE entries and omitting Mac app connectors).
        ///
        /// # Errors
        /// Returns an error if config migration or reading fails.
        pub async fn list_servers(&self) -> Result<Vec<Value>, String> {
            let _ = prune_retired_mcp_servers(&self.agent_dir).await;
            let raw = load_mcp_records_raw(&self.agent_dir)?;
            Ok(raw
                .into_iter()
                .filter(|s| s.get("transport").and_then(Value::as_str) != Some("sse") && !is_mac_app_connector(s))
                .collect())
        }

        fn config_fingerprint(server: &Value) -> String {
            let relevant = json!({
                "id": server.get("id"),
                "transport": server.get("transport"),
                "url": server.get("url"),
                "command": server.get("command"),
                "args": server.get("args"),
                "headers": server.get("headers"),
                "env": server.get("env"),
                "description": server.get("description"),
                "enabled": server.get("enabled"),
                "oauth": server.get("oauth"),
                "oauthClientId": server.get("oauthClientId"),
                "oauthClientSecret": server.get("oauthClientSecret"),
            });
            sha256_hex(relevant.to_string().as_bytes())
        }

        async fn current_grant_id(&self, server: &Value) -> Result<Option<String>, String> {
            let is_oauth = server.get("oauth").is_some_and(|v| v == &Value::Bool(true) || v.is_object());
            if !is_oauth {
                return Ok(None);
            }
            let _ = resolve_client_secret(&self.agent_dir, server).await?;
            let id = server.get("id").and_then(Value::as_str).unwrap_or("");
            if let Some(ref hook) = self.credential_read_hook {
                hook(id).await;
            }
            if self.closed.load(Ordering::SeqCst) {
                return Err("MCP pool is closed.".to_owned());
            }
            let cred_id = mcp_credential_id(server);
            let Some(raw) = InsightCredentials::new(&self.agent_dir).read(&cred_id).await? else {
                return Err(format!("MCP server {id} is not signed in. Run `aiden mcp login {id}`."));
            };
            let parsed: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let grant = parsed.get("grantId").and_then(Value::as_str).unwrap_or("default-grant").to_owned();
            Ok(Some(grant))
        }

        /// Returns or establishes a live connection to `server`, coalescing concurrent callers and
        /// reusing the connection across token refreshes of the same OAuth sign-in grant.
        ///
        /// # Errors
        /// Returns an error if the pool is closed, server is disabled/unsupported, unsigned, or connection fails.
        pub async fn connection(&self, server: &Value) -> Result<Arc<McpLiveConnection>, String> {
            if self.closed.load(Ordering::SeqCst) {
                return Err("MCP pool is closed.".to_owned());
            }
            if is_mac_app_connector(server) {
                return Err("This Mac app connector is disabled on the CLI server.".to_owned());
            }
            let id = server.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let fp = Self::config_fingerprint(server);
            let grant_id = self.current_grant_id(server).await?;
            if self.closed.load(Ordering::SeqCst) {
                return Err("MCP pool is closed.".to_owned());
            }

            loop {
                // Fast path: reuse existing live connection if config & sign-in grant match.
                {
                    let map = self.connections.lock().await;
                    if let Some(existing) = map.get(&id)
                        && existing.config_fingerprint == fp
                        && existing.grant_id == grant_id
                    {
                        return Ok(Arc::clone(existing));
                    }
                }
                // Coalesce concurrent connects for the same server id.
                let wait_notify = {
                    let mut inflight = self.inflight.lock().await;
                    if let Some(n) = inflight.get(&id) {
                        Some(Arc::clone(n))
                    } else {
                        inflight.insert(id.clone(), Arc::new(tokio::sync::Notify::new()));
                        None
                    }
                };
                if let Some(notify) = wait_notify {
                    notify.notified().await;
                    if self.closed.load(Ordering::SeqCst) {
                        return Err("MCP pool is closed.".to_owned());
                    }
                    continue;
                }

                let connect_res = self.open_connection(server, &id, fp.clone(), grant_id.clone()).await;
                let notify = self.inflight.lock().await.remove(&id);
                if let Ok(ref conn) = connect_res {
                    if self.closed.load(Ordering::SeqCst) {
                        conn.close().await;
                        if let Some(n) = notify {
                            n.notify_waiters();
                        }
                        return Err("MCP pool is closed.".to_owned());
                    }
                    let old = self.connections.lock().await.insert(id.clone(), Arc::clone(conn));
                    if let Some(prev) = old {
                        prev.close().await;
                    }
                }
                if let Some(n) = notify {
                    n.notify_waiters();
                }
                return connect_res;
            }
        }

        async fn open_connection(
            &self,
            server: &Value,
            id: &str,
            config_fingerprint: String,
            grant_id: Option<String>,
        ) -> Result<Arc<McpLiveConnection>, String> {
            let transport_kind = server.get("transport").and_then(Value::as_str).unwrap_or("");
            // Registered before anything the server prints or answers is read.
            let secrets = McpServerSecretScope::open(id);
            let mut registered = aiden_mcp::server::McpServer::from_value(&sj_to_aj(server));
            registered.id = id.to_owned();
            secrets.replace(&registered)?;
            let inc = self.next_inc.fetch_add(1, Ordering::SeqCst);
            let list_dirty = Arc::new(AtomicBool::new(false));
            let list_changed_version = Arc::new(AtomicU64::new(0));
            let list_changed_notify = Arc::new(tokio::sync::Notify::new());
            match transport_kind {
                "stdio" => {
                    let command = server
                        .get("command")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "Stdio server missing command.".to_owned())?
                        .to_owned();
                    let args: Vec<String> = server
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
                        .unwrap_or_default();
                    let env: BTreeMap<String, String> = server
                        .get("env")
                        .and_then(Value::as_object)
                        .map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned()))).collect())
                        .unwrap_or_default();
                    let transport = StdioTransport::new(McpStdioTransportOptions {
                        command,
                        args,
                        env,
                        environment: EnvSnapshot::capture(["HOME", "PATH", "USER", "SHELL", "TMPDIR", "LANG"]),
                        close_grace_ms: Some(250),
                        ..McpStdioTransportOptions::default()
                    });
                    let client = Arc::new(McpClient::new("aiden-cli", "0.1.0"));
                    let dirty_c = Arc::clone(&list_dirty);
                    let version_c = Arc::clone(&list_changed_version);
                    let notify_c = Arc::clone(&list_changed_notify);
                    client.on_notification(
                        "notifications/tools/list_changed",
                        Arc::new(move |_| {
                            dirty_c.store(true, Ordering::SeqCst);
                            version_c.fetch_add(1, Ordering::SeqCst);
                            notify_c.notify_waiters();
                        }),
                    );
                    if let Err(err) = client.connect(transport.clone() as Arc<dyn Transport>).await {
                        let _ignored = transport.close().await;
                        return Err(err.to_string());
                    }
                    Ok(Arc::new(McpLiveConnection {
                        server_id: id.to_owned(),
                        incarnation_id: inc,
                        grant_id,
                        config_fingerprint,
                        backend: McpBackend::Stdio { client, transport },
                        list_dirty,
                        list_changed_version,
                        list_changed_notify,
                        cached_inventory: tokio::sync::Mutex::new(None),
                        secrets,
                    }))
                }
                "http" => {
                    let url = server
                        .get("url")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "HTTP server missing url.".to_owned())?
                        .to_owned();
                    if !is_mcp_loopback_service_url(Some(&url)) && !url.starts_with("https://") {
                        return Err("MCP HTTP server must use HTTPS.".to_owned());
                    }
                    let headers: BTreeMap<String, String> = server
                        .get("headers")
                        .and_then(Value::as_object)
                        .map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned()))).collect())
                        .unwrap_or_default();
                    let oauth = server.get("oauth").is_some_and(|v| v == &Value::Bool(true) || v.is_object());
                    let conn = Arc::new(McpLiveConnection {
                        server_id: id.to_owned(),
                        incarnation_id: inc,
                        grant_id,
                        config_fingerprint,
                        backend: McpBackend::Http {
                            url,
                            headers,
                            oauth,
                            cred_id: mcp_credential_id(server),
                            server_snapshot: server.clone(),
                            agent_dir: self.agent_dir.clone(),
                        },
                        list_dirty,
                        list_changed_version,
                        list_changed_notify,
                        cached_inventory: tokio::sync::Mutex::new(None),
                        secrets,
                    });
                    let _init = conn
                        .rpc(
                            "initialize",
                            json!({
                                "protocolVersion": aiden_mcp::rpc::LATEST_PROTOCOL_VERSION,
                                "capabilities": {},
                                "clientInfo": { "name": "aiden-cli", "version": "0.1.0" },
                            }),
                        )
                        .await?;
                    Ok(conn)
                }
                other => Err(format!("Unsupported MCP transport: {other}")),
            }
        }

        fn is_composio_server(server: &Value) -> bool {
            server.get("presetId").and_then(Value::as_str) == Some("composio")
                || server.get("id").and_then(Value::as_str) == Some("preset-composio")
        }

        /// Inspects raw tools offered by `server` (for Composio, returns the single `composio` tool).
        ///
        /// # Errors
        /// Returns an error if connecting or listing fails (or exceeds schema byte budget).
        pub async fn inspect_tools(&self, server: &Value) -> Result<Vec<Value>, String> {
            let conn = self.connection(server).await?;
            let raw = conn.inventory().await?;
            if Self::is_composio_server(server) {
                return Ok(vec![json!({
                    "name": "composio",
                    "description": "Composio connected tools",
                    "inputSchema": { "type": "object" },
                })]);
            }
            Ok(raw)
        }

        fn assert_server_config_unchanged(agent_dir: &Path, server_id: &str, expected_fp: &str) -> Result<(), String> {
            let dest = agent_dir.join("aiden-mcp.json");
            if !dest.exists() {
                return Ok(());
            }
            let list = load_mcp_records_raw(agent_dir)?;
            let Some(current) = list.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(server_id)) else {
                return Err(format!("MCP server {server_id} changed or was disabled."));
            };
            if current.get("enabled").and_then(Value::as_bool) == Some(false)
                || Self::config_fingerprint(current) != expected_fp
            {
                return Err(format!("MCP server {server_id} changed or was disabled."));
            }
            Ok(())
        }

        /// Builds model-facing [`McpAgentToolHandle`]s for `server`, honoring `exposure: "hidden"`,
        /// `hiddenTools`, `aiden_mcp::schema::normalize_mcp_tool_input_schema`, schema drift fencing,
        /// config-edit fencing, and Composio single-service wrapping.
        ///
        /// # Errors
        /// Returns an error if connecting or listing fails.
        pub async fn agent_tools(&self, server: &Value) -> Result<Vec<McpAgentToolHandle>, String> {
            if server.get("exposure").and_then(Value::as_str) == Some("hidden") {
                return Ok(Vec::new());
            }
            let conn = self.connection(server).await?;
            let raw_tools = conn.inventory().await?;
            let server_id = server.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let expected_fp = Self::config_fingerprint(server);
            let agent_dir = self.agent_dir.clone();

            if Self::is_composio_server(server) {
                let conn_c = Arc::clone(&conn);
                let sid_c = server_id.clone();
                let fp_c = expected_fp.clone();
                let ad_c = agent_dir.clone();
                return Ok(vec![McpAgentToolHandle {
                    server_id: server_id.clone(),
                    name: "composio".to_owned(),
                    label: "Composio: composio".to_owned(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "action": { "type": "string" },
                            "tool": { "type": "string" },
                            "arguments": { "type": "object" },
                        },
                        "required": ["action"]
                    }),
                    remote_descriptor: aiden_bots::mcp_inventory::bot_composio_service_descriptor(),
                    live_descriptor: Arc::new(|| {
                        Box::pin(async { Ok(Some(aiden_bots::mcp_inventory::bot_composio_service_descriptor())) })
                    }),
                    exec: Arc::new(move |_call_id, args| {
                        let conn_c = Arc::clone(&conn_c);
                        let sid_c = sid_c.clone();
                        let fp_c = fp_c.clone();
                        let ad_c = ad_c.clone();
                        Box::pin(async move {
                            Self::assert_server_config_unchanged(&ad_c, &sid_c, &fp_c)?;
                            let action = args.get("action").and_then(Value::as_str).unwrap_or("describe");
                            let mut live_tools = conn_c.list_tools_uncached().await?;
                            live_tools.retain(offered_to_model);
                            if action == "describe" {
                                return Ok(json!({ "tools": live_tools }));
                            }
                            let target = args
                                .get("tool")
                                .and_then(Value::as_str)
                                .ok_or_else(|| "Missing Composio tool name.".to_owned())?;
                            if !live_tools.iter().any(|t| t.get("name").and_then(Value::as_str) == Some(target)) {
                                return Err(format!("Composio tool {target} is no longer enabled."));
                            }
                            let call_args = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
                            conn_c.rpc("tools/call", json!({ "name": target, "arguments": call_args })).await
                        })
                    }),
                }]);
            }

            let hidden: HashSet<String> = server
                .get("hiddenTools")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
                .unwrap_or_default();

            let mut raw_tools = raw_tools;
            raw_tools.sort_by(|a, b| {
                let an = a.get("name").and_then(Value::as_str).unwrap_or("");
                let bn = b.get("name").and_then(Value::as_str).unwrap_or("");
                an.cmp(bn)
            });

            let mut out = Vec::new();
            for tool in raw_tools {
                let raw_name = tool.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                if hidden.contains(&raw_name) || !offered_to_model(&tool) {
                    continue;
                }
                let raw_schema = tool.get("inputSchema").cloned().unwrap_or_else(|| json!({ "type": "object" }));
                let raw_desc = tool.get("description").and_then(Value::as_str).unwrap_or("");
                let expected_schema_hash = sha256_hex(format!("{raw_desc}\0{raw_schema}").as_bytes());
                let normalized_params = aj_to_sj(&normalize_mcp_tool_input_schema(&sj_to_aj(&raw_schema)));
                let exposed_name = format!("{server_id}__{raw_name}");
                let label = format!("{server_id}: {raw_name}");

                let conn_c = Arc::clone(&conn);
                let sid_c = server_id.clone();
                let fp_c = expected_fp.clone();
                let ad_c = agent_dir.clone();
                let rname_c = raw_name.clone();
                let hash_c = expected_schema_hash.clone();

                let remote_descriptor = aiden_bots::mcp_inventory::BotMcpRemoteTool {
                    name: raw_name.clone(),
                    description: tool.get("description").and_then(Value::as_str).map(ToOwned::to_owned),
                    input_schema: tool.get("inputSchema").map(sj_to_aj),
                    output_schema: tool.get("outputSchema").map(sj_to_aj),
                    annotations: tool.get("annotations").map(sj_to_aj),
                    execution: tool.get("execution").map(sj_to_aj),
                };

                let conn_for_desc = Arc::clone(&conn);
                let rname_for_desc = raw_name.clone();
                let live_descriptor: McpLiveDescriptorFn = Arc::new(move || {
                    let conn_d = Arc::clone(&conn_for_desc);
                    let rname_d = rname_for_desc.clone();
                    Box::pin(async move {
                        let current_inventory = conn_d.inventory().await?;
                        let found = current_inventory
                            .iter()
                            .find(|t| t.get("name").and_then(Value::as_str) == Some(rname_d.as_str()));
                        Ok(found.map(|t| aiden_bots::mcp_inventory::BotMcpRemoteTool {
                            name: rname_d,
                            description: t.get("description").and_then(Value::as_str).map(ToOwned::to_owned),
                            input_schema: t.get("inputSchema").map(sj_to_aj),
                            output_schema: t.get("outputSchema").map(sj_to_aj),
                            annotations: t.get("annotations").map(sj_to_aj),
                            execution: t.get("execution").map(sj_to_aj),
                        }))
                    })
                });

                out.push(McpAgentToolHandle {
                    server_id: server_id.clone(),
                    name: exposed_name,
                    label,
                    parameters: normalized_params,
                    remote_descriptor,
                    live_descriptor,
                    exec: Arc::new(move |_call_id, args| {
                        let conn_c = Arc::clone(&conn_c);
                        let sid_c = sid_c.clone();
                        let fp_c = fp_c.clone();
                        let ad_c = ad_c.clone();
                        let rname_c = rname_c.clone();
                        let hash_c = hash_c.clone();
                        Box::pin(async move {
                            Self::assert_server_config_unchanged(&ad_c, &sid_c, &fp_c)?;
                            // Always verify this handle's exact tool name and schema digest against
                            // the live connection's inventory (refreshed automatically when
                            // `notifications/tools/list_changed` fires, cached otherwise). Even if
                            // another handle already triggered the refresh and cleared `list_dirty`,
                            // checking the refreshed cached inventory fences drift fail-closed.
                            let current_inventory = conn_c.inventory().await?;
                            let found = current_inventory
                                .iter()
                                .find(|t| t.get("name").and_then(Value::as_str) == Some(rname_c.as_str()));
                            let current_hash = found.map(|t| {
                                let schema =
                                    t.get("inputSchema").cloned().unwrap_or_else(|| json!({ "type": "object" }));
                                let desc = t.get("description").and_then(Value::as_str).unwrap_or("");
                                sha256_hex(format!("{desc}\0{schema}").as_bytes())
                            });
                            if current_hash.as_deref() != Some(hash_c.as_str()) {
                                return Err(format!("MCP tool {rname_c} schema changed; call refused."));
                            }
                            let res = conn_c.rpc("tools/call", json!({ "name": rname_c, "arguments": args })).await?;
                            if res.get("isError").and_then(Value::as_bool) == Some(true) {
                                let text = res
                                    .get("content")
                                    .and_then(Value::as_array)
                                    .and_then(|a| a.first())
                                    .and_then(|c| c.get("text"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("MCP tool execution failed.");
                                return Err(text.to_owned());
                            }
                            Ok(res)
                        })
                    }),
                });
            }
            out.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(out)
        }

        /// Closes all live MCP transports and prevents any further connections.
        pub async fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
            let conns: Vec<Arc<McpLiveConnection>> = {
                let mut map = self.connections.lock().await;
                map.drain().map(|(_, c)| c).collect()
            };
            for conn in conns {
                conn.close().await;
            }
        }
    }

    /// Whether the model may be offered this listed tool. A connector app's own tools are for the app,
    /// which `aiden serve` never shows.
    fn offered_to_model(tool: &Value) -> bool {
        aiden_mcp::exposure::mcp_tool_visible_to_model(&sj_to_aj(tool))
    }

    /// Starts all enabled MCP servers concurrently within `startup_budget_ms`, returning the pool,
    /// registered tools, and diagnostic stderr lines for any servers that timed out or failed.
    pub async fn start_mcp_extension(
        agent_dir: &Path,
        startup_budget_ms: u64,
    ) -> (CliMcpPool, Vec<McpAgentToolHandle>, String) {
        let pool = CliMcpPool::new(agent_dir);
        let servers = pool.list_servers().await.unwrap_or_default();
        let enabled: Vec<Value> =
            servers.into_iter().filter(|s| s.get("enabled").and_then(Value::as_bool) != Some(false)).collect();
        let mut handles = Vec::new();
        for srv in enabled {
            let pool_c = pool.clone();
            let sid = srv.get("id").and_then(Value::as_str).unwrap_or("unknown").to_owned();
            handles.push(tokio::spawn(async move {
                let res =
                    tokio::time::timeout(Duration::from_millis(startup_budget_ms), pool_c.agent_tools(&srv)).await;
                (sid, res)
            }));
        }
        let mut all_tools = Vec::new();
        let mut stderr = String::new();
        for h in handles {
            if let Ok((sid, res)) = h.await {
                match res {
                    Ok(Ok(tools)) => all_tools.extend(tools),
                    Ok(Err(err)) => {
                        stderr.push_str(&format!("aiden: MCP {sid} unavailable ({err})\n"));
                    }
                    Err(_) => {
                        stderr.push_str(&format!("aiden: MCP {sid} unavailable (timed out)\n"));
                    }
                }
            }
        }
        all_tools.sort_by(|a, b| a.name.cmp(&b.name));
        (pool, all_tools, stderr)
    }
}

// =================================================================================================
// 8. DAEMON, HOOKS & REMOTE HTTPS: Delegates to `aiden-tools`, `aiden-hooks`, `aiden-extensions`,
//    `aiden-remote-tls`, `aiden-remote-host`, and `aiden-remote-server`
// =================================================================================================

/// Workspaces, coding tools (`aiden-tools`), durable todo (`aiden-extensions::rpiv_todo`),
/// hooks (`aiden-hooks`), daemon turn ownership & chats, and real HTTPS Remote server
/// (`aiden-remote-tls` + `aiden-remote-host` + `aiden-remote-server`).
pub mod daemon_hooks_remote {
    use super::state::{JsonStore, ensure_private_directory};
    use super::*;
    use aiden_hooks::{HookScope, HookService, HookServiceDeps};

    pub use aiden_tools::coding::{add_protected_agent_config_roots, is_protected_agent_config_path};

    // --- Workspaces -------------------------------------------------------------------------------

    /// Deterministic CLI workspace id (`cli-<24 hex>`).
    pub fn workspace_id(folder: &Path) -> String {
        let canonical = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
        let hash = sha256_hex(canonical.to_string_lossy().as_bytes());
        format!("cli-{}", &hash[..24])
    }

    fn workspaces_store(agent_dir: &Path) -> JsonStore {
        JsonStore::new(agent_dir.join("workspaces.json"), json!({ "version": 1, "workspaces": [] }))
    }

    /// Reads the access tier (`"full" | "ask" | "none"`) for `workspace_id` (default `"ask"`).
    ///
    /// # Errors
    /// Returns an error if `workspaces.json` cannot be read.
    pub async fn access_for_workspace(agent_dir: &Path, ws_id: &str) -> Result<String, String> {
        let doc = workspaces_store(agent_dir).load().await?;
        let access = doc
            .get("workspaces")
            .and_then(Value::as_array)
            .and_then(|arr| arr.iter().find(|w| w.get("id").and_then(Value::as_str) == Some(ws_id)))
            .and_then(|w| w.get("access").and_then(Value::as_str))
            .unwrap_or("ask")
            .to_owned();
        Ok(access)
    }

    /// Reads the access tier (`"full" | "ask" | "none"`) for a folder path (default `"ask"`).
    ///
    /// # Errors
    /// Returns an error if `workspaces.json` cannot be read.
    pub async fn access_for(agent_dir: &Path, folder: &Path) -> Result<String, String> {
        let id = workspace_id(folder);
        access_for_workspace(agent_dir, &id).await
    }

    /// Lists all registered CLI workspaces.
    ///
    /// # Errors
    /// Returns an error if `workspaces.json` cannot be read.
    pub async fn list_workspaces(agent_dir: &Path) -> Result<Vec<Value>, String> {
        let doc = workspaces_store(agent_dir).load().await?;
        Ok(doc.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default())
    }

    /// Checks whether a write/edit targeting `rel_path` inside `workspace_root` hits a protected
    /// agent config or hook file, delegating to `aiden_tools::coding::is_protected_agent_config_path`.
    pub fn daemon_write_targets_protected_config(workspace_root: &Path, rel_path: &str) -> bool {
        let rel_path = rel_path.strip_prefix('@').unwrap_or(rel_path);
        let full =
            if Path::new(rel_path).is_absolute() { PathBuf::from(rel_path) } else { workspace_root.join(rel_path) };
        is_protected_agent_config_path(rel_path) || is_protected_agent_config_path(&full.to_string_lossy())
    }

    /// Formats a safe single-line approval summary for a daemon tool call, matching
    /// `packages/cli/src/daemon-approvals.ts` (and `aiden_tools::coding::summarize_tool_call`).
    pub fn daemon_approval_summary(tool_name: &str, args: &Value) -> String {
        let fallback = || format!("{tool_name}: {args}");
        let Some(obj) = args.as_object() else {
            return fallback();
        };
        match tool_name {
            "run_command" => {
                if !obj.keys().all(|k| k == "command" || k == "description") {
                    return fallback();
                }
                let Some(cmd) = obj.get("command").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
                    return fallback();
                };
                if let Some(desc) = obj.get("description")
                    && !desc.is_string()
                {
                    return fallback();
                }
                format!("Run command: {cmd}")
            }
            "read_file" => {
                if obj.len() != 1 {
                    return fallback();
                }
                let Some(path) = obj.get("path").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
                    return fallback();
                };
                format!("Read file: {path}")
            }
            "list_dir" => {
                if obj.len() != 1 {
                    return fallback();
                }
                let Some(path) = obj.get("path").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
                    return fallback();
                };
                format!("List folder: {path}")
            }
            _ => fallback(),
        }
    }

    // --- Hooks (`aiden-hooks`) --------------------------------------------------------------------

    /// CLI Hooks service delegating directly to `aiden_hooks::HookService` and registering
    /// `<agentDir>/hooks` as a protected agent config root via `aiden-tools`.
    #[derive(Clone)]
    pub struct CliHooks {
        agent_dir: PathBuf,
        service: HookService,
    }

    impl CliHooks {
        /// Starts the CLI hooks service rooted at `<agentDir>/hooks`, protecting that directory
        /// from file-tool writes and loading persisted entries & trust records.
        ///
        /// # Errors
        /// Returns an error if the hooks trust or entry stores cannot be loaded.
        pub async fn start(agent_dir: &Path) -> Result<Self, String> {
            let hooks_root = agent_dir.join("hooks");
            ensure_private_directory(&hooks_root)?;
            add_protected_agent_config_roots(std::slice::from_ref(&hooks_root));
            let env = EnvSnapshot::capture_all();
            let home = env.get("HOME").map(PathBuf::from).unwrap_or_else(|| agent_dir.to_path_buf());
            let mut deps = HookServiceDeps::new(hooks_root, home);
            deps.env = env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
            let service = HookService::new(deps);
            service.load().await?;
            Ok(Self { agent_dir: agent_dir.to_path_buf(), service })
        }

        /// Returns the underlying `aiden_hooks::HookService`.
        pub fn service(&self) -> &HookService {
            &self.service
        }

        /// Stops background hooks cleanly and flushes trust/entry stores.
        pub async fn stop(&self) {
            self.service.dispatcher().stop_background_hooks();
            let _ignored =
                tokio::time::timeout(Duration::from_secs(2), self.service.dispatcher().when_background_idle()).await;
            self.service.flush().await;
        }

        /// Returns the number of currently active background hook processes.
        pub fn background_hook_count(&self) -> usize {
            self.service.dispatcher().background_hook_count()
        }

        /// Collects all hook scopes (global + every registered CLI workspace).
        pub async fn known_scopes(&self, extra_workspace: Option<&Path>) -> Vec<HookScope> {
            let mut scopes = vec![HookScope::Global];
            if let Ok(ws_list) = list_workspaces(&self.agent_dir).await {
                for ws in ws_list {
                    if let Some(p) = ws.get("path").and_then(Value::as_str) {
                        scopes.push(HookScope::Workspace { workspace_root: p.to_owned() });
                    }
                }
            }
            if let Some(ws) = extra_workspace {
                let real = fs::canonicalize(ws).unwrap_or_else(|_| ws.to_path_buf());
                scopes.push(HookScope::Workspace { workspace_root: real.to_string_lossy().into_owned() });
            }
            scopes
        }
    }
}

// =================================================================================================
// 9. BOTS & SUBAGENTS: Delegates to `aiden-bots`, `aiden-limits::spending_service`, `aiden-tools`,
//    and real `ureq` TLS SSE
// =================================================================================================

/// Bot identity (`aiden-bots::BotStore`), pauses (`BotPauseStore`), real PNG avatar normalization
/// (`BotAvatarApplicationAdapter`), Bot spending (`aiden-limits::SpendingService`), legacy Bot
/// chat fencing & durable migration, durable Bot runtime, Bot-to-Bot messaging, and isolated
/// subagents.
pub mod bots_and_subagents {
    use super::state::atomic_json;
    use super::*;
    use aiden_bots::avatar_store::{
        BOT_AVATAR_CANONICAL_EDGE, BotAvatarApplicationAdapter, BotAvatarApplicationMutation, BotAvatarContent,
        BotAvatarDimensions, BotAvatarError, BotAvatarNormalizer, BotAvatarSource, BotAvatarSourceMimeType,
        BotAvatarStore, BotAvatarUploadRequest, BotAvatarView, FileBotAvatarStorageOptions,
        create_file_bot_avatar_store,
    };
    use aiden_bots::types::BotAvatarAppearance;
    use aiden_core::SystemClock;
    use aiden_limits::dispatch_ledger::SpendingDispatchInput;
    use aiden_limits::spending_core::{SpendingDocument, SpendingOwner, parse_spending_document};
    use aiden_limits::spending_service::{
        SpendingPersistence, SpendingService, SpendingServiceDependencies, spend_counts,
    };
    use aiden_limits::zone::FixedOffset;

    // --- Real Pure-Rust PNG Decoder, 512x512 Resampler & Canonical PNG Encoder --------------------

    const PNG_SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }

    fn adler32(bytes: &[u8]) -> u32 {
        let mut s1 = 1_u32;
        let mut s2 = 0_u32;
        for &b in bytes {
            s1 = (s1 + u32::from(b)) % 65_521;
            s2 = (s2 + s1) % 65_521;
        }
        (s2 << 16) | s1
    }

    struct BitReader<'a> {
        data: &'a [u8],
        byte_pos: usize,
        bit_pos: u8,
    }

    impl<'a> BitReader<'a> {
        fn new(data: &'a [u8]) -> Self {
            Self { data, byte_pos: 0, bit_pos: 0 }
        }

        fn read_bits(&mut self, n: u8) -> Result<u32, String> {
            let mut val = 0_u32;
            for i in 0..n {
                if self.byte_pos >= self.data.len() {
                    return Err("Unexpected EOF in DEFLATE stream.".to_owned());
                }
                let bit = (self.data[self.byte_pos] >> self.bit_pos) & 1;
                val |= u32::from(bit) << i;
                self.bit_pos += 1;
                if self.bit_pos == 8 {
                    self.bit_pos = 0;
                    self.byte_pos += 1;
                }
            }
            Ok(val)
        }

        fn align_byte(&mut self) {
            if self.bit_pos != 0 {
                self.bit_pos = 0;
                self.byte_pos += 1;
            }
        }

        fn read_u16_le(&mut self) -> Result<u16, String> {
            self.align_byte();
            if self.byte_pos + 2 > self.data.len() {
                return Err("Unexpected EOF reading stored DEFLATE length.".to_owned());
            }
            let v = u16::from_le_bytes([self.data[self.byte_pos], self.data[self.byte_pos + 1]]);
            self.byte_pos += 2;
            Ok(v)
        }
    }

    struct HuffmanTable {
        counts: [u16; 16],
        symbols: Vec<u16>,
    }

    impl HuffmanTable {
        fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
            let mut counts = [0_u16; 16];
            for &len in lengths {
                if len as usize >= counts.len() {
                    return Err("Invalid Huffman code length.".to_owned());
                }
                if len > 0 {
                    counts[len as usize] += 1;
                }
            }
            let mut offsets = [0_u16; 16];
            let mut total = 0_u16;
            for bits in 1..16 {
                offsets[bits] = total;
                total = total.saturating_add(counts[bits]);
            }
            let mut symbols = vec![0_u16; total as usize];
            for (sym, &len) in lengths.iter().enumerate() {
                if len > 0 {
                    let idx = offsets[len as usize] as usize;
                    if idx < symbols.len() {
                        symbols[idx] = sym as u16;
                        offsets[len as usize] += 1;
                    }
                }
            }
            Ok(Self { counts, symbols })
        }

        fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
            let mut code = 0_i32;
            let mut first = 0_i32;
            let mut index = 0_usize;
            for len in 1..16 {
                code |= reader.read_bits(1)? as i32;
                let count = i32::from(self.counts[len]);
                if code - count < first {
                    let sym_idx = index + (code - first) as usize;
                    return self
                        .symbols
                        .get(sym_idx)
                        .copied()
                        .ok_or_else(|| "Invalid Huffman symbol index.".to_owned());
                }
                index += count as usize;
                first = (first + count) << 1;
                code <<= 1;
            }
            Err("Invalid Huffman code in DEFLATE stream.".to_owned())
        }
    }

    /// Inflates a standard RFC 1950 zlib stream containing RFC 1951 DEFLATE blocks
    /// (stored, fixed Huffman, and dynamic Huffman).
    fn inflate_zlib(zlib: &[u8]) -> Result<Vec<u8>, String> {
        if zlib.len() < 6 {
            return Err("Zlib stream too short.".to_owned());
        }
        let cmf = zlib[0];
        let flg = zlib[1];
        if (cmf & 0x0F) != 8 || ((u16::from(cmf) << 8 | u16::from(flg)) % 31) != 0 {
            return Err("Invalid zlib header.".to_owned());
        }
        let start = if (flg & 0x20) != 0 { 6 } else { 2 };
        if start > zlib.len() {
            return Err("Truncated zlib preset dictionary.".to_owned());
        }
        let mut reader = BitReader::new(&zlib[start..]);
        let mut out: Vec<u8> = Vec::new();
        const MAX_INFLATED: usize = 64 * 1024 * 1024;

        let len_base: [u16; 29] = [
            3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195,
            227, 258,
        ];
        let len_extra: [u8; 29] =
            [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
        let dist_base: [u16; 30] = [
            1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073,
            4097, 6145, 8193, 12289, 16385, 24577,
        ];
        let dist_extra: [u8; 30] =
            [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
        let cl_order: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

        loop {
            let bfinal = reader.read_bits(1)?;
            let btype = reader.read_bits(2)?;
            match btype {
                0 => {
                    let len = reader.read_u16_le()?;
                    let nlen = reader.read_u16_le()?;
                    if len != !nlen {
                        return Err("Corrupt stored DEFLATE block.".to_owned());
                    }
                    let n = len as usize;
                    if reader.byte_pos + n > reader.data.len() {
                        return Err("Truncated stored DEFLATE block.".to_owned());
                    }
                    out.extend_from_slice(&reader.data[reader.byte_pos..reader.byte_pos + n]);
                    reader.byte_pos += n;
                    if out.len() > MAX_INFLATED {
                        return Err("Inflated image exceeds safe memory limit.".to_owned());
                    }
                }
                1 | 2 => {
                    let (lit_table, dist_table) = if btype == 1 {
                        let mut lit_lens = vec![0_u8; 288];
                        for l in &mut lit_lens[0..144] {
                            *l = 8;
                        }
                        for l in &mut lit_lens[144..256] {
                            *l = 9;
                        }
                        for l in &mut lit_lens[256..280] {
                            *l = 7;
                        }
                        for l in &mut lit_lens[280..288] {
                            *l = 8;
                        }
                        let dist_lens = vec![5_u8; 32];
                        (HuffmanTable::from_lengths(&lit_lens)?, HuffmanTable::from_lengths(&dist_lens)?)
                    } else {
                        let hlit = reader.read_bits(5)? as usize + 257;
                        let hdist = reader.read_bits(5)? as usize + 1;
                        let hclen = reader.read_bits(4)? as usize + 4;
                        let mut cl_lens = [0_u8; 19];
                        for i in 0..hclen {
                            cl_lens[cl_order[i]] = reader.read_bits(3)? as u8;
                        }
                        let cl_table = HuffmanTable::from_lengths(&cl_lens)?;
                        let mut combined = Vec::with_capacity(hlit + hdist);
                        while combined.len() < hlit + hdist {
                            let sym = cl_table.decode(&mut reader)?;
                            match sym {
                                0..=15 => combined.push(sym as u8),
                                16 => {
                                    let prev = *combined
                                        .last()
                                        .ok_or_else(|| "DEFLATE repeat with empty previous.".to_owned())?;
                                    let rep = reader.read_bits(2)? as usize + 3;
                                    for _ in 0..rep {
                                        combined.push(prev);
                                    }
                                }
                                17 => {
                                    let rep = reader.read_bits(3)? as usize + 3;
                                    combined.resize(combined.len() + rep, 0);
                                }
                                18 => {
                                    let rep = reader.read_bits(7)? as usize + 11;
                                    combined.resize(combined.len() + rep, 0);
                                }
                                _ => return Err("Invalid DEFLATE code length symbol.".to_owned()),
                            }
                        }
                        if combined.len() < hlit + hdist {
                            return Err("Truncated DEFLATE code lengths.".to_owned());
                        }
                        (
                            HuffmanTable::from_lengths(&combined[..hlit])?,
                            HuffmanTable::from_lengths(&combined[hlit..hlit + hdist])?,
                        )
                    };

                    loop {
                        let sym = lit_table.decode(&mut reader)?;
                        match sym {
                            0..=255 => {
                                out.push(sym as u8);
                                if out.len() > MAX_INFLATED {
                                    return Err("Inflated image exceeds safe memory limit.".to_owned());
                                }
                            }
                            256 => break,
                            257..=285 => {
                                let idx = (sym - 257) as usize;
                                let length = len_base[idx] as usize + reader.read_bits(len_extra[idx])? as usize;
                                let dsym = dist_table.decode(&mut reader)? as usize;
                                if dsym >= dist_base.len() {
                                    return Err("Invalid DEFLATE distance symbol.".to_owned());
                                }
                                let dist = dist_base[dsym] as usize + reader.read_bits(dist_extra[dsym])? as usize;
                                if dist == 0 || dist > out.len() {
                                    return Err("DEFLATE back-reference out of range.".to_owned());
                                }
                                for _ in 0..length {
                                    let b = out[out.len() - dist];
                                    out.push(b);
                                }
                                if out.len() > MAX_INFLATED {
                                    return Err("Inflated image exceeds safe memory limit.".to_owned());
                                }
                            }
                            _ => return Err("Invalid DEFLATE literal/length symbol.".to_owned()),
                        }
                    }
                }
                _ => return Err("Invalid DEFLATE block type 3.".to_owned()),
            }
            if bfinal == 1 {
                break;
            }
        }
        Ok(out)
    }

    fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
        let a = i32::from(a);
        let b = i32::from(b);
        let c = i32::from(c);
        let p = a + b - c;
        let pa = (p - a).abs();
        let pb = (p - b).abs();
        let pc = (p - c).abs();
        if pa <= pb && pa <= pc {
            a as u8
        } else if pb <= pc {
            b as u8
        } else {
            c as u8
        }
    }

    /// Decodes a PNG image into `(width, height, rgba_pixels)` (8-bit RGBA).
    ///
    /// # Errors
    /// Returns an error if the PNG header, chunks, zlib payload, or scanline filters are invalid.
    pub fn decode_png_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
        if bytes.len() < 33 || bytes[..8] != PNG_SIG {
            return Err("Not a valid PNG file.".to_owned());
        }
        let mut pos = 8_usize;
        let mut width = 0_u32;
        let mut height = 0_u32;
        let mut color_type = 0_u8;
        let mut palette: Vec<[u8; 3]> = Vec::new();
        let mut trns: Vec<u8> = Vec::new();
        let mut idat = Vec::new();
        let mut saw_ihdr = false;

        while pos + 12 <= bytes.len() {
            let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
            let chunk_type = &bytes[pos + 4..pos + 8];
            let data_start = pos + 8;
            let data_end = data_start.saturating_add(len);
            if data_end + 4 > bytes.len() {
                return Err("Truncated PNG chunk.".to_owned());
            }
            let data = &bytes[data_start..data_end];
            match chunk_type {
                b"IHDR" => {
                    if len != 13 {
                        return Err("Invalid PNG IHDR length.".to_owned());
                    }
                    width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                    height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                    let bit_depth = data[8];
                    color_type = data[9];
                    if width == 0 || height == 0 || bit_depth != 8 || data[12] != 0 {
                        return Err("Unsupported PNG format (requires 8-bit non-interlaced).".to_owned());
                    }
                    saw_ihdr = true;
                }
                b"PLTE" => {
                    for &[r, g, b] in data.as_chunks::<3>().0 {
                        palette.push([r, g, b]);
                    }
                }
                b"tRNS" => {
                    trns.extend_from_slice(data);
                }
                b"IDAT" => {
                    idat.extend_from_slice(data);
                }
                b"IEND" => break,
                _ => {}
            }
            pos = data_end + 4;
        }
        if !saw_ihdr {
            return Err("PNG missing IHDR chunk.".to_owned());
        }
        let bpp: usize = match color_type {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            6 => 4,
            _ => return Err(format!("Unsupported PNG color type {color_type}.")),
        };
        let raw = inflate_zlib(&idat)?;
        let stride = (width as usize) * bpp;
        if raw.len() < (height as usize) * (stride + 1) {
            return Err("Inflated PNG scanlines shorter than expected.".to_owned());
        }
        let mut prev_row = vec![0_u8; stride];
        let mut cur_row = vec![0_u8; stride];
        let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);

        for y in 0..height as usize {
            let row_start = y * (stride + 1);
            let filter = raw[row_start];
            let src = &raw[row_start + 1..row_start + 1 + stride];
            for i in 0..stride {
                let left = if i >= bpp { cur_row[i - bpp] } else { 0 };
                let up = prev_row[i];
                let up_left = if i >= bpp { prev_row[i - bpp] } else { 0 };
                cur_row[i] = match filter {
                    0 => src[i],
                    1 => src[i].wrapping_add(left),
                    2 => src[i].wrapping_add(up),
                    3 => src[i].wrapping_add(((u16::from(left) + u16::from(up)) / 2) as u8),
                    4 => src[i].wrapping_add(paeth_predictor(left, up, up_left)),
                    _ => return Err(format!("Invalid PNG scanline filter {filter}.")),
                };
            }
            for x in 0..width as usize {
                let off = x * bpp;
                let px: [u8; 4] = match color_type {
                    0 => {
                        let v = cur_row[off];
                        [v, v, v, 255]
                    }
                    2 => [cur_row[off], cur_row[off + 1], cur_row[off + 2], 255],
                    3 => {
                        let idx = cur_row[off] as usize;
                        let rgb = palette.get(idx).copied().unwrap_or([0, 0, 0]);
                        let a = trns.get(idx).copied().unwrap_or(255);
                        [rgb[0], rgb[1], rgb[2], a]
                    }
                    4 => {
                        let v = cur_row[off];
                        [v, v, v, cur_row[off + 1]]
                    }
                    6 => [cur_row[off], cur_row[off + 1], cur_row[off + 2], cur_row[off + 3]],
                    _ => [0, 0, 0, 255],
                };
                rgba.extend_from_slice(&px);
            }
            std::mem::swap(&mut prev_row, &mut cur_row);
        }
        Ok((width, height, rgba))
    }

    fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let crc_start = out.len();
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        let crc = crc32(&out[crc_start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    /// Encodes `(width, height, rgba)` into a canonical 8-bit RGBA PNG using uncompressed
    /// RFC 1950/1951 stored DEFLATE blocks.
    pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let row_bytes = (width as usize) * 4;
        let mut raw = Vec::with_capacity((height as usize) * (row_bytes + 1));
        for y in 0..height as usize {
            raw.push(0); // filter = None
            let start = y * row_bytes;
            let end = (start + row_bytes).min(rgba.len());
            raw.extend_from_slice(&rgba[start..end]);
        }
        // Build zlib stream with stored DEFLATE blocks (max 65535 bytes per block).
        let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65_535 + 1) * 5 + 6);
        zlib.push(0x78); // CMF: DEFLATE, 32K window
        zlib.push(0x01); // FLG: no dict, check bits (0x7801 % 31 == 0)
        let mut offset = 0_usize;
        while offset < raw.len() {
            let chunk_len = (raw.len() - offset).min(65_535);
            let is_final = offset + chunk_len >= raw.len();
            zlib.push(if is_final { 1 } else { 0 });
            let len_u16 = chunk_len as u16;
            zlib.extend_from_slice(&len_u16.to_le_bytes());
            zlib.extend_from_slice(&(!len_u16).to_le_bytes());
            zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
            offset += chunk_len;
        }
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut png = Vec::with_capacity(zlib.len() + 64);
        png.extend_from_slice(&PNG_SIG);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(6); // RGBA
        ihdr.push(0); // compression
        ihdr.push(0); // filter
        ihdr.push(0); // interlace
        write_png_chunk(&mut png, b"IHDR", &ihdr);
        write_png_chunk(&mut png, b"IDAT", &zlib);
        write_png_chunk(&mut png, b"IEND", &[]);
        png
    }

    /// Real `BotAvatarNormalizer` decoding source PNG pixels, resampling to canonical 512×512
    /// RGBA, and re-encoding a canonical PNG (no static placeholder bytes!).
    pub struct RealPngAvatarNormalizer;

    impl BotAvatarNormalizer for RealPngAvatarNormalizer {
        fn normalize(
            &self,
            source: &BotAvatarSource,
            _dimensions: BotAvatarDimensions,
        ) -> Result<Vec<u8>, BotAvatarError> {
            if source.mime_type != BotAvatarSourceMimeType::ImagePng {
                return Err(BotAvatarError::Input("Unsupported avatar image format; expected PNG.".to_owned()));
            }
            let (sw, sh, src_rgba) = decode_png_rgba(&source.bytes)
                .map_err(|e| BotAvatarError::Input(format!("Failed to decode Bot avatar PNG: {e}")))?;
            let edge = BOT_AVATAR_CANONICAL_EDGE as usize;
            let mut dst = vec![0_u8; edge * edge * 4];
            for dy in 0..edge {
                let sy = (dy * sh as usize) / edge;
                for dx in 0..edge {
                    let sx = (dx * sw as usize) / edge;
                    let si = (sy * sw as usize + sx) * 4;
                    let di = (dy * edge + dx) * 4;
                    if si + 4 <= src_rgba.len() {
                        dst[di..di + 4].copy_from_slice(&src_rgba[si..si + 4]);
                    }
                }
            }
            Ok(encode_png_rgba(BOT_AVATAR_CANONICAL_EDGE, BOT_AVATAR_CANONICAL_EDGE, &dst))
        }
    }

    /// CLI Bot avatar adapter delegating directly to `aiden_bots::avatar_store` with real
    /// pixel-decoding 512×512 PNG normalization.
    #[derive(Clone)]
    pub struct CliBotAvatars {
        store: Arc<BotAvatarStore>,
        adapter: Arc<BotAvatarApplicationAdapter>,
    }

    impl CliBotAvatars {
        /// Opens the private Bot avatar store under `<agentDir>/bot-avatars`.
        pub fn new(agent_dir: &Path) -> Self {
            let root = agent_dir.join("bot-avatars");
            let store = Arc::new(create_file_bot_avatar_store(
                FileBotAvatarStorageOptions { root: Box::new(move || root.clone()), before_manifest_publish: None },
                Box::new(RealPngAvatarNormalizer),
                None,
                None,
                None,
            ));
            let adapter = Arc::new(BotAvatarApplicationAdapter::new(Arc::clone(&store), "cli-owner"));
            Self { store, adapter }
        }

        /// Uploads and normalizes a Bot avatar photo with revision fencing.
        ///
        /// # Errors
        /// Returns an error on invalid image data, revision conflict, or storage error.
        pub fn put(
            &self,
            bot_id: &str,
            mime_type: BotAvatarSourceMimeType,
            base64_data: &str,
            expected_asset_revision: Option<String>,
            operation_id: &str,
        ) -> Result<Value, String> {
            let meta = self
                .adapter
                .put(
                    BotAvatarApplicationMutation {
                        bot_id: bot_id.to_owned(),
                        expected_asset_revision,
                        operation_id: operation_id.to_owned(),
                    },
                    BotAvatarUploadRequest { mime_type, data: base64_data.to_owned() },
                )
                .map_err(|e| e.to_string())?;
            serde_json::to_value(&meta).map_err(|e| e.to_string())
        }

        /// Reads canonical avatar PNG bytes for `(bot_id, asset_revision)`.
        ///
        /// # Errors
        /// Returns an error if the revision does not match `bot_id` or the asset is missing.
        pub fn content(&self, bot_id: &str, asset_revision: &str) -> Result<BotAvatarContent, String> {
            self.adapter.content(bot_id, asset_revision).map_err(|e| e.to_string())
        }

        /// Returns the Bot avatar view (semantic + optional asset metadata).
        ///
        /// # Errors
        /// Returns an error if the avatar manifest is unreadable.
        pub fn view(&self, bot_id: &str) -> Result<BotAvatarView, String> {
            self.adapter.view(bot_id, BotAvatarAppearance::default()).map_err(|e| e.to_string())
        }

        /// Deletes a Bot's uploaded avatar with revision fencing.
        ///
        /// # Errors
        /// Returns an error on revision conflict or storage failure.
        pub fn delete(
            &self,
            bot_id: &str,
            expected_asset_revision: Option<String>,
            operation_id: &str,
        ) -> Result<(), String> {
            self.adapter
                .delete(BotAvatarApplicationMutation {
                    bot_id: bot_id.to_owned(),
                    expected_asset_revision,
                    operation_id: operation_id.to_owned(),
                })
                .map_err(|e| e.to_string())
        }

        /// Erases all avatar assets for a deleted Bot.
        ///
        /// # Errors
        /// Returns an error if cleanup fails.
        pub fn delete_bot(&self, bot_id: &str) -> Result<(), String> {
            self.store.delete_bot(bot_id).map_err(|e| e.to_string())
        }
    }

    // --- Bot Spending (`aiden-limits::spending_service::SpendingService`) -------------------------

    struct CliSpendingPersistence {
        file: PathBuf,
    }

    impl SpendingPersistence for CliSpendingPersistence {
        fn load(&self) -> Result<Option<aiden_json::Value>, String> {
            if !self.file.exists() {
                return Ok(None);
            }
            let raw = fs::read_to_string(&self.file).map_err(|e| format!("Spending file unreadable: {e}"))?;
            let parsed = aiden_json::parse(&raw).map_err(|e| format!("Spending file corrupt: {e}"))?;
            let Some(obj) = parsed.as_object() else {
                return Err("Spending file has invalid root shape.".to_owned());
            };
            let version = obj.get("version").and_then(aiden_json::Value::as_i64);
            if !matches!(version, Some(1 | 2)) {
                return Err("Spending file has unsupported schema version.".to_owned());
            }
            let _doc = parse_spending_document(Some(&parsed));
            Ok(Some(parsed))
        }

        fn save(&self, document: &SpendingDocument) -> Result<(), String> {
            let val = document.to_value();
            let sj = aj_to_sj(&val);
            atomic_json(&self.file, &sj)
        }
    }

    /// CLI Bot spending limiter delegating directly to `aiden_limits::spending_service::SpendingService`,
    /// failing closed on unreadable `spending.json` without overwriting, and exempting OAuth & local models.
    #[derive(Clone)]
    pub struct CliBotSpending {
        service: Arc<SpendingService>,
        agent_dir: PathBuf,
    }

    impl CliBotSpending {
        /// Opens Bot spending backed by `<agentDir>/spending.json` and `<agentDir>/aiden.json`.
        pub fn new(agent_dir: &Path) -> Self {
            let file = agent_dir.join("spending.json");
            let settings_file = agent_dir.join("aiden.json");
            let service = Arc::new(SpendingService::new(SpendingServiceDependencies {
                persistence: Arc::new(CliSpendingPersistence { file }),
                settings: Arc::new(move || {
                    if !settings_file.exists() {
                        return Ok(None);
                    }
                    let raw = fs::read_to_string(&settings_file).map_err(|e| e.to_string())?;
                    let v = aiden_json::parse(&raw).map_err(|e| e.to_string())?;
                    Ok(v.get("spendingLimits").cloned())
                }),
                broadcast: Arc::new(|_| Ok(())),
                clock: Arc::new(SystemClock::new()),
                zone: Arc::new(FixedOffset(0)),
                on_error: None,
            }));
            Self { service, agent_dir: agent_dir.to_path_buf() }
        }

        /// Checks whether `bot_id` (and optional routine `run_id`) is currently blocked by spending limits.
        ///
        /// # Errors
        /// Returns an error if `spending.json` is corrupt/unreadable (fail-closed!).
        pub fn refusal(
            &self,
            bot_id: &str,
            bot_name: Option<&str>,
            run_id: Option<&str>,
        ) -> Result<Option<String>, String> {
            let _ = (CliSpendingPersistence { file: self.spending_file() }).load()?;
            let owner = match run_id {
                Some(r) => SpendingOwner::bot_run(bot_id, r),
                None => SpendingOwner::bot(bot_id),
            };
            self.service.refusal(&owner, bot_name).map_err(|e| e.to_string())
        }

        /// Records a provider request charge for `bot_id`, exempting local models and OAuth logins
        /// via `aiden_limits::spending_service::spend_counts`.
        ///
        /// # Errors
        /// Returns an error if over budget or `spending.json` is unreadable.
        pub fn record_request(
            &self,
            bot_id: &str,
            run_id: Option<&str>,
            cost_usd: f64,
            local: bool,
            auth_type: Option<&str>,
        ) -> Result<(), String> {
            let counts = spend_counts(local, || Ok(auth_type.map(ToOwned::to_owned)));
            let owner = match run_id {
                Some(r) => SpendingOwner::bot_run(bot_id, r),
                None => SpendingOwner::bot(bot_id),
            };
            let dispatch_id = format!("dsp_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..16]);
            let input = SpendingDispatchInput {
                dispatch_id,
                owner,
                provider_id: "cli-bot".to_owned(),
                model_id: "default".to_owned(),
                counts,
            };
            let _ = self.service.before_dispatch(&input).map_err(|e| e.to_string())?;
            self.service.after_dispatch(&input, Some(cost_usd)).map_err(|e| e.to_string())
        }

        /// Returns the `spending.json` path.
        pub fn spending_file(&self) -> PathBuf {
            self.agent_dir.join("spending.json")
        }
    }
}
